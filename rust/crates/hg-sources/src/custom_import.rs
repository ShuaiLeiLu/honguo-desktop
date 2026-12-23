//! Custom source import/export compatible with `src/native/custom-source-import.js`
//! and `validateSource` in `custom-source.js`.

use crate::web_guard::is_public_media_url;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::OnceLock;
use url::Url;

pub const MAX_IMPORT_FILE_BYTES: usize = 1024 * 1024;
pub const MAX_CUSTOM_SOURCES: usize = 100;
pub const MAX_INVALID_DETAILS: usize = 20;

fn non_cms_prefix() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^(?:csp_|clan://|assets://|file://|js:|py:|jar:)").unwrap())
}
fn url_pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)https?://[^\s"'<>|]+"#).unwrap())
}
fn tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<[^>]*>").unwrap())
}
fn whitespace_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+").unwrap())
}
fn uuid_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$").unwrap()
    })
}

fn plain_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => tag_re().replace_all(s, "").trim().to_string(),
        _ => String::new(),
    }
}

fn plain_text_str(value: &str) -> String {
    tag_re().replace_all(value, "").trim().to_string()
}

fn sanitize_label(value: &str, fallback: &str) -> String {
    let redacted = Regex::new(r"(?i)https?://[^@\s]+@")
        .unwrap()
        .replace_all(value, "https://***@");
    let collapsed = whitespace_re()
        .replace_all(&redacted, " ")
        .trim()
        .to_string();
    if collapsed.is_empty() {
        return fallback.to_string();
    }
    if collapsed.chars().count() > 48 {
        let prefix: String = collapsed.chars().take(48).collect();
        format!("{prefix}…")
    } else {
        collapsed
    }
}

pub fn sanitize_label_value(value: Option<&Value>, fallback: &str) -> String {
    let text = match value {
        Some(Value::String(s)) => plain_text_str(s),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    sanitize_label(&text, fallback)
}

pub fn default_name_from_url(raw_url: &str) -> String {
    match Url::parse(raw_url) {
        Ok(parsed) => {
            let host = parsed.host_str().unwrap_or("");
            let stripped = host.strip_prefix("www.").unwrap_or(host);
            let clipped: String = stripped.chars().take(80).collect();
            if clipped.is_empty() {
                "未命名来源".to_string()
            } else {
                clipped
            }
        }
        Err(_) => "未命名来源".to_string(),
    }
}

pub fn normalize_url_key(href: &str) -> Result<String, String> {
    let parsed = Url::parse(href).map_err(|e| e.to_string())?;
    let path = parsed.path();
    let trimmed_path = if path.trim_end_matches('/').is_empty() {
        "/".to_string()
    } else {
        path.trim_end_matches('/').to_string()
    };
    let host = parsed.host_str().unwrap_or("").to_lowercase();
    Ok(format!(
        "{}//{}{}{}",
        parsed.scheme(),
        host,
        trimmed_path,
        parsed.query().map(|q| format!("?{q}")).unwrap_or_default()
    ))
}

fn parse_enabled_flag(value: Option<&Value>) -> Option<bool> {
    match value {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::Number(n)) => Some(n.as_f64().map(|x| x != 0.0).unwrap_or(true)),
        Some(Value::String(s)) => {
            let token = s.trim().to_lowercase();
            if [
                "false", "0", "no", "off", "disabled", "停用", "禁用", "关闭",
            ]
            .contains(&token.as_str())
            {
                Some(false)
            } else if ["true", "1", "yes", "on", "enabled", "启用", "开启"]
                .contains(&token.as_str())
            {
                Some(true)
            } else {
                None
            }
        }
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub struct DraftSource {
    pub id: Option<String>,
    pub name: String,
    pub url: String,
    pub enabled: bool,
}

pub fn validate_source(draft: &Value) -> Result<DraftSource, String> {
    let Some(obj) = draft.as_object() else {
        return Err("自定义源配置无效".to_string());
    };
    let validated_id = match obj.get("id").filter(|v| !v.is_null()) {
        None => None,
        Some(id) => {
            let id_text = match id {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            };
            if !uuid_re().is_match(&id_text) {
                return Err("自定义源编号无效".to_string());
            }
            Some(id_text.to_lowercase())
        }
    };
    let name = match obj.get("name") {
        Some(Value::String(s)) => plain_text_str(s),
        _ => String::new(),
    };
    if name.is_empty() || name.chars().count() > 80 {
        return Err("来源名称需为 1 至 80 个字符".to_string());
    }
    let Some(Value::String(raw_url)) = obj.get("url") else {
        return Err("接口需为不含账号密码的公网 HTTP 或 HTTPS 地址".to_string());
    };
    if raw_url.chars().count() > 4096 || !is_public_media_url(raw_url) {
        return Err("接口需为不含账号密码的公网 HTTP 或 HTTPS 地址".to_string());
    }
    let mut url = Url::parse(raw_url)
        .map_err(|_| "接口需为不含账号密码的公网 HTTP 或 HTTPS 地址".to_string())?;
    if url.path() == "/" {
        let _ = url.set_path("/api.php/provide/vod/");
    }
    url.set_fragment(None);
    let enabled = !matches!(obj.get("enabled"), Some(Value::Bool(false)));
    Ok(DraftSource {
        id: validated_id,
        name,
        url: url.to_string(),
        enabled,
    })
}

#[derive(Clone, Debug)]
pub struct ExtractedRecord {
    pub name: String,
    pub url: String,
    pub enabled: Option<bool>,
    pub skip_reason: Option<String>,
    pub label: String,
    pub source_index: String,
}

fn extract_object_record(entry: &Value, fallback_key: &str) -> ExtractedRecord {
    let index_default = if fallback_key.is_empty() {
        "未命名条目".to_string()
    } else {
        fallback_key.to_string()
    };
    if let Value::String(raw) = entry {
        let trimmed = raw.trim();
        if non_cms_prefix().is_match(trimmed) {
            return ExtractedRecord {
                name: String::new(),
                url: String::new(),
                enabled: None,
                skip_reason: Some("不支持插件或非苹果 CMS V10 接口".into()),
                label: sanitize_label(
                    &if fallback_key.is_empty() {
                        trimmed.to_string()
                    } else {
                        fallback_key.to_string()
                    },
                    "未命名条目",
                ),
                source_index: String::new(),
            };
        }
        let Some(found) = url_pattern().find(trimmed) else {
            return ExtractedRecord {
                name: String::new(),
                url: String::new(),
                enabled: None,
                skip_reason: Some("缺少有效的 HTTP 或 HTTPS 接口地址".into()),
                label: sanitize_label(&index_default, "未命名条目"),
                source_index: String::new(),
            };
        };
        let url = found.as_str().to_string();
        let name = {
            let p = plain_text_str(fallback_key);
            if p.is_empty() {
                default_name_from_url(&url)
            } else {
                p
            }
        };
        return ExtractedRecord {
            name,
            url,
            enabled: None,
            skip_reason: None,
            label: String::new(),
            source_index: String::new(),
        };
    }
    let Some(obj) = entry.as_object() else {
        return ExtractedRecord {
            name: String::new(),
            url: String::new(),
            enabled: None,
            skip_reason: Some("条目格式无效".into()),
            label: sanitize_label(fallback_key, "未命名条目"),
            source_index: String::new(),
        };
    };
    let raw_type = obj.get("type");
    let raw_api = [
        obj.get("url"),
        obj.get("api"),
        obj.get("apiUrl"),
        obj.get("api_url"),
        obj.get("endpoint"),
    ]
    .into_iter()
    .flatten()
    .find(|v| !v.is_null());
    // Match JS nullish fallback semantics: non-null name/title/label wins; fallbackKey only if undefined/null.
    let raw_name_value = obj
        .get("name")
        .or_else(|| obj.get("title"))
        .or_else(|| obj.get("label"))
        .filter(|v| !v.is_null())
        .or_else(|| {
            if !fallback_key.is_empty() {
                Some(&Value::Null)
            } else {
                None
            }
        })
        .or_else(|| obj.get("key"));
    let display_name_raw = {
        if !fallback_key.is_empty()
            && obj.get("name").map(|v| v.is_null()).unwrap_or(true)
            && obj.get("title").map(|v| v.is_null()).unwrap_or(true)
            && obj.get("label").map(|v| v.is_null()).unwrap_or(true)
        {
            Some(fallback_key.to_string())
        } else {
            raw_name_value.map(|v| match v {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            })
        }
    };
    let label_raw = display_name_raw.clone().unwrap_or_default();
    let label = sanitize_label(
        if label_raw.is_empty() {
            fallback_key
        } else {
            &label_raw
        },
        "未命名条目",
    );
    let type_blocked = matches!(raw_type, Some(Value::Number(n)) if n.as_f64() == Some(3.0) || n.as_f64() == Some(4.0))
        || matches!(raw_type, Some(Value::String(s)) if s == "3" || s == "4");
    let jar_without_api = obj
        .get("jar")
        .and_then(Value::as_str)
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
        && raw_api.is_none();
    if type_blocked || jar_without_api {
        return ExtractedRecord {
            name: String::new(),
            url: String::new(),
            enabled: None,
            skip_reason: Some("不支持插件或非苹果 CMS V10 接口".into()),
            label,
            source_index: String::new(),
        };
    }
    let Some(Value::String(raw_api_str)) = raw_api else {
        return ExtractedRecord {
            name: String::new(),
            url: String::new(),
            enabled: None,
            skip_reason: Some("缺少接口地址".into()),
            label,
            source_index: String::new(),
        };
    };
    let trimmed_url = raw_api_str.trim().to_string();
    if raw_api_str.trim().is_empty() {
        return ExtractedRecord {
            name: String::new(),
            url: String::new(),
            enabled: None,
            skip_reason: Some("缺少接口地址".into()),
            label,
            source_index: String::new(),
        };
    }
    let ext_re = Regex::new(r"(?i)\.(?:jar|py|js)(?:$|[?#])").unwrap();
    if non_cms_prefix().is_match(&trimmed_url) || ext_re.is_match(&trimmed_url) {
        return ExtractedRecord {
            name: String::new(),
            url: String::new(),
            enabled: None,
            skip_reason: Some("不支持插件或非苹果 CMS V10 接口".into()),
            label,
            source_index: String::new(),
        };
    }
    let name_plain = plain_text(Some(&Value::String(display_name_raw.unwrap_or_default())));
    let name = if name_plain.is_empty() {
        default_name_from_url(&trimmed_url)
    } else {
        name_plain
    };
    let enabled_val = obj
        .get("enabled")
        .filter(|v| !v.is_null())
        .or_else(|| obj.get("active").filter(|v| !v.is_null()))
        .or_else(|| obj.get("enable").filter(|v| !v.is_null()));
    let enabled = parse_enabled_flag(enabled_val);
    ExtractedRecord {
        name,
        url: trimmed_url,
        enabled,
        skip_reason: None,
        label: String::new(),
        source_index: String::new(),
    }
}

fn extract_records_from_json(parsed: &Value) -> Result<Vec<ExtractedRecord>, String> {
    let mut records = Vec::new();
    let mut push_item = |entry: &Value, fallback_key: &str, index_label: &str| {
        let mut rec = extract_object_record(entry, fallback_key);
        rec.source_index = if !index_label.is_empty() {
            index_label.to_string()
        } else if !fallback_key.is_empty() {
            fallback_key.to_string()
        } else {
            format!("#{}", records.len() + 1)
        };
        records.push(rec);
    };
    if let Value::Array(items) = parsed {
        for (idx, entry) in items.iter().enumerate() {
            push_item(entry, "", &format!("第 {} 项", idx + 1));
        }
        return Ok(records);
    }
    let Some(obj) = parsed.as_object() else {
        return Err("JSON 列表格式无效，请提供数组或对象结构".to_string());
    };
    let container_keys = [
        "sources",
        "custom_sources",
        "api_site",
        "sites",
        "list",
        "data",
    ];
    let container = container_keys
        .iter()
        .find_map(|key| obj.get(*key).filter(|v| v.is_object() || v.is_array()));
    if let Some(container) = container {
        match container {
            Value::Array(items) => {
                for (idx, entry) in items.iter().enumerate() {
                    push_item(entry, "", &format!("第 {} 项", idx + 1));
                }
                return Ok(records);
            }
            Value::Object(map) => {
                for (key, entry) in map {
                    push_item(entry, key, key);
                }
                return Ok(records);
            }
            _ => {}
        }
    }
    if ["url", "api", "apiUrl"]
        .iter()
        .any(|k| matches!(obj.get(*k), Some(Value::String(_))))
    {
        push_item(parsed, "", "第 1 项");
        return Ok(records);
    }
    let entries: Vec<(&String, &Value)> = obj.iter().collect();
    if !entries.is_empty()
        && entries
            .iter()
            .all(|(_, val)| val.is_string() || val.as_object().is_some())
    {
        for (key, entry) in entries {
            push_item(entry, key, key);
        }
        return Ok(records);
    }
    Err("未在 JSON 中识别到自定义播放源列表".to_string())
}

fn split_csv_line(line: &str) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '"' {
            if in_quotes && i + 1 < chars.len() && chars[i + 1] == '"' {
                current.push('"');
                i += 1;
            } else {
                in_quotes = !in_quotes;
            }
        } else if ch == ',' && !in_quotes {
            cells.push(current.trim().to_string());
            current.clear();
        } else {
            current.push(ch);
        }
        i += 1;
    }
    cells.push(current.trim().to_string());
    cells
}

fn is_header_row(first: &str, second: &str) -> bool {
    let a = plain_text_str(first).to_lowercase();
    let b = plain_text_str(second).to_lowercase();
    let name_tokens = [
        "name",
        "title",
        "label",
        "site",
        "source",
        "名称",
        "来源",
        "来源名称",
        "片库",
        "站点",
        "名称/标题",
    ];
    let url_tokens = [
        "url",
        "api",
        "apiurl",
        "endpoint",
        "link",
        "address",
        "地址",
        "接口",
        "api地址",
        "接口地址",
        "api 地址",
    ];
    name_tokens.contains(&a.as_str()) && url_tokens.contains(&b.as_str())
}

fn parse_text_line(raw_line: &str, line_no: usize) -> Option<ExtractedRecord> {
    let line = raw_line.trim();
    if line.is_empty() || line.starts_with('#') || line.starts_with("//") || line.starts_with(';') {
        return None;
    }
    let source_index = format!("第 {line_no} 行");
    let make = |name: String, url: String, enabled: Option<bool>| ExtractedRecord {
        name,
        url,
        enabled,
        skip_reason: None,
        label: String::new(),
        source_index: source_index.clone(),
    };
    let skip = |reason: &str, label: String| ExtractedRecord {
        name: String::new(),
        url: String::new(),
        enabled: None,
        skip_reason: Some(reason.to_string()),
        label: sanitize_label(&label, &source_index),
        source_index: source_index.clone(),
    };
    for sep in ['\t', '|'] {
        if line.contains(sep) {
            let parts: Vec<String> = line.split(sep).map(|p| p.trim().to_string()).collect();
            if parts.len() >= 2 {
                if is_header_row(&parts[0], &parts[1]) {
                    return None;
                }
                let first = &parts[0];
                let second = &parts[1];
                let third = parts.get(2);
                let first_is_url = first.to_ascii_lowercase().starts_with("http://")
                    || first.to_ascii_lowercase().starts_with("https://");
                let second_is_url = second.to_ascii_lowercase().starts_with("http://")
                    || second.to_ascii_lowercase().starts_with("https://");
                if second_is_url {
                    let name = plain_text_str(first);
                    let name = if name.is_empty() {
                        default_name_from_url(second)
                    } else {
                        name
                    };
                    return Some(make(
                        name,
                        second.clone(),
                        parse_enabled_flag(third.map(|s| Value::String(s.clone())).as_ref()),
                    ));
                }
                if first_is_url {
                    let name = plain_text_str(second);
                    let name = if name.is_empty() {
                        default_name_from_url(first)
                    } else {
                        name
                    };
                    return Some(make(
                        name,
                        first.clone(),
                        parse_enabled_flag(third.map(|s| Value::String(s.clone())).as_ref()),
                    ));
                }
                return Some(skip(
                    "缺少有效的 HTTP 或 HTTPS 接口地址",
                    if first.is_empty() {
                        line.to_string()
                    } else {
                        first.clone()
                    },
                ));
            }
        }
    }
    if line.contains(',') {
        let cells = split_csv_line(line);
        if cells.len() >= 2 {
            if is_header_row(&cells[0], &cells[1]) {
                return None;
            }
            let first = &cells[0];
            let second = &cells[1];
            let third = cells.get(2);
            let first_is_url = first.to_ascii_lowercase().starts_with("http://")
                || first.to_ascii_lowercase().starts_with("https://");
            let second_is_url = second.to_ascii_lowercase().starts_with("http://")
                || second.to_ascii_lowercase().starts_with("https://");
            if second_is_url {
                let name = plain_text_str(first);
                let name = if name.is_empty() {
                    default_name_from_url(second)
                } else {
                    name
                };
                return Some(make(
                    name,
                    second.clone(),
                    parse_enabled_flag(third.map(|s| Value::String(s.clone())).as_ref()),
                ));
            }
            if first_is_url {
                let name = plain_text_str(second);
                let name = if name.is_empty() {
                    default_name_from_url(first)
                } else {
                    name
                };
                return Some(make(
                    name,
                    first.clone(),
                    parse_enabled_flag(third.map(|s| Value::String(s.clone())).as_ref()),
                ));
            }
        }
    }
    if let Some(found) = url_pattern().find(line) {
        let url = found
            .as_str()
            .trim_end_matches(|c| matches!(c, ',' | ';' | '，' | '；' | '。'))
            .to_string();
        let before_raw = &line[..found.start()];
        let before = before_raw
            .trim_end_matches(|c: char| {
                matches!(c, '-' | ':' | '=' | '：' | '|' | ',') || c.is_whitespace()
            })
            .trim();
        let after_raw = &line[found.end()..];
        let after = after_raw
            .trim_start_matches(|c: char| {
                matches!(c, '-' | ':' | '=' | '：' | '|' | ',') || c.is_whitespace()
            })
            .trim();
        let enabled_from_after = parse_enabled_flag(Some(&Value::String(after.to_string())));
        let before_text = plain_text_str(before);
        let after_text = plain_text_str(after);
        let name = if !before_text.is_empty() {
            before_text
        } else if enabled_from_after.is_none() && !after_text.is_empty() {
            after_text
        } else {
            default_name_from_url(&url)
        };
        return Some(make(name, url, enabled_from_after));
    }
    if non_cms_prefix().is_match(line) {
        return Some(skip("不支持插件或非苹果 CMS V10 接口", line.to_string()));
    }
    Some(skip(
        "未识别到有效的 HTTP 或 HTTPS 接口地址",
        line.to_string(),
    ))
}

#[derive(Debug)]
pub struct ParsedImport {
    pub format: &'static str,
    pub records: Vec<ExtractedRecord>,
}

pub fn parse_custom_source_text(raw_text: &str) -> Result<ParsedImport, String> {
    if raw_text.len() > MAX_IMPORT_FILE_BYTES {
        return Err("导入内容过大，单个文件请勿超过 1 MB".to_string());
    }
    let cleaned = raw_text.trim_start_matches('\u{feff}').trim();
    if cleaned.is_empty() {
        return Err("导入内容为空，请提供有效的 JSON 或文本播放源列表".to_string());
    }
    if cleaned.starts_with('{') || cleaned.starts_with('[') {
        let parsed: Value = serde_json::from_str(cleaned)
            .map_err(|_| "JSON 格式解析失败，请检查括号、引号或逗号是否完整".to_string())?;
        let records = extract_records_from_json(&parsed)?;
        return Ok(ParsedImport {
            format: "json",
            records,
        });
    }
    let lines: Vec<&str> = cleaned
        .split('\n')
        .map(|l| l.trim_end_matches('\r'))
        .collect();
    let mut records = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        if let Some(item) = parse_text_line(line, idx + 1) {
            records.push(item);
        }
    }
    if records.is_empty() {
        return Err("未识别到可导入的播放源条目".to_string());
    }
    Ok(ParsedImport {
        format: "text",
        records,
    })
}

fn existing_source_keys(existing: &[Value]) -> HashSet<String> {
    let mut keys = HashSet::new();
    for item in existing {
        let draft = json!({
            "name": item.get("name").cloned().unwrap_or_else(|| json!("x")),
            "url": item.get("url").cloned().unwrap_or(Value::Null),
            "enabled": if item.get("enabled").map(|v| v == &Value::Bool(false)).unwrap_or(false) { json!(false) } else { json!(true) },
        });
        if let Ok(validated) = validate_source(&draft) {
            if let Ok(key) = normalize_url_key(&validated.url) {
                keys.insert(key);
            }
        } else if let Some(Value::String(raw_url)) = item.get("url") {
            if !raw_url.trim().is_empty() {
                if let Ok(key) = normalize_url_key(raw_url.trim()) {
                    keys.insert(key);
                }
            }
        }
    }
    keys
}

pub fn plan_custom_source_import(
    raw_text: &str,
    existing_sources: &[Value],
    max_total: usize,
) -> Result<Value, String> {
    let parsed = parse_custom_source_text(raw_text)?;
    let existing_keys = existing_source_keys(existing_sources);
    let mut seen_batch: HashSet<String> = HashSet::new();
    let mut valid_candidates: Vec<Value> = Vec::new();
    let mut invalid_samples: Vec<Value> = Vec::new();
    let mut existing_dup = 0usize;
    let mut file_dup = 0usize;
    let mut invalid_count = 0usize;
    let push_invalid = |label: &str, reason: &str, count: &mut usize, samples: &mut Vec<Value>| {
        *count += 1;
        if samples.len() < MAX_INVALID_DETAILS {
            samples.push(json!({"label": sanitize_label(label, "未命名条目"), "reason": reason}));
        }
    };
    for record in &parsed.records {
        if let Some(reason) = &record.skip_reason {
            let label = if record.label.is_empty() {
                record.source_index.clone()
            } else {
                record.label.clone()
            };
            push_invalid(&label, reason, &mut invalid_count, &mut invalid_samples);
            continue;
        }
        let draft = json!({
            "name": record.name,
            "url": record.url,
            "enabled": record.enabled != Some(false),
        });
        let validated = match validate_source(&draft) {
            Ok(v) => v,
            Err(message) => {
                let label = if record.name.is_empty() {
                    record.source_index.clone()
                } else {
                    record.name.clone()
                };
                push_invalid(&label, &message, &mut invalid_count, &mut invalid_samples);
                continue;
            }
        };
        let Ok(key) = normalize_url_key(&validated.url) else {
            push_invalid(
                &record.name,
                "自定义源配置无效",
                &mut invalid_count,
                &mut invalid_samples,
            );
            continue;
        };
        if existing_keys.contains(&key) {
            existing_dup += 1;
            continue;
        }
        if seen_batch.contains(&key) {
            file_dup += 1;
            continue;
        }
        seen_batch.insert(key);
        let explicit_disabled = record.enabled == Some(false);
        valid_candidates.push(json!({
            "name": validated.name,
            "url": validated.url,
            "enabled": !explicit_disabled,
            "explicitDisabled": explicit_disabled,
        }));
    }
    let remaining = max_total.saturating_sub(existing_sources.len());
    let items: Vec<Value> = valid_candidates.iter().take(remaining).cloned().collect();
    let overflow_count = valid_candidates.len().saturating_sub(items.len());
    Ok(json!({
        "format": parsed.format,
        "totalParsed": parsed.records.len(),
        "items": items,
        "duplicateCount": existing_dup + file_dup,
        "existingDuplicateCount": existing_dup,
        "fileDuplicateCount": file_dup,
        "invalidCount": invalid_count,
        "invalidSamples": invalid_samples,
        "overflowCount": overflow_count,
        "maxTotal": max_total,
        "existingCount": existing_sources.len(),
    }))
}

pub fn commit_custom_source_import<F: FnMut() -> String>(
    existing_sources: &[Value],
    incoming_items: &[Value],
    enable_imported: bool,
    max_total: usize,
    mut make_id: F,
) -> Result<Value, String> {
    if incoming_items.is_empty() {
        return Err("没有可导入的播放源".to_string());
    }
    if incoming_items.len() > max_total * 2 {
        return Err("单次导入数量超过上限，请精简后再导入".to_string());
    }
    let mut keys = existing_source_keys(existing_sources);
    let mut added: Vec<Value> = Vec::new();
    let mut duplicate_count = 0usize;
    let mut invalid_count = 0usize;
    let mut overflow_count = 0usize;
    for raw in incoming_items {
        let resolved_enabled = if enable_imported {
            raw.get("enabled")
                .map(|v| v != &Value::Bool(false))
                .unwrap_or(true)
        } else {
            false
        };
        let draft = json!({
            "name": raw.get("name").cloned().unwrap_or(Value::Null),
            "url": raw.get("url").cloned().unwrap_or(Value::Null),
            "enabled": resolved_enabled,
        });
        let validated = match validate_source(&draft) {
            Ok(v) => v,
            Err(_) => {
                invalid_count += 1;
                continue;
            }
        };
        let Ok(key) = normalize_url_key(&validated.url) else {
            invalid_count += 1;
            continue;
        };
        if keys.contains(&key) {
            duplicate_count += 1;
            continue;
        }
        if existing_sources.len() + added.len() >= max_total {
            overflow_count += 1;
            continue;
        }
        keys.insert(key);
        added.push(json!({
            "id": make_id(),
            "name": validated.name,
            "url": validated.url,
            "enabled": validated.enabled,
        }));
    }
    let mut next = existing_sources.to_vec();
    next.extend(added.iter().cloned());
    Ok(json!({
        "nextSources": next,
        "added": added,
        "addedCount": added.len(),
        "duplicateCount": duplicate_count,
        "invalidCount": invalid_count,
        "overflowCount": overflow_count,
        "maxTotal": max_total,
    }))
}

pub fn serialize_custom_sources_for_export(sources: &[Value], exported_at: &str) -> String {
    let list: Vec<Value> = sources
        .iter()
        .filter_map(|item| {
            let name = plain_text(item.get("name"));
            let url = item
                .get("url")
                .map(|v| match v {
                    Value::String(s) => s.trim().to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => String::new(),
                })
                .unwrap_or_default();
            if name.is_empty() || url.is_empty() {
                return None;
            }
            let enabled = item
                .get("enabled")
                .map(|v| v != &Value::Bool(false))
                .unwrap_or(true);
            Some(json!({"name": name, "url": url, "enabled": enabled}))
        })
        .collect();
    let payload = json!({
        "format": "hongguo-custom-sources",
        "version": 1,
        "exportedAt": exported_at,
        "sources": list,
    });
    format!("{}\n", serde_json::to_string_pretty(&payload).unwrap())
}

pub fn validate_subscription_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 4096 || !is_public_media_url(trimmed) {
        return Err("订阅链接需为不含账号密码的公网 HTTP 或 HTTPS 地址".to_string());
    }
    let mut parsed = Url::parse(trimmed)
        .map_err(|_| "订阅链接需为不含账号密码的公网 HTTP 或 HTTPS 地址".to_string())?;
    parsed.set_fragment(None);
    Ok(parsed.to_string())
}

pub fn fetch_custom_source_plan<F>(
    raw_url: &str,
    existing_sources: &[Value],
    http_get: F,
    max_total: usize,
) -> Result<Value, String>
where
    F: FnOnce(&str) -> Result<(u16, Option<usize>, Vec<u8>), String>,
{
    let href = validate_subscription_url(raw_url)?;
    let (status, content_length, bytes) =
        http_get(&href).map_err(|_| "无法拉取订阅链接，请确认公网地址可访问".to_string())?;
    if status != 200 {
        return Err("无法拉取订阅链接，请确认公网地址可访问".to_string());
    }
    if content_length
        .map(|n| n > MAX_IMPORT_FILE_BYTES)
        .unwrap_or(false)
        || bytes.len() > MAX_IMPORT_FILE_BYTES
    {
        return Err("订阅链接返回内容过大，请勿超过 1 MB".to_string());
    }
    let text = String::from_utf8_lossy(&bytes);
    let preview = plan_custom_source_import(&text, existing_sources, max_total)?;
    let parsed = Url::parse(&href).unwrap();
    let path = parsed.path();
    let short_path = if path.is_empty() || path == "/" {
        ""
    } else {
        path
    };
    let host = parsed.host_str().unwrap_or("");
    let label: String = format!("{host}{short_path}").chars().take(80).collect();
    Ok(json!({"sourceLabel": label, "preview": preview}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mixed_json_and_filters_non_cms_spiders() {
        let mixed = json!({
            "sites": [
                {"name": "一号片库", "type": 1, "api": "https://one.example"},
                {"name": "二号片库", "api": "https://two.example/api.php/provide/vod/", "enabled": false},
                {"name": "爬虫插件", "type": 3, "api": "csp_XBPQ", "jar": "https://jar.example/a.jar"},
                {"name": "脚本插件", "type": 1, "api": "https://bad.example/spider.py"},
                {"name": "内网地址", "api": "http://127.0.0.1/api.php/provide/vod/"},
                {"name": "账密地址", "api": "https://secretuser:secretpass@auth.example/api.php/provide/vod/"}
            ]
        });
        let plan = plan_custom_source_import(&mixed.to_string(), &[], MAX_CUSTOM_SOURCES).unwrap();
        assert_eq!(plan["format"], "json");
        assert_eq!(plan["items"].as_array().unwrap().len(), 2);
        assert_eq!(plan["items"][0]["name"], "一号片库");
        assert_eq!(
            plan["items"][0]["url"],
            "https://one.example/api.php/provide/vod/"
        );
        assert_eq!(plan["items"][0]["enabled"], true);
        assert_eq!(plan["items"][1]["name"], "二号片库");
        assert_eq!(plan["items"][1]["enabled"], false);
        assert_eq!(plan["items"][1]["explicitDisabled"], true);
        assert_eq!(plan["invalidCount"], 4);
        let samples = plan["invalidSamples"].as_array().unwrap();
        assert!(samples
            .iter()
            .any(|i| i["label"] == "爬虫插件" && i["reason"].as_str().unwrap().contains("插件")));
        let text = serde_json::to_string(&plan).unwrap();
        assert!(!text.contains("secretpass"));

        let api_site = json!({"api_site": {
            "alpha": {"name": "Alpha 源", "api": "https://alpha.example/api.php/provide/vod/"},
            "beta": {"api": "https://www.beta.example/api.php/provide/vod/"}
        }});
        let plan =
            plan_custom_source_import(&api_site.to_string(), &[], MAX_CUSTOM_SOURCES).unwrap();
        assert_eq!(plan["items"][0]["name"], "Alpha 源");
        assert_eq!(plan["items"][1]["name"], "beta");
    }

    #[test]
    fn parses_text_formats_and_comments() {
        let raw = "\u{feff}# 注释行\n// 另一条注释\n名称,API地址\n\"逗号,片库\",\"https://csv.example/api.php/provide/vod/\",停用\n竖线片库|https://pipe.example/api.php/provide/vod/\n制表片库\thttps://tab.example/api.php/provide/vod/\n空格片库 https://space.example/api.php/provide/vod/\nhttps://www.bare.example/api.php/provide/vod/\n无效纯文本行";
        let plan = plan_custom_source_import(raw, &[], MAX_CUSTOM_SOURCES).unwrap();
        assert_eq!(plan["format"], "text");
        let got: Vec<(String, String, bool)> = plan["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                (
                    i["name"].as_str().unwrap().to_string(),
                    i["url"].as_str().unwrap().to_string(),
                    i["enabled"].as_bool().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                (
                    "逗号,片库".into(),
                    "https://csv.example/api.php/provide/vod/".into(),
                    false
                ),
                (
                    "竖线片库".into(),
                    "https://pipe.example/api.php/provide/vod/".into(),
                    true
                ),
                (
                    "制表片库".into(),
                    "https://tab.example/api.php/provide/vod/".into(),
                    true
                ),
                (
                    "空格片库".into(),
                    "https://space.example/api.php/provide/vod/".into(),
                    true
                ),
                (
                    "bare.example".into(),
                    "https://www.bare.example/api.php/provide/vod/".into(),
                    true
                ),
            ]
        );
        assert_eq!(plan["invalidCount"], 1);
    }

    #[test]
    fn dedupes_commit_and_exports_without_ids() {
        let existing = vec![json!({
            "id": "11111111-1111-4111-8111-111111111111",
            "name": "原名片库",
            "url": "https://dup.example/api.php/provide/vod/",
            "enabled": false
        })];
        assert_eq!(
            normalize_url_key("https://DUP.EXAMPLE/api.php/provide/vod/").unwrap(),
            normalize_url_key("https://dup.example/api.php/provide/vod").unwrap()
        );
        let raw = json!([
            {"name": "改名重复", "url": "https://DUP.EXAMPLE"},
            {"name": "新源一", "url": "https://new1.example/api.php/provide/vod/"},
            {"name": "新源一重复", "url": "https://new1.example/api.php/provide/vod"},
            {"name": "新源二", "url": "https://new2.example/api.php/provide/vod/", "enabled": false}
        ]);
        let plan =
            plan_custom_source_import(&raw.to_string(), &existing, MAX_CUSTOM_SOURCES).unwrap();
        assert_eq!(plan["existingDuplicateCount"], 1);
        assert_eq!(plan["fileDuplicateCount"], 1);
        assert_eq!(plan["items"].as_array().unwrap().len(), 2);
        let items = plan["items"].as_array().unwrap();
        let mut seq = 0;
        let committed =
            commit_custom_source_import(&existing, items, true, MAX_CUSTOM_SOURCES, || {
                seq += 1;
                format!("22222222-2222-4222-8222-22222222220{seq}")
            })
            .unwrap();
        assert_eq!(committed["addedCount"], 2);
        assert_eq!(committed["nextSources"].as_array().unwrap().len(), 3);
        assert_eq!(committed["nextSources"][0], existing[0]);
        assert_eq!(committed["nextSources"][1]["enabled"], true);
        assert_eq!(committed["nextSources"][2]["enabled"], false);

        let disabled =
            commit_custom_source_import(&existing, items, false, MAX_CUSTOM_SOURCES, || {
                "id".into()
            })
            .unwrap();
        assert_eq!(disabled["nextSources"][1]["enabled"], false);

        let exported = serialize_custom_sources_for_export(&existing, "2026-01-01T00:00:00.000Z");
        assert!(!exported.contains("11111111-1111-4111-8111-111111111111"));
        let reimported = plan_custom_source_import(&exported, &[], MAX_CUSTOM_SOURCES).unwrap();
        assert_eq!(reimported["items"].as_array().unwrap().len(), 1);
        assert_eq!(reimported["items"][0]["enabled"], false);
    }

    #[test]
    fn enforces_limits_and_subscription_guard() {
        assert!(parse_custom_source_text(&"a".repeat(MAX_IMPORT_FILE_BYTES + 1)).is_err());
        assert!(parse_custom_source_text("   ")
            .unwrap_err()
            .contains("为空"));
        assert!(parse_custom_source_text("{bad json")
            .unwrap_err()
            .contains("JSON"));
        let existing: Vec<Value> = (0..3)
            .map(|idx| json!({"name": format!("已有{idx}"), "url": format!("https://exist{idx}.example/api.php/provide/vod/"), "enabled": true}))
            .collect();
        let incoming = Value::Array((0..5).map(|idx| json!({"name": format!("新增{idx}"), "url": format!("https://add{idx}.example/api.php/provide/vod/")})).collect());
        let plan = plan_custom_source_import(&incoming.to_string(), &existing, 5).unwrap();
        assert_eq!(plan["items"].as_array().unwrap().len(), 2);
        assert_eq!(plan["overflowCount"], 3);
        let too_many: Vec<Value> = (0..=MAX_CUSTOM_SOURCES * 2)
            .map(|i| json!({"name": format!("源{i}"), "url": format!("https://many{i}.example/api.php/provide/vod/")}))
            .collect();
        assert!(
            commit_custom_source_import(&[], &too_many, true, MAX_CUSTOM_SOURCES, || "id".into())
                .is_err()
        );

        for bad in [
            "file:///etc/passwd",
            "http://127.0.0.1/list.json",
            "https://u:p@sub.example/list.json",
            "",
        ] {
            assert!(validate_subscription_url(bad).unwrap_err().contains("公网"));
        }
        let fetched =
            fetch_custom_source_plan(
                "https://sub.example/feeds/sources.json#hash",
                &[],
                |url| {
                    assert_eq!(url, "https://sub.example/feeds/sources.json");
                    Ok((200, None, json!([
                    {"name": "订阅源一", "url": "https://sub1.example/api.php/provide/vod/"},
                    {"name": "非法内网", "url": "http://10.0.0.2/api.php/provide/vod/"}
                ]).to_string().into_bytes()))
                },
                100,
            )
            .unwrap();
        assert_eq!(fetched["sourceLabel"], "sub.example/feeds/sources.json");
        assert_eq!(fetched["preview"]["items"].as_array().unwrap().len(), 1);
        assert_eq!(fetched["preview"]["invalidCount"], 1);
        let oversize = fetch_custom_source_plan(
            "https://sub.example/bomb.txt",
            &[],
            |_| Ok((200, None, vec![65; MAX_IMPORT_FILE_BYTES + 1])),
            100,
        );
        assert!(oversize.unwrap_err().contains("1 MB"));
    }
}
