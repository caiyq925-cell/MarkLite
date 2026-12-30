pub(crate) mod auth;
mod client;
mod error;
mod markdown;
mod storage;

use auth::StoredSession;
use chrono::Local;
use client::{download_media, image_extension, ApiClient};
use error::FeishuError;
use markdown::{collect_image_tokens, render_markdown};
use serde::Serialize;
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use storage::{ConversionRecord, FeishuSettings, Overview};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::{DialogExt, FilePath};
use uuid::Uuid;

pub struct FeishuState {
    http: reqwest::Client,
    pending: Mutex<HashMap<String, auth::PendingFlow>>,
}

impl Default for FeishuState {
    fn default() -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(12))
            .timeout(Duration::from_secs(90))
            .user_agent("MarkLite Feishu Importer/0.2")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            pending: Mutex::new(HashMap::new()),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertResult {
    pub record: ConversionRecord,
}

fn parse_docx_url(input: &str) -> Result<(String, String), FeishuError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(FeishuError::invalid_url("请输入飞书文档链接"));
    }
    let raw = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let url = reqwest::Url::parse(&raw)
        .map_err(|_| FeishuError::invalid_url("链接格式不正确，请粘贴完整的飞书文档链接"))?;
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    if !(host == "feishu.cn"
        || host.ends_with(".feishu.cn")
        || host == "larksuite.com"
        || host.ends_with(".larksuite.com"))
    {
        return Err(FeishuError::invalid_url(
            "目前只支持 feishu.cn 或 larksuite.com 的文档链接",
        ));
    }
    let segments: Vec<&str> = url
        .path_segments()
        .map(|s| s.filter(|p| !p.is_empty()).collect())
        .unwrap_or_default();
    if segments.first() == Some(&"wiki") {
        return Err(FeishuError::invalid_url(
            "当前版本支持 /docx/ 链接；知识库 /wiki/ 链接解析将在后续版本加入",
        ));
    }
    if segments.len() < 2 || segments[0] != "docx" {
        return Err(FeishuError::invalid_url(
            "未识别到新版飞书文档，请使用包含 /docx/ 的文档链接",
        ));
    }
    let id = segments[1];
    if id.len() < 8
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(FeishuError::invalid_url("飞书文档标识格式不正确"));
    }
    Ok((id.to_string(), url.to_string()))
}

async fn convert_document(
    app: &AppHandle,
    state: &FeishuState,
    input: &str,
    overwrite_requested: bool,
) -> Result<ConversionRecord, FeishuError> {
    let (document_id, submitted_url) = parse_docx_url(input)?;
    let mut session: StoredSession = auth::load_session()?
        .ok_or_else(|| FeishuError::auth("auth_required", "请先扫码授权飞书账号"))?;
    let token = auth::ensure_access_token(&state.http, &mut session).await?;
    let api = ApiClient::new(&state.http, &token);
    let doc = api.fetch_document(&document_id).await?;

    let history = storage::load_history(app)?;
    let latest = history
        .iter()
        .filter(|r| r.document_id == document_id)
        .max_by_key(|r| r.version_no)
        .cloned();
    let next_version = history
        .iter()
        .filter(|r| r.document_id == document_id)
        .map(|r| r.version_no)
        .max()
        .unwrap_or(0)
        + 1;
    let overwrite_latest = overwrite_requested && latest.is_some();
    let now = Local::now();
    let timestamp = now.format("%Y%m%d%H%M%S").to_string();
    let (output_path, version_no, base_dir) = if overwrite_latest {
        let target = latest.as_ref().unwrap();
        let path = PathBuf::from(&target.output_path);
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .ok_or_else(|| FeishuError::storage("最新版本缺少有效的保存目录"))?;
        (path, target.version_no, parent)
    } else {
        let (base_dir, _) = storage::effective_output_dir(app)?;
        let path = storage::choose_output_path(&base_dir, &doc.title, latest.is_some(), &timestamp);
        (path, next_version, base_dir)
    };
    fs::create_dir_all(&base_dir)
        .map_err(|e| FeishuError::storage(format!("无法创建保存目录 {}：{e}", base_dir.display())))?;

    let file_stem = output_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("飞书文档")
        .to_string();
    let asset_dir_name = format!("{file_stem}.assets");
    let asset_dir = base_dir.join(&asset_dir_name);
    let staging_dir = base_dir.join(format!(".{file_stem}.assets-{}.tmp", Uuid::new_v4()));

    let image_tokens = collect_image_tokens(&doc.blocks);
    let mut images = HashMap::new();
    let mut warnings = Vec::new();
    if !image_tokens.is_empty() {
        // Some external documents do not expose temporary download URLs. Try
        // the official direct media download endpoint for those tokens as well.
        let urls = api.temporary_media_urls(&image_tokens).await.unwrap_or_default();
        let mut created_dir = false;
        for (index, token) in image_tokens.iter().enumerate() {
            let result = if let Some(url) = urls.get(token) {
                match download_media(&state.http, url).await {
                    Ok(ok) => Ok(ok),
                    Err(_) => api.download_media_direct(token).await,
                }
            } else {
                api.download_media_direct(token).await
            };
            match result {
                Ok((bytes, content_type)) => {
                    if !created_dir {
                        fs::create_dir_all(&staging_dir).map_err(|e| {
                            FeishuError::storage(format!("无法创建图片目录：{e}"))
                        })?;
                        created_dir = true;
                    }
                    let ext = image_extension(&content_type, &bytes);
                    let name = format!("image-{:03}.{}", index + 1, ext);
                    if let Err(e) = fs::write(staging_dir.join(&name), &bytes) {
                        let _ = fs::remove_dir_all(&staging_dir);
                        return Err(FeishuError::storage(format!(
                            "无法保存文档图片 {name}：{e}"
                        )));
                    }
                    images.insert(token.clone(), format!("{asset_dir_name}/{name}"));
                }
                Err(e) => warnings.push(format!(
                    "有 1 张文档图片未下载：{}。Markdown 原位置已保留警告标记。",
                    e.message
                )),
            }
        }
    }

    let rendered = render_markdown(&doc.title, &doc.blocks, &images);
    warnings.extend(rendered.warnings);
    if overwrite_latest {
        if let Err(e) = fs::write(&output_path, rendered.markdown.as_bytes()) {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(FeishuError::storage(format!("覆盖最新版本失败：{e}")));
        }
    } else {
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&output_path) {
            Ok(file) => file,
            Err(e) => {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(FeishuError::storage(format!("无法创建 Markdown 文件：{e}")));
            }
        };
        if let Err(e) = file.write_all(rendered.markdown.as_bytes()) {
            let _ = fs::remove_file(&output_path);
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(FeishuError::storage(format!("写入 Markdown 失败：{e}")));
        }
        drop(file);
    }

    if !images.is_empty() {
        if asset_dir.exists() {
            if let Err(e) = fs::remove_dir_all(&asset_dir) {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(FeishuError::storage(format!("无法清理旧图片目录：{e}")));
            }
        }
        if let Err(e) = fs::rename(&staging_dir, &asset_dir) {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(FeishuError::storage(format!("无法保存新的图片目录：{e}")));
        }
    } else if overwrite_latest && asset_dir.exists() {
        if let Err(e) = fs::remove_dir_all(&asset_dir) {
            return Err(FeishuError::storage(format!("无法清理旧图片目录：{e}")));
        }
    }

    let record = ConversionRecord {
        id: if overwrite_latest {
            latest.as_ref().unwrap().id.clone()
        } else {
            Uuid::new_v4().to_string()
        },
        document_id,
        url: submitted_url,
        title: doc.title,
        output_path: output_path.to_string_lossy().into_owned(),
        converted_at: now.timestamp(),
        converted_at_text: now.format("%Y-%m-%d %H:%M:%S").to_string(),
        version_no,
        bytes: rendered.markdown.len() as u64,
        image_count: images.len() as u32,
        warnings,
    };
    let mut updated = history;
    if overwrite_latest {
        if let Some(index) = updated.iter().position(|r| r.id == record.id) {
            updated[index] = record.clone();
        } else {
            updated.insert(0, record.clone());
        }
    } else {
        updated.insert(0, record.clone());
    }
    storage::save_history(app, &updated)?;
    Ok(record)
}

#[tauri::command]
pub async fn feishu_convert(
    app: AppHandle,
    state: State<'_, FeishuState>,
    url: String,
    mode: Option<String>,
) -> Result<ConvertResult, FeishuError> {
    let overwrite_requested = match mode.as_deref() {
        None | Some("new_version") => false,
        Some("overwrite_latest") => true,
        Some(_) => return Err(FeishuError::new("invalid_mode", "不支持的版本保存方式")),
    };
    let record = convert_document(&app, &state, &url, overwrite_requested).await?;
    Ok(ConvertResult { record })
}

fn delete_record_file(record: &ConversionRecord) -> Result<(), FeishuError> {
    let output_path = PathBuf::from(&record.output_path);
    if output_path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| !s.eq_ignore_ascii_case("md"))
        .unwrap_or(true)
    {
        return Err(FeishuError::storage("拒绝删除非 Markdown 记录路径"));
    }
    if output_path.exists() {
        fs::remove_file(&output_path).map_err(|e| {
            FeishuError::storage(format!("无法删除本地 Markdown 文件：{e}"))
        })?;
    }
    if let Some(stem) = output_path.file_stem().and_then(|s| s.to_str()) {
        let assets = output_path.with_file_name(format!("{stem}.assets"));
        if assets.exists() {
            if assets.is_dir() {
                fs::remove_dir_all(&assets).map_err(|e| {
                    FeishuError::storage(format!("无法删除版本图片目录：{e}"))
                })?;
            } else {
                fs::remove_file(&assets).map_err(|e| {
                    FeishuError::storage(format!("无法删除版本资源文件：{e}"))
                })?;
            }
        }
    }
    Ok(())
}

#[tauri::command]
pub fn feishu_delete_version(app: AppHandle, id: String) -> Result<Overview, FeishuError> {
    let mut history = storage::load_history(&app)?;
    let index = history
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| FeishuError::new("history_not_found", "这条转换记录已不存在"))?;
    delete_record_file(&history[index])?;
    history.remove(index);
    storage::save_history(&app, &history)?;
    feishu_get_overview(app)
}

#[tauri::command]
pub fn feishu_delete_document(app: AppHandle, document_id: String) -> Result<Overview, FeishuError> {
    let mut history = storage::load_history(&app)?;
    let records: Vec<ConversionRecord> = history
        .iter()
        .filter(|r| r.document_id == document_id)
        .cloned()
        .collect();
    if records.is_empty() {
        return Err(FeishuError::new("history_not_found", "这个文档链接的转换记录已不存在"));
    }
    for record in &records {
        delete_record_file(record)?;
    }
    history.retain(|r| r.document_id != document_id);
    storage::save_history(&app, &history)?;
    feishu_get_overview(app)
}

#[tauri::command]
pub fn feishu_get_overview(app: AppHandle) -> Result<Overview, FeishuError> {
    let history = storage::load_history(&app)?;
    let (dir, custom) = storage::effective_output_dir(&app)?;
    Ok(Overview {
        history,
        output_dir: dir.to_string_lossy().into_owned(),
        custom_output_dir: custom,
    })
}

#[tauri::command]
pub fn feishu_pick_output_dir(app: AppHandle) -> Result<Option<String>, FeishuError> {
    let selected = app.dialog().file().blocking_pick_folder();
    Ok(selected.and_then(|p| match p {
        FilePath::Path(path) => Some(path.to_string_lossy().into_owned()),
        _ => None,
    }))
}

#[tauri::command]
pub fn feishu_set_output_dir(app: AppHandle, path: Option<String>) -> Result<Overview, FeishuError> {
    let cleaned = path.map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
    if let Some(ref p) = cleaned {
        fs::create_dir_all(PathBuf::from(p))
            .map_err(|e| FeishuError::storage(format!("无法使用所选保存目录：{e}")))?;
    }
    storage::save_settings(
        &app,
        &FeishuSettings {
            output_dir: cleaned,
        },
    )?;
    feishu_get_overview(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_docx_links_and_rejects_unsupported() {
        let (id, _) = parse_docx_url("https://hav4xarv6k.feishu.cn/docx/T760dm6KRoBBVJxjPjVcDzIMnVh?x=1#top").unwrap();
        assert_eq!(id, "T760dm6KRoBBVJxjPjVcDzIMnVh");
        assert!(parse_docx_url("https://example.com/docx/abcdefghijk").is_err());
        assert!(parse_docx_url("https://x.feishu.cn/wiki/abcdefghijk").is_err());
    }
}
