//! Live App multi-edge race orchestration compatible with `createAppRaceSource`.

use crate::app_race::{
    HostPicker, SpareDevicePool, DEFAULT_HEDGE_DELAYS_MS, DEFAULT_MODEL_CACHE_MAX,
    DEFAULT_MODEL_CACHE_TTL_MS, DEFAULT_ROUTE_COOLDOWN_MS, DEFAULT_ROUTE_KINDS,
};
use crate::app_runtime::{build_race_request, resolve_app_play_model_with, AppError, Identity};
use crate::app_source::AppParseOptions;
use crate::transport::HttpTransport;
use hg_net::http::HttpRequest;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn identity_to_value(identity: &Identity) -> Value {
    json!({
        "device_id": identity.device_id,
        "iid": identity.iid,
        "cdid": identity.cdid,
        "profile_id": identity.profile_id,
        "device_model": identity.device_model,
        "device_brand": identity.device_brand,
        "device_manufacturer": identity.device_manufacturer,
        "os_version": identity.os_version,
        "os_api": identity.os_api,
        "density_dpi": identity.density_dpi,
        "resolution": identity.resolution,
        "build_id": identity.build_id,
    })
}

fn identity_from_value(value: &Value) -> Identity {
    let s = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let profile_id = s("profile_id");
    let profile = crate::app_runtime::device_profile_by_id(&profile_id);
    let fallback =
        |raw: String, pick: fn(&crate::app_runtime::DeviceProfile) -> &str, default: &str| {
            if !raw.is_empty() {
                raw
            } else if let Some(profile) = profile {
                pick(profile).to_string()
            } else {
                default.to_string()
            }
        };
    let device_model = fallback(s("device_model"), |p| p.device_model, "25053RT47C");
    let device_brand = fallback(s("device_brand"), |p| p.device_brand, "Redmi");
    let device_manufacturer = if !s("device_manufacturer").is_empty() {
        s("device_manufacturer")
    } else if let Some(profile) = profile {
        profile.device_manufacturer.to_string()
    } else if !device_brand.is_empty() {
        device_brand.clone()
    } else {
        "Redmi".into()
    };
    let os_version = fallback(s("os_version"), |p| p.os_version, "16");
    let os_api = value
        .get("os_api")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .or_else(|| profile.map(|p| p.os_api))
        .filter(|v| *v != 0)
        .unwrap_or(36);
    let density_dpi = value
        .get("density_dpi")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .or_else(|| profile.map(|p| p.density_dpi))
        .filter(|v| *v != 0)
        .unwrap_or(520);
    let resolution = fallback(s("resolution"), |p| p.resolution, "1280x2772");
    let build_id = fallback(s("build_id"), |p| p.build_id, "BP2A.250605.031.A3");
    Identity {
        device_id: s("device_id"),
        iid: s("iid"),
        cdid: s("cdid"),
        profile_id,
        device_model,
        device_brand,
        device_manufacturer,
        os_version,
        os_api,
        density_dpi,
        resolution,
        build_id,
    }
}

#[derive(Clone, Debug)]
struct Candidate {
    kind: String,
    host: String,
}

#[derive(Clone)]
struct CachedModel {
    model: Value,
    route_kind: String,
    host: String,
    expires_at: i64,
}

#[derive(Clone, Debug)]
pub struct RaceOptions {
    pub parse: AppParseOptions,
    pub content_type: String,
    pub budget_ms: Option<u64>,
    pub bypass_cache: bool,
    pub batch_vids: Vec<Value>,
}

impl Default for RaceOptions {
    fn default() -> Self {
        Self {
            parse: AppParseOptions::default(),
            content_type: "1004".into(),
            budget_ms: None,
            bypass_cache: false,
            batch_vids: Vec::new(),
        }
    }
}

struct CandidateMessage {
    index: usize,
    outcome: Result<(Value, Vec<(String, Value)>), AppError>,
}

fn parse_entries_and_resolve<T: HttpTransport>(
    transport: &T,
    response: &Value,
    vid: &str,
    content_type: &str,
    options: &RaceOptions,
    deadline: i64,
) -> Result<(Value, Vec<(String, Value)>), AppError> {
    let business_code = response
        .get("Code")
        .or_else(|| response.get("code"))
        .and_then(|v| match v {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        })
        .unwrap_or(0.0);
    if business_code != 0.0 {
        return Err(
            AppError::new("App 多节点竞速接口拒绝请求", "BUSINESS_REJECTED")
                .with_business(business_code as i64),
        );
    }
    let entries = response.get("data").and_then(|d| {
        d.get(content_type)
            .or_else(|| d.get("video_model_data"))
            .or(Some(d))
    });
    let mut siblings = Vec::new();
    if let Some(map) = entries.and_then(Value::as_object) {
        for (entry_vid, row) in map {
            if entry_vid.is_empty()
                || entry_vid.len() > 30
                || !entry_vid.bytes().all(|b| b.is_ascii_digit())
            {
                continue;
            }
            let model = match row.get("video_model") {
                Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
                Some(v) if v.is_object() => Some(v.clone()),
                _ => None,
            };
            if let Some(model) = model.filter(|m| m.is_object()) {
                siblings.push((entry_vid.clone(), model));
            }
        }
    }
    let entry = entries.and_then(|e| e.get(vid));
    let model = match entry.and_then(|e| e.get("video_model")) {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
        Some(v) if v.is_object() => Some(v.clone()),
        _ => None,
    };
    let Some(model) = model.filter(|m| m.is_object()) else {
        let invalid = entry
            .and_then(|e| e.get("video_model"))
            .map(|v| !v.is_null() && v != &json!(""))
            .unwrap_or(false);
        return Err(AppError::new(
            "App 多节点竞速未返回有效片源模型",
            if invalid {
                "INVALID_RESPONSE"
            } else {
                "MISSING_MODEL"
            },
        ));
    };
    let parsed = resolve_app_play_model_with(transport, &model, vid, &options.parse, deadline)?;
    Ok((parsed, siblings))
}

fn is_route_reject(error: &AppError) -> bool {
    ["EMPTY_RESPONSE", "MISSING_MODEL", "BUSINESS_REJECTED"].contains(&error.code.as_str())
}

fn is_device_risk(error: &AppError) -> bool {
    if error.code == "EMPTY_RESPONSE" {
        return true;
    }
    if error.code == "BUSINESS_REJECTED" && error.business_code == Some(110001) {
        return true;
    }
    error.status == Some(403) || error.status == Some(429)
}

fn is_host_error(error: &AppError) -> bool {
    if let Some(status) = error.status {
        if status >= 500 || status == 408 {
            return true;
        }
    }
    [
        "ETIMEDOUT",
        "ECONNABORTED",
        "ECONNRESET",
        "ECONNREFUSED",
        "ENOTFOUND",
        "EAI_AGAIN",
        "ERR_NETWORK",
        "EMPTY_RESPONSE",
    ]
    .contains(&error.code.as_str())
}

pub struct AppRaceSource {
    host_picker: HostPicker,
    device_pool: SpareDevicePool,
    route_kinds: Vec<String>,
    hedge_delays_ms: Vec<u64>,
    budget_ms: u64,
    route_cooldown_ms: i64,
    model_cache_ttl_ms: i64,
    model_cache_max: usize,
    winning_route_kind: String,
    winning_route_hits: u64,
    route_cooldown_until: HashMap<String, i64>,
    model_cache: HashMap<String, CachedModel>,
    cache_order: Vec<String>,
    registration_counter: usize,
}

impl AppRaceSource {
    pub fn new() -> Self {
        Self {
            host_picker: HostPicker::default_hosts(),
            device_pool: SpareDevicePool::default_pool(),
            route_kinds: DEFAULT_ROUTE_KINDS.iter().map(|s| s.to_string()).collect(),
            hedge_delays_ms: DEFAULT_HEDGE_DELAYS_MS.to_vec(),
            budget_ms: 11000,
            route_cooldown_ms: DEFAULT_ROUTE_COOLDOWN_MS as i64,
            model_cache_ttl_ms: DEFAULT_MODEL_CACHE_TTL_MS as i64,
            model_cache_max: DEFAULT_MODEL_CACHE_MAX,
            winning_route_kind: String::new(),
            winning_route_hits: 0,
            route_cooldown_until: HashMap::new(),
            model_cache: HashMap::new(),
            cache_order: Vec::new(),
            registration_counter: 0,
        }
    }

    pub fn reset(&mut self) {
        self.host_picker.reset();
        self.device_pool.reset();
        self.route_cooldown_until.clear();
        self.model_cache.clear();
        self.cache_order.clear();
        self.winning_route_kind.clear();
        self.winning_route_hits = 0;
        self.registration_counter = 0;
    }

    pub fn cache_len(&self) -> usize {
        self.model_cache.len()
    }

    pub fn host_order(&mut self, kind: &str, now: u64) -> Vec<String> {
        self.host_picker.order(kind, now)
    }

    pub fn device_pool_size(&self) -> usize {
        self.device_pool.size()
    }

    fn cache_key(content_type: &str, vid: &str) -> String {
        format!("{content_type}:{vid}")
    }

    fn read_cache(&mut self, content_type: &str, vid: &str, now: i64) -> Option<CachedModel> {
        let key = Self::cache_key(content_type, vid);
        let expired = self
            .model_cache
            .get(&key)
            .map(|e| e.expires_at <= now)
            .unwrap_or(false);
        if expired {
            self.model_cache.remove(&key);
            self.cache_order.retain(|k| k != &key);
            return None;
        }
        self.model_cache.get(&key).cloned()
    }

    fn write_cache(
        &mut self,
        content_type: &str,
        vid: &str,
        model: Value,
        route_kind: &str,
        host: &str,
        now: i64,
    ) {
        if !model.is_object() {
            return;
        }
        let key = Self::cache_key(content_type, vid);
        if self.model_cache.len() >= self.model_cache_max && !self.model_cache.contains_key(&key) {
            if let Some(oldest) = self.cache_order.first().cloned() {
                self.cache_order.remove(0);
                self.model_cache.remove(&oldest);
            }
        }
        self.model_cache.remove(&key);
        self.cache_order.retain(|k| k != &key);
        self.model_cache.insert(
            key.clone(),
            CachedModel {
                model,
                route_kind: route_kind.to_string(),
                host: host.to_string(),
                expires_at: now + self.model_cache_ttl_ms,
            },
        );
        self.cache_order.push(key);
    }

    fn remove_cache(&mut self, content_type: &str, vid: &str) {
        let key = Self::cache_key(content_type, vid);
        self.model_cache.remove(&key);
        self.cache_order.retain(|k| k != &key);
    }

    fn register_identity(&mut self) -> Value {
        self.registration_counter += 1;
        identity_to_value(&Identity::random_ids(self.registration_counter))
    }

    fn is_route_cooling(&self, kind: &str, now: i64) -> bool {
        self.route_cooldown_until.get(kind).copied().unwrap_or(0) > now
    }

    fn pick_plan(&mut self, prefer_batch: bool, now: i64) -> Vec<Candidate> {
        let base_order: Vec<String> = if !self.winning_route_kind.is_empty() {
            let winner = self.winning_route_kind.clone();
            std::iter::once(winner.clone())
                .chain(self.route_kinds.iter().filter(|k| **k != winner).cloned())
                .collect()
        } else {
            self.route_kinds.clone()
        };
        let healthy: Vec<String> = base_order
            .iter()
            .filter(|k| !self.is_route_cooling(k, now))
            .cloned()
            .collect();
        let cooling: Vec<String> = base_order
            .iter()
            .filter(|k| self.is_route_cooling(k, now))
            .cloned()
            .collect();
        let batch_capable = |kind: &str| kind == "preload" || kind == "player";
        let sort_batch = |list: Vec<String>| -> Vec<String> {
            if !prefer_batch
                || (!self.winning_route_kind.is_empty() && !batch_capable(&self.winning_route_kind))
            {
                return list;
            }
            let mut first: Vec<String> =
                list.iter().filter(|k| batch_capable(k)).cloned().collect();
            let second: Vec<String> = list.iter().filter(|k| !batch_capable(k)).cloned().collect();
            if first.is_empty() {
                list
            } else {
                first.extend(second);
                first
            }
        };
        let ordered_healthy = sort_batch(healthy);
        let ordered_cooling = sort_batch(cooling);
        let mut plan: Vec<Candidate> = Vec::new();
        let mut used_pairs: HashSet<String> = HashSet::new();
        let mut used_hosts: HashSet<String> = HashSet::new();
        let mut push_route = |kind: &str,
                              picker: &mut HostPicker,
                              plan: &mut Vec<Candidate>,
                              used_hosts: &mut HashSet<String>,
                              used_pairs: &mut HashSet<String>|
         -> bool {
            let hosts: Vec<String> = picker.order(kind, now as u64);
            let chosen = hosts
                .iter()
                .find(|h| !used_hosts.contains(*h) && !used_pairs.contains(&format!("{kind}:{h}")))
                .or_else(|| {
                    hosts
                        .iter()
                        .find(|h| !used_pairs.contains(&format!("{kind}:{h}")))
                })
                .or_else(|| hosts.first())
                .cloned();
            let Some(host) = chosen else { return false };
            let pair = format!("{kind}:{host}");
            if used_pairs.contains(&pair) {
                return false;
            }
            used_hosts.insert(host.clone());
            used_pairs.insert(pair);
            plan.push(Candidate {
                kind: kind.to_string(),
                host,
            });
            true
        };
        if self.winning_route_kind == "video_tab"
            && self.winning_route_hits >= 1
            && ordered_healthy.contains(&"video_tab".to_string())
        {
            for _ in 0..3 {
                if plan.len() >= 3 {
                    break;
                }
                if !push_route(
                    "video_tab",
                    &mut self.host_picker,
                    &mut plan,
                    &mut used_hosts,
                    &mut used_pairs,
                ) {
                    break;
                }
            }
        }
        for kind in &ordered_healthy {
            if plan.len() >= 3 {
                break;
            }
            push_route(
                kind,
                &mut self.host_picker,
                &mut plan,
                &mut used_hosts,
                &mut used_pairs,
            );
        }
        if !ordered_healthy.is_empty() {
            let mut guard = 0;
            while plan.len() < 3 && guard < 6 {
                let kind = &ordered_healthy[guard % ordered_healthy.len()];
                guard += 1;
                if !push_route(
                    kind,
                    &mut self.host_picker,
                    &mut plan,
                    &mut used_hosts,
                    &mut used_pairs,
                ) {
                    break;
                }
            }
        }
        for kind in &ordered_cooling {
            if plan.len() >= 3 {
                break;
            }
            push_route(
                kind,
                &mut self.host_picker,
                &mut plan,
                &mut used_hosts,
                &mut used_pairs,
            );
        }
        plan
    }

    pub fn fetch_play_url<T: HttpTransport + 'static>(
        &mut self,
        transport: Arc<T>,
        raw_vid: &str,
        options: &RaceOptions,
    ) -> Result<Value, AppError> {
        let vid = raw_vid.trim().to_string();
        if vid.is_empty() || vid.len() > 30 || !vid.bytes().all(|b| b.is_ascii_digit()) {
            return Err(AppError::new("红果视频编号无效", "INVALID_OPTIONS"));
        }
        let content_type = if options.content_type.is_empty() {
            "1004".to_string()
        } else {
            options.content_type.clone()
        };
        let budget = options.budget_ms.unwrap_or(self.budget_ms).max(2000) as i64;
        let start = now_ms();
        let deadline = start + budget;
        if !options.bypass_cache {
            if let Some(cached) = self.read_cache(&content_type, &vid, start) {
                match resolve_app_play_model_with(
                    transport.as_ref(),
                    &cached.model,
                    &vid,
                    &options.parse,
                    deadline,
                ) {
                    Ok(mut parsed) => {
                        parsed["source"] = json!("app");
                        parsed["sourceProvider"] = json!("app_race");
                        parsed["raceRoute"] = json!(if cached.route_kind.is_empty() {
                            "cache"
                        } else {
                            cached.route_kind.as_str()
                        });
                        parsed["raceHost"] = json!(cached.host);
                        parsed["raceBatchHit"] = json!(true);
                        return Ok(parsed);
                    }
                    Err(_) => self.remove_cache(&content_type, &vid),
                }
            }
        }
        let mut batch_list = vec![vid.clone()];
        if !options.batch_vids.is_empty() {
            for raw in &options.batch_vids {
                let v = match raw {
                    Value::String(s) => s.trim().to_string(),
                    Value::Null => String::new(),
                    other => other.to_string().trim().to_string(),
                };
                if !v.is_empty()
                    && v.len() <= 30
                    && v.bytes().all(|b| b.is_ascii_digit())
                    && !batch_list.contains(&v)
                {
                    batch_list.push(v);
                }
            }
            batch_list.truncate(8);
        }
        let plan = self.pick_plan(batch_list.len() > 1, start);
        if plan.is_empty() {
            return Err(AppError::new(
                "未配置可用的竞速节点",
                "NO_COMPATIBLE_SOURCE",
            ));
        }
        let mut identities: Vec<Identity> = Vec::new();
        let mut used_devices: Vec<usize> = Vec::new();
        let mut slots: Vec<usize> = Vec::new();
        for _ in &plan {
            let acquired = self
                .device_pool
                .acquire(-1, &used_devices, start as u64, || {
                    self.registration_counter += 1;
                    Ok(identity_to_value(&Identity::random_ids(
                        self.registration_counter,
                    )))
                });
            match acquired {
                Ok((slot, value)) => {
                    used_devices.push(slot);
                    slots.push(slot);
                    identities.push(identity_from_value(&value));
                }
                Err(error) => return Err(AppError::new(&error, "DEVICE_REGISTRATION_FAILED")),
            }
        }
        let (tx, rx) = mpsc::channel::<CandidateMessage>();
        let batch_values = options.batch_vids.clone();
        let shared_options = Arc::new(options.clone());
        let plan_shared = Arc::new(plan.clone());
        for (index, candidate) in plan.iter().enumerate() {
            let tx = tx.clone();
            let transport = transport.clone();
            let candidate = candidate.clone();
            let identity = identities[index].clone();
            let vid = vid.clone();
            let content_type = content_type.clone();
            let batch_values = batch_values.clone();
            let options_for_thread = shared_options.clone();
            let plan_for_thread = plan_shared.clone();
            let delay = self
                .hedge_delays_ms
                .get(index)
                .copied()
                .unwrap_or((index as u64) * 500);
            std::thread::spawn(move || {
                if delay > 0 {
                    std::thread::sleep(Duration::from_millis(delay));
                }
                let outcome = (|| -> Result<(Value, Vec<(String, Value)>), AppError> {
                    let request = build_race_request(
                        &candidate.kind,
                        &identity,
                        &vid,
                        &content_type,
                        &candidate.host,
                        if batch_values.is_empty() {
                            None
                        } else {
                            Some(&batch_values)
                        },
                        now_ms(),
                    )
                    .map_err(|e| AppError::new(&e, "INVALID_OPTIONS"))?;
                    let response = crate::app_runtime::request_json_with_public(
                        &transport,
                        &request,
                        deadline,
                        2 * 1024 * 1024,
                    )?;
                    parse_entries_and_resolve(
                        &transport,
                        &response,
                        &vid,
                        &content_type,
                        &options_for_thread,
                        deadline,
                    )
                })();
                let _ = tx.send(CandidateMessage { index, outcome });
                let _ = plan_for_thread;
            });
        }
        drop(tx);
        let mut last_error: Option<AppError> = None;
        let mut received = 0usize;
        while received < plan.len() {
            let Ok(message) = rx.recv() else { break };
            received += 1;
            let candidate = &plan[message.index];
            let slot = slots[message.index];
            match message.outcome {
                Ok((mut parsed, siblings)) => {
                    for (sibling_vid, model) in siblings {
                        self.write_cache(
                            &content_type,
                            &sibling_vid,
                            model,
                            &candidate.kind,
                            &candidate.host,
                            now_ms(),
                        );
                    }
                    let elapsed = ((now_ms() - start).max(1)) as f64;
                    self.host_picker.mark_good(&candidate.host, Some(elapsed));
                    self.device_pool.mark_good(slot);
                    self.route_cooldown_until.remove(&candidate.kind);
                    self.winning_route_kind = candidate.kind.clone();
                    if candidate.kind == "video_tab" {
                        self.winning_route_hits += 1;
                    } else {
                        self.winning_route_hits = 0;
                    }
                    parsed["source"] = json!("app");
                    parsed["sourceProvider"] = json!("app_race");
                    parsed["raceRoute"] = json!(candidate.kind);
                    parsed["raceHost"] = json!(candidate.host);
                    return Ok(parsed);
                }
                Err(error) => {
                    for sibling_vid in &batch_list[1..] {
                        let _ = sibling_vid;
                    }
                    let v5_route_rejected =
                        error.code == "EMPTY_RESPONSE" && candidate.kind != "video_tab";
                    if is_host_error(&error) && !v5_route_rejected {
                        self.host_picker.mark_bad(&candidate.host, now_ms() as u64);
                    }
                    if is_device_risk(&error) && !v5_route_rejected {
                        self.device_pool.mark_bad(slot, true, now_ms() as u64);
                    }
                    if is_route_reject(&error) {
                        self.route_cooldown_until
                            .insert(candidate.kind.clone(), now_ms() + self.route_cooldown_ms);
                    }
                    last_error = Some(error);
                }
            }
        }
        Err(last_error.unwrap_or_else(|| AppError::new("App 多节点竞速全部失败", "EMPTY_RESPONSE")))
    }
}

impl Default for AppRaceSource {
    fn default() -> Self {
        Self::new()
    }
}

fn race_default() -> &'static Mutex<AppRaceSource> {
    static SOURCE: std::sync::OnceLock<Mutex<AppRaceSource>> = std::sync::OnceLock::new();
    SOURCE.get_or_init(|| Mutex::new(AppRaceSource::new()))
}

pub fn fetch_app_race_play_url<T: HttpTransport + 'static>(
    transport: Arc<T>,
    vid: &str,
    options: &RaceOptions,
) -> Result<Value, AppError> {
    let mut source = race_default().lock().unwrap_or_else(|p| p.into_inner());
    source.fetch_play_url(transport, vid, options)
}

pub fn reset_app_race_source() {
    race_default()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .reset();
}

#[cfg(test)]
mod tests {
    use super::*;
    use hg_net::http::HttpResponse;

    struct DelayedMock {
        delay_ms: u64,
        fail_hosts: Vec<String>,
        responses: Mutex<HashMap<String, String>>,
        requests: Mutex<Vec<HttpRequest>>,
    }
    impl HttpTransport for DelayedMock {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
            self.requests.lock().unwrap().push(request.clone());
            let host = url::Url::parse(&request.url)
                .ok()
                .and_then(|u| u.host_str().map(|s| s.to_string()))
                .unwrap_or_default();
            if self.fail_hosts.contains(&host) {
                std::thread::sleep(Duration::from_millis(self.delay_ms));
                return Ok(HttpResponse {
                    status: 503,
                    headers: Default::default(),
                    body: Vec::new(),
                    final_url: request.url.clone(),
                });
            }
            let body = self
                .responses
                .lock()
                .unwrap()
                .get(&host)
                .cloned()
                .unwrap_or_default();
            Ok(HttpResponse {
                status: 200,
                headers: Default::default(),
                body: body.into_bytes(),
                final_url: request.url.clone(),
            })
        }
    }

    #[test]
    fn race_prefers_healthy_edge_caches_siblings_and_rotates_bad_host() {
        let mut source = AppRaceSource::new();
        source.route_kinds = vec!["video_tab".into()];
        source.hedge_delays_ms = vec![0, 100, 200];
        let fast_host = "api5-normal-sinfonlineb.fqnovel.com";
        let slow_host = "api5-normal-sinfonlinea.fqnovel.com";
        // Model for vid 42 and sibling vid 43 returned from first healthy host.
        let model42 = json!({"video_id": "42", "video_duration": 9.0, "video_list": {
            "v": {"main_url": "https://v3.qznovelvod.com/42.mp4", "codec_type": "h264", "vwidth": 720, "vheight": 1280, "bitrate": 100, "encrypt": false}
        }}).to_string();
        let model43 = json!({"video_id": "43", "video_duration": 9.0, "video_list": {
            "v": {"main_url": "https://v3.qznovelvod.com/43.mp4", "codec_type": "h264", "vwidth": 720, "vheight": 1280, "bitrate": 100, "encrypt": false}
        }}).to_string();
        let response = json!({"code": 0, "data": {"1004": {
            "42": {"video_model": model42}, "43": {"video_model": model43}
        }}})
        .to_string();
        let mock = Arc::new(DelayedMock {
            delay_ms: 250,
            fail_hosts: vec![slow_host.to_string()],
            responses: Mutex::new(HashMap::from([(fast_host.to_string(), response)])),
            requests: Mutex::new(Vec::new()),
        });
        let options = RaceOptions {
            batch_vids: vec![json!("43")],
            ..RaceOptions::default()
        };
        let result = source.fetch_play_url(mock.clone(), "42", &options).unwrap();
        assert_eq!(result["url"], "https://v3.qznovelvod.com/42.mp4");
        assert_eq!(result["raceHost"], fast_host);
        assert_eq!(result["sourceProvider"], "app_race");
        assert_eq!(source.cache_len(), 2);
        // Second episode is served from sibling cache without a network call.
        let before = mock.requests.lock().unwrap().len();
        let cached = source
            .fetch_play_url(mock.clone(), "43", &RaceOptions::default())
            .unwrap();
        assert_eq!(cached["raceBatchHit"], true);
        assert_eq!(cached["url"], "https://v3.qznovelvod.com/43.mp4");
        assert_eq!(mock.requests.lock().unwrap().len(), before);
    }

    #[test]
    fn race_all_failures_set_route_cooldown_and_errors() {
        let mut source = AppRaceSource::new();
        source.route_kinds = vec!["model".into()];
        source.hedge_delays_ms = vec![0, 0, 0];
        let mock = Arc::new(DelayedMock {
            delay_ms: 0,
            fail_hosts: vec![],
            responses: Mutex::new(HashMap::new()),
            requests: Mutex::new(Vec::new()),
        });
        let error = source
            .fetch_play_url(mock.clone(), "42", &RaceOptions::default())
            .unwrap_err();
        assert_eq!(error.code, "EMPTY_RESPONSE");
        assert!(
            source
                .route_cooldown_until
                .get("model")
                .copied()
                .unwrap_or(0)
                > 0
        );
        assert!(source
            .fetch_play_url(mock, "bad", &RaceOptions::default())
            .unwrap_err()
            .message
            .contains("无效"));
    }

    #[test]
    fn race_identity_uses_profile_fields_and_reset_clears_health_and_cooldowns() {
        let identity = identity_from_value(&json!({
            "device_id": "7000000000000000001",
            "iid": "7000000000000000002",
            "cdid": "00000000-0000-4000-8000-000000000003",
            "profile_id": "samsung-sm-s9280"
        }));
        assert_eq!(identity.device_model, "SM-S9280");
        assert_eq!(identity.device_brand, "samsung");
        assert_eq!(identity.device_manufacturer, "samsung");
        assert_eq!(identity.os_version, "14");
        assert_eq!(identity.os_api, 34);
        assert_eq!(identity.density_dpi, 560);
        assert_eq!(identity.resolution, "1440x3120");
        assert_eq!(identity.build_id, "UP1A.231005.007");

        let mut source = AppRaceSource::new();
        source.route_kinds = vec!["video_tab".into()];
        let first_host = "api5-normal-sinfonlineb.fqnovel.com";
        source.host_picker.mark_bad(first_host, 1000);
        assert_ne!(source.host_order("video_tab", 1000)[0], first_host);
        source
            .device_pool
            .acquire(-1, &[], 1000, || Ok(identity_to_value(&identity)))
            .unwrap();
        assert_eq!(source.device_pool_size(), 1);
        source
            .route_cooldown_until
            .insert("video_tab".into(), 99_999);
        source.write_cache(
            "1004",
            "42",
            json!({"video_id": "42", "video_list": {}}),
            "video_tab",
            first_host,
            1000,
        );
        source.winning_route_kind = "video_tab".into();
        source.winning_route_hits = 3;
        source.registration_counter = 9;

        source.reset();

        assert_eq!(source.device_pool_size(), 0);
        assert_eq!(source.cache_len(), 0);
        assert!(!source.route_cooldown_until.contains_key("video_tab"));
        assert!(source.winning_route_kind.is_empty());
        assert_eq!(source.winning_route_hits, 0);
        assert_eq!(source.registration_counter, 0);
        assert_eq!(source.host_order("video_tab", 1000)[0], first_host);
    }
}
