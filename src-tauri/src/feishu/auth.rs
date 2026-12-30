use super::error::FeishuError;
use super::FeishuState;
use base64::Engine as _;
use qrcode::render::svg;
use qrcode::{EcLevel, QrCode};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::State;
use uuid::Uuid;

const ACCOUNTS: &str = "https://accounts.feishu.cn";
const OPEN_API: &str = "https://open.feishu.cn";
const DEVICE_AUTH_PATH: &str = "/oauth/v1/device_authorization";
const TOKEN_PATH: &str = "/open-apis/authen/v2/oauth/token";
const KEYRING_SERVICE: &str = "com.marklite.app.feishu";
const KEYRING_USER: &str = "oauth-session";

// These scopes are enabled on the preconfigured internal OAuth client. The user
// grants only read access to what their own Feishu account can already open.
const USER_SCOPES: &str = "docx:document:readonly docs:document.media:download offline_access";

struct OAuthClient {
    id: String,
    secret: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StoredSession {
    pub access_token: String,
    pub refresh_token: String,
    pub access_expires_at: i64,
    pub refresh_expires_at: i64,
    pub scope: String,
}

#[derive(Debug, Clone)]
pub(super) struct PendingFlow {
    device_code: String,
    interval_seconds: u64,
    expires_at: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthPrompt {
    pub verification_url: String,
    pub qr_svg: String,
    pub expires_in: u64,
    pub interval_seconds: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthPollResult {
    pub session_id: String,
    pub stage: String,
    pub status: String,
    pub prompt: Option<AuthPrompt>,
    pub retry_after_ms: Option<u64>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthStatus {
    pub authorized: bool,
    pub has_access_token: bool,
    pub has_refresh_token: bool,
    pub access_expires_in: i64,
    pub refresh_expires_in: i64,
    pub granted_scopes: Vec<String>,
}

fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

const KEYRING_CHUNK_CHARS: usize = 800;

fn keyring_entry(account: &str) -> Result<keyring::Entry, FeishuError> {
    keyring::Entry::new(KEYRING_SERVICE, account)
        .map_err(|e| FeishuError::storage(format!("无法打开系统安全存储：{e}")))
}

fn chunk_account(index: usize) -> String {
    format!("{KEYRING_USER}:{index:02}")
}

fn read_raw_chunks() -> Result<Vec<String>, FeishuError> {
    let mut chunks = Vec::new();
    for index in 0..64 {
        let entry = keyring_entry(&chunk_account(index))?;
        match entry.get_password() {
            Ok(chunk) => chunks.push(chunk),
            Err(keyring::Error::NoEntry) => break,
            Err(e) => {
                return Err(FeishuError::storage(format!(
                    "无法读取系统安全存储：{e}"
                )))
            }
        }
    }
    if chunks.len() == 64 {
        return Err(FeishuError::storage("系统安全存储中的授权数据过长"));
    }
    Ok(chunks)
}

pub fn load_session() -> Result<Option<StoredSession>, FeishuError> {
    let chunks = read_raw_chunks()?;
    if chunks.is_empty() {
        return Ok(None);
    }
    let raw = chunks.concat();
    serde_json::from_str(&raw)
        .map(Some)
        .map_err(|e| FeishuError::storage(format!("本地授权数据损坏：{e}")))
}

fn delete_chunks(count: usize) -> Result<(), FeishuError> {
    for index in 0..count {
        match keyring_entry(&chunk_account(index))?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => {}
            Err(e) => {
                return Err(FeishuError::storage(format!(
                    "无法清除系统安全存储：{e}"
                )))
            }
        }
    }
    Ok(())
}

fn save_session(session: &StoredSession) -> Result<(), FeishuError> {
    let raw = serde_json::to_string(session)
        .map_err(|e| FeishuError::storage(format!("无法编码授权数据：{e}")))?;
    let chars: Vec<char> = raw.chars().collect();
    let pieces: Vec<String> = chars
        .chunks(KEYRING_CHUNK_CHARS)
        .map(|chunk| chunk.iter().collect())
        .collect();
    if pieces.is_empty() || pieces.len() > 63 {
        return Err(FeishuError::storage("授权数据长度异常，无法安全保存"));
    }
    let old_count = read_raw_chunks()?.len();
    for (index, piece) in pieces.iter().enumerate() {
        keyring_entry(&chunk_account(index))?
            .set_password(piece)
            .map_err(|e| FeishuError::storage(format!("无法写入系统安全存储：{e}")))?;
    }
    if old_count > pieces.len() {
        for index in pieces.len()..old_count {
            let _ = keyring_entry(&chunk_account(index))?.delete_credential();
        }
    }
    Ok(())
}

fn delete_session() -> Result<(), FeishuError> {
    let count = read_raw_chunks()?.len();
    delete_chunks(count)?;
    // Remove an old single-entry format if one exists from an earlier build.
    match keyring_entry(KEYRING_USER)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(FeishuError::storage(format!("无法清除系统安全存储：{e}"))),
    }
}

pub fn session_is_authorized(session: Option<&StoredSession>) -> bool {
    let now = now_seconds();
    session.is_some_and(|s| {
        (!s.access_token.is_empty() && s.access_expires_at > now + 30)
            || (!s.refresh_token.is_empty() && s.refresh_expires_at > now + 30)
    })
}

fn oauth_client() -> Result<OAuthClient, FeishuError> {
    let id = std::env::var("MARKLITE_FEISHU_CLIENT_ID")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| option_env!("MARKLITE_FEISHU_CLIENT_ID").map(str::to_string))
        .unwrap_or_default();
    let secret = std::env::var("MARKLITE_FEISHU_CLIENT_SECRET")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| option_env!("MARKLITE_FEISHU_CLIENT_SECRET").map(str::to_string))
        .unwrap_or_default();
    if id.trim().is_empty() || secret.trim().is_empty() {
        return Err(FeishuError::auth(
            "oauth_client_missing",
            "当前安装包尚未配置飞书个人授权入口，请联系工具提供者更新安装包",
        ));
    }
    Ok(OAuthClient {
        id: id.trim().to_string(),
        secret: secret.trim().to_string(),
    })
}

fn make_qr_svg(value: &str) -> Result<String, FeishuError> {
    let code = QrCode::with_error_correction_level(value.as_bytes(), EcLevel::M)
        .map_err(|e| FeishuError::new("qr_error", format!("无法生成二维码：{e}")))?;
    Ok(code
        .render::<svg::Color>()
        .min_dimensions(248, 248)
        .quiet_zone(true)
        .dark_color(svg::Color("#172033"))
        .light_color(svg::Color("#ffffff"))
        .build())
}

fn str_field(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn u64_field(v: &Value, key: &str, default: u64) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(default)
}

async fn post_form(
    client: &reqwest::Client,
    url: &str,
    basic: Option<(&str, &str)>,
    form: &[(&str, &str)],
) -> Result<(StatusCode, Value), FeishuError> {
    let mut req = client.post(url).form(form);
    if let Some((id, secret)) = basic {
        let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{id}:{secret}"));
        req = req.header(reqwest::header::AUTHORIZATION, format!("Basic {encoded}"));
    }
    let resp = req
        .send()
        .await
        .map_err(|e| FeishuError::network(format!("无法连接飞书授权服务：{e}")))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| FeishuError::network(format!("读取飞书授权响应失败：{e}")))?;
    let data = serde_json::from_str(&text).map_err(|_| {
        FeishuError::api(format!("飞书授权服务返回了无法识别的响应（HTTP {status}）"))
    })?;
    Ok((status, data))
}

fn error_text(status: StatusCode, data: &Value) -> String {
    let mut message = str_field(data, "error_description");
    if message.is_empty() {
        message = str_field(data, "error");
    }
    if message.is_empty() {
        message = str_field(data, "msg");
    }
    if message.is_empty() {
        message = format!("飞书授权服务请求失败（HTTP {status}）");
    }
    message
}

async fn start_user_authorization(
    http: &reqwest::Client,
    client: &OAuthClient,
) -> Result<(PendingFlow, AuthPrompt), FeishuError> {
    let url = format!("{ACCOUNTS}{DEVICE_AUTH_PATH}");
    let (status, data) = post_form(
        http,
        &url,
        Some((&client.id, &client.secret)),
        &[("client_id", &client.id), ("scope", USER_SCOPES)],
    )
    .await?;
    let device_code = str_field(&data, "device_code");
    let complete = str_field(&data, "verification_uri_complete");
    let verification = if complete.is_empty() {
        str_field(&data, "verification_uri")
    } else {
        complete
    };
    if !status.is_success() || device_code.is_empty() || verification.is_empty() {
        return Err(FeishuError::auth(
            "auth_start_failed",
            format!("无法发起飞书个人账号授权：{}", error_text(status, &data)),
        ));
    }
    let expires_in = u64_field(&data, "expires_in", 240).max(30);
    let interval_seconds = u64_field(&data, "interval", 5).max(2);
    let qr_svg = make_qr_svg(&verification)?;
    let prompt = AuthPrompt {
        verification_url: verification,
        qr_svg,
        expires_in,
        interval_seconds,
    };
    Ok((
        PendingFlow {
            device_code,
            interval_seconds,
            expires_at: now_seconds() + expires_in as i64,
        },
        prompt,
    ))
}

fn qr_result(session_id: String, prompt: AuthPrompt) -> AuthPollResult {
    AuthPollResult {
        session_id,
        stage: "authorize_user".into(),
        status: "qr".into(),
        retry_after_ms: Some(prompt.interval_seconds * 1000),
        prompt: Some(prompt),
        message: None,
    }
}

#[tauri::command]
pub async fn feishu_auth_status() -> Result<AuthStatus, FeishuError> {
    let session = load_session()?;
    let now = now_seconds();
    Ok(AuthStatus {
        authorized: session_is_authorized(session.as_ref()),
        has_access_token: session.as_ref().is_some_and(|s| !s.access_token.is_empty()),
        has_refresh_token: session.as_ref().is_some_and(|s| !s.refresh_token.is_empty()),
        access_expires_in: session.as_ref().map(|s| s.access_expires_at - now).unwrap_or(0),
        refresh_expires_in: session.as_ref().map(|s| s.refresh_expires_at - now).unwrap_or(0),
        granted_scopes: session
            .as_ref()
            .map(|s| s.scope.split_whitespace().map(str::to_string).collect())
            .unwrap_or_default(),
    })
}

#[tauri::command]
pub async fn feishu_start_auth(
    state: State<'_, FeishuState>,
    force: Option<bool>,
) -> Result<AuthPollResult, FeishuError> {
    let session = load_session()?;
    if session_is_authorized(session.as_ref()) && !force.unwrap_or(false) {
        return Ok(AuthPollResult {
            session_id: String::new(),
            stage: "authorized".into(),
            status: "authorized".into(),
            prompt: None,
            retry_after_ms: None,
            message: None,
        });
    }
    let client = oauth_client()?;
    let (pending, prompt) = start_user_authorization(&state.http, &client).await?;
    let session_id = Uuid::new_v4().to_string();
    state
        .pending
        .lock()
        .unwrap()
        .insert(session_id.clone(), pending);
    Ok(qr_result(session_id, prompt))
}

#[tauri::command]
pub async fn feishu_poll_auth(
    state: State<'_, FeishuState>,
    session_id: String,
) -> Result<AuthPollResult, FeishuError> {
    let pending = state
        .pending
        .lock()
        .unwrap()
        .get(&session_id)
        .cloned()
        .ok_or_else(|| {
            FeishuError::auth("auth_session_missing", "授权会话已失效，请重新获取二维码")
        })?;
    if now_seconds() >= pending.expires_at {
        state.pending.lock().unwrap().remove(&session_id);
        return Ok(AuthPollResult {
            session_id,
            stage: "authorize_user".into(),
            status: "error".into(),
            prompt: None,
            retry_after_ms: None,
            message: Some("二维码已过期，请重新获取".into()),
        });
    }
    let client = oauth_client()?;
    let token_url = format!("{OPEN_API}{TOKEN_PATH}");
    let (status, data) = post_form(
        &state.http,
        &token_url,
        None,
        &[
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ("device_code", &pending.device_code),
            ("client_id", &client.id),
            ("client_secret", &client.secret),
        ],
    )
    .await?;
    let access = str_field(&data, "access_token");
    if access.is_empty() {
        match str_field(&data, "error").as_str() {
            "authorization_pending" => {
                return Ok(AuthPollResult {
                    session_id,
                    stage: "authorize_user".into(),
                    status: "pending".into(),
                    prompt: None,
                    retry_after_ms: Some(pending.interval_seconds * 1000),
                    message: None,
                });
            }
            "slow_down" => {
                let interval = pending.interval_seconds + 5;
                if let Some(p) = state.pending.lock().unwrap().get_mut(&session_id) {
                    p.interval_seconds = interval;
                }
                return Ok(AuthPollResult {
                    session_id,
                    stage: "authorize_user".into(),
                    status: "pending".into(),
                    prompt: None,
                    retry_after_ms: Some(interval * 1000),
                    message: None,
                });
            }
            _ => {
                state.pending.lock().unwrap().remove(&session_id);
                return Ok(AuthPollResult {
                    session_id,
                    stage: "authorize_user".into(),
                    status: "error".into(),
                    prompt: None,
                    retry_after_ms: None,
                    message: Some(error_text(status, &data)),
                });
            }
        }
    }
    let now = now_seconds();
    let access_expires = u64_field(&data, "expires_in", 7200) as i64;
    let refresh_expires =
        u64_field(&data, "refresh_token_expires_in", access_expires as u64) as i64;
    let session = StoredSession {
        access_token: access,
        refresh_token: str_field(&data, "refresh_token"),
        access_expires_at: now + access_expires,
        refresh_expires_at: now + refresh_expires,
        scope: str_field(&data, "scope"),
    };
    save_session(&session)?;
    state.pending.lock().unwrap().remove(&session_id);
    Ok(AuthPollResult {
        session_id,
        stage: "authorized".into(),
        status: "authorized".into(),
        prompt: None,
        retry_after_ms: None,
        message: None,
    })
}

#[tauri::command]
pub fn feishu_logout(state: State<'_, FeishuState>) -> Result<(), FeishuError> {
    state.pending.lock().unwrap().clear();
    delete_session()
}

async fn refresh_user_token(
    client: &reqwest::Client,
    session: &mut StoredSession,
) -> Result<String, FeishuError> {
    let oauth = oauth_client()?;
    let url = format!("{OPEN_API}{TOKEN_PATH}");
    let (status, data) = post_form(
        client,
        &url,
        None,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", &session.refresh_token),
            ("client_id", &oauth.id),
            ("client_secret", &oauth.secret),
        ],
    )
    .await?;
    let access = str_field(&data, "access_token");
    if !status.is_success() || access.is_empty() {
        return Err(FeishuError::auth(
            "auth_expired",
            format!(
                "飞书授权已过期，请重新扫码（{}）",
                error_text(status, &data)
            ),
        ));
    }
    let now = now_seconds();
    let expires = u64_field(&data, "expires_in", 7200) as i64;
    let refresh = str_field(&data, "refresh_token");
    if !refresh.is_empty() {
        session.refresh_token = refresh;
        session.refresh_expires_at =
            now + u64_field(&data, "refresh_token_expires_in", expires as u64) as i64;
    }
    session.access_token = access.clone();
    session.access_expires_at = now + expires;
    let scope = str_field(&data, "scope");
    if !scope.is_empty() {
        session.scope = scope;
    }
    save_session(session)?;
    Ok(access)
}

pub async fn ensure_access_token(
    client: &reqwest::Client,
    session: &mut StoredSession,
) -> Result<String, FeishuError> {
    if !session.access_token.is_empty() && session.access_expires_at > now_seconds() + 60 {
        return Ok(session.access_token.clone());
    }
    if session.refresh_token.is_empty() || session.refresh_expires_at <= now_seconds() + 30 {
        return Err(FeishuError::auth(
            "auth_expired",
            "飞书授权已过期，请重新扫码授权",
        ));
    }
    refresh_user_token(client, session).await
}
