use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Deserialize)]
pub struct RawBlock {
    #[serde(default)]
    pub block_id: String,
    #[serde(default)]
    pub children: Vec<String>,
    pub block_type: i32,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

#[derive(Debug, Clone)]
pub struct RenderedMarkdown {
    pub markdown: String,
    pub warnings: Vec<String>,
}

pub fn collect_image_tokens(blocks: &[RawBlock]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut tokens = Vec::new();
    for block in blocks {
        if block.block_type != 27 {
            continue;
        }
        if let Some(token) = block
            .rest
            .get("image")
            .and_then(|v| v.get("token"))
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
        {
            if seen.insert(token.to_string()) {
                tokens.push(token.to_string());
            }
        }
    }
    tokens
}

pub fn render_markdown(
    title: &str,
    blocks: &[RawBlock],
    images: &HashMap<String, String>,
) -> RenderedMarkdown {
    let map: HashMap<&str, &RawBlock> = blocks
        .iter()
        .map(|b| (b.block_id.as_str(), b))
        .collect();
    let root = blocks.iter().find(|b| b.block_type == 1);
    let mut renderer = Renderer {
        blocks: &map,
        images,
        warnings: Vec::new(),
        visited: HashSet::new(),
    };
    let body = match root {
        Some(page) => {
            let ids = page.children.clone();
            renderer.render_children(&ids, 0).join("\n\n")
        }
        None => {
            renderer
                .warnings
                .push("文档中没有找到页面根块，已按返回顺序转换".into());
            let mut parts = Vec::new();
            for b in blocks.iter().filter(|b| b.block_type != 1) {
                if let Some(s) = renderer.render_block(b, 0) {
                    parts.push(s);
                }
            }
            parts.join("\n\n")
        }
    };
    let clean_title = title.replace(['\r', '\n'], " ").trim().to_string();
    let clean_title = if clean_title.is_empty() {
        "未命名文档".to_string()
    } else {
        clean_title
    };
    let markdown = if body.trim().is_empty() {
        format!("# {}\n", escape_block_start(&clean_title))
    } else {
        format!("# {}\n\n{}\n", escape_block_start(&clean_title), body.trim_end())
    };
    let mut seen = HashSet::new();
    renderer.warnings.retain(|w| seen.insert(w.clone()));
    RenderedMarkdown {
        markdown,
        warnings: renderer.warnings,
    }
}

struct Renderer<'a> {
    blocks: &'a HashMap<&'a str, &'a RawBlock>,
    images: &'a HashMap<String, String>,
    warnings: Vec<String>,
    visited: HashSet<String>,
}

impl<'a> Renderer<'a> {
    fn render_children(&mut self, ids: &[String], depth: usize) -> Vec<String> {
        ids.iter()
            .filter_map(|id| {
                self.blocks
                    .get(id.as_str())
                    .and_then(|b| self.render_block(b, depth))
            })
            .filter(|s| !s.trim().is_empty())
            .collect()
    }

    fn render_block(&mut self, block: &'a RawBlock, depth: usize) -> Option<String> {
        if !block.block_id.is_empty() && !self.visited.insert(block.block_id.clone()) {
            return None;
        }
        let kind = block.block_type;
        let text = |key: &str| self.inline_elements(block, key);
        let mut out = match kind {
            1 | 32 => return None,
            2 => text("text"),
            3..=11 => {
                let level = (kind - 2) as usize;
                let inline = text(&format!("heading{level}"));
                if inline.is_empty() {
                    String::new()
                } else if level <= 6 {
                    format!("{} {}", "#".repeat(level), inline)
                } else {
                    format!("**{}**", inline)
                }
            }
            12 => self.list_item("- ", text("bullet"), block, depth),
            13 => self.list_item("1. ", text("ordered"), block, depth),
            14 => self.code_block(block),
            15 => {
                let q = text("quote");
                prefix_lines("> ", &q)
            }
            16 => {
                let eq = self
                    .prop(block, "equation")
                    .and_then(|v| v.get("content"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if eq.trim().is_empty() {
                    String::new()
                } else {
                    format!("$$\n{}\n$$", eq.trim())
                }
            }
            17 => {
                let done = self
                    .prop(block, "todo")
                    .and_then(|v| v.get("style"))
                    .and_then(|v| v.get("done"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                self.list_item(
                    if done { "- [x] " } else { "- [ ] " },
                    text("todo"),
                    block,
                    depth,
                )
            }
            19 => self.callout(block, depth),
            22 => "---".into(),
            23 => {
                let name = self
                    .prop(block, "file")
                    .and_then(|v| v.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("未命名附件");
                self.warnings
                    .push("文档包含附件，首版仅保留附件名称，不下载附件文件".into());
                format!("> 📎 附件：{name}")
            }
            24 | 25 => self.render_children(&block.children, depth).join("\n\n"),
            27 => self.image_block(block),
            31 => self.table(block),
            34 => {
                let inner = self.render_children(&block.children, depth).join("\n\n");
                prefix_lines("> ", &inner)
            }
            other => {
                self.warnings.push(format!(
                    "暂不支持飞书内容块类型 {other}，已在 Markdown 中保留提示位置"
                ));
                format!("> ⚠️ 此处包含 MarkLite 暂未支持的飞书内容块（类型 {other}）")
            }
        };
        if matches!(kind, 24 | 25 | 34) {
            return Some(out);
        }
        if kind != 31 && !block.children.is_empty() && !matches!(kind, 12 | 13 | 17 | 19) {
            let children = self.render_children(&block.children, depth + 1);
            if !children.is_empty() {
                if !out.is_empty() {
                    out.push_str("\n\n");
                }
                out.push_str(&children.join("\n\n"));
            }
        }
        Some(out)
    }

    fn prop(&self, block: &'a RawBlock, key: &str) -> Option<&'a Value> {
        block.rest.get(key)
    }

    fn inline_elements(&self, block: &RawBlock, key: &str) -> String {
        let Some(elements) = self
            .prop(block, key)
            .and_then(|v| v.get("elements"))
            .and_then(Value::as_array)
        else {
            return String::new();
        };
        elements.iter().filter_map(render_element).collect::<Vec<_>>().join("").trim().to_string()
    }

    fn raw_elements(&self, block: &RawBlock, key: &str) -> String {
        let Some(elements) = self
            .prop(block, key)
            .and_then(|v| v.get("elements"))
            .and_then(Value::as_array)
        else {
            return String::new();
        };
        let mut out = String::new();
        for e in elements {
            if let Some(content) = e
                .get("text_run")
                .and_then(|v| v.get("content"))
                .and_then(Value::as_str)
            {
                out.push_str(content);
            } else if let Some(content) = e
                .get("equation")
                .and_then(|v| v.get("content"))
                .and_then(Value::as_str)
            {
                out.push_str(content);
            } else if let Some(content) = e
                .get("mention_doc")
                .and_then(|v| v.get("title"))
                .and_then(Value::as_str)
            {
                out.push_str(content);
            }
        }
        out
    }

    fn list_item(&mut self, prefix: &str, inline: String, block: &'a RawBlock, depth: usize) -> String {
        let indent = "  ".repeat(depth);
        let mut result = if inline.is_empty() {
            format!("{indent}{}", prefix.trim_end())
        } else {
            format!("{indent}{prefix}{inline}")
        };
        if !block.children.is_empty() {
            let mut nested = self.render_children(&block.children, depth + 1);
            if !nested.is_empty() {
                result.push('\n');
                result.push_str(&nested.drain(..).collect::<Vec<_>>().join("\n"));
            }
        }
        result
    }

    fn code_block(&self, block: &RawBlock) -> String {
        let content = self.raw_elements(block, "code");
        let content = content.trim_end_matches(['\r', '\n']);
        let max_run = longest_backtick_run(content);
        let fence = "`".repeat((max_run + 1).max(3));
        let language = self
            .prop(block, "code")
            .and_then(|v| v.get("style"))
            .and_then(|v| v.get("language"))
            .map(normalize_language)
            .unwrap_or_default();
        format!("{fence}{language}\n{content}\n{fence}")
    }

    fn callout(&mut self, block: &'a RawBlock, depth: usize) -> String {
        let title = self.inline_elements(block, "callout");
        let inner = self.render_children(&block.children, depth + 1).join("\n\n");
        let mut body = String::from("> [!NOTE]");
        if !title.is_empty() {
            body.push(' ');
            body.push_str(&title);
        }
        if !inner.is_empty() {
            body.push('\n');
            body.push_str(&prefix_lines("> ", &inner));
        }
        body
    }

    fn image_block(&mut self, block: &RawBlock) -> String {
        let token = self
            .prop(block, "image")
            .and_then(|v| v.get("token"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        if token.is_empty() {
            self.warnings.push("发现一个没有 token 的图片块".into());
            return "> ⚠️ 此处的飞书图片缺少资源标识，未能下载".into();
        }
        match self.images.get(token) {
            Some(path) => {
                if path.contains(char::is_whitespace) {
                    format!("![图片](<{path}>)")
                } else {
                    format!("![图片]({path})")
                }
            }
            None => {
                format!("> ⚠️ 飞书图片未能下载（资源标识：{token}）")
            }
        }
    }

    fn table(&mut self, block: &'a RawBlock) -> String {
        let Some(table) = self.prop(block, "table") else {
            self.warnings.push("发现无法识别的表格结构".into());
            return "> ⚠️ 此处的飞书表格结构无法识别".into();
        };
        let property = table.get("property");
        let mut cols = property
            .and_then(|v| v.get("column_size"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        let mut rows = property
            .and_then(|v| v.get("row_size"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        let mut cells: Vec<String> = if !block.children.is_empty() {
            block.children.clone()
        } else {
            table
                .get("cells")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default()
        };
        if cols == 0 && !cells.is_empty() {
            cols = cells.len();
        }
        if rows == 0 && cols > 0 {
            rows = cells.len().div_ceil(cols);
        }
        if rows == 0 || cols == 0 {
            self.warnings.push("发现空表格或无法确定行列数的表格".into());
            return "> ⚠️ 此处的飞书表格为空或结构无法识别".into();
        }
        cells.resize(rows * cols, String::new());
        let mut matrix: Vec<Vec<String>> = Vec::with_capacity(rows);
        for r in 0..rows {
            let mut row = Vec::with_capacity(cols);
            for c in 0..cols {
                let id = &cells[r * cols + c];
                let raw = self.render_table_cell(id);
                row.push(raw);
            }
            matrix.push(row);
        }
        let width = cols.max(1);
        let mut lines = Vec::new();
        lines.push(format!("| {} |", matrix[0].join(" | ")));
        lines.push(format!("| {} |", vec!["---"; width].join(" | ")));
        for row in matrix.iter().skip(1) {
            lines.push(format!("| {} |", row.join(" | ")));
        }
        lines.join("\n")
    }

    fn render_table_cell(&mut self, id: &str) -> String {
        let Some(cell) = self.blocks.get(id).copied() else {
            return String::new();
        };
        if !cell.block_id.is_empty() {
            self.visited.insert(cell.block_id.clone());
        }
        let parts = self.render_children(&cell.children, 0);
        let value = parts.join("<br>").replace('|', "\\|").replace(['\r', '\n'], "<br>");
        value.trim().to_string()
    }
}

fn render_element(element: &Value) -> Option<String> {
    if let Some(run) = element.get("text_run") {
        let content = run.get("content").and_then(Value::as_str).unwrap_or_default();
        if content.is_empty() {
            return Some(String::new());
        }
        let style = run.get("text_element_style");
        let flag = |name: &str| {
            style
                .and_then(|s| s.get(name))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        };
        let inline_code = flag("inline_code");
        let mut out = if inline_code {
            format_inline_code(content)
        } else {
            escape_inline(&content.replace(['\r', '\n'], " "))
        };
        if flag("strikethrough") && !inline_code {
            out = format!("~~{out}~~");
        }
        if flag("italic") && !inline_code {
            out = format!("*{out}*");
        }
        if flag("bold") && !inline_code {
            out = format!("**{out}**");
        }
        if flag("underline") && !inline_code {
            out = format!("<u>{out}</u>");
        }
        if let Some(url) = style
            .and_then(|s| s.get("link"))
            .and_then(|l| l.get("url"))
            .and_then(Value::as_str)
            .filter(|u| !u.is_empty())
        {
            out = format!("[{out}](<{url}>)");
        }
        return Some(out);
    }
    if let Some(doc) = element.get("mention_doc") {
        let title = doc.get("title").and_then(Value::as_str).unwrap_or("飞书文档");
        let url = doc.get("url").and_then(Value::as_str).unwrap_or_default();
        return Some(if url.is_empty() {
            escape_inline(title)
        } else {
            format!("[{}](<{}>)", escape_inline(title), url)
        });
    }
    if let Some(eq) = element.get("equation").and_then(|v| v.get("content")).and_then(Value::as_str) {
        return Some(format!("${eq}$"));
    }
    if let Some(user) = element.get("mention_user") {
        let name = user
            .get("name")
            .or_else(|| user.get("user_id"))
            .and_then(Value::as_str)
            .unwrap_or("用户");
        return Some(format!("@{}", escape_inline(name)));
    }
    // Unknown inline element types are skipped, while block-level unknown types are reported.
    None
}

fn escape_inline(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 8);
    for ch in value.chars() {
        if matches!(ch, '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '~') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn escape_block_start(value: &str) -> String {
    let escaped = escape_inline(value);
    if escaped.starts_with('#') || escaped.starts_with('>') || escaped.starts_with('-') {
        format!("\\{escaped}")
    } else {
        escaped
    }
}

fn format_inline_code(value: &str) -> String {
    let max_run = longest_backtick_run(value);
    let ticks = "`".repeat((max_run + 1).max(1));
    if value.starts_with('`') || value.ends_with('`') {
        format!("{ticks} {value} {ticks}")
    } else {
        format!("{ticks}{value}{ticks}")
    }
}

fn longest_backtick_run(value: &str) -> usize {
    let mut longest = 0usize;
    let mut current = 0usize;
    for ch in value.chars() {
        if ch == '`' {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    longest
}

fn prefix_lines(prefix: &str, value: &str) -> String {
    value
        .lines()
        .map(|line| {
            if line.trim().is_empty() {
                prefix.trim_end().to_string()
            } else {
                format!("{prefix}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn normalize_language(value: &Value) -> String {
    let raw = match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return String::new(),
    };
    let lower = raw.to_ascii_lowercase();
    match lower.as_str() {
        "plaintext" | "plain text" | "plain" | "1" => "text".into(),
        "javascript" | "js" | "3" => "javascript".into(),
        "typescript" | "ts" | "4" => "typescript".into(),
        "python" | "py" | "5" => "python".into(),
        "java" | "6" => "java".into(),
        "go" | "golang" | "7" => "go".into(),
        "rust" | "rs" | "8" => "rust".into(),
        "shell" | "bash" | "sh" | "9" => "bash".into(),
        "sql" | "10" => "sql".into(),
        "json" | "11" => "json".into(),
        "xml" | "html" | "12" => "html".into(),
        "css" | "13" => "css".into(),
        "c++" | "cpp" => "cpp".into(),
        "c#" | "csharp" => "csharp".into(),
        _ => {
            if !raw.is_empty()
                && raw.len() <= 24
                && raw.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '#' | '-' | '_'))
            {
                lower
            } else {
                String::new()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn block(value: Value) -> RawBlock {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn renders_common_blocks_and_table() {
        let blocks = vec![
            block(json!({"block_id":"root","block_type":1,"children":["h","p","list","code","table"],"page":{"elements":[{"text_run":{"content":"测试文档"}}]}})),
            block(json!({"block_id":"h","block_type":3,"heading1":{"elements":[{"text_run":{"content":"一级标题","text_element_style":{"bold":true}}}]}})),
            block(json!({"block_id":"p","block_type":2,"text":{"elements":[{"text_run":{"content":"普通文字 "}},{"text_run":{"content":"链接","text_element_style":{"link":{"url":"https://example.com/a b"}}}}]}})),
            block(json!({"block_id":"list","block_type":12,"bullet":{"elements":[{"text_run":{"content":"条目一"}}]},"children":["todo"]})),
            block(json!({"block_id":"todo","block_type":17,"todo":{"elements":[{"text_run":{"content":"子任务"}}],"style":{"done":true}}})),
            block(json!({"block_id":"code","block_type":14,"code":{"style":{"language":"PlainText"},"elements":[{"text_run":{"content":"fn main() {\n  println!(\"hi\");\n}"}}]}})),
            block(json!({"block_id":"table","block_type":31,"table":{"property":{"row_size":2,"column_size":2},"cells":["c1","c2","c3","c4"]}})),
            block(json!({"block_id":"c1","block_type":32,"children":["c1p"]})),
            block(json!({"block_id":"c1p","block_type":2,"text":{"elements":[{"text_run":{"content":"列A"}}]}})),
            block(json!({"block_id":"c2","block_type":32,"children":["c2p"]})),
            block(json!({"block_id":"c2p","block_type":2,"text":{"elements":[{"text_run":{"content":"列B"}}]}})),
            block(json!({"block_id":"c3","block_type":32,"children":["c3p"]})),
            block(json!({"block_id":"c3p","block_type":2,"text":{"elements":[{"text_run":{"content":"a|b"}}]}})),
            block(json!({"block_id":"c4","block_type":32,"children":["c4p"]})),
            block(json!({"block_id":"c4p","block_type":2,"text":{"elements":[{"text_run":{"content":"值"}}]}})),
        ];
        let out = render_markdown("测试文档", &blocks, &HashMap::new());
        assert!(out.markdown.starts_with("# 测试文档\n\n# 一级标题"));
        assert!(out.markdown.contains("[链接](<https://example.com/a b>)"));
        assert!(out.markdown.contains("- 条目一\n  - [x] 子任务"));
        assert!(out.markdown.contains("```text\nfn main()"));
        assert!(out.markdown.contains("| 列A | 列B |\n| --- | --- |\n| a\\|b | 值 |"));
        assert!(out.warnings.is_empty());
    }

    #[test]
    fn reports_unknown_blocks_and_missing_images() {
        let blocks = vec![
            block(json!({"block_id":"root","block_type":1,"children":["img","unknown"]})),
            block(json!({"block_id":"img","block_type":27,"image":{"token":"img_tok"}})),
            block(json!({"block_id":"unknown","block_type":999})),
        ];
        assert_eq!(collect_image_tokens(&blocks), vec!["img_tok"]);
        let out = render_markdown("T", &blocks, &HashMap::new());
        assert!(out.markdown.contains("资源标识：img_tok"));
        assert!(out.markdown.contains("类型 999"));
        assert_eq!(out.warnings.len(), 1);
    }
}
