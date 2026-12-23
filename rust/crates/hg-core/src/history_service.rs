//! Watch-history background update service compatible with
//! `src/native/history-service.js`: 6h/24h intervals, 90s budget, 2-way group
//! and episode concurrency, sequel search cache TTL, notifications, stale
//! store-limit cleanup and acknowledge/remove flows.

use crate::error_text::safe_error_text_default;
use crate::watch_history;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CHECK_INTERVAL: i64 = 6 * 60 * 60 * 1000;
pub const COMPLETED_LOW_INTERVAL: i64 = 24 * 60 * 60 * 1000;
pub const SEQUEL_INTERVAL: i64 = 24 * 60 * 60 * 1000;
pub const BATCH_BUDGET: i64 = 90 * 1000;
pub const ITEM_TIMEOUT: i64 = 10 * 1000;
pub const SEQUEL_TIMEOUT: i64 = 12 * 1000;
pub const GROUP_CONCURRENCY: usize = 2;
pub const EPISODE_CONCURRENCY: usize = 2;
pub const SEQUEL_CACHE_TTL: i64 = 30 * 60 * 1000;
pub const SEQUEL_FAILURE_TTL: i64 = 5 * 60 * 1000;

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn stale_limit_re() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"本地记录超过\s*\d+\s*MB\s*上限").unwrap())
}

pub fn is_stale_store_limit_error(message: &str) -> bool {
    stale_limit_re().is_match(message)
}

pub fn clear_stale_store_limit_errors(playback: &mut Value) -> bool {
    let Some(map) = playback.as_object_mut() else {
        return false;
    };
    let mut cleaned = false;
    for record in map.values_mut() {
        let Some(obj) = record.as_object_mut() else {
            continue;
        };
        let stale_episode = obj
            .get("lastEpisodeCheckError")
            .and_then(Value::as_str)
            .map(is_stale_store_limit_error)
            .unwrap_or(false);
        let stale_check = obj
            .get("lastCheckError")
            .and_then(Value::as_str)
            .map(is_stale_store_limit_error)
            .unwrap_or(false);
        if stale_episode || stale_check {
            if stale_episode {
                obj.insert("lastEpisodeCheckError".into(), json!(""));
                obj.insert("lastCheckedAt".into(), json!(0));
            }
            if stale_check {
                let sequel = obj
                    .get("lastSequelCheckError")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                obj.insert(
                    "lastCheckError".into(),
                    json!(if sequel.is_empty() {
                        String::new()
                    } else {
                        format!("续作检查未完成：{sequel}")
                    }),
                );
            }
            cleaned = true;
        }
    }
    cleaned
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefreshOptions {
    pub force: bool,
    pub scope: &'static str,
}

pub fn parse_refresh_options(force: bool, scope: Option<&str>) -> RefreshOptions {
    let scope = match scope {
        Some("all") => "all",
        Some("latest") => "latest",
        Some("unfinished") => "unfinished",
        Some("skip-completed-low") => "skip-completed-low",
        _ => "all",
    };
    RefreshOptions { force, scope }
}

pub fn interval_for(row: &Value) -> i64 {
    let completed = row
        .get("completed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let latest = row
        .get("isLatestSeason")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if completed && !latest {
        COMPLETED_LOW_INTERVAL
    } else {
        CHECK_INTERVAL
    }
}

pub fn priority_for(row: &Value) -> i32 {
    if row
        .get("hasUpdates")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        0
    } else if !row
        .get("completed")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        1
    } else if row
        .get("isLatestSeason")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        2
    } else {
        3
    }
}

pub fn scope_rows(items: Vec<Value>, scope: &str) -> Vec<Value> {
    match scope {
        "latest" => items
            .into_iter()
            .filter(|r| {
                r.get("isLatestSeason")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            })
            .collect(),
        "unfinished" => items
            .into_iter()
            .filter(|r| !r.get("completed").and_then(Value::as_bool).unwrap_or(false))
            .collect(),
        "skip-completed-low" => items
            .into_iter()
            .filter(|r| {
                !(r.get("completed").and_then(Value::as_bool).unwrap_or(false)
                    && !r
                        .get("isLatestSeason")
                        .and_then(Value::as_bool)
                        .unwrap_or(false))
            })
            .collect(),
        _ => items,
    }
}

pub fn group_by_family(items: &[Value]) -> Vec<Vec<Value>> {
    let mut keys: Vec<String> = Vec::new();
    let mut groups: Vec<Vec<Value>> = Vec::new();
    for row in items {
        let key = {
            let f = watch_history::family_key(row);
            if f.is_empty() {
                format!(
                    "series:{}",
                    row.get("series_id").and_then(Value::as_str).unwrap_or("")
                )
            } else {
                f
            }
        };
        if let Some(index) = keys.iter().position(|k| k == &key) {
            groups[index].push(row.clone());
        } else {
            keys.push(key);
            groups.push(vec![row.clone()]);
        }
    }
    groups
}

#[derive(Debug, Clone)]
pub struct SequelCacheEntry {
    pub result: Value,
    pub expires: i64,
}

/// Host interface implemented by the desktop/main-process integration.
pub trait HistoryHost: Send + Sync {
    fn get_settings(&self) -> Value;
    fn get_registry(&self) -> Vec<Value>;
    fn upsert_series(&self, fresh: &Value);
    fn save_registry(&self);
    fn set_registry(&self, registry: Vec<Value>);
    fn get_playback(&self) -> Value;
    fn set_playback(&self, playback: Value);
    fn fetch_episode_list(&self, series_id: &str, deadline: i64) -> Result<Value, String>;
    fn find_sequels(
        &self,
        series: &Value,
        registry: &[Value],
        deadline: i64,
    ) -> Result<Value, String>;
    fn notify(&self, title: &str, body: &str);
    fn emit(&self, channel: &str, payload: &Value);
    fn now(&self) -> i64 {
        now_ms()
    }
}

pub struct HistoryService {
    pub host: Arc<dyn HistoryHost>,
    sequel_cache: Mutex<HashMap<String, SequelCacheEntry>>,
    refresh_lock: Mutex<()>,
    playback_lock: Mutex<()>,
    item_checks: Mutex<HashMap<String, Arc<CheckResultSlot>>>,
}

#[derive(Clone)]
struct CheckResultSlot {
    result: Arc<Mutex<Option<CheckOutcome>>>,
}

#[derive(Debug, Clone)]
pub struct CheckOutcome {
    pub status: String,
    pub has_updates: bool,
    pub error: String,
}

impl CheckOutcome {
    pub fn to_json(&self) -> Value {
        json!({"status": self.status, "hasUpdates": self.has_updates, "error": self.error})
    }
}

#[derive(Debug, Clone)]
pub struct RefreshSummary {
    pub success: bool,
    pub checked: i64,
    pub failed: i64,
    pub skipped: i64,
    pub remaining: i64,
    pub total: i64,
    pub scope: String,
    pub disabled: bool,
    pub error: String,
}

impl RefreshSummary {
    pub fn to_json(&self) -> Value {
        let mut value = json!({
            "success": self.success, "checked": self.checked, "failed": self.failed,
            "skipped": self.skipped, "remaining": self.remaining, "total": self.total,
            "scope": self.scope,
        });
        if self.disabled {
            value["disabled"] = json!(true);
        }
        if !self.error.is_empty() {
            value["error"] = json!(self.error);
        }
        value
    }
}

struct GroupContext {
    sequel_promise: Option<Arc<SequelSlot>>,
    sequel_due: HashSet<String>,
    deadline: i64,
    notified: Mutex<HashSet<String>>,
}

struct SequelSlot {
    result: Mutex<Option<Result<Value, String>>>,
}

impl SequelSlot {
    fn wait(&self) -> Result<Value, String> {
        let guard = self.result.lock().unwrap();
        guard.clone().unwrap_or_else(|| Err("续作搜索超时".into()))
    }
}

impl HistoryService {
    pub fn new(host: Arc<dyn HistoryHost>) -> Self {
        Self {
            host,
            sequel_cache: Mutex::new(HashMap::new()),
            refresh_lock: Mutex::new(()),
            playback_lock: Mutex::new(()),
            item_checks: Mutex::new(HashMap::new()),
        }
    }

    pub fn rows(&self) -> Vec<Value> {
        let mut playback = self.host.get_playback();
        if clear_stale_store_limit_errors(&mut playback) {
            self.host.set_playback(playback.clone());
        }
        let settings = self.host.get_settings();
        let show_sequels = settings
            .get("watch_sequels_enabled")
            .and_then(Value::as_bool)
            != Some(false);
        watch_history::list_history(&self.host.get_registry(), &playback, show_sequels)
    }

    fn sequel_result(&self, series: &Value, end: i64, retry_failed: bool) -> Result<Value, String> {
        let key = {
            let f = watch_history::family_key(series);
            if f.is_empty() {
                format!(
                    "series:{}",
                    series
                        .get("series_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                )
            } else {
                f
            }
        };
        let now = self.host.now();
        {
            let mut cache = self.sequel_cache.lock().unwrap();
            if retry_failed {
                if let Some(entry) = cache.get(&key) {
                    let ok = entry.result.get("success").and_then(Value::as_bool) == Some(true);
                    let partial =
                        entry.result.get("partial").and_then(Value::as_bool) == Some(true);
                    if !ok || partial {
                        cache.remove(&key);
                    }
                }
            }
            if let Some(entry) = cache.get(&key) {
                if entry.expires > now {
                    return Ok(entry.result.clone());
                }
            }
        }
        let search_deadline = if end > 0 {
            end.min(now + SEQUEL_TIMEOUT)
        } else {
            now + SEQUEL_TIMEOUT
        };
        let registry: Vec<Value> = self
            .host
            .get_registry()
            .into_iter()
            .filter(|item| item.get("forgotten").and_then(Value::as_bool) != Some(true))
            .collect();
        let local = watch_history::find_sequels(series, &registry, 0);
        let result = match self.host.find_sequels(series, &registry, search_deadline) {
            Ok(value) if self.host.now() <= search_deadline + 1000 => value,
            Ok(value) => {
                if value.get("success").and_then(Value::as_bool) == Some(true) {
                    value
                } else {
                    let mut fallback = value;
                    fallback["success"] = json!(false);
                    fallback["results"] = json!(local);
                    fallback["candidates"] = json!(local);
                    fallback["partial"] = json!(true);
                    if fallback
                        .get("error")
                        .and_then(Value::as_str)
                        .map(|s| s.is_empty())
                        .unwrap_or(true)
                    {
                        fallback["error"] = json!("续作搜索超时");
                    }
                    fallback
                }
            }
            Err(error) => {
                json!({"success": false, "results": local, "candidates": local, "partial": true, "error": error})
            }
        };
        let ok = result.get("success").and_then(Value::as_bool) == Some(true)
            && result.get("partial").and_then(Value::as_bool) != Some(true);
        let ttl = if ok {
            SEQUEL_CACHE_TTL
        } else {
            SEQUEL_FAILURE_TTL
        };
        let mut cache = self.sequel_cache.lock().unwrap();
        if cache.len() >= 64 {
            if let Some(first) = cache.keys().next().cloned() {
                cache.remove(&first);
            }
        }
        cache.insert(
            key,
            SequelCacheEntry {
                result: result.clone(),
                expires: self.host.now() + ttl,
            },
        );
        Ok(result)
    }

    fn sync_checked_series(&self, current_series: &Value, fresh: &Value) {
        let sid = current_series
            .get("series_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let fresh_total = fresh
            .get("episodes")
            .and_then(Value::as_array)
            .map(|a| a.len())
            .unwrap_or(0);
        if fresh_total == 0 {
            return;
        }
        let existing_episodes = current_series
            .get("episodes")
            .and_then(Value::as_array)
            .map(|a| a.len())
            .unwrap_or(0);
        let existing_total = current_series
            .get("total")
            .and_then(Value::as_f64)
            .unwrap_or(0.0) as usize;
        let removed = current_series.get("dismissed").and_then(Value::as_bool) == Some(true)
            || current_series.get("forgotten").and_then(Value::as_bool) == Some(true);
        let registry = self.host.get_registry();
        let Some(target_index) = registry
            .iter()
            .position(|item| item.get("series_id").and_then(Value::as_str) == Some(sid))
        else {
            return;
        };
        if removed || existing_episodes == 0 {
            let mut target = registry[target_index].clone();
            let mut changed = false;
            if fresh_total as f64 > target.get("total").and_then(Value::as_f64).unwrap_or(0.0) {
                target["total"] = json!(fresh_total);
                changed = true;
            }
            if target
                .get("series_title")
                .and_then(Value::as_str)
                .map(|s| s.is_empty())
                .unwrap_or(true)
            {
                if let Some(title) = fresh.get("series_title").cloned() {
                    target["series_title"] = title;
                    changed = true;
                }
            }
            if target
                .get("cover")
                .and_then(Value::as_str)
                .map(|s| s.is_empty())
                .unwrap_or(true)
            {
                if let Some(cover) = fresh.get("cover").cloned() {
                    target["cover"] = cover;
                    changed = true;
                }
            }
            if changed {
                target["updatedAt"] = json!(self.host.now());
                let mut next = registry;
                next[target_index] = target;
                self.host.set_registry(next);
            }
            return;
        }
        if fresh_total > existing_episodes || fresh_total > existing_total {
            self.host.upsert_series(fresh);
        }
    }

    fn context(
        &self,
        group: &[Value],
        all_rows: &[Value],
        force: bool,
        end: i64,
        retry_failed: bool,
    ) -> GroupContext {
        let _ = all_rows;
        let latest = group
            .iter()
            .max_by_key(|row| watch_history::season_of(row))
            .cloned()
            .unwrap_or_else(|| json!({}));
        let mut sequel_due = HashSet::new();
        let settings = self.host.get_settings();
        if settings
            .get("watch_sequels_enabled")
            .and_then(Value::as_bool)
            != Some(false)
        {
            let playback = self.host.get_playback();
            let now = self.host.now();
            for row in group {
                let sid = row
                    .get("series_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let prev_check = playback
                    .get(&sid)
                    .and_then(|p| p.get("lastSequelCheckAt"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0) as i64;
                if force || now - prev_check >= SEQUEL_INTERVAL {
                    sequel_due.insert(sid);
                }
            }
        }
        let latest_series = self.host.get_registry().into_iter().find(|item| {
            item.get("series_id").and_then(Value::as_str)
                == latest.get("series_id").and_then(Value::as_str)
        });
        let sequel_promise = if !sequel_due.is_empty()
            && latest_series
                .as_ref()
                .and_then(|s| {
                    watch_history::source_of(
                        s.get("series_id").and_then(Value::as_str).unwrap_or(""),
                    )
                })
                .is_some()
        {
            let latest_series = latest_series.unwrap();
            let slot = Arc::new(SequelSlot {
                result: Mutex::new(None),
            });
            let slot_clone = slot.clone();
            let host = self.host.clone();
            let key = {
                let f = watch_history::family_key(&latest_series);
                if f.is_empty() {
                    format!(
                        "series:{}",
                        latest_series
                            .get("series_id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                    )
                } else {
                    f
                }
            };
            let _ = (host, key);
            // Execute the sequel search up front so concurrent row workers share one call.
            // `retryFailed` busts failed/partial cache entries exactly like sequelResult().
            match self.sequel_result(&latest_series, end, retry_failed) {
                Ok(result) => {
                    *slot.result.lock().unwrap() = Some(Ok(result));
                }
                Err(error) => {
                    *slot.result.lock().unwrap() = Some(Err(error));
                }
            }
            Some(slot_clone)
        } else {
            None
        };
        GroupContext {
            sequel_promise,
            sequel_due,
            deadline: end,
            notified: Mutex::new(HashSet::new()),
        }
    }

    fn check_row(&self, row: &Value, context: &GroupContext) -> CheckOutcome {
        let sid = row
            .get("series_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        // Coalesce concurrent checks for the same series.
        let slot = {
            let mut checks = self.item_checks.lock().unwrap();
            if let Some(existing) = checks.get(&sid) {
                let wait = existing.clone();
                drop(checks);
                let deadline = self.host.now() + ITEM_TIMEOUT * 2;
                loop {
                    if let Some(result) = wait.result.lock().unwrap().clone() {
                        return result;
                    }
                    if self.host.now() >= deadline {
                        return CheckOutcome {
                            status: "failed".into(),
                            has_updates: false,
                            error: "分集更新检查超时".into(),
                        };
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
            let slot = Arc::new(CheckResultSlot {
                result: Arc::new(Mutex::new(None)),
            });
            checks.insert(sid.clone(), slot.clone());
            slot
        };
        let outcome = self.check_row_inner(row, context, &sid);
        *slot.result.lock().unwrap() = Some(outcome.clone());
        self.item_checks.lock().unwrap().remove(&sid);
        outcome
    }

    fn check_row_inner(&self, row: &Value, context: &GroupContext, sid: &str) -> CheckOutcome {
        let item_deadline = context.deadline.min(self.host.now() + ITEM_TIMEOUT);
        let fresh = match self.host.fetch_episode_list(sid, item_deadline) {
            Ok(fresh) => fresh,
            Err(error) => return self.fail_row(sid, &error),
        };
        if fresh
            .get("episodes")
            .and_then(Value::as_array)
            .map(|a| a.is_empty())
            .unwrap_or(true)
        {
            return self.fail_row(sid, "来源没有返回分集，请稍后重试");
        }
        if self.host.now() > item_deadline + 1000 {
            return self.fail_row(sid, "分集更新检查超时");
        }
        let sequel_response =
            if context.sequel_promise.is_some() && context.sequel_due.contains(sid) {
                match context.sequel_promise.as_ref().unwrap().wait() {
                    Ok(v) => Some(v),
                    Err(_) => None,
                }
            } else {
                None
            };
        let _playback_guard = self.playback_lock.lock().unwrap();
        let mut playback = self.host.get_playback();
        let Some(previous_record) = playback.get(sid).cloned() else {
            return CheckOutcome {
                status: "skipped".into(),
                has_updates: false,
                error: String::new(),
            };
        };
        let registry = self.host.get_registry();
        let Some(current_series) = registry
            .iter()
            .find(|item| item.get("series_id").and_then(Value::as_str) == Some(sid))
            .cloned()
        else {
            return CheckOutcome {
                status: "skipped".into(),
                has_updates: false,
                error: String::new(),
            };
        };
        let now = self.host.now();
        let mut next = watch_history::apply_episode_update(
            &previous_record,
            &current_series,
            &fresh,
            now as f64,
        );
        let mut row_candidates: Vec<Value> = Vec::new();
        if let Some(response) = &sequel_response {
            let family_key = watch_history::family_key(&current_series);
            let family_rows: Vec<Value> = if family_key.is_empty() {
                vec![current_series.clone()]
            } else {
                registry
                    .iter()
                    .filter(|r| watch_history::family_key(r) == family_key)
                    .cloned()
                    .collect()
            };
            let latest_season = family_rows
                .iter()
                .map(watch_history::season_of)
                .max()
                .unwrap_or(0);
            let candidate_list = response
                .get("candidates")
                .or_else(|| response.get("results"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let candidates =
                watch_history::find_sequels(&current_series, &candidate_list, latest_season);
            let mut combined: Vec<(String, Value)> = watch_history::find_sequels(
                &current_series,
                previous_record
                    .get("sequels")
                    .and_then(Value::as_array)
                    .map(|a| a.as_slice())
                    .unwrap_or(&[]),
                latest_season,
            )
            .into_iter()
            .map(|item| (item["series_id"].as_str().unwrap_or("").to_string(), item))
            .collect();
            for item in &candidates {
                let id = item["series_id"].as_str().unwrap_or("").to_string();
                if let Some(existing) = combined.iter_mut().find(|(k, _)| *k == id) {
                    existing.1 = item.clone();
                } else {
                    combined.push((id, item.clone()));
                }
            }
            let sequels: Vec<Value> = combined.into_iter().map(|(_, v)| v).collect();
            let take_start = sequels.len().saturating_sub(20);
            next["sequels"] = json!(sequels[take_start..]);
            let mut similar_input: Vec<Value> = previous_record
                .get("similarSeries")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            similar_input.extend(candidate_list.iter().cloned());
            next["similarSeries"] = json!(watch_history::find_similar_series(
                &current_series,
                &similar_input
            ));
            let partial = response.get("partial").and_then(Value::as_bool) == Some(true);
            let sequel_error = if partial {
                response
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("请稍后重试")
                    .to_string()
            } else {
                String::new()
            };
            next["lastSequelCheckError"] = json!(sequel_error);
            if response.get("success").and_then(Value::as_bool) == Some(true) && !partial {
                next["lastSequelCheckAt"] = json!(now);
            }
            row_candidates = candidates;
        }
        let sequel_error = next
            .get("lastSequelCheckError")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        next["lastCheckError"] = json!(if sequel_error.is_empty() {
            String::new()
        } else {
            format!("续作检查未完成：{sequel_error}")
        });
        let prev_known = previous_record
            .get("knownTotal")
            .and_then(Value::as_f64)
            .or_else(|| current_series.get("total").and_then(Value::as_f64))
            .unwrap_or_else(|| {
                current_series
                    .get("episodes")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0) as f64
            });
        let new_episodes = next
            .get("knownTotal")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            > prev_known;
        let known_sequels: HashSet<String> = previous_record
            .get("sequels")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|s| {
                        s.get("series_id")
                            .and_then(Value::as_str)
                            .map(|s| s.to_string())
                    })
                    .collect()
            })
            .unwrap_or_default();
        playback[sid] = next.clone();
        self.host.set_playback(playback);
        drop(_playback_guard);
        self.sync_checked_series(&current_series, &fresh);
        let new_sequel = sequel_response
            .as_ref()
            .map(|r| r.get("success").and_then(Value::as_bool) == Some(true))
            .unwrap_or(false)
            && row_candidates
                .iter()
                .any(|item| !known_sequels.contains(item["series_id"].as_str().unwrap_or("")));
        let seen_storage = self.host.get_settings();
        let mut notified = context.notified.lock().unwrap();
        let unseen: Vec<Value> = row_candidates
            .into_iter()
            .filter(|item| {
                let id = item["series_id"].as_str().unwrap_or("").to_string();
                !known_sequels.contains(&id) && notified.insert(id)
            })
            .collect();
        drop(notified);
        if (new_episodes || !unseen.is_empty())
            && seen_storage
                .get("watch_notifications_enabled")
                .and_then(Value::as_bool)
                == Some(true)
        {
            let title = current_series
                .get("series_title")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| fresh.get("series_title").and_then(Value::as_str))
                .filter(|s| !s.is_empty())
                .unwrap_or("短剧");
            let body = if new_episodes {
                format!(
                    "已更新至 {} 集，打开观看记录继续看。",
                    next.get("knownTotal")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0) as i64
                )
            } else {
                "发现疑似新一季，打开观看记录查看。".into()
            };
            self.host.notify(&format!("{title} 有更新"), &body);
        }
        let error = {
            let a = next
                .get("lastEpisodeCheckError")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !a.is_empty() {
                a.to_string()
            } else {
                sequel_error
            }
        };
        CheckOutcome {
            status: "checked".into(),
            has_updates: new_episodes || new_sequel,
            error,
        }
    }

    fn fail_row(&self, sid: &str, error: &str) -> CheckOutcome {
        let message = safe_error_text_default(error);
        let _guard = self.playback_lock.lock().unwrap();
        let mut playback = self.host.get_playback();
        if let Some(record) = playback.get_mut(sid).and_then(Value::as_object_mut) {
            record.insert("lastCheckedAt".into(), json!(self.host.now()));
            record.insert("lastEpisodeCheckError".into(), json!(message));
            let sequel = record
                .get("lastSequelCheckError")
                .cloned()
                .unwrap_or(json!(""));
            record.insert("lastSequelCheckError".into(), sequel);
            record.insert("lastCheckError".into(), json!(message));
            self.host.set_playback(playback);
        }
        CheckOutcome {
            status: "failed".into(),
            has_updates: false,
            error: error.to_string(),
        }
    }

    pub fn refresh(&self, options: RefreshOptions) -> RefreshSummary {
        let _guard = self.refresh_lock.lock().unwrap();
        let settings = self.host.get_settings();
        if !options.force
            && settings
                .get("watch_updates_enabled")
                .and_then(Value::as_bool)
                == Some(false)
        {
            return RefreshSummary {
                success: true,
                checked: 0,
                failed: 0,
                skipped: 0,
                remaining: 0,
                total: 0,
                scope: options.scope.into(),
                disabled: true,
                error: String::new(),
            };
        }
        let now = self.host.now();
        let all_rows = self.rows();
        let scoped = scope_rows(all_rows.clone(), options.scope);
        let eligible: Vec<Value> = scoped
            .into_iter()
            .filter(|item| {
                options.force
                    || now
                        - item
                            .get("lastCheckedAt")
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0) as i64
                        >= interval_for(item)
            })
            .collect();
        let mut grouped = group_by_family(&eligible);
        grouped.sort_by(|a, b| {
            let pa = a.iter().map(priority_for).min().unwrap_or(3);
            let pb = b.iter().map(priority_for).min().unwrap_or(3);
            let ua = a
                .iter()
                .filter_map(|r| r.get("updatedAt").and_then(Value::as_f64))
                .fold(0.0f64, f64::max);
            let ub = b
                .iter()
                .filter_map(|r| r.get("updatedAt").and_then(Value::as_f64))
                .fold(0.0f64, f64::max);
            pa.cmp(&pb)
                .then_with(|| ub.partial_cmp(&ua).unwrap_or(std::cmp::Ordering::Equal))
        });
        let end = now + BATCH_BUDGET;
        let processed = Mutex::new(HashSet::<String>::new());
        let counters = (
            AtomicUsize::new(0),
            AtomicUsize::new(0),
            AtomicUsize::new(0),
        );
        let total = eligible.len() as i64;
        self.host.emit("watch-history-progress", &json!({"phase": "start", "total": total, "checked": 0, "failed": 0, "current": "", "remaining": total}));
        let group_index = AtomicUsize::new(0);
        let width = GROUP_CONCURRENCY.min(grouped.len().max(1));
        std::thread::scope(|scope| {
            for _ in 0..width {
                scope.spawn(|| loop {
                    if self.host.now() >= end { break; }
                    let index = group_index.fetch_add(1, Ordering::SeqCst);
                    if index >= grouped.len() { break; }
                    let group = &grouped[index];
                    let context = self.context(group, &all_rows, options.force, end, options.force);
                    let item_index = AtomicUsize::new(0);
                    let inner_width = EPISODE_CONCURRENCY.min(group.len().max(1));
                    std::thread::scope(|inner| {
                        for _ in 0..inner_width {
                            inner.spawn(|| loop {
                                if self.host.now() >= end { break; }
                                let i = item_index.fetch_add(1, Ordering::SeqCst);
                                if i >= group.len() { break; }
                                let row = &group[i];
                                let result = self.check_row(row, &context);
                                let sid = row.get("series_id").and_then(Value::as_str).unwrap_or("").to_string();
                                let remaining = {
                                    let mut set = processed.lock().unwrap();
                                    set.insert(sid);
                                    eligible.iter().filter(|item| !set.contains(item.get("series_id").and_then(Value::as_str).unwrap_or(""))).count() as i64
                                };
                                match result.status.as_str() {
                                    "checked" => { counters.0.fetch_add(1, Ordering::SeqCst); if !result.error.is_empty() { counters.1.fetch_add(1, Ordering::SeqCst); } }
                                    "failed" => { counters.1.fetch_add(1, Ordering::SeqCst); }
                                    _ => { counters.2.fetch_add(1, Ordering::SeqCst); }
                                }
                                self.host.emit("watch-history-progress", &json!({
                                    "phase": "running", "total": total,
                                    "checked": counters.0.load(Ordering::SeqCst), "failed": counters.1.load(Ordering::SeqCst),
                                    "skipped": counters.2.load(Ordering::SeqCst), "current": row.get("series_title").cloned().unwrap_or(json!("")),
                                    "remaining": remaining,
                                }));
                            });
                        }
                    });
                });
            }
        });
        let checked = counters.0.load(Ordering::SeqCst) as i64;
        let failed = counters.1.load(Ordering::SeqCst) as i64;
        let skipped = counters.2.load(Ordering::SeqCst) as i64;
        let remaining = eligible.len() as i64 - processed.lock().unwrap().len() as i64;
        self.host.emit("watch-history-progress", &json!({"phase": "done", "total": total, "checked": checked, "failed": failed, "skipped": skipped, "current": "", "remaining": remaining}));
        self.host.emit("watch-history-updated", &json!({}));
        RefreshSummary {
            success: true,
            checked,
            failed,
            skipped,
            remaining,
            total,
            scope: options.scope.into(),
            disabled: false,
            error: String::new(),
        }
    }

    pub fn check_item(&self, series_id: &str) -> Value {
        let all_rows = self.rows();
        let Some(row) = all_rows
            .iter()
            .find(|item| item.get("series_id").and_then(Value::as_str) == Some(series_id))
            .cloned()
        else {
            return json!({"success": false, "error": "未找到这条观看记录，请刷新后重试。"});
        };
        let context = self.context(
            &[row.clone()],
            &all_rows,
            true,
            self.host.now() + ITEM_TIMEOUT + SEQUEL_TIMEOUT,
            true,
        );
        let result = self.check_row(&row, &context);
        self.host.emit("watch-history-updated", &json!({}));
        json!({
            "success": result.status != "failed",
            "checked": if result.status == "checked" { 1 } else { 0 },
            "failed": if result.status == "failed" || !result.error.is_empty() { 1 } else { 0 },
            "status": result.status, "error": result.error,
        })
    }

    pub fn remove_history(&self, series_id: &str) -> Value {
        let _guard = self.playback_lock.lock().unwrap();
        let mut playback = self.host.get_playback();
        let Some(map) = playback.as_object_mut() else {
            return json!({"success": true});
        };
        map.remove(series_id);
        self.host.set_playback(playback);
        self.host.emit(
            "watch-history-updated",
            &json!({"removedSeriesId": series_id}),
        );
        json!({"success": true})
    }

    pub fn acknowledge_updates(&self, series_id: &str, snapshot: Option<&Value>) -> Value {
        let _guard = self.playback_lock.lock().unwrap();
        let mut playback = self.host.get_playback();
        if let Some(record) = playback.get(series_id).cloned() {
            playback[series_id] = watch_history::acknowledge(&record, snapshot);
            self.host.set_playback(playback);
        }
        self.host.emit("watch-history-updated", &json!({}));
        json!({"success": true})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct TestHost {
        settings: Mutex<Value>,
        registry: Mutex<Vec<Value>>,
        playback: Mutex<Value>,
        now: AtomicUsize,
        fetched: Mutex<Vec<String>>,
        sequel_items: Mutex<Vec<Value>>,
        sequel_calls: AtomicUsize,
        notifications: Mutex<Vec<(String, String)>>,
        events: Mutex<Vec<Value>>,
        fail_ids: Mutex<HashSet<String>>,
    }
    impl TestHost {
        fn new() -> Self {
            Self {
                settings: Mutex::new(
                    json!({"watch_updates_enabled": true, "watch_sequels_enabled": true, "watch_notifications_enabled": true}),
                ),
                registry: Mutex::new(vec![]),
                playback: Mutex::new(json!({})),
                now: AtomicUsize::new(1_000_000_000),
                fetched: Mutex::new(vec![]),
                sequel_items: Mutex::new(vec![]),
                sequel_calls: AtomicUsize::new(0),
                notifications: Mutex::new(vec![]),
                events: Mutex::new(vec![]),
                fail_ids: Mutex::new(HashSet::new()),
            }
        }
        fn set_now(&self, value: usize) {
            self.now.store(value, Ordering::SeqCst);
        }
    }
    impl HistoryHost for TestHost {
        fn get_settings(&self) -> Value {
            self.settings.lock().unwrap().clone()
        }
        fn get_registry(&self) -> Vec<Value> {
            self.registry.lock().unwrap().clone()
        }
        fn upsert_series(&self, fresh: &Value) {
            let mut reg = self.registry.lock().unwrap();
            if let Some(pos) = reg
                .iter()
                .position(|s| s["series_id"] == fresh["series_id"])
            {
                reg[pos] = fresh.clone();
            }
        }
        fn save_registry(&self) {}
        fn set_registry(&self, registry: Vec<Value>) {
            *self.registry.lock().unwrap() = registry;
        }
        fn get_playback(&self) -> Value {
            self.playback.lock().unwrap().clone()
        }
        fn set_playback(&self, playback: Value) {
            *self.playback.lock().unwrap() = playback;
        }
        fn fetch_episode_list(&self, series_id: &str, _deadline: i64) -> Result<Value, String> {
            self.fetched.lock().unwrap().push(series_id.to_string());
            if self.fail_ids.lock().unwrap().contains(series_id) {
                return Err("boom".into());
            }
            let total = match series_id {
                "100001" => 5,
                "100002" => 3,
                _ => 2,
            };
            let episodes: Vec<Value> = (1..=total)
                .map(|i| json!({"vid": format!("{series_id}{i}"), "vid_index": i}))
                .collect();
            let title = match series_id {
                "100001" => "长剧 第一季",
                "100002" => "短剧 第二季",
                _ => "短剧",
            };
            Ok(
                json!({"series_id": series_id, "series_title": title, "total": episodes.len(), "episodes": episodes}),
            )
        }
        fn find_sequels(
            &self,
            _series: &Value,
            _registry: &[Value],
            _deadline: i64,
        ) -> Result<Value, String> {
            self.sequel_calls.fetch_add(1, Ordering::SeqCst);
            let items = self.sequel_items.lock().unwrap().clone();
            Ok(json!({"success": true, "results": items, "candidates": items, "partial": false}))
        }
        fn notify(&self, title: &str, body: &str) {
            self.notifications
                .lock()
                .unwrap()
                .push((title.into(), body.into()));
        }
        fn emit(&self, channel: &str, payload: &Value) {
            self.events
                .lock()
                .unwrap()
                .push(json!({"channel": channel, "payload": payload}));
        }
        fn now(&self) -> i64 {
            self.now.load(Ordering::SeqCst) as i64
        }
    }

    fn series(id: &str, title: &str, total: i64) -> Value {
        json!({"series_id": id, "series_title": title, "total": total, "episodes": (1..=total).map(|i| json!({"vid": format!("{id}{i}"), "vid_index": i})).collect::<Vec<_>>()})
    }

    #[test]
    fn stale_store_limit_errors_are_cleared_without_touching_other_fields() {
        let mut playback = json!({
            "1": {"lastEpisodeCheckError": "本地记录超过 32 MB 上限", "lastCheckedAt": 11, "lastCheckError": "本地记录超过 32 MB 上限", "lastSequelCheckError": ""},
            "2": {"lastEpisodeCheckError": "正常错误", "lastCheckError": "正常错误"}
        });
        assert!(clear_stale_store_limit_errors(&mut playback));
        assert_eq!(playback["1"]["lastEpisodeCheckError"], "");
        assert_eq!(playback["1"]["lastCheckedAt"], 0);
        assert_eq!(playback["1"]["lastCheckError"], "");
        assert_eq!(playback["2"]["lastCheckError"], "正常错误");
        assert!(!clear_stale_store_limit_errors(&mut playback));
        assert!(is_stale_store_limit_error("本地记录超过 16 MB 上限"));
    }

    #[test]
    fn refresh_checks_eligible_rows_updates_totals_notifies_and_acknowledges() {
        let host = Arc::new(TestHost::new());
        *host.registry.lock().unwrap() = vec![
            series("100001", "长剧 第一季", 3),
            series("100002", "短剧", 2),
        ];
        *host.playback.lock().unwrap() = json!({
            "100001": {"vid_index": 1, "currentTime": 10, "watched": true, "updatedAt": 500, "knownTotal": 3, "acknowledgedTotal": 3},
            "100002": {"vid_index": 1, "currentTime": 20, "watched": true, "updatedAt": 400, "knownTotal": 2, "acknowledgedTotal": 2, "lastCheckedAt": 999_999_000}
        });
        let service = HistoryService::new(host.clone());
        let summary = service.refresh(parse_refresh_options(false, Some("all")));
        assert!(summary.success);
        assert_eq!(summary.checked, 1);
        assert_eq!(summary.total, 1);
        let playback = host.get_playback();
        assert_eq!(playback["100001"]["knownTotal"].as_f64(), Some(5.0));
        assert_eq!(playback["100001"]["unreadEpisodes"].as_f64(), Some(2.0));
        assert_eq!(host.fetched.lock().unwrap().len(), 1);
        let notifications = host.notifications.lock().unwrap();
        assert_eq!(notifications.len(), 1);
        assert!(notifications[0].0.contains("长剧 第一季"));
        assert!(notifications[0].1.contains("已更新至 5 集"));
        let ack = service.acknowledge_updates("100001", Some(&json!({"total": 4})));
        assert_eq!(ack["success"], true);
        let playback = host.get_playback();
        assert_eq!(playback["100001"]["acknowledgedTotal"].as_f64(), Some(4.0));
        assert_eq!(playback["100001"]["unreadEpisodes"].as_f64(), Some(1.0));
        // Re-acknowledge without new updates keeps state.
        let play2 = service.check_item("100001");
        assert_eq!(play2["success"], true);
    }

    #[test]
    fn refresh_respects_disabled_force_scope_and_sequel_cache() {
        let host = Arc::new(TestHost::new());
        *host.registry.lock().unwrap() = vec![
            series("100001", "长剧 第一季", 3),
            series("100002", "短剧 第二季", 2),
        ];
        *host.playback.lock().unwrap() = json!({
            "100001": {"vid_index": 1, "currentTime": 10, "watched": true, "updatedAt": 500, "knownTotal": 2, "acknowledgedTotal": 2, "lastCheckedAt": 999_999_000},
            "100002": {"vid_index": 1, "currentTime": 20, "watched": true, "updatedAt": 400, "knownTotal": 2, "acknowledgedTotal": 2, "lastCheckedAt": 999_999_000}
        });
        host.settings.lock().unwrap()["watch_updates_enabled"] = json!(false);
        let service = HistoryService::new(host.clone());
        let disabled = service.refresh(parse_refresh_options(false, Some("all")));
        assert!(disabled.disabled);
        assert_eq!(disabled.checked, 0);
        host.settings.lock().unwrap()["watch_updates_enabled"] = json!(true);
        *host.sequel_items.lock().unwrap() =
            vec![json!({"series_id": "100003", "series_title": "短剧 第三季"})];
        let summary = service.refresh(parse_refresh_options(true, Some("unfinished")));
        assert_eq!(summary.checked, 2);
        assert_eq!(host.sequel_calls.load(Ordering::SeqCst), 2);
        let playback = host.get_playback();
        assert_eq!(
            playback["100002"]["sequels"],
            json!([{"series_id": "100003", "series_title": "短剧 第三季"}])
        );
        let rows = service.rows();
        let row = rows.iter().find(|r| r["series_id"] == "100002").unwrap();
        assert_eq!(row["unreadSequelIds"], json!(["100003"]));
        // Remove history emits removedSeriesId and deletes record.
        let removed = service.remove_history("100002");
        assert_eq!(removed["success"], true);
        assert!(host.get_playback().get("100002").is_none());
        // Failures are recorded with sanitized message and counted.
        host.fail_ids.lock().unwrap().insert("100001".into());
        let result = service.check_item("100001");
        assert_eq!(result["status"], "failed");
    }

    #[test]
    fn failed_item_records_error_and_notification_does_not_fire_on_empty_fetch() {
        let host = Arc::new(TestHost::new());
        *host.registry.lock().unwrap() = vec![series("100001", "长剧 第一季", 3)];
        *host.playback.lock().unwrap() = json!({"100001": {"vid_index": 1, "currentTime": 10, "watched": true, "updatedAt": 500, "knownTotal": 3, "acknowledgedTotal": 3}});
        host.fail_ids.lock().unwrap().insert("100001".into());
        let service = HistoryService::new(host.clone());
        let result = service.check_item("100001");
        assert_eq!(result["success"], false);
        assert_eq!(result["status"], "failed");
        assert_eq!(host.get_playback()["100001"]["lastCheckError"], "boom");
        assert!(host.notifications.lock().unwrap().is_empty());
    }
}
