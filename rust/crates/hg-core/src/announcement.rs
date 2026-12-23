//! Remote announcement service compatible with `src/native/app-announcements.js`.

use chrono::{Local, TimeZone};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

pub const NORMAL_URL: &str =
    "https://raw.githubusercontent.com/jackotom/hongguo-drama/main/announcements/normal.json";
pub const EMERGENCY_URL: &str =
    "https://raw.githubusercontent.com/jackotom/hongguo-drama/main/announcements/emergency.json";
pub const EMERGENCY_INTERVAL_MS: i64 = 5 * 60 * 1000;
pub const MAX_RESPONSE_BYTES: usize = 32 * 1024;

fn id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$").unwrap())
}

pub fn valid_id(value: Option<&str>) -> bool {
    value.map(|v| id_re().is_match(v)).unwrap_or(false)
}

fn valid_text(value: Option<&str>, limit: usize, multiline: bool) -> bool {
    let Some(value) = value else {
        return false;
    };
    if value.encode_utf16().count() > limit || value.trim().is_empty() {
        return false;
    }
    for ch in value.chars() {
        let code = ch as u32;
        if matches!(ch, '<' | '>' | '\u{7f}')
            || (code <= 0x1f && !matches!(code, 0x09 | 0x0a | 0x0d))
        {
            return false;
        }
        if !multiline && matches!(ch, '\r' | '\n' | '\t') {
            return false;
        }
    }
    true
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announcement {
    pub id: String,
    pub title: String,
    pub body: String,
    pub urgent: bool,
}

impl Announcement {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "title": self.title,
            "body": self.body,
            "urgent": self.urgent,
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct RawResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub data: String,
}

#[derive(Debug, Clone)]
pub struct AnnouncementRequestOptions {
    pub timeout: u64,
    pub max_redirects: u8,
    pub max_content_length: usize,
    pub response_type: &'static str,
    pub accept: &'static str,
    pub user_agent: &'static str,
}

impl Default for AnnouncementRequestOptions {
    fn default() -> Self {
        Self {
            timeout: 6000,
            max_redirects: 0,
            max_content_length: MAX_RESPONSE_BYTES,
            response_type: "text",
            accept: "application/json",
            user_agent: "Hongguo-Drama-Announcements",
        }
    }
}

pub fn parse_announcement(response: &RawResponse, urgent: bool) -> Option<Announcement> {
    if response.status != 200 || response.data.len() > MAX_RESPONSE_BYTES {
        return None;
    }
    let content_type = response
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.as_str())
        .unwrap_or("");
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if mime != "application/json" && mime != "text/plain" {
        return None;
    }
    let data: Value = serde_json::from_str(&response.data).ok()?;
    let obj = data.as_object()?;
    if obj.len() != 4 || obj.get("active").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let id = obj.get("id").and_then(Value::as_str)?;
    let title = obj.get("title").and_then(Value::as_str)?;
    let body = obj.get("body").and_then(Value::as_str)?;
    if !valid_id(Some(id))
        || !valid_text(Some(title), 120, false)
        || !valid_text(Some(body), 4000, true)
    {
        return None;
    }
    Some(Announcement {
        id: id.to_string(),
        title: title.trim().to_string(),
        body: body.trim().to_string(),
        urgent,
    })
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub type AnnouncementRequestFn =
    dyn Fn(&str, &AnnouncementRequestOptions) -> Result<RawResponse, String>;

pub struct AnnouncementService {
    version: String,
    now: Box<dyn Fn() -> i64>,
    enabled: Box<dyn Fn() -> bool>,
    request: Box<AnnouncementRequestFn>,
    get_state: Box<dyn Fn() -> Value>,
    save_state: Box<dyn Fn(&Value) -> Result<(), String>>,
    normal_request: Option<Option<Announcement>>,
    last_emergency_attempt: Option<i64>,
    latest_emergency: Option<Announcement>,
    normal_generation: u64,
    emergency_generation: u64,
    seen_urgent_ids: Option<Vec<String>>,
    received_urgent_ids: Vec<String>,
}

impl AnnouncementService {
    pub fn new(
        store_version: &str,
        request: Box<AnnouncementRequestFn>,
        get_state: Box<dyn Fn() -> Value>,
        save_state: Box<dyn Fn(&Value) -> Result<(), String>>,
        now: Option<Box<dyn Fn() -> i64>>,
        enabled: Option<Box<dyn Fn() -> bool>>,
    ) -> Self {
        Self {
            version: store_version.to_string(),
            now: now.unwrap_or_else(|| Box::new(now_ms)),
            enabled: enabled.unwrap_or_else(|| Box::new(|| true)),
            request,
            get_state,
            save_state,
            normal_request: None,
            last_emergency_attempt: None,
            latest_emergency: None,
            normal_generation: 0,
            emergency_generation: 0,
            seen_urgent_ids: None,
            received_urgent_ids: Vec::new(),
        }
    }

    fn state(&self) -> Value {
        (self.get_state)()
    }

    pub fn get_announcement_preferences(&self) -> Value {
        let state = self.state();
        let preferences = state.get("preferences");
        let flag = |key: &str| {
            preferences
                .and_then(|p| p.get(key))
                .and_then(Value::as_bool)
                .unwrap_or(true)
        };
        json!({
            "normalEnabled": flag("normalEnabled"),
            "emergencyEnabled": flag("emergencyEnabled"),
        })
    }

    fn normal_enabled(&self) -> bool {
        self.get_announcement_preferences()["normalEnabled"] == true
    }

    fn emergency_enabled(&self) -> bool {
        self.get_announcement_preferences()["emergencyEnabled"] == true
    }

    fn seen_ids(&mut self) -> Vec<String> {
        if self.seen_urgent_ids.is_none() {
            let state = self.state();
            let ids = state
                .get("seenUrgentIds")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| {
                            item.as_str()
                                .filter(|id| valid_id(Some(id)))
                                .map(ToString::to_string)
                        })
                        .collect()
                })
                .unwrap_or_default();
            self.seen_urgent_ids = Some(ids);
        }
        self.seen_urgent_ids.clone().unwrap_or_default()
    }

    fn local_day(&self) -> String {
        let ms = (self.now)();
        Local
            .timestamp_millis_opt(ms)
            .single()
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_default()
    }

    fn normal_suppressed(&self) -> bool {
        let state = self.state();
        let Some(suppression) = state.get("normalSuppression") else {
            return false;
        };
        let mode = suppression
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("");
        let version = suppression
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("");
        version == self.version
            && (mode == "version"
                || (mode == "day"
                    && suppression.get("day").and_then(Value::as_str) == Some(&self.local_day())))
    }

    fn fetch_announcement(&self, urgent: bool) -> Option<Announcement> {
        let url = if urgent { EMERGENCY_URL } else { NORMAL_URL };
        let options = AnnouncementRequestOptions::default();
        let response = (self.request)(url, &options).ok()?;
        parse_announcement(&response, urgent)
    }

    fn check_emergency(&mut self) -> Option<Announcement> {
        let now = (self.now)();
        if let Some(last) = self.last_emergency_attempt {
            if now - last < EMERGENCY_INTERVAL_MS {
                return self.latest_emergency.clone();
            }
        }
        self.last_emergency_attempt = Some(now);
        let generation = self.emergency_generation;
        let announcement = self.fetch_announcement(true);
        let accepted = if generation == self.emergency_generation
            && (self.enabled)()
            && self.emergency_enabled()
        {
            announcement
        } else {
            None
        };
        self.latest_emergency = accepted.clone();
        accepted
    }

    pub fn check_announcements(&mut self, urgent_only: Option<bool>) -> Value {
        if !(self.enabled)() {
            return json!({"announcement": null});
        }
        let emergency_pref = self.emergency_enabled();
        let normal_epoch = self.normal_generation;
        let emergency_epoch = self.emergency_generation;

        let mut normal_result: Option<Announcement> = None;
        if urgent_only != Some(true) && self.normal_enabled() && !self.normal_suppressed() {
            if self.normal_request.is_none() {
                let fetched = self.fetch_announcement(false);
                let value = if normal_epoch == self.normal_generation {
                    fetched
                } else {
                    None
                };
                self.normal_request = Some(value);
            }
            normal_result = self.normal_request.clone().flatten();
        }

        let emergency = if emergency_pref {
            self.check_emergency()
        } else {
            None
        };
        if !(self.enabled)() {
            return json!({"announcement": null});
        }
        if let Some(emergency) = emergency {
            if emergency_epoch == self.emergency_generation
                && self.emergency_enabled()
                && !self.seen_ids().contains(&emergency.id)
            {
                if !self.received_urgent_ids.contains(&emergency.id) {
                    self.received_urgent_ids.push(emergency.id.clone());
                }
                return json!({"announcement": emergency.to_json()});
            }
        }
        let accepted = if (self.enabled)()
            && normal_epoch == self.normal_generation
            && self.normal_enabled()
            && !self.normal_suppressed()
        {
            normal_result
        } else {
            None
        };
        match accepted {
            Some(announcement) => json!({"announcement": announcement.to_json()}),
            None => json!({"announcement": null}),
        }
    }

    pub fn check_announcements_options(&mut self, options: Option<&Value>) -> Value {
        let Some(options) = options else {
            return self.check_announcements(None);
        };
        let Some(obj) = options.as_object() else {
            return json!({"announcement": null});
        };
        match obj.get("urgentOnly") {
            None => self.check_announcements(None),
            Some(Value::Bool(urgent_only)) => self.check_announcements(Some(*urgent_only)),
            Some(_) => json!({"announcement": null}),
        }
    }

    pub fn get_current_announcement(&mut self) -> Value {
        let unavailable = json!({
            "announcement": null,
            "error": "当前环境无法读取公告，请退出预览模式或修复代理设置后重试。"
        });
        if !(self.enabled)() {
            return unavailable;
        }
        let emergency = self.fetch_announcement(true);
        let normal = self.fetch_announcement(false);
        if !(self.enabled)() {
            return unavailable;
        }
        let announcement = emergency.or(normal);
        let Some(announcement) = announcement else {
            return json!({
                "announcement": null,
                "error": "当前暂无可查看的公告，或暂时无法读取，请稍后重试。"
            });
        };
        if announcement.urgent && !self.received_urgent_ids.contains(&announcement.id) {
            self.received_urgent_ids.push(announcement.id.clone());
        }
        json!({"announcement": announcement.to_json()})
    }

    pub fn acknowledge_announcement(&mut self, payload_id: Option<&str>) -> Value {
        let Some(id) = payload_id.filter(|id| valid_id(Some(id))) else {
            return json!({"success": false, "error": "公告无效或尚未展示。"});
        };
        if !self.received_urgent_ids.iter().any(|item| item == id) {
            return json!({"success": false, "error": "公告无效或尚未展示。"});
        }
        let mut seen = self.seen_ids();
        if !seen.iter().any(|item| item == id) {
            seen.push(id.to_string());
        }
        self.seen_urgent_ids = Some(seen.clone());
        let result = (self.save_state)(&json!({"seenUrgentIds": seen}));
        match result {
            Ok(()) => json!({"success": true}),
            Err(_) => {
                json!({"success": false, "error": "公告已在本次运行中记为已读，但未能保存；重启后可能再次显示。"})
            }
        }
    }

    pub fn dismiss_announcement(&self, payload: &Value) -> Value {
        let mode = payload.get("mode").and_then(Value::as_str);
        if !matches!(mode, Some("day") | Some("version")) {
            return json!({"success": false, "error": "公告免提醒方式无效。"});
        }
        let suppression = json!({
            "mode": mode.unwrap(),
            "version": self.version,
            "day": self.local_day(),
        });
        match (self.save_state)(&json!({"normalSuppression": suppression})) {
            Ok(()) => json!({"success": true}),
            Err(_) => {
                json!({"success": false, "error": "普通公告免提醒设置保存失败，请检查磁盘空间或目录权限后重试。"})
            }
        }
    }

    pub fn set_announcement_preferences(&mut self, patch: &Value) -> Value {
        let Some(obj) = patch.as_object() else {
            return json!({"success": false, "error": "公告开关设置无效。"});
        };
        let valid = obj.iter().all(|(key, value)| {
            matches!(key.as_str(), "normalEnabled" | "emergencyEnabled") && value.is_boolean()
        });
        if !valid {
            return json!({"success": false, "error": "公告开关设置无效。"});
        }
        let previous = self.get_announcement_preferences();
        let mut preferences = previous.as_object().cloned().unwrap_or_default();
        for (key, value) in obj {
            preferences.insert(key.clone(), value.clone());
        }
        let preferences_value = Value::Object(preferences.clone());
        if let Err(_) = (self.save_state)(&json!({"preferences": preferences_value})) {
            return json!({"success": false, "error": "公告开关保存失败，请检查磁盘空间或目录权限后重试。"});
        }
        let normal_enabled = preferences
            .get("normalEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let emergency_enabled = preferences
            .get("emergencyEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let prev_normal = previous["normalEnabled"].as_bool().unwrap_or(true);
        let prev_emergency = previous["emergencyEnabled"].as_bool().unwrap_or(true);
        if normal_enabled != prev_normal {
            self.normal_generation += 1;
        }
        if emergency_enabled != prev_emergency {
            self.emergency_generation += 1;
            self.latest_emergency = None;
        }
        json!({"success": true, "preferences": Value::Object(preferences)})
    }
}

// Keep Map import used for JSON construction in future additions.
#[allow(dead_code)]
fn empty_map() -> Map<String, Value> {
    Map::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn response(data: Value) -> RawResponse {
        let mut headers = HashMap::new();
        headers.insert(
            "content-type".to_string(),
            "text/plain; charset=utf-8".to_string(),
        );
        RawResponse {
            status: 200,
            headers,
            data: data.to_string(),
        }
    }

    fn notice(id: &str, active: bool) -> Value {
        json!({"id": id, "title": "播放提示", "body": "平台接口、设备校验或网络可能影响播放。", "active": active})
    }

    struct Fixture {
        service: AnnouncementService,
        state: Rc<RefCell<Value>>,
        calls: Rc<RefCell<Vec<String>>>,
        clock: Rc<RefCell<i64>>,
        normal: Rc<RefCell<Result<RawResponse, String>>>,
        emergency: Rc<RefCell<Result<RawResponse, String>>>,
        enabled: Rc<RefCell<bool>>,
        // Keep shared handles to rebuild services with another version.
        handles: Rc<FixtureHandles>,
    }

    struct FixtureHandles {
        state: Rc<RefCell<Value>>,
        calls: Rc<RefCell<Vec<String>>>,
        clock: Rc<RefCell<i64>>,
        normal: Rc<RefCell<Result<RawResponse, String>>>,
        emergency: Rc<RefCell<Result<RawResponse, String>>>,
        enabled: Rc<RefCell<bool>>,
    }

    fn build_service(version: &str, handles: Rc<FixtureHandles>) -> AnnouncementService {
        let state_for_get = handles.state.clone();
        let state_for_save = handles.state.clone();
        let calls = handles.calls.clone();
        let normal = handles.normal.clone();
        let emergency = handles.emergency.clone();
        let clock = handles.clock.clone();
        let enabled = handles.enabled.clone();
        AnnouncementService::new(
            version,
            Box::new(move |url, _options| {
                calls.borrow_mut().push(url.to_string());
                let result = if url == NORMAL_URL {
                    normal.borrow().clone()
                } else {
                    emergency.borrow().clone()
                };
                result
            }),
            Box::new(move || state_for_get.borrow().clone()),
            Box::new(move |patch| {
                let mut state = state_for_save.borrow_mut();
                if let (Some(target), Some(patch_obj)) = (state.as_object_mut(), patch.as_object())
                {
                    for (key, value) in patch_obj {
                        target.insert(key.clone(), value.clone());
                    }
                }
                Ok(())
            }),
            Some(Box::new(move || *clock.borrow())),
            Some(Box::new(move || *enabled.borrow())),
        )
    }

    fn fixture() -> Fixture {
        let handles = Rc::new(FixtureHandles {
            state: Rc::new(RefCell::new(json!({}))),
            calls: Rc::new(RefCell::new(Vec::new())),
            clock: Rc::new(RefCell::new(1_800_000_000_000)),
            normal: Rc::new(RefCell::new(Ok(response(notice("normal-1", true))))),
            emergency: Rc::new(RefCell::new(Ok(response(notice("emergency-1", false))))),
            enabled: Rc::new(RefCell::new(true)),
        });
        Fixture {
            service: build_service("3.9.0", handles.clone()),
            state: handles.state.clone(),
            calls: handles.calls.clone(),
            clock: handles.clock.clone(),
            normal: handles.normal.clone(),
            emergency: handles.emergency.clone(),
            enabled: handles.enabled.clone(),
            handles,
        }
    }

    #[test]
    fn normal_fetched_once_and_urgent_polling_skips_normal() {
        let mut f = fixture();
        assert_eq!(
            f.service.check_announcements(Some(true))["announcement"],
            Value::Null
        );
        assert_eq!(*f.calls.borrow(), vec![EMERGENCY_URL]);
        let result = f.service.check_announcements(Some(false));
        assert_eq!(result["announcement"]["id"], "normal-1");
        assert_eq!(result["announcement"]["urgent"], false);
        f.service.check_announcements(Some(false));
        *f.clock.borrow_mut() += 300_000;
        f.service.check_announcements(Some(true));
        assert_eq!(
            f.calls.borrow().iter().filter(|u| *u == NORMAL_URL).count(),
            1
        );
        assert_eq!(
            f.calls
                .borrow()
                .iter()
                .filter(|u| *u == EMERGENCY_URL)
                .count(),
            2
        );
    }

    #[test]
    fn day_and_version_suppression_follow_local_day_and_upgrade() {
        let mut f = fixture();
        assert_eq!(
            f.service.dismiss_announcement(&json!({"mode": "day"}))["success"],
            true
        );
        let mut upgraded = build_service("3.9.0", f.handles.clone());
        assert_eq!(
            upgraded.check_announcements(Some(false))["announcement"],
            Value::Null
        );
        assert!(!f.calls.borrow().contains(&NORMAL_URL.to_string()));
        *f.clock.borrow_mut() += 24 * 60 * 60 * 1000 * 2;
        upgraded = build_service("3.9.0", f.handles.clone());
        assert_eq!(
            upgraded.check_announcements(Some(false))["announcement"]["id"],
            "normal-1"
        );

        let mut version_f = fixture();
        version_f
            .service
            .dismiss_announcement(&json!({"mode": "version"}));
        let mut same = build_service("3.9.0", version_f.handles.clone());
        assert_eq!(
            same.check_announcements(Some(false))["announcement"],
            Value::Null
        );
        let mut newer = build_service("4.0.0", version_f.handles.clone());
        assert_eq!(
            newer.check_announcements(Some(false))["announcement"]["id"],
            "normal-1"
        );
    }

    #[test]
    fn unread_emergency_wins_and_acknowledgement_persists_seen_ids() {
        let mut f = fixture();
        *f.emergency.borrow_mut() = Ok(response(notice("emergency-1", true)));
        let result = f.service.check_announcements(Some(false));
        assert_eq!(result["announcement"]["urgent"], true);
        assert_eq!(*f.state.borrow(), json!({}));
        f.service.dismiss_announcement(&json!({"mode": "version"}));
        assert_eq!(
            f.service.check_announcements(Some(true))["announcement"]["id"],
            "emergency-1"
        );
        assert_eq!(
            f.service.acknowledge_announcement(Some("not-delivered"))["success"],
            false
        );
        assert_eq!(
            f.service.acknowledge_announcement(Some("normal-1"))["success"],
            false
        );
        assert_eq!(
            f.service.acknowledge_announcement(Some("emergency-1"))["success"],
            true
        );
        assert_eq!(f.state.borrow()["seenUrgentIds"], json!(["emergency-1"]));
        *f.clock.borrow_mut() += 86_400_000;
        let mut next = build_service("4.0.0", f.handles.clone());
        *f.emergency.borrow_mut() = Ok(response(notice("emergency-2", true)));
        assert_eq!(
            next.check_announcements(Some(true))["announcement"]["id"],
            "emergency-2"
        );
    }

    #[test]
    fn options_validation_empty_patch_and_utf16_limit() {
        let mut f = fixture();
        assert_eq!(
            f.service.check_announcements_options(None)["announcement"]["id"],
            "normal-1"
        );
        assert_eq!(
            f.service
                .check_announcements_options(Some(&json!({"urgentOnly": "yes"})))["announcement"],
            Value::Null
        );
        assert_eq!(
            f.service.check_announcements_options(Some(&json!(["bad"])))["announcement"],
            Value::Null
        );
        let before = f.service.get_announcement_preferences();
        let result = f.service.set_announcement_preferences(&json!({}));
        assert_eq!(result["success"], true);
        assert_eq!(result["preferences"], before);
        // 60 astral characters = 120 UTF-16 units, accepted at the 120 title limit;
        // 61 astral characters exceed it even though they are only 61 Unicode scalars.
        let mut notice_ok = notice("astral-ok", true);
        notice_ok["title"] = json!("😀".repeat(60));
        assert!(parse_announcement(&response(notice_ok), false).is_some());
        let mut notice_too_long = notice("astral-long", true);
        notice_too_long["title"] = json!("😀".repeat(61));
        assert!(parse_announcement(&response(notice_too_long), false).is_none());
    }

    #[test]
    fn validates_schema_and_preferences_and_disabled_mode() {
        let invalid = [
            json!(null),
            json!([]),
            json!({"id": "a", "title": "t", "body": "b", "active": "true"}),
            json!({"id": "", "title": "t", "body": "b", "active": true}),
            json!({"id": "a".repeat(129), "title": "t", "body": "b", "active": true}),
            json!({"id": "a", "title": "x".repeat(121), "body": "b", "active": true}),
            json!({"id": "a", "title": "   ", "body": "b", "active": true}),
            json!({"id": "a", "title": "a\nb", "body": "b", "active": true}),
            json!({"id": "a", "title": "t", "body": "bad\u{0000}text", "active": true}),
            json!({"id": "a", "title": "t", "body": "<script>", "active": true}),
            json!({"id": "a", "title": "t", "body": "b", "active": true, "url": "https://x"}),
            notice("inactive", false),
        ];
        for payload in invalid {
            let mut f = fixture();
            *f.normal.borrow_mut() = Ok(response(payload.clone()));
            *f.emergency.borrow_mut() = Ok(response(payload.clone()));
            assert_eq!(
                f.service.check_announcements(Some(false))["announcement"],
                Value::Null
            );
        }
        let mut f = fixture();
        assert_eq!(
            f.service.get_announcement_preferences(),
            json!({"normalEnabled": true, "emergencyEnabled": true})
        );
        let result = f.service.set_announcement_preferences(
            &json!({"normalEnabled": false, "emergencyEnabled": false}),
        );
        assert_eq!(result["success"], true);
        let upgraded = build_service("4.0.0", f.handles.clone());
        assert_eq!(
            upgraded.get_announcement_preferences()["normalEnabled"],
            false
        );
        *f.enabled.borrow_mut() = false;
        let mut disabled = build_service("4.0.0", f.handles.clone());
        assert_eq!(
            disabled.check_announcements(Some(false))["announcement"],
            Value::Null
        );
        assert!(f.calls.borrow().is_empty());
    }
}
