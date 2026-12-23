//! HTTP server implementing the Node `server/index.cjs` routes with std TCP,
//! persistent task queue, disconnect-aware search cancellation and ranged files.

use crate::media::{DownloadCtx, MediaBackend, MergeCtx, MergeInput};
use crate::search::SearchCursors;
use crate::storage::{make_task, Storage};
use crate::{assert_fields, mount_changed, numeric_id, numeric_id_str, safe_error, ApiError};
use chrono::Utc;
use hg_sources::cover::normalize_cover_url;
use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use unicode_normalization::UnicodeNormalization;
use url::Url;

const MAX_BODY: usize = 65536;
const PUBLIC_INDEX: &[u8] = include_bytes!("../public/index.html");
const PUBLIC_APP_JS: &[u8] = include_bytes!("../public/app.js");
const PUBLIC_STYLES: &[u8] = include_bytes!("../public/styles.css");
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' https:; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'";

pub trait SearchProvider: Send + Sync {
    fn search(
        &self,
        keyword: &str,
        page: i64,
        deadline_ms: i64,
        cancel: Arc<AtomicBool>,
    ) -> Result<Value, ApiError>;
}

pub struct DefaultSearchProvider {
    cursors: Mutex<SearchCursors>,
}

impl Default for DefaultSearchProvider {
    fn default() -> Self {
        Self {
            cursors: Mutex::new(SearchCursors::new(100)),
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn now_ms_u64() -> u64 {
    now_ms().max(0) as u64
}

fn plain_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn clean_text(value: &str) -> String {
    value
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#0?39;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
        .trim()
        .to_string()
}

fn number_from(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

pub fn parse_website_search_payload(payload: &Value) -> Result<Value, ApiError> {
    if payload.is_null() || payload == &json!("") {
        return Err(ApiError::new("搜索响应为空", 500, None));
    }
    if !payload.is_object() {
        return Err(ApiError::new("搜索返回异常数据", 500, None));
    }
    if let Some(code) = payload.get("code").and_then(Value::as_str) {
        let message = payload
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or(code);
        return Err(ApiError::new(
            format!("搜索服务暂不可用（{message}）"),
            500,
            None,
        ));
    }
    let Some(list) = payload.get("searchList").and_then(Value::as_array) else {
        return Err(ApiError::new("搜索返回异常数据", 500, None));
    };
    let mut seen = std::collections::HashSet::new();
    let mut results = Vec::new();
    for item in list {
        let video_data = item
            .get("video_data")
            .filter(|v| v.as_object().map(|o| !o.is_empty()).unwrap_or(false));
        let video = video_data.unwrap_or(item);
        let sid = {
            let a = plain_string(video.get("series_id"));
            let b = plain_string(item.get("series_id"));
            let c = plain_string(item.get("keyword"));
            if !a.trim().is_empty() {
                a.trim().to_string()
            } else if !b.trim().is_empty() {
                b.trim().to_string()
            } else {
                c.trim().to_string()
            }
        };
        let title = {
            let raw = [
                video.get("series_name"),
                video.get("series_title"),
                item.get("name"),
                video.get("title"),
            ]
            .into_iter()
            .find_map(|v| v.and_then(Value::as_str).filter(|s| !s.is_empty()))
            .unwrap_or("");
            clean_text(raw)
        };
        if sid.len() < 6
            || !sid.chars().all(|c| c.is_ascii_digit())
            || title.is_empty()
            || !seen.insert(sid.clone())
        {
            continue;
        }
        let cover_raw = plain_string(video.get("series_cover"))
            .or_else_nonempty(|| plain_string(video.get("cover")))
            .replace("\\u002F", "/")
            .replace("\\/", "/")
            .replace("\\u0026", "&")
            .replace("&amp;", "&");
        let cover = normalize_cover_url(&cover_raw);
        let episode_count = {
            let direct =
                number_from(video.get("episode_cnt")).filter(|n| n.fract() == 0.0 && *n > 0.0);
            if let Some(n) = direct {
                n as i64
            } else {
                let right = video
                    .get("episode_right_text")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                Regex::new(r"(\d+)\s*集")
                    .unwrap()
                    .captures(right)
                    .and_then(|c| c[1].parse::<i64>().ok())
                    .unwrap_or(0)
            }
        };
        let tags = video
            .get("series_tags")
            .or_else(|| item.get("tags"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| {
                        let label = if let Some(s) = t.as_str() {
                            s.to_string()
                        } else {
                            t.get("name")
                                .or_else(|| t.get("tag_name"))
                                .or_else(|| t.get("title"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string()
                        };
                        let text = label.trim().to_string();
                        if text.is_empty() {
                            None
                        } else {
                            Some(text)
                        }
                    })
                    .take(4)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let description = clean_text(
            video
                .get("series_intro")
                .and_then(Value::as_str)
                .unwrap_or(""),
        );
        let mut entry = Map::new();
        entry.insert("series_id".into(), json!(sid));
        entry.insert("series_title".into(), json!(title));
        entry.insert("cover".into(), json!(cover));
        entry.insert("episode_count".into(), json!(episode_count));
        entry.insert("tags".into(), json!(tags));
        entry.insert("description".into(), json!(description));
        for key in [
            "rating",
            "score",
            "series_score",
            "book_score",
            "score_text",
        ] {
            if let Some(raw) = video.get(key).or_else(|| item.get(key)) {
                let text = plain_string(Some(raw));
                if let Some(caps) = Regex::new(r"^(\d+(?:\.\d+)?)\s*分?$")
                    .unwrap()
                    .captures(text.trim())
                {
                    if let Ok(n) = caps[1].parse::<f64>() {
                        entry.insert("rating".into(), json!(n));
                        break;
                    }
                }
            }
        }
        if let Some(raw) = video
            .get("heat_info")
            .or_else(|| video.get("heat_text"))
            .or_else(|| item.get("heat_text"))
        {
            let text = plain_string(Some(raw)).trim().to_string();
            if !text.is_empty() {
                entry.insert("heat".into(), json!(text));
            }
        }
        entry.insert(
            "url".into(),
            json!(format!("https://hongguoduanju.com/detail?series_id={sid}")),
        );
        results.push(Value::Object(entry));
    }
    if results.is_empty() && !list.is_empty() {
        return Err(ApiError::new("搜索返回的条目无法识别", 500, None));
    }
    let total = number_from(payload.get("totalCount"))
        .filter(|n| *n >= 0.0)
        .map(|n| n as i64)
        .unwrap_or(results.len() as i64);
    let total_pages = number_from(payload.get("totalPages"))
        .filter(|n| *n >= 0.0)
        .map(|n| n as i64)
        .unwrap_or(0);
    let page = number_from(payload.get("pageNum"))
        .filter(|n| *n >= 1.0)
        .map(|n| n as i64)
        .unwrap_or(1);
    Ok(json!({
        "results": results,
        "total": total,
        "totalPages": total_pages,
        "page": page,
        "hasMore": payload.get("hasMore") == Some(&Value::Bool(true)),
    }))
}

trait StringExt {
    fn or_else_nonempty(self, f: impl FnOnce() -> String) -> String;
}
impl StringExt for String {
    fn or_else_nonempty(self, f: impl FnOnce() -> String) -> String {
        if self.trim().is_empty() {
            f()
        } else {
            self
        }
    }
}

impl SearchProvider for DefaultSearchProvider {
    fn search(
        &self,
        keyword: &str,
        page: i64,
        deadline_ms: i64,
        cancel: Arc<AtomicBool>,
    ) -> Result<Value, ApiError> {
        let kw: String = keyword.nfkc().collect::<String>().trim().to_string();
        if kw.is_empty() || kw.chars().count() > 200 {
            return Err(ApiError::fail("请输入 1 至 200 字的搜索词"));
        }
        let page = page.clamp(1, 50);
        let cache_key = SearchCursors::key(&kw, page);
        let usable = {
            let cursors = self.cursors.lock().unwrap_or_else(|e| e.into_inner());
            cursors.usable(&kw, page, now_ms_u64()).is_some()
        };
        if page > 1 && !usable {
            return Err(ApiError::new(
                "搜索分页会话已失效，请从第一页重新搜索",
                409,
                None,
            ));
        }
        let deadline = if deadline_ms > 0 {
            deadline_ms
        } else {
            now_ms() + 20_000
        };
        let remaining = deadline - now_ms();
        if remaining < 1000 {
            return Err(ApiError::new("搜索超时，请稍后重试", 500, None));
        }
        let mut url = Url::parse("https://hongguoduanju.com/api/search/result").unwrap();
        url.query_pairs_mut()
            .append_pair("aid", "8662")
            .append_pair("query", &kw)
            .append_pair("page", &page.to_string());
        let timeout = remaining.min(20_000) as u64;
        let request = hg_net::http::HttpRequest::get(url.as_str())
            .header("User-Agent", crate::media::WEB_UA)
            .header("Accept", "application/json, text/plain, */*")
            .header("Accept-Language", "zh-CN,zh;q=0.9")
            .header("Referer", "https://hongguoduanju.com/")
            .timeout_ms(timeout)
            .max_redirects(5)
            .max_bytes(8 * 1024 * 1024);
        let mut last_error = ApiError::new("搜索网络异常：连接失败", 500, None);
        for attempt in 0..2 {
            if cancel.load(Ordering::SeqCst) {
                return Err(ApiError::new("搜索已取消", 500, None));
            }
            if deadline - now_ms() < 1000 {
                last_error = ApiError::new("搜索超时，请稍后重试", 500, None);
                break;
            }
            let req = hg_net::http::HttpRequest {
                timeout_ms: timeout.min((deadline - now_ms()).max(1000) as u64),
                ..request.clone()
            };
            match hg_net::http::request(&hg_net::http::ProxyMode::System, &req) {
                Ok(response) => {
                    if response.status == 429 {
                        last_error = ApiError::new("搜索请求过于频繁，请稍后重试", 500, None);
                    } else if response.status == 408 {
                        last_error = ApiError::new("搜索超时，请稍后重试", 500, None);
                    } else if response.status >= 500 {
                        last_error = ApiError::new(
                            format!("搜索服务暂不可用（HTTP {}）", response.status),
                            500,
                            None,
                        );
                    } else if response.status >= 400 {
                        last_error = ApiError::new(
                            format!("搜索接口已变化（HTTP {}）", response.status),
                            500,
                            None,
                        );
                        return Err(last_error);
                    } else {
                        match response.json() {
                            Ok(payload) => {
                                let parsed = parse_website_search_payload(&payload)?;
                                let has_more = parsed
                                    .get("hasMore")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                {
                                    let mut cursors =
                                        self.cursors.lock().unwrap_or_else(|e| e.into_inner());
                                    cursors.remember(
                                        &kw,
                                        page,
                                        "app",
                                        Some(page.to_string()),
                                        has_more,
                                        now_ms_u64(),
                                    );
                                }
                                let mut value = parsed;
                                value["keyword"] = json!(kw);
                                return Ok(value);
                            }
                            Err(message) => {
                                if message.is_empty() {
                                    last_error = ApiError::new("搜索失败：未知错误", 500, None);
                                } else {
                                    last_error = ApiError::new("搜索响应为空", 500, None);
                                }
                            }
                        }
                    }
                }
                Err(err) => {
                    let timeout =
                        err.to_ascii_lowercase().contains("timeout") || err.contains("超时");
                    last_error = if timeout {
                        ApiError::new("搜索超时，请稍后重试", 500, None)
                    } else {
                        ApiError::new(format!("搜索网络异常：{err}"), 500, None)
                    };
                }
            }
            if attempt == 0 {
                if deadline - now_ms() < 1400 {
                    break;
                }
                thread::sleep(Duration::from_millis(400));
            }
        }
        Err(last_error)
    }
}

pub struct ServerOptions {
    pub token: String,
    pub data_root: PathBuf,
    pub download_root: PathBuf,
    pub media: Arc<dyn MediaBackend>,
    pub search: Option<Arc<dyn SearchProvider>>,
    pub auto_start: bool,
    pub version: String,
    pub download_gap_ms: u64,
}

impl ServerOptions {
    pub fn new(
        token: impl Into<String>,
        data_root: impl Into<PathBuf>,
        download_root: impl Into<PathBuf>,
        media: Arc<dyn MediaBackend>,
    ) -> Self {
        Self {
            token: token.into(),
            data_root: data_root.into(),
            download_root: download_root.into(),
            media,
            search: None,
            auto_start: true,
            version: env!("CARGO_PKG_VERSION").to_string(),
            download_gap_ms: 1000,
        }
    }
}

struct QueueState {
    draining: bool,
    next_download_at: u64,
}

struct Inner {
    token_digest: [u8; 32],
    version: String,
    storage: Mutex<Storage>,
    media: Arc<dyn MediaBackend>,
    search: Arc<dyn SearchProvider>,
    stopped: AtomicBool,
    accept_shutdown: AtomicBool,
    auto_start: bool,
    reading: AtomicUsize,
    controllers: Mutex<HashMap<String, Arc<AtomicBool>>>,
    queue: Mutex<QueueState>,
    queue_cv: Condvar,
    download_gap_ms: u64,
}

impl Inner {
    fn authorized(&self, authorization: &str) -> bool {
        let digest = Sha256::digest(authorization.as_bytes());
        let mut diff = 0u8;
        for (a, b) in self.token_digest.iter().zip(digest.iter()) {
            diff |= a ^ b;
        }
        diff == 0
    }
    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
    fn interrupt_stopped(&self) {
        if let Ok(mut storage) = self.storage.lock() {
            let _ =
                storage.interrupt_queued("下载挂载已变化，已暂停剩余任务；请恢复原挂载后手动重试");
        } else {
            self.stopped.store(true, Ordering::SeqCst);
        }
    }
    fn drain(&self) {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.draining = true;
        self.queue_cv.notify_all();
    }
}

pub struct App {
    inner: Arc<Inner>,
    addr: std::net::SocketAddr,
    accept_thread: Mutex<Option<JoinHandle<()>>>,
    worker_thread: Mutex<Option<JoinHandle<()>>>,
}

fn validate_token(token: &str) -> Result<[u8; 32], ApiError> {
    if token.len() < 32 || token.len() > 256 || token.chars().any(|c| c.is_whitespace()) {
        return Err(ApiError::fail(
            "必须配置 32 至 256 字符的 HONGGUO_TOKEN，不得含空白",
        ));
    }
    let digest = Sha256::digest(format!("Bearer {token}").as_bytes());
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    Ok(out)
}

fn pauses_downloads(error: &ApiError) -> bool {
    if matches!(error.upstream_status, Some(403) | Some(429)) {
        return true;
    }
    if matches!(
        error.code.as_deref(),
        Some("BUSINESS_REJECTED" | "DEVICE_REGISTRATION_FAILED")
    ) {
        return true;
    }
    if error.code.as_deref() == Some("SOURCE_UNAVAILABLE") {
        let re = Regex::new(r"^(?:BUSINESS_REJECTED|DEVICE_REGISTRATION_FAILED|HTTP_(?:403|429))$")
            .unwrap();
        return error.sources.iter().any(|s| {
            s.get("source").and_then(Value::as_str) == Some("app")
                && re.is_match(s.get("code").and_then(Value::as_str).unwrap_or(""))
        });
    }
    false
}

fn worker_loop(inner: Arc<Inner>) {
    loop {
        if inner.is_stopped() {
            break;
        }
        // Wait for a drain request when idle.
        {
            let mut q = inner.queue.lock().unwrap_or_else(|e| e.into_inner());
            while !q.draining && !inner.is_stopped() {
                q = inner.queue_cv.wait(q).unwrap_or_else(|e| e.into_inner());
            }
        }
        if inner.is_stopped() {
            break;
        }

        // Pick the first queued task.
        let picked: Option<(usize, Value)> = {
            let storage = inner.storage.lock().unwrap_or_else(|e| e.into_inner());
            storage
                .tasks
                .iter()
                .enumerate()
                .find(|(_, t)| t.get("status").and_then(Value::as_str) == Some("queued"))
                .map(|(i, t)| (i, t.clone()))
        };
        let Some((index, mut task)) = picked else {
            let mut q = inner.queue.lock().unwrap_or_else(|e| e.into_inner());
            if !inner.is_stopped() {
                q.draining = false;
            }
            continue;
        };
        let is_download = task.get("type").and_then(Value::as_str) == Some("download");
        if is_download {
            let next = inner
                .queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .next_download_at;
            let now = now_ms_u64();
            if next > now {
                let mut q = inner.queue.lock().unwrap_or_else(|e| e.into_inner());
                let wait = Duration::from_millis(next - now);
                if !inner.is_stopped() {
                    let (guard, _) = inner
                        .queue_cv
                        .wait_timeout(q, wait)
                        .unwrap_or_else(|e| e.into_inner());
                    q = guard;
                    drop(q);
                    continue;
                }
                drop(q);
                continue;
            }
        }
        if inner.is_stopped() {
            break;
        }

        // Mark running.
        let start_result = {
            let mut storage = inner.storage.lock().unwrap_or_else(|e| e.into_inner());
            storage.update(index, &json!({"status":"running","error":"","progress":0}))
        };
        if start_result.is_err() {
            inner.stopped.store(true, Ordering::SeqCst);
            break;
        }
        task = inner.storage.lock().unwrap().tasks[index].clone();

        let cancel = Arc::new(AtomicBool::new(false));
        if let Some(id) = task.get("id").and_then(Value::as_str) {
            inner
                .controllers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id.to_string(), cancel.clone());
        }
        let storage_failed = Arc::new(AtomicBool::new(false));
        let last_update = Arc::new(Mutex::new(Instant::now() - Duration::from_secs(2)));
        let update_inner = Arc::clone(&inner);
        let update_cancel = cancel.clone();
        let update_failed = storage_failed.clone();
        let update_last = last_update.clone();
        let task_id = task
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let task_id_worker = task_id.clone();
        let update = Arc::new(move |progress: i64| {
            if update_failed.load(Ordering::SeqCst) {
                return;
            }
            {
                let mut last = update_last.lock().unwrap_or_else(|e| e.into_inner());
                if last.elapsed() < Duration::from_millis(1000) {
                    return;
                }
                *last = Instant::now();
            }
            let result = (|| -> Result<(), ApiError> {
                let mut storage = update_inner
                    .storage
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let current_idx = storage
                    .find_index(&task_id_worker)
                    .ok_or_else(|| ApiError::fail("任务不存在"))?;
                let status = storage.tasks[current_idx]
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if status != "running" {
                    return Ok(());
                }
                storage.update(current_idx, &json!({"progress": progress}))
            })();
            if result.is_err() {
                update_failed.store(true, Ordering::SeqCst);
                update_inner.stopped.store(true, Ordering::SeqCst);
                update_cancel.store(true, Ordering::SeqCst);
                update_inner.queue_cv.notify_all();
            }
        });

        let media = inner.media.clone();
        let storage_arc_inner = Arc::clone(&inner);
        let outcome =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<(), ApiError> {
                let task_type = task.get("type").and_then(Value::as_str).unwrap_or("");
                if task_type == "merge" {
                    let dir = {
                        let storage = storage_arc_inner
                            .storage
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        storage.directory(&task)?
                    };
                    let destination = {
                        let storage = storage_arc_inner
                            .storage
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        storage.output(&task)?
                    };
                    let mut inputs = Vec::new();
                    if let Some(ids) = task.get("taskIds").and_then(Value::as_array) {
                        let storage = storage_arc_inner
                            .storage
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        for id in ids {
                            let id = id.as_str().unwrap_or("");
                            let (_, input) = storage.get_clone(id)?;
                            if input.get("type").and_then(Value::as_str) != Some("download")
                                || input.get("status").and_then(Value::as_str) != Some("completed")
                                || input.get("seriesId").and_then(Value::as_str)
                                    != task.get("seriesId").and_then(Value::as_str)
                            {
                                return Err(ApiError::fail("只能合并同剧已完成的下载"));
                            }
                            let (path, _, _) = storage.artifact(&input)?;
                            inputs.push(MergeInput {
                                path,
                                quality: input
                                    .get("quality")
                                    .and_then(Value::as_str)
                                    .unwrap_or("auto")
                                    .to_string(),
                                episode_index: input
                                    .get("episodeIndex")
                                    .and_then(Value::as_i64)
                                    .unwrap_or(0),
                            });
                        }
                    }
                    let ctx = MergeCtx {
                        destination,
                        directory: dir,
                        cancel: cancel.clone(),
                        update: update.clone(),
                        inputs,
                    };
                    media.merge(&task, &ctx)
                } else {
                    let (destination, directory) = {
                        let mut storage = storage_arc_inner
                            .storage
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        (storage.output(&task)?, storage.directory(&task)?)
                    };
                    let ctx = DownloadCtx {
                        destination,
                        directory,
                        cancel: cancel.clone(),
                        update: update.clone(),
                    };
                    media.download(&task, &ctx)
                }
            }))
            .unwrap_or_else(|_| Err(ApiError::new("操作失败", 500, None)));

        let storage_failed_now = storage_failed.load(Ordering::SeqCst);
        if !storage_failed_now {
            match outcome {
                Ok(()) => {
                    let mut storage = inner.storage.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(idx) = storage.find_index(&task_id) {
                        if storage.tasks[idx].get("status").and_then(Value::as_str)
                            == Some("running")
                        {
                            if let Err(err) = storage.complete(idx) {
                                let _ = err;
                            }
                        }
                    }
                }
                Err(error) => {
                    let status_running = {
                        let storage = inner.storage.lock().unwrap_or_else(|e| e.into_inner());
                        storage
                            .tasks
                            .iter()
                            .find(|t| t.get("id").and_then(Value::as_str) == Some(task_id.as_str()))
                            .and_then(|t| t.get("status").and_then(Value::as_str))
                            == Some("running")
                    };
                    if status_running {
                        let mut storage = inner.storage.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(idx) = storage.find_index(&task_id) {
                            let _ = storage.update(idx, &json!({"status":"failed","error":safe_error(&error.message, error.code.as_deref())}));
                        }
                    }
                    if error.code.as_deref() == Some("MOUNT_CHANGED") {
                        inner.interrupt_stopped();
                    } else if pauses_downloads(&error) {
                        if let Ok(mut storage) = inner.storage.lock() {
                            let _ = storage
                                .interrupt_queued("来源拒绝请求，已暂停队列；请稍后手动重试");
                        }
                    }
                }
            }
        }
        inner
            .controllers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&task_id);
        if is_download {
            let mut q = inner.queue.lock().unwrap_or_else(|e| e.into_inner());
            q.next_download_at = now_ms_u64() + inner.download_gap_ms;
        }
        inner.queue_cv.notify_all();
    }
}

impl App {
    pub fn start(options: ServerOptions, bind_addr: &str) -> Result<Self, ApiError> {
        let token_digest = validate_token(&options.token)?;
        let storage = Storage::new(&options.data_root, &options.download_root)?;
        let search = options
            .search
            .unwrap_or_else(|| Arc::new(DefaultSearchProvider::default()));
        let inner = Arc::new(Inner {
            token_digest,
            version: options.version,
            storage: Mutex::new(storage),
            media: options.media,
            search,
            stopped: AtomicBool::new(false),
            accept_shutdown: AtomicBool::new(false),
            auto_start: options.auto_start,
            reading: AtomicUsize::new(0),
            controllers: Mutex::new(HashMap::new()),
            queue: Mutex::new(QueueState {
                draining: false,
                next_download_at: 0,
            }),
            queue_cv: Condvar::new(),
            download_gap_ms: options.download_gap_ms,
        });
        let listener = std::net::TcpListener::bind(bind_addr)
            .map_err(|err| ApiError::new(format!("服务启动失败：{}", err.kind()), 500, None))?;
        listener
            .set_nonblocking(true)
            .map_err(|err| ApiError::new(err.to_string(), 500, None))?;
        let addr = listener
            .local_addr()
            .map_err(|err| ApiError::new(err.to_string(), 500, None))?;

        let worker_inner = Arc::clone(&inner);
        let worker_thread = thread::spawn(move || worker_loop(worker_inner));
        if options.auto_start {
            inner.drain();
        }
        let accept_inner = Arc::clone(&inner);
        let accept_thread = thread::spawn(move || loop {
            if accept_inner.accept_shutdown.load(Ordering::SeqCst) {
                break;
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    let conn_inner = Arc::clone(&accept_inner);
                    thread::spawn(move || {
                        let _ = handle_connection(stream, conn_inner);
                    });
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => thread::sleep(Duration::from_millis(10)),
            }
        });
        Ok(Self {
            inner,
            addr,
            accept_thread: Mutex::new(Some(accept_thread)),
            worker_thread: Mutex::new(Some(worker_thread)),
        })
    }

    pub fn local_addr(&self) -> std::net::SocketAddr {
        self.addr
    }
    pub fn drain(&self) {
        self.inner.drain();
    }

    pub fn close(&self) -> Result<(), ApiError> {
        let already = self.inner.stopped.swap(true, Ordering::SeqCst);
        self.inner.accept_shutdown.store(true, Ordering::SeqCst);
        self.inner.queue_cv.notify_all();
        // Interrupt running tasks before aborting their work.
        if !already {
            if let Ok(mut storage) = self.inner.storage.lock() {
                let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                let snapshot = storage.tasks.clone();
                let mut any = false;
                for task in storage.tasks.iter_mut() {
                    if task.get("status").and_then(Value::as_str) == Some("running") {
                        task["status"] = json!("interrupted");
                        task["error"] = json!("服务已停止，请手动重试");
                        task["updatedAt"] = json!(now);
                        any = true;
                    }
                }
                if any {
                    if storage.save().is_err() {
                        storage.tasks = snapshot;
                    }
                }
            }
        }
        for (_, cancel) in self
            .inner
            .controllers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
        {
            cancel.store(true, Ordering::SeqCst);
        }
        self.inner.queue_cv.notify_all();
        if let Some(handle) = self
            .worker_thread
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = handle.join();
        }
        if let Some(handle) = self
            .accept_thread
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = handle.join();
        }
        Ok(())
    }

    // Test/embedded inspection helpers.
    #[cfg(test)]
    pub fn is_stopped_for_test(&self) -> bool {
        self.inner.is_stopped()
    }

    pub fn with_store<R>(&self, f: impl FnOnce(&Storage) -> R) -> R {
        let storage = self.inner.storage.lock().unwrap_or_else(|e| e.into_inner());
        f(&storage)
    }
    pub fn with_store_mut<R>(&self, f: impl FnOnce(&mut Storage) -> R) -> R {
        let mut storage = self.inner.storage.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut storage)
    }
}

struct Request {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn read_request(stream: &mut std::net::TcpStream) -> Result<Request, ApiError> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = stream
            .read(&mut chunk)
            .map_err(|_| ApiError::fail("请求读取失败"))?;
        if n == 0 {
            return Err(ApiError::fail("请求为空"));
        }
        buffer.extend_from_slice(&chunk[..n]);
        if buffer.len() > MAX_BODY + 65536 {
            return Err(ApiError::new("请求过大", 413, None));
        }
        if let Some(pos) = find_bytes(&buffer, b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_uppercase();
    let target = parts.next().unwrap_or("").to_string();
    if method.is_empty() || target.is_empty() {
        return Err(ApiError::fail("请求格式无效"));
    }
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            let key = name.trim().to_ascii_lowercase();
            let val = value.trim().to_string();
            headers
                .entry(key)
                .and_modify(|existing: &mut String| {
                    existing.push_str(", ");
                    existing.push_str(&val);
                })
                .or_insert(val);
        }
    }
    let content_length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if content_length > MAX_BODY {
        return Err(ApiError::new("请求过大", 413, None));
    }
    let mut body = buffer[header_end..].to_vec();
    while body.len() < content_length {
        let n = stream
            .read(&mut chunk)
            .map_err(|_| ApiError::fail("请求读取失败"))?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
        if body.len() > MAX_BODY {
            return Err(ApiError::new("请求过大", 413, None));
        }
    }
    body.truncate(content_length);
    Ok(Request {
        method,
        target,
        headers,
        body,
    })
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        429 => "Too Many Requests",
        499 => "Client Closed Request",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "OK",
    }
}

fn write_response(
    stream: &mut std::net::TcpStream,
    status: u16,
    content_type: &str,
    extra_headers: &[(&str, String)],
    body: &[u8],
    head_only: bool,
) -> std::io::Result<()> {
    let mut headers = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: {}\r\n",
        status, reason(status), content_type, body.len(), CSP
    );
    for (name, value) in extra_headers {
        headers.push_str(&format!("{name}: {value}\r\n"));
    }
    headers.push_str("\r\n");
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    stream.write_all(headers.as_bytes())?;
    if !head_only {
        stream.write_all(body)?;
    }
    let _ = stream.flush();
    Ok(())
}

fn send_json(stream: &mut std::net::TcpStream, status: u16, value: &Value) {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    let _ = write_response(
        stream,
        status,
        "application/json; charset=utf-8",
        &[],
        &body,
        false,
    );
}

fn api_error_body(error: &ApiError) -> Value {
    if error.code.as_deref() == Some("MOUNT_CHANGED") {
        json!({"success": false, "code": "MOUNT_CHANGED", "error": safe_error(&error.message, error.code.as_deref())})
    } else {
        json!({"success": false, "error": safe_error(&error.message, error.code.as_deref())})
    }
}

fn parse_json_body(request: &Request) -> Result<Value, ApiError> {
    let content_type = request
        .headers
        .get("content-type")
        .map(|s| s.as_str())
        .unwrap_or("");
    let re = Regex::new(r"(?i)^application/json(?:;|$)").unwrap();
    if !re.is_match(content_type) {
        return Err(ApiError::new("请求必须使用 application/json", 415, None));
    }
    if request.body.len() > MAX_BODY {
        return Err(ApiError::new("请求过大", 413, None));
    }
    serde_json::from_slice(&request.body).map_err(|_| ApiError::new("JSON 格式无效", 400, None))
}

fn handle_connection(mut stream: std::net::TcpStream, inner: Arc<Inner>) -> std::io::Result<()> {
    let _ = stream.set_nodelay(true);
    let request = match read_request(&mut stream) {
        Ok(req) => req,
        Err(err) => {
            send_json(&mut stream, err.status.max(400), &api_error_body(&err));
            return Ok(());
        }
    };
    let url = match Url::parse(&format!("http://localhost{}", request.target)) {
        Ok(url) => url,
        Err(_) => {
            let err = ApiError::fail("请求地址无效");
            send_json(&mut stream, 400, &api_error_body(&err));
            return Ok(());
        }
    };
    let path = url.path().to_string();
    if path == "/health" && request.method == "GET" {
        let stopped = inner.is_stopped();
        send_json(
            &mut stream,
            if stopped { 503 } else { 200 },
            &json!({"status": if stopped { "stopping" } else { "ok" }}),
        );
        return Ok(());
    }
    if !path.starts_with("/api/") {
        if request.method != "GET" && request.method != "HEAD" {
            let err = ApiError::new("方法不允许", 405, None);
            send_json(&mut stream, 405, &api_error_body(&err));
            return Ok(());
        }
        let files: [(&str, &[u8], &str); 5] = [
            ("/", PUBLIC_INDEX, "text/html; charset=utf-8"),
            ("/index.html", PUBLIC_INDEX, "text/html; charset=utf-8"),
            ("/app.js", PUBLIC_APP_JS, "text/javascript; charset=utf-8"),
            ("/style.css", PUBLIC_STYLES, "text/css; charset=utf-8"),
            ("/styles.css", PUBLIC_STYLES, "text/css; charset=utf-8"),
        ];
        if let Some((_, bytes, content_type)) = files.iter().find(|(p, _, _)| *p == path) {
            let head = request.method == "HEAD";
            let _ = write_response(&mut stream, 200, content_type, &[], bytes, head);
        } else {
            let err = ApiError::new("页面不存在", 404, None);
            send_json(&mut stream, 404, &api_error_body(&err));
        }
        return Ok(());
    }
    let authorization = request
        .headers
        .get("authorization")
        .map(|s| s.as_str())
        .unwrap_or("");
    if !inner.authorized(authorization) {
        let err = ApiError::new("访问令牌无效", 401, None);
        send_json(&mut stream, 401, &api_error_body(&err));
        return Ok(());
    }
    if inner.is_stopped() {
        let err = ApiError::new("服务正在停止或持久化失败，请检查存储后重启", 503, None);
        send_json(&mut stream, 503, &api_error_body(&err));
        return Ok(());
    }
    if let Some(origin_header) = request.headers.get("origin") {
        let host_header = request
            .headers
            .get("host")
            .map(|s| s.as_str())
            .unwrap_or("");
        let ok = match Url::parse(origin_header) {
            Ok(origin) => {
                let host = match origin.port() {
                    Some(port) => format!("{}:{}", origin.host_str().unwrap_or(""), port),
                    None => origin.host_str().unwrap_or("").to_string(),
                };
                host.eq_ignore_ascii_case(host_header)
                    && matches!(origin.scheme(), "http" | "https")
            }
            Err(_) => {
                let err = ApiError::new("来源无效", 403, None);
                send_json(&mut stream, 403, &api_error_body(&err));
                return Ok(());
            }
        };
        if !ok {
            let err = ApiError::new("只允许同源请求", 403, None);
            send_json(&mut stream, 403, &api_error_body(&err));
            return Ok(());
        }
    }
    match handle_api(&request, &url, &path, &inner, &mut stream) {
        Ok(()) => Ok(()),
        Err(error) => {
            if error.code.as_deref() == Some("MOUNT_CHANGED") {
                inner.interrupt_stopped();
            }
            send_json(
                &mut stream,
                if error.status >= 400 {
                    error.status
                } else {
                    500
                },
                &api_error_body(&error),
            );
            Ok(())
        }
    }
}

fn handle_api(
    request: &Request,
    url: &Url,
    path: &str,
    inner: &Arc<Inner>,
    stream: &mut std::net::TcpStream,
) -> Result<(), ApiError> {
    if request.method == "GET" && path == "/api/status" {
        send_json(
            stream,
            200,
            &json!({"success": true, "version": inner.version, "downloadRoot": "/downloads", "concurrency": 1}),
        );
        return Ok(());
    }
    if request.method == "GET" && path == "/api/tasks" {
        let mut storage = inner.storage.lock().unwrap_or_else(|e| e.into_inner());
        storage.check_root()?;
        let files = storage.reconcile_completed()?;
        let mut tasks = Vec::new();
        let list = storage.tasks.clone();
        for task in list.iter().rev() {
            let id = task.get("id").and_then(Value::as_str).unwrap_or("");
            tasks.push(storage.public_task(task, files.get(id).map(|p| p.as_path()))?);
        }
        drop(storage);
        send_json(stream, 200, &json!({"success": true, "tasks": tasks}));
        return Ok(());
    }
    if request.method == "GET"
        && (path == "/api/search" || Regex::new(r"^/api/series/[^/]+$").unwrap().is_match(path))
    {
        if inner.reading.fetch_add(1, Ordering::SeqCst) >= 2 {
            inner.reading.fetch_sub(1, Ordering::SeqCst);
            return Err(ApiError::new("上游查询繁忙，请稍后重试", 429, None));
        }
        let result = (|| -> Result<(), ApiError> {
            if path == "/api/search" {
                let mut q = String::new();
                let mut page_raw = String::new();
                for (key, value) in url.query_pairs() {
                    if key == "q" {
                        q = value.trim().to_string();
                    }
                    if key == "page" {
                        page_raw = value.to_string();
                    }
                }
                let page: i64 = if page_raw.is_empty() {
                    1
                } else {
                    page_raw
                        .parse::<f64>()
                        .ok()
                        .filter(|n| n.fract() == 0.0)
                        .map(|n| n as i64)
                        .ok_or_else(|| ApiError::fail("搜索词或页码无效"))?
                };
                if q.is_empty() || q.chars().count() > 200 || page < 1 || page > 50 {
                    return Err(ApiError::fail("搜索词或页码无效"));
                }
                let cancel = Arc::new(AtomicBool::new(false));
                let provider = inner.search.clone();
                let deadline = now_ms() + 20_000;
                let (tx, rx) = mpsc::channel();
                let worker_cancel = cancel.clone();
                let keyword = q.clone();
                thread::spawn(move || {
                    let result = provider.search(&keyword, page, deadline, worker_cancel);
                    let _ = tx.send(result);
                });
                // Poll for client disconnect while waiting for the upstream search.
                let mut disconnected = false;
                let search_result = loop {
                    match rx.recv_timeout(Duration::from_millis(10)) {
                        Ok(result) => break result,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if client_disconnected(stream) {
                                disconnected = true;
                                cancel.store(true, Ordering::SeqCst);
                                break Err(ApiError::new("aborted", 500, None));
                            }
                            if now_ms() > deadline + 1000 {
                                cancel.store(true, Ordering::SeqCst);
                                break Err(ApiError::new("搜索超时，请稍后重试", 500, None));
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            break Err(ApiError::new("搜索失败：未知错误", 500, None));
                        }
                    }
                };
                if disconnected {
                    return Ok(());
                }
                let result = search_result?;
                let results: Vec<Value> = result.get("results").and_then(Value::as_array).map(|arr| {
                    arr.iter().filter_map(|item| {
                        let sid = plain_string(item.get("series_id"));
                        if sid.is_empty() || sid.len() > 30 || !sid.chars().all(|c| c.is_ascii_digit()) { return None; }
                        let total = item.get("episode_count").or_else(|| item.get("total")).and_then(|v| number_from(Some(v))).unwrap_or(0.0) as i64;
                        Some(json!({
                            "series_id": sid,
                            "series_title": item.get("series_title").and_then(Value::as_str).unwrap_or(""),
                            "cover": item.get("cover").and_then(Value::as_str).unwrap_or(""),
                            "total": total,
                        }))
                    }).collect()
                }).unwrap_or_default();
                let has_more = result
                    .get("hasMore")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || result
                        .get("has_more")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                send_json(
                    stream,
                    200,
                    &json!({"success": true, "results": results, "page": page, "hasMore": has_more}),
                );
                return Ok(());
            }
            let raw_id = path.split('/').last().unwrap_or("");
            let id = numeric_id_str(raw_id)?;
            let series = inner.media.series(&id)?;
            send_json(stream, 200, &json!({"success": true, "series": series}));
            Ok(())
        })();
        inner.reading.fetch_sub(1, Ordering::SeqCst);
        return result;
    }
    static FILE_ROUTE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let file_re = FILE_ROUTE.get_or_init(|| Regex::new(r"^/api/files/([a-f0-9-]{36})$").unwrap());
    if request.method == "GET" {
        if let Some(caps) = file_re.captures(path) {
            let task_id = caps[1].to_string();
            let (task, file) = {
                let mut storage = inner.storage.lock().unwrap_or_else(|e| e.into_inner());
                let (_, task) = storage.get_clone(&task_id)?;
                if task.get("status").and_then(Value::as_str) != Some("completed") {
                    return Err(ApiError::new("文件尚未完成", 409, None));
                }
                let (file, _, _) = storage.artifact(&task)?;
                (task, file)
            };
            let _ = &task;
            return serve_file(
                stream,
                &file,
                &task_id,
                request.headers.get("range").map(|s| s.as_str()),
            );
        }
    }
    if request.method != "POST" {
        return Err(ApiError::new("接口不存在", 404, None));
    }
    let payload = parse_json_body(request)?;
    if path == "/api/downloads" {
        return handle_downloads(&payload, inner, stream);
    }
    if path == "/api/merge" {
        return handle_merge(&payload, inner, stream);
    }
    static ACTION_ROUTE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let action_re = ACTION_ROUTE
        .get_or_init(|| Regex::new(r"^/api/tasks/([a-f0-9-]{36})/(retry|cancel)$").unwrap());
    if let Some(caps) = action_re.captures(path) {
        return handle_task_action(
            &caps[1].to_string(),
            &caps[2].to_string(),
            &payload,
            inner,
            stream,
        );
    }
    Err(ApiError::new("接口不存在", 404, None))
}

fn client_disconnected(stream: &mut std::net::TcpStream) -> bool {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(5)));
    let mut buf = [0u8; 1];
    match stream.peek(&mut buf) {
        Ok(0) => true,
        Ok(_) => false,
        Err(err) => !matches!(
            err.kind(),
            std::io::ErrorKind::WouldBlock
                | std::io::ErrorKind::TimedOut
                | std::io::ErrorKind::Interrupted
        ),
    }
}

fn serve_file(
    stream: &mut std::net::TcpStream,
    file: &Path,
    task_id: &str,
    range_header: Option<&str>,
) -> Result<(), ApiError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut handle = options.open(file).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            ApiError::new("文件不可用", 409, Some("ARTIFACT_INVALID"))
        } else {
            crate::storage::io_error(err)
        }
    })?;
    let meta = handle.metadata().map_err(crate::storage::io_error)?;
    if !meta.is_file() || meta.len() < 1 {
        return Err(ApiError::new("文件不可用", 409, Some("ARTIFACT_INVALID")));
    }
    let size = meta.len();
    let disposition = format!("attachment; filename=\"{task_id}.mp4\"");
    let mut extra = vec![
        ("Accept-Ranges", "bytes".to_string()),
        ("Content-Disposition", disposition),
    ];
    let mut status = 200u16;
    let (start, end) = if let Some(raw) = range_header {
        match parse_range(raw, size) {
            Some((start, end)) => {
                status = 206;
                extra.push(("Content-Range", format!("bytes {start}-{end}/{size}")));
                (start, end)
            }
            None => {
                let mut headers = vec![("Content-Range", format!("bytes */{size}"))];
                headers.push(("Accept-Ranges", "bytes".into()));
                let body = json!({"success": false, "error": "请求范围无效"});
                let bytes = serde_json::to_vec(&body).unwrap();
                // Write 416 directly with JSON content type.
                let mut out = format!(
                    "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n",
                    bytes.len()
                );
                for (name, value) in headers {
                    out.push_str(&format!("{name}: {value}\r\n"));
                }
                out.push_str("\r\n");
                let _ = stream.write_all(out.as_bytes());
                let _ = stream.write_all(&bytes);
                return Ok(());
            }
        }
    } else {
        (0, size - 1)
    };
    let length = end - start + 1;
    handle
        .seek(SeekFrom::Start(start))
        .map_err(crate::storage::io_error)?;
    let extra_vec: Vec<(&str, String)> = extra.into_iter().map(|(k, v)| (k, v)).collect();
    let headers = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: {}\r\n{}\r\n",
        status, reason(status), length, CSP,
        extra_vec.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect::<String>()
    );
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    stream
        .write_all(headers.as_bytes())
        .map_err(|e| ApiError::new(e.to_string(), 500, None))?;
    let mut remaining = length;
    let mut buf = [0u8; 64 * 1024];
    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as usize;
        let n = handle
            .read(&mut buf[..want])
            .map_err(crate::storage::io_error)?;
        if n == 0 {
            break;
        }
        if stream.write_all(&buf[..n]).is_err() {
            break;
        }
        remaining -= n as u64;
    }
    Ok(())
}

fn parse_range(header: &str, size: u64) -> Option<(u64, u64)> {
    let re = Regex::new(r"(?i)^bytes=(\d*)-(\d*)$").unwrap();
    let caps = re.captures(header.trim())?;
    let start_s = caps.get(1).map(|m| m.as_str()).unwrap_or("");
    let end_s = caps.get(2).map(|m| m.as_str()).unwrap_or("");
    if start_s.is_empty() && end_s.is_empty() {
        return None;
    }
    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = size.saturating_sub(suffix);
        return Some((start, size - 1));
    }
    let start: u64 = start_s.parse().ok()?;
    if start >= size {
        return None;
    }
    let end = if end_s.is_empty() {
        size - 1
    } else {
        let parsed: u64 = end_s.parse().ok()?;
        if parsed < start {
            return None;
        }
        parsed.min(size - 1)
    };
    Some((start, end))
}

fn handle_downloads(
    payload: &Value,
    inner: &Arc<Inner>,
    stream: &mut std::net::TcpStream,
) -> Result<(), ApiError> {
    assert_fields(payload, &["seriesId", "episodeIds", "quality"])?;
    let series_id = numeric_id(payload.get("seriesId").unwrap_or(&Value::Null))?;
    {
        let storage = inner.storage.lock().unwrap_or_else(|e| e.into_inner());
        storage.check_root()?;
    }
    let episode_ids_raw = payload
        .get("episodeIds")
        .and_then(Value::as_array)
        .ok_or_else(|| ApiError::fail("请选择有效且不重复的分集"))?;
    if episode_ids_raw.is_empty() || episode_ids_raw.len() > 1000 {
        return Err(ApiError::fail("请选择有效且不重复的分集"));
    }
    let mut episode_ids = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    for id in episode_ids_raw {
        let s = id
            .as_str()
            .ok_or_else(|| ApiError::fail("请选择有效且不重复的分集"))?;
        let valid = !s.is_empty() && s.len() <= 30 && s.chars().all(|c| c.is_ascii_digit());
        if !valid || !seen_ids.insert(s.to_string()) {
            return Err(ApiError::fail("请选择有效且不重复的分集"));
        }
        episode_ids.push(s.to_string());
    }
    let quality = payload
        .get("quality")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("auto");
    if !hg_core::download_quality::DOWNLOAD_QUALITY_OPTIONS.contains(&quality) {
        return Err(ApiError::fail("画质无效"));
    }
    if inner.reading.fetch_add(1, Ordering::SeqCst) >= 2 {
        inner.reading.fetch_sub(1, Ordering::SeqCst);
        return Err(ApiError::new("上游查询繁忙，请稍后重试", 429, None));
    }
    let detail = inner.media.series(&series_id);
    inner.reading.fetch_sub(1, Ordering::SeqCst);
    let detail = detail?;
    let episodes = detail
        .get("episodes")
        .and_then(Value::as_array)
        .ok_or_else(|| ApiError::fail("选择包含不属于本剧的分集"))?;
    let selected: Vec<Value> = episodes
        .iter()
        .filter(|ep| {
            ep.get("vid")
                .and_then(Value::as_str)
                .map(|v| episode_ids.iter().any(|id| id == v))
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    if selected.len() != episode_ids.len() {
        return Err(ApiError::fail("选择包含不属于本剧的分集"));
    }
    let mut storage = inner.storage.lock().unwrap_or_else(|e| e.into_inner());
    let mut tasks_out = Vec::new();
    let mut added = Vec::new();
    for episode in selected {
        let vid = episode
            .get("vid")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let existing_index = storage.tasks.iter().position(|item| {
            item.get("type").and_then(Value::as_str) == Some("download")
                && item.get("seriesId").and_then(Value::as_str) == Some(series_id.as_str())
                && item.get("vid").and_then(Value::as_str) == Some(vid.as_str())
                && item.get("quality").and_then(Value::as_str) == Some(quality)
                && matches!(
                    item.get("status").and_then(Value::as_str),
                    Some("queued" | "running" | "completed")
                )
        });
        let task = if let Some(idx) = existing_index {
            let existing = storage.tasks[idx].clone();
            if existing.get("status").and_then(Value::as_str) == Some("completed") {
                match storage.artifact(&existing) {
                    Ok(_) => {}
                    Err(err) if err.code.as_deref() == Some("ARTIFACT_INVALID") => {
                        let _ = storage.quarantine_artifact(&existing);
                        storage.update(
                            idx,
                            &json!({"status":"queued","progress":0,"error":"","artifact":null}),
                        )?;
                    }
                    Err(err) => return Err(err),
                }
            }
            storage.tasks[idx].clone()
        } else {
            let mut fields = Map::new();
            fields.insert("type".into(), json!("download"));
            fields.insert(
                "seriesId".into(),
                json!(detail
                    .get("series_id")
                    .and_then(Value::as_str)
                    .unwrap_or(&series_id)),
            );
            fields.insert(
                "seriesTitle".into(),
                detail.get("series_title").cloned().unwrap_or(json!("")),
            );
            fields.insert("vid".into(), json!(vid));
            fields.insert(
                "episodeIndex".into(),
                episode.get("vid_index").cloned().unwrap_or(json!(0)),
            );
            fields.insert(
                "episodeTitle".into(),
                episode.get("title").cloned().unwrap_or(json!("")),
            );
            fields.insert("quality".into(), json!(quality));
            let task = make_task(fields);
            added.push(task.clone());
            task
        };
        tasks_out.push(task);
    }
    if !added.is_empty() {
        storage.add(added)?;
    }
    let public_tasks: Vec<Value> = tasks_out
        .iter()
        .map(|task| storage.public_task(task, None))
        .collect::<Result<_, _>>()?;
    drop(storage);
    send_json(
        stream,
        202,
        &json!({"success": true, "tasks": public_tasks}),
    );
    if inner.auto_start {
        inner.drain();
    }
    Ok(())
}

fn handle_merge(
    payload: &Value,
    inner: &Arc<Inner>,
    stream: &mut std::net::TcpStream,
) -> Result<(), ApiError> {
    assert_fields(payload, &["taskIds"])?;
    let raw_ids = payload
        .get("taskIds")
        .and_then(Value::as_array)
        .ok_or_else(|| ApiError::fail("请至少选择两个不同的已完成分集"))?;
    if raw_ids.len() < 2 || raw_ids.len() > 1000 {
        return Err(ApiError::fail("请至少选择两个不同的已完成分集"));
    }
    let mut ids: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for raw in raw_ids {
        let Some(id) = raw.as_str() else {
            return Err(ApiError::fail("请至少选择两个不同的已完成分集"));
        };
        if !seen.insert(id.to_string()) {
            return Err(ApiError::fail("请至少选择两个不同的已完成分集"));
        }
        ids.push(id.to_string());
    }
    let mut storage = inner.storage.lock().unwrap_or_else(|e| e.into_inner());
    let mut inputs = Vec::new();
    for id in &ids {
        let (_, task) = storage.get_clone(id)?;
        inputs.push(task);
    }
    inputs.sort_by_key(|t| t.get("episodeIndex").and_then(Value::as_i64).unwrap_or(0));
    let Some(first) = inputs.first().cloned() else {
        return Err(ApiError::fail("请至少选择两个不同的已完成分集"));
    };
    let mut seen_idx = std::collections::HashSet::new();
    let mut invalid = false;
    for input in &inputs {
        if input.get("type").and_then(Value::as_str) != Some("download")
            || input.get("status").and_then(Value::as_str) != Some("completed")
            || input.get("seriesId").and_then(Value::as_str)
                != first.get("seriesId").and_then(Value::as_str)
            || !seen_idx.insert(
                input
                    .get("episodeIndex")
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
            )
        {
            invalid = true;
            break;
        }
    }
    if invalid {
        return Err(ApiError::fail("只允许同剧且集号不重复的已完成分集合并"));
    }
    for input in &inputs {
        match storage.artifact(input) {
            Ok(_) => {}
            Err(err) if err.code.as_deref() == Some("MOUNT_CHANGED") => return Err(err),
            Err(err) if err.code.as_deref() == Some("ARTIFACT_INVALID") => {
                return Err(ApiError::new(
                    "分集文件不可用，请重新下载",
                    409,
                    Some("ARTIFACT_INVALID"),
                ));
            }
            Err(err) => return Err(err),
        }
    }
    let mut fields = Map::new();
    fields.insert("type".into(), json!("merge"));
    fields.insert(
        "seriesId".into(),
        first.get("seriesId").cloned().unwrap_or(Value::Null),
    );
    fields.insert(
        "seriesTitle".into(),
        first.get("seriesTitle").cloned().unwrap_or(json!("")),
    );
    fields.insert(
        "taskIds".into(),
        json!(inputs
            .iter()
            .map(|t| t.get("id").cloned().unwrap_or(Value::Null))
            .collect::<Vec<_>>()),
    );
    let task = make_task(fields);
    storage.add(vec![task.clone()])?;
    let public = storage.public_task(&task, None)?;
    drop(storage);
    send_json(stream, 202, &json!({"success": true, "task": public}));
    if inner.auto_start {
        inner.drain();
    }
    Ok(())
}

fn handle_task_action(
    id: &str,
    action: &str,
    payload: &Value,
    inner: &Arc<Inner>,
    stream: &mut std::net::TcpStream,
) -> Result<(), ApiError> {
    assert_fields(payload, &[])?;
    let mut storage = inner.storage.lock().unwrap_or_else(|e| e.into_inner());
    let (index, task) = storage.get_clone(id)?;
    if action == "retry" {
        let status = task.get("status").and_then(Value::as_str).unwrap_or("");
        let has_controller = inner
            .controllers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(id);
        if !matches!(status, "failed" | "cancelled" | "interrupted") || has_controller {
            return Err(ApiError::new("当前任务不能重试，请等待停止完成", 409, None));
        }
        if task.get("type").and_then(Value::as_str) == Some("download") {
            let duplicate = storage.tasks.iter().any(|other| {
                other.get("id").and_then(Value::as_str) != Some(id)
                    && other.get("type").and_then(Value::as_str) == Some("download")
                    && other.get("seriesId").and_then(Value::as_str)
                        == task.get("seriesId").and_then(Value::as_str)
                    && other.get("vid").and_then(Value::as_str)
                        == task.get("vid").and_then(Value::as_str)
                    && other.get("quality").and_then(Value::as_str)
                        == task.get("quality").and_then(Value::as_str)
                    && matches!(
                        other.get("status").and_then(Value::as_str),
                        Some("queued" | "running" | "completed")
                    )
            });
            if duplicate {
                return Err(ApiError::new(
                    "同集同画质已有有效任务，请使用现有任务",
                    409,
                    None,
                ));
            }
        }
        storage.update(index, &json!({"status":"queued","progress":0,"error":""}))?;
    } else {
        let status = task.get("status").and_then(Value::as_str).unwrap_or("");
        if !matches!(status, "queued" | "running") {
            return Err(ApiError::new("当前任务不能取消", 409, None));
        }
        storage.update(
            index,
            &json!({"status":"cancelled","error":"已取消；已完成文件保留"}),
        )?;
        if let Some(cancel) = inner
            .controllers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
        {
            cancel.store(true, Ordering::SeqCst);
        }
    }
    let updated = storage.tasks[index].clone();
    let public = storage.public_task(&updated, None)?;
    drop(storage);
    send_json(stream, 200, &json!({"success": true, "task": public}));
    if inner.auto_start {
        inner.drain();
    }
    Ok(())
}

/// Simple health probe for `hg-server --healthcheck`.
pub fn healthcheck(host: &str, port: u16, path: &str) -> bool {
    use std::net::TcpStream;
    let addr = format!("{host}:{port}");
    let Ok(mut stream) = TcpStream::connect_timeout(
        &addr
            .parse()
            .unwrap_or_else(|_| std::net::SocketAddr::from(([127, 0, 0, 1], port))),
        Duration::from_secs(3),
    ) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let request =
        format!("GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut response = [0u8; 64];
    let n = stream.read(&mut response).unwrap_or(0);
    let text = String::from_utf8_lossy(&response[..n]);
    text.starts_with("HTTP/1.1 200")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{DownloadCtx, MediaBackend, MergeCtx};
    use rand::RngCore;
    use std::sync::atomic::AtomicUsize;

    const TOKEN: &str = "test-only-test-only-test-only-test-only-test-only-test-only-";

    fn detail() -> Value {
        json!({
            "series_id": "123", "series_title": "安全/剧名", "cover": "", "total": 2,
            "episodes": [
                {"vid": "456", "vid_index": 1, "title": "第一集"},
                {"vid": "789", "vid_index": 2, "title": "第二集"},
            ]
        })
    }

    struct MockMedia {
        detail: Value,
        calls: Arc<AtomicUsize>,
        behavior: u8,
        aborted_status: Arc<Mutex<Option<String>>>,
        release: Arc<Mutex<Option<mpsc::Sender<()>>>>,
        update_fn: Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>,
        update_gate: Arc<Mutex<Option<mpsc::Receiver<()>>>>,
    }

    impl MockMedia {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                detail: detail(),
                calls: Arc::new(AtomicUsize::new(0)),
                behavior: 0,
                aborted_status: Arc::new(Mutex::new(None)),
                release: Arc::new(Mutex::new(None)),
                update_fn: Arc::new(Mutex::new(None)),
                update_gate: Arc::new(Mutex::new(None)),
            })
        }
        fn with_behavior(behavior: u8) -> Arc<Self> {
            Arc::new(Self {
                detail: detail(),
                calls: Arc::new(AtomicUsize::new(0)),
                behavior,
                aborted_status: Arc::new(Mutex::new(None)),
                release: Arc::new(Mutex::new(None)),
                update_fn: Arc::new(Mutex::new(None)),
                update_gate: Arc::new(Mutex::new(None)),
            })
        }
    }

    impl MediaBackend for MockMedia {
        fn series(&self, id: &str) -> Result<Value, ApiError> {
            crate::media::parse_series_detail(&self.detail, id)
        }
        fn download(&self, _task: &Value, ctx: &DownloadCtx) -> Result<(), ApiError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            match self.behavior {
                0 => Ok(()),
                1 => {
                    let (tx, rx) = mpsc::channel();
                    *self.release.lock().unwrap() = Some(tx);
                    // Simulate a running task waiting until cancelled by the API.
                    loop {
                        if ctx.cancel.load(Ordering::SeqCst) {
                            let root = ctx.directory.parent().and_then(|p| p.parent()).unwrap();
                            let text = std::fs::read_to_string(root.join("data/tasks.json"))
                                .unwrap_or_default();
                            let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                            let status = parsed
                                .get("tasks")
                                .and_then(Value::as_array)
                                .and_then(|a| a.first())
                                .and_then(|t| t.get("status"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            *self.aborted_status.lock().unwrap() = Some(status);
                            let _ = rx.recv_timeout(Duration::from_millis(50));
                            return Ok(());
                        }
                        thread::sleep(Duration::from_millis(5));
                    }
                }
                2 => Err(
                    ApiError::new("没有完整片源", 502, Some("SOURCE_UNAVAILABLE"))
                        .with_sources(vec![json!({"source":"app","code":"HTTP_403"})]),
                ),
                3 => Err(
                    ApiError::new("Request failed with status code 403", 502, None)
                        .with_upstream_status(403),
                ),
                4 => Err(
                    ApiError::new("Request failed with status code 429", 502, None)
                        .with_upstream_status(429),
                ),
                5 => {
                    let rx = self.update_gate.lock().unwrap().take();
                    if let Some(rx) = rx {
                        let _ = rx.recv_timeout(Duration::from_secs(2));
                    }
                    (ctx.update)(10);
                    let (tx, rx) = mpsc::channel();
                    *self.release.lock().unwrap() = Some(tx);
                    let _ = rx.recv_timeout(Duration::from_secs(2));
                    Ok(())
                }
                _ => Ok(()),
            }
        }
        fn merge(&self, _task: &Value, ctx: &MergeCtx) -> Result<(), ApiError> {
            if ctx.cancel.load(Ordering::SeqCst) {
                return Err(ApiError::new("任务已取消", 499, Some("ERR_CANCELED")));
            }
            std::fs::write(&ctx.destination, b"merged").map_err(crate::storage::io_error)?;
            Ok(())
        }
    }

    struct MockSearch {
        cancel_seen: Arc<AtomicBool>,
        pending: bool,
        results: Value,
    }

    impl SearchProvider for MockSearch {
        fn search(
            &self,
            _keyword: &str,
            _page: i64,
            _deadline_ms: i64,
            cancel: Arc<AtomicBool>,
        ) -> Result<Value, ApiError> {
            if self.pending {
                while !cancel.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_millis(5));
                }
                self.cancel_seen.store(true, Ordering::SeqCst);
                return Err(ApiError::new("aborted", 500, None));
            }
            Ok(self.results.clone())
        }
    }

    struct TestServer {
        app: App,
        root: PathBuf,
        base: String,
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            let _ = self.app.close();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn temp_root(label: &str) -> PathBuf {
        let mut bytes = [0u8; 8];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        let suffix: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let root = std::env::temp_dir().join(format!("hongguo-rust-server-{label}-{suffix}"));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn setup_with(
        media: Arc<dyn MediaBackend>,
        search: Option<Arc<dyn SearchProvider>>,
        auto_start: bool,
        gap: u64,
    ) -> TestServer {
        let root = temp_root("test");
        let mut options =
            ServerOptions::new(TOKEN, root.join("data"), root.join("downloads"), media);
        options.search = search;
        options.auto_start = auto_start;
        options.download_gap_ms = gap;
        let app = App::start(options, "127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", app.local_addr().port());
        TestServer { app, root, base }
    }

    fn setup(media: Arc<dyn MediaBackend>) -> TestServer {
        setup_with(media, None, false, 1000)
    }

    struct HttpResult {
        status: u16,
        headers: HashMap<String, String>,
        body: Vec<u8>,
    }

    impl HttpResult {
        fn json(&self) -> Value {
            serde_json::from_slice(&self.body).unwrap_or(Value::Null)
        }
    }

    fn raw_request(
        base: &str,
        method: &str,
        route: &str,
        payload: Option<&str>,
        headers: &[(&str, &str)],
    ) -> HttpResult {
        let addr = base.trim_start_matches("http://");
        let mut stream = std::net::TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(25)))
            .unwrap();
        let body = payload.unwrap_or("");
        let mut req = format!("{method} {route} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
        for (k, v) in headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        req.push_str(body);
        stream.write_all(req.as_bytes()).unwrap();
        let mut data = Vec::new();
        stream.read_to_end(&mut data).unwrap();
        parse_http_response(&data)
    }

    fn parse_http_response(data: &[u8]) -> HttpResult {
        let pos = find_bytes(data, b"\r\n\r\n").unwrap_or(data.len());
        let head = String::from_utf8_lossy(&data[..pos]);
        let mut lines = head.split("\r\n");
        let status = lines
            .next()
            .unwrap_or("")
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let mut headers = HashMap::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        let body = if pos + 4 <= data.len() {
            data[pos + 4..].to_vec()
        } else {
            Vec::new()
        };
        HttpResult {
            status,
            headers,
            body,
        }
    }

    fn api(server: &TestServer, route: &str, payload: Option<Value>) -> HttpResult {
        let headers_owned = match payload {
            Some(_) => vec![
                ("Authorization".to_string(), format!("Bearer {TOKEN}")),
                ("Content-Type".to_string(), "application/json".to_string()),
            ],
            None => vec![("Authorization".to_string(), format!("Bearer {TOKEN}"))],
        };
        let headers: Vec<(&str, &str)> = headers_owned
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let body = payload.map(|p| serde_json::to_string(&p).unwrap());
        raw_request(
            &server.base,
            if body.is_some() { "POST" } else { "GET" },
            route,
            body.as_deref(),
            &headers,
        )
    }

    fn wait_until(mut f: impl FnMut() -> bool, timeout_ms: u64) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(timeout_ms) {
            if f() {
                return true;
            }
            thread::sleep(Duration::from_millis(5));
        }
        f()
    }

    #[test]
    fn requires_strong_token_and_rejects_unauthorized_and_cross_origin() {
        let root = temp_root("token");
        let options = ServerOptions::new(
            "short",
            root.join("data"),
            root.join("downloads"),
            MockMedia::new(),
        );
        assert!(App::start(options, "127.0.0.1:0").is_err());
        let server = setup(MockMedia::new());
        let unauth = raw_request(
            &server.base,
            "GET",
            "/api/tasks",
            None,
            &[("Authorization", "")],
        );
        assert_eq!(unauth.status, 401);
        let cross = raw_request(
            &server.base,
            "POST",
            "/api/downloads",
            Some("{}"),
            &[
                ("Authorization", &format!("Bearer {TOKEN}")),
                ("Content-Type", "application/json"),
                ("Origin", "https://evil.example"),
            ],
        );
        assert_eq!(cross.status, 403);
        let health = raw_request(
            &server.base,
            "GET",
            "/health",
            None,
            &[("Authorization", "")],
        );
        assert_eq!(health.status, 200);
        assert_eq!(health.json()["status"], "ok");
        // static page and security headers without auth
        let index = raw_request(&server.base, "GET", "/", None, &[]);
        assert_eq!(index.status, 200);
        assert!(index
            .headers
            .get("content-security-policy")
            .unwrap()
            .contains("default-src 'none'"));
        assert_eq!(index.body, include_bytes!("../public/index.html").to_vec());
        let head = raw_request(&server.base, "HEAD", "/app.js", None, &[]);
        assert_eq!(head.status, 200);
        assert!(head.body.is_empty());
        let missing = raw_request(&server.base, "GET", "/missing", None, &[]);
        assert_eq!(missing.status, 404);
    }

    #[test]
    fn accepts_only_catalogue_episode_ids_and_is_idempotent() {
        let server = setup(MockMedia::new());
        for payload in [
            json!({"seriesId":"../123","episodeIds":["456"]}),
            json!({"seriesId":"123","episodeIds":["999"]}),
            json!({"seriesId":"123","episodeIds":["456"],"url":"http://127.0.0.1"}),
            json!({"seriesId":"123","episodeIds":["456"],"directory":"/tmp"}),
            json!({"seriesId":"123","episodeIds":["456","456"]}),
        ] {
            assert_eq!(api(&server, "/api/downloads", Some(payload)).status, 400);
        }
        let first = api(
            &server,
            "/api/downloads",
            Some(json!({"seriesId":"123","episodeIds":["456"]})),
        );
        let second = api(
            &server,
            "/api/downloads",
            Some(json!({"seriesId":"123","episodeIds":["456"]})),
        );
        assert_eq!(first.status, 202);
        assert_eq!(
            first.json()["tasks"][0]["id"],
            second.json()["tasks"][0]["id"]
        );
        // wrong content type
        let bad_ct = raw_request(
            &server.base,
            "POST",
            "/api/downloads",
            Some("{}"),
            &[
                ("Authorization", &format!("Bearer {TOKEN}")),
                ("Content-Type", "text/plain"),
            ],
        );
        assert_eq!(bad_ct.status, 415);
    }

    #[test]
    fn search_maps_total_and_aborts_on_disconnect() {
        let search = Arc::new(MockSearch {
            cancel_seen: Arc::new(AtomicBool::new(false)),
            pending: false,
            results: json!({"results":[{"series_id":"1234567","series_title":"搜索剧","cover":"","episode_count":77}],"hasMore":false}),
        });
        let server = setup_with(MockMedia::new(), Some(search), false, 1000);
        let result = api(&server, "/api/search?q=%E6%90%9C%E7%B4%A2%E5%89%A7", None);
        assert_eq!(result.status, 200);
        assert_eq!(result.json()["results"][0]["total"], 77);
        let bad = api(&server, "/api/search?q=&page=1", None);
        assert_eq!(bad.status, 400);
        let bad_page = api(&server, "/api/search?q=x&page=51", None);
        assert_eq!(bad_page.status, 400);

        let cancel_seen = Arc::new(AtomicBool::new(false));
        let pending_search = Arc::new(MockSearch {
            cancel_seen: cancel_seen.clone(),
            pending: true,
            results: json!({}),
        });
        let server2 = setup_with(MockMedia::new(), Some(pending_search), false, 1000);
        let addr = server2.base.trim_start_matches("http://").to_string();
        let mut stream = std::net::TcpStream::connect(&addr).unwrap();
        let req = format!("GET /api/search?q=%E6%96%AD%E8%BF%9E HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {TOKEN}\r\nConnection: close\r\n\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        thread::sleep(Duration::from_millis(100));
        drop(stream);
        assert!(
            wait_until(|| cancel_seen.load(Ordering::SeqCst), 1000),
            "search signal was not aborted"
        );
    }

    #[test]
    fn persistent_queue_survives_restart_and_running_becomes_interrupted() {
        let server = setup(MockMedia::new());
        let body = api(
            &server,
            "/api/downloads",
            Some(json!({"seriesId":"123","episodeIds":["456","789"]})),
        )
        .json();
        let id = body["tasks"][0]["id"].as_str().unwrap().to_string();
        server.app.with_store_mut(|s| {
            let idx = s.find_index(&id).unwrap();
            s.update(idx, &json!({"status":"running"})).unwrap();
        });
        let loaded = Storage::new(server.root.join("data"), server.root.join("downloads")).unwrap();
        assert_eq!(loaded.tasks[0]["status"], "interrupted");
        assert_eq!(loaded.tasks[1]["status"], "queued");
    }

    #[test]
    fn quality_uses_shared_tiers_and_task_list_reuses_artifact_paths() {
        let server = setup(MockMedia::new());
        let result = api(
            &server,
            "/api/downloads",
            Some(json!({"seriesId":"123","episodeIds":["456"],"quality":"540p"})),
        );
        assert_eq!(result.status, 202);
        assert_eq!(result.json()["tasks"][0]["quality"], "540p");
        let id = result.json()["tasks"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let file = server.app.with_store_mut(|s| {
            let idx = s.find_index(&id).unwrap();
            let file = s.output(&s.tasks[idx]).unwrap();
            std::fs::write(&file, vec![0u8; 2048]).unwrap();
            s.complete(idx).unwrap();
            file
        });
        let listed = api(&server, "/api/tasks", None);
        assert_eq!(listed.status, 200);
        let expected = file
            .strip_prefix(server.root.join("downloads"))
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert_eq!(listed.json()["tasks"][0]["file"], expected);
    }

    #[test]
    fn downloads_gap_and_shutdown_cancel_queued_wakeup() {
        let media = MockMedia::with_behavior(0);
        let calls = media.calls.clone();
        let server = setup_with(media, None, false, 40);
        api(
            &server,
            "/api/downloads",
            Some(json!({"seriesId":"123","episodeIds":["456","789"]})),
        );
        server.app.drain();
        assert!(wait_until(|| calls.load(Ordering::SeqCst) == 1, 1000));
        thread::sleep(Duration::from_millis(10));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "next download must wait the gap"
        );
        assert!(wait_until(|| calls.load(Ordering::SeqCst) == 2, 1000));
        let mut fields = Map::new();
        fields.insert("type".into(), json!("download"));
        fields.insert("seriesId".into(), json!("123"));
        fields.insert("vid".into(), json!("999"));
        fields.insert("episodeIndex".into(), json!(3));
        fields.insert("quality".into(), json!("auto"));
        server
            .app
            .with_store_mut(|s| s.add(vec![make_task(fields)]).unwrap());
        server.app.drain();
        server.app.close().unwrap();
        thread::sleep(Duration::from_millis(100));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "shutdown must not start another download"
        );
    }

    #[test]
    fn rejects_destination_symlinks_and_never_overwrites_conflicting_file() {
        let server = setup(MockMedia::new());
        let added = api(
            &server,
            "/api/downloads",
            Some(json!({"seriesId":"123","episodeIds":["456"]})),
        )
        .json();
        let id = added["tasks"][0]["id"].as_str().unwrap().to_string();
        let (file, outside) = server.app.with_store_mut(|s| {
            let idx = s.find_index(&id).unwrap();
            let file = s.output(&s.tasks[idx]).unwrap();
            let outside = server.root.join("outside");
            std::fs::write(&outside, "keep").unwrap();
            std::os::unix::fs::symlink(&outside, &file).unwrap();
            (file, outside)
        });
        let err = server.app.with_store(|s| {
            let idx = s.find_index(&id).unwrap();
            s.output(&s.tasks[idx]).unwrap_err()
        });
        assert!(err.message.contains("普通文件"));
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
        std::fs::remove_file(&file).unwrap();
        let parent = file.parent().unwrap().to_path_buf();
        std::fs::remove_dir(&parent).unwrap();
        std::os::unix::fs::symlink(&server.root, &parent).unwrap();
        let err = server.app.with_store(|s| {
            let idx = s.find_index(&id).unwrap();
            s.output(&s.tasks[idx]).unwrap_err()
        });
        assert!(err.message.contains("符号链接"));
    }

    #[test]
    fn cancel_state_is_persisted_before_abort_and_late_completion_cannot_revive() {
        let media = MockMedia::with_behavior(1);
        let aborted_status = media.aborted_status.clone();
        let server = setup(media.clone());
        let added = api(
            &server,
            "/api/downloads",
            Some(json!({"seriesId":"123","episodeIds":["456"]})),
        )
        .json();
        let id = added["tasks"][0]["id"].as_str().unwrap().to_string();
        server.app.drain();
        assert!(wait_until(
            || server.app.with_store(|s| s.tasks[0]["status"] == "running"),
            1000
        ));
        let cancelled = api(&server, &format!("/api/tasks/{id}/cancel"), Some(json!({})));
        assert_eq!(cancelled.status, 200);
        assert!(wait_until(
            || aborted_status.lock().unwrap().is_some(),
            1000
        ));
        assert_eq!(aborted_status.lock().unwrap().as_deref(), Some("cancelled"));
        // release the download and confirm status stays cancelled
        if let Some(tx) = media.release.lock().unwrap().take() {
            let _ = tx.send(());
        }
        thread::sleep(Duration::from_millis(50));
        assert_eq!(
            server.app.with_store(|s| s.tasks[0]["status"].clone()),
            json!("cancelled")
        );
    }

    #[test]
    fn merge_validates_inputs_and_sorts_by_episode() {
        let server = setup(MockMedia::new());
        let added = api(
            &server,
            "/api/downloads",
            Some(json!({"seriesId":"123","episodeIds":["456","789"]})),
        )
        .json();
        let ids: Vec<String> = added["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            api(&server, "/api/merge", Some(json!({"taskIds": ids}))).status,
            400
        );
        server.app.with_store_mut(|s| {
            for task in s.tasks.clone() {
                let idx = s.find_index(task["id"].as_str().unwrap()).unwrap();
                let file = s.output(&s.tasks[idx]).unwrap();
                std::fs::write(&file, "metadata-only fixture").unwrap();
                s.update(idx, &json!({"status":"completed"})).unwrap();
            }
        });
        assert_eq!(
            api(
                &server,
                "/api/merge",
                Some(json!({"taskIds":[ids[0], ids[0]]}))
            )
            .status,
            400
        );
        let reversed = vec![ids[1].clone(), ids[0].clone()];
        let merged = api(&server, "/api/merge", Some(json!({"taskIds": reversed})));
        assert_eq!(merged.status, 202);
        let merge_id = merged.json()["task"]["id"].as_str().unwrap().to_string();
        let stored_ids = server.app.with_store(|s| {
            let idx = s.find_index(&merge_id).unwrap();
            s.tasks[idx]["taskIds"].clone()
        });
        assert_eq!(stored_ids, json!(ids));
    }

    #[test]
    fn retry_cannot_duplicate_active_task_and_deleted_artifact_is_requeued() {
        let server = setup(MockMedia::new());
        let first = api(
            &server,
            "/api/downloads",
            Some(json!({"seriesId":"123","episodeIds":["456"]})),
        )
        .json();
        let first_id = first["tasks"][0]["id"].as_str().unwrap().to_string();
        assert_eq!(
            api(
                &server,
                &format!("/api/tasks/{first_id}/cancel"),
                Some(json!({}))
            )
            .status,
            200
        );
        let second = api(
            &server,
            "/api/downloads",
            Some(json!({"seriesId":"123","episodeIds":["456"]})),
        )
        .json();
        assert_ne!(first_id, second["tasks"][0]["id"].as_str().unwrap());
        assert_eq!(
            api(
                &server,
                &format!("/api/tasks/{first_id}/retry"),
                Some(json!({}))
            )
            .status,
            409
        );

        // Fresh setup for the completed-artifact redownload scenario (mirrors the original separate test).
        let server2 = setup(MockMedia::new());
        let added2 = api(
            &server2,
            "/api/downloads",
            Some(json!({"seriesId":"123","episodeIds":["456"]})),
        )
        .json();
        let id2 = added2["tasks"][0]["id"].as_str().unwrap().to_string();
        let file = server2.app.with_store_mut(|s| {
            let idx = s.find_index(&id2).unwrap();
            let file = s.output(&s.tasks[idx]).unwrap();
            std::fs::write(&file, "stub completed artifact").unwrap();
            s.update(idx, &json!({"status":"completed","progress":100}))
                .unwrap();
            file
        });
        let reuse = api(
            &server2,
            "/api/downloads",
            Some(json!({"seriesId":"123","episodeIds":["456"]})),
        );
        assert_eq!(reuse.status, 202);
        assert_eq!(reuse.json()["tasks"][0]["id"], json!(id2));
        assert_eq!(
            server2
                .app
                .with_store(|s| s.tasks.iter().find(|t| t["id"] == id2).unwrap()["status"].clone()),
            json!("completed")
        );
        std::fs::remove_file(&file).unwrap();
        let redownload = api(
            &server2,
            "/api/downloads",
            Some(json!({"seriesId":"123","episodeIds":["456"]})),
        );
        assert_eq!(redownload.status, 202);
        assert_eq!(redownload.json()["tasks"][0]["id"], json!(id2));
        assert_eq!(
            server2.app.with_store(|s| s
                .tasks
                .iter()
                .filter(|t| t["type"] == "download" && t["vid"] == "456")
                .count()),
            1
        );
        assert_eq!(
            server2
                .app
                .with_store(|s| s.tasks.iter().find(|t| t["id"] == id2).unwrap()["status"].clone()),
            json!("queued")
        );
    }

    #[test]
    fn changed_artifact_is_quarantined_and_invalid_artifacts_become_interrupted() {
        let server = setup(MockMedia::new());
        let added = api(
            &server,
            "/api/downloads",
            Some(json!({"seriesId":"123","episodeIds":["456"]})),
        )
        .json();
        let id = added["tasks"][0]["id"].as_str().unwrap().to_string();
        let file = server.app.with_store_mut(|s| {
            let idx = s.find_index(&id).unwrap();
            let file = s.output(&s.tasks[idx]).unwrap();
            std::fs::write(&file, "verified fixture").unwrap();
            s.complete(idx).unwrap();
            file
        });
        OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(b" changed")
            .unwrap();
        let repeated = api(
            &server,
            "/api/downloads",
            Some(json!({"seriesId":"123","episodeIds":["456"]})),
        );
        assert_eq!(repeated.status, 202);
        assert_eq!(repeated.json()["tasks"][0]["id"], json!(id));
        assert_eq!(
            server.app.with_store(|s| s.tasks[0]["status"].clone()),
            json!("queued")
        );
        assert!(!file.exists());
        let sibling_has_invalid = std::fs::read_dir(file.parent().unwrap())
            .unwrap()
            .flatten()
            .any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(&format!(".invalid-{id}-"))
            });
        assert!(sibling_has_invalid);

        // missing, zero-size and non-regular completed artifacts -> interrupted
        let tasks: Vec<Value> = (1..=3)
            .map(|index| {
                let mut fields = Map::new();
                fields.insert("type".into(), json!("download"));
                fields.insert("seriesId".into(), json!("123"));
                fields.insert("seriesTitle".into(), json!("测试"));
                fields.insert("vid".into(), json!(format!("{}", 100 + index)));
                fields.insert("episodeIndex".into(), json!(index));
                fields.insert("quality".into(), json!("auto"));
                make_task(fields)
            })
            .collect();
        let paths = server.app.with_store_mut(|s| {
            s.add(tasks.clone()).unwrap();
            let mut paths = Vec::new();
            for task in &tasks {
                let idx = s.find_index(task["id"].as_str().unwrap()).unwrap();
                let path = s.output(&s.tasks[idx]).unwrap();
                std::fs::write(&path, "verified fixture").unwrap();
                s.complete(idx).unwrap();
                paths.push(path);
            }
            paths
        });
        std::fs::remove_file(&paths[0]).unwrap();
        OpenOptions::new()
            .write(true)
            .open(&paths[1])
            .unwrap()
            .set_len(0)
            .unwrap();
        std::fs::remove_file(&paths[2]).unwrap();
        std::fs::create_dir(&paths[2]).unwrap();
        let listed = api(&server, "/api/tasks", None);
        assert_eq!(listed.status, 200);
        for task in &tasks {
            let id = task["id"].as_str().unwrap();
            assert_eq!(
                server
                    .app
                    .with_store(
                        |s| s.tasks.iter().find(|t| t["id"] == id).unwrap()["status"].clone()
                    ),
                json!("interrupted")
            );
            let entry = listed.json()["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["id"] == id)
                .unwrap()
                .clone();
            assert!(entry.get("file").is_none());
        }
    }

    #[test]
    fn source_rejections_and_http_403_429_pause_pending_episodes() {
        for behavior in [2u8, 3, 4] {
            let media = MockMedia::with_behavior(behavior);
            let calls = media.calls.clone();
            let server = setup(media);
            api(
                &server,
                "/api/downloads",
                Some(json!({"seriesId":"123","episodeIds":["456","789"]})),
            );
            server.app.drain();
            assert!(wait_until(
                || server.app.with_store(|s| s.tasks[0]["status"] == "failed"),
                1000
            ));
            assert!(wait_until(
                || server
                    .app
                    .with_store(|s| s.tasks[1]["status"] == "interrupted"),
                1000
            ));
            assert_eq!(calls.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn missing_download_mount_returns_409_and_interrupts_queue() {
        let server = setup(MockMedia::new());
        api(
            &server,
            "/api/downloads",
            Some(json!({"seriesId":"123","episodeIds":["456","789"]})),
        );
        std::fs::remove_dir_all(server.root.join("downloads")).unwrap();
        let result = api(
            &server,
            "/api/downloads",
            Some(json!({"seriesId":"123","episodeIds":["456"]})),
        );
        assert_eq!(result.status, 409);
        assert_eq!(result.json()["code"], "MOUNT_CHANGED");
        assert!(!result.json()["error"]
            .as_str()
            .unwrap()
            .contains(server.root.to_str().unwrap()));
        assert_eq!(
            server.app.with_store(|s| s
                .tasks
                .iter()
                .map(|t| t["status"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()),
            vec!["interrupted", "interrupted"]
        );
    }

    #[test]
    fn replaced_task_mount_stops_persistence_without_creating_state_file() {
        let server = setup(MockMedia::new());
        let dir = server.root.join("data");
        std::fs::rename(&dir, server.root.join("data-old")).unwrap();
        std::fs::create_dir(&dir).unwrap();
        let err = server.app.with_store(|s| s.save().unwrap_err());
        assert!(err.message.contains("挂载已变化"));
        assert!(!dir.join("tasks.json").exists());
    }

    #[test]
    fn failed_persistence_rolls_status_back_before_cancel() {
        let server = setup(MockMedia::new());
        let added = api(
            &server,
            "/api/downloads",
            Some(json!({"seriesId":"123","episodeIds":["456"]})),
        )
        .json();
        let id = added["tasks"][0]["id"].as_str().unwrap().to_string();
        server.app.with_store_mut(|s| s.fail_save_for_test = true);
        let result = api(&server, &format!("/api/tasks/{id}/cancel"), Some(json!({})));
        assert_eq!(result.status, 500);
        assert_eq!(
            server.app.with_store(|s| s.tasks[0]["status"].clone()),
            json!("queued")
        );
        server.app.with_store_mut(|s| s.fail_save_for_test = false);
    }

    #[test]
    fn progress_persistence_failure_aborts_work_and_stops_queue() {
        let media = MockMedia::with_behavior(5);
        let calls = media.calls.clone();
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        *media.update_gate.lock().unwrap() = Some(gate_rx);
        let server = setup(media.clone());
        api(
            &server,
            "/api/downloads",
            Some(json!({"seriesId":"123","episodeIds":["456","789"]})),
        );
        server.app.drain();
        assert!(wait_until(
            || server.app.with_store(|s| s.tasks[0]["status"] == "running"),
            1000
        ));
        server.app.with_store_mut(|s| s.fail_save_for_test = true);
        let _ = gate_tx.send(());
        assert!(wait_until(|| server.app.is_stopped_for_test(), 1500));
        assert!(server.app.with_store(|s| s.tasks[0]["status"] != "failed"));
        assert!(server.app.with_store(|s| s.tasks[1]["status"] == "queued"));
        let health = raw_request(&server.base, "GET", "/health", None, &[]);
        assert_eq!(health.status, 503);
        if let Some(tx) = media.release.lock().unwrap().take() {
            let _ = tx.send(());
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        server.app.with_store_mut(|s| s.fail_save_for_test = false);
    }

    #[test]
    fn file_route_serves_full_and_ranged_video_and_checks_completion() {
        let server = setup(MockMedia::new());
        let added = api(
            &server,
            "/api/downloads",
            Some(json!({"seriesId":"123","episodeIds":["456"]})),
        )
        .json();
        let id = added["tasks"][0]["id"].as_str().unwrap().to_string();
        // Not completed yet -> 409.
        assert_eq!(api(&server, &format!("/api/files/{id}"), None).status, 409);
        server.app.with_store_mut(|s| {
            let idx = s.find_index(&id).unwrap();
            let file = s.output(&s.tasks[idx]).unwrap();
            std::fs::write(&file, b"0123456789").unwrap();
            s.complete(idx).unwrap();
        });
        let full = api(&server, &format!("/api/files/{id}"), None);
        assert_eq!(full.status, 200);
        assert_eq!(full.body, b"0123456789");
        assert_eq!(full.headers.get("content-type").unwrap(), "video/mp4");
        assert_eq!(
            full.headers.get("content-disposition").unwrap(),
            &format!("attachment; filename=\"{id}.mp4\"")
        );
        let range = raw_request(
            &server.base,
            "GET",
            &format!("/api/files/{id}"),
            None,
            &[
                ("Authorization", &format!("Bearer {TOKEN}")),
                ("Range", "bytes=2-5"),
            ],
        );
        assert_eq!(range.status, 206);
        assert_eq!(range.body, b"2345");
        assert_eq!(range.headers.get("content-range").unwrap(), "bytes 2-5/10");
        let suffix = raw_request(
            &server.base,
            "GET",
            &format!("/api/files/{id}"),
            None,
            &[
                ("Authorization", &format!("Bearer {TOKEN}")),
                ("Range", "bytes=-3"),
            ],
        );
        assert_eq!(suffix.status, 206);
        assert_eq!(suffix.body, b"789");
        let invalid = raw_request(
            &server.base,
            "GET",
            &format!("/api/files/{id}"),
            None,
            &[
                ("Authorization", &format!("Bearer {TOKEN}")),
                ("Range", "bytes=50-60"),
            ],
        );
        assert_eq!(invalid.status, 416);
        assert_eq!(invalid.headers.get("content-range").unwrap(), "bytes */10");
    }

    #[test]
    fn storage_save_failure_cleans_up_temporary_file() {
        let server = setup(MockMedia::new());
        let state = server.root.join("data/tasks.json");
        std::fs::remove_file(&state).unwrap();
        std::fs::create_dir(&state).unwrap();
        let result = server.app.with_store(|s| s.save());
        assert!(result.is_err());
        let leftovers: Vec<_> = std::fs::read_dir(server.root.join("data"))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "failed atomic save must not leave orphan .tmp files"
        );
    }

    #[test]
    fn startup_cleanup_removes_only_stale_download_staging() {
        let root = temp_root("cleanup");
        let data = root.join("data");
        let downloads = root.join("downloads");
        let series = downloads.join("测试_123");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&series).unwrap();
        let stale = series.join(".download-A1B2C3");
        std::fs::create_dir(&stale).unwrap();
        std::fs::write(stale.join("input.mp4"), "partial").unwrap();
        let user_dir = series.join(".download-notes");
        std::fs::create_dir(&user_dir).unwrap();
        let keep = series.join(".download-note");
        std::fs::write(&keep, "keep").unwrap();
        Storage::new(&data, &downloads).unwrap();
        assert!(!stale.exists());
        assert_eq!(std::fs::read_to_string(&keep).unwrap(), "keep");
        assert!(user_dir.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn status_route_and_merge_artifact_public_fields() {
        let server = setup(MockMedia::new());
        let status = api(&server, "/api/status", None);
        assert_eq!(status.status, 200);
        assert_eq!(status.json()["downloadRoot"], "/downloads");
        assert_eq!(status.json()["concurrency"], 1);
        assert_eq!(status.json()["success"], true);
        let unknown = api(&server, "/api/nope", None);
        assert_eq!(unknown.status, 404);
    }
}
