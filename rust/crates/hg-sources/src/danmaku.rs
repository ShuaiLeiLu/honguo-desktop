//! Official danmaku parsing and fetch pipeline compatible with `src/native/danmaku.js`.

use crate::sign::{self, NONCE_BYTES};
use regex::Regex;
use serde_json::{json, Value};

pub const BASE_URL: &str = "https://api5-normal-sinfonlineb.fqnovel.com";
pub const MAX_TEXT_LEN: usize = 200;
pub const MAX_TIME_SECONDS: f64 = 604800.0;
pub const PAGE_COUNT: usize = 90;
pub const MAX_PAGES: usize = 40;
pub const MAX_ITEMS: usize = 3000;
pub const EFFECTIVE_DURATION_MS: i64 = 3_600_000;
pub const MAX_DURATION_MS: i64 = 24 * 60 * 60 * 1000;
pub const MAX_EMPTY_PAGES: usize = 2;
pub const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

pub fn comment_path(vid: &str) -> String {
    format!(
        "/novel/commentapi/comment/list/{}/v1/",
        quote_component(vid)
    )
}

fn quote_component(value: &str) -> String {
    // Mirrors encodeURIComponent for valid IDs.
    let mut out = String::new();
    for &b in value.as_bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn as_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => {
            if *b {
                "1".into()
            } else {
                "0".into()
            }
        }
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

pub fn normalize_color(value: Option<&Value>) -> String {
    match value {
        Some(Value::Number(n)) => {
            let Some(v) = n.as_f64() else {
                return "#FFFFFF".into();
            };
            if !v.is_finite() || v < 0.0 {
                return "#FFFFFF".into();
            }
            let bits = (v as i64) & 0xFFFFFF;
            format!("#{bits:06X}")
        }
        Some(Value::String(s)) => {
            let text = s.trim();
            if text.is_empty() {
                return "#FFFFFF".into();
            }
            let hex6 = Regex::new(r"(?i)^#[0-9a-f]{6}$").unwrap();
            let hex3 = Regex::new(r"(?i)^#[0-9a-f]{3}$").unwrap();
            if hex6.is_match(text) {
                return text.to_uppercase();
            }
            if hex3.is_match(text) {
                let mut out = String::from("#");
                for ch in text[1..].chars() {
                    out.push(ch.to_ascii_uppercase());
                    out.push(ch.to_ascii_uppercase());
                }
                return out;
            }
            if !Regex::new(r"(?i)^(?:0x[0-9a-f]+|[0-9]+)$")
                .unwrap()
                .is_match(text)
            {
                return "#FFFFFF".into();
            }
            let parsed =
                if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
                    u64::from_str_radix(hex, 16).ok().map(|v| v as f64)
                } else {
                    text.parse::<f64>().ok()
                };
            if let Some(parsed) = parsed {
                if parsed.is_finite() && parsed >= 0.0 {
                    let bits = (parsed as i64) & 0xFFFFFF;
                    return format!("#{bits:06X}");
                }
            }
            "#FFFFFF".into()
        }
        _ => "#FFFFFF".into(),
    }
}

pub fn normalize_mode(holders: &[Option<&Value>]) -> String {
    for holder in holders.iter().flatten() {
        let Some(obj) = holder.as_object() else {
            continue;
        };
        for key in [
            "mode",
            "danmaku_type",
            "position",
            "fix_type",
            "danmaku_position",
        ] {
            let Some(value) = obj.get(key) else { continue };
            if value.is_null() {
                continue;
            }
            let token = as_text(Some(value)).trim().to_lowercase();
            if ["top", "2", "fix_top", "顶部"].contains(&token.as_str()) {
                return "top".into();
            }
            if ["bottom", "3", "fix_bottom", "底部"].contains(&token.as_str()) {
                return "bottom".into();
            }
        }
    }
    "scroll".into()
}

pub fn clean_control(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        let code = ch as u32;
        if code < 0x20 || code == 0x7f || ch == '\u{2028}' || ch == '\u{2029}' {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

pub fn to_seconds(value: Option<&Value>) -> Option<f64> {
    let num = match value {
        Some(Value::Number(n)) => n.as_f64()?,
        Some(Value::String(s)) => {
            if !Regex::new(r"^\d+(?:\.\d+)?$").unwrap().is_match(s) {
                return None;
            }
            s.parse::<f64>().ok()?
        }
        _ => return None,
    };
    if !num.is_finite() {
        return None;
    }
    let seconds = num / 1000.0;
    if !(0.0..=MAX_TIME_SECONDS).contains(&seconds) {
        return None;
    }
    Some(seconds)
}

fn parse_i64_loose(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Number(n)) => n.as_f64().filter(|v| v.is_finite()).map(|v| v as i64),
        Some(Value::String(s)) => {
            let raw = as_text(Some(&Value::String(s.clone()))).trim().to_string();
            if raw.is_empty() {
                return None;
            }
            // JS parseInt: leading numeric prefix.
            let re = Regex::new(r"^[+-]?\d+").unwrap();
            re.find(&raw).and_then(|m| m.as_str().parse::<i64>().ok())
        }
        _ => None,
    }
}

pub fn parse_page(payload: Option<&Value>, vid: &str) -> (Vec<Value>, Option<i64>, Option<bool>) {
    let Some(payload_obj) = payload.and_then(Value::as_object) else {
        return (Vec::new(), None, None);
    };
    let Some(data) = payload_obj.get("data").filter(|v| v.is_object()) else {
        return (Vec::new(), None, None);
    };
    let rows = data
        .get("data_list")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut next_ms: Option<i64> = None;
    let mut has_more: Option<bool> = None;
    if let Some(extra) = data.get("extra").filter(|v| v.is_object()) {
        let raw = as_text(extra.get("next_query_danmaku_list_time"))
            .trim()
            .to_string();
        if !raw.is_empty() {
            if let Ok(parsed) = raw.parse::<i64>() {
                next_ms = Some(parsed);
            }
        }
    }
    if let Some(info) = data.get("common_list_info").filter(|v| v.is_object()) {
        if let Some(flag) = info.get("has_more") {
            match flag {
                Value::Bool(b) => has_more = Some(*b),
                Value::String(s) => {
                    has_more =
                        Some(["1", "true", "yes"].contains(&s.trim().to_lowercase().as_str()));
                }
                Value::Null => {}
                other => {
                    let text = as_text(Some(other));
                    if !text.is_empty() {
                        has_more =
                            Some(!["0", "false", "no"].contains(&text.to_lowercase().as_str()));
                    }
                }
            }
        }
        let mut cursor = info.get("cursor").cloned().unwrap_or(Value::Null);
        if let Value::String(s) = &cursor {
            let trimmed = s.trim();
            if trimmed.starts_with('{') {
                cursor = serde_json::from_str(trimmed).unwrap_or(Value::Null);
            }
        }
        if let Some(cursor_obj) = cursor.as_object() {
            for key in ["end_offset_time", "next_offset_time", "offset"] {
                if let Some(candidate) = parse_i64_loose(cursor_obj.get(key)) {
                    if next_ms.map(|current| candidate > current).unwrap_or(true) {
                        next_ms = Some(candidate);
                    }
                    break;
                }
            }
        }
    }
    if has_more == Some(false) {
        next_ms = None;
    }
    let mut items = Vec::new();
    for raw in rows {
        let Some(raw_obj) = raw.as_object() else {
            continue;
        };
        let Some(comment) = raw_obj.get("comment").and_then(Value::as_object) else {
            continue;
        };
        let common = comment
            .get("common")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let group_id = as_text(common.get("group_id"));
        if !group_id.is_empty() && group_id != vid {
            continue;
        }
        if as_text(common.get("status")) != "1" {
            continue;
        }
        let content = comment.get("content").or_else(|| common.get("content"));
        let content_obj = content.and_then(Value::as_object);
        let text = content_obj
            .map(|c| as_text(c.get("text")))
            .unwrap_or_default();
        let expand = comment.get("expand").and_then(Value::as_object);
        let time_raw = expand
            .and_then(|e| e.get("offset_time"))
            .filter(|v| !v.is_null())
            .or_else(|| comment.get("offset_time"))
            .filter(|v| !v.is_null());
        let common_value = Value::Object(common.clone());
        let mut color_raw: Option<&Value> = None;
        for holder in [
            content,
            Some(&common_value),
            comment.get("expand"),
            raw_obj.get("comment"),
        ] {
            let Some(holder_obj) = holder.and_then(Value::as_object) else {
                continue;
            };
            for key in ["color", "font_color", "text_color", "col"] {
                if let Some(value) = holder_obj.get(key) {
                    if !value.is_null() {
                        color_raw = Some(value);
                        break;
                    }
                }
            }
            if color_raw.is_some() {
                break;
            }
        }
        let raw_ref = Some(&raw);
        let comment_ref = Some(&raw["comment"]);
        let mode = normalize_mode(&[raw_ref, comment_ref]);
        items.push(json!({
            "text": text,
            "timeRaw": time_raw.cloned().unwrap_or(Value::Null),
            "color": normalize_color(color_raw),
            "mode": mode,
        }));
    }
    if next_ms.map(|v| v <= 0).unwrap_or(false) {
        next_ms = None;
    }
    (items, next_ms, has_more)
}

pub fn build_body(vid: &str, book_id: &str, start: i64, duration: i64) -> Value {
    json!({
        "comment_source": 601,
        "server_channel": 1000,
        "group_id": vid,
        "group_type": 30,
        "comment_type": 20,
        "sort": 1,
        "count": PAGE_COUNT,
        "cursor": "",
        "aid": 8662,
        "compliance_status": 0,
        "business_param": {
            "book_id": book_id,
            "start_offset_time": start,
            "playlet_item_duration": duration,
            "need_danmaku_guide_type": [1, 3, 4, 2],
        }
    })
}

pub fn finalize(
    series_id: &str,
    vid: &str,
    items: Vec<Value>,
    truncated: bool,
    error: &str,
) -> Value {
    let notice = if !error.is_empty() {
        error.to_string()
    } else if truncated {
        format!("弹幕较多，本次仅载入前 {} 条", items.len())
    } else if items.is_empty() {
        "本集暂无弹幕".to_string()
    } else {
        String::new()
    };
    json!({
        "success": error.is_empty(),
        "source": "official",
        "series_id": series_id,
        "episode_id": vid,
        "items": items,
        "total": items.len(),
        "truncated": truncated,
        "partial": !error.is_empty() && !items.is_empty(),
        "error": error,
        "notice": notice,
    })
}

pub fn present(result: &Value, items: Vec<Value>, limit: usize) -> Value {
    if items.len() <= limit {
        let mut out = result.clone();
        out["items"] = Value::Array(items.clone());
        out["total"] = json!(items.len());
        return out;
    }
    let sliced: Vec<Value> = items.into_iter().take(limit).collect();
    let mut out = result.clone();
    out["items"] = Value::Array(sliced.clone());
    out["total"] = json!(sliced.len());
    out["truncated"] = json!(true);
    let has_error = result
        .get("error")
        .and_then(Value::as_str)
        .map(|s| !s.is_empty())
        .unwrap_or(false);
    if !has_error {
        out["notice"] = json!(format!("弹幕较多，本次仅载入前 {} 条", sliced.len()));
    }
    out
}

pub struct DanmakuRequest {
    pub series_id: String,
    pub vid: String,
    pub limit: usize,
    pub series_valid: bool,
    pub vid_valid: bool,
}

pub fn validate_fetch_options(options: Option<&Value>) -> Result<DanmakuRequest, Value> {
    let Some(obj) = options.and_then(Value::as_object) else {
        return Err(finalize("", "", Vec::new(), false, "弹幕请求无效"));
    };
    let series_id = obj
        .get("seriesId")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let vid = obj
        .get("vid")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let limit = match obj.get("limit") {
        None => MAX_ITEMS,
        Some(Value::Number(n)) => match n.as_i64() {
            Some(v) if (1..=MAX_ITEMS as i64).contains(&v) => v as usize,
            _ => {
                return Err(finalize(
                    &series_id,
                    &vid,
                    Vec::new(),
                    false,
                    "弹幕请求参数无效",
                ))
            }
        },
        _ => {
            return Err(finalize(
                &series_id,
                &vid,
                Vec::new(),
                false,
                "弹幕请求参数无效",
            ))
        }
    };
    if let Some(fresh) = obj.get("fresh") {
        if !fresh.is_boolean() {
            return Err(finalize(
                &series_id,
                &vid,
                Vec::new(),
                false,
                "弹幕请求参数无效",
            ));
        }
    }
    if obj.get("seriesId").map(|v| !v.is_string()).unwrap_or(false)
        || obj.get("vid").map(|v| !v.is_string()).unwrap_or(false)
    {
        return Err(finalize(
            &series_id,
            &vid,
            Vec::new(),
            false,
            "弹幕请求参数无效",
        ));
    }
    Ok(DanmakuRequest {
        series_id,
        vid,
        limit,
        series_valid: true,
        vid_valid: true,
    })
}

pub enum TransportResult {
    Ok(String),
    HttpStatus(u16),
    Timeout,
    Network(String),
    IdentityIo,
}

pub struct FetchPageOutcome {
    pub items: Vec<Value>,
    pub next_ms: Option<i64>,
    pub has_more: Option<bool>,
}

pub fn run_fetch<F>(
    options: &Value,
    mut transport: F,
    now_ms: impl Fn() -> u64,
    mut next_nonce: impl FnMut() -> [u8; NONCE_BYTES],
    device_id: &str,
    install_id: &str,
) -> Value
where
    F: FnMut(&str, &str, &std::collections::BTreeMap<String, String>) -> TransportResult,
{
    let req = match validate_fetch_options(Some(options)) {
        Ok(r) => r,
        Err(result) => return result,
    };
    let valid_id = |s: &str| (6..=30).contains(&s.len()) && s.chars().all(|c| c.is_ascii_digit());
    if !valid_id(&req.series_id) || !valid_id(&req.vid) {
        return finalize(
            &req.series_id,
            &req.vid,
            Vec::new(),
            false,
            "仅红果来源的剧集支持弹幕",
        );
    }
    let mut collected: Vec<Value> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut start = 0i64;
    let mut duration = EFFECTIVE_DURATION_MS;
    let mut empty_pages = 0usize;
    let mut truncated = false;
    let mut failure = String::new();
    for page in 0..MAX_PAGES {
        let stamp_ms = now_ms();
        let stamp = (stamp_ms / 1000) as i64;
        let nonce = next_nonce();
        let raw_query = sign::build_query(stamp_ms, device_id, install_id);
        let url = format!("{BASE_URL}{}?{raw_query}", comment_path(&req.vid));
        let mut headers = std::collections::BTreeMap::new();
        headers.insert("User-Agent".into(), "com.phoenix.read/73532 (Linux; U; Android 16; zh_CN; 25053RT47C; Build/BP2A.250605.031.A3; Cronet/TTNetVersion:04657795 2026-01-23 QuicVersion:c67e9834 2025-09-08)".into());
        headers.insert("Accept".into(), "application/json".into());
        headers.insert("X-XS-From-Web".into(), "0".into());
        headers.insert("Sdk-Version".into(), "2".into());
        headers.insert(
            "Content-Type".into(),
            "application/json; charset=utf-8".into(),
        );
        headers.insert("Comment-Source".into(), "601".into());
        headers.insert("Server-Channel".into(), "1000".into());
        headers.extend(sign::sign_comment_headers(
            &raw_query, stamp, &nonce, "8662",
        ));
        let body = build_body(&req.vid, &req.series_id, start, duration);
        let body_text = serde_json::to_string(&body).unwrap_or_default();
        let outcome = transport(&url, &body_text, &headers);
        let payload_value = match outcome {
            TransportResult::Ok(text) => {
                if text.len() > MAX_RESPONSE_BYTES {
                    failure = "弹幕接口暂不可用（已尝试官方签名请求），请稍后重试".into();
                    break;
                }
                match serde_json::from_str::<Value>(&text) {
                    Ok(v) => {
                        let code_ok = v
                            .get("code")
                            .map(|c| c.as_i64() == Some(0) || c.as_str() == Some("0"))
                            .unwrap_or(false);
                        let has_list = v
                            .get("data")
                            .and_then(|d| d.get("data_list"))
                            .map(|l| l.is_array())
                            .unwrap_or(false);
                        if !code_ok || !has_list {
                            failure = if collected.is_empty() {
                                "弹幕接口暂不可用（已尝试官方签名请求），请稍后重试".into()
                            } else {
                                "后续弹幕加载中断，已保留已获取的部分".into()
                            };
                            break;
                        }
                        v
                    }
                    Err(_) => {
                        failure = "弹幕接口暂不可用（已尝试官方签名请求），请稍后重试".into();
                        break;
                    }
                }
            }
            TransportResult::IdentityIo => {
                failure = "弹幕本机配置读取或保存失败，请检查资料目录权限后重试".into();
                break;
            }
            TransportResult::HttpStatus(code) => {
                failure = if !collected.is_empty() {
                    "后续弹幕加载中断，已保留已获取的部分".into()
                } else if code > 0 {
                    format!("弹幕接口不可用（HTTP {code}），已尝试官方签名请求；可改用「本集评论」")
                } else {
                    "弹幕接口不可用（HTTP 错误），已尝试官方签名请求；可改用「本集评论」".into()
                };
                break;
            }
            TransportResult::Timeout => {
                failure = if !collected.is_empty() {
                    "后续弹幕加载中断，已保留已获取的部分".into()
                } else {
                    "弹幕接口响应超时（已用官方签名请求），可稍后再试".into()
                };
                break;
            }
            TransportResult::Network(_) => {
                failure = if !collected.is_empty() {
                    "后续弹幕加载中断，已保留已获取的部分".into()
                } else {
                    "弹幕接口暂不可用（已尝试官方签名请求），请稍后重试".into()
                };
                break;
            }
        };
        let (page_items, next_ms, has_more) = parse_page(Some(&payload_value), &req.vid);
        if !page_items.is_empty() {
            empty_pages = 0;
        } else {
            empty_pages += 1;
        }
        for item in page_items {
            let Some(seconds) = to_seconds(item.get("timeRaw")) else {
                continue;
            };
            let text = clean_control(item.get("text").and_then(Value::as_str).unwrap_or(""));
            if text.is_empty() || text.chars().count() > MAX_TEXT_LEN {
                continue;
            }
            let key = format!("{:.3}|{text}", seconds);
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            collected.push(json!({
                "time": seconds,
                "text": text,
                "color": item["color"],
                "mode": item["mode"],
            }));
            if collected.len() >= MAX_ITEMS {
                break;
            }
        }
        if collected.len() >= MAX_ITEMS {
            truncated = true;
            break;
        }
        match next_ms {
            None => {
                if has_more == Some(true) {
                    truncated = true;
                    if collected.is_empty() {
                        failure = "弹幕接口未返回有效分页，请稍后重试".into();
                    }
                }
                break;
            }
            Some(next) => {
                if next <= start
                    || next > (MAX_TIME_SECONDS as i64) * 1000
                    || empty_pages >= MAX_EMPTY_PAGES
                    || page == MAX_PAGES - 1
                {
                    truncated = true;
                    if collected.is_empty() {
                        failure = "弹幕接口未返回有效分页，请稍后重试".into();
                    }
                    break;
                }
                start = next;
                duration = duration
                    .max(start + EFFECTIVE_DURATION_MS)
                    .min(MAX_DURATION_MS);
            }
        }
    }
    collected.sort_by(|a, b| {
        a["time"]
            .as_f64()
            .unwrap_or(0.0)
            .partial_cmp(&b["time"].as_f64().unwrap_or(0.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let result = finalize(
        &req.series_id,
        &req.vid,
        collected.clone(),
        truncated,
        &failure,
    );
    present(&result, collected, req.limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERIES: &str = "7503745441910017049";
    const VID: &str = "7503780574541122622";

    fn comment(overrides: Value) -> Value {
        let mut common = json!({"group_id": VID, "status": "1", "content": {"text": "好家伙"}});
        if let Some(c) = overrides.get("common").and_then(Value::as_object) {
            for (k, v) in c {
                if k == "content" && v.is_object() {
                    if let (Some(dst), Some(src)) = (
                        common.get_mut("content").and_then(Value::as_object_mut),
                        v.as_object(),
                    ) {
                        for (ck, cv) in src {
                            dst.insert(ck.clone(), cv.clone());
                        }
                    }
                } else {
                    common[k] = v.clone();
                }
            }
        }
        json!({
            "comment": {
                "common": common,
                "expand": {"offset_time": overrides.get("offset").cloned().unwrap_or(json!(1200))},
            }
        })
    }

    fn page(rows: Vec<Value>, extra: Option<Value>, info: Option<Value>) -> Value {
        let mut data = json!({"data_list": rows});
        if let Some(e) = extra {
            data["extra"] = e;
        }
        if let Some(i) = info {
            data["common_list_info"] = i;
        }
        json!({"code": 0, "data": data})
    }

    #[test]
    fn parses_offsets_sorts_dedupes_and_drops_dirty_rows() {
        let payload = page(
            vec![
                comment(json!({"offset": 3000})),
                comment(json!({"offset": 1000, "common": {"content": {"text": "前\u{0}后"}}})),
                comment(json!({"offset": 1000, "common": {"content": {"text": "前 后"}}})),
                comment(json!({"offset": 2000, "common": {"group_id": "999"}})),
                comment(json!({"offset": 2000, "common": {"status": "2"}})),
                comment(json!({"offset": 2000, "common": {"content": {"text": "x".repeat(300)}}})),
            ],
            None,
            None,
        );
        let (items, next, more) = parse_page(Some(&payload), VID);
        assert_eq!(items.len(), 4);
        assert_eq!(next, None);
        assert_eq!(more, None);
        assert_eq!(items[0]["color"], "#FFFFFF");
        assert_eq!(items[0]["mode"], "scroll");
        assert_eq!(to_seconds(Some(&json!(-1))), None);
        assert_eq!(to_seconds(Some(&json!(999999999999u64))), None);
        assert_eq!(to_seconds(Some(&json!(1500))), Some(1.5));
        assert_eq!(to_seconds(Some(&json!(true))), None);
        assert_eq!(normalize_color(Some(&json!(16711680))), "#FF0000");
        assert_eq!(normalize_color(Some(&json!("0xFF0000"))), "#FF0000");
        assert_eq!(normalize_color(Some(&json!("#00ff00"))), "#00FF00");
        assert_eq!(normalize_color(Some(&json!("乱七八糟"))), "#FFFFFF");
        assert_eq!(normalize_color(Some(&json!(-1))), "#FFFFFF");
        assert_eq!(normalize_color(None), "#FFFFFF");
        assert_eq!(clean_control("前\u{0}后"), "前 后");
    }

    fn fake_fetch(pages: Vec<Value>) -> Value {
        let idx = std::cell::Cell::new(0usize);
        let result = run_fetch(
            &json!({"seriesId": SERIES, "vid": VID}),
            |_url, _body, _headers| {
                let i = idx.get();
                idx.set(i + 1);
                let p = pages
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| page(vec![], None, None));
                TransportResult::Ok(p.to_string())
            },
            || 1760000000000,
            || [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
            "1000000000000000001",
            "1000000000000000002",
        );
        result
    }

    #[test]
    fn paginates_extra_and_common_list_info_and_honors_has_more_false() {
        let one = fake_fetch(vec![
            page(
                vec![comment(json!({"offset": 1000}))],
                Some(json!({"next_query_danmaku_list_time": 5000})),
                None,
            ),
            page(
                vec![comment(
                    json!({"offset": 6000, "common": {"content": {"text": "第二页"}}}),
                )],
                None,
                None,
            ),
        ]);
        assert_eq!(one["success"], true);
        assert_eq!(one["items"][0]["time"], 1.0);
        assert_eq!(one["items"][1]["text"], "第二页");

        let two = fake_fetch(vec![
            page(
                vec![comment(json!({}))],
                None,
                Some(json!({"has_more": true, "cursor": {"end_offset_time": 9000}})),
            ),
            page(
                vec![comment(
                    json!({"offset": 9000, "common": {"content": {"text": "末页"}}}),
                )],
                None,
                None,
            ),
        ]);
        assert_eq!(two["items"].as_array().unwrap().len(), 2);

        let mut calls = 0usize;
        let stopped = run_fetch(
            &json!({"seriesId": SERIES, "vid": VID}),
            |_, _, _| {
                calls += 1;
                TransportResult::Ok(
                    page(
                        vec![comment(json!({}))],
                        None,
                        Some(json!({"has_more": false, "cursor": {"end_offset_time": 900000}})),
                    )
                    .to_string(),
                )
            },
            || 1760000000000,
            || [0u8; 11],
            "1000000000000000001",
            "1000000000000000002",
        );
        assert_eq!(calls, 1);
        assert_eq!(stopped["success"], true);
    }

    #[test]
    fn reports_failures_and_limits_without_claiming_empty() {
        let failed = run_fetch(
            &json!({"seriesId": SERIES, "vid": VID}),
            |_, _, _| TransportResult::HttpStatus(502),
            || 1760000000000,
            || [0u8; 11],
            "1000000000000000001",
            "1000000000000000002",
        );
        assert_eq!(failed["success"], false);
        assert!(failed["notice"].as_str().unwrap().contains("HTTP 502"));
        assert!(failed["notice"]
            .as_str()
            .unwrap()
            .contains("已尝试官方签名请求"));
        assert!(!failed["notice"].as_str().unwrap().contains("暂无弹幕"));

        let partial_calls = std::cell::Cell::new(0usize);
        let partial = run_fetch(
            &json!({"seriesId": SERIES, "vid": VID, "limit": 2}),
            |_, _, _| {
                let n = partial_calls.get();
                partial_calls.set(n + 1);
                if n == 0 {
                    TransportResult::Ok(page(vec![
                        comment(json!({"offset": 1000, "common": {"content": {"text": "第1条"}}})),
                        comment(json!({"offset": 2000, "common": {"content": {"text": "第2条"}}})),
                        comment(json!({"offset": 3000, "common": {"content": {"text": "第3条"}}})),
                    ], Some(json!({"next_query_danmaku_list_time": 9000})), None).to_string())
                } else {
                    TransportResult::Network("net".into())
                }
            },
            || 1760000000000,
            || [0u8; 11],
            "1000000000000000001",
            "1000000000000000002",
        );
        assert_eq!(partial["items"].as_array().unwrap().len(), 2);
        assert_eq!(partial["truncated"], true);
        assert!(partial["notice"]
            .as_str()
            .unwrap()
            .contains("后续弹幕加载中断"));

        let invalid = run_fetch(
            &json!({"seriesId": "hema:123", "vid": "1"}),
            |_, _, _| panic!("must not call transport"),
            || 0,
            || [0u8; 11],
            "1000000000000000001",
            "1000000000000000002",
        );
        assert_eq!(invalid["success"], false);
        assert!(invalid["error"].as_str().unwrap().contains("仅红果来源"));
    }
}

// ===================== live transport / identity file / cache =====================

use crate::transport::HttpTransport;
use hg_net::http::HttpRequest;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const DANMAKU_UA: &str = "com.phoenix.read/73532 (Linux; U; Android 16; zh_CN; 25053RT47C; Build/BP2A.250605.031.A3; Cronet/TTNetVersion:04657795 2026-01-23 QuicVersion:c67e9834 2025-09-08)";
const CACHE_TTL_OK: i64 = 5 * 60 * 1000;
const CACHE_TTL_FAIL: i64 = 15 * 1000;
const CACHE_MAX: usize = 64;

struct IdentityState {
    identity_file: Option<PathBuf>,
    override_identity: Option<(String, String)>,
    cached: Option<(String, String)>,
}

fn identity_state() -> &'static Mutex<IdentityState> {
    static STATE: OnceLock<Mutex<IdentityState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(IdentityState {
            identity_file: None,
            override_identity: None,
            cached: None,
        })
    })
}

pub fn set_device_identity_file(path: Option<&Path>) {
    let mut state = identity_state().lock().unwrap_or_else(|p| p.into_inner());
    state.identity_file = path.map(|p| p.to_path_buf());
    state.cached = None;
}

pub fn set_device_identity(device_id: Option<&str>, install_id: Option<&str>) {
    let mut state = identity_state().lock().unwrap_or_else(|p| p.into_inner());
    state.override_identity = device_id
        .zip(install_id)
        .map(|(d, i)| (d.to_string(), i.to_string()));
    state.cached = None;
}

fn valid_19(value: &str) -> bool {
    value.len() == 19 && value.bytes().all(|b| b.is_ascii_digit())
}

fn load_or_create_identity() -> Result<(String, String), ()> {
    let state_snapshot = {
        let state = identity_state().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(override_identity) = &state.override_identity {
            return Ok(override_identity.clone());
        }
        if let Some(cached) = &state.cached {
            return Ok(cached.clone());
        }
        (state.identity_file.clone(),)
    };
    let (identity_file,) = state_snapshot;
    let create = || (sign::new_device_id(), sign::new_device_id());
    let loaded = if let Some(path) = &identity_file {
        (|| -> Result<(String, String), ()> {
            if path.exists() {
                let text = std::fs::read_to_string(path).map_err(|_| ())?;
                let parsed: Value = serde_json::from_str(&text).map_err(|_| ())?;
                let device_id = parsed.get("deviceId").and_then(Value::as_str).unwrap_or("");
                let install_id = parsed
                    .get("installId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !valid_19(device_id) || !valid_19(install_id) {
                    return Err(());
                }
                return Ok((device_id.to_string(), install_id.to_string()));
            }
            let created = create();
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|_| ())?;
            }
            let content =
                serde_json::to_string(&json!({"deviceId": created.0, "installId": created.1}))
                    .map_err(|_| ())?;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            match options.open(path) {
                Ok(mut file) => {
                    use std::io::Write;
                    file.write_all(content.as_bytes()).map_err(|_| ())?;
                    Ok(created)
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let text = std::fs::read_to_string(path).map_err(|_| ())?;
                    let parsed: Value = serde_json::from_str(&text).map_err(|_| ())?;
                    let device_id = parsed.get("deviceId").and_then(Value::as_str).unwrap_or("");
                    let install_id = parsed
                        .get("installId")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if !valid_19(device_id) || !valid_19(install_id) {
                        return Err(());
                    }
                    Ok((device_id.to_string(), install_id.to_string()))
                }
                Err(_) => Err(()),
            }
        })()
    } else {
        Ok(create())
    }?;
    let mut state = identity_state().lock().unwrap_or_else(|p| p.into_inner());
    state.cached = Some(loaded.clone());
    Ok(loaded)
}

struct DanmakuCacheEntry {
    value: Value,
    expires: i64,
}

fn live_cache() -> &'static Mutex<HashMap<String, DanmakuCacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<String, DanmakuCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn reset_live_danmaku_cache() {
    live_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clear();
}

fn live_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn fetch_danmaku_with<T: HttpTransport>(transport: &T, options: &Value) -> Value {
    let req = match validate_fetch_options(Some(options)) {
        Ok(r) => r,
        Err(result) => return result,
    };
    let fresh = options.get("fresh").and_then(Value::as_bool) == Some(true);
    let cache_key = format!("{}:{}", req.series_id, req.vid);
    if !fresh {
        let guard = live_cache().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = guard.get(&cache_key) {
            if entry.expires > live_now_ms() {
                return entry.value.clone();
            }
        }
    }
    let (device_id, install_id) = match load_or_create_identity() {
        Ok(v) => v,
        Err(_) => {
            let fake = run_fetch(
                options,
                |_, _, _| TransportResult::IdentityIo,
                || 0,
                || [0u8; NONCE_BYTES],
                "",
                "",
            );
            return fake;
        }
    };
    let calls = std::cell::Cell::new(0u32);
    let result = run_fetch(
        options,
        |url, body, headers| {
            if calls.get() > 0 {
                std::thread::sleep(std::time::Duration::from_millis(120));
            }
            calls.set(calls.get() + 1);
            let request = HttpRequest {
                method: "POST".into(),
                url: url.to_string(),
                headers: headers
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
                body: Some(body.as_bytes().to_vec()),
                timeout_ms: 20_000,
                max_redirects: 0,
                max_bytes: MAX_RESPONSE_BYTES,
            };
            match transport.send(&request) {
                Ok(response) => {
                    if !(200..300).contains(&response.status) {
                        TransportResult::HttpStatus(response.status)
                    } else {
                        TransportResult::Ok(response.text())
                    }
                }
                Err(error) => {
                    if error.contains("超时") || error.to_ascii_lowercase().contains("timeout") {
                        TransportResult::Timeout
                    } else {
                        TransportResult::Network(error)
                    }
                }
            }
        },
        || live_now_ms() as u64,
        || {
            use rand::RngCore;
            let mut nonce = [0u8; NONCE_BYTES];
            rand::thread_rng().fill_bytes(&mut nonce);
            nonce
        },
        &device_id,
        &install_id,
    );
    let failed = result.get("success").and_then(Value::as_bool) != Some(true)
        || !result
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty();
    let mut guard = live_cache().lock().unwrap_or_else(|p| p.into_inner());
    guard.insert(
        cache_key,
        DanmakuCacheEntry {
            value: result.clone(),
            expires: live_now_ms() + if failed { CACHE_TTL_FAIL } else { CACHE_TTL_OK },
        },
    );
    if guard.len() > CACHE_MAX {
        if let Some(oldest) = guard.keys().next().cloned() {
            guard.remove(&oldest);
        }
    }
    result
}

pub fn fetch_danmaku(options: &Value) -> Value {
    let transport = crate::transport::GuardedTransport::default();
    fetch_danmaku_with(&transport, options)
}

#[cfg(test)]
mod live_tests {
    use super::*;
    use hg_net::http::HttpResponse;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    struct Mock {
        calls: Arc<AtomicUsize>,
        body: String,
    }
    impl HttpTransport for Mock {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(request.method, "POST");
            assert!(request
                .headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("X-Gorgon")));
            Ok(HttpResponse {
                status: 200,
                headers: Default::default(),
                body: self.body.clone().into_bytes(),
                final_url: request.url.clone(),
            })
        }
    }

    #[test]
    fn live_fetch_creates_identity_file_reuses_cache_and_reports_identity_io() {
        reset_live_danmaku_cache();
        let dir = std::env::temp_dir().join(format!("hg-danmaku-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let identity_path = dir.join("identity.json");
        set_device_identity_file(Some(&identity_path));
        set_device_identity(None, None);
        let rows = vec![
            json!({"comment": {"common": {"group_id": "7503780574541122622", "status": "1", "content": {"text": "弹幕"}},
            "expand": {"offset_time": 1500}}}),
        ];
        let body = json!({"code": 0, "data": {"data_list": rows, "common_list_info": {"has_more": false}}}).to_string();
        let calls = Arc::new(AtomicUsize::new(0));
        let mock = Mock {
            calls: calls.clone(),
            body,
        };
        let options = json!({"seriesId": "7503745441910017049", "vid": "7503780574541122622"});
        let first = fetch_danmaku_with(&mock, &options);
        assert_eq!(first["success"], true);
        assert_eq!(first["items"][0]["text"], "弹幕");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(&identity_path).unwrap()).unwrap();
        assert_eq!(saved["deviceId"].as_str().unwrap().len(), 19);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&identity_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        let second = fetch_danmaku_with(&mock, &options);
        assert_eq!(second, first);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "second call should hit cache"
        );
        // Invalid identity file reports identity IO failure.
        reset_live_danmaku_cache();
        std::fs::write(&identity_path, "{bad").unwrap();
        set_device_identity_file(Some(&identity_path));
        set_device_identity(None, None);
        let invalid = fetch_danmaku_with(&mock, &options);
        assert_eq!(invalid["success"], false);
        assert!(invalid["error"].as_str().unwrap().contains("本机配置"));
        set_device_identity_file(None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
