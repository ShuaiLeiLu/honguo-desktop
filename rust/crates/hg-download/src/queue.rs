//! Download queue scheduler, persistence, automatic retry and pause/resume
//! semantics compatible with the download queue section of `main.js`.

use crate::cleanup::{
    has_complete_task_file, has_pending_temporaries, is_task_in_flight, legacy_file_matches,
    repair_task_destination,
};
use hg_core::error_text::safe_error_text_default;
use hg_core::file_identity::{read_file_identity, same_file_object, FileIdentity};
use hg_core::naming::sanitize_folder_name;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
#[cfg(test)]
use std::time::{SystemTime, UNIX_EPOCH};

pub const SOURCE_RETRY_DELAYS: [i64; 3] = [3 * 60_000, 8 * 60_000, 15 * 60_000];
pub const TRANSFER_RETRY_DELAYS: [i64; 3] = [10_000, 30_000, 60_000];
pub const REJECTION_RETRY_DELAYS: [i64; 6] = [15_000, 30_000, 60_000, 120_000, 300_000, 600_000];
pub const MAX_GLOBAL_DOWNLOAD_COOLDOWN_MS: i64 = 60_000;

/// Mirrors `maxPostProcessingTasks` in `main.js`.
pub fn max_post_processing_tasks(max_concurrent_transcode: usize) -> usize {
    (max_concurrent_transcode.max(1) + 1).max(2)
}

#[cfg(test)]
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn task_vid(task: &Value) -> String {
    match task.get("hongguoInfo").and_then(|i| i.get("vid")) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn is_numeric_vid(task: &Value) -> bool {
    let vid = task_vid(task);
    !vid.is_empty() && vid.len() <= 30 && vid.chars().all(|c| c.is_ascii_digit())
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceFailure {
    pub source: String,
    pub code: String,
    pub registration_failure: Option<String>,
    pub network_failure: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueueFailure {
    pub code: String,
    pub message: String,
    pub sources: Vec<SourceFailure>,
    pub media_status: Option<u16>,
    pub registration_failure: Option<String>,
}

impl QueueFailure {
    pub fn from_value(value: &Value) -> Self {
        let sources = value
            .get("sources")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .map(|item| SourceFailure {
                        source: item
                            .get("source")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        code: item
                            .get("code")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        registration_failure: item
                            .get("registrationFailure")
                            .and_then(Value::as_str)
                            .map(|s| s.to_string()),
                        network_failure: item
                            .get("networkFailure")
                            .and_then(Value::as_str)
                            .map(|s| s.to_string()),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            code: value
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            message: value
                .get("message")
                .or_else(|| value.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            sources,
            media_status: value
                .get("mediaStatus")
                .and_then(Value::as_u64)
                .or_else(|| value.get("media_status").and_then(Value::as_u64))
                .map(|v| v as u16),
            registration_failure: value
                .get("registrationFailure")
                .and_then(Value::as_str)
                .map(|s| s.to_string()),
        }
    }

    pub fn simple(code: &str, message: &str) -> Self {
        Self {
            code: code.to_string(),
            message: message.to_string(),
            ..Default::default()
        }
    }

    pub fn from_parallel(error: &crate::parallel::DownloadError) -> Self {
        Self {
            code: error.code.clone(),
            message: error.message.clone(),
            media_status: error.media_status,
            ..Default::default()
        }
    }
}

fn transient_registration_pattern(code: &str) -> bool {
    code.starts_with("TIMEOUT")
        || code == "NETWORK_ERROR"
        || code == "HTTP_408"
        || (code.starts_with("HTTP_5")
            && code.len() == 8
            && code[5..].chars().all(|c| c.is_ascii_digit()))
}

fn is_app_app_race(source: &str) -> bool {
    source == "app" || source == "app_race"
}

pub fn is_transient_registration_failure(error: &QueueFailure) -> bool {
    let app = if error.code == "DEVICE_REGISTRATION_FAILED" {
        Some((
            error.registration_failure.clone(),
            error
                .sources
                .iter()
                .find(|s| is_app_app_race(&s.source))
                .and_then(|s| s.registration_failure.clone()),
        ))
    } else if error.code == "SOURCE_UNAVAILABLE" {
        error
            .sources
            .iter()
            .find(|s| is_app_app_race(&s.source))
            .map(|s| {
                (
                    s.registration_failure.clone(),
                    Some(s.registration_failure.clone().unwrap_or_default()),
                )
            })
    } else {
        None
    };
    let Some((direct, from_source)) = app else {
        return false;
    };
    let code = direct.or(from_source).unwrap_or_default();
    transient_registration_pattern(&code)
}

pub fn is_download_source_rejection(error: &QueueFailure) -> bool {
    if error.code == "DEVICE_REGISTRATION_FAILED" {
        return !is_transient_registration_failure(error);
    }
    if error.code != "SOURCE_UNAVAILABLE" {
        return false;
    }
    error.sources.iter().any(|item| {
        is_app_app_race(&item.source)
            && (item.code == "DEVICE_REGISTRATION_FAILED"
                || item.code == "HTTP_403"
                || item.code == "HTTP_429")
    })
}

pub fn source_failure_is_transient(error: &QueueFailure) -> bool {
    if error.sources.iter().any(|item| {
        item.source == "app"
            && matches!(
                item.code.as_str(),
                "DEVICE_REGISTRATION_FAILED"
                    | "HTTP_403"
                    | "HTTP_429"
                    | "BUSINESS_REJECTED"
                    | "SECURITY_BLOCKED"
            )
    }) {
        return false;
    }
    error.sources.iter().any(|item| {
        (item.source == "web" && (item.code == "HTTP_404" || item.code == "HTTP_410"))
            || transient_registration_pattern(&item.code)
    })
}

pub fn source_failure_has_empty(error: &QueueFailure) -> bool {
    error
        .sources
        .iter()
        .any(|item| item.code == "EMPTY_RESPONSE")
}

pub fn source_failure_is_public_limited(error: &QueueFailure) -> bool {
    error.code == "SOURCE_UNAVAILABLE"
        && error
            .sources
            .iter()
            .any(|item| item.code == "PUBLIC_ACCESS_LIMITED")
}

pub fn is_deferrable_source_error(task: &Value, error: &QueueFailure) -> bool {
    if !is_numeric_vid(task) {
        return false;
    }
    if source_failure_is_public_limited(error) {
        return false;
    }
    if is_transient_registration_failure(error) {
        return true;
    }
    if error.code == "EMPTY_RESPONSE" {
        return true;
    }
    if error.code == "SOURCE_UNAVAILABLE" {
        return !error
            .sources
            .iter()
            .any(|item| item.code == "SECURITY_BLOCKED")
            && (source_failure_is_transient(error) || source_failure_has_empty(error));
    }
    if matches!(error.media_status, Some(408))
        || error
            .media_status
            .map(|s| (500..=599).contains(&s))
            .unwrap_or(false)
    {
        return true;
    }
    if [
        "ECONNRESET",
        "ECONNABORTED",
        "ETIMEDOUT",
        "EPIPE",
        "ERR_BAD_RESPONSE",
        "ERR_STREAM_PREMATURE_CLOSE",
        "EAI_AGAIN",
        "ENOTFOUND",
        "ENETUNREACH",
        "EHOSTUNREACH",
        "ECONNREFUSED",
        "ERR_NETWORK",
        "MEDIA_TRANSFER_ERROR",
    ]
    .contains(&error.code.as_str())
    {
        return true;
    }
    let quality = task
        .get("downloadQuality")
        .and_then(Value::as_str)
        .unwrap_or("auto");
    matches!(error.media_status, Some(404) | Some(410)) && quality == "auto"
}

fn format_wait(delay: i64) -> String {
    if delay >= 120_000 {
        format!("{} 分钟", delay / 60_000)
    } else {
        format!("{} 秒", delay / 1000)
    }
}

fn sanitize_task_for_store(task: &Value) -> Value {
    let mut clone = task.clone();
    if let Some(obj) = clone.as_object_mut() {
        obj.remove("cancelSource");
        obj.remove("writer");
        obj.remove("_releaseNetworkSlot");
        if let Some(error) = obj
            .get("error")
            .and_then(Value::as_str)
            .map(|s| s.to_string())
        {
            if !error.is_empty() {
                obj.insert("error".into(), json!(safe_error_text_default(&error)));
            }
        }
    }
    clone
}

/// Load persisted tasks: sort newest first, convert interrupted running states
/// to failed, and migrate legacy/missing file identity content hashes.
pub fn load_download_tasks(mut saved: Vec<Value>) -> (Vec<Value>, bool) {
    saved.sort_by(|a, b| {
        let ta = a.get("startTime").and_then(Value::as_i64).unwrap_or(0);
        let tb = b.get("startTime").and_then(Value::as_i64).unwrap_or(0);
        tb.cmp(&ta)
    });
    let mut migrated = false;
    let tasks: Vec<Value> = saved
        .into_iter()
        .map(|mut task| {
            let status = task.get("status").and_then(Value::as_str).unwrap_or("").to_string();
            let in_progress = matches!(status.as_str(), "downloading" | "pending");
            if let Some(obj) = task.as_object_mut() {
                if in_progress {
                    obj.insert("status".into(), json!("failed"));
                    obj.insert("error".into(), json!("应用关闭时任务中断"));
                }
                let notice = if status == "completed" {
                    obj.get("qualityNotice").cloned().unwrap_or_else(|| json!(""))
                } else {
                    json!("")
                };
                obj.insert("qualityNotice".into(), notice);
            }
            if task.get("status").and_then(Value::as_str) == Some("completed") {
                if let Some(save_path) = task.get("savePath").and_then(Value::as_str).map(|s| s.to_string()) {
                    let has_identity = task.get("fileIdentity").filter(|v| v.is_object()).is_some();
                    if !has_identity {
                        if legacy_file_matches(&task, &save_path) {
                            if let Ok(identity) = read_file_identity(std::path::Path::new(&save_path), true) {
                                if let Ok(value) = serde_json::to_value(identity) {
                                    if let Some(obj) = task.as_object_mut() {
                                        obj.insert("fileIdentity".into(), value);
                                    }
                                    migrated = true;
                                }
                            }
                        }
                    } else if task
                        .get("fileIdentity")
                        .and_then(|v| v.get("contentHash"))
                        .and_then(Value::as_str)
                        .map(|s| s.is_empty())
                        .unwrap_or(true)
                    {
                        let expected = task
                            .get("fileIdentity")
                            .cloned()
                            .and_then(|v| serde_json::from_value::<FileIdentity>(v).ok());
                        if let Ok(current) = read_file_identity(std::path::Path::new(&save_path), true) {
                            if same_file_object(expected.as_ref(), Some(&current)) {
                                if let Some(obj) = task.as_object_mut() {
                                    obj.insert(
                                        "fileIdentity".into(),
                                        json!({
                                            "dev": current.dev, "ino": current.ino, "size": current.size,
                                            "mtimeNs": current.mtime_ns, "ctimeNs": current.ctime_ns,
                                            "birthtimeNs": current.birthtime_ns,
                                            "contentHash": current.content_hash.unwrap_or_default(),
                                        }),
                                    );
                                }
                                migrated = true;
                            }
                        }
                    }
                }
            }
            task
        })
        .collect();
    (tasks, migrated)
}

pub struct DownloadQueue {
    pub tasks: Vec<Value>,
    pub queue: Vec<String>,
    pub running: HashMap<String, Arc<AtomicBool>>,
    pub running_paths: HashSet<String>,
    pub active: usize,
    pub active_post: usize,
    pub active_post_processing: usize,
    pub max_concurrent: usize,
    pub max_concurrent_transcode: usize,
    pub cooldown_until: i64,
    pub source_rejection_streak: u32,
    pub events: Vec<Value>,
    pub storage_error: Option<String>,
    pub settings: Value,
    pub root: String,
    pub quit: bool,
    released: HashSet<String>,
    post_held: HashSet<String>,
    pending_started: Vec<Value>,
}

impl DownloadQueue {
    pub fn new(tasks: Vec<Value>, max_concurrent: usize, settings: Value, root: &str) -> Self {
        Self {
            tasks,
            queue: Vec::new(),
            running: HashMap::new(),
            running_paths: HashSet::new(),
            active: 0,
            active_post: 0,
            active_post_processing: 0,
            max_concurrent: max_concurrent.clamp(1, 10),
            max_concurrent_transcode: 1,
            cooldown_until: 0,
            source_rejection_streak: 0,
            events: Vec::new(),
            storage_error: None,
            settings,
            root: root.to_string(),
            quit: false,
            released: HashSet::new(),
            post_held: HashSet::new(),
            pending_started: Vec::new(),
        }
    }

    pub fn serializable_tasks(&self) -> Vec<Value> {
        self.tasks.iter().map(sanitize_task_for_store).collect()
    }

    fn emit(&mut self, channel: &str, payload: Value) {
        self.events
            .push(json!({"channel": channel, "payload": payload}));
    }

    pub fn drain_events(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.events)
    }

    fn task_index(&self, id: &str) -> Option<usize> {
        self.tasks
            .iter()
            .position(|t| t.get("id").and_then(Value::as_str) == Some(id))
    }

    pub fn hold_lookups(&mut self, delay: i64, now: i64) {
        let bounded = delay.clamp(0, MAX_GLOBAL_DOWNLOAD_COOLDOWN_MS);
        self.cooldown_until = self.cooldown_until.max(now + bounded);
    }

    pub fn clear_source_backoff(&mut self) {
        self.source_rejection_streak = 0;
        self.cooldown_until = 0;
    }

    pub fn set_max_concurrent_transcode(&mut self, value: usize) -> usize {
        self.max_concurrent_transcode = value.max(1);
        self.max_concurrent_transcode
    }

    pub fn set_max_concurrent_transcodes(&mut self, value: usize) -> usize {
        self.set_max_concurrent_transcode(value)
    }

    pub fn max_post_processing_tasks(&self) -> usize {
        crate::queue::max_post_processing_tasks(self.max_concurrent_transcode)
    }

    pub fn post_processing_limit(&self) -> usize {
        crate::queue::max_post_processing_tasks(self.max_concurrent_transcode)
    }

    pub fn repair_all_destinations(&mut self) {
        let mut tasks = self.tasks.clone();
        for task in tasks.iter_mut() {
            repair_task_destination(task, &mut self.tasks, &self.settings, &self.root);
        }
        // repair_task_destination above may have cloned and rewritten; merge changes back by id.
        for task in tasks {
            let id = task
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if let Some(index) = self.task_index(&id) {
                self.tasks[index] = task;
            }
        }
    }

    fn repair_one(&mut self, id: &str) {
        let Some(index) = self.task_index(id) else {
            return;
        };
        let mut task = self.tasks[index].clone();
        repair_task_destination(&mut task, &mut self.tasks, &self.settings, &self.root);
        if let Some(index) = self.task_index(id) {
            self.tasks[index] = task;
        }
    }

    /// Schedule a failure with bounded automatic retry and source backoff.
    pub fn schedule_failure<F>(&mut self, id: &str, failure: &QueueFailure, now: i64, mut save: F)
    where
        F: FnMut(&[Value]) -> Result<(), String>,
    {
        let Some(index) = self.task_index(id) else {
            return;
        };
        let numeric = is_numeric_vid(&self.tasks[index]);
        let public_limited = numeric && source_failure_is_public_limited(failure);
        let accessible = self.tasks[index]
            .get("hongguoInfo")
            .and_then(|i| i.get("web_accessible_episodes"))
            .and_then(|v| v.as_i64());
        let base_error = if public_limited {
            format!(
                "本集不在官网公开片源范围{}；后续集需在官方 App 观看，本应用不绕过登录、付费或 DRM。",
                accessible
                    .filter(|n| *n > 0)
                    .map(|n| format!("（公开源只提供前 {n} 集）"))
                    .unwrap_or_default()
            )
        } else if failure.code == "EEXIST" {
            "下载临时文件发生冲突或已变化，已有文件已保留，请重试".to_string()
        } else {
            failure.message.clone()
        };
        let rejection = numeric && is_download_source_rejection(failure);
        let rejection_retry = !public_limited
            && (rejection
                || is_transient_registration_failure(failure)
                || failure.code == "EMPTY_RESPONSE"
                || (failure.code == "SOURCE_UNAVAILABLE" && source_failure_has_empty(failure)));
        let delays: &[i64] = if rejection_retry {
            &REJECTION_RETRY_DELAYS
        } else if failure.code == "SOURCE_UNAVAILABLE"
            || matches!(failure.media_status, Some(404) | Some(410))
        {
            &SOURCE_RETRY_DELAYS
        } else {
            &TRANSFER_RETRY_DELAYS
        };
        if rejection_retry {
            let streak_index =
                (self.source_rejection_streak as usize).min(REJECTION_RETRY_DELAYS.len() - 1);
            self.hold_lookups(REJECTION_RETRY_DELAYS[streak_index], now);
            self.source_rejection_streak = self.source_rejection_streak.saturating_add(1);
        }
        let retries = self.tasks[index]
            .get("sourceRetries")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let defer = !public_limited
            && retries < delays.len() as i64
            && (rejection || is_deferrable_source_error(&self.tasks[index], failure));
        if let Some(obj) = self.tasks[index].as_object_mut() {
            obj.insert("status".into(), json!("failed"));
            obj.insert("error".into(), json!(base_error));
            obj.insert("endTime".into(), json!(now));
        }
        if defer {
            let delay = delays[retries as usize];
            let wait = format_wait(delay);
            let limit = delays.len() as i64;
            if let Some(obj) = self.tasks[index].as_object_mut() {
                obj.insert("sourceRetries".into(), json!(retries + 1));
                obj.insert("retryAt".into(), json!(now + delay));
                obj.insert("sourceRetryLimit".into(), json!(limit));
                obj.insert(
                    "error".into(),
                    json!(format!(
                        "{} 将在 {}后自动重试（{}/{}）。",
                        if failure.message.is_empty() {
                            base_error.as_str()
                        } else {
                            failure.message.as_str()
                        },
                        wait,
                        retries + 1,
                        limit
                    )),
                );
            }
        } else if public_limited {
            if let Some(obj) = self.tasks[index].as_object_mut() {
                obj.remove("sourceRetries");
                obj.remove("sourceRetryLimit");
                obj.remove("retryAt");
            }
        }
        let task = self.tasks[index].clone();
        let payload = json!({
            "id": id,
            "error": task.get("error").cloned().unwrap_or(Value::Null),
            "retryAt": task.get("retryAt").cloned().unwrap_or(Value::Null),
            "sourceRetries": task.get("sourceRetries").and_then(Value::as_i64).unwrap_or(0),
            "sourceRetryLimit": task.get("sourceRetryLimit").and_then(Value::as_i64).unwrap_or(3),
            "qualityNotice": "",
        });
        self.emit("download-failed", payload);
        let _ = save(&self.serializable_tasks());
    }

    pub fn due_retries(&self, now: i64) -> Vec<String> {
        self.tasks
            .iter()
            .filter(|task| {
                task.get("status").and_then(Value::as_str) == Some("failed")
                    && task
                        .get("retryAt")
                        .and_then(Value::as_i64)
                        .map(|at| at <= now)
                        .unwrap_or(false)
            })
            .filter_map(|task| {
                task.get("id")
                    .and_then(Value::as_str)
                    .map(|s| s.to_string())
            })
            .collect()
    }

    pub fn next_retry_at(&self) -> Option<i64> {
        self.tasks
            .iter()
            .filter(|task| task.get("status").and_then(Value::as_str) == Some("failed"))
            .filter_map(|task| task.get("retryAt").and_then(Value::as_i64))
            .min()
    }

    /// Fire a scheduled retry when its retryAt is due. Returns false if the
    /// task was manually changed or removed.
    pub fn fire_retry<F>(&mut self, id: &str, expected_at: i64, mut save: F) -> Result<bool, String>
    where
        F: FnMut(&[Value]) -> Result<(), String>,
    {
        let Some(index) = self.task_index(id) else {
            return Ok(false);
        };
        if self.tasks[index].get("status").and_then(Value::as_str) != Some("failed")
            || self.tasks[index].get("retryAt").and_then(Value::as_i64) != Some(expected_at)
        {
            return Ok(false);
        }
        let snapshot = self.tasks.clone();
        let previous_queue = self.queue.clone();
        let mut task = self.tasks[index].clone();
        repair_task_destination(&mut task, &mut self.tasks, &self.settings, &self.root);
        if let Some(obj) = task.as_object_mut() {
            obj.insert("status".into(), json!("pending"));
            obj.insert("progress".into(), json!(0));
            obj.insert("receivedBytes".into(), json!(0));
            obj.insert("totalBytes".into(), json!(0));
            obj.insert("cancelled".into(), json!(false));
            obj.remove("error");
            obj.remove("retryAt");
        }
        self.tasks[index] = task;
        if !self.queue.iter().any(|q| q == id) {
            self.queue.push(id.to_string());
        }
        if let Err(error) = save(&self.serializable_tasks()) {
            self.tasks = snapshot;
            self.queue = previous_queue;
            if let Some(index) = self.task_index(id) {
                if let Some(obj) = self.tasks[index].as_object_mut() {
                    obj.insert("status".into(), json!("failed"));
                    obj.insert(
                        "error".into(),
                        json!(self.storage_error.clone().unwrap_or_else(|| error.clone())),
                    );
                    obj.remove("retryAt");
                }
            }
            self.queue.retain(|q| q != id);
            self.emit("download-queue-changed", json!({}));
            return Ok(false);
        }
        self.emit("download-queue-changed", json!({}));
        Ok(true)
    }

    pub fn enqueue_pending_tasks(&mut self) -> usize {
        let pending: Vec<String> = self
            .tasks
            .iter()
            .filter(|t| t.get("status").and_then(Value::as_str) == Some("pending"))
            .filter_map(|t| t.get("id").and_then(Value::as_str).map(|s| s.to_string()))
            .filter(|id| !self.queue.contains(id))
            .collect();
        let count = pending.len();
        self.queue.extend(pending);
        count
    }

    /// Pick runnable tasks respecting concurrency, path locks and numeric-source
    /// cooldown. Tasks are marked running before return.
    pub fn pump(&mut self, now: i64) -> Vec<Value> {
        if self.quit {
            return Vec::new();
        }
        let mut started = std::mem::take(&mut self.pending_started);
        let valid_pending: HashSet<String> = self
            .tasks
            .iter()
            .filter(|t| t.get("status").and_then(Value::as_str) == Some("pending"))
            .filter_map(|t| t.get("id").and_then(Value::as_str).map(|s| s.to_string()))
            .collect();
        self.queue.retain(|id| valid_pending.contains(id));
        // Recovered/retried episodes reuse their series' slots in episode order.
        let mut series_slots: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, id) in self.queue.iter().enumerate() {
            if let Some(task) = self
                .tasks
                .iter()
                .find(|t| t.get("id").and_then(Value::as_str) == Some(id.as_str()))
            {
                let sid = task
                    .get("hongguoInfo")
                    .and_then(|i| i.get("series_id"))
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        _ => String::new(),
                    })
                    .unwrap_or_default();
                let episode = task
                    .get("hongguoInfo")
                    .and_then(|i| i.get("vid_index"))
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                if !sid.is_empty() && episode >= 1 {
                    series_slots.entry(sid).or_default().push(index);
                }
            }
        }
        for slots in series_slots.values() {
            let mut episodes: Vec<Value> = slots
                .iter()
                .filter_map(|index| {
                    let id = &self.queue[*index];
                    self.tasks
                        .iter()
                        .find(|t| t.get("id").and_then(Value::as_str) == Some(id.as_str()))
                        .cloned()
                })
                .collect();
            episodes.sort_by_key(|t| {
                t.get("hongguoInfo")
                    .and_then(|i| i.get("vid_index"))
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0)
            });
            for (slot_index, slot) in slots.iter().enumerate() {
                if let Some(task) = episodes.get(slot_index) {
                    if let Some(id) = task.get("id").and_then(Value::as_str) {
                        self.queue[*slot] = id.to_string();
                    }
                }
            }
        }
        let queue_snapshot = self.queue.clone();
        for id in &queue_snapshot {
            self.repair_one(id);
        }
        let cooldown = self.cooldown_until - now;
        let post_limit = self.post_processing_limit();
        while self.active < self.max_concurrent && self.active_post < post_limit {
            let Some(position) = self.queue.iter().position(|id| {
                if self.running.contains_key(id) {
                    return false;
                }
                let Some(task) = self
                    .tasks
                    .iter()
                    .find(|t| t.get("id").and_then(Value::as_str) == Some(id.as_str()))
                else {
                    return false;
                };
                let save_path = task.get("savePath").and_then(Value::as_str).unwrap_or("");
                if self.running_paths.contains(save_path) {
                    return false;
                }
                cooldown <= 0 || !is_numeric_vid(task)
            }) else {
                break;
            };
            let id = self.queue.remove(position);
            let Some(task) = self
                .tasks
                .iter()
                .find(|t| t.get("id").and_then(Value::as_str) == Some(id.as_str()))
                .cloned()
            else {
                continue;
            };
            let save_path = task
                .get("savePath")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            self.running
                .insert(id.clone(), Arc::new(AtomicBool::new(false)));
            self.running_paths.insert(save_path);
            self.released.remove(&id);
            self.post_held.remove(&id);
            self.active += 1;
            started.push(task);
        }
        if self.active < self.max_concurrent
            && self.active_post < post_limit
            && cooldown > 0
            && self.queue.iter().any(|id| {
                self.tasks.iter().any(|t| {
                    t.get("id").and_then(Value::as_str) == Some(id.as_str()) && is_numeric_vid(t)
                })
            })
        {
            self.emit("download-queue-changed", json!({}));
        }
        started
    }

    pub fn cancel_flag(&self, id: &str) -> Option<Arc<AtomicBool>> {
        self.running.get(id).cloned()
    }

    pub fn request_cancel(&mut self, id: &str) {
        if let Some(flag) = self.running.get(id) {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// Release the download slot as soon as network transfer finishes, while
    /// post-processing continues; numeric episodes receive a small cooldown gap.
    pub fn release_network_slot(&mut self, id: &str, provider: &str, now: i64) -> bool {
        if self.released.contains(id) || !self.running.contains_key(id) {
            return false;
        }
        self.released.insert(id.to_string());
        self.post_held.insert(id.to_string());
        self.active_post += 1;
        self.active_post_processing = self.active_post;
        if let Some(task) = self
            .tasks
            .iter()
            .find(|t| t.get("id").and_then(Value::as_str) == Some(id))
        {
            if is_numeric_vid(task) {
                let gap = if provider == "app_race" { 150 } else { 1000 };
                self.cooldown_until = self.cooldown_until.max(now + gap);
            }
        }
        self.active = self.active.saturating_sub(1);
        self.emit("download-queue-changed", json!({}));
        let started = self.pump(now);
        self.pending_started.extend(started);
        true
    }

    pub fn finish_task(&mut self, id: &str, provider: &str, now: i64) {
        if self.post_held.remove(id) {
            self.active_post = self.active_post.saturating_sub(1);
            self.active_post_processing = self.active_post;
        }
        if !self.released.remove(id) {
            if let Some(task) = self
                .tasks
                .iter()
                .find(|t| t.get("id").and_then(Value::as_str) == Some(id))
            {
                if is_numeric_vid(task) {
                    let gap = if provider == "app_race" { 150 } else { 1000 };
                    self.cooldown_until = self.cooldown_until.max(now + gap);
                }
            }
            self.active = self.active.saturating_sub(1);
        }
        let save_path = self
            .tasks
            .iter()
            .find(|t| t.get("id").and_then(Value::as_str) == Some(id))
            .and_then(|t| {
                t.get("savePath")
                    .and_then(Value::as_str)
                    .map(|s| s.to_string())
            });
        self.running.remove(id);
        if let Some(path) = save_path {
            let still_used = self.tasks.iter().any(|t| {
                t.get("id").and_then(Value::as_str) == Some(id) && self.running.contains_key(id)
            });
            if !still_used {
                self.running_paths.remove(&path);
            }
        }
        let started = self.pump(now);
        self.pending_started.extend(started);
    }

    pub fn pause_all<F>(&mut self, now: i64, mut save: F) -> Result<usize, String>
    where
        F: FnMut(&[Value]) -> Result<(), String>,
    {
        let selected: Vec<usize> = self
            .tasks
            .iter()
            .enumerate()
            .filter(|(_, task)| {
                matches!(
                    task.get("status").and_then(Value::as_str),
                    Some("pending") | Some("downloading")
                ) || (task.get("status").and_then(Value::as_str) == Some("failed")
                    && task.get("retryAt").and_then(Value::as_i64).is_some())
            })
            .map(|(i, _)| i)
            .collect();
        let snapshot_tasks = self.tasks.clone();
        let snapshot_queue = self.queue.clone();
        let ids: Vec<String> = selected
            .iter()
            .filter_map(|i| {
                self.tasks[*i]
                    .get("id")
                    .and_then(Value::as_str)
                    .map(|s| s.to_string())
            })
            .collect();
        for index in &selected {
            if let Some(obj) = self.tasks[*index].as_object_mut() {
                obj.insert("status".into(), json!("stopped"));
                obj.insert("error".into(), json!("已手动暂停"));
                obj.insert("endTime".into(), json!(now));
                obj.insert("cancelled".into(), json!(true));
                obj.remove("retryAt");
                obj.remove("sourceRetries");
                obj.remove("sourceRetryLimit");
            }
        }
        self.queue.clear();
        if let Err(error) = save(&self.serializable_tasks()) {
            self.tasks = snapshot_tasks;
            self.queue = snapshot_queue;
            self.emit("download-queue-changed", json!({}));
            return Err(error);
        }
        for id in &ids {
            if let Some(flag) = self.running.get(id) {
                flag.store(true, Ordering::SeqCst);
            }
        }
        self.emit("download-queue-changed", json!({}));
        Ok(selected.len())
    }

    pub fn resume_all<F>(&mut self, now: i64, mut save: F) -> Result<usize, String>
    where
        F: FnMut(&[Value]) -> Result<(), String>,
    {
        let tasks_snapshot = self.tasks.clone();
        let selected: Vec<String> = self
            .tasks
            .iter()
            .filter(|task| {
                let status = task.get("status").and_then(Value::as_str).unwrap_or("");
                status == "stopped"
                    || status == "failed"
                    || status == "pending"
                    || (status == "completed"
                        && !has_complete_task_file(task, &tasks_snapshot, None))
            })
            .filter_map(|t| t.get("id").and_then(Value::as_str).map(|s| s.to_string()))
            .collect();
        if selected.is_empty() {
            return Ok(0);
        }
        let snapshot_tasks = self.tasks.clone();
        let snapshot_queue = self.queue.clone();
        for id in &selected {
            if let Some(index) = self.task_index(id) {
                let mut task = self.tasks[index].clone();
                repair_task_destination(&mut task, &mut self.tasks, &self.settings, &self.root);
                if let Some(obj) = task.as_object_mut() {
                    obj.insert("status".into(), json!("pending"));
                    obj.insert("progress".into(), json!(0));
                    obj.insert("receivedBytes".into(), json!(0));
                    obj.insert("totalBytes".into(), json!(0));
                    obj.insert("cancelled".into(), json!(false));
                    obj.remove("retryAt");
                    obj.remove("sourceRetries");
                    obj.remove("sourceRetryLimit");
                    obj.remove("error");
                    obj.remove("cancelSource");
                    obj.remove("writer");
                }
                if let Some(index) = self.task_index(id) {
                    self.tasks[index] = task;
                }
                if !self.queue.iter().any(|q| q == id) {
                    self.queue.push(id.clone());
                }
            }
        }
        if let Err(error) = save(&self.serializable_tasks()) {
            self.tasks = snapshot_tasks;
            self.queue = snapshot_queue;
            self.emit("download-queue-changed", json!({}));
            return Err(error);
        }
        self.clear_source_backoff();
        let _ = now;
        self.emit("download-queue-changed", json!({}));
        Ok(selected.len())
    }

    /// Manual retry / revive for one task; clears scheduled retry state.
    pub fn retry_task<F>(&mut self, id: &str, mut save: F) -> Result<bool, String>
    where
        F: FnMut(&[Value]) -> Result<(), String>,
    {
        let Some(index) = self.task_index(id) else {
            return Ok(false);
        };
        let snapshot_tasks = self.tasks.clone();
        let snapshot_queue = self.queue.clone();
        let mut task = self.tasks[index].clone();
        repair_task_destination(&mut task, &mut self.tasks, &self.settings, &self.root);
        if let Some(obj) = task.as_object_mut() {
            obj.insert("status".into(), json!("pending"));
            obj.insert("progress".into(), json!(0));
            obj.insert("receivedBytes".into(), json!(0));
            obj.insert("totalBytes".into(), json!(0));
            obj.insert("cancelled".into(), json!(false));
            obj.remove("error");
            obj.remove("retryAt");
            obj.remove("sourceRetries");
            obj.remove("sourceRetryLimit");
            obj.remove("cancelSource");
            obj.remove("writer");
        }
        if let Some(index) = self.task_index(id) {
            self.tasks[index] = task;
        }
        if !self.queue.iter().any(|q| q == id) {
            self.queue.push(id.to_string());
        }
        if let Err(error) = save(&self.serializable_tasks()) {
            self.tasks = snapshot_tasks;
            self.queue = snapshot_queue;
            self.emit("download-queue-changed", json!({}));
            return Err(error);
        }
        self.emit("download-queue-changed", json!({}));
        Ok(true)
    }

    pub fn cancel_scheduled_retries(&mut self, ids: &[String]) -> bool {
        let mut changed = false;
        for id in ids {
            if let Some(index) = self.task_index(id) {
                let status = self.tasks[index]
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let has_retry = self.tasks[index]
                    .get("retryAt")
                    .and_then(Value::as_i64)
                    .is_some();
                if status != "failed" || !has_retry {
                    continue;
                }
                let reason = self.tasks[index]
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let trimmed = reason.split(" 将在 ").next().unwrap_or("").to_string();
                let trimmed = if reason.contains(" 将在 ") {
                    trimmed
                } else {
                    reason.clone()
                };
                let message = format!(
                    "{}{}",
                    if trimmed.is_empty() {
                        String::new()
                    } else {
                        format!("{trimmed}；")
                    },
                    "已取消自动重试，请手动重试"
                );
                if let Some(obj) = self.tasks[index].as_object_mut() {
                    obj.insert("error".into(), json!(message));
                    obj.remove("retryAt");
                    obj.remove("sourceRetries");
                    obj.remove("sourceRetryLimit");
                }
                changed = true;
            }
        }
        changed
    }

    /// Stop one task and wait semantics for synchronous callers: mark stopped,
    /// remove from queue and request cancel on the running flag.
    pub fn stop_task(&mut self, id: &str, now: i64) -> bool {
        if let Some(flag) = self.running.get(id) {
            flag.store(true, Ordering::SeqCst);
        }
        self.queue.retain(|q| q != id);
        let Some(index) = self.task_index(id) else {
            return false;
        };
        if let Some(obj) = self.tasks[index].as_object_mut() {
            obj.insert("cancelled".into(), json!(true));
            obj.insert("status".into(), json!("stopped"));
            obj.remove("retryAt");
            obj.remove("sourceRetries");
            obj.remove("sourceRetryLimit");
        }
        let _ = now;
        true
    }

    pub fn task_in_flight(&self, task: &Value) -> bool {
        let id = task.get("id").and_then(Value::as_str).unwrap_or("");
        is_task_in_flight(task) || self.running.contains_key(id)
    }

    pub fn pending_count(&self) -> usize {
        self.queue.len()
    }

    pub fn active_count(&self) -> usize {
        self.active
    }

    pub fn post_processing_count(&self) -> usize {
        self.active_post
    }

    pub fn active_post_processing(&self) -> usize {
        self.active_post_processing
    }

    pub fn has_pending_temporaries_for(&self, task: &Value) -> bool {
        has_pending_temporaries(task, &self.tasks)
    }

    pub fn task_quality_defaults(&self, task: &Value) -> (String, String) {
        let quality = task
            .get("downloadQuality")
            .and_then(Value::as_str)
            .map(|s| s.to_string())
            .or_else(|| {
                self.settings
                    .get("download_quality")
                    .and_then(Value::as_str)
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| "auto".into());
        let codec = task
            .get("downloadCodec")
            .and_then(Value::as_str)
            .map(|s| s.to_string())
            .or_else(|| {
                self.settings
                    .get("download_codec")
                    .and_then(Value::as_str)
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| "h264".into());
        (quality, codec)
    }
}

/// Standard source label for download directory fallback (kept here for API
/// compatibility with callers that derive client defaults).
pub fn default_series_title(value: &str) -> String {
    let clean = sanitize_folder_name(value);
    if clean.is_empty() {
        "红果短剧".into()
    } else {
        clean
    }
}

pub fn task_duration_notice(progress: i64, received: i64, total: i64) -> i64 {
    if total > 0 {
        ((received as f64 / total as f64) * 100.0).floor().min(99.0) as i64
    } else {
        progress
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn now() -> i64 {
        now_ms()
    }

    fn pending_task(id: &str, vid: &str, index: i64, save_path: &str) -> Value {
        json!({
            "id": id, "type": "hongguo", "status": "pending",
            "savePath": save_path, "filename": format!("{id}.mp4"),
            "downloadQuality": "1080p",
            "hongguoInfo": {"vid": vid, "series_id": "100", "series_title": "测试剧", "vid_index": index},
        })
    }

    #[test]
    fn loads_interrupted_tasks_as_failed_and_migrates_identities() {
        let dir =
            std::env::temp_dir().join(format!("hg-queue-load-{}-{}", std::process::id(), now()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("one.mp4");
        std::fs::write(&file, vec![1u8; 120_000]).unwrap();
        let started = now();
        let saved = vec![
            json!({"id": "a", "status": "downloading", "startTime": started - 10, "savePath": file.display().to_string()}),
            json!({"id": "b", "status": "completed", "startTime": started, "endTime": started + 1000, "savePath": file.display().to_string()}),
            json!({"id": "c", "status": "pending", "startTime": started - 100}),
        ];
        let (tasks, migrated) = load_download_tasks(saved);
        assert_eq!(tasks[0]["id"], "b");
        assert_eq!(tasks[1]["id"], "a");
        assert_eq!(tasks[1]["status"], "failed");
        assert_eq!(tasks[1]["error"], "应用关闭时任务中断");
        assert_eq!(tasks[2]["status"], "failed");
        assert!(migrated);
        assert!(tasks[0]["fileIdentity"]["contentHash"].is_string());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn schedules_rejection_and_transient_retries_with_backoff_and_limits() {
        let mut settings = json!({});
        let task = pending_task("1", "1001", 1, "/tmp/1.mp4");
        let mut queue = DownloadQueue::new(vec![task], 1, settings.take(), "/tmp");
        let failure = QueueFailure {
            code: "SOURCE_UNAVAILABLE".into(),
            message: "取源被拒绝".into(),
            sources: vec![
                SourceFailure {
                    source: "web".into(),
                    code: "TIMEOUT".into(),
                    ..Default::default()
                },
                SourceFailure {
                    source: "app".into(),
                    code: "HTTP_403".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let t = now();
        queue.schedule_failure("1", &failure, t, |_| Ok(()));
        let task = &queue.tasks[0];
        assert_eq!(task["status"], "failed");
        assert_eq!(task["sourceRetries"], 1);
        assert_eq!(task["sourceRetryLimit"], 6);
        assert_eq!(task["retryAt"], t + 15_000);
        assert!(queue.cooldown_until >= t + 15_000);
        assert!(task["error"].as_str().unwrap().contains("1/6"));
        let failed_event = queue
            .events
            .iter()
            .find(|e| e["channel"] == "download-failed")
            .unwrap();
        assert_eq!(failed_event["payload"]["sourceRetries"], 1);
        // Manual cancel-scheduled-retry marks error and clears retryAt.
        assert!(queue.cancel_scheduled_retries(&["1".into()]));
        assert!(queue.tasks[0].get("retryAt").is_none());
        assert!(queue.tasks[0]["error"]
            .as_str()
            .unwrap()
            .contains("已取消自动重试"));
    }

    #[test]
    fn public_limited_and_network_failures_classify_exactly() {
        let task = pending_task("1", "1001", 1, "/tmp/1.mp4");
        let mut queue = DownloadQueue::new(vec![task], 1, json!({}), "/tmp");
        let limited = QueueFailure {
            code: "SOURCE_UNAVAILABLE".into(),
            message: "公开受限".into(),
            sources: vec![SourceFailure {
                source: "web".into(),
                code: "PUBLIC_ACCESS_LIMITED".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        queue.schedule_failure("1", &limited, now(), |_| Ok(()));
        assert!(queue.tasks[0].get("retryAt").is_none());
        assert!(queue.tasks[0]["error"]
            .as_str()
            .unwrap()
            .contains("本集不在官网公开片源范围"));
        let transient = QueueFailure {
            code: "DEVICE_REGISTRATION_FAILED".into(),
            message: "注册超时".into(),
            sources: vec![SourceFailure {
                source: "app".into(),
                code: "TIMEOUT".into(),
                registration_failure: Some("TIMEOUT".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(is_transient_registration_failure(&transient));
        assert!(!is_download_source_rejection(&transient));
        // Non-numeric task never deferred.
        let non_numeric = pending_task("2", "xifan:huabo:a:2", 2, "/tmp/2.mp4");
        let mut queue2 = DownloadQueue::new(vec![non_numeric], 1, json!({}), "/tmp");
        queue2.schedule_failure(
            "2",
            &QueueFailure::simple("ECONNRESET", "断开"),
            now(),
            |_| Ok(()),
        );
        assert!(queue2.tasks[0].get("retryAt").is_none());
    }

    #[test]
    fn pump_orders_episode_slots_respects_concurrency_paths_and_cooldown() {
        let tasks = vec![
            pending_task("a2", "1002", 2, "/tmp/2.mp4"),
            pending_task("other", "xifan:h:a:1", 1, "/tmp/o.mp4"),
            pending_task("a1", "1001", 1, "/tmp/1.mp4"),
        ];
        let mut queue = DownloadQueue::new(tasks, 2, json!({}), "/tmp");
        queue.queue = vec!["a2".into(), "other".into(), "a1".into()];
        queue.cooldown_until = now() + 10_000;
        let started = queue.pump(now());
        // With cooldown active only the non-Hongguo task starts.
        assert_eq!(started.len(), 1);
        assert_eq!(started[0]["id"], "other");
        assert_eq!(queue.active_count(), 1);
        queue.finish_task("other", "web", now());
        assert_eq!(queue.active_count(), 0);
        queue.cooldown_until = 0;
        // Slot ordering keeps episodes in ascending order even when queue starts out of order.
        assert_eq!(queue.queue, vec!["a1".to_string(), "a2".to_string()]);
        let started = queue.pump(now());
        assert_eq!(started.len(), 2);
        assert_eq!(started[0]["id"], "a1");
        assert_eq!(started[1]["id"], "a2");
        assert_eq!(queue.active_count(), 2);
        queue.finish_task("a1", "app", now());
        queue.finish_task("a2", "app_race", now());
        assert_eq!(queue.active_count(), 0);
    }

    #[test]
    fn release_network_slot_allows_post_processing_and_next_episode_start() {
        let tasks = vec![
            pending_task("1", "1001", 1, "/tmp/1.mp4"),
            pending_task("2", "1002", 2, "/tmp/2.mp4"),
        ];
        let mut queue = DownloadQueue::new(tasks, 1, json!({}), "/tmp");
        queue.queue = vec!["1".into(), "2".into()];
        let started = queue.pump(now());
        assert_eq!(started.len(), 1);
        let t = now();
        assert!(queue.release_network_slot("1", "app_race", t));
        assert!(!queue.release_network_slot("1", "app_race", t));
        assert_eq!(queue.active_count(), 0);
        assert_eq!(queue.post_processing_count(), 1);
        assert_eq!(queue.cooldown_until, t + 150);
        // Next Hongguo episode waits for cooldown; after it passes it starts while post-processing continues.
        assert!(queue.pump(t).is_empty());
        let started = queue.pump(t + 151);
        assert_eq!(started.len(), 1);
        assert_eq!(started[0]["id"], "2");
        queue.finish_task("1", "app_race", t + 151);
        assert_eq!(queue.post_processing_count(), 0);
        queue
            .cancel_flag("2")
            .unwrap()
            .store(true, Ordering::SeqCst);
        assert!(queue.cancel_flag("2").unwrap().load(Ordering::SeqCst));
    }

    #[test]
    fn pause_and_resume_all_roll_back_on_save_failure_and_restore_queue() {
        let tasks = vec![
            pending_task("1", "1001", 1, "/tmp/1.mp4"),
            pending_task("2", "1002", 2, "/tmp/2.mp4"),
        ];
        let mut queue = DownloadQueue::new(tasks, 1, json!({}), "/tmp");
        queue.queue = vec!["1".into(), "2".into()];
        let saved = RefCell::new(Vec::<Value>::new());
        let t = now();
        queue.tasks[0]["status"] = json!("failed");
        queue.tasks[0]["retryAt"] = json!(t + 30_000);
        // Save failure rolls back statuses and queue.
        let err = queue
            .pause_all(t, |tasks| {
                saved.borrow_mut().extend_from_slice(tasks);
                Err("disk full".into())
            })
            .unwrap_err();
        assert_eq!(err, "disk full");
        assert_eq!(queue.tasks[0]["status"], "failed");
        assert_eq!(queue.queue.len(), 2);
        // Successful pause marks pending/retrying tasks stopped and clears queue.
        let count = queue
            .pause_all(t, |tasks| {
                saved.borrow_mut().extend_from_slice(tasks);
                Ok(())
            })
            .unwrap();
        assert_eq!(count, 2);
        assert_eq!(queue.tasks[0]["status"], "stopped");
        assert_eq!(queue.tasks[0]["error"], "已手动暂停");
        assert!(queue.tasks[0].get("retryAt").is_none());
        assert!(queue.queue.is_empty());
        // Save failure on resume rolls back.
        let err = queue
            .resume_all(t, |_| Err("disk full".into()))
            .unwrap_err();
        assert_eq!(err, "disk full");
        assert_eq!(queue.tasks[0]["status"], "stopped");
        let count = queue.resume_all(t, |_| Ok(())).unwrap();
        assert_eq!(count, 2);
        assert_eq!(queue.tasks[0]["status"], "pending");
        assert_eq!(queue.queue, vec!["1".to_string(), "2".to_string()]);
        assert_eq!(queue.source_rejection_streak, 0);
        assert_eq!(queue.cooldown_until, 0);
    }

    #[test]
    fn retry_fire_and_manual_retry_restore_pending_with_save_rollback() {
        let tasks = vec![pending_task("1", "1001", 1, "/tmp/1.mp4")];
        let mut queue = DownloadQueue::new(tasks, 1, json!({}), "/tmp");
        let t = now();
        queue.tasks[0]["status"] = json!("failed");
        queue.tasks[0]["retryAt"] = json!(t + 3000);
        queue.tasks[0]["error"] = json!("超时");
        // Persistence failure leaves failed state and removes queued entry.
        let fired = queue
            .fire_retry("1", t + 3000, |_| Err("disk full".into()))
            .unwrap();
        assert!(!fired);
        assert_eq!(queue.tasks[0]["status"], "failed");
        assert!(queue.tasks[0].get("retryAt").is_none());
        assert!(!queue.queue.contains(&"1".to_string()));
        // Manual retry resets the task and enqueues it.
        queue.tasks[0]["status"] = json!("failed");
        assert!(queue.retry_task("1", |_| Ok(())).unwrap());
        assert_eq!(queue.tasks[0]["status"], "pending");
        assert!(queue.queue.contains(&"1".to_string()));
        assert!(queue.tasks[0].get("error").is_none());
    }

    #[test]
    fn post_processing_backpressure_pauses_new_downloads_until_below_limit() {
        let t = 10_000i64;
        let tasks = vec![
            pending_task("x1", "xifan:1", 1, "/tmp/x1.mp4"),
            pending_task("x2", "xifan:2", 2, "/tmp/x2.mp4"),
            pending_task("x3", "xifan:3", 3, "/tmp/x3.mp4"),
            pending_task("x4", "xifan:4", 4, "/tmp/x4.mp4"),
        ];
        let mut queue = DownloadQueue::new(tasks, 3, json!({}), "/tmp");
        assert_eq!(queue.max_concurrent_transcode, 1);
        assert_eq!(max_post_processing_tasks(1), 2);
        assert_eq!(max_post_processing_tasks(0), 2);
        assert_eq!(max_post_processing_tasks(3), 4);
        queue.set_max_concurrent_transcode(1);
        queue.queue = vec!["x1".into(), "x2".into(), "x3".into(), "x4".into()];
        let started = queue.pump(t);
        assert_eq!(
            started
                .iter()
                .map(|task| task["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["x1", "x2", "x3"]
        );
        // x1 finishes network transfer; x4 takes the freed download slot.
        assert!(queue.release_network_slot("x1", "xifan", t));
        assert_eq!(queue.post_processing_count(), 1);
        assert_eq!(queue.active_count(), 3);
        let started = queue.pump(t);
        assert_eq!(
            started
                .iter()
                .map(|task| task["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["x4"]
        );
        // A fifth task waits once two tasks are in post-processing.
        let mut x5 = pending_task("x5", "xifan:5", 5, "/tmp/x5.mp4");
        x5["status"] = json!("pending");
        queue.tasks.push(x5);
        queue.queue.push("x5".into());
        assert!(queue.release_network_slot("x2", "xifan", t));
        assert_eq!(queue.post_processing_count(), 2);
        assert!(queue.pump(t).is_empty());
        // Completing one post-processing task relieves backpressure.
        queue.finish_task("x1", "xifan", t);
        assert_eq!(queue.post_processing_count(), 1);
        let started = queue.pump(t);
        assert_eq!(
            started
                .iter()
                .map(|task| task["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["x5"]
        );
        // Fast downloads cannot exceed the post-processing cap (max concurrent transcode = 1).
        queue.finish_task("x2", "xifan", t);
        queue.finish_task("x3", "xifan", t);
        queue.finish_task("x4", "xifan", t);
        queue.finish_task("x5", "xifan", t);
        assert_eq!(queue.post_processing_count(), 0);
        assert_eq!(queue.active_count(), 0);
        // Raising the transcode concurrency raises the post-processing cap.
        queue.set_max_concurrent_transcode(2);
        assert_eq!(queue.post_processing_limit(), 3);
    }
}
