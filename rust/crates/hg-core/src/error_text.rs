//! Error redaction and IPC sanitization compatible with `src/native/error-text.js`.

use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;
use url::Url;

const DEFAULT_MESSAGE: &str = "操作失败";

fn cloned_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\bcould not be cloned\b").unwrap())
}

fn scheme_credentials_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)([a-z][a-z0-9+.-]*://)[^\s/@]*@").unwrap())
}

fn sensitive_assignment_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\b(Bearer|decryption_key)\s+\S+").unwrap())
}

fn http_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)\bhttps?://[^\s<>"'）]+"#).unwrap())
}

fn trailing_punct_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[),.;!?]+$").unwrap())
}

fn error_field_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(?:error|apiError|warning|reason|lastCheckError|lastEpisodeCheckError|lastSequelCheckError)$")
            .unwrap()
    })
}

fn replace_http_urls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut last = 0usize;
    for m in http_url_re().find_iter(input) {
        out.push_str(&input[last..m.start()]);
        let raw = m.as_str();
        let trailing = trailing_punct_re()
            .find(raw)
            .map(|t| t.as_str())
            .unwrap_or("");
        let clean = if trailing.is_empty() {
            raw
        } else {
            &raw[..raw.len() - trailing.len()]
        };
        match Url::parse(clean) {
            Ok(url) => {
                let origin = url.origin().ascii_serialization();
                // URL.origin in JS is "null" for non-special URLs; keep a compact fallback.
                if origin == "null" {
                    out.push_str("[来源地址已隐藏]");
                } else {
                    out.push_str(&origin);
                    out.push_str("/...");
                }
            }
            Err(_) => out.push_str("[来源地址已隐藏]"),
        }
        out.push_str(trailing);
        last = m.end();
    }
    if last < input.len() {
        out.push_str(&input[last..]);
    }
    out
}

pub fn safe_error_text(value: &str, max_length: usize) -> String {
    if cloned_re().is_match(value) {
        return "内部数据处理异常，请重试".to_string();
    }
    let step1 = scheme_credentials_re().replace_all(value, "${1}[认证已隐藏]@");
    let step2 = sensitive_assignment_re().replace_all(&step1, |caps: &regex::Captures| {
        format!("{} [已隐藏]", &caps[1])
    });
    let step3 = replace_http_urls(&step2);
    step3.chars().take(max_length).collect()
}

pub fn safe_error_text_default(value: &str) -> String {
    safe_error_text(value, 600)
}

pub fn safe_error_text_value(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => DEFAULT_MESSAGE.to_string(),
        Some(Value::String(text)) => safe_error_text_default(text),
        Some(other) => safe_error_text_default(&js_string(other)),
    }
}

fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(_) | Value::Object(_) => "[object Object]".to_string(),
    }
}

fn sanitize_value(value: Value, depth: usize) -> Value {
    if depth > 8 {
        return value;
    }
    match value {
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| sanitize_value(item, depth + 1))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (key, item) in map {
                let sanitized = match item {
                    Value::String(ref text) if error_field_re().is_match(&key) => {
                        Value::String(safe_error_text_default(text))
                    }
                    other => sanitize_value(other, depth + 1),
                };
                out.insert(key, sanitized);
            }
            Value::Object(out)
        }
        other => other,
    }
}

pub fn sanitize_ipc_value(value: Value) -> Value {
    sanitize_value(value, 0)
}

pub fn sanitize_log_value(value: &str) -> String {
    safe_error_text(value, 4000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hides_credentials_assignments_and_source_urls() {
        assert_eq!(
            safe_error_text("Bearer abc123 decryption_key=zzz", 600),
            "Bearer [已隐藏] decryption_key=zzz"
        );
        assert_eq!(
            safe_error_text("https://user:pass@example.com/path?q=1 failed", 600),
            "https://example.com/... failed"
        );
        assert_eq!(
            safe_error_text("http://user:pw@host.example/a, retry", 600),
            "http://host.example/..., retry"
        );
        assert_eq!(
            safe_error_text("Error: could not be cloned object", 600),
            "内部数据处理异常，请重试"
        );
    }

    #[test]
    fn truncates_by_unicode_characters_not_bytes() {
        let text = "短剧".repeat(400);
        let result = safe_error_text(&text, 600);
        assert_eq!(result.chars().count(), 600);
    }

    #[test]
    fn sanitizes_error_fields_recursively_only() {
        let input = json!({
            "error": "https://user:pw@cdn.example/a",
            "nested": { "lastCheckError": "Bearer secret token", "safe": "https://user:pw@host/x" },
            "list": [{ "reason": "decryption_key value" }]
        });
        let out = sanitize_ipc_value(input);
        assert_eq!(out["error"], "https://cdn.example/...");
        assert_eq!(out["nested"]["lastCheckError"], "Bearer [已隐藏] token");
        assert_eq!(out["nested"]["safe"], "https://user:pw@host/x");
        assert_eq!(out["list"][0]["reason"], "decryption_key [已隐藏]");
    }
}
