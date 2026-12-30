use super::error::FeishuError;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversionRecord {
    pub id: String,
    pub document_id: String,
    pub url: String,
    pub title: String,
    pub output_path: String,
    pub converted_at: i64,
    pub converted_at_text: String,
    pub version_no: u32,
    pub bytes: u64,
    #[serde(default)]
    pub image_count: u32,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct FeishuSettings {
    pub output_dir: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    pub history: Vec<ConversionRecord>,
    pub output_dir: String,
    pub custom_output_dir: bool,
}

fn data_dir(app: &AppHandle) -> Result<PathBuf, FeishuError> {
    let dir = app
        .path()
        .app_local_data_dir()
        .map_err(|e| FeishuError::storage(format!("无法定位应用数据目录：{e}")))?;
    fs::create_dir_all(&dir)
        .map_err(|e| FeishuError::storage(format!("无法创建应用数据目录：{e}")))?;
    Ok(dir)
}

fn history_path(app: &AppHandle) -> Result<PathBuf, FeishuError> {
    Ok(data_dir(app)?.join("feishu-history.json"))
}

fn settings_path(app: &AppHandle) -> Result<PathBuf, FeishuError> {
    Ok(data_dir(app)?.join("feishu-settings.json"))
}

pub fn load_history(app: &AppHandle) -> Result<Vec<ConversionRecord>, FeishuError> {
    let path = history_path(app)?;
    if !path.exists() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(&path)
        .map_err(|e| FeishuError::storage(format!("无法读取转换历史：{e}")))?;
    let mut items: Vec<ConversionRecord> = serde_json::from_str(&raw).unwrap_or_default();
    items.sort_by(|a, b| b.converted_at.cmp(&a.converted_at));
    Ok(items)
}

pub fn save_history(app: &AppHandle, history: &[ConversionRecord]) -> Result<(), FeishuError> {
    let path = history_path(app)?;
    let raw = serde_json::to_string_pretty(history)
        .map_err(|e| FeishuError::storage(format!("无法编码转换历史：{e}")))?;
    fs::write(&path, raw).map_err(|e| FeishuError::storage(format!("无法保存转换历史：{e}")))
}

pub fn load_settings(app: &AppHandle) -> Result<FeishuSettings, FeishuError> {
    let path = settings_path(app)?;
    if !path.exists() {
        return Ok(FeishuSettings::default());
    }
    let raw = fs::read_to_string(&path)
        .map_err(|e| FeishuError::storage(format!("无法读取转换设置：{e}")))?;
    Ok(serde_json::from_str(&raw).unwrap_or_default())
}

pub fn save_settings(app: &AppHandle, settings: &FeishuSettings) -> Result<(), FeishuError> {
    let path = settings_path(app)?;
    let raw = serde_json::to_string_pretty(settings)
        .map_err(|e| FeishuError::storage(format!("无法编码转换设置：{e}")))?;
    fs::write(&path, raw).map_err(|e| FeishuError::storage(format!("无法保存转换设置：{e}")))
}

pub fn default_output_dir(app: &AppHandle) -> Result<PathBuf, FeishuError> {
    let base = app
        .path()
        .download_dir()
        .or_else(|_| app.path().document_dir())
        .or_else(|_| app.path().home_dir())
        .map_err(|e| FeishuError::storage(format!("无法确定默认保存目录：{e}")))?;
    Ok(base.join("MarkLite").join("飞书导入"))
}

pub fn effective_output_dir(app: &AppHandle) -> Result<(PathBuf, bool), FeishuError> {
    let settings = load_settings(app)?;
    if let Some(custom) = settings.output_dir.filter(|s| !s.trim().is_empty()) {
        Ok((PathBuf::from(custom), true))
    } else {
        Ok((default_output_dir(app)?, false))
    }
}

pub fn sanitize_title(title: &str) -> String {
    let mut cleaned = String::with_capacity(title.len());
    let mut last_space = false;
    for ch in title.chars() {
        let bad = ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*');
        let mapped = if bad { '_' } else { ch };
        let is_space = mapped.is_whitespace();
        if is_space {
            if !last_space {
                cleaned.push(' ');
            }
            last_space = true;
        } else {
            cleaned.push(mapped);
            last_space = false;
        }
    }
    let mut cleaned = cleaned.trim().trim_end_matches(['.', ' ']).to_string();
    if cleaned.chars().count() > 96 {
        cleaned = cleaned.chars().take(96).collect::<String>().trim_end_matches(['.', ' ']).to_string();
    }
    if cleaned.is_empty() {
        cleaned = "未命名文档".into();
    }
    let upper = cleaned.to_ascii_uppercase();
    let reserved = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9" | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9");
    if reserved {
        format!("_{cleaned}")
    } else {
        cleaned
    }
}

pub fn choose_output_path(base_dir: &Path, title: &str, has_prior: bool, timestamp: &str) -> PathBuf {
    let base = sanitize_title(title);
    let mut candidate = if has_prior {
        base_dir.join(format!("{base}_{timestamp}.md"))
    } else {
        base_dir.join(format!("{base}.md"))
    };
    if !candidate.exists() {
        return candidate;
    }
    if !has_prior {
        candidate = base_dir.join(format!("{base}_{timestamp}.md"));
        if !candidate.exists() {
            return candidate;
        }
    }
    let stem = candidate.file_stem().and_then(|s| s.to_str()).unwrap_or(&base).to_string();
    for n in 2..10_000u32 {
        let next = base_dir.join(format!("{stem}_{n}.md"));
        if !next.exists() {
            return next;
        }
    }
    candidate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_windows_and_macos_names() {
        assert_eq!(sanitize_title("  年度/报告: A?B  "), "年度_报告_ A_B");
        assert_eq!(sanitize_title("CON"), "_CON");
        assert_eq!(sanitize_title("..."), "未命名文档");
    }

    #[test]
    fn repeat_conversion_gets_timestamp_without_overwrite() {
        let dir = std::env::temp_dir().join(format!("marklite-feishu-name-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let first = choose_output_path(&dir, "年度报告", false, "20261230172233");
        assert_eq!(first.file_name().unwrap(), "年度报告.md");
        fs::write(&first, "v1").unwrap();
        let second = choose_output_path(&dir, "年度报告", true, "20261230172233");
        assert_eq!(second.file_name().unwrap(), "年度报告_20261230172233.md");
        fs::write(&second, "v2").unwrap();
        let third = choose_output_path(&dir, "年度报告", true, "20261230172233");
        assert_eq!(third.file_name().unwrap(), "年度报告_20261230172233_2.md");
        assert_eq!(fs::read_to_string(&first).unwrap(), "v1");
        let _ = fs::remove_dir_all(&dir);
    }
}
