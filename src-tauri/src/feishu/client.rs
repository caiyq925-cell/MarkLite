use super::error::FeishuError;
use super::markdown::RawBlock;
use reqwest::StatusCode;
use serde_json::Value;
use std::collections::HashMap;

const OPEN_API: &str = "https://open.feishu.cn/open-apis";

#[derive(Debug, Clone)]
pub struct DocumentPayload {
    pub title: String,
    pub blocks: Vec<RawBlock>,
}

pub struct ApiClient<'a> {
    http: &'a reqwest::Client,
    token: &'a str,
}

impl<'a> ApiClient<'a> {
    pub fn new(http: &'a reqwest::Client, token: &'a str) -> Self {
        Self { http, token }
    }

    async fn get_json(&self, url: &str, query: &[(&str, String)]) -> Result<Value, FeishuError> {
        let mut last_error = None;
        for attempt in 0..4 {
            let resp = self
                .http
                .get(url)
                .bearer_auth(self.token)
                .query(query)
                .send()
                .await
                .map_err(|e| FeishuError::network(format!("连接飞书开放接口失败：{e}")))?;
            let status = resp.status();
            let log_id = resp
                .headers()
                .get("x-tt-logid")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string();
            let text = resp.text().await.map_err(|e| {
                FeishuError::network(format!("读取飞书开放接口响应失败：{e}"))
            })?;
            let data: Value = serde_json::from_str(&text).map_err(|_| {
                FeishuError::api(format!("飞书开放接口返回了无法识别的响应（HTTP {status}）"))
            })?;
            let code = data
                .get("code")
                .and_then(Value::as_i64)
                .unwrap_or(if status.is_success() { 0 } else { -1 });
            if status.is_success() && code == 0 {
                return Ok(data.get("data").cloned().unwrap_or(Value::Null));
            }
            let message = data
                .get("msg")
                .and_then(Value::as_str)
                .unwrap_or("未知错误")
                .to_string();
            if status == StatusCode::TOO_MANY_REQUESTS || code == 99991400 {
                last_error = Some(FeishuError::api(format!(
                    "飞书接口限流（{code}）：{message}，请稍后重试"
                )));
                if attempt < 3 {
                    tokio::time::sleep(std::time::Duration::from_millis(350 * (attempt + 1) as u64)).await;
                    continue;
                }
                break;
            }
            if status == StatusCode::UNAUTHORIZED
                || matches!(code, 99991661 | 99991663 | 99991664 | 99991668)
            {
                return Err(FeishuError::auth(
                    "auth_expired",
                    format!("飞书个人授权已失效，请重新扫码（{code}：{message}）"),
                ));
            }
            if status == StatusCode::FORBIDDEN
                || status == StatusCode::NOT_FOUND
                || matches!(code, 1770002 | 1770032 | 1770064 | 1770065)
            {
                return Err(FeishuError::new(
                    "permission_denied",
                    format!(
                        "飞书开放接口拒绝访问这篇文档（HTTP {status}，错误码 {code}：{message}）。即使你在飞书客户端里能打开，开放接口也可能因应用权限、文档权限或跨组织限制而拒绝；当前授权仍然保留。{}",
                        if log_id.is_empty() { String::new() } else { format!("诊断 Log ID：{log_id}") }
                    ),
                ));
            }
            return match status.as_u16() {
                400..=599 => Err(FeishuError::api(format!(
                    "飞书接口错误（HTTP {status}，{code}）：{message}"
                ))),
                _ => Err(FeishuError::api(format!(
                    "飞书接口返回异常（HTTP {status}，{code}）：{message}"
                ))),
            };
        }
        Err(last_error.unwrap_or_else(|| FeishuError::api("飞书接口暂时不可用")))
    }

    pub async fn fetch_document(&self, document_id: &str) -> Result<DocumentPayload, FeishuError> {
        let meta_url = format!("{OPEN_API}/docx/v1/documents/{document_id}");
        let meta = self.get_json(&meta_url, &[]).await?;
        let doc = meta.get("document").cloned().unwrap_or(Value::Null);
        let mut title = doc
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let mut blocks = Vec::new();
        let mut page_token = String::new();
        loop {
            let blocks_url = format!("{OPEN_API}/docx/v1/documents/{document_id}/blocks");
            let mut query = vec![
                ("page_size", "500".to_string()),
                ("document_revision_id", "-1".to_string()),
            ];
            if !page_token.is_empty() {
                query.push(("page_token", page_token.clone()));
            }
            let data = self.get_json(&blocks_url, &query).await?;
            let items = data
                .get("items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for item in items {
                let block: RawBlock = serde_json::from_value(item)
                    .map_err(|e| FeishuError::api(format!("无法解析飞书文档块：{e}")))?;
                blocks.push(block);
            }
            let has_more = data.get("has_more").and_then(Value::as_bool).unwrap_or(false);
            page_token = data
                .get("page_token")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if !has_more || page_token.is_empty() {
                break;
            }
        }

        if title.trim().is_empty() {
            if let Some(root) = blocks.iter().find(|b| b.block_type == 1) {
                if let Some(elements) = root
                    .rest
                    .get("page")
                    .and_then(|v| v.get("elements"))
                    .and_then(Value::as_array)
                {
                    title = elements
                        .iter()
                        .filter_map(|e| {
                            e.get("text_run")
                                .and_then(|r| r.get("content"))
                                .and_then(Value::as_str)
                        })
                        .collect::<String>();
                }
            }
        }
        if title.trim().is_empty() {
            title = "未命名文档".into();
        }
        Ok(DocumentPayload {
            title,
            blocks,
        })
    }

    pub async fn temporary_media_urls(
        &self,
        tokens: &[String],
    ) -> Result<HashMap<String, String>, FeishuError> {
        let mut urls = HashMap::new();
        for chunk in tokens.chunks(5) {
            let url = format!("{OPEN_API}/drive/v1/medias/batch_get_tmp_download_url");
            let query: Vec<(&str, String)> = chunk
                .iter()
                .map(|t| ("file_tokens", t.clone()))
                .collect();
            let data = self.get_json(&url, &query).await?;
            let list = data
                .get("tmp_download_urls")
                .or_else(|| data.get("tmp_download_url"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for item in list {
                let token = item
                    .get("file_token")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let download = item
                    .get("tmp_download_url")
                    .or_else(|| item.get("download_url"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if !token.is_empty() && !download.is_empty() {
                    urls.insert(token.to_string(), download.to_string());
                }
            }
        }
        Ok(urls)
    }

    pub async fn download_media_direct(
        &self,
        file_token: &str,
    ) -> Result<(Vec<u8>, String), FeishuError> {
        let url = format!("{OPEN_API}/drive/v1/medias/{file_token}/download");
        let resp = self
            .http
            .get(&url)
            .bearer_auth(self.token)
            .send()
            .await
            .map_err(|e| FeishuError::network(format!("直接下载飞书图片失败：{e}")))?;
        let status = resp.status();
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| FeishuError::network(format!("读取飞书图片数据失败：{e}")))?;
        if status.is_success() && !content_type.contains("application/json") {
            return Ok((bytes.to_vec(), content_type));
        }
        let data: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        let code = data.get("code").and_then(Value::as_i64);
        let message = data.get("msg").and_then(Value::as_str);
        if status == StatusCode::UNAUTHORIZED {
            return Err(FeishuError::auth(
                "auth_expired",
                format!(
                    "飞书图片下载授权已失效（HTTP {status}，错误码 {}：{}）",
                    code.unwrap_or(-1),
                    message.unwrap_or("未返回错误说明")
                ),
            ));
        }
        let detail = match (code, message) {
            (Some(code), Some(message)) if code != 0 => {
                format!("HTTP {status}，错误码 {code}：{message}")
            }
            _ => format!("HTTP {status}"),
        };
        Err(FeishuError::new(
            "media_download_denied",
            format!(
                "飞书拒绝下载该图片（{detail}）。这通常表示文档所有者没有开放下载/复制权限，或当前授权客户端缺少素材下载权限"
            ),
        ))
    }
}

pub async fn download_media(
    http: &reqwest::Client,
    url: &str,
) -> Result<(Vec<u8>, String), FeishuError> {
    let resp = http
        .get(url)
        .send()
        .await
        .map_err(|e| FeishuError::network(format!("下载飞书图片失败：{e}")))?;
    if !resp.status().is_success() {
        return Err(FeishuError::network(format!(
            "下载飞书图片失败（HTTP {}）",
            resp.status()
        )));
    }
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| FeishuError::network(format!("读取飞书图片数据失败：{e}")))?;
    Ok((bytes.to_vec(), content_type))
}

pub fn image_extension(content_type: &str, bytes: &[u8]) -> &'static str {
    if content_type.contains("png") || bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "png"
    } else if content_type.contains("jpeg") || content_type.contains("jpg") || bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        "jpg"
    } else if content_type.contains("gif") || bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "gif"
    } else if content_type.contains("webp") || (bytes.len() > 12 && &bytes[8..12] == b"WEBP") {
        "webp"
    } else if content_type.contains("svg") || bytes.starts_with(b"<svg") || bytes.starts_with(b"<?xml") {
        "svg"
    } else if content_type.contains("bmp") || bytes.starts_with(b"BM") {
        "bmp"
    } else {
        "bin"
    }
}
