//! Remote announcement service with concurrent in-flight request sharing and
//! real HTTP transport compatible with `src/native/app-announcements.js`.

pub use hg_core::announcement::*;

use chrono::{Local, TimeZone};
use serde_json::{json, Value};
use std::sync::{Arc, Condvar, Mutex};

pub trait AnnouncementTransport: Send + Sync {
    fn request(
        &self,
        url: &str,
        options: &AnnouncementRequestOptions,
    ) -> Result<RawResponse, String>;
}

/// Real transport using the hg-net blocking HTTP client. Redirects are never
/// followed (`maxRedirects: 0`), responses are bounded to 32 KiB and the
/// request timeout is 6 seconds.
pub struct NetAnnouncementTransport {
    pub proxy: hg_net::http::ProxyMode,
}

impl AnnouncementTransport for NetAnnouncementTransport {
    fn request(
        &self,
        url: &str,
        options: &AnnouncementRequestOptions,
    ) -> Result<RawResponse, String> {
        let mut request = hg_net::http::HttpRequest::get(url);
        request.timeout_ms = options.timeout;
        request.max_redirects = options.max_redirects as usize;
        request.max_bytes = options.max_content_length;
        request
            .headers
            .insert("Accept".to_string(), options.accept.to_string());
        request
            .headers
            .insert("User-Agent".to_string(), options.user_agent.to_string());
        let response = hg_net::http::request(&self.proxy, &request)?;
        let data = response.text();
        Ok(RawResponse {
            status: response.status,
            headers: response.headers,
            data,
        })
    }
}

enum NormalSlot {
    Empty,
    InFlight,
    Done(Option<Announcement>),
}

struct AnnState {
    seen_urgent_ids: Option<Vec<String>>,
    received_urgent_ids: Vec<String>,
    normal_generation: u64,
    emergency_generation: u64,
    last_emergency_attempt: Option<i64>,
    latest_emergency: Option<Announcement>,
    normal_slot: NormalSlot,
    emergency_in_flight: bool,
    emergency_last_result: Option<Announcement>,
    manual_in_flight: bool,
    manual_last_result: Option<Value>,
}

struct AnnShared {
    version: String,
    transport: Arc<dyn AnnouncementTransport>,
    get_state: Box<dyn Fn() -> Value + Send + Sync>,
    save_state: Box<dyn Fn(&Value) -> Result<(), String> + Send + Sync>,
    now: Box<dyn Fn() -> i64 + Send + Sync>,
    enabled: Box<dyn Fn() -> bool + Send + Sync>,
    state: Mutex<AnnState>,
    cvar: Condvar,
}

#[derive(Clone)]
pub struct SharedAnnouncementService {
    shared: Arc<AnnShared>,
}

fn system_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn preferences_from_state(state: &Value) -> (bool, bool) {
    let preferences = state.get("preferences");
    let flag = |key: &str| {
        preferences
            .and_then(|value| value.get(key))
            .and_then(Value::as_bool)
            .unwrap_or(true)
    };
    (flag("normalEnabled"), flag("emergencyEnabled"))
}

fn local_day(now_ms: i64) -> String {
    Local
        .timestamp_millis_opt(now_ms)
        .single()
        .map(|date| date.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

impl SharedAnnouncementService {
    pub fn new(
        version: &str,
        transport: Arc<dyn AnnouncementTransport>,
        get_state: Box<dyn Fn() -> Value + Send + Sync>,
        save_state: Box<dyn Fn(&Value) -> Result<(), String> + Send + Sync>,
        now: Option<Box<dyn Fn() -> i64 + Send + Sync>>,
        enabled: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    ) -> Self {
        Self {
            shared: Arc::new(AnnShared {
                version: version.to_string(),
                transport,
                get_state,
                save_state,
                now: now.unwrap_or_else(|| Box::new(system_now_ms)),
                enabled: enabled.unwrap_or_else(|| Box::new(|| true)),
                state: Mutex::new(AnnState {
                    seen_urgent_ids: None,
                    received_urgent_ids: Vec::new(),
                    normal_generation: 0,
                    emergency_generation: 0,
                    last_emergency_attempt: None,
                    latest_emergency: None,
                    normal_slot: NormalSlot::Empty,
                    emergency_in_flight: false,
                    emergency_last_result: None,
                    manual_in_flight: false,
                    manual_last_result: None,
                }),
                cvar: Condvar::new(),
            }),
        }
    }

    fn store_state(&self) -> Value {
        (self.shared.get_state)()
    }

    fn is_enabled(&self) -> bool {
        (self.shared.enabled)()
    }

    fn now_ms(&self) -> i64 {
        (self.shared.now)()
    }

    pub fn get_announcement_preferences(&self) -> Value {
        let state = self.store_state();
        let (normal, emergency) = preferences_from_state(&state);
        json!({"normalEnabled": normal, "emergencyEnabled": emergency})
    }

    fn normal_suppressed(&self) -> bool {
        let state = self.store_state();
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
        version == self.shared.version
            && (mode == "version"
                || (mode == "day"
                    && suppression.get("day").and_then(Value::as_str)
                        == Some(local_day(self.now_ms()).as_str())))
    }

    fn fetch_announcement(&self, urgent: bool) -> Option<Announcement> {
        let url = if urgent { EMERGENCY_URL } else { NORMAL_URL };
        let options = AnnouncementRequestOptions::default();
        let response = (self.shared.transport).request(url, &options).ok()?;
        parse_announcement(&response, urgent)
    }

    fn load_seen_ids(state: &mut AnnState, stored: &Value) -> Vec<String> {
        if let Some(existing) = &state.seen_urgent_ids {
            return existing.clone();
        }
        let mut seen: Vec<String> = Vec::new();
        if let Some(items) = stored.get("seenUrgentIds").and_then(Value::as_array) {
            for item in items {
                if let Some(id) = item.as_str() {
                    if valid_id(Some(id)) && !seen.iter().any(|existing| existing == id) {
                        seen.push(id.to_string());
                    }
                }
            }
        }
        state.seen_urgent_ids = Some(seen.clone());
        seen
    }

    fn ensure_normal_fetch(&self) {
        let epoch = {
            let mut state = self.shared.state.lock().unwrap();
            match state.normal_slot {
                NormalSlot::Empty => {
                    state.normal_slot = NormalSlot::InFlight;
                    state.normal_generation
                }
                NormalSlot::InFlight | NormalSlot::Done(_) => return,
            }
        };
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let fetched = fetch_for_shared(&shared, false);
            let mut state = shared.state.lock().unwrap();
            let value = if state.normal_generation == epoch {
                fetched
            } else {
                None
            };
            state.normal_slot = NormalSlot::Done(value);
            shared.cvar.notify_all();
        });
    }

    fn wait_for_normal(&self) -> Option<Announcement> {
        let mut state = self.shared.state.lock().unwrap();
        while matches!(state.normal_slot, NormalSlot::InFlight) {
            state = self.shared.cvar.wait(state).unwrap();
        }
        match &state.normal_slot {
            NormalSlot::Done(value) => value.clone(),
            _ => None,
        }
    }

    fn check_emergency(&self) -> Option<Announcement> {
        // Join an existing attempt or rate-limit without a request.
        let epoch = {
            let mut state = self.shared.state.lock().unwrap();
            if state.emergency_in_flight {
                while state.emergency_in_flight {
                    state = self.shared.cvar.wait(state).unwrap();
                }
                return state.emergency_last_result.clone();
            }
            let now = self.now_ms();
            if let Some(last) = state.last_emergency_attempt {
                if now - last < EMERGENCY_INTERVAL_MS {
                    return state.latest_emergency.clone();
                }
            }
            state.last_emergency_attempt = Some(now);
            state.emergency_in_flight = true;
            state.emergency_last_result = None;
            state.emergency_generation
        };
        let fetched = self.fetch_announcement(true);
        let enabled = self.is_enabled();
        let (_, emergency_enabled) = preferences_from_state(&self.store_state());
        let mut state = self.shared.state.lock().unwrap();
        let accepted = if state.emergency_generation == epoch && enabled && emergency_enabled {
            fetched
        } else {
            None
        };
        state.latest_emergency = accepted.clone();
        state.emergency_last_result = accepted.clone();
        state.emergency_in_flight = false;
        self.shared.cvar.notify_all();
        accepted
    }

    fn parse_check_options(options: Option<&Value>) -> Result<Option<bool>, ()> {
        let Some(options) = options else {
            return Ok(None);
        };
        let Some(obj) = options.as_object() else {
            return Err(());
        };
        match obj.get("urgentOnly") {
            None => Ok(None),
            Some(Value::Bool(value)) => Ok(Some(*value)),
            Some(_) => Err(()),
        }
    }

    pub fn check_announcements(&self, options: Option<&Value>) -> Value {
        let urgent_only = match Self::parse_check_options(options) {
            Ok(value) => value,
            Err(()) => return json!({"announcement": null}),
        };
        if !self.is_enabled() {
            return json!({"announcement": null});
        }
        let (normal_enabled, emergency_enabled) = preferences_from_state(&self.store_state());
        let (normal_epoch, emergency_epoch) = {
            let state = self.shared.state.lock().unwrap();
            (state.normal_generation, state.emergency_generation)
        };
        let need_normal = urgent_only != Some(true) && normal_enabled && !self.normal_suppressed();
        if need_normal {
            self.ensure_normal_fetch();
        }
        let emergency = if emergency_enabled {
            self.check_emergency()
        } else {
            None
        };
        if !self.is_enabled() {
            return json!({"announcement": null});
        }
        if let Some(announcement) = emergency {
            let current_emergency_generation = {
                let state = self.shared.state.lock().unwrap();
                state.emergency_generation
            };
            let (_, emergency_enabled_now) = preferences_from_state(&self.store_state());
            if emergency_epoch == current_emergency_generation && emergency_enabled_now {
                let mut state = self.shared.state.lock().unwrap();
                let stored = self.store_state();
                let seen = Self::load_seen_ids(&mut state, &stored);
                if !seen.contains(&announcement.id) {
                    if !state.received_urgent_ids.contains(&announcement.id) {
                        state.received_urgent_ids.push(announcement.id.clone());
                    }
                    return json!({"announcement": announcement.to_json()});
                }
            }
        }
        if !need_normal {
            return json!({"announcement": null});
        }
        let normal = self.wait_for_normal();
        let (normal_enabled_now, _) = preferences_from_state(&self.store_state());
        let suppressed_now = self.normal_suppressed();
        let current_normal_generation = self.shared.state.lock().unwrap().normal_generation;
        let accepted = if self.is_enabled()
            && normal_epoch == current_normal_generation
            && normal_enabled_now
            && !suppressed_now
        {
            normal
        } else {
            None
        };
        json!({"announcement": accepted.map(|item| item.to_json()).unwrap_or(Value::Null)})
    }

    pub fn get_current_announcement(&self) -> Value {
        let unavailable = json!({
            "announcement": null,
            "error": "当前环境无法读取公告，请退出预览模式或修复代理设置后重试。"
        });
        if !self.is_enabled() {
            return unavailable;
        }
        {
            let mut state = self.shared.state.lock().unwrap();
            if state.manual_in_flight {
                while state.manual_in_flight {
                    state = self.shared.cvar.wait(state).unwrap();
                }
                return state
                    .manual_last_result
                    .clone()
                    .unwrap_or_else(|| unavailable.clone());
            }
            state.manual_in_flight = true;
            state.manual_last_result = None;
        }
        let transport = self.shared.transport.clone();
        let options = AnnouncementRequestOptions::default();
        let (emergency, normal) = std::thread::scope(|scope| {
            let emergency_transport = transport.clone();
            let options_emergency = options.clone();
            let emergency_handle = scope.spawn(move || {
                emergency_transport
                    .request(EMERGENCY_URL, &options_emergency)
                    .ok()
                    .and_then(|response| parse_announcement(&response, true))
            });
            let normal_transport = transport.clone();
            let options_normal = options;
            let normal_handle = scope.spawn(move || {
                normal_transport
                    .request(NORMAL_URL, &options_normal)
                    .ok()
                    .and_then(|response| parse_announcement(&response, false))
            });
            (
                emergency_handle.join().unwrap_or(None),
                normal_handle.join().unwrap_or(None),
            )
        });
        let result = if !self.is_enabled() {
            unavailable.clone()
        } else {
            match emergency.or(normal) {
                None => json!({
                    "announcement": null,
                    "error": "当前暂无可查看的公告，或暂时无法读取，请稍后重试。"
                }),
                Some(announcement) => {
                    if announcement.urgent {
                        let mut state = self.shared.state.lock().unwrap();
                        if !state.received_urgent_ids.contains(&announcement.id) {
                            state.received_urgent_ids.push(announcement.id.clone());
                        }
                    }
                    json!({"announcement": announcement.to_json()})
                }
            }
        };
        let mut state = self.shared.state.lock().unwrap();
        state.manual_last_result = Some(result.clone());
        state.manual_in_flight = false;
        self.shared.cvar.notify_all();
        result
    }

    pub fn acknowledge_announcement(&self, payload: &Value) -> Value {
        let Some(id) = payload
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| valid_id(Some(id)))
        else {
            return json!({"success": false, "error": "公告无效或尚未展示。"});
        };
        let mut state = self.shared.state.lock().unwrap();
        if !state.received_urgent_ids.iter().any(|item| item == id) {
            return json!({"success": false, "error": "公告无效或尚未展示。"});
        }
        let stored = self.store_state();
        let mut seen = Self::load_seen_ids(&mut state, &stored);
        if !seen.iter().any(|item| item == id) {
            seen.push(id.to_string());
        }
        state.seen_urgent_ids = Some(seen.clone());
        drop(state);
        match (self.shared.save_state)(&json!({"seenUrgentIds": seen})) {
            Ok(()) => json!({"success": true}),
            Err(_) => json!({
                "success": false,
                "error": "公告已在本次运行中记为已读，但未能保存；重启后可能再次显示。"
            }),
        }
    }

    pub fn dismiss_announcement(&self, payload: &Value) -> Value {
        let mode = payload.get("mode").and_then(Value::as_str);
        if !matches!(mode, Some("day") | Some("version")) {
            return json!({"success": false, "error": "公告免提醒方式无效。"});
        }
        let suppression = json!({
            "mode": mode.unwrap(),
            "version": self.shared.version,
            "day": local_day(self.now_ms()),
        });
        match (self.shared.save_state)(&json!({"normalSuppression": suppression})) {
            Ok(()) => json!({"success": true}),
            Err(_) => json!({
                "success": false,
                "error": "普通公告免提醒设置保存失败，请检查磁盘空间或目录权限后重试。"
            }),
        }
    }

    pub fn set_announcement_preferences(&self, patch: &Value) -> Value {
        let Some(obj) = patch.as_object() else {
            return json!({"success": false, "error": "公告开关设置无效。"});
        };
        let valid = obj.iter().all(|(key, value)| {
            matches!(key.as_str(), "normalEnabled" | "emergencyEnabled") && value.is_boolean()
        });
        if !valid {
            return json!({"success": false, "error": "公告开关设置无效。"});
        }
        let previous = preferences_from_state(&self.store_state());
        let mut preferences = json!({
            "normalEnabled": previous.0,
            "emergencyEnabled": previous.1,
        });
        if let Some(target) = preferences.as_object_mut() {
            for (key, value) in obj {
                target.insert(key.clone(), value.clone());
            }
        }
        let next_normal = preferences["normalEnabled"].as_bool().unwrap_or(true);
        let next_emergency = preferences["emergencyEnabled"].as_bool().unwrap_or(true);
        if (self.shared.save_state)(&json!({"preferences": preferences.clone()})).is_err() {
            return json!({
                "success": false,
                "error": "公告开关保存失败，请检查磁盘空间或目录权限后重试。"
            });
        }
        let mut state = self.shared.state.lock().unwrap();
        if next_normal != previous.0 {
            state.normal_generation += 1;
        }
        if next_emergency != previous.1 {
            state.emergency_generation += 1;
            state.latest_emergency = None;
        }
        json!({"success": true, "preferences": preferences})
    }
}

fn fetch_for_shared(shared: &Arc<AnnShared>, urgent: bool) -> Option<Announcement> {
    let url = if urgent { EMERGENCY_URL } else { NORMAL_URL };
    let options = AnnouncementRequestOptions::default();
    let response = (shared.transport).request(url, &options).ok()?;
    parse_announcement(&response, urgent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::mpsc::{self, Receiver, Sender};

    #[derive(Clone)]
    enum Reply {
        Response(RawResponse),
        Deferred(Arc<Mutex<Option<Receiver<Result<RawResponse, String>>>>>),
        Error(String),
    }

    impl Reply {
        fn resolve(&self) -> Result<RawResponse, String> {
            match self {
                Reply::Response(response) => Ok(response.clone()),
                Reply::Deferred(receiver) => {
                    let guard = receiver.lock().unwrap();
                    let taken = guard.as_ref();
                    match taken {
                        Some(receiver) => {
                            let result = receiver.recv().unwrap();
                            result
                        }
                        None => Err("deferred reply already consumed".to_string()),
                    }
                }
                Reply::Error(error) => Err(error.clone()),
            }
        }
    }

    fn deferred_reply(receiver: Receiver<Result<RawResponse, String>>) -> Reply {
        Reply::Deferred(Arc::new(Mutex::new(Some(receiver))))
    }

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

    struct FakeTransport {
        normal: Mutex<Reply>,
        emergency: Mutex<Reply>,
        calls: Mutex<Vec<String>>,
    }

    impl AnnouncementTransport for FakeTransport {
        fn request(
            &self,
            url: &str,
            _options: &AnnouncementRequestOptions,
        ) -> Result<RawResponse, String> {
            self.calls.lock().unwrap().push(url.to_string());
            let reply = if url == NORMAL_URL {
                self.normal.lock().unwrap().clone()
            } else {
                self.emergency.lock().unwrap().clone()
            };
            reply.resolve()
        }
    }

    struct Fixture {
        service: SharedAnnouncementService,
        state: Arc<Mutex<Value>>,
        calls: Arc<Mutex<Vec<String>>>,
        clock: Arc<Mutex<i64>>,
        enabled: Arc<Mutex<bool>>,
        fail_save: Arc<Mutex<bool>>,
        transport: Arc<FakeTransport>,
        version: String,
    }

    impl Fixture {
        fn make(&self, version: &str) -> SharedAnnouncementService {
            build_service(
                version,
                &self.state,
                &self.calls,
                &self.clock,
                &self.enabled,
                &self.fail_save,
                self.transport.clone(),
            )
        }
        fn set_normal(&self, reply: Reply) {
            *self.transport.normal.lock().unwrap() = reply;
        }
        fn set_emergency(&self, reply: Reply) {
            *self.transport.emergency.lock().unwrap() = reply;
        }
        fn advance(&self, ms: i64) {
            *self.clock.lock().unwrap() += ms;
        }
        fn set_enabled(&self, enabled: bool) {
            *self.enabled.lock().unwrap() = enabled;
        }
        fn set_fail_save(&self, fail: bool) {
            *self.fail_save.lock().unwrap() = fail;
        }
        fn calls_for(&self, url: &str) -> usize {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .filter(|item| *item == url)
                .count()
        }
    }

    fn build_service(
        version: &str,
        state: &Arc<Mutex<Value>>,
        calls: &Arc<Mutex<Vec<String>>>,
        clock: &Arc<Mutex<i64>>,
        enabled: &Arc<Mutex<bool>>,
        fail_save: &Arc<Mutex<bool>>,
        transport: Arc<FakeTransport>,
    ) -> SharedAnnouncementService {
        let state_get = state.clone();
        let state_save = state.clone();
        let fail = fail_save.clone();
        let clock_get = clock.clone();
        let enabled_get = enabled.clone();
        let url_calls = calls.clone();
        // Wrap the fake transport so calls are recorded once per request.
        let recorded = Arc::new(RecordingTransport {
            inner: transport,
            calls: url_calls,
        });
        SharedAnnouncementService::new(
            version,
            recorded,
            Box::new(move || state_get.lock().unwrap().clone()),
            Box::new(move |patch: &Value| {
                if *fail.lock().unwrap() {
                    return Err("EACCES /private/user-data".to_string());
                }
                let mut state = state_save.lock().unwrap();
                if let (Some(target), Some(patch_obj)) = (state.as_object_mut(), patch.as_object())
                {
                    for (key, value) in patch_obj {
                        target.insert(key.clone(), value.clone());
                    }
                }
                Ok(())
            }),
            Some(Box::new(move || *clock_get.lock().unwrap())),
            Some(Box::new(move || *enabled_get.lock().unwrap())),
        )
    }

    struct RecordingTransport {
        inner: Arc<FakeTransport>,
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl AnnouncementTransport for RecordingTransport {
        fn request(
            &self,
            url: &str,
            options: &AnnouncementRequestOptions,
        ) -> Result<RawResponse, String> {
            self.calls.lock().unwrap().push(url.to_string());
            let reply = if url == NORMAL_URL {
                self.inner.normal.lock().unwrap().clone()
            } else {
                self.inner.emergency.lock().unwrap().clone()
            };
            let _ = options;
            reply.resolve()
        }
    }

    fn fixture(initial: Value) -> Fixture {
        let transport = Arc::new(FakeTransport {
            normal: Mutex::new(Reply::Response(response(notice("normal-1", true)))),
            emergency: Mutex::new(Reply::Response(response(notice("emergency-1", false)))),
            calls: Mutex::new(Vec::new()),
        });
        let state = Arc::new(Mutex::new(initial));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let clock = Arc::new(Mutex::new(1_800_000_000_000i64));
        let enabled = Arc::new(Mutex::new(true));
        let fail_save = Arc::new(Mutex::new(false));
        let service = build_service(
            "3.9.0",
            &state,
            &calls,
            &clock,
            &enabled,
            &fail_save,
            transport.clone(),
        );
        Fixture {
            service,
            state,
            calls,
            clock,
            enabled,
            fail_save,
            transport,
            version: "3.9.0".to_string(),
        }
    }

    #[test]
    fn normal_fetched_once_and_urgent_only_skips_normal() {
        let f = fixture(json!({}));
        assert_eq!(
            f.service
                .check_announcements(Some(&json!({"urgentOnly": true})))["announcement"],
            Value::Null
        );
        assert_eq!(*f.calls.lock().unwrap(), vec![EMERGENCY_URL]);
        let result = f
            .service
            .check_announcements(Some(&json!({"urgentOnly": false})));
        assert_eq!(result["announcement"]["id"], "normal-1");
        assert_eq!(result["announcement"]["urgent"], false);
        f.service
            .check_announcements(Some(&json!({"urgentOnly": false})));
        f.advance(300_000);
        f.service
            .check_announcements(Some(&json!({"urgentOnly": true})));
        assert_eq!(f.calls_for(NORMAL_URL), 1);
        assert_eq!(f.calls_for(EMERGENCY_URL), 2);
        let _ = f.version;
    }

    #[test]
    fn suppression_follows_local_day_and_version() {
        let f = fixture(json!({}));
        assert_eq!(
            f.service.dismiss_announcement(&json!({"mode": "day"}))["success"],
            true
        );
        let reopened = f.make("3.9.0");
        assert_eq!(
            reopened.check_announcements(Some(&json!({"urgentOnly": false})))["announcement"],
            Value::Null
        );
        assert_eq!(f.calls_for(NORMAL_URL), 0);
        // Different local day expires day suppression.
        {
            let mut clock = f.clock.lock().unwrap();
            *clock += 24 * 60 * 60 * 1000;
        }
        let reopened = f.make("3.9.0");
        assert_eq!(
            reopened.check_announcements(Some(&json!({"urgentOnly": false})))["announcement"]["id"],
            "normal-1"
        );
        // Version suppression survives days and expires on upgrade.
        let version_fixture = fixture(json!({"seenUrgentIds": ["old-emergency"]}));
        assert_eq!(
            version_fixture
                .service
                .dismiss_announcement(&json!({"mode": "version"}))["success"],
            true
        );
        version_fixture.advance(10 * 24 * 60 * 60 * 1000);
        let reopened = version_fixture.make("3.9.0");
        assert_eq!(
            reopened.check_announcements(Some(&json!({"urgentOnly": false})))["announcement"],
            Value::Null
        );
        assert_eq!(version_fixture.calls_for(NORMAL_URL), 0);
        let upgraded = version_fixture.make("4.0.0");
        assert_eq!(
            upgraded.check_announcements(Some(&json!({"urgentOnly": false})))["announcement"]["id"],
            "normal-1"
        );
        assert_eq!(
            version_fixture.state.lock().unwrap()["seenUrgentIds"],
            json!(["old-emergency"])
        );
    }

    #[test]
    fn unread_emergency_wins_and_survives_suppression_until_acknowledged() {
        let f = fixture(json!({}));
        f.set_emergency(Reply::Response(response(notice("emergency-1", true))));
        let result = f
            .service
            .check_announcements(Some(&json!({"urgentOnly": false})));
        assert_eq!(result["announcement"]["urgent"], true);
        assert_eq!(*f.state.lock().unwrap(), json!({}));
        f.service.dismiss_announcement(&json!({"mode": "version"}));
        assert_eq!(
            f.service
                .check_announcements(Some(&json!({"urgentOnly": true})))["announcement"]["id"],
            "emergency-1"
        );
        assert_eq!(
            f.service
                .acknowledge_announcement(&json!({"id": "not-delivered"}))["success"],
            false
        );
        assert_eq!(
            f.service
                .acknowledge_announcement(&json!({"id": "normal-1"}))["success"],
            false
        );
        assert_eq!(
            f.service
                .acknowledge_announcement(&json!({"id": "emergency-1"})),
            json!({"success": true})
        );
        f.advance(86_400_000);
        let upgraded = f.make("4.0.0");
        assert_eq!(
            upgraded.check_announcements(Some(&json!({"urgentOnly": true})))["announcement"],
            Value::Null
        );
        f.set_emergency(Reply::Response(response(notice("emergency-2", true))));
        assert_eq!(
            f.make("3.9.0")
                .check_announcements(Some(&json!({"urgentOnly": true})))["announcement"]["id"],
            "emergency-2"
        );
    }

    #[test]
    fn normal_remains_after_emergency_ack_without_refetch() {
        let f = fixture(json!({}));
        f.set_emergency(Reply::Response(response(notice("emergency-1", true))));
        f.service
            .check_announcements(Some(&json!({"urgentOnly": false})));
        f.service
            .acknowledge_announcement(&json!({"id": "emergency-1"}));
        let result = f
            .service
            .check_announcements(Some(&json!({"urgentOnly": false})));
        assert_eq!(result["announcement"]["id"], "normal-1");
        assert_eq!(f.calls_for(NORMAL_URL), 1);
    }

    #[test]
    fn concurrent_checks_share_requests_and_emergency_rate_limits_failures() {
        let f = fixture(json!({}));
        let (tx, rx) = mpsc::channel();
        f.set_emergency(deferred_reply(rx));
        let service = f.service.clone();
        let first = std::thread::spawn({
            let service = service.clone();
            move || service.check_announcements(Some(&json!({"urgentOnly": false})))
        });
        // Wait until both requests are in flight.
        for _ in 0..100 {
            if f.calls_for(NORMAL_URL) == 1 && f.calls_for(EMERGENCY_URL) == 1 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(f.calls_for(NORMAL_URL), 1);
        assert_eq!(f.calls_for(EMERGENCY_URL), 1);
        let second = std::thread::spawn({
            let service = service.clone();
            move || service.check_announcements(Some(&json!({"urgentOnly": false})))
        });
        let third = std::thread::spawn({
            let service = service.clone();
            move || service.check_announcements(Some(&json!({"urgentOnly": true})))
        });
        tx.send(Ok(response(notice("emergency-1", true)))).unwrap();
        for handle in [first, second, third] {
            let result = handle.join().unwrap();
            assert_eq!(result["announcement"]["id"], "emergency-1");
        }
        assert_eq!(f.calls_for(NORMAL_URL), 1);
        assert_eq!(f.calls_for(EMERGENCY_URL), 1);
        f.advance(299_999);
        f.service
            .check_announcements(Some(&json!({"urgentOnly": true})));
        assert_eq!(f.calls_for(EMERGENCY_URL), 1);
        f.advance(1);
        f.set_emergency(Reply::Error("offline".to_string()));
        assert_eq!(
            f.service
                .check_announcements(Some(&json!({"urgentOnly": true})))["announcement"],
            Value::Null
        );
        f.advance(299_999);
        f.service
            .check_announcements(Some(&json!({"urgentOnly": true})));
        assert_eq!(f.calls_for(EMERGENCY_URL), 2);
        f.advance(1);
        f.service
            .check_announcements(Some(&json!({"urgentOnly": true})));
        assert_eq!(f.calls_for(EMERGENCY_URL), 3);
        let _ = tx;
    }

    #[test]
    fn failed_normal_never_retries_and_emergency_failure_keeps_normal() {
        let f = fixture(json!({}));
        f.set_normal(Reply::Error("offline".to_string()));
        f.set_emergency(Reply::Error("offline".to_string()));
        assert_eq!(
            f.service
                .check_announcements(Some(&json!({"urgentOnly": false}))),
            json!({"announcement": null})
        );
        f.advance(300_000);
        f.service
            .check_announcements(Some(&json!({"urgentOnly": false})));
        assert_eq!(f.calls_for(NORMAL_URL), 1);

        let next = fixture(json!({}));
        next.set_emergency(Reply::Error("offline".to_string()));
        let result = next
            .service
            .check_announcements(Some(&json!({"urgentOnly": false})));
        assert_eq!(result["announcement"]["id"], "normal-1");
    }

    #[test]
    fn invalid_payloads_and_fixed_request_configuration() {
        let invalid = [
            response(Value::Null),
            response(json!([])),
            response(
                notice("normal-1", true)
                    .as_object()
                    .cloned()
                    .map(|mut obj| {
                        obj.insert("active".to_string(), json!("true"));
                        Value::Object(obj.clone())
                    })
                    .unwrap(),
            ),
            response({
                let mut value = notice("normal-1", true);
                value["id"] = json!("");
                value
            }),
            response({
                let mut value = notice("normal-1", true);
                value["title"] = json!("x".repeat(121));
                value
            }),
            response({
                let mut value = notice("normal-1", true);
                value["body"] = json!("x".repeat(4001));
                value
            }),
            response({
                let mut value = notice("normal-1", true);
                value["title"] = json!("a\nb");
                value
            }),
            response({
                let mut value = notice("normal-1", true);
                value["body"] = json!("bad\u{0000}text");
                value
            }),
            response({
                let mut value = notice("normal-1", true);
                value["url"] = json!("https://other.example");
                value
            }),
        ];
        for payload in invalid {
            let f = fixture(json!({}));
            f.set_normal(Reply::Response(payload.clone()));
            f.set_emergency(Reply::Response(payload));
            assert_eq!(
                f.service
                    .check_announcements(Some(&json!({"urgentOnly": false}))),
                json!({"announcement": null})
            );
        }
        for mut payload in [
            response(notice("inactive", false)),
            response(notice("x", true)),
        ] {
            if payload.data.contains("\"x\"") {
                payload.status = 302;
            } else {
                payload
                    .headers
                    .insert("content-type".to_string(), "text/html".to_string());
            }
            let f = fixture(json!({}));
            f.set_normal(Reply::Response(payload.clone()));
            f.set_emergency(Reply::Response(payload));
            assert_eq!(
                f.service
                    .check_announcements(Some(&json!({"urgentOnly": false}))),
                json!({"announcement": null})
            );
        }
        let mut oversized = response(notice("x", true));
        oversized.data = " ".repeat(32769);
        let f = fixture(json!({}));
        f.set_normal(Reply::Response(oversized.clone()));
        f.set_emergency(Reply::Response(oversized));
        assert_eq!(
            f.service
                .check_announcements(Some(&json!({"urgentOnly": false}))),
            json!({"announcement": null})
        );
        // Options validation.
        assert_eq!(
            f.service.check_announcements(Some(&Value::Null)),
            json!({"announcement": null})
        );
        assert_eq!(
            f.service
                .check_announcements(Some(&json!({"urgentOnly": "yes"}))),
            json!({"announcement": null})
        );
        assert_eq!(
            f.service.check_announcements(Some(&json!([1]))),
            json!({"announcement": null})
        );
    }

    #[test]
    fn preview_or_fallback_disabled_makes_no_requests() {
        let f = fixture(json!({}));
        f.set_enabled(false);
        assert_eq!(
            f.service
                .check_announcements(Some(&json!({"urgentOnly": false}))),
            json!({"announcement": null})
        );
        assert_eq!(
            f.service
                .check_announcements(Some(&json!({"urgentOnly": true}))),
            json!({"announcement": null})
        );
        assert_eq!(f.calls.lock().unwrap().len(), 0);
    }

    #[test]
    fn preferences_default_on_persist_and_reject_invalid_patches() {
        let f = fixture(json!({}));
        assert_eq!(
            f.service.get_announcement_preferences(),
            json!({"normalEnabled": true, "emergencyEnabled": true})
        );
        assert_eq!(
            f.service.set_announcement_preferences(
                &json!({"normalEnabled": false, "emergencyEnabled": false})
            ),
            json!({
                "success": true,
                "preferences": {"normalEnabled": false, "emergencyEnabled": false}
            })
        );
        let upgraded = f.make("4.0.0");
        assert_eq!(
            upgraded.get_announcement_preferences(),
            json!({"normalEnabled": false, "emergencyEnabled": false})
        );
        f.set_emergency(Reply::Response(response(notice("emergency-1", true))));
        assert_eq!(
            upgraded.check_announcements(Some(&json!({"urgentOnly": false})))["announcement"],
            Value::Null
        );
        assert_eq!(f.calls.lock().unwrap().len(), 0);
        upgraded.dismiss_announcement(&json!({"mode": "day"}));
        assert_eq!(
            upgraded.set_announcement_preferences(&json!({"emergencyEnabled": true}))["success"],
            true
        );
        assert_eq!(
            upgraded.check_announcements(Some(&json!({"urgentOnly": true})))["announcement"]["id"],
            "emergency-1"
        );
        assert_eq!(*f.calls.lock().unwrap(), vec![EMERGENCY_URL]);
        upgraded.acknowledge_announcement(&json!({"id": "emergency-1"}));
        upgraded.set_announcement_preferences(&json!({"emergencyEnabled": false}));
        upgraded.set_announcement_preferences(&json!({"emergencyEnabled": true}));
        assert_eq!(
            upgraded.check_announcements(Some(&json!({"urgentOnly": true})))["announcement"],
            Value::Null
        );
        assert_eq!(f.calls.lock().unwrap().len(), 1);

        // Normal disabled does not initialize the one-time request.
        let normal =
            fixture(json!({"preferences": {"normalEnabled": false, "emergencyEnabled": false}}));
        normal
            .service
            .check_announcements(Some(&json!({"urgentOnly": false})));
        normal
            .service
            .set_announcement_preferences(&json!({"normalEnabled": true}));
        assert_eq!(
            normal
                .service
                .check_announcements(Some(&json!({"urgentOnly": false})))["announcement"]["id"],
            "normal-1"
        );
        normal
            .service
            .set_announcement_preferences(&json!({"normalEnabled": false}));
        assert_eq!(
            normal
                .service
                .check_announcements(Some(&json!({"urgentOnly": false})))["announcement"],
            Value::Null
        );
        normal
            .service
            .set_announcement_preferences(&json!({"normalEnabled": true}));
        normal.set_normal(Reply::Response(response(notice("must-not-refetch", true))));
        assert_eq!(
            normal
                .service
                .check_announcements(Some(&json!({"urgentOnly": false})))["announcement"]["id"],
            "normal-1"
        );
        assert_eq!(normal.calls_for(NORMAL_URL), 1);

        for payload in [
            Value::Null,
            json!([]),
            json!({"normalEnabled": "false"}),
            json!({"other": false}),
        ] {
            assert_eq!(
                normal.service.set_announcement_preferences(&payload)["success"],
                false
            );
        }
        assert_eq!(
            normal
                .service
                .dismiss_announcement(&json!({"mode": "forever"}))["success"],
            false
        );
        assert_eq!(
            normal.service.acknowledge_announcement(&Value::Null)["success"],
            false
        );
    }

    #[test]
    fn off_on_race_discards_late_normal_and_emergency_responses() {
        // Normal request invalidated while pending.
        let f = fixture(json!({"preferences": {"normalEnabled": true, "emergencyEnabled": false}}));
        let (tx, rx) = mpsc::channel();
        f.set_normal(deferred_reply(rx));
        let service = f.service.clone();
        let original = std::thread::spawn(move || {
            service.check_announcements(Some(&json!({"urgentOnly": false})))
        });
        for _ in 0..100 {
            if f.calls_for(NORMAL_URL) == 1 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        f.service
            .set_announcement_preferences(&json!({"normalEnabled": false}));
        f.service
            .set_announcement_preferences(&json!({"normalEnabled": true}));
        let reopened = f.service.clone();
        let reopened_handle = std::thread::spawn(move || {
            reopened.check_announcements(Some(&json!({"urgentOnly": false})))
        });
        tx.send(Ok(response(notice("late-normal", true)))).unwrap();
        assert_eq!(original.join().unwrap()["announcement"], Value::Null);
        assert_eq!(reopened_handle.join().unwrap()["announcement"], Value::Null);
        assert_eq!(
            f.service
                .check_announcements(Some(&json!({"urgentOnly": false})))["announcement"],
            Value::Null
        );
        assert_eq!(f.calls_for(NORMAL_URL), 1);

        // Emergency switched off/on during request.
        for channel in ["normalEnabled", "emergencyEnabled"] {
            let f = fixture(json!({}));
            let (tx, rx) = mpsc::channel();
            if channel == "normalEnabled" {
                f.set_normal(deferred_reply(rx));
            } else {
                f.set_emergency(deferred_reply(rx));
            }
            let service = f.service.clone();
            let urgent_only = channel == "emergencyEnabled";
            let handle = std::thread::spawn(move || {
                service.check_announcements(Some(&json!({"urgentOnly": urgent_only})))
            });
            let target_url = if channel == "normalEnabled" {
                NORMAL_URL
            } else {
                EMERGENCY_URL
            };
            for _ in 0..100 {
                if f.calls_for(target_url) == 1 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            f.service
                .set_announcement_preferences(&json!({channel: false}));
            f.service
                .set_announcement_preferences(&json!({channel: true}));
            tx.send(Ok(response(notice("late", true)))).unwrap();
            let result = handle.join().unwrap();
            assert_eq!(result["announcement"], Value::Null);
            assert_eq!(
                f.service.acknowledge_announcement(&json!({"id": "late"}))["success"],
                false
            );
        }
    }

    #[test]
    fn failed_ack_persists_on_next_save_and_keeps_memory_mark() {
        let f = fixture(json!({"unrelated": "keep"}));
        f.set_emergency(Reply::Response(response(notice("emergency-1", true))));
        f.service
            .check_announcements(Some(&json!({"urgentOnly": true})));
        f.set_fail_save(true);
        let result = f
            .service
            .acknowledge_announcement(&json!({"id": "emergency-1"}));
        assert_eq!(result["success"], false);
        assert!(!result["error"].as_str().unwrap().contains("/private/"));
        assert_eq!(
            f.service
                .check_announcements(Some(&json!({"urgentOnly": true})))["announcement"],
            Value::Null
        );
        assert_eq!(*f.state.lock().unwrap(), json!({"unrelated": "keep"}));
        f.set_fail_save(false);
        assert_eq!(
            f.service
                .acknowledge_announcement(&json!({"id": "emergency-1"})),
            json!({"success": true})
        );
        assert_eq!(
            f.state.lock().unwrap()["seenUrgentIds"],
            json!(["emergency-1"])
        );
        assert_eq!(
            f.make("4.0.0")
                .check_announcements(Some(&json!({"urgentOnly": true})))["announcement"],
            Value::Null
        );
    }

    #[test]
    fn failed_suppression_and_preference_writes_preserve_data() {
        let original = json!({"seenUrgentIds": ["keep"], "preferences": {"normalEnabled": true, "emergencyEnabled": false}});
        let f = fixture(original.clone());
        f.set_fail_save(true);
        assert_eq!(
            f.service.dismiss_announcement(&json!({"mode": "day"}))["success"],
            false
        );
        assert_eq!(
            f.service
                .set_announcement_preferences(&json!({"normalEnabled": false}))["success"],
            false
        );
        assert_eq!(*f.state.lock().unwrap(), original);
        assert_eq!(
            f.service.get_announcement_preferences(),
            json!({"normalEnabled": true, "emergencyEnabled": false})
        );
    }

    #[test]
    fn manual_view_reads_bypass_switches_and_shares_concurrent_requests() {
        for mode in ["day", "version"] {
            let f = fixture(json!({
                "preferences": {"normalEnabled": false, "emergencyEnabled": false},
                "seenUrgentIds": ["manual-urgent"]
            }));
            f.service.dismiss_announcement(&json!({"mode": mode}));
            let before = f.state.lock().unwrap().clone();
            f.set_emergency(Reply::Response(response(notice("manual-urgent", true))));
            assert_eq!(
                f.service.get_current_announcement()["announcement"]["id"],
                "manual-urgent"
            );
            assert_eq!(
                f.service.get_current_announcement()["announcement"]["id"],
                "manual-urgent"
            );
            assert_eq!(*f.state.lock().unwrap(), before);
            // Empty emergency falls back to normal; manual ignores urgency seen cache.
            f.set_emergency(Reply::Response(response(notice("inactive", false))));
            assert_eq!(
                f.service.get_current_announcement()["announcement"]["id"],
                "normal-1"
            );
            assert_eq!(*f.state.lock().unwrap(), before);
        }

        let f = fixture(json!({}));
        f.set_emergency(Reply::Response(response(notice("manual-urgent", true))));
        assert_eq!(
            f.service.get_current_announcement()["announcement"]["id"],
            "manual-urgent"
        );
        assert_eq!(*f.state.lock().unwrap(), json!({}));
        assert_eq!(
            f.service
                .acknowledge_announcement(&json!({"id": "manual-urgent"})),
            json!({"success": true})
        );
        assert_eq!(
            f.state.lock().unwrap()["seenUrgentIds"],
            json!(["manual-urgent"])
        );
        assert_eq!(
            f.service
                .check_announcements(Some(&json!({"urgentOnly": true})))["announcement"],
            Value::Null
        );
        assert_eq!(
            f.service.get_current_announcement()["announcement"]["id"],
            "manual-urgent"
        );
        assert_eq!(
            f.state.lock().unwrap()["seenUrgentIds"],
            json!(["manual-urgent"])
        );

        // Manual read does not consume the automatic normal cache.
        let f = fixture(json!({"preferences": {"normalEnabled": true, "emergencyEnabled": false}}));
        f.set_normal(Reply::Response(response(notice("manual-before", true))));
        assert_eq!(
            f.service.get_current_announcement()["announcement"]["id"],
            "manual-before"
        );
        f.set_normal(Reply::Response(response(notice("automatic", true))));
        assert_eq!(
            f.service
                .check_announcements(Some(&json!({"urgentOnly": false})))["announcement"]["id"],
            "automatic"
        );
        f.set_normal(Reply::Response(response(notice("manual-after", true))));
        assert_eq!(
            f.service.get_current_announcement()["announcement"]["id"],
            "manual-after"
        );
        assert_eq!(
            f.service
                .check_announcements(Some(&json!({"urgentOnly": false})))["announcement"]["id"],
            "automatic"
        );
        assert_eq!(f.calls_for(NORMAL_URL), 3);

        // Manual reads do not reset the automatic emergency interval.
        let f = fixture(json!({}));
        f.set_emergency(Reply::Response(response(notice("urgent-1", true))));
        f.service.get_current_announcement();
        f.service
            .check_announcements(Some(&json!({"urgentOnly": true})));
        assert_eq!(f.calls_for(EMERGENCY_URL), 2);
        f.advance(299_999);
        f.set_emergency(Reply::Response(response(notice("urgent-2", true))));
        assert_eq!(
            f.service.get_current_announcement()["announcement"]["id"],
            "urgent-2"
        );
        assert_eq!(
            f.service
                .check_announcements(Some(&json!({"urgentOnly": true})))["announcement"]["id"],
            "urgent-1"
        );
        assert_eq!(f.calls_for(EMERGENCY_URL), 3);
        f.advance(1);
        assert_eq!(
            f.service
                .check_announcements(Some(&json!({"urgentOnly": true})))["announcement"]["id"],
            "urgent-2"
        );
        assert_eq!(f.calls_for(EMERGENCY_URL), 4);

        // Concurrent manual reads share both requests; the next read is fresh.
        let f = fixture(json!({}));
        let (tx_emergency, rx_emergency) = mpsc::channel();
        let (tx_normal, rx_normal) = mpsc::channel();
        f.set_emergency(deferred_reply(rx_emergency));
        f.set_normal(deferred_reply(rx_normal));
        let service = f.service.clone();
        let first = std::thread::spawn(move || service.get_current_announcement());
        for _ in 0..100 {
            if f.calls.lock().unwrap().len() >= 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let second_service = f.service.clone();
        let second = std::thread::spawn(move || second_service.get_current_announcement());
        tx_emergency
            .send(Ok(response(notice("urgent-shared", true))))
            .unwrap();
        tx_normal
            .send(Ok(response(notice("urgent-shared", true))))
            .unwrap();
        let first_result = first.join().unwrap();
        let second_result = second.join().unwrap();
        assert_eq!(first_result["announcement"]["id"], "urgent-shared");
        assert_eq!(second_result["announcement"]["id"], "urgent-shared");
        assert_eq!(f.calls.lock().unwrap().len(), 2);
        f.set_emergency(Reply::Response(response(notice("urgent-fresh", true))));
        f.set_normal(Reply::Response(response(notice("urgent-fresh", true))));
        assert_eq!(
            f.service.get_current_announcement()["announcement"]["id"],
            "urgent-fresh"
        );
        assert_eq!(f.calls.lock().unwrap().len(), 4);
    }

    #[test]
    fn manual_empty_failures_and_disabled_races_give_safe_feedback() {
        for payload in [
            Reply::Response(response(notice("inactive", false))),
            Reply::Error("offline /private/secret".to_string()),
            Reply::Response(RawResponse {
                status: 200,
                headers: HashMap::from([("content-type".to_string(), "text/plain".to_string())]),
                data: "{".to_string(),
            }),
            Reply::Response(response({
                let mut value = notice("x", true);
                value["extra"] = json!(true);
                value
            })),
        ] {
            let f = fixture(json!({}));
            f.set_normal(payload.clone());
            f.set_emergency(payload);
            let result = f.service.get_current_announcement();
            assert_eq!(result["announcement"], Value::Null);
            assert!(!result["error"].as_str().unwrap().is_empty());
            assert!(!result["error"].as_str().unwrap().contains("/private/"));
            assert_eq!(*f.state.lock().unwrap(), json!({}));
            f.set_normal(Reply::Response(response(notice("recovered", true))));
            f.set_emergency(Reply::Response(response(notice("recovered", true))));
            assert_eq!(
                f.service.get_current_announcement()["announcement"]["id"],
                "recovered"
            );
        }

        let f = fixture(json!({}));
        f.set_enabled(false);
        let blocked = f.service.get_current_announcement();
        assert_eq!(blocked["announcement"], Value::Null);
        assert!(blocked["error"].as_str().unwrap().len() > 0);
        assert_eq!(f.calls.lock().unwrap().len(), 0);
        f.set_enabled(true);
        let (tx, rx) = mpsc::channel();
        f.set_emergency(deferred_reply(rx));
        let service = f.service.clone();
        let handle = std::thread::spawn(move || service.get_current_announcement());
        for _ in 0..100 {
            if f.calls.lock().unwrap().len() >= 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        f.set_enabled(false);
        tx.send(Ok(response(notice("blocked-urgent", true))))
            .unwrap();
        let late = handle.join().unwrap();
        assert_eq!(late["announcement"], Value::Null);
        assert!(late["error"].as_str().unwrap().len() > 0);
        assert_eq!(
            f.service
                .acknowledge_announcement(&json!({"id": "blocked-urgent"}))["success"],
            false
        );
        assert_eq!(*f.state.lock().unwrap(), json!({}));
    }

    #[test]
    fn net_transport_fetches_bounded_json_without_redirects() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buffer = [0u8; 4096];
                let mut request = Vec::new();
                loop {
                    let read = stream.read(&mut buffer).unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&buffer[..read]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&request).to_lowercase();
                assert!(text.contains("accept: application/json"));
                assert!(text.contains("user-agent: hongguo-drama-announcements"));
                let response = if text.contains("/emergency") {
                    "HTTP/1.1 302 Found\r\nLocation: https://example.invalid/x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                } else {
                    let body =
                        "{\"id\":\"n1\",\"title\":\"提示\",\"body\":\"正文\",\"active\":true}";
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.as_bytes().len(),
                        body
                    )
                };
                let _ = stream.write_all(response.as_bytes());
            }
        });
        // Use a direct proxy mode and override the URL only by testing parse via
        // a custom transport wrapper that maps the fixed production URLs to the
        // local test server.
        struct LocalTransport {
            address: String,
            inner: NetAnnouncementTransport,
        }
        impl AnnouncementTransport for LocalTransport {
            fn request(
                &self,
                url: &str,
                options: &AnnouncementRequestOptions,
            ) -> Result<RawResponse, String> {
                let mapped = format!(
                    "http://{}/{}",
                    self.address,
                    if url == NORMAL_URL {
                        "normal"
                    } else {
                        "emergency"
                    }
                );
                self.inner.request(&mapped, options)
            }
        }
        let transport = Arc::new(LocalTransport {
            address: address.to_string(),
            inner: NetAnnouncementTransport {
                proxy: hg_net::http::ProxyMode::Direct,
            },
        });
        let service = SharedAnnouncementService::new(
            "3.9.0",
            transport,
            Box::new(|| json!({})),
            Box::new(|_: &Value| Ok(())),
            None,
            None,
        );
        let first = service.check_announcements(Some(&json!({"urgentOnly": true})));
        // Emergency receives the 302 redirect; redirects are not followed and
        // status 302 is rejected by parse_announcement.
        assert_eq!(first["announcement"], Value::Null);
        // Normal receives the valid JSON notice.
        let second = service.check_announcements(Some(&json!({"urgentOnly": false})));
        assert_eq!(second["announcement"]["id"], "n1");
        handle.join().unwrap();
    }
}
