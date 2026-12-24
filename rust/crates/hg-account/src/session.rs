//! Account session service compatible with `createAccountService` in
//! `src/native/account-session.js`: encrypted session persistence, QR/SMS/web
//! login, history & favorites synchronization, progress sync and interactions.

use crate::extras::*;
use crate::favorites::*;
use crate::http::*;
use crate::phone_login::*;
use hg_core::store::SafeStorage;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

pub const WEB_BASE: &str = "https://hongguoduanju.com";
pub const WEB_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Safari/537.36";
const CLOUD_PROGRESS_LIMIT: i64 = 50;
const RETRYABLE_STATUSES: [u16; 4] = [429, 502, 503, 504];

pub fn safe_message(error: &str, fallback: &str) -> String {
    let mut text = if error.trim().is_empty() {
        fallback.to_string()
    } else {
        error.to_string()
    };
    let url_re = Regex::new(r"https?://\S+").unwrap();
    text = url_re.replace_all(&text, "[地址]").into_owned();
    for key in [
        "sessionid_ss",
        "sessionid",
        "sid_tt",
        "sid_guard",
        "uid_tt_ss",
        "uid_tt",
        "odin_tt",
        "passport_csrf_token",
    ] {
        let re = Regex::new(&format!(r"(?i)({key})=[^;\s]+")).unwrap();
        text = re.replace_all(&text, format!("$1=[已隐藏]")).into_owned();
    }
    let hdr_re = Regex::new(r"(?i)(?:cookie|authorization|x-tt-token)\s*:\s*[^\r\n]+").unwrap();
    text = hdr_re.replace_all(&text, "[已隐藏]").into_owned();
    text.chars().take(160).collect()
}

pub fn clean_account_text(value: Option<&Value>) -> String {
    let raw = match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
    };
    let stripped = Regex::new(r"<[^>]*>")
        .unwrap()
        .replace_all(&raw, "")
        .into_owned();
    let decoded = stripped
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    Regex::new(r"\s+")
        .unwrap()
        .replace_all(&decoded, " ")
        .trim()
        .to_string()
}

pub fn clean_account_cover(value: Option<&Value>) -> String {
    let text = match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(v) => v.to_string(),
    };
    let url = if let Some(rest) = text.strip_prefix("//") {
        format!("https:{rest}")
    } else {
        text
    };
    let Ok(parsed) = url::Url::parse(&url) else {
        return String::new();
    };
    if !hg_sources::web_guard::is_public_media_url(&url) {
        return String::new();
    }
    let host = parsed.host_str().unwrap_or("");
    if parsed.path().to_ascii_lowercase().ends_with(".heic") {
        if host.ends_with("-reading-sign.fqnovelpic.com") {
            let source = parsed
                .path()
                .split_once("~tplv-")
                .map(|(a, _)| a)
                .unwrap_or(parsed.path());
            return format!("https://p3-novel.byteimg.com{source}~tplv-shrink:320:0.webp");
        }
        return String::new();
    }
    parsed.to_string()
}

fn js_num(value: Option<&Value>) -> f64 {
    match value {
        None | Some(Value::Null) => 0.0,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        _ => 0.0,
    }
}

fn js_string(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(v) => v.to_string(),
    }
}

fn json_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|v| v != 0.0 && !v.is_nan()).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

fn pick_truthy<'a>(item: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|key| item.get(*key).filter(|value| json_truthy(value)))
}

fn nullish_field<'a>(item: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    let obj = item.as_object()?;
    for key in keys {
        if let Some(value) = obj.get(*key).filter(|value| !value.is_null()) {
            return Some(value);
        }
    }
    None
}

fn id_1_30(text: &str) -> bool {
    !text.is_empty() && text.len() <= 30 && text.chars().all(|c| c.is_ascii_digit())
}

fn id_1_30_nonzero(text: &str) -> bool {
    id_1_30(text) && text.chars().any(|c| c != '0')
}

fn truthy_delete_flag(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(true)))
        || matches!(value, Some(Value::Number(n)) if n.as_f64() == Some(1.0))
        || matches!(value, Some(Value::String(s)) if s == "1")
}

fn number_equals_one(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Number(n)) => n.as_f64() == Some(1.0),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok() == Some(1.0),
        Some(Value::Bool(b)) => *b,
        _ => false,
    }
}

pub fn is_deleted_history_row(row: &Value) -> bool {
    if !row.is_object() {
        return false;
    }
    truthy_delete_flag(row.get("is_delete"))
        || truthy_delete_flag(row.get("is_deleted"))
        || number_equals_one(row.get("delete_status"))
}

fn finite_or_zero(value: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

fn js_floor_i64(value: f64) -> i64 {
    let v = finite_or_zero(value).floor().max(0.0);
    if v >= i64::MAX as f64 {
        i64::MAX
    } else {
        v as i64
    }
}

fn js_round_i64(value: f64) -> i64 {
    let v = finite_or_zero(value).round().max(0.0);
    if v >= i64::MAX as f64 {
        i64::MAX
    } else {
        v as i64
    }
}

fn nullish_string_field(item: &Value, keys: &[&str]) -> String {
    let Some(obj) = item.as_object() else {
        return String::new();
    };
    for key in keys {
        if let Some(value) = obj.get(*key).filter(|v| !v.is_null()) {
            return js_string(Some(value)).trim().to_string();
        }
    }
    String::new()
}

pub fn history_delete_payload(entries: &[Value], update_time_ms: i64) -> Result<String, String> {
    let raw_now = if update_time_ms == 0 {
        now_millis()
    } else {
        update_time_ms
    };
    let now_ms = raw_now.max(0);
    let mut serialized: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for item in entries {
        let sid = if item.is_object() {
            nullish_string_field(item, &["series_id", "book_id"])
        } else {
            js_string(Some(item)).trim().to_string()
        };
        if !id_1_30_nonzero(&sid) || !seen.insert(sid.clone()) {
            continue;
        }
        let vid_raw = if item.is_object() {
            nullish_string_field(item, &["episode_id", "vid"])
        } else {
            String::new()
        };
        let vid = if id_1_30_nonzero(&vid_raw) {
            vid_raw
        } else {
            "0".to_string()
        };
        let vid_index = js_floor_i64(js_num(item.get("vid_index")));
        let current_time = finite_or_zero(js_num(item.get("currentTime")));
        let play_ms = js_round_i64(current_time * 1000.0);
        let raw_updated = finite_or_zero(js_num(item.get("updatedAt")));
        let read_ms = if raw_updated == 0.0 {
            now_ms
        } else {
            js_floor_i64(raw_updated)
        };
        serialized.push(format!(
            "{{\"book_id\":{sid},\"book_type\":2,\"vid\":{vid},\"vid_index\":{vid_index},\"current_play_position\":{play_ms},\"player_accumulate_total_time\":{play_ms},\"read_timestamp_ms\":{read_ms},\"update_timestamp_ms\":{now_ms},\"is_delete\":true,\"use_soft_delete\":true}}"
        ));
    }
    if serialized.is_empty() {
        return Err("请选择要删除的云端观看记录".into());
    }
    Ok(format!("{{\"update_datas\":[{}]}}", serialized.join(",")))
}

pub fn history_upsert_payload(entries: &[Value], update_time_ms: u64) -> String {
    let now_ms = if update_time_ms == 0 {
        now_millis().max(0) as u64
    } else {
        update_time_ms
    };
    let mut serialized: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for item in entries {
        let sid = nullish_string_field(item, &["book_id", "series_id"]);
        if !id_1_30_nonzero(&sid) || !seen.insert(sid.clone()) {
            continue;
        }
        let vid_raw = nullish_string_field(item, &["item_id", "vid", "episode_id"]);
        let vid = if id_1_30_nonzero(&vid_raw) {
            vid_raw
        } else {
            "0".to_string()
        };
        let raw_index = finite_or_zero(js_num(item.get("vid_index")));
        let vid_index = js_floor_i64(if raw_index == 0.0 { 1.0 } else { raw_index }).max(1);
        let raw_play = finite_or_zero(js_num(item.get("current_play_time")));
        let play_source = if raw_play != 0.0 {
            raw_play
        } else {
            finite_or_zero(js_num(item.get("currentTime"))) * 1000.0
        };
        let play_ms = js_round_i64(play_source).max(1000);
        let raw_read = finite_or_zero(js_num(nullish_field(
            item,
            &["read_timestamp_ms", "updatedAt"],
        )));
        let read_ms = if raw_read == 0.0 {
            now_ms
        } else {
            js_floor_i64(raw_read).max(0) as u64
        };
        serialized.push(format!(
            "{{\"book_id\":{sid},\"book_type\":2,\"vid\":{vid},\"vid_index\":{vid_index},\"current_play_position\":{play_ms},\"player_accumulate_total_time\":{play_ms},\"read_timestamp_ms\":{read_ms},\"update_timestamp_ms\":{now_ms},\"is_delete\":false,\"use_soft_delete\":false}}"
        ));
    }
    if serialized.is_empty() {
        return String::new();
    }
    format!("{{\"update_datas\":[{}]}}", serialized.join(","))
}

fn non_zero_error(payload: &Value, allow_null: bool) -> Result<Option<Value>, String> {
    let obj = payload
        .as_object()
        .ok_or_else(|| "红果账号接口返回格式异常".to_string())?;
    if let Some(message) = obj.get("message").and_then(Value::as_str) {
        if !message.trim().is_empty() && message.trim().to_lowercase() != "success" {
            let desc = obj
                .get("data")
                .and_then(|d| d.get("description"))
                .and_then(Value::as_str)
                .unwrap_or(message);
            let cleaned = clean_account_text(Some(&Value::String(desc.into())));
            return Err(if cleaned.is_empty() {
                "红果账号操作未完成".into()
            } else {
                cleaned
            });
        }
    }
    if let Some(code) = obj.get("code") {
        let code_num = match code {
            Value::String(s) => s.trim().parse::<f64>().ok(),
            Value::Number(n) => n.as_f64(),
            _ => None,
        };
        if code_num != Some(0.0) {
            let cleaned = clean_account_text(obj.get("message").or_else(|| obj.get("msg")));
            return Err(if cleaned.is_empty() {
                format!("红果账号接口返回错误（{code}）")
            } else {
                cleaned
            });
        }
    }
    match obj.get("data") {
        Some(Value::Object(map)) => Ok(Some(Value::Object(map.clone()))),
        Some(Value::Null) | None if allow_null => Ok(None),
        _ => Err("红果账号接口返回内容为空".into()),
    }
}

pub fn response_data(payload: &Value) -> Result<Value, String> {
    non_zero_error(payload, false)?.ok_or_else(|| "红果账号接口返回内容为空".into())
}

pub fn response_data_allowing_empty(payload: &Value) -> Result<Option<Value>, String> {
    non_zero_error(payload, true)
}

pub fn parse_qr(payload: &Value) -> Result<Value, String> {
    let data = response_data(payload)?;
    let token = data
        .get("token")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let source = data
        .get("qrcode")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if token.is_empty() || source.is_empty() {
        return Err("红果登录二维码格式已变化".into());
    }
    let image = if source.to_ascii_lowercase().starts_with("data:image/") {
        source
    } else {
        format!(
            "data:image/png;base64,{}",
            source.split("base64,").last().unwrap_or(&source)
        )
    };
    let raw = js_num(data.get("expire_time"));
    let expires_in = if raw > 1_000_000_000.0 {
        let now_sec = now_millis() as f64 / 1000.0;
        ((raw - now_sec.floor()).max(0.0).min(600.0)).round() as i64
    } else {
        (if raw == 0.0 { 180.0 } else { raw })
            .max(0.0)
            .min(600.0)
            .round() as i64
    };
    Ok(json!({"token": token, "image": image, "expiresIn": expires_in}))
}

pub fn parse_passport_profile(payload: &Value) -> Result<Value, String> {
    let data = response_data(payload)?;
    let raw = data
        .get("user_id_str")
        .filter(|v| !v.is_null())
        .or_else(|| data.get("user_id").filter(|v| !v.is_null()));
    let id = js_string(raw).trim().to_string();
    if id.is_empty() {
        return Err("登录态未通过红果账号验证，请重新扫码".into());
    }
    if !Regex::new(r"^\d{1,30}$").unwrap().is_match(&id)
        || !Regex::new(r"[1-9]").unwrap().is_match(&id)
    {
        return Err("红果账号编号无效，请重新扫码".into());
    }
    let nickname = clean_account_text(pick_truthy(&data, &["screen_name", "name", "username"]));
    Ok(json!({"id": id, "nickname": if nickname.is_empty() { "红果用户" } else { &nickname }}))
}

fn placeholder_nickname_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^用户\d{5,}$").unwrap())
}

pub fn is_placeholder_nickname(value: &str) -> bool {
    let text = clean_account_text(Some(&Value::String(value.to_string())));
    text.is_empty() || text == "红果用户" || placeholder_nickname_re().is_match(&text)
}

pub fn parse_stored_profile(value: Option<&Value>) -> Option<Value> {
    let value = value?;
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if !Regex::new(r"^\d{1,30}$").unwrap().is_match(&id)
        || !Regex::new(r"[1-9]").unwrap().is_match(&id)
    {
        return None;
    }
    let nickname = clean_account_text(value.get("nickname"));
    let avatar = clean_account_cover(value.get("avatar"));
    let mut map = Map::new();
    map.insert("id".into(), Value::String(id));
    map.insert(
        "nickname".into(),
        Value::String(if nickname.is_empty() {
            "红果用户".into()
        } else {
            nickname
        }),
    );
    if !avatar.is_empty() {
        map.insert("avatar".into(), Value::String(avatar));
    }
    Some(Value::Object(map))
}

/// Extract the App account nickname and avatar from `/reading/user/info/v1/`
/// or `/reading/user/profile/get/v` payloads. Candidate order mirrors
/// `extractAppProfile` in `src/native/account-session.js`.
pub fn extract_app_profile(raw: &Value) -> (String, String) {
    let Some(data) = raw.get("data").filter(|value| value.is_object()) else {
        return (String::new(), String::new());
    };
    let candidates: Vec<&Value> = [
        data.get("ugc_user").and_then(|u| u.get("base_info")),
        data.get("user_info").and_then(|u| u.get("base_info")),
        data.get("user_info"),
        data.get("profile"),
        data.get("author_info"),
        Some(data),
    ]
    .into_iter()
    .flatten()
    .filter(|item| item.is_object())
    .collect();
    let mut nickname = String::new();
    let mut avatar = String::new();
    for obj in candidates {
        if nickname.is_empty() {
            nickname = clean_account_text(pick_truthy(
                obj,
                &["user_name", "screen_name", "name", "nickname"],
            ));
        }
        if avatar.is_empty() {
            avatar = clean_account_cover(pick_truthy(
                obj,
                &[
                    "user_avatar",
                    "expand_user_avatar",
                    "avatar_url",
                    "expand_avatar_url",
                    "avatar",
                ],
            ));
        }
        if !nickname.is_empty() && !avatar.is_empty() {
            break;
        }
    }
    (nickname, avatar)
}

pub fn parse_history_payload(payload: &Value, limit: Option<usize>) -> Result<Value, String> {
    let data = response_data(payload)?;
    let rows = data
        .get("data_list")
        .and_then(Value::as_array)
        .ok_or_else(|| "APP 观看记录格式已变化".to_string())?;
    let raw_count = rows.len();
    let mut parsed: Vec<Value> = Vec::new();
    for row in rows {
        if is_deleted_history_row(row) {
            continue;
        }
        let mut series_id = js_string(row.get("book_id_str").filter(|v| !v.is_null()))
            .trim()
            .to_string();
        if series_id.is_empty() {
            series_id = js_string(row.get("book_id").filter(|v| !v.is_null()))
                .trim()
                .to_string();
        }
        if series_id.is_empty() {
            series_id = js_string(row.get("series_id").filter(|v| !v.is_null()))
                .trim()
                .to_string();
        }
        let mut episode_id = js_string(row.get("vid").filter(|v| !v.is_null()))
            .trim()
            .to_string();
        if episode_id.is_empty() {
            episode_id = js_string(row.get("item_id").filter(|v| !v.is_null()))
                .trim()
                .to_string();
        }
        if !id_1_30_nonzero(&series_id) || !id_1_30(&episode_id) {
            continue;
        }
        let index = js_num(row.get("vid_index"));
        let pos = row
            .get("current_play_position")
            .filter(|v| !v.is_null())
            .or_else(|| row.get("current_play_time"));
        let dur = row
            .get("duration")
            .filter(|v| !v.is_null())
            .or_else(|| row.get("current_total_time"));
        let raw_time = {
            let a = js_num(row.get("read_timestamp_ms"));
            if a != 0.0 {
                a
            } else {
                js_num(row.get("last_watch_time"))
            }
        };
        let updated_at = if raw_time > 0.0 && raw_time < 10_000_000_000.0 {
            raw_time * 1000.0
        } else {
            raw_time
        };
        let title = row
            .get("series_title")
            .filter(|v| !v.is_null())
            .or_else(|| row.get("book_name"));
        let cover = row
            .get("series_cover_url")
            .filter(|v| !v.is_null())
            .or_else(|| row.get("thumb_url").filter(|v| !v.is_null()))
            .or_else(|| row.get("cover"));
        let total = row
            .get("episode_cnt")
            .filter(|v| !v.is_null())
            .or_else(|| row.get("episode_count"));
        parsed.push(json!({
            "series_id": series_id,
            "series_title": clean_account_text(title),
            "cover": clean_account_cover(cover),
            "episode_id": episode_id,
            "vid_index": if index.fract() == 0.0 && index > 0.0 && index <= 9_007_199_254_740_991.0 { index as i64 } else { 0 },
            "currentTime": (js_num(pos) / 1000.0).max(0.0),
            "duration": (js_num(dur) / 1000.0).max(0.0),
            "updatedAt": updated_at,
            "total": js_num(total).max(0.0),
            "account": true,
        }));
    }
    parsed.sort_by(|a, b| {
        js_num(b.get("updatedAt"))
            .partial_cmp(&js_num(a.get("updatedAt")))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut seen = HashSet::new();
    parsed.retain(|row| seen.insert(row["series_id"].as_str().unwrap_or("").to_string()));
    let rows = match limit {
        Some(n) => parsed.into_iter().take(n).collect(),
        None => parsed,
    };
    let has_more = data.get("has_more").and_then(Value::as_bool) == Some(true)
        || payload.get("has_more").and_then(Value::as_bool) == Some(true);
    Ok(json!({"rows": rows, "rawCount": raw_count, "hasMore": has_more}))
}

pub fn parse_history(payload: &Value) -> Result<Vec<Value>, String> {
    Ok(parse_history_payload(payload, Some(50))?["rows"]
        .as_array()
        .cloned()
        .unwrap_or_default())
}

#[derive(Debug, Clone, Default)]
pub struct CookieJar {
    pub values: Vec<(String, String)>,
}

impl CookieJar {
    pub fn from_header(header: &str) -> Self {
        let mut jar = Self::default();
        for pair in header.split(';') {
            if let Some((name, value)) = pair.split_once('=') {
                let name = name.trim();
                if !name.is_empty() {
                    jar.set(name, value.trim());
                }
            }
        }
        jar
    }
    pub fn set(&mut self, name: &str, value: &str) {
        if let Some(existing) = self.values.iter_mut().find(|(n, _)| n == name) {
            existing.1 = value.to_string();
        } else {
            self.values.push((name.to_string(), value.to_string()));
        }
    }
    pub fn get(&self, name: &str) -> Option<&str> {
        self.values
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
    pub fn absorb(&mut self, headers: &HashMap<String, String>) {
        for (name, raw) in headers {
            if !name.eq_ignore_ascii_case("set-cookie") {
                continue;
            }
            for line in raw.split('\n') {
                let pair = line.split(';').next().unwrap_or("");
                if let Some((cookie_name, cookie_value)) = pair.split_once('=') {
                    let name = cookie_name.trim();
                    if !name.is_empty() {
                        self.set(name, cookie_value.trim());
                    }
                }
            }
        }
    }
    pub fn header(&self) -> String {
        self.values
            .iter()
            .filter(|(n, v)| !n.is_empty() && !v.is_empty())
            .map(|(n, v)| format!("{n}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }
    pub fn has_session(&self) -> bool {
        self.values
            .iter()
            .any(|(n, _)| n == "sessionid" || n == "sessionid_ss")
    }
    pub fn cookie_map(&self) -> HashMap<String, String> {
        self.values.iter().cloned().collect()
    }
}

pub struct SecureSessionStore {
    pub file_path: PathBuf,
    pub safe_storage: Box<dyn SafeStorage>,
}

impl SecureSessionStore {
    pub fn new(file_path: impl AsRef<Path>, safe_storage: Box<dyn SafeStorage>) -> Self {
        Self {
            file_path: file_path.as_ref().to_path_buf(),
            safe_storage,
        }
    }
    fn encryption_available(&self) -> bool {
        self.safe_storage.is_encryption_available()
            && self.safe_storage.selected_storage_backend().as_deref() != Some("basic_text")
    }
    pub fn save(&self, credentials: &Value) -> Result<(), String> {
        if !self.encryption_available() {
            return Err("系统安全存储不可用，本次登录只保留到应用退出".into());
        }
        let plaintext = serde_json::to_string(credentials).map_err(|e| e.to_string())?;
        let encrypted = self.safe_storage.encrypt_string(&plaintext)?;
        if let Some(parent) = self.file_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let temp = self.file_path.with_file_name(format!(
            "{}.{}.{:08x}.tmp",
            self.file_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("session"),
            std::process::id(),
            rand::random::<u32>()
        ));
        {
            use std::io::Write;
            #[cfg(unix)]
            let mut file = {
                use std::os::unix::fs::OpenOptionsExt;
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&temp)
                    .map_err(|e| e.to_string())?
            };
            #[cfg(not(unix))]
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)
                .map_err(|e| e.to_string())?;
            file.write_all(&encrypted).map_err(|e| e.to_string())?;
            file.sync_all().map_err(|e| e.to_string())?;
        }
        if let Err(error) = fs::rename(&temp, &self.file_path) {
            let _ = fs::remove_file(&temp);
            return Err(error.to_string());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.file_path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }
    pub fn load(&self) -> Result<Option<Value>, String> {
        if !self.file_path.exists() {
            return Ok(None);
        }
        if !self.encryption_available() {
            return Err("系统安全存储不可用，无法读取上次登录".into());
        }
        let encrypted = fs::read(&self.file_path).map_err(|e| e.to_string())?;
        let text = self.safe_storage.decrypt_string(&encrypted)?;
        let value: Value =
            serde_json::from_str(&text).map_err(|_| "登录态文件无效，请重新扫码".to_string())?;
        if value
            .get("cookie")
            .and_then(Value::as_str)
            .map(|s| s.trim().is_empty())
            .unwrap_or(true)
        {
            return Err("登录态文件无效，请重新扫码".into());
        }
        Ok(Some(value))
    }
    pub fn clear(&self) -> Result<(), String> {
        match fs::remove_file(&self.file_path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct AccountRequestOptions {
    pub payload: Option<Value>,
    pub raw_payload: Option<String>,
    pub gzip: bool,
    pub host: Option<String>,
    pub hosts: Vec<String>,
    pub retryable: bool,
    pub extra_headers: HashMap<String, String>,
    pub session_check: bool,
    pub deadline: Option<i64>,
    pub preserve_large_integer_fields: Vec<String>,
}

#[derive(Debug, Clone)]
struct LoginState {
    id: String,
    token: String,
    jar: CookieJar,
    expires_at: i64,
}

#[derive(Debug, Clone, Default)]
struct SmsSession {
    id: String,
    jar: CookieJar,
    token: String,
    identity: Value,
    env: Vec<(String, String)>,
    host: String,
    mobile_formatted: String,
    code: String,
    challenge: Option<Value>,
    verifying: bool,
}

struct HistorySnapshot {
    stale: bool,
    response: Value,
    history_readable: bool,
    history_complete: bool,
    cloud_history_rows: Vec<Value>,
}

fn merge_history_row(old: Option<&Value>, row: Value) -> Value {
    let mut merged = row;
    if let Some(old) = old {
        for key in ["series_title", "cover"] {
            if let Some(v) = old.get(key).cloned() {
                if !js_string(Some(&v)).is_empty() {
                    merged[key] = v;
                }
            }
        }
        if js_num(merged.get("total")) == 0.0 {
            merged["total"] = old.get("total").cloned().unwrap_or(json!(0));
        }
    }
    merged
}

type ProfileUpdatedCallback = Box<dyn Fn(&Value)>;

pub struct AccountService {
    transport: Arc<dyn AccountHttpTransport>,
    session_store: SecureSessionStore,
    now_fn: Box<dyn Fn() -> i64>,
    identity_provider: Option<Box<dyn Fn(&dyn AccountHttpTransport) -> Result<Value, String>>>,
    on_progress: Option<Box<dyn Fn(&Value)>>,
    on_account_expired: Option<Box<dyn Fn()>>,
    on_profile_updated: Option<ProfileUpdatedCallback>,
    enriched_profile_key: String,
    pub(crate) credentials: Option<Value>,
    pub(crate) profile: Option<Value>,
    pub(crate) history: Vec<Value>,
    pub(crate) full_history: Vec<Value>,
    pub(crate) history_loaded: bool,
    restored: bool,
    pub(crate) generation: u64,
    login: Option<LoginState>,
    login_generation: u64,
    sms_regions: Vec<Value>,
    sms_regions_fetched_at: i64,
    sms_session: Option<SmsSession>,
    sms_next_send_at: i64,
    sync_id: String,
    queued: Vec<String>,
    uploading: bool,
    last_upload: Option<Value>,
    restore_warning: Option<String>,
}

impl AccountService {
    pub fn new(file_path: impl AsRef<Path>, safe_storage: Box<dyn SafeStorage>) -> Self {
        Self::with_transport(file_path, safe_storage, Arc::new(LiveHttpTransport))
    }
    pub fn with_transport(
        file_path: impl AsRef<Path>,
        safe_storage: Box<dyn SafeStorage>,
        transport: Arc<dyn AccountHttpTransport>,
    ) -> Self {
        Self {
            transport,
            session_store: SecureSessionStore::new(file_path, safe_storage),
            now_fn: Box::new(now_millis),
            identity_provider: None,
            on_progress: None,
            on_account_expired: None,
            on_profile_updated: None,
            enriched_profile_key: String::new(),
            credentials: None,
            profile: None,
            history: vec![],
            full_history: vec![],
            history_loaded: false,
            restored: false,
            generation: 0,
            login: None,
            login_generation: 0,
            sms_regions: default_login_regions(),
            sms_regions_fetched_at: 0,
            sms_session: None,
            sms_next_send_at: 0,
            sync_id: String::new(),
            queued: vec![],
            uploading: false,
            last_upload: None,
            restore_warning: None,
        }
    }
    pub fn set_clock<F: Fn() -> i64 + 'static>(&mut self, clock: F) {
        self.now_fn = Box::new(clock);
    }
    pub fn set_identity_provider<
        F: Fn(&dyn AccountHttpTransport) -> Result<Value, String> + 'static,
    >(
        &mut self,
        provider: F,
    ) {
        self.identity_provider = Some(Box::new(provider));
    }
    pub fn set_on_progress<F: Fn(&Value) + 'static>(&mut self, handler: F) {
        self.on_progress = Some(Box::new(handler));
    }
    pub fn set_on_account_expired<F: Fn() + 'static>(&mut self, handler: F) {
        self.on_account_expired = Some(Box::new(handler));
    }
    pub fn set_on_profile_updated<F: Fn(&Value) + 'static>(&mut self, handler: F) {
        self.on_profile_updated = Some(Box::new(handler));
    }
    pub(crate) fn now(&self) -> i64 {
        (self.now_fn)()
    }

    fn new_id() -> String {
        let mut b = [0u8; 16];
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut b);
        b[6] = (b[6] & 0x0f) | 0x40;
        b[8] = (b[8] & 0x3f) | 0x80;
        let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
        format!(
            "{}-{}-{}-{}-{}",
            &hex[0..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..32]
        )
    }

    pub(crate) fn public_account(&self, extra: Map<String, Value>) -> Value {
        let mut map = Map::new();
        map.insert("success".into(), Value::Bool(true));
        map.insert("signedIn".into(), Value::Bool(self.profile.is_some()));
        map.insert(
            "account".into(),
            self.profile.clone().unwrap_or(Value::Null),
        );
        for (k, v) in extra {
            map.insert(k, v);
        }
        Value::Object(map)
    }
    fn progress_status(&self) -> Value {
        let pending = self
            .credentials
            .as_ref()
            .and_then(|c| c.get("pending"))
            .and_then(Value::as_object)
            .map(|m| m.len())
            .unwrap_or(0);
        json!({"syncId": self.sync_id, "pending": pending, "uploading": self.uploading, "lastUpload": self.last_upload})
    }
    fn emit_progress(&self) {
        if let Some(handler) = &self.on_progress {
            handler(&self.progress_status());
        }
    }
    fn reset_progress(&mut self) {
        let enabled = self
            .credentials
            .as_ref()
            .and_then(|c| c.get("syncEnabled"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.sync_id = if enabled {
            Self::new_id()
        } else {
            String::new()
        };
        self.queued.clear();
        self.uploading = false;
        self.last_upload = None;
    }
    fn persist_progress(&mut self) {
        if let Some(credentials) = &self.credentials {
            let mut doc = credentials.clone();
            if let Some(profile) = &self.profile {
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert("profile".into(), profile.clone());
                }
            }
            let _ = self.session_store.save(&doc);
            self.emit_progress();
        }
    }
    pub(crate) fn account_identity(&self, target: &Value) -> Result<Value, String> {
        if let (Some(device), Some(iid), Some(cdid)) = (
            target
                .get("deviceId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty()),
            target
                .get("installId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty()),
            target
                .get("cdid")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty()),
        ) {
            return Ok(json!({"device_id": device, "iid": iid, "cdid": cdid}));
        }
        if let Some(provider) = &self.identity_provider {
            return provider(self.transport.as_ref());
        }
        let id = || {
            format!(
                "{:016}",
                rand::random::<u64>() % 9_000_000_000_000_000u64 + 1_000_000_000_000_000
            )
        };
        Ok(json!({"device_id": id(), "iid": id(), "cdid": Self::new_id()}))
    }
    fn is_retryable_error(error: &TransportError) -> bool {
        if let Some(status) = error.status {
            if RETRYABLE_STATUSES.contains(&status) {
                return true;
            }
        }
        error.code == "ETIMEDOUT"
            || error.code == "ECONNABORTED"
            || Regex::new(r"(?i)HTTP\s*(?:429|502|503|504)\b")
                .unwrap()
                .is_match(&error.message)
    }
    fn parse_json_or_err(response: &HttpResponse, fallback: &str) -> Result<Value, TransportError> {
        if response.status != 200 {
            return Err(TransportError {
                status: Some(response.status),
                code: String::new(),
                message: format!("{fallback}（HTTP {}）", response.status),
            });
        }
        let raw = response.text();
        if raw.trim().is_empty() || raw.len() > 2 * 1024 * 1024 {
            return Err(TransportError::status(
                response.status,
                format!("{fallback}响应异常"),
            ));
        }
        serde_json::from_str(&raw)
            .map_err(|_| TransportError::status(response.status, "红果账号响应格式异常"))
    }

    pub(crate) fn account_json(
        &mut self,
        api_path: &str,
        params: &[(String, String)],
        options: AccountRequestOptions,
    ) -> Result<Value, TransportError> {
        let current = self
            .credentials
            .clone()
            .ok_or_else(|| TransportError::code("AUTH_REQUIRED", "账号已退出，请重新登录"))?;
        if options.session_check && self.sync_id.is_empty() {
            return Err(TransportError::code("SYNC_OFF", "已关闭观看进度同步"));
        }
        let identity = self
            .account_identity(&current)
            .map_err(|e| TransportError::code("IDENTITY", e))?;
        let has_payload = options.payload.is_some() || options.raw_payload.is_some();
        let retryable = options.retryable || !has_payload;
        let hosts: Vec<String> = if !options.hosts.is_empty() {
            options.hosts.clone()
        } else if let Some(host) = &options.host {
            if retryable {
                let mut list = vec![host.clone()];
                for h in ACCOUNT_READ_HOSTS {
                    if h != host {
                        list.push(h.to_string());
                    }
                }
                list
            } else {
                vec![host.clone()]
            }
        } else if retryable {
            ACCOUNT_READ_HOSTS.iter().map(|s| s.to_string()).collect()
        } else {
            vec![ACCOUNT_READ_HOSTS[0].to_string()]
        };
        let mut last_error = TransportError::code("UNKNOWN", "红果账号请求失败");
        for (index, host) in hosts.iter().enumerate() {
            if let Some(deadline) = options.deadline {
                if self.now() >= deadline {
                    return Err(last_error);
                }
            }
            let signed = signed_account_request(
                api_path,
                params,
                &identity,
                SignOptions {
                    payload: options.payload.clone(),
                    raw_payload: options.raw_payload.clone(),
                    gzip: options.gzip,
                    host: host.as_str(),
                    extra_headers: if options.extra_headers.is_empty() {
                        None
                    } else {
                        Some(options.extra_headers.clone())
                    },
                    now_ms: self.now(),
                },
            )
            .map_err(|e| TransportError::code("SIGN", e))?;
            let mut headers = signed.headers;
            if let Some(cookie) = current.get("cookie").and_then(Value::as_str) {
                headers.insert("Cookie".into(), cookie.to_string());
                let csrf_re = Regex::new(r"(?:^|;\s*)passport_csrf_token=([^;\s]+)").unwrap();
                if let Some(caps) = csrf_re.captures(cookie) {
                    headers.insert("x-tt-passport-csrf-token".into(), caps[1].to_string());
                }
            }
            if let Some(token) = current
                .get("token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                headers.insert("x-tt-token".into(), token.to_string());
            }
            let timeout = options
                .deadline
                .map(|d| ((d - self.now()).max(1000).min(12000)) as u64)
                .unwrap_or(12000);
            let request = HttpRequest {
                method: signed.method,
                url: signed.url,
                headers,
                body: signed.body,
                timeout_ms: timeout,
                max_redirects: 0,
                max_bytes: 16 * 1024 * 1024,
            };
            match self.transport.send(&request) {
                Ok(response) => {
                    if response.status != 200 {
                        let err = TransportError::status(
                            response.status,
                            format!("App 片源请求失败（HTTP {}）", response.status),
                        );
                        if retryable && index + 1 < hosts.len() && Self::is_retryable_error(&err) {
                            last_error = err;
                            continue;
                        }
                        return Err(err);
                    }
                    let text = response.text();
                    if text.trim().is_empty() {
                        let err = TransportError {
                            status: Some(200),
                            code: "EMPTY_RESPONSE".into(),
                            message: "App 接口返回空响应（HTTP 200），原因尚未确认".into(),
                        };
                        if retryable && index + 1 < hosts.len() {
                            last_error = err;
                            continue;
                        }
                        return Err(err);
                    }
                    return serde_json::from_str(&text).map_err(|_| {
                        TransportError::code("INVALID_RESPONSE", "App 接口未返回有效数据")
                    });
                }
                Err(error) => {
                    last_error = error;
                    if !retryable
                        || index + 1 >= hosts.len()
                        || !Self::is_retryable_error(&last_error)
                    {
                        return Err(last_error);
                    }
                }
            }
        }
        Err(last_error)
    }

    fn web_request(
        &mut self,
        url: &str,
        method: &str,
        headers: HashMap<String, String>,
        body: Option<Vec<u8>>,
    ) -> Result<HttpResponse, TransportError> {
        let request = HttpRequest {
            method: method.to_string(),
            url: url.to_string(),
            headers,
            body,
            timeout_ms: 12000,
            max_redirects: 0,
            max_bytes: 2 * 1024 * 1024,
        };
        self.transport.send(&request)
    }
    fn web_json(
        &mut self,
        pathname: &str,
        params: &[(&str, &str)],
        jar: &mut CookieJar,
        referer: &str,
    ) -> Result<Value, TransportError> {
        let mut url = url::Url::parse(WEB_BASE).unwrap();
        url.set_path(pathname);
        {
            let mut qp = url.query_pairs_mut();
            for (k, v) in [
                ("aid", "513755"),
                ("passport_jssdk_version", "3.4.10"),
                ("passport_jssdk_type", "normal"),
                ("account_sdk_source", "web"),
                ("is_from_ttaccountsdk", "1"),
                ("language", "zh"),
            ] {
                qp.append_pair(k, v);
            }
            for (k, v) in params {
                qp.append_pair(k, v);
            }
        }
        let mut headers = HashMap::new();
        headers.insert("User-Agent".into(), WEB_UA.into());
        headers.insert("Referer".into(), referer.into());
        headers.insert("Origin".into(), WEB_BASE.into());
        headers.insert("Accept".into(), "application/json, text/javascript".into());
        let cookie = jar.header();
        if !cookie.is_empty() {
            headers.insert("Cookie".into(), cookie);
        }
        let response = self.web_request(url.as_str(), "GET", headers, None)?;
        jar.absorb(&response.headers);
        Self::parse_json_or_err(&response, "红果网页登录请求失败")
    }
    fn verify_web(&mut self, cookie: &str) -> Result<Value, String> {
        let mut jar = CookieJar::from_header(cookie);
        let payload = self
            .web_json(
                "/passport/account/info/v2/",
                &[],
                &mut jar,
                &format!("{WEB_BASE}/"),
            )
            .map_err(|e| e.message)?;
        parse_passport_profile(&payload)
    }
    fn verify_app_session(&mut self, credentials: &Value) -> Result<Value, String> {
        let identity = self.account_identity(credentials)?;
        let jar = CookieJar::from_header(
            credentials
                .get("cookie")
                .and_then(Value::as_str)
                .unwrap_or(""),
        );
        let token = credentials
            .get("token")
            .and_then(Value::as_str)
            .unwrap_or("");
        let mut last_error = String::new();
        for (index, host) in crate::phone_login::PASSPORT_HOSTS.iter().enumerate() {
            let mut local = jar.clone();
            let mut csrf = local.get("passport_csrf_token").unwrap_or("").to_string();
            if csrf.is_empty() {
                let mut b = [0u8; 16];
                rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut b);
                csrf = b.iter().map(|x| format!("{x:02x}")).collect();
                local.set("passport_csrf_token", &csrf);
                local.set("passport_csrf_token_default", &csrf);
            }
            let region_headers = extract_region_headers(&local.cookie_map());
            let cookie = jar.header();
            let signed = match signed_passport_request(
                ACCOUNT_INFO_PATH,
                PassportEnvelopeOptions {
                    form: None,
                    session: None,
                    identity: &identity,
                    host,
                    region_headers: &region_headers,
                    csrf_token: &csrf,
                    token,
                    cookie: &cookie,
                    now_ms: self.now(),
                },
            ) {
                Ok(v) => v,
                Err(e) => return Err(e),
            };
            let request = HttpRequest {
                method: signed.method,
                url: signed.url,
                headers: signed.headers,
                body: signed.body,
                timeout_ms: 12000,
                max_redirects: 0,
                max_bytes: 2 * 1024 * 1024,
            };
            match self
                .transport
                .send(&request)
                .and_then(|r| Self::parse_json_or_err(&r, "红果账号态核验失败"))
            {
                Ok(payload) => match checked_passport_response(&payload, "profile") {
                    Ok(_) => return parse_passport_profile(&payload),
                    Err(error) => {
                        last_error = error.message.clone();
                        if index + 1 >= crate::phone_login::PASSPORT_HOSTS.len() {
                            return Err(last_error);
                        }
                    }
                },
                Err(error) => {
                    let retry = Self::is_retryable_error(&error);
                    last_error = error.message;
                    if index + 1 >= crate::phone_login::PASSPORT_HOSTS.len() || !retry {
                        return Err(last_error);
                    }
                }
            }
        }
        Err(last_error)
    }
    fn verify(&mut self, credentials: &Value) -> Result<Value, String> {
        if credentials.get("authSource").and_then(Value::as_str) == Some("sms") {
            return self.verify_app_session(credentials);
        }
        match self.verify_web(
            credentials
                .get("cookie")
                .and_then(Value::as_str)
                .unwrap_or(""),
        ) {
            Ok(profile) => Ok(profile),
            Err(error) => {
                if credentials
                    .get("token")
                    .and_then(Value::as_str)
                    .map(|s| !s.is_empty())
                    .unwrap_or(false)
                {
                    self.verify_app_session(credentials)
                } else {
                    Err(error)
                }
            }
        }
    }

    fn ensure_sms_session(
        &mut self,
        reset: bool,
        reuse_mobile: &str,
    ) -> Result<SmsSession, String> {
        if !reset {
            if let Some(existing) = &self.sms_session {
                if reuse_mobile.is_empty() || existing.mobile_formatted == reuse_mobile {
                    return Ok(existing.clone());
                }
            }
        }
        let identity = if let Some(existing) = &self.sms_session {
            existing.identity.clone()
        } else if let Some(provider) = &self.identity_provider {
            provider(self.transport.as_ref())?
        } else {
            self.account_identity(&json!({}))?
        };
        let session = SmsSession {
            id: Self::new_id(),
            jar: CookieJar::default(),
            token: String::new(),
            identity,
            env: vec![
                ("normal_session_id".into(), Self::new_id()),
                ("cold_start_session_id".into(), Self::new_id()),
            ],
            host: crate::phone_login::PASSPORT_HOSTS[0].to_string(),
            mobile_formatted: String::new(),
            code: String::new(),
            challenge: None,
            verifying: false,
        };
        self.sms_session = Some(session.clone());
        Ok(session)
    }
    fn send_passport_post(
        &mut self,
        api_path: &str,
        form: &[(String, String)],
    ) -> Result<Value, TransportError> {
        let mut session = self
            .sms_session
            .clone()
            .ok_or_else(|| TransportError::code("SMS", "验证会话已失效，请重新登录"))?;
        let mut csrf = session
            .jar
            .get("passport_csrf_token")
            .unwrap_or("")
            .to_string();
        if csrf.is_empty() {
            let mut b = [0u8; 16];
            rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut b);
            csrf = b.iter().map(|x| format!("{x:02x}")).collect();
            session.jar.set("passport_csrf_token", &csrf);
            session.jar.set("passport_csrf_token_default", &csrf);
        }
        let region_headers = extract_region_headers(&session.jar.cookie_map());
        let cookie = session.jar.header();
        let signed = signed_passport_request(
            api_path,
            PassportEnvelopeOptions {
                form: Some(form),
                session: Some(&session.env),
                identity: &session.identity,
                host: &session.host,
                region_headers: &region_headers,
                csrf_token: &csrf,
                token: &session.token,
                cookie: &cookie,
                now_ms: self.now(),
            },
        )
        .map_err(|e| TransportError::code("SIGN", e))?;
        let request = HttpRequest {
            method: signed.method,
            url: signed.url,
            headers: signed.headers,
            body: signed.body,
            timeout_ms: 15000,
            max_redirects: 0,
            max_bytes: 2 * 1024 * 1024,
        };
        let response = self.transport.send(&request)?;
        session.jar.absorb(&response.headers);
        if let Some(next) = response
            .header("x-tt-token")
            .or_else(|| response.header("X-TT-Token"))
        {
            if !next.trim().is_empty() && next.len() <= 8192 {
                session.token = next.trim().to_string();
            }
        }
        self.sms_session = Some(session);
        Self::parse_json_or_err(&response, "红果账号服务暂不可用，请稍后重试")
    }
    fn complete_sms_login(
        &mut self,
        mobile: &str,
        code: &str,
        retry: bool,
        attempt: u64,
    ) -> Result<Value, String> {
        let mut form = vec![
            ("account_sdk_source".into(), "app".into()),
            ("passport_support_flow".into(), "captcha,verify".into()),
            ("mix_mode".into(), "1".into()),
            ("mobile".into(), xor_encode(mobile)),
            ("code".into(), xor_encode(code)),
        ];
        if retry {
            let challenge = self
                .sms_session
                .as_ref()
                .and_then(|s| s.challenge.clone())
                .ok_or_else(|| "验证会话已失效，请重新登录".to_string())?;
            form.push(("passport_mfa_retry_tag".into(), "1".into()));
            form.push((
                "sms_code_key".into(),
                xor_encode(challenge["smsCodeKey"].as_str().unwrap_or("")),
            ));
        }
        let root = self
            .send_passport_post(SMS_LOGIN_PATH, &form)
            .map_err(|e| e.message)?;
        if attempt != self.login_generation {
            return Ok(json!({"success": true, "status": "cancelled"}));
        }
        match parse_upsms_challenge(&root, self.now() as u64) {
            Ok(Some(challenge)) => {
                if let Some(session) = self.sms_session.as_mut() {
                    session.challenge = Some(challenge.clone());
                    session.mobile_formatted = mobile.to_string();
                    session.code = code.to_string();
                }
                let expires_at = challenge["expiresAt"].as_i64().unwrap_or(0);
                let expires_in = ((expires_at - self.now()).max(0) as f64 / 1000.0).round() as i64;
                return Ok(
                    json!({"success": true, "status": "mfa_required", "verification": {"kind": "upsms", "destination": challenge["destination"], "content": challenge["content"], "expiresIn": expires_in}}),
                );
            }
            Ok(None) => {}
            Err(error) => return Err(error.message),
        }
        let data = checked_passport_response(&root, if retry { "resume" } else { "login" })
            .map_err(|e| e.message)?;
        let uid = normalize_passport_user_id(&data);
        let session = self.sms_session.clone().unwrap_or_default();
        let cookie = session.jar.header();
        if uid.is_empty() || (!session.jar.has_session() && session.token.is_empty()) {
            return Err("红果尚未返回完整的登录会话，请重试".into());
        }
        if let (Some(str_id), Some(num_id)) = (data.get("user_id_str"), data.get("user_id")) {
            let a = js_string(Some(str_id)).trim().to_string();
            let b = js_string(Some(num_id)).trim().to_string();
            if id_1_30(&a) && id_1_30(&b) && a != b {
                return Err("登录响应的账号身份不一致，请重试".into());
            }
        }
        let nickname = clean_account_text(pick_truthy(&data, &["screen_name", "name", "username"]));
        let next_profile = json!({"id": uid, "nickname": if nickname.is_empty() { "红果用户" } else { &nickname }});
        let mut next_credentials = Map::new();
        next_credentials.insert(
            "cookie".into(),
            Value::String(if cookie.is_empty() {
                format!("sessionid={}", session.token)
            } else {
                cookie
            }),
        );
        if !session.token.is_empty() {
            next_credentials.insert("token".into(), Value::String(session.token.clone()));
        }
        next_credentials.insert(
            "deviceId".into(),
            session
                .identity
                .get("device_id")
                .cloned()
                .unwrap_or(Value::Null),
        );
        next_credentials.insert(
            "installId".into(),
            session.identity.get("iid").cloned().unwrap_or(Value::Null),
        );
        next_credentials.insert(
            "cdid".into(),
            session.identity.get("cdid").cloned().unwrap_or(Value::Null),
        );
        next_credentials.insert("authSource".into(), Value::String("sms".into()));
        let mut storage_warning = String::new();
        let mut persisted = Value::Object(next_credentials.clone());
        persisted
            .as_object_mut()
            .unwrap()
            .insert("profile".into(), next_profile.clone());
        if let Err(error) = self.session_store.save(&persisted) {
            storage_warning = safe_message(&error, "保存登录态失败");
        }
        self.credentials = Some(Value::Object(next_credentials));
        self.reset_progress();
        self.profile = Some(next_profile);
        self.history.clear();
        self.full_history.clear();
        self.history_loaded = false;
        self.generation += 1;
        self.login = None;
        self.sms_session = None;
        self.restored = true;
        let current = self.credentials.clone().unwrap_or(Value::Null);
        self.enrich_profile_from_app(&current, self.generation, true);
        let mut extra = Map::new();
        extra.insert("status".into(), Value::String("signed-in".into()));
        extra.insert("storageWarning".into(), Value::String(storage_warning));
        Ok(self.public_account(extra))
    }

    pub fn status(&mut self) -> Value {
        self.ensure_restored();
        if self.profile.is_some() {
            let mut extra = Map::new();
            extra.insert("progress".into(), self.progress_status());
            self.public_account(extra)
        } else {
            let mut map = Map::new();
            map.insert("success".into(), Value::Bool(true));
            map.insert("signedIn".into(), Value::Bool(false));
            map.insert("account".into(), Value::Null);
            if let Some(error) = self.restore_warning.clone() {
                map.insert("error".into(), Value::String(error));
            }
            Value::Object(map)
        }
    }

    pub fn ensure_restored(&mut self) {
        if self.restored {
            return;
        }
        self.restored = true;
        match self.session_store.load() {
            Ok(Some(saved)) => {
                if let Some(profile) = parse_stored_profile(saved.get("profile")) {
                    self.credentials = Some(saved.clone());
                    self.profile = Some(profile.clone());
                    self.reset_progress();
                    let token = self.generation;
                    match self.verify(&saved) {
                        Ok(next_profile) => {
                            let effective_profile = if next_profile["id"] != profile["id"] {
                                if let Some(obj) =
                                    self.credentials.as_mut().and_then(Value::as_object_mut)
                                {
                                    obj.insert("syncEnabled".into(), Value::Bool(false));
                                    obj.insert("pending".into(), json!({}));
                                }
                                self.reset_progress();
                                next_profile
                            } else {
                                let cached_nickname = profile
                                    .get("nickname")
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                let next_nickname = next_profile
                                    .get("nickname")
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                let keep_nickname = if is_placeholder_nickname(next_nickname)
                                    && !cached_nickname.is_empty()
                                    && !is_placeholder_nickname(cached_nickname)
                                {
                                    cached_nickname.to_string()
                                } else {
                                    next_nickname.to_string()
                                };
                                let cached_avatar =
                                    profile.get("avatar").and_then(Value::as_str).unwrap_or("");
                                let next_avatar = next_profile
                                    .get("avatar")
                                    .and_then(Value::as_str)
                                    .filter(|value| !value.is_empty())
                                    .map(|value| value.to_string())
                                    .unwrap_or_else(|| cached_avatar.to_string());
                                let mut merged = next_profile;
                                if let Some(obj) = merged.as_object_mut() {
                                    obj.insert("nickname".into(), Value::String(keep_nickname));
                                    if next_avatar.is_empty() {
                                        obj.remove("avatar");
                                    } else {
                                        obj.insert("avatar".into(), Value::String(next_avatar));
                                    }
                                }
                                merged
                            };
                            self.profile = Some(effective_profile.clone());
                            if let Some(creds) = &mut self.credentials {
                                if let Some(obj) = creds.as_object_mut() {
                                    obj.insert("profile".into(), effective_profile);
                                }
                                let _ = self.session_store.save(creds);
                            }
                            let current = self.credentials.clone();
                            if let Some(current) = current {
                                self.enrich_profile_from_app(&current, token, false);
                            }
                        }
                        Err(error) => {
                            let message = safe_message(&error, "上次登录暂时无法恢复");
                            if Regex::new(
                                r"(?i)会话已?过期|登录态未通过|账号编号无效|HTTP\s*(?:401|403)",
                            )
                            .unwrap()
                            .is_match(&message)
                            {
                                self.credentials = None;
                                self.reset_progress();
                                self.profile = None;
                                self.history.clear();
                                self.full_history.clear();
                                self.history_loaded = false;
                                let _ = self.session_store.clear();
                                if let Some(handler) = &self.on_account_expired {
                                    handler();
                                }
                            }
                        }
                    }
                } else {
                    match self.verify(&saved) {
                        Ok(next_profile) => {
                            let mut next = saved.clone();
                            if let Some(obj) = next.as_object_mut() {
                                obj.insert("profile".into(), next_profile.clone());
                            }
                            let _ = self.session_store.save(&next);
                            self.credentials = Some(next);
                            self.profile = Some(next_profile);
                            self.reset_progress();
                        }
                        Err(error) => {
                            self.restore_warning =
                                Some(safe_message(&error, "上次登录暂时无法恢复"))
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(error) => self.restore_warning = Some(safe_message(&error, "上次登录暂时无法恢复")),
        }
    }

    pub fn complete_web_login(&mut self, cookie: &str) -> Result<Value, String> {
        let cookie = cookie.trim();
        if cookie.is_empty()
            || cookie.len() > 32768
            || cookie.contains('\r')
            || cookie.contains('\n')
            || cookie.contains('\0')
        {
            return Err("登录态无效，请重新登录".into());
        }
        self.login_generation += 1;
        let attempt = self.login_generation;
        self.login = None;
        self.sms_session = None;
        let token = self.generation;
        let profile = self.verify_web(cookie)?;
        if attempt != self.login_generation || token != self.generation {
            return Ok(json!({"success": true, "status": "cancelled"}));
        }
        let next_credentials = json!({"cookie": cookie});
        let mut persisted = next_credentials.clone();
        persisted
            .as_object_mut()
            .unwrap()
            .insert("profile".into(), profile.clone());
        let mut storage_warning = String::new();
        if let Err(error) = self.session_store.save(&persisted) {
            storage_warning = safe_message(&error, "保存登录态失败");
        }
        self.credentials = Some(next_credentials);
        self.reset_progress();
        self.profile = Some(profile);
        self.history.clear();
        self.full_history.clear();
        self.history_loaded = false;
        self.generation += 1;
        self.restored = true;
        let mut extra = Map::new();
        extra.insert("status".into(), Value::String("signed-in".into()));
        extra.insert("storageWarning".into(), Value::String(storage_warning));
        Ok(self.public_account(extra))
    }

    pub fn start_login(&mut self) -> Result<Value, String> {
        self.login_generation += 1;
        let attempt = self.login_generation;
        self.login = None;
        self.sms_session = None;
        let mut jar = CookieJar::default();
        let next = format!("{WEB_BASE}/");
        let payload = self
            .web_json(
                "/passport/web/get_qrcode/",
                &[("next", &next)],
                &mut jar,
                &format!("{WEB_BASE}/"),
            )
            .map_err(|e| e.message)?;
        if attempt != self.login_generation {
            return Err("扫码已取消，请重新获取二维码".into());
        }
        let qr = parse_qr(&payload)?;
        let id = Self::new_id();
        let expires_in = qr["expiresIn"].as_i64().unwrap_or(180);
        self.login = Some(LoginState {
            id: id.clone(),
            token: qr["token"].as_str().unwrap_or("").to_string(),
            jar,
            expires_at: self.now() + expires_in * 1000,
        });
        Ok(json!({"success": true, "loginId": id, "image": qr["image"], "expiresIn": expires_in}))
    }

    fn finish_redirect(&mut self, value: &str, jar: &mut CookieJar) -> Result<(), String> {
        let mut url = url::Url::parse(WEB_BASE)
            .and_then(|base| base.join(value))
            .map_err(|e| e.to_string())?;
        for _ in 0..5 {
            let host = url.host_str().unwrap_or("");
            if url.scheme() != "https"
                || !(host == "hongguoduanju.com" || host.ends_with(".hongguoduanju.com"))
            {
                return Err("登录确认跳转到了不支持的站点".into());
            }
            let mut headers = HashMap::new();
            headers.insert("User-Agent".into(), WEB_UA.into());
            headers.insert("Referer".into(), format!("{WEB_BASE}/"));
            headers.insert("Cookie".into(), jar.header());
            let response = self
                .web_request(url.as_str(), "GET", headers, None)
                .map_err(|e| e.message)?;
            jar.absorb(&response.headers);
            if [301, 302, 303, 307, 308].contains(&response.status) {
                if let Some(location) = response.header("location") {
                    url = url.join(location).map_err(|e| e.to_string())?;
                    continue;
                }
            }
            if response.status != 200 {
                return Err(format!("登录确认失败（HTTP {}）", response.status));
            }
            return Ok(());
        }
        Err("登录确认跳转次数过多".into())
    }

    pub fn poll_login(&mut self, login_id: &str) -> Result<Value, String> {
        let Some(login) = self.login.clone() else {
            return Err("扫码会话已失效，请重新获取二维码".into());
        };
        if login.id != login_id {
            return Err("扫码会话已失效，请重新获取二维码".into());
        }
        if self.now() >= login.expires_at {
            self.login = None;
            return Ok(json!({"success": true, "status": "expired"}));
        }
        let attempt = self.login_generation;
        let next = format!("{WEB_BASE}/");
        let mut jar = login.jar.clone();
        let payload = self
            .web_json(
                "/passport/web/check_qrconnect/",
                &[("next", &next), ("token", &login.token)],
                &mut jar,
                &format!("{WEB_BASE}/"),
            )
            .map_err(|e| e.message)?;
        if let Some(stored) = self.login.as_mut() {
            stored.jar = jar.clone();
        }
        if attempt != self.login_generation
            || self.login.as_ref().map(|l| l.id.clone()) != Some(login.id.clone())
        {
            return Ok(json!({"success": true, "status": "cancelled"}));
        }
        let data = response_data(&payload)?;
        let status = js_string(data.get("status"));
        if status == "5" || status == "expired" {
            self.login = None;
            return Ok(json!({"success": true, "status": "expired"}));
        }
        if status != "3" && status != "confirmed" {
            return Ok(json!({"success": true, "status": "pending"}));
        }
        if let Some(redirect) = data.get("redirect_url").and_then(Value::as_str) {
            self.finish_redirect(redirect, &mut jar)?;
            if let Some(stored) = self.login.as_mut() {
                stored.jar = jar.clone();
            }
        }
        if attempt != self.login_generation {
            return Ok(json!({"success": true, "status": "cancelled"}));
        }
        if !jar.has_session() {
            return Ok(json!({"success": true, "status": "pending"}));
        }
        let cookie = jar.header();
        let profile = self.verify_web(&cookie)?;
        if attempt != self.login_generation {
            return Ok(json!({"success": true, "status": "cancelled"}));
        }
        let next_credentials = json!({"cookie": cookie});
        let mut persisted = next_credentials.clone();
        persisted
            .as_object_mut()
            .unwrap()
            .insert("profile".into(), profile.clone());
        let mut storage_warning = String::new();
        if let Err(error) = self.session_store.save(&persisted) {
            storage_warning = safe_message(&error, "保存登录态失败");
        }
        self.credentials = Some(next_credentials);
        self.reset_progress();
        self.profile = Some(profile);
        self.history.clear();
        self.full_history.clear();
        self.history_loaded = false;
        self.generation += 1;
        self.login = None;
        self.restored = true;
        let mut extra = Map::new();
        extra.insert("status".into(), Value::String("signed-in".into()));
        extra.insert("storageWarning".into(), Value::String(storage_warning));
        Ok(self.public_account(extra))
    }

    pub fn cancel_login(&mut self, login_id: Option<&str>) -> Value {
        if let Some(id) = login_id {
            if let Some(login) = &self.login {
                if login.id != id {
                    return json!({"success": true});
                }
            }
        }
        self.login_generation += 1;
        self.login = None;
        self.sms_session = None;
        json!({"success": true})
    }

    pub fn get_login_regions(&mut self) -> Value {
        if self.now() - self.sms_regions_fetched_at > 30 * 60 * 1000 {
            let request = HttpRequest {
                method: "GET".into(),
                url: REGIONS_SETTINGS_URL.into(),
                headers: HashMap::from([("Accept".into(), "application/json".to_string())]),
                body: None,
                timeout_ms: 5000,
                max_redirects: 0,
                max_bytes: 2 * 1024 * 1024,
            };
            if let Ok(response) = self.transport.send(&request) {
                if let Ok(payload) = Self::parse_json_or_err(&response, "获取区号列表失败")
                {
                    let parsed = parse_login_regions(&payload);
                    if !parsed.is_empty() {
                        self.sms_regions = parsed;
                        self.sms_regions_fetched_at = self.now();
                    }
                }
            }
        }
        json!({"success": true, "regions": self.sms_regions})
    }

    pub fn send_sms_code(&mut self, region_code: &str, phone: &str) -> Value {
        let normalized =
            match normalize_passport_mobile(region_code, phone, Some(&self.sms_regions)) {
                Ok(v) => v,
                Err(error) => return json!({"success": false, "error": error}),
            };
        let formatted = normalized["formatted"].as_str().unwrap_or("").to_string();
        let code = normalized["region"]["code"]
            .as_str()
            .unwrap_or("86")
            .to_string();
        let now = self.now();
        if now < self.sms_next_send_at {
            let retry_after = ((self.sms_next_send_at - now) as f64 / 1000.0)
                .ceil()
                .max(1.0) as i64;
            return json!({"success": false, "error": format!("请等待 {retry_after} 秒后再获取验证码"), "retryAfter": retry_after});
        }
        self.login_generation += 1;
        let attempt = self.login_generation;
        self.login = None;
        if let Err(error) = self.ensure_sms_session(true, "") {
            return json!({"success": false, "error": safe_message(&error, "发送验证码失败"), "suggestAppCode": true, "captchaRequired": false});
        }
        if attempt != self.login_generation {
            return json!({"success": true, "status": "cancelled"});
        }
        let session_id = self
            .sms_session
            .as_ref()
            .map(|s| s.id.clone())
            .unwrap_or_default();
        self.sms_next_send_at = self.now() + 60_000;
        let form = vec![
            ("auto_read".into(), "0".into()),
            ("account_sdk_source".into(), "app".into()),
            ("passport_support_flow".into(), "captcha,verify".into()),
            ("unbind_exist".into(), "34".into()),
            ("mix_mode".into(), "1".into()),
            ("mobile".into(), xor_encode(&formatted)),
            ("type".into(), xor_encode("24")),
        ];
        match self.send_passport_post(SEND_CODE_PATH, &form) {
            Ok(root) => {
                if attempt != self.login_generation
                    || self.sms_session.as_ref().map(|s| s.id.clone()) != Some(session_id.clone())
                {
                    return json!({"success": true, "status": "cancelled"});
                }
                match checked_passport_response(&root, "send") {
                    Ok(data) => {
                        let retry_raw = js_num(data.get("retry_time"));
                        let retry_after = if retry_raw >= 30.0 && retry_raw <= 600.0 {
                            retry_raw.round() as i64
                        } else {
                            60
                        };
                        self.sms_next_send_at = self.now() + retry_after * 1000;
                        if let Some(session) = self.sms_session.as_mut() {
                            session.mobile_formatted = formatted;
                            session.challenge = None;
                        }
                        json!({"success": true, "retryAfter": retry_after, "regionCode": code})
                    }
                    Err(error) => self.sms_error_result(&error, attempt, &session_id),
                }
            }
            Err(error) => {
                if attempt != self.login_generation
                    || self.sms_session.as_ref().map(|s| s.id.clone()) != Some(session_id.clone())
                {
                    return json!({"success": true, "status": "cancelled"});
                }
                self.sms_next_send_at = self.now() + 5000;
                json!({"success": false, "error": safe_message(&error.message, "发送验证码失败，可在手机红果 App 获取验证码后直接填回此处登录"), "suggestAppCode": true, "captchaRequired": false})
            }
        }
    }
    fn sms_error_result(&mut self, error: &PassportError, attempt: u64, session_id: &str) -> Value {
        if attempt != self.login_generation
            || self.sms_session.as_ref().map(|s| s.id.as_str()) != Some(session_id)
        {
            return json!({"success": true, "status": "cancelled"});
        }
        if !matches!(error.business_code.as_deref(), Some("2006") | Some("7")) {
            self.sms_next_send_at = self.now() + 5000;
        }
        json!({"success": false, "error": safe_message(&error.message, "发送验证码失败，可在手机红果 App 获取验证码后直接填回此处登录"), "suggestAppCode": true, "captchaRequired": error.captcha_required})
    }

    pub fn login_with_sms(
        &mut self,
        region_code: &str,
        phone: &str,
        code: &str,
    ) -> Result<Value, String> {
        let normalized = normalize_passport_mobile(region_code, phone, Some(&self.sms_regions))?;
        let formatted = normalized["formatted"].as_str().unwrap_or("").to_string();
        let clean_code = code.trim();
        if !Regex::new(r"^\d{4,8}$").unwrap().is_match(clean_code) {
            return Err("请输入 4–8 位短信验证码".into());
        }
        self.login_generation += 1;
        let attempt = self.login_generation;
        self.login = None;
        let _ = self.ensure_sms_session(false, &formatted)?;
        if attempt != self.login_generation {
            return Ok(json!({"success": true, "status": "cancelled"}));
        }
        if let Some(active) = self.sms_session.as_mut() {
            active.mobile_formatted = formatted.clone();
            active.code = clean_code.to_string();
            active.challenge = None;
        }
        self.complete_sms_login(&formatted, clean_code, false, attempt)
    }

    pub fn verify_sms_mfa(&mut self) -> Result<Value, String> {
        let Some(session) = self.sms_session.clone() else {
            return Ok(json!({"success": false, "error": "没有待确认的上行短信验证，请重新登录"}));
        };
        let Some(challenge) = session.challenge.clone() else {
            return Ok(json!({"success": false, "error": "没有待确认的上行短信验证，请重新登录"}));
        };
        let expires_at = challenge["expiresAt"].as_i64().unwrap_or(0);
        if self.now() >= expires_at {
            if let Some(active) = self.sms_session.as_mut() {
                active.challenge = None;
            }
            return Ok(json!({"success": true, "status": "expired"}));
        }
        if session.verifying {
            return Ok(json!({"success": true, "status": "pending"}));
        }
        let attempt = self.login_generation;
        if let Some(active) = self.sms_session.as_mut() {
            active.verifying = true;
        }
        let biz = json!({"passport_mfa_retry_tag": "1", "sms_code_key": challenge["smsCodeKey"]})
            .to_string();
        let form = vec![
            ("encrypt_uid".into(), js_string(challenge.get("encryptUid"))),
            ("verify_ticket".into(), String::new()),
            ("biz_params".into(), biz),
            ("verify_scene".into(), "sms_login".into()),
            ("verify_reason".into(), "ato".into()),
            ("copywriting_key".into(), "sms_login".into()),
            ("ies_safety_diversion_tag".into(), "mfa".into()),
            ("new_verify_flow".into(), "1".into()),
            ("new_authn_sdk_version".into(), "1.1.31".into()),
            (
                "new_authn_sdk_log_id".into(),
                js_string(challenge.get("logId")),
            ),
            ("new_authn_sdk_verify_reason".into(), "ato".into()),
            ("new_authn_sdk_verify_scene".into(), "sms_login".into()),
            ("request_tag_from".into(), "h5".into()),
        ];
        let root = self.send_passport_post(UPSMS_VERIFY_PATH, &form);
        if let Some(active) = self.sms_session.as_mut() {
            active.verifying = false;
        }
        let root = root.map_err(|e| e.message)?;
        if attempt != self.login_generation
            || self.sms_session.as_ref().map(|s| s.id.clone()) != Some(session.id.clone())
        {
            return Ok(json!({"success": true, "status": "cancelled"}));
        }
        let raw_code = root
            .get("data")
            .and_then(|d| d.get("error_code"))
            .or_else(|| root.get("error_code"))
            .or_else(|| root.get("code"));
        if js_string(raw_code) == "1045" {
            return Ok(json!({"success": true, "status": "pending"}));
        }
        let data = checked_passport_response(&root, "verify").map_err(|e| e.message)?;
        let ticket = data
            .get("ticket")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                data.get("verify_ticket")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_default();
        if ticket.is_empty() {
            return Ok(json!({"success": true, "status": "pending"}));
        }
        self.complete_sms_login(&session.mobile_formatted, &session.code, true, attempt)
    }

    pub fn cancel_sms_login(&mut self) -> Value {
        self.login_generation += 1;
        self.sms_session = None;
        json!({"success": true})
    }

    pub fn logout(&mut self) -> Value {
        if self.session_store.clear().is_err() {
            let mut map = Map::new();
            map.insert("success".into(), Value::Bool(false));
            map.insert("signedIn".into(), Value::Bool(self.profile.is_some()));
            map.insert(
                "account".into(),
                self.profile.clone().unwrap_or(Value::Null),
            );
            map.insert(
                "error".into(),
                Value::String("退出账号失败，无法清除本机登录凭据；请关闭占用后重试。".into()),
            );
            return Value::Object(map);
        }
        self.login_generation += 1;
        self.generation += 1;
        self.credentials = None;
        self.reset_progress();
        self.profile = None;
        self.history.clear();
        self.full_history.clear();
        self.history_loaded = false;
        self.login = None;
        self.sms_session = None;
        self.restored = true;
        self.public_account(Map::new())
    }

    pub fn set_progress_sync(&mut self, account_id: &str, enabled: bool) -> Result<Value, String> {
        let profile_id = self
            .profile
            .as_ref()
            .and_then(|p| p.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if self.profile.is_none() || profile_id != account_id {
            return Err("请重新确认红果账号".into());
        }
        if self.sync_id.is_empty() == enabled {
            let mut next = self.credentials.clone().unwrap_or_else(|| json!({}));
            if let Some(obj) = next.as_object_mut() {
                obj.insert(
                    "profile".into(),
                    self.profile.clone().unwrap_or(Value::Null),
                );
                obj.insert("syncEnabled".into(), Value::Bool(enabled));
                obj.insert("pending".into(), json!({}));
            }
            self.session_store.save(&next)?;
            self.credentials = Some(next);
            self.reset_progress();
            self.history_loaded = false;
            self.emit_progress();
        }
        let mut extra = Map::new();
        extra.insert("progress".into(), self.progress_status());
        Ok(self.public_account(extra))
    }

    pub fn report_progress(
        &mut self,
        session: &str,
        series: &Value,
        index: i64,
        seconds: f64,
        duration: f64,
    ) -> Option<Value> {
        if self.sync_id.is_empty()
            || session != self.sync_id
            || !duration.is_finite()
            || duration <= 0.0
            || !seconds.is_finite()
            || seconds <= 0.0
            || seconds > duration + 1.0
        {
            return None;
        }
        let id = js_string(series.get("series_id"));
        let episodes = series.get("episodes").and_then(Value::as_array)?;
        let episode = episodes
            .iter()
            .find(|e| js_num(e.get("vid_index")) == index as f64)?;
        let vid = js_string(episode.get("vid"));
        if !Regex::new(r"^\d{6,30}$").unwrap().is_match(&id) || !id_1_30(&vid) || index < 1 {
            return None;
        }
        let time = (seconds.min(duration) * 1000.0).round();
        let total = (duration * 1000.0).round();
        let entry = json!({
            "seriesTitle": series.get("series_title").cloned().unwrap_or(Value::Null),
            "book_id": id, "item_id": vid, "vid_index": index, "current_play_time": time, "current_total_time": total,
            "episode_count": episodes.len(), "read_timestamp_ms": self.now(), "book_type": 2,
            "progress_rate": (time / total).to_string(), "player_cumulative_total_duration": time,
        });
        if let Some(credentials) = self.credentials.as_mut() {
            let obj = credentials.as_object_mut()?;
            let pending = obj.entry("pending").or_insert_with(|| json!({}));
            if let Some(map) = pending.as_object_mut() {
                map.insert(id.clone(), entry);
            }
        }
        self.persist_progress();
        if !self.queued.contains(&id) {
            self.queued.push(id);
        }
        let _ = self.upload_progress();
        Some(self.progress_status())
    }

    fn upload_progress(&mut self) -> Result<(), String> {
        if self.uploading || self.queued.is_empty() {
            return Ok(());
        }
        let session = self.sync_id.clone();
        self.uploading = true;
        self.emit_progress();
        let queued = std::mem::take(&mut self.queued);
        for id in queued {
            let entry = self
                .credentials
                .as_ref()
                .and_then(|c| c.get("pending"))
                .and_then(|p| p.get(&id))
                .cloned();
            let Some(entry) = entry else { continue };
            let mut book = entry.clone();
            let title = book
                .as_object_mut()
                .and_then(|obj| obj.remove("seriesTitle"));
            match self.account_json(
                "/reading/bookapi/read_progress/upload/v1/",
                &[],
                AccountRequestOptions {
                    payload: Some(json!({"books": [book.clone()], "write_mode": 1})),
                    retryable: true,
                    session_check: true,
                    ..Default::default()
                },
            ) {
                Ok(result) => {
                    if self.sync_id != session {
                        return Ok(());
                    }
                    let _ = response_data_allowing_empty(&result);
                    let history_payload = history_upsert_payload(&[book], self.now().max(0) as u64);
                    if !history_payload.is_empty() {
                        let history_result = match self.account_json(
                            "/reading/bookapi/read_history/update/v1/",
                            &[],
                            AccountRequestOptions {
                                raw_payload: Some(history_payload),
                                retryable: true,
                                session_check: true,
                                ..Default::default()
                            },
                        ) {
                            Ok(result) => result,
                            Err(_) => {
                                if self.sync_id == session {
                                    self.queued.clear();
                                    break;
                                }
                                return Ok(());
                            }
                        };
                        if self.sync_id != session {
                            return Ok(());
                        }
                        if response_data_allowing_empty(&history_result).is_err() {
                            self.queued.clear();
                            break;
                        }
                    }
                    let same = self
                        .credentials
                        .as_ref()
                        .and_then(|c| c.get("pending"))
                        .and_then(|p| p.get(&id))
                        == Some(&entry);
                    if same {
                        if let Some(credentials) = self.credentials.as_mut() {
                            if let Some(pending) = credentials
                                .get_mut("pending")
                                .and_then(Value::as_object_mut)
                            {
                                pending.remove(&id);
                            }
                        }
                    }
                    self.history_loaded = false;
                    let title_text = title
                        .and_then(|v| v.as_str().map(|s| s.to_string()))
                        .or_else(|| {
                            self.history
                                .iter()
                                .find(|r| r["series_id"].as_str() == Some(id.as_str()))
                                .and_then(|r| r["series_title"].as_str().map(|s| s.to_string()))
                        })
                        .unwrap_or_else(|| format!("剧集 {id}"));
                    self.last_upload = Some(
                        json!({"title": title_text, "index": entry["vid_index"], "seconds": (js_num(entry.get("current_play_time")) / 1000.0).floor() as i64}),
                    );
                    self.persist_progress();
                }
                Err(_) => {
                    if self.sync_id == session {
                        self.queued.clear();
                        break;
                    }
                }
            }
        }
        if self.sync_id == session {
            self.uploading = false;
            self.emit_progress();
        }
        Ok(())
    }

    fn enrich_profile_from_app(&mut self, current: &Value, token: u64, force: bool) {
        let Some(profile) = self.profile.clone() else {
            return;
        };
        let id = profile
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let nickname = profile
            .get("nickname")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if id.is_empty() || token != self.generation || self.credentials.as_ref() != Some(current) {
            return;
        }
        let key = format!("{token}:{id}");
        if !force && self.enriched_profile_key == key && !is_placeholder_nickname(&nickname) {
            return;
        }
        let mut app_name = String::new();
        let mut app_avatar = String::new();
        let mut fetched_any = false;
        if let Ok(info_raw) = self.account_json(
            "/reading/user/info/v1/",
            &[],
            AccountRequestOptions {
                host: Some("api5-normal-lq.fqnovel.com".into()),
                preserve_large_integer_fields: vec!["user_id".into()],
                deadline: Some(self.now() + 5000),
                ..Default::default()
            },
        ) {
            if token != self.generation
                || self.credentials.as_ref() != Some(current)
                || self.profile.is_none()
            {
                return;
            }
            let (extracted_name, extracted_avatar) = extract_app_profile(&info_raw);
            if !extracted_name.is_empty() {
                app_name = extracted_name;
            }
            if !extracted_avatar.is_empty() {
                app_avatar = extracted_avatar;
            }
            fetched_any = true;
        }
        if (app_name.is_empty() || is_placeholder_nickname(&app_name) || app_avatar.is_empty())
            && token == self.generation
            && self.credentials.as_ref() == Some(current)
            && self.profile.is_some()
        {
            if let Ok(raw) = self.account_json(
                "/reading/user/profile/get/v",
                &[
                    ("target_user_id".into(), id.clone()),
                    ("user_id".into(), id.clone()),
                ],
                AccountRequestOptions {
                    host: Some("api5-normal-lq.fqnovel.com".into()),
                    preserve_large_integer_fields: vec!["user_id".into()],
                    deadline: Some(self.now() + 6000),
                    ..Default::default()
                },
            ) {
                if token != self.generation
                    || self.credentials.as_ref() != Some(current)
                    || self.profile.is_none()
                {
                    return;
                }
                let (extracted_name, extracted_avatar) = extract_app_profile(&raw);
                if !extracted_name.is_empty()
                    && (app_name.is_empty()
                        || (is_placeholder_nickname(&app_name)
                            && !is_placeholder_nickname(&extracted_name)))
                {
                    app_name = extracted_name;
                }
                if app_avatar.is_empty() && !extracted_avatar.is_empty() {
                    app_avatar = extracted_avatar;
                }
                fetched_any = true;
            }
        }
        if !fetched_any
            || token != self.generation
            || self.credentials.as_ref() != Some(current)
            || self.profile.is_none()
        {
            return;
        }
        self.enriched_profile_key = key;
        let Some(profile) = self.profile.clone() else {
            return;
        };
        let current_nickname = profile
            .get("nickname")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let current_avatar = profile
            .get("avatar")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let next_nickname = if !app_name.is_empty()
            && (!is_placeholder_nickname(&app_name) || is_placeholder_nickname(&current_nickname))
        {
            app_name
        } else {
            current_nickname.clone()
        };
        let next_avatar = if !app_avatar.is_empty() {
            app_avatar
        } else {
            current_avatar.clone()
        };
        if next_nickname != current_nickname || next_avatar != current_avatar {
            let mut next_profile = profile;
            if let Some(obj) = next_profile.as_object_mut() {
                obj.insert("nickname".into(), Value::String(next_nickname));
                if !next_avatar.is_empty() {
                    obj.insert("avatar".into(), Value::String(next_avatar));
                }
            }
            self.profile = Some(next_profile.clone());
            let mut doc = current.clone();
            if let Some(obj) = doc.as_object_mut() {
                obj.insert("profile".into(), next_profile.clone());
            }
            let _ = self.session_store.save(&doc);
            if let Some(handler) = &self.on_profile_updated {
                handler(&next_profile);
            }
        }
    }

    fn fetch_cloud_history_snapshot(&mut self) -> (Result<Value, String>, Result<Value, String>) {
        let history = self
            .account_json(
                "/reading/bookapi/read_history/list/v1/",
                &[
                    ("book_type".into(), "2".into()),
                    ("limit".into(), "0".into()),
                    ("offset".into(), "0".into()),
                    ("last_min_read_timestamp_ms".into(), "0".into()),
                    ("full_field".into(), "true".into()),
                    ("is_first_load".into(), "true".into()),
                    ("query_soft_deleted".into(), "false".into()),
                ],
                AccountRequestOptions::default(),
            )
            .map_err(|e| e.message)
            .and_then(|raw| parse_history_payload(&raw, None));
        let progress = self
            .account_json(
                "/reading/bookapi/read_progress/list/v1/",
                &[
                    ("book_types".into(), "2".into()),
                    ("limit".into(), CLOUD_PROGRESS_LIMIT.to_string()),
                ],
                AccountRequestOptions::default(),
            )
            .map_err(|e| e.message)
            .and_then(|raw| {
                let data = raw.get("data").cloned().unwrap_or(Value::Null);
                let list = data
                    .get("video_data")
                    .cloned()
                    .or_else(|| raw.get("video_data").cloned())
                    .unwrap_or(Value::Null);
                let has_more = data
                    .get("has_more")
                    .cloned()
                    .or_else(|| raw.get("has_more").cloned())
                    .unwrap_or(Value::Bool(false));
                parse_history_payload(
                    &json!({"data": {"data_list": list, "has_more": has_more}}),
                    None,
                )
            });
        (history, progress)
    }

    pub fn upload_local_history(
        &mut self,
        account_id: &str,
        items: &[Value],
    ) -> Result<Value, String> {
        self.ensure_restored();
        let Some(profile) = self.profile.clone() else {
            return Err("请重新确认红果账号".into());
        };
        if account_id != profile["id"].as_str().unwrap_or("") {
            return Err("请重新确认红果账号".into());
        }
        let token = self.generation;
        let (history_res, progress_res) = self.fetch_cloud_history_snapshot();
        if token != self.generation {
            return Ok(
                json!({"success": true, "signedIn": false, "account": null, "uploaded": 0, "skipped": 0, "unverified": 0, "failed": 0, "total": 0}),
            );
        }
        let (history_payload, progress_payload) =
            match (history_res, progress_res) {
                (Ok(h), Ok(p)) => (h, p),
                _ => return Err(
                    "暂时无法完整读取红果云端记录，为避免覆盖较新进度已取消本次上传，请稍后重试"
                        .into(),
                ),
            };
        let history_map: HashMap<String, f64> = history_payload["rows"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|r| (js_string(r.get("series_id")), js_num(r.get("updatedAt"))))
            .collect();
        let progress_map: HashMap<String, f64> = progress_payload["rows"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|r| (js_string(r.get("series_id")), js_num(r.get("updatedAt"))))
            .collect();
        let history_truncated = history_payload["hasMore"].as_bool().unwrap_or(false);
        let progress_truncated = progress_payload["hasMore"].as_bool().unwrap_or(false)
            || progress_payload["rawCount"].as_i64().unwrap_or(0) >= CLOUD_PROGRESS_LIMIT;
        let mut deduped: HashMap<String, Value> = HashMap::new();
        for raw in items {
            let id = js_string(raw.get("series_id"));
            let item_id = js_string(
                raw.get("item_id")
                    .filter(|v| !v.is_null())
                    .or_else(|| raw.get("vid")),
            );
            let index = js_num(raw.get("vid_index"));
            let updated_at = js_num(raw.get("updatedAt"));
            if !Regex::new(r"^\d{6,30}$").unwrap().is_match(&id)
                || !id_1_30(&item_id)
                || index.fract() != 0.0
                || index < 1.0
                || updated_at <= 0.0
            {
                continue;
            }
            let replace = deduped
                .get(&id)
                .map(|prev| updated_at > js_num(prev.get("updatedAt")))
                .unwrap_or(true);
            if replace {
                let title = raw
                    .get("series_title")
                    .and_then(Value::as_str)
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("剧集 {id}"));
                deduped.insert(id.clone(), json!({
                    "series_id": id, "series_title": title, "item_id": item_id, "vid_index": index as i64,
                    "currentTime": js_num(raw.get("currentTime")).max(0.0), "duration": js_num(raw.get("duration")),
                    "total": js_num(raw.get("total")).max(index), "updatedAt": updated_at.round(),
                }));
            }
        }
        let mut candidates: Vec<Value> = deduped.into_values().collect();
        candidates.sort_by(|a, b| {
            js_num(b.get("updatedAt"))
                .partial_cmp(&js_num(a.get("updatedAt")))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        candidates.truncate(50);
        let (mut uploaded, mut skipped, mut unverified, mut failed) = (0i64, 0i64, 0i64, 0i64);
        let mut to_upload: Vec<(Value, Value, bool, bool)> = Vec::new();
        for item in &candidates {
            let sid = js_string(item.get("series_id"));
            let updated = js_num(item.get("updatedAt"));
            let cloud_history_at = *history_map.get(&sid).unwrap_or(&0.0);
            let cloud_progress_at = *progress_map.get(&sid).unwrap_or(&0.0);
            let missing_in_history = !history_map.contains_key(&sid);
            let progress_already_current = cloud_progress_at >= updated;
            // 云端 read_history 已有且时间戳 >= 本机，或云端 read_progress 严格更新于本机（如手机端看过/删过），均跳过以免覆盖。
            if cloud_history_at >= updated || cloud_progress_at > updated {
                skipped += 1;
                continue;
            }
            // 当云端列表达到上限或标记 has_more 时，未出现在返回窗口中的剧集无法排除云端存在更新进度，保守跳过。
            if (progress_truncated && !progress_map.contains_key(&sid))
                || (history_truncated && missing_in_history)
            {
                unverified += 1;
                continue;
            }
            let play_ms = (js_num(item.get("currentTime")) * 1000.0)
                .round()
                .max(1000.0);
            let duration = js_num(item.get("duration"));
            let total_ms = if duration > 0.0 {
                (duration * 1000.0).round().max(play_ms)
            } else {
                play_ms.max(60000.0)
            };
            let book = json!({
                "book_id": sid, "item_id": item["item_id"], "vid_index": item["vid_index"], "current_play_time": play_ms,
                "current_total_time": total_ms, "episode_count": item["total"], "read_timestamp_ms": updated, "book_type": 2,
                "progress_rate": (1.0f64.min(play_ms / total_ms)).to_string(), "player_cumulative_total_duration": play_ms,
            });
            to_upload.push((
                item.clone(),
                book,
                !progress_already_current,
                missing_in_history,
            ));
        }
        let mut newest: Option<Value> = None;
        let record_success = |meta: &Value, uploaded: &mut i64, newest: &mut Option<Value>| {
            *uploaded += 1;
            if newest
                .as_ref()
                .map(|n| js_num(meta.get("updatedAt")) >= js_num(n.get("updatedAt")))
                .unwrap_or(true)
            {
                *newest = Some(meta.clone());
            }
        };
        for chunk in to_upload.chunks(10) {
            if token != self.generation {
                return Ok(
                    json!({"success": true, "signedIn": false, "account": null, "uploaded": uploaded, "skipped": skipped, "unverified": unverified, "failed": failed, "total": candidates.len()}),
                );
            }
            let need_progress: Vec<usize> = chunk
                .iter()
                .enumerate()
                .filter(|(_, (_, _, needs_progress, _))| *needs_progress)
                .map(|(index, _)| index)
                .collect();
            let mut progress_synced: Vec<usize> = chunk
                .iter()
                .enumerate()
                .filter(|(_, (_, _, needs_progress, _))| !*needs_progress)
                .map(|(index, _)| index)
                .collect();
            if !need_progress.is_empty() {
                let books: Vec<Value> = need_progress
                    .iter()
                    .map(|index| chunk[*index].1.clone())
                    .collect();
                let result = self
                    .account_json(
                        "/reading/bookapi/read_progress/upload/v1/",
                        &[],
                        AccountRequestOptions {
                            payload: Some(json!({"books": books, "write_mode": 1})),
                            retryable: true,
                            ..Default::default()
                        },
                    )
                    .and_then(|r| {
                        response_data_allowing_empty(&r)
                            .map(|_| ())
                            .map_err(|_| TransportError::code("API", "红果账号操作未完成"))
                    });
                match result {
                    Ok(_) => progress_synced.extend(need_progress),
                    Err(_) => {
                        if need_progress.len() == 1 {
                            failed += 1;
                        } else {
                            for index in need_progress {
                                if token != self.generation {
                                    return Ok(
                                        json!({"success": true, "signedIn": false, "account": null, "uploaded": uploaded, "skipped": skipped, "unverified": unverified, "failed": failed, "total": candidates.len()}),
                                    );
                                }
                                let book = chunk[index].1.clone();
                                match self
                                    .account_json(
                                        "/reading/bookapi/read_progress/upload/v1/",
                                        &[],
                                        AccountRequestOptions {
                                            payload: Some(
                                                json!({"books": [book], "write_mode": 1}),
                                            ),
                                            retryable: true,
                                            ..Default::default()
                                        },
                                    )
                                    .and_then(|r| {
                                        response_data_allowing_empty(&r).map(|_| ()).map_err(|_| {
                                            TransportError::code("API", "红果账号操作未完成")
                                        })
                                    }) {
                                    Ok(_) => progress_synced.push(index),
                                    Err(_) => failed += 1,
                                }
                            }
                        }
                    }
                }
            }
            if progress_synced.is_empty() {
                continue;
            }
            let history_entry_for = |index: usize, ts_now: u64| -> Value {
                let mut entry = chunk[index].1.clone();
                if chunk[index].3 {
                    let original = js_num(entry.get("read_timestamp_ms"));
                    let ts = (ts_now as f64).max(original);
                    if let Some(obj) = entry.as_object_mut() {
                        obj.insert("read_timestamp_ms".into(), json!(ts));
                    }
                }
                entry
            };
            let ts_now = self.now().max(0) as u64;
            let synced_books: Vec<Value> = progress_synced
                .iter()
                .map(|index| history_entry_for(*index, ts_now))
                .collect();
            let history_payload = history_upsert_payload(&synced_books, ts_now);
            let mut history_failed = false;
            if !history_payload.is_empty() {
                match self.account_json(
                    "/reading/bookapi/read_history/update/v1/",
                    &[],
                    AccountRequestOptions {
                        raw_payload: Some(history_payload),
                        retryable: true,
                        ..Default::default()
                    },
                ) {
                    Ok(r) => {
                        if token != self.generation {
                            return Ok(
                                json!({"success": true, "signedIn": false, "account": null, "uploaded": uploaded, "skipped": skipped, "unverified": unverified, "failed": failed, "total": candidates.len()}),
                            );
                        }
                        if response_data_allowing_empty(&r).is_err() {
                            history_failed = true;
                        }
                    }
                    Err(_) => history_failed = true,
                }
            }
            if !history_failed {
                for index in progress_synced {
                    record_success(&chunk[index].0, &mut uploaded, &mut newest);
                }
            } else if progress_synced.len() == 1 {
                failed += 1;
            } else {
                for index in progress_synced {
                    if token != self.generation {
                        return Ok(
                            json!({"success": true, "signedIn": false, "account": null, "uploaded": uploaded, "skipped": skipped, "unverified": unverified, "failed": failed, "total": candidates.len()}),
                        );
                    }
                    let ts_now = self.now().max(0) as u64;
                    let single_payload =
                        history_upsert_payload(&[history_entry_for(index, ts_now)], ts_now);
                    let mut single_failed = false;
                    if !single_payload.is_empty() {
                        match self.account_json(
                            "/reading/bookapi/read_history/update/v1/",
                            &[],
                            AccountRequestOptions {
                                raw_payload: Some(single_payload),
                                retryable: true,
                                ..Default::default()
                            },
                        ) {
                            Ok(r) => {
                                if token != self.generation {
                                    return Ok(
                                        json!({"success": true, "signedIn": false, "account": null, "uploaded": uploaded, "skipped": skipped, "unverified": unverified, "failed": failed, "total": candidates.len()}),
                                    );
                                }
                                if response_data_allowing_empty(&r).is_err() {
                                    single_failed = true;
                                }
                            }
                            Err(_) => single_failed = true,
                        }
                    }
                    if single_failed {
                        failed += 1;
                    } else {
                        record_success(&chunk[index].0, &mut uploaded, &mut newest);
                    }
                }
            }
        }
        if uploaded > 0 {
            if let Some(meta) = newest {
                self.history_loaded = false;
                self.last_upload = Some(
                    json!({"title": meta["series_title"], "index": meta["vid_index"], "seconds": js_num(meta.get("currentTime")).floor() as i64}),
                );
                self.emit_progress();
            }
        }
        let mut extra = Map::new();
        extra.insert("uploaded".into(), json!(uploaded));
        extra.insert("skipped".into(), json!(skipped));
        extra.insert("unverified".into(), json!(unverified));
        extra.insert("failed".into(), json!(failed));
        extra.insert("total".into(), json!(candidates.len()));
        extra.insert("progress".into(), self.progress_status());
        Ok(self.public_account(extra))
    }

    fn load_history_snapshot(
        &mut self,
        token: u64,
        retry: bool,
    ) -> Result<HistorySnapshot, String> {
        let (history_res, progress_res) = self.fetch_cloud_history_snapshot();
        if history_res.is_err() && progress_res.is_err() {
            return Err(history_res.err().unwrap_or_default());
        }
        if token != self.generation {
            return Ok(HistorySnapshot {
                stale: true,
                response: json!({"success": true, "signedIn": false, "account": null, "results": []}),
                history_readable: false,
                history_complete: false,
                cloud_history_rows: Vec::new(),
            });
        }
        let current = self.credentials.clone();
        if let Some(current) = current.as_ref() {
            self.enrich_profile_from_app(current, token, false);
            if token != self.generation || self.credentials.as_ref() != Some(current) {
                return Ok(HistorySnapshot {
                    stale: true,
                    response: json!({"success": true, "signedIn": false, "account": null, "results": []}),
                    history_readable: false,
                    history_complete: false,
                    cloud_history_rows: Vec::new(),
                });
            }
        }
        let complete = history_res.is_ok() && progress_res.is_ok();
        let history_readable = history_res.is_ok();
        let history_rows: Vec<Value> = if history_readable {
            history_res.as_ref().unwrap()["rows"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let history_complete = history_readable
            && history_res
                .as_ref()
                .unwrap()
                .get("hasMore")
                .and_then(Value::as_bool)
                != Some(true);
        let progress_rows: Vec<Value> = progress_res
            .as_ref()
            .ok()
            .and_then(|p| p["rows"].as_array().cloned())
            .unwrap_or_default();
        let mut by_series: Vec<(String, Value)> = Vec::new();
        let mut cloud_history_updated_at: HashMap<String, f64> = HashMap::new();
        let mut cloud_progress_updated_at: HashMap<String, f64> = HashMap::new();
        for row in &history_rows {
            let sid = js_string(row.get("series_id"));
            cloud_history_updated_at.insert(sid.clone(), js_num(row.get("updatedAt")));
            cloud_progress_updated_at.insert(sid.clone(), js_num(row.get("updatedAt")));
            if let Some(existing) = by_series.iter_mut().find(|(k, _)| k == &sid) {
                existing.1 = row.clone();
            } else {
                by_series.push((sid, row.clone()));
            }
        }
        for row in &progress_rows {
            let sid = js_string(row.get("series_id"));
            let row_updated = js_num(row.get("updatedAt"));
            let prev_updated = *cloud_progress_updated_at.get(&sid).unwrap_or(&0.0);
            if row_updated >= prev_updated {
                cloud_progress_updated_at.insert(sid.clone(), row_updated);
            }
            let old_index = by_series.iter().position(|(k, _)| k == &sid);
            let old = old_index.map(|index| by_series[index].1.clone());
            if history_readable {
                // 官方 App 删除观看记录时仅移除 read_history，read_progress 仍可能残留旧进度。
                // 观看历史接口正常返回时，仅用 read_progress 更新仍在历史列表里的剧集进度，不复活已删记录。
                if let Some(old) = old {
                    if row_updated >= js_num(old.get("updatedAt")) {
                        let merged = merge_history_row(Some(&old), row.clone());
                        if let Some(index) = old_index {
                            by_series[index].1 = merged;
                        }
                    }
                }
            } else if old
                .as_ref()
                .map(|o| row_updated >= js_num(o.get("updatedAt")))
                .unwrap_or(true)
            {
                let merged = merge_history_row(old.as_ref(), row.clone());
                if let Some(index) = old_index {
                    by_series[index].1 = merged;
                } else {
                    by_series.push((sid, merged));
                }
            }
        }
        if retry && complete && !self.sync_id.is_empty() && !self.uploading {
            let pending: Vec<(String, Value)> = self
                .credentials
                .as_ref()
                .and_then(|c| c.get("pending"))
                .and_then(Value::as_object)
                .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default();
            if !pending.is_empty() {
                for (id, entry) in pending {
                    let history_at = *cloud_history_updated_at.get(&id).unwrap_or(&0.0);
                    let progress_at = *cloud_progress_updated_at.get(&id).unwrap_or(&0.0);
                    let entry_ts = js_num(entry.get("read_timestamp_ms"));
                    if history_at >= entry_ts || progress_at > entry_ts {
                        if let Some(credentials) = self.credentials.as_mut() {
                            if let Some(pending) = credentials
                                .get_mut("pending")
                                .and_then(Value::as_object_mut)
                            {
                                pending.remove(&id);
                            }
                        }
                    } else if !self.queued.contains(&id) {
                        self.queued.push(id);
                    }
                }
                self.persist_progress();
                let _ = self.upload_progress();
            }
        }
        let mut rows: Vec<Value> = by_series
            .into_iter()
            .map(|(_, mut r)| {
                if js_string(r.get("series_title")).is_empty() {
                    r["series_title"] =
                        Value::String(format!("剧集 {}", js_string(r.get("series_id"))));
                }
                r
            })
            .collect();
        rows.sort_by(|a, b| {
            js_num(b.get("updatedAt"))
                .partial_cmp(&js_num(a.get("updatedAt")))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        self.full_history = rows;
        self.history = self.full_history.iter().take(50).cloned().collect();
        self.history_loaded = complete;
        let warning = if progress_res.is_err() {
            "播放进度暂时无法读取"
        } else if !history_readable {
            "观看历史暂时无法读取"
        } else {
            ""
        };
        let mut extra = Map::new();
        extra.insert("results".into(), Value::Array(self.history.clone()));
        extra.insert("warning".into(), Value::String(warning.into()));
        Ok(HistorySnapshot {
            stale: false,
            response: self.public_account(extra),
            history_readable,
            history_complete,
            cloud_history_rows: history_rows,
        })
    }

    pub fn refresh_history(&mut self, retry: bool) -> Result<Value, String> {
        self.ensure_restored();
        if self.credentials.is_none() || self.profile.is_none() {
            return Ok(json!({"success": true, "signedIn": false, "account": null, "results": []}));
        }
        let token = self.generation;
        let snapshot = self.load_history_snapshot(token, retry)?;
        Ok(snapshot.response)
    }

    pub fn delete_history(&mut self, series_ids: &[Value]) -> Result<Value, String> {
        self.ensure_restored();
        if self.credentials.is_none() || self.profile.is_none() {
            return Ok(json!({"success": false, "signedIn": false, "error": "请先登录红果账号"}));
        }
        let mut ids: Vec<String> = Vec::new();
        for item in series_ids {
            let id = if item.is_object() {
                nullish_string_field(item, &["series_id", "book_id"])
            } else {
                js_string(Some(item)).trim().to_string()
            };
            if id_1_30_nonzero(&id) && !ids.contains(&id) {
                ids.push(id);
                if ids.len() >= 50 {
                    break;
                }
            }
        }
        if ids.is_empty() {
            return Err("请选择要删除的云端观看记录".into());
        }
        let account_switched = json!({
            "success": false,
            "signedIn": false,
            "confirmed": false,
            "error": "账号已切换，请刷新记录",
        });
        let token = self.generation;
        if !self.history_loaded {
            let _ = self.refresh_history(false);
            if token != self.generation {
                return Ok(account_switched);
            }
        }
        let cached: HashMap<String, Value> = self
            .full_history
            .iter()
            .filter_map(|row| {
                row.get("series_id")
                    .and_then(Value::as_str)
                    .map(|id| (id.to_string(), row.clone()))
            })
            .collect();
        let entries: Vec<Value> = ids
            .iter()
            .map(|id| {
                cached
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| json!({"series_id": id}))
            })
            .collect();
        let payload = history_delete_payload(&entries, self.now())?;
        let write_result = self
            .account_json(
                "/reading/bookapi/read_history/update/v1/",
                &[],
                AccountRequestOptions {
                    raw_payload: Some(payload),
                    retryable: true,
                    ..Default::default()
                },
            )
            .and_then(|r| {
                response_data_allowing_empty(&r)
                    .map(|_| ())
                    .map_err(|e| TransportError::code("API", e))
            });
        let write_error: Option<String> = write_result.err().map(|e| e.message);
        if token != self.generation {
            return Ok(account_switched);
        }
        if write_error.is_none() {
            let mut pending_changed = false;
            let mut cleared_ids: Vec<String> = Vec::new();
            if let Some(credentials) = self.credentials.as_mut() {
                if let Some(pending) = credentials
                    .get_mut("pending")
                    .and_then(Value::as_object_mut)
                {
                    for id in &ids {
                        if pending.remove(id).is_some() {
                            pending_changed = true;
                            cleared_ids.push(id.clone());
                        }
                    }
                }
            }
            if pending_changed {
                self.queued.retain(|id| !cleared_ids.contains(id));
                self.persist_progress();
            }
        }
        let snapshot = match self.load_history_snapshot(token, false) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                let text = write_error.as_deref().unwrap_or(&error);
                return Ok(json!({
                    "success": false,
                    "signedIn": true,
                    "confirmed": false,
                    "error": safe_message(text, "删除云端观看记录后无法核对结果，请刷新重试"),
                }));
            }
        };
        if snapshot.stale || token != self.generation {
            return Ok(account_switched);
        }
        // 用未截断的完整云端 read_history 核对删除结果，不依赖界面截断后的前 50 条。
        // 若仅读到部分记录（has_more=true 或 read_history 不可读），未在当前窗口出现的条目不能判为已删除。
        let remaining_set: HashSet<String> = if snapshot.history_readable {
            snapshot
                .cloud_history_rows
                .iter()
                .map(|row| js_string(row.get("series_id")))
                .collect()
        } else {
            HashSet::new()
        };
        let remaining_ids: Vec<String> = if snapshot.history_readable {
            ids.iter()
                .filter(|id| remaining_set.contains(*id))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        let deleted_ids: Vec<String> = if snapshot.history_complete {
            ids.iter()
                .filter(|id| !remaining_set.contains(*id))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        let confirmed =
            write_error.is_none() && snapshot.history_complete && remaining_ids.is_empty();
        let fallback_error = if !remaining_ids.is_empty() {
            "部分或全部云端观看记录未确认删除，请刷新后重试"
        } else if !snapshot.history_complete {
            "仅读取到部分云端观看记录，未确认删除，请刷新后重试"
        } else {
            "删除云端观看记录结果未确认，请刷新后重试"
        };
        let mut obj = snapshot.response.as_object().cloned().unwrap_or_default();
        obj.insert("success".into(), Value::Bool(confirmed));
        obj.insert("confirmed".into(), Value::Bool(confirmed));
        obj.insert("deleted".into(), json!(deleted_ids.len()));
        obj.insert("deletedIds".into(), json!(deleted_ids));
        obj.insert("remainingIds".into(), json!(remaining_ids));
        if !confirmed {
            let message = match &write_error {
                Some(error) => safe_message(error, fallback_error),
                None => fallback_error.to_string(),
            };
            obj.insert("success".into(), Value::Bool(false));
            obj.insert("error".into(), Value::String(message));
        }
        Ok(Value::Object(obj))
    }

    pub fn history(&mut self, refresh: bool) -> Result<Value, String> {
        self.ensure_restored();
        if self.credentials.is_none() || self.profile.is_none() {
            return Ok(json!({"success": true, "signedIn": false, "account": null, "results": []}));
        }
        if !self.history_loaded || refresh {
            return self.refresh_history(refresh);
        }
        let mut extra = Map::new();
        extra.insert("results".into(), Value::Array(self.history.clone()));
        Ok(self.public_account(extra))
    }
    pub fn row(&self, series_id: &str) -> Option<Value> {
        self.full_history
            .iter()
            .find(|r| r["series_id"].as_str() == Some(series_id))
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct MemorySafeStorage;
    impl SafeStorage for MemorySafeStorage {
        fn is_encryption_available(&self) -> bool {
            true
        }
        fn selected_storage_backend(&self) -> Option<String> {
            Some("test-keyring".into())
        }
        fn encrypt_string(&self, plaintext: &str) -> Result<Vec<u8>, String> {
            Ok(plaintext.as_bytes().to_vec())
        }
        fn decrypt_string(&self, ciphertext: &[u8]) -> Result<String, String> {
            Ok(String::from_utf8_lossy(ciphertext).into_owned())
        }
    }
    struct MockTransport {
        responses: Mutex<Vec<HttpResponse>>,
        requests: Mutex<Vec<HttpRequest>>,
    }
    impl MockTransport {
        fn new(responses: Vec<HttpResponse>) -> Arc<Self> {
            Arc::new(Self {
                responses: Mutex::new(responses),
                requests: Mutex::new(vec![]),
            })
        }
        fn requests(&self) -> Vec<HttpRequest> {
            self.requests.lock().unwrap().clone()
        }
    }
    impl AccountHttpTransport for MockTransport {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError> {
            self.requests.lock().unwrap().push(request.clone());
            let mut queue = self.responses.lock().unwrap();
            if queue.len() > 1 {
                Ok(queue.remove(0))
            } else if let Some(resp) = queue.get(0) {
                Ok(resp.clone())
            } else {
                Err(TransportError::code("EMPTY", "no mock"))
            }
        }
    }
    fn json_response(body: Value) -> Result<HttpResponse, TransportError> {
        Ok(HttpResponse {
            status: 200,
            headers: HashMap::new(),
            body: body.to_string().into_bytes(),
        })
    }
    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "hg-account-test-{}-{}-{}.bin",
            std::process::id(),
            name,
            rand::random::<u32>()
        ))
    }

    #[test]
    fn secure_session_store_roundtrips_and_rejects_plaintext_backend() {
        let path = temp_path("store");
        let store = SecureSessionStore::new(&path, Box::new(MemorySafeStorage));
        assert!(store.load().unwrap().is_none());
        store
            .save(&json!({"cookie": "sessionid=abc", "profile": {"id": "123456"}}))
            .unwrap();
        assert_eq!(store.load().unwrap().unwrap()["cookie"], "sessionid=abc");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        store.clear().unwrap();
        struct Basic;
        impl SafeStorage for Basic {
            fn is_encryption_available(&self) -> bool {
                true
            }
            fn selected_storage_backend(&self) -> Option<String> {
                Some("basic_text".into())
            }
            fn encrypt_string(&self, _: &str) -> Result<Vec<u8>, String> {
                Ok(vec![])
            }
            fn decrypt_string(&self, _: &[u8]) -> Result<String, String> {
                Ok(String::new())
            }
        }
        let bad = SecureSessionStore::new(temp_path("basic"), Box::new(Basic));
        assert!(bad
            .save(&json!({"cookie": "x"}))
            .unwrap_err()
            .contains("系统安全存储不可用"));
    }

    #[test]
    fn qr_login_start_poll_and_web_completion_persist() {
        let qr = json_response(
            json!({"code": 0, "data": {"token": "tok", "qrcode": "QUJD", "expire_time": 120}}),
        )
        .unwrap();
        let check = json_response(json!({"code": 0, "data": {"status": "pending"}})).unwrap();
        let check2 = json_response(json!({"code": 0, "data": {"status": "3", "redirect_url": "https://hongguoduanju.com/passport/confirm"}})).unwrap();
        let confirm = HttpResponse {
            status: 200,
            headers: HashMap::from([("set-cookie".into(), "sessionid=s1; Path=/".to_string())]),
            body: b"ok".to_vec(),
        };
        let user = json_response(
            json!({"code": 0, "data": {"user_id_str": "7001234567890123456", "name": "测试"}}),
        )
        .unwrap();
        let mock = MockTransport::new(vec![qr, check, check2, confirm, user.clone()]);
        let mut service = AccountService::with_transport(
            temp_path("qr"),
            Box::new(MemorySafeStorage),
            mock.clone(),
        );
        let started = service.start_login().unwrap();
        assert_eq!(started["image"], "data:image/png;base64,QUJD");
        let lid = started["loginId"].as_str().unwrap().to_string();
        assert_eq!(service.poll_login(&lid).unwrap()["status"], "pending");
        let done = service.poll_login(&lid).unwrap();
        assert_eq!(done["status"], "signed-in");
        assert_eq!(done["account"]["id"], "7001234567890123456");
        assert_eq!(service.status()["signedIn"], true);
        let complete_path = temp_path("web");
        let m2 = MockTransport::new(vec![user]);
        let mut s2 =
            AccountService::with_transport(&complete_path, Box::new(MemorySafeStorage), m2.clone());
        let ok = s2.complete_web_login("sessionid=abc; sid_tt=abc").unwrap();
        assert_eq!(ok["signedIn"], true);
        assert!(m2
            .requests()
            .iter()
            .any(|r| r.url.contains("/passport/account/info/v2/")));
        // Invalid cookies rejected before any request.
        let m3 = MockTransport::new(vec![]);
        let mut s3 = AccountService::with_transport(
            temp_path("bad"),
            Box::new(MemorySafeStorage),
            m3.clone(),
        );
        assert!(s3.complete_web_login("bad\ncookie").is_err());
        assert!(m3.requests().is_empty());
    }

    #[test]
    fn sms_code_login_mfa_and_cooldown() {
        let identity = json!({"device_id": "123456789", "iid": "987654321", "cdid": "123e4567-e89b-12d3-a456-426614174000"});
        let send = json_response(json!({"code": 0, "data": {"retry_time": 45}})).unwrap();
        let login = json_response(json!({"code": 0, "data": {"encrypt_uid": "enc", "sms_code_key": "key", "verify_ways": [{"channel_mobile": "+8613800138000", "sms_content": "验证码"}, {"channel_mobile": ["+8613900139000"], "sms_content": "其他"}], "event_params": "{\"log_id\":\"log1\"}"}})).unwrap();
        let verify_pending =
            json_response(json!({"code": 0, "data": {"error_code": 1045}})).unwrap();
        let verify_ok = json_response(json!({"code": 0, "data": {"ticket": "t1"}})).unwrap();
        let resume = HttpResponse { status: 200, headers: HashMap::from([("set-cookie".into(), "sessionid=sms; Path=/".to_string())]), body: json!({"code": 0, "data": {"user_id_str": "7001234567890123456", "user_id": 7001234567890123456u64, "screen_name": "短信用户"}}).to_string().into_bytes() };
        let mock = MockTransport::new(vec![send, login, verify_pending, verify_ok, resume]);
        let mut service = AccountService::with_transport(
            temp_path("sms"),
            Box::new(MemorySafeStorage),
            mock.clone(),
        );
        service.set_identity_provider(move |_| Ok(identity.clone()));
        service.set_clock(|| 1_000_000);
        let sent = service.send_sms_code("86", "13800138000");
        assert_eq!(sent["success"], true);
        assert_eq!(sent["retryAfter"], 45);
        let again = service.send_sms_code("86", "13800138000");
        assert_eq!(again["success"], false);
        assert_eq!(again["retryAfter"], 45);
        let login_result = service
            .login_with_sms("86", "13800138000", "123456")
            .unwrap();
        assert_eq!(login_result["status"], "mfa_required");
        assert_eq!(
            login_result["verification"]["destination"],
            "+8613800138000"
        );
        assert_eq!(service.verify_sms_mfa().unwrap()["status"], "pending");
        let done = service.verify_sms_mfa().unwrap();
        assert_eq!(done["status"], "signed-in");
        assert_eq!(done["account"]["nickname"], "短信用户");
        // App session verification uses sms source token path.
        assert_eq!(service.status()["signedIn"], true);
    }

    #[test]
    fn history_progress_upload_and_readback_work() {
        let store_path = temp_path("hist");
        let user = json_response(
            json!({"code": 0, "data": {"user_id_str": "7001234567890123456", "name": "同步"}}),
        )
        .unwrap();
        let history_payload = json_response(json!({"code": 0, "data": {"data_list": [
            {"book_id_str": "7001234567890123456", "series_title": "剧A", "vid": "101", "vid_index": 2, "current_play_position": 30000, "duration": 120000, "read_timestamp_ms": 1700000000000u64, "episode_cnt": 10},
            {"book_id_str": "7001234567890123457", "vid": "102", "vid_index": 1, "is_delete": true}
        ], "has_more": false}})).unwrap();
        let progress_payload = json_response(json!({"code": 0, "data": {"video_data": [
            {"book_id": "7001234567890123456", "series_title": "剧A", "vid": "101", "vid_index": 3, "current_play_position": 60000, "duration": 120000, "read_timestamp_ms": 1700000001000u64}
        ], "has_more": false}})).unwrap();
        let upload = json_response(json!({"code": 0, "data": null})).unwrap();
        let mock = MockTransport::new(vec![
            user,
            json_response(json!({"code": 0, "data": {}})).unwrap(),
            json_response(json!({"code": 0, "data": {}})).unwrap(),
            history_payload.clone(),
            progress_payload.clone(),
            upload.clone(),
            upload,
            history_payload,
            progress_payload,
        ]);
        let mut service =
            AccountService::with_transport(&store_path, Box::new(MemorySafeStorage), mock.clone());
        let stored = json!({"cookie": "sessionid=abc", "deviceId": "123456789", "installId": "987654321", "cdid": "123e4567-e89b-12d3-a456-426614174000", "profile": {"id": "7001234567890123456", "nickname": "同步"}, "syncEnabled": false});
        service.session_store.save(&stored).unwrap();
        assert_eq!(service.status()["signedIn"], true);
        let history = service.history(false).unwrap();
        assert_eq!(history["results"].as_array().unwrap().len(), 1);
        assert_eq!(history["results"][0]["vid_index"], 3);
        assert_eq!(history["results"][0]["series_title"], "剧A");
        let toggled = service
            .set_progress_sync("7001234567890123456", true)
            .unwrap();
        let sync_id = toggled["progress"]["syncId"].as_str().unwrap().to_string();
        assert!(!sync_id.is_empty());
        let series = json!({"series_id": "7001234567890123456", "series_title": "剧A", "episodes": [{"vid": "101", "vid_index": 3}]});
        let status = service
            .report_progress(&sync_id, &series, 3, 70.0, 120.0)
            .unwrap();
        assert_eq!(status["pending"], 0);
        assert_eq!(status["lastUpload"]["index"], 3);
        assert_eq!(status["lastUpload"]["seconds"], 70);
        assert_eq!(
            service.session_store.load().unwrap().unwrap()["pending"],
            json!({})
        );
        let requests = mock.requests();
        let progress_pos = requests
            .iter()
            .position(|r| r.url.contains("/read_progress/upload/v1/"))
            .unwrap();
        let history_pos = requests
            .iter()
            .position(|r| r.url.contains("/read_history/update/v1/"))
            .unwrap();
        assert!(history_pos > progress_pos);
        let history_body =
            String::from_utf8_lossy(requests[history_pos].body.as_deref().unwrap_or(&[]))
                .to_string();
        assert!(history_body.contains("\"is_delete\":false"));
        assert!(history_body.contains("\"book_id\":7001234567890123456"));
        let result = service.upload_local_history("7001234567890123456", &[
            json!({"series_id": "7001234567890123456", "series_title": "剧A", "item_id": "101", "vid_index": 3, "currentTime": 80.0, "duration": 120.0, "total": 10, "updatedAt": 1700000000000i64})
        ]).unwrap();
        assert_eq!(result["total"], 1);
        assert_eq!(result["skipped"], 1);
    }

    #[test]
    fn favorites_set_readback_confirmation() {
        let user =
            json_response(json!({"code": 0, "data": {"user_id_str": "7001234567890123456"}}))
                .unwrap();
        let shelf = json_response(json!({"code": 0, "data": {"video_shelf_info": [{"series_id": "7000000000000000001", "series_title": "书架剧", "series_cover_url": "https://cdn.example.com/a.jpg", "book_id_str": "7000000000000000001"}]}})).unwrap();
        let folders =
            json_response(json!({"code": 0, "data": {"folders": [], "has_more": false}})).unwrap();
        let write = json_response(json!({"code": 0, "data": null})).unwrap();
        let shelf_after = json_response(json!({"code": 0, "data": {"video_shelf_info": [
            {"series_id": "7000000000000000001", "series_title": "书架剧", "book_id_str": "7000000000000000001"},
            {"series_id": "7000000000000000002", "series_title": "新收藏", "book_id_str": "7000000000000000002"}
        ]}})).unwrap();
        let mock = MockTransport::new(vec![
            user,
            json_response(json!({"code": 0, "data": {}})).unwrap(),
            json_response(json!({"code": 0, "data": {}})).unwrap(),
            shelf,
            folders.clone(),
            write,
            shelf_after,
            folders,
        ]);
        let mut service = AccountService::with_transport(
            temp_path("fav"),
            Box::new(MemorySafeStorage),
            mock.clone(),
        );
        let stored = json!({"cookie": "sessionid=abc", "deviceId": "123456789", "installId": "987654321", "cdid": "123e4567-e89b-12d3-a456-426614174000", "profile": {"id": "7001234567890123456"}});
        service.session_store.save(&stored).unwrap();
        let result = service.set_favorite("7000000000000000002", true).unwrap();
        assert_eq!(result["confirmed"], true);
        assert_eq!(result["success"], true);
        assert!(mock
            .requests()
            .iter()
            .any(|r| r.url.contains("bookshelf/video/update/v1/")));
    }

    type DynamicHandler =
        Box<dyn FnMut(&HttpRequest) -> Result<HttpResponse, TransportError> + Send>;
    struct DynamicTransport {
        handler: Mutex<DynamicHandler>,
    }
    impl DynamicTransport {
        fn new<F>(handler: F) -> Arc<Self>
        where
            F: FnMut(&HttpRequest) -> Result<HttpResponse, TransportError> + Send + 'static,
        {
            Arc::new(Self {
                handler: Mutex::new(Box::new(handler)),
            })
        }
    }
    impl AccountHttpTransport for DynamicTransport {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError> {
            (self.handler.lock().unwrap())(request)
        }
    }
    fn ok_json(body: Value) -> Result<HttpResponse, TransportError> {
        Ok(HttpResponse {
            status: 200,
            headers: HashMap::new(),
            body: body.to_string().into_bytes(),
        })
    }
    fn parse_book_ids(text: &str) -> Vec<String> {
        let marker = "\"book_id\":";
        let mut out = Vec::new();
        let mut rest = text;
        while let Some(pos) = rest.find(marker) {
            let after = &rest[pos + marker.len()..];
            let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                out.push(digits.clone());
            }
            rest = &rest[pos + marker.len() + digits.len()..];
        }
        out
    }
    fn account_info_json() -> Value {
        json!({"code": 0, "data": {"user_id_str": "42", "name": "测试账号"}})
    }

    #[test]
    fn parse_history_filters_soft_deleted_variants_and_rejects_zero_ids() {
        let payload = json!({"code": 0, "data": {"data_list": [
            {"book_id": "7001", "book_name": "保留剧", "vid": "8001", "vid_index": 2, "is_delete": "0", "read_timestamp_ms": 1700000002000i64},
            {"book_id": "7002", "book_name": "数字软删", "vid": "8002", "vid_index": 1, "is_delete": 1, "read_timestamp_ms": 1700000003000i64},
            {"book_id": "7003", "book_name": "布尔软删", "vid": "8003", "vid_index": 1, "is_deleted": true, "read_timestamp_ms": 1700000004000i64},
            {"book_id": "7004", "book_name": "状态软删", "vid": "8004", "vid_index": 1, "delete_status": 1, "read_timestamp_ms": 1700000005000i64},
            {"book_id": "7005", "book_name": "字符串软删", "vid": "8005", "vid_index": 1, "is_deleted": "1", "read_timestamp_ms": 1700000006000i64},
            {"book_id": "0", "book_name": "坏记录", "vid": "8006", "vid_index": 1, "read_timestamp_ms": 1700000007000i64},
            {"book_id": "000", "book_name": "全零记录", "vid": "8007", "vid_index": 1, "read_timestamp_ms": 1700000008000i64}
        ]}});
        let rows = parse_history(&payload).unwrap();
        assert_eq!(
            rows.iter()
                .map(|r| r["series_id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["7001"]
        );
        assert!(is_deleted_history_row(&json!({"is_delete": 1})));
        assert!(is_deleted_history_row(&json!({"is_deleted": "1"})));
        assert!(is_deleted_history_row(&json!({"delete_status": "1"})));
        assert!(!is_deleted_history_row(&json!({"is_delete": "0"})));
    }

    #[test]
    fn refresh_history_does_not_resurrect_deleted_series_in_progress() {
        let mock = DynamicTransport::new(|request| {
            let url = request.url.as_str();
            if url.contains("/passport/account/info/v2/") {
                return ok_json(account_info_json());
            }
            if url.contains("/read_history/list/") {
                return ok_json(json!({"code": 0, "data": {"data_list": [
                    {"book_id": "7000000000000000011", "book_name": "仍在观看", "vid": "7000000000000000111",
                     "vid_index": 1, "current_play_position": 5000, "read_timestamp_ms": 1700000000000i64}
                ]}}));
            }
            if url.contains("/read_progress/list/") {
                return ok_json(json!({"code": 0, "data": {"video_data": [
                    {"series_id": "7000000000000000011", "vid": "7000000000000000112", "vid_index": 3,
                     "current_play_time": 18000, "last_watch_time": 1700000005},
                    {"series_id": "7000000000000000099", "vid": "7000000000000000199", "vid_index": 8,
                     "current_play_time": 42000, "last_watch_time": 1700000009}
                ]}}));
            }
            Err(TransportError::code(
                "UNEXPECTED",
                format!("Unexpected account request: {url}"),
            ))
        });
        let mut service = AccountService::with_transport(
            temp_path("history-no-resurrect"),
            Box::new(MemorySafeStorage),
            mock,
        );
        service.complete_web_login("sessionid=fixture").unwrap();
        let result = service.history(true).unwrap();
        assert_eq!(result["success"], true);
        let results = result["results"].as_array().unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["series_id"], "7000000000000000011");
        assert_eq!(results[0]["series_title"], "仍在观看");
        assert_eq!(results[0]["vid_index"], 3);
        assert_eq!(results[0]["currentTime"], 18.0);
    }

    #[test]
    fn history_delete_payload_preserves_large_ids_and_dedupes() {
        let payload = history_delete_payload(
            &[
                json!({"series_id": "7491234567890123457", "episode_id": "7491234567890123499", "vid_index": 4, "currentTime": 12.5, "updatedAt": 1700000000000i64}),
                json!({"series_id": "7491234567890123457", "episode_id": "1"}),
                json!({"series_id": "0"}),
            ],
            1_700_000_009_999,
        )
        .unwrap();
        assert_eq!(
            payload,
            "{\"update_datas\":[{\"book_id\":7491234567890123457,\"book_type\":2,\"vid\":7491234567890123499,\"vid_index\":4,\"current_play_position\":12500,\"player_accumulate_total_time\":12500,\"read_timestamp_ms\":1700000000000,\"update_timestamp_ms\":1700000009999,\"is_delete\":true,\"use_soft_delete\":true}]}"
        );
        let from_string =
            history_delete_payload(&[json!("7491234567890123458")], 1_700_000_009_999).unwrap();
        assert!(from_string.contains("\"book_id\":7491234567890123458,"));
        assert!(from_string.contains("\"vid\":0,\"vid_index\":0"));
        assert_eq!(
            history_delete_payload(&[json!({"series_id": "0"}), json!("000")], 1).unwrap_err(),
            "请选择要删除的云端观看记录"
        );
    }

    struct DeleteState {
        cloud_rows: Vec<Value>,
        reject_removal: bool,
        raw_bodies: Vec<String>,
    }

    #[test]
    fn delete_history_verifies_readback_and_clears_pending() {
        let state = Arc::new(Mutex::new(DeleteState {
            cloud_rows: vec![
                json!({"book_id": "7491234567890123457", "book_name": "待删剧集", "vid": "7491234567890123499",
                       "vid_index": 4, "current_play_position": 12500, "read_timestamp_ms": 1700000000000i64}),
                json!({"book_id": "7491234567890123458", "book_name": "保留剧集", "vid": "7491234567890123500",
                       "vid_index": 2, "current_play_position": 6000, "read_timestamp_ms": 1699999999000i64}),
            ],
            reject_removal: false,
            raw_bodies: vec![],
        }));
        let mock_state = state.clone();
        let mock = DynamicTransport::new(move |request| {
            let url = request.url.as_str();
            if url.contains("/passport/account/info/v2/") {
                return ok_json(account_info_json());
            }
            if url.contains("/read_history/list/") {
                let st = mock_state.lock().unwrap();
                return ok_json(json!({"code": 0, "data": {"data_list": st.cloud_rows}}));
            }
            if url.contains("/read_progress/list/") {
                return ok_json(json!({"code": 0, "data": {"video_data": [
                    {"series_id": "7491234567890123457", "vid": "7491234567890123499", "vid_index": 4,
                     "current_play_time": 12500, "last_watch_time": 1700000000}
                ]}}));
            }
            if url.contains("/read_progress/upload/") {
                return Ok(HttpResponse {
                    status: 500,
                    headers: HashMap::new(),
                    body: Vec::new(),
                });
            }
            if url.contains("/read_history/update/") {
                let text = request
                    .body
                    .as_deref()
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                let mut st = mock_state.lock().unwrap();
                st.raw_bodies.push(text.clone());
                if !st.reject_removal {
                    let ids = parse_book_ids(&text);
                    st.cloud_rows
                        .retain(|row| !ids.contains(&js_string(row.get("book_id"))));
                }
                return ok_json(json!({"code": 0, "data": null}));
            }
            Err(TransportError::code(
                "UNEXPECTED",
                format!("Unexpected account request: {url}"),
            ))
        });
        let mut service = AccountService::with_transport(
            temp_path("delete-history"),
            Box::new(MemorySafeStorage),
            mock,
        );
        service.set_clock(|| 1_700_000_010_000);
        service.complete_web_login("sessionid=fixture").unwrap();
        let toggled = service.set_progress_sync("42", true).unwrap();
        let sync_id = toggled["progress"]["syncId"].as_str().unwrap().to_string();
        assert!(!sync_id.is_empty());
        let series = json!({
            "series_id": "7491234567890123457",
            "series_title": "待删剧集",
            "episodes": [{"vid_index": 4, "vid": "7491234567890123499"}]
        });
        service
            .report_progress(&sync_id, &series, 4, 15.0, 60.0)
            .unwrap();
        assert_eq!(service.status()["progress"]["pending"], 1);

        let deleted = service
            .delete_history(&[json!("7491234567890123457")])
            .unwrap();
        assert_eq!(deleted["success"], true);
        assert_eq!(deleted["confirmed"], true);
        assert_eq!(deleted["deleted"], 1);
        assert_eq!(deleted["deletedIds"], json!(["7491234567890123457"]));
        assert_eq!(deleted["remainingIds"], json!([]));
        assert_eq!(
            deleted["results"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["series_id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["7491234567890123458"]
        );
        assert_eq!(service.status()["progress"]["pending"], 0);
        {
            let st = state.lock().unwrap();
            assert_eq!(st.raw_bodies.len(), 1);
            assert!(st.raw_bodies[0].contains("\"book_id\":7491234567890123457"));
            assert!(st.raw_bodies[0].contains("\"is_delete\":true,\"use_soft_delete\":true"));
        }
        assert_eq!(
            service.session_store.load().unwrap().unwrap()["pending"],
            json!({})
        );

        state.lock().unwrap().reject_removal = true;
        let unconfirmed = service
            .delete_history(&[json!("7491234567890123458")])
            .unwrap();
        assert_eq!(unconfirmed["success"], false);
        assert_eq!(unconfirmed["confirmed"], false);
        assert_eq!(unconfirmed["deleted"], 0);
        assert_eq!(unconfirmed["deletedIds"], json!([]));
        assert_eq!(unconfirmed["remainingIds"], json!(["7491234567890123458"]));
        assert!(unconfirmed["error"]
            .as_str()
            .unwrap()
            .contains("未确认删除"));
    }

    struct VerifyState {
        cloud_rows: Vec<Value>,
        actual_delete: bool,
        history_has_more: bool,
        fail_history_read: bool,
    }

    #[test]
    fn delete_history_verifies_untruncated_history_and_rejects_partial_reads() {
        let make_row = |idx: u64| {
            json!({
                "book_id": (7_491_234_567_890_120_000u64 + idx).to_string(),
                "book_name": format!("剧集 {idx}"),
                "vid": (7_491_234_567_890_220_000u64 + idx).to_string(),
                "vid_index": 1,
                "current_play_position": 5000,
                "read_timestamp_ms": 1_700_000_000_000i64 - (idx as i64) * 1000,
            })
        };
        let state = Arc::new(Mutex::new(VerifyState {
            cloud_rows: (0..51).map(make_row).collect(),
            actual_delete: false,
            history_has_more: false,
            fail_history_read: false,
        }));
        let target51 = state.lock().unwrap().cloud_rows[50]["book_id"]
            .as_str()
            .unwrap()
            .to_string();
        let mock_state = state.clone();
        let mock = DynamicTransport::new(move |request| {
            let url = request.url.as_str();
            if url.contains("/passport/account/info/v2/") {
                return ok_json(account_info_json());
            }
            if url.contains("/read_history/list/") {
                let st = mock_state.lock().unwrap();
                if st.fail_history_read {
                    return Err(TransportError::code(
                        "NET",
                        "history temporarily unavailable",
                    ));
                }
                return ok_json(json!({"code": 0, "data": {
                    "data_list": st.cloud_rows,
                    "has_more": st.history_has_more
                }}));
            }
            if url.contains("/read_progress/list/") {
                return ok_json(json!({"code": 0, "data": {"video_data": []}}));
            }
            if url.contains("/read_history/update/") {
                let text = request
                    .body
                    .as_deref()
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                let mut st = mock_state.lock().unwrap();
                if st.actual_delete {
                    let ids = parse_book_ids(&text);
                    st.cloud_rows
                        .retain(|row| !ids.contains(&js_string(row.get("book_id"))));
                }
                return ok_json(json!({"code": 0, "data": null}));
            }
            Err(TransportError::code(
                "UNEXPECTED",
                format!("Unexpected account request: {url}"),
            ))
        });
        let mut service = AccountService::with_transport(
            temp_path("delete-history-51"),
            Box::new(MemorySafeStorage),
            mock,
        );
        service.set_clock(|| 1_700_000_010_000);
        service.complete_web_login("sessionid=fixture").unwrap();

        let still_there = service.delete_history(&[json!(target51.clone())]).unwrap();
        assert_eq!(still_there["results"].as_array().unwrap().len(), 50);
        assert_eq!(still_there["success"], false);
        assert_eq!(still_there["confirmed"], false);
        assert_eq!(still_there["deleted"], 0);
        assert_eq!(still_there["deletedIds"], json!([]));
        assert_eq!(still_there["remainingIds"], json!([target51.clone()]));
        assert!(still_there["error"]
            .as_str()
            .unwrap()
            .contains("未确认删除"));

        state.lock().unwrap().actual_delete = true;
        let confirmed = service.delete_history(&[json!(target51.clone())]).unwrap();
        assert_eq!(confirmed["results"].as_array().unwrap().len(), 50);
        assert_eq!(confirmed["success"], true);
        assert_eq!(confirmed["confirmed"], true);
        assert_eq!(confirmed["deleted"], 1);
        assert_eq!(confirmed["deletedIds"], json!([target51.clone()]));
        assert_eq!(confirmed["remainingIds"], json!([]));

        state.lock().unwrap().history_has_more = true;
        let first_id = state.lock().unwrap().cloud_rows[0]["book_id"]
            .as_str()
            .unwrap()
            .to_string();
        let partial_has_more = service.delete_history(&[json!(first_id)]).unwrap();
        assert_eq!(partial_has_more["success"], false);
        assert_eq!(partial_has_more["confirmed"], false);
        assert_eq!(partial_has_more["deleted"], 0);
        assert_eq!(partial_has_more["deletedIds"], json!([]));
        assert!(partial_has_more["error"]
            .as_str()
            .unwrap()
            .contains("未确认删除"));

        state.lock().unwrap().history_has_more = false;
        state.lock().unwrap().fail_history_read = true;
        let second_id = state.lock().unwrap().cloud_rows[0]["book_id"]
            .as_str()
            .unwrap()
            .to_string();
        let history_unavailable = service.delete_history(&[json!(second_id)]).unwrap();
        assert_eq!(history_unavailable["success"], false);
        assert_eq!(history_unavailable["confirmed"], false);
        assert_eq!(history_unavailable["deleted"], 0);
        assert_eq!(history_unavailable["deletedIds"], json!([]));
        assert_eq!(history_unavailable["remainingIds"], json!([]));
        assert!(history_unavailable["error"]
            .as_str()
            .unwrap()
            .contains("未确认删除"));
    }

    #[test]
    fn delete_history_reports_readback_failure_and_write_error_priority() {
        struct State {
            cloud_rows: Vec<Value>,
            fail_all: bool,
            fail_write: bool,
        }
        let row = json!({"book_id": "7491234567890123459", "book_name": "记录", "vid": "7491234567890123599",
                         "vid_index": 1, "current_play_position": 5000, "read_timestamp_ms": 1700000000000i64});
        let state = Arc::new(Mutex::new(State {
            cloud_rows: vec![row],
            fail_all: false,
            fail_write: false,
        }));
        let mock_state = state.clone();
        let mock = DynamicTransport::new(move |request| {
            let url = request.url.as_str();
            if url.contains("/passport/account/info/v2/") {
                return ok_json(account_info_json());
            }
            if url.contains("/read_history/list/") {
                let st = mock_state.lock().unwrap();
                if st.fail_all {
                    return Err(TransportError::code("NET", ""));
                }
                return ok_json(json!({"code": 0, "data": {"data_list": st.cloud_rows}}));
            }
            if url.contains("/read_progress/list/") {
                let st = mock_state.lock().unwrap();
                if st.fail_all {
                    return Err(TransportError::code("NET", ""));
                }
                return ok_json(json!({"code": 0, "data": {"video_data": []}}));
            }
            if url.contains("/read_history/update/") {
                let fail = mock_state.lock().unwrap().fail_write;
                if fail {
                    return ok_json(json!({"code": 7, "message": "删除失败", "data": null}));
                }
                return ok_json(json!({"code": 0, "data": null}));
            }
            Err(TransportError::code(
                "UNEXPECTED",
                format!("Unexpected account request: {url}"),
            ))
        });
        let mut service = AccountService::with_transport(
            temp_path("delete-history-errors"),
            Box::new(MemorySafeStorage),
            mock,
        );
        service.set_clock(|| 1_700_000_010_000);
        service.complete_web_login("sessionid=fixture").unwrap();
        service.history(true).unwrap();

        state.lock().unwrap().fail_all = true;
        let readback_failed = service
            .delete_history(&[json!("7491234567890123459")])
            .unwrap();
        assert_eq!(readback_failed["success"], false);
        assert_eq!(readback_failed["signedIn"], true);
        assert_eq!(readback_failed["confirmed"], false);
        assert_eq!(
            readback_failed["error"],
            "删除云端观看记录后无法核对结果，请刷新重试"
        );

        state.lock().unwrap().fail_all = false;
        state.lock().unwrap().fail_write = true;
        let write_failed = service
            .delete_history(&[json!("7491234567890123459")])
            .unwrap();
        assert_eq!(write_failed["success"], false);
        assert_eq!(write_failed["confirmed"], false);
        assert_eq!(write_failed["deleted"], 0);
        assert_eq!(write_failed["deletedIds"], json!([]));
        assert_eq!(write_failed["remainingIds"], json!(["7491234567890123459"]));
        assert_eq!(write_failed["error"], "删除失败");
    }

    #[test]
    fn passport_profile_prefers_screen_name_and_identifies_placeholder_nicknames() {
        let parsed = parse_passport_profile(&json!({
            "message": "success",
            "data": {
                "user_id_str": "9988",
                "name": "用户2827905767718",
                "screen_name": "真实昵称",
            }
        }))
        .unwrap();
        assert_eq!(parsed["nickname"], "真实昵称");
        let fallback = parse_passport_profile(&json!({
            "code": 0,
            "data": {"user_id": 9988, "name": "普通昵称"}
        }))
        .unwrap();
        assert_eq!(fallback["nickname"], "普通昵称");
        assert!(is_placeholder_nickname(""));
        assert!(is_placeholder_nickname("红果用户"));
        assert!(is_placeholder_nickname("用户12345"));
        assert!(!is_placeholder_nickname("用户1234"));
        assert!(!is_placeholder_nickname("真实昵称"));
    }

    #[test]
    fn history_upsert_payload_preserves_large_ids_and_minimums() {
        let payload = history_upsert_payload(
            &[json!({
                "book_id": "7000000000000000123",
                "item_id": "7000000000000000456",
                "vid_index": 3,
                "current_play_time": 12000,
                "read_timestamp_ms": 1700000001000u64
            })],
            1700000002000,
        );
        assert_eq!(
            payload,
            "{\"update_datas\":[{\"book_id\":7000000000000000123,\"book_type\":2,\"vid\":7000000000000000456,\"vid_index\":3,\"current_play_position\":12000,\"player_accumulate_total_time\":12000,\"read_timestamp_ms\":1700000001000,\"update_timestamp_ms\":1700000002000,\"is_delete\":false,\"use_soft_delete\":false}]}"
        );
        let minimums = history_upsert_payload(
            &[json!({
                "series_id": "7000000000000000124",
                "episode_id": "7000000000000000457",
                "vid_index": 0,
                "current_play_time": 100,
                "updatedAt": 1700000003000u64
            })],
            1700000004000,
        );
        assert!(minimums.contains("\"book_id\":7000000000000000124,"));
        assert!(minimums.contains("\"vid\":7000000000000000457,"));
        assert!(minimums.contains("\"vid_index\":1,"));
        assert!(minimums.contains("\"current_play_position\":1000,"));
        assert!(minimums.contains("\"player_accumulate_total_time\":1000,"));
        assert!(minimums.contains("\"read_timestamp_ms\":1700000003000,"));
        assert!(minimums.contains("\"is_delete\":false"));
        let numeric_ids = history_upsert_payload(
            &[json!({
                "book_id": 7000000000000000125u64,
                "vid": 7000000000000000458u64,
                "vid_index": 2,
                "currentTime": 0.5
            })],
            1,
        );
        assert!(numeric_ids.contains("\"book_id\":7000000000000000125,"));
        assert!(numeric_ids.contains("\"vid\":7000000000000000458,"));
        assert!(numeric_ids.contains("\"current_play_position\":1000,"));
        let deduped = history_upsert_payload(
            &[
                json!({"book_id": "7000000000000000123", "vid_index": 1}),
                json!({"book_id": "7000000000000000123", "vid_index": 2}),
            ],
            1,
        );
        assert_eq!(deduped.matches("\"book_id\":").count(), 1);
        assert_eq!(
            history_upsert_payload(&[json!({"book_id": "0"}), json!({"book_id": "000"})], 1),
            ""
        );
        assert_eq!(history_upsert_payload(&[], 1), "");
    }

    #[test]
    fn enrich_profile_from_app_replaces_placeholder_and_skips_real_nicknames() {
        let profile_requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let requests_state = profile_requests.clone();
        let mock = DynamicTransport::new(move |request| {
            let url = request.url.as_str();
            if url.contains("/passport/account/info/v2/") {
                return ok_json(json!({"code": 0, "data": {
                    "user_id_str": "42", "name": "用户2827905767718"
                }}));
            }
            if url.contains("/read_history/list/") {
                return ok_json(json!({"code": 0, "data": {"data_list": []}}));
            }
            if url.contains("/read_progress/list/") {
                return ok_json(json!({"code": 0, "data": {"video_data": []}}));
            }
            if url.contains("/reading/user/profile/get/v") {
                requests_state.lock().unwrap().push(request.url.clone());
                return ok_json(json!({"code": 0, "data": {
                    "user_info": {"user_id_str": "42", "screen_name": "红果官方昵称"}
                }}));
            }
            Err(TransportError::code(
                "UNEXPECTED",
                format!("Unexpected account request: {url}"),
            ))
        });
        let mut service = AccountService::with_transport(
            temp_path("enrich-profile"),
            Box::new(MemorySafeStorage),
            mock,
        );
        let signed_in = service.complete_web_login("sessionid=fixture").unwrap();
        assert_eq!(signed_in["account"]["nickname"], "用户2827905767718");
        let refreshed = service.history(true).unwrap();
        assert_eq!(refreshed["account"]["nickname"], "红果官方昵称");
        assert_eq!(
            service.session_store.load().unwrap().unwrap()["profile"]["nickname"],
            "红果官方昵称"
        );
        let requests = profile_requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].contains("api5-normal-lq.fqnovel.com"));
        assert!(requests[0].contains("target_user_id=42"));
        assert!(requests[0].contains("user_id=42"));

        let real_name_requests = Arc::new(Mutex::new(0u32));
        let real_state = real_name_requests.clone();
        let mock_real = DynamicTransport::new(move |request| {
            let url = request.url.as_str();
            if url.contains("/passport/account/info/v2/") {
                return ok_json(json!({"code": 0, "data": {
                    "user_id_str": "42", "name": "测试账号"
                }}));
            }
            if url.contains("/read_history/list/") {
                return ok_json(json!({"code": 0, "data": {"data_list": []}}));
            }
            if url.contains("/read_progress/list/") {
                return ok_json(json!({"code": 0, "data": {"video_data": []}}));
            }
            if url.contains("/reading/user/info/v1/") {
                return ok_json(json!({"code": 0, "data": {
                    "user_name": "测试账号",
                    "expand_avatar_url": "https://p3-reading.byteimg.com/avatar.jpg"
                }}));
            }
            if url.contains("/reading/user/profile/get/v") {
                *real_state.lock().unwrap() += 1;
                return ok_json(json!({"code": 0, "data": {}}));
            }
            Err(TransportError::code(
                "UNEXPECTED",
                format!("Unexpected account request: {url}"),
            ))
        });
        let mut real_service = AccountService::with_transport(
            temp_path("real-profile"),
            Box::new(MemorySafeStorage),
            mock_real,
        );
        real_service
            .complete_web_login("sessionid=fixture")
            .unwrap();
        let refreshed_real = real_service.history(true).unwrap();
        assert_eq!(refreshed_real["account"]["nickname"], "测试账号");
        assert_eq!(*real_name_requests.lock().unwrap(), 0);
    }

    #[test]
    fn upload_local_history_retries_only_history_update_with_single_fallback() {
        struct UploadState {
            progress_uploads: u32,
            history_updates: u32,
            history_bodies: Vec<String>,
            order: Vec<&'static str>,
        }
        let state = Arc::new(Mutex::new(UploadState {
            progress_uploads: 0,
            history_updates: 0,
            history_bodies: vec![],
            order: vec![],
        }));
        let mock_state = state.clone();
        let mock = DynamicTransport::new(move |request| {
            let url = request.url.as_str();
            if url.contains("/passport/account/info/v2/") {
                return ok_json(account_info_json());
            }
            if url.contains("/read_history/list/") {
                return ok_json(json!({"code": 0, "data": {"data_list": []}}));
            }
            if url.contains("/read_progress/list/") {
                return ok_json(json!({"code": 0, "data": {"video_data": []}}));
            }
            if url.contains("/read_progress/upload/") {
                let mut st = mock_state.lock().unwrap();
                st.progress_uploads += 1;
                st.order.push("progress");
                return ok_json(json!({"code": 0, "data": null}));
            }
            if url.contains("/read_history/update/") {
                let body =
                    String::from_utf8_lossy(request.body.as_deref().unwrap_or(&[])).to_string();
                let mut st = mock_state.lock().unwrap();
                st.history_updates += 1;
                st.order.push("history");
                st.history_bodies.push(body.clone());
                if st.history_updates == 1 || body.contains("7000000000000000022") {
                    return ok_json(json!({"code": 7, "data": null}));
                }
                return ok_json(json!({"code": 0, "data": null}));
            }
            Err(TransportError::code(
                "UNEXPECTED",
                format!("Unexpected account request: {url}"),
            ))
        });
        let mut service = AccountService::with_transport(
            temp_path("upload-split"),
            Box::new(MemorySafeStorage),
            mock,
        );
        service.set_clock(|| 1_700_000_005_000);
        service.complete_web_login("sessionid=fixture").unwrap();
        let result = service
            .upload_local_history(
                "42",
                &[
                    json!({"series_id": "7000000000000000021", "series_title": "剧一", "item_id": "7000000000000000121", "vid_index": 1, "currentTime": 10.0, "duration": 60.0, "total": 10, "updatedAt": 1_700_000_001_000i64}),
                    json!({"series_id": "7000000000000000022", "series_title": "剧二", "item_id": "7000000000000000122", "vid_index": 2, "currentTime": 20.0, "duration": 60.0, "total": 10, "updatedAt": 1_700_000_002_000i64}),
                ],
            )
            .unwrap();
        assert_eq!(result["success"], true);
        assert_eq!(result["uploaded"], 1);
        assert_eq!(result["failed"], 1);
        let st = state.lock().unwrap();
        assert_eq!(st.progress_uploads, 1);
        assert_eq!(st.history_updates, 3);
        assert_eq!(st.order.first().copied(), Some("progress"));
        assert!(st.order[1..].iter().all(|entry| *entry == "history"));
        assert!(st
            .history_bodies
            .iter()
            .all(|body| body.contains("\"is_delete\":false")));
        assert!(st.history_bodies[0].contains("7000000000000000021"));
        assert!(st.history_bodies[0].contains("7000000000000000022"));
    }

    #[test]
    fn extract_app_profile_scans_candidate_shapes_and_preserves_avatar() {
        let (name, avatar) = extract_app_profile(&json!({
            "code": 0,
            "data": {
                "ugc_user": {
                    "base_info": {
                        "user_name": "创作者乙",
                        "user_avatar": "https://p26.douyinpic.com/avatar.jpeg"
                    }
                }
            }
        }));
        assert_eq!(name, "创作者乙");
        assert_eq!(avatar, "https://p26.douyinpic.com/avatar.jpeg");

        let (name, avatar) = extract_app_profile(&json!({
            "code": 0,
            "data": {
                "user_info": {
                    "base_info": {
                        "screen_name": "信息昵称",
                        "expand_user_avatar": "https://p3-reading.byteimg.com/avatar.jpg"
                    }
                }
            }
        }));
        assert_eq!(name, "信息昵称");
        assert_eq!(avatar, "https://p3-reading.byteimg.com/avatar.jpg");

        let (name, avatar) = extract_app_profile(&json!({
            "code": 0,
            "data": {
                "profile": {
                    "user_name": "资料昵称",
                    "avatar_url": "https://p3-reading.byteimg.com/profile.jpg"
                }
            }
        }));
        assert_eq!(name, "资料昵称");
        assert_eq!(avatar, "https://p3-reading.byteimg.com/profile.jpg");

        let stored = parse_stored_profile(Some(&json!({
            "id": "42",
            "nickname": "保留昵称",
            "avatar": "https://p3-reading.byteimg.com/avatar.jpg"
        })))
        .unwrap();
        assert_eq!(
            stored["avatar"],
            "https://p3-reading.byteimg.com/avatar.jpg"
        );
    }

    #[test]
    fn enrich_profile_reads_user_info_first_and_falls_back_to_profile_get() {
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let state = requests.clone();
        let mock = DynamicTransport::new(move |request| {
            let url = request.url.as_str();
            state.lock().unwrap().push(url.to_string());
            if url.contains("/passport/account/info/v2/") {
                return ok_json(json!({"code": 0, "data": {
                    "user_id_str": "42", "name": "用户2827905767718"
                }}));
            }
            if url.contains("/read_history/list/") {
                return ok_json(json!({"code": 0, "data": {"data_list": []}}));
            }
            if url.contains("/read_progress/list/") {
                return ok_json(json!({"code": 0, "data": {"video_data": []}}));
            }
            if url.contains("/reading/user/info/v1/") {
                return ok_json(json!({"code": 0, "data": {
                    "user_name": "用户名93742968",
                    "expand_avatar_url": "https://p3-reading.byteimg.com/img/tos-cn-i-0000/avatar~tplv-obj.image"
                }}));
            }
            if url.contains("/reading/user/profile/get/v") {
                return Err(TransportError::code(
                    "UNEXPECTED",
                    "profile fallback should not run",
                ));
            }
            Err(TransportError::code(
                "UNEXPECTED",
                format!("Unexpected account request: {url}"),
            ))
        });
        let mut service = AccountService::with_transport(
            temp_path("enrich-info"),
            Box::new(MemorySafeStorage),
            mock,
        );
        let events = Arc::new(Mutex::new(Vec::<Value>::new()));
        let event_state = events.clone();
        service.set_on_profile_updated(move |profile| {
            event_state.lock().unwrap().push(profile.clone());
        });
        service.complete_web_login("sessionid=fixture").unwrap();
        let refreshed = service.history(true).unwrap();
        assert_eq!(refreshed["account"]["nickname"], "用户名93742968");
        assert_eq!(
            refreshed["account"]["avatar"],
            "https://p3-reading.byteimg.com/img/tos-cn-i-0000/avatar~tplv-obj.image"
        );
        assert_eq!(events.lock().unwrap().len(), 1);
        assert_eq!(events.lock().unwrap()[0]["nickname"], "用户名93742968");
        let recorded = requests.lock().unwrap().clone();
        assert!(recorded
            .iter()
            .any(|url| url.contains("api5-normal-lq.fqnovel.com")
                && url.contains("/reading/user/info/v1/")));
        assert!(!recorded
            .iter()
            .any(|url| url.contains("/reading/user/profile/get/v")));

        let fallback_requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let fallback_state = fallback_requests.clone();
        let mock_fallback = DynamicTransport::new(move |request| {
            let url = request.url.as_str();
            fallback_state.lock().unwrap().push(url.to_string());
            if url.contains("/passport/account/info/v2/") {
                return ok_json(json!({"code": 0, "data": {
                    "user_id_str": "42", "name": "用户2827905767718"
                }}));
            }
            if url.contains("/read_history/list/") {
                return ok_json(json!({"code": 0, "data": {"data_list": []}}));
            }
            if url.contains("/read_progress/list/") {
                return ok_json(json!({"code": 0, "data": {"video_data": []}}));
            }
            if url.contains("/reading/user/info/v1/") {
                return ok_json(json!({"code": 0, "data": {}}));
            }
            if url.contains("/reading/user/profile/get/v") {
                return ok_json(json!({"code": 0, "data": {
                    "ugc_user": {
                        "user_id": "42",
                        "base_info": {
                            "user_name": "用户名93742968",
                            "user_avatar": "https://p26.douyinpic.com/aweme/avatar.jpeg"
                        }
                    }
                }}));
            }
            Err(TransportError::code(
                "UNEXPECTED",
                format!("Unexpected account request: {url}"),
            ))
        });
        let mut fallback = AccountService::with_transport(
            temp_path("enrich-fallback"),
            Box::new(MemorySafeStorage),
            mock_fallback,
        );
        fallback.complete_web_login("sessionid=fixture").unwrap();
        let refreshed = fallback.history(true).unwrap();
        assert_eq!(refreshed["account"]["nickname"], "用户名93742968");
        assert_eq!(
            refreshed["account"]["avatar"],
            "https://p26.douyinpic.com/aweme/avatar.jpeg"
        );
        let recorded = fallback_requests.lock().unwrap().clone();
        let info_index = recorded
            .iter()
            .position(|url| url.contains("/reading/user/info/v1/"))
            .unwrap();
        let profile_index = recorded
            .iter()
            .position(|url| url.contains("/reading/user/profile/get/v"))
            .unwrap();
        assert!(profile_index > info_index);
    }

    #[test]
    fn upload_local_history_backfills_missing_history_with_equal_progress_timestamp() {
        struct State {
            progress_uploads: u32,
            history_bodies: Vec<String>,
        }
        let state = Arc::new(Mutex::new(State {
            progress_uploads: 0,
            history_bodies: vec![],
        }));
        let state_ref = state.clone();
        let mock = DynamicTransport::new(move |request| {
            let url = request.url.as_str();
            if url.contains("/passport/account/info/v2/") {
                return ok_json(account_info_json());
            }
            if url.contains("/read_history/list/") {
                return ok_json(json!({"code": 0, "data": {"data_list": []}}));
            }
            if url.contains("/read_progress/list/") {
                return ok_json(json!({"code": 0, "data": {"video_data": [{
                    "series_id": "7000000000000000033",
                    "vid": "7000000000000000133",
                    "vid_index": 3,
                    "current_play_time": 12000,
                    "current_total_time": 60000,
                    "last_watch_time": 1700000003
                }]}}));
            }
            if url.contains("/read_progress/upload/") {
                state_ref.lock().unwrap().progress_uploads += 1;
                return ok_json(json!({"code": 0, "data": null}));
            }
            if url.contains("/read_history/update/") {
                let body =
                    String::from_utf8_lossy(request.body.as_deref().unwrap_or(&[])).to_string();
                state_ref.lock().unwrap().history_bodies.push(body);
                return ok_json(json!({"code": 0, "data": null}));
            }
            Err(TransportError::code(
                "UNEXPECTED",
                format!("Unexpected account request: {url}"),
            ))
        });
        let mut service = AccountService::with_transport(
            temp_path("backfill-equal-progress"),
            Box::new(MemorySafeStorage),
            mock,
        );
        service.set_clock(|| 1_700_000_009_000);
        service.complete_web_login("sessionid=fixture").unwrap();
        let result = service
            .upload_local_history(
                "42",
                &[json!({
                    "series_id": "7000000000000000033",
                    "series_title": "仅存进度剧",
                    "item_id": "7000000000000000133",
                    "vid_index": 3,
                    "currentTime": 12.0,
                    "duration": 60.0,
                    "total": 20,
                    "updatedAt": 1_700_000_003_000i64
                })],
            )
            .unwrap();
        assert_eq!(result["uploaded"], 1);
        assert_eq!(result["skipped"], 0);
        let st = state.lock().unwrap();
        assert_eq!(st.progress_uploads, 0);
        assert_eq!(st.history_bodies.len(), 1);
        assert!(st.history_bodies[0].contains("\"book_id\":7000000000000000033"));
        assert!(st.history_bodies[0].contains("\"is_delete\":false,\"use_soft_delete\":false"));
        assert!(st.history_bodies[0].contains("\"read_timestamp_ms\":1700000009000"));
    }

    #[test]
    fn restore_preserves_enriched_nickname_and_avatar_when_verify_returns_placeholder() {
        let path = temp_path("restore-preserve");
        let mock = DynamicTransport::new(|request| {
            let url = request.url.as_str();
            if url.contains("/passport/account/info/v2/") {
                return ok_json(json!({"code": 0, "data": {
                    "user_id_str": "42", "name": "用户2827905767718"
                }}));
            }
            if url.contains("/reading/user/info/v1/") {
                return ok_json(json!({"code": 0, "data": {
                    "user_name": "用户名93742968",
                    "avatar_url": "https://p3-reading.byteimg.com/avatar.jpg"
                }}));
            }
            if url.contains("/read_history/list/") {
                return ok_json(json!({"code": 0, "data": {"data_list": []}}));
            }
            if url.contains("/read_progress/list/") {
                return ok_json(json!({"code": 0, "data": {"video_data": []}}));
            }
            Err(TransportError::code(
                "UNEXPECTED",
                format!("Unexpected account request: {url}"),
            ))
        });
        let mut service = AccountService::with_transport(&path, Box::new(MemorySafeStorage), mock);
        let events = Arc::new(Mutex::new(0u32));
        let event_state = events.clone();
        service.set_on_profile_updated(move |_| *event_state.lock().unwrap() += 1);
        service
            .session_store
            .save(&json!({
                "cookie": "sessionid=fixture",
                "profile": {
                    "id": "42",
                    "nickname": "用户名93742968",
                    "avatar": "https://p3-reading.byteimg.com/avatar.jpg"
                }
            }))
            .unwrap();
        let status = service.status();
        assert_eq!(status["signedIn"], true);
        assert_eq!(status["account"]["nickname"], "用户名93742968");
        assert_eq!(
            status["account"]["avatar"],
            "https://p3-reading.byteimg.com/avatar.jpg"
        );
        assert_eq!(*events.lock().unwrap(), 0);
    }
}
