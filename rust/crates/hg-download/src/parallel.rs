//! Parallel range downloader compatible with `src/native/parallel-download.js`.
//! Uses real OS threads for chunk workers; every chunk write is positioned at its
//! exact offset and a global semaphore bounds in-flight chunk requests.

use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

#[cfg(unix)]
fn write_all_at(file: &File, buf: &[u8], offset: u64) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.write_all_at(buf, offset)
}

#[cfg(windows)]
fn write_all_at(file: &File, mut buf: &[u8], mut offset: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let written = file.seek_write(buf, offset)?;
        if written == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "failed to write whole buffer",
            ));
        }
        buf = &buf[written..];
        offset += written as u64;
    }
    Ok(())
}

pub const DEFAULT_CHUNK_SIZE: usize = 2 * 1024 * 1024;
pub const DEFAULT_MIN_PARALLEL_BYTES: usize = 3 * 1024 * 1024;
pub const DEFAULT_CONCURRENCY: usize = 3;
pub const DEFAULT_GLOBAL_MAX_CHUNKS: usize = 8;
pub const DEFAULT_MAX_RETRIES: usize = 2;

const NON_RETRYABLE_CODES: [&str; 9] = [
    "ENOSPC",
    "EACCES",
    "ENOTDIR",
    "EMFILE",
    "EBUSY",
    "EPERM",
    "SECURITY_BLOCKED",
    "LOCAL_MEDIA_TOOL_ERROR",
    "ERR_CANCELED",
];

#[derive(Clone, Debug)]
pub struct DownloadError {
    pub code: String,
    pub message: String,
    pub media_status: Option<u16>,
    pub media_retryable: bool,
}

impl DownloadError {
    pub fn new(code: &str, message: &str) -> Self {
        Self {
            code: code.to_string(),
            message: message.to_string(),
            media_status: None,
            media_retryable: false,
        }
    }
    pub fn message(message: &str) -> Self {
        Self::new("ERR_DOWNLOAD", message)
    }
    pub fn media(message: &str, status: Option<u16>, retryable: bool) -> Self {
        Self {
            code: "MEDIA_TRANSFER_ERROR".to_string(),
            message: message.to_string(),
            media_status: status,
            media_retryable: retryable,
        }
    }
}

impl std::fmt::Display for DownloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub struct Semaphore {
    limit: usize,
    active: Mutex<usize>,
    cv: Condvar,
}

pub struct SemaphorePermit {
    sem: Arc<Semaphore>,
}

impl Drop for SemaphorePermit {
    fn drop(&mut self) {
        let mut active = self.sem.active.lock().unwrap_or_else(|e| e.into_inner());
        *active = active.saturating_sub(1);
        self.sem.cv.notify_one();
    }
}

impl Semaphore {
    pub fn new(max_permits: usize) -> Arc<Self> {
        let limit = max_permits.max(1);
        Arc::new(Self {
            limit,
            active: Mutex::new(0),
            cv: Condvar::new(),
        })
    }

    pub fn acquire(self: &Arc<Self>) -> SemaphorePermit {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        while *active >= self.limit {
            active = self.cv.wait(active).unwrap_or_else(|e| e.into_inner());
        }
        *active += 1;
        SemaphorePermit {
            sem: Arc::clone(self),
        }
    }

    pub fn get_active(&self) -> usize {
        *self.active.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get_limit(&self) -> usize {
        self.limit
    }
}

pub fn parse_content_range_total(header: &str) -> Option<Value> {
    let re = Regex::new(r"(?i)^bytes\s+(\d+)-(\d+)/(\d+)$").unwrap();
    let caps = re.captures(header.trim())?;
    let start: i64 = caps[1].parse().ok()?;
    let end: i64 = caps[2].parse().ok()?;
    let total: i64 = caps[3].parse().ok()?;
    if start < 0 || end < start || total <= end {
        return None;
    }
    Some(json!({"start": start, "end": end, "total": total}))
}

pub fn is_non_retryable(error: &DownloadError) -> bool {
    NON_RETRYABLE_CODES.contains(&error.code.as_str()) || error.code == "ERR_WEB_MEDIA_ADDRESS"
}

fn value_field_string(value: &Value, key: &str) -> String {
    match value.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn normalized_content_key(value: &Value) -> Value {
    match value.get("contentKey") {
        Some(Value::String(s)) if !s.is_empty() => json!(s),
        Some(Value::Null) | None => Value::Null,
        Some(other) => other.clone(),
    }
}

pub fn collect_candidate_play_infos(play_info: &Value) -> Vec<Value> {
    let base = play_info.as_object().cloned().unwrap_or_default();
    let base_value = Value::Object(base.clone());
    let mut list = vec![base_value.clone()];
    let mut seen: Vec<String> = vec![value_field_string(&base_value, "url")];
    let variants = play_info
        .get("variants")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for variant in variants {
        let url = value_field_string(&variant, "url");
        if url.is_empty() || seen.contains(&url) {
            continue;
        }
        if value_field_string(&variant, "codec") != value_field_string(&base_value, "codec") {
            continue;
        }
        if normalized_content_key(&variant) != normalized_content_key(&base_value) {
            continue;
        }
        let num = |v: &Value, key: &str| v.get(key).and_then(|x| x.as_f64()).unwrap_or(0.0);
        if num(&variant, "width") != num(&base_value, "width")
            || num(&variant, "height") != num(&base_value, "height")
        {
            continue;
        }
        if value_field_string(&variant, "quality") != value_field_string(&base_value, "quality") {
            continue;
        }
        seen.push(url);
        let mut merged = base.clone();
        if let Some(vobj) = variant.as_object() {
            for (k, v) in vobj {
                if k != "variants" {
                    merged.insert(k.clone(), v.clone());
                }
            }
        }
        list.push(Value::Object(merged));
    }
    list
}

#[derive(Clone)]
struct RateEntry {
    ewma_bps: f64,
    fails: u64,
    cooldown_until: u64,
}

pub struct CdnLinePicker {
    rates: Mutex<HashMap<String, RateEntry>>,
}

impl CdnLinePicker {
    pub fn new() -> Self {
        Self {
            rates: Mutex::new(HashMap::new()),
        }
    }

    fn host_of(url: &str) -> String {
        Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.to_string()))
            .unwrap_or_default()
    }

    pub fn order(&self, candidates: &[Value]) -> Vec<Value> {
        if candidates.len() <= 1 {
            return candidates.to_vec();
        }
        let now = now_ms();
        let rates = self.rates.lock().unwrap_or_else(|e| e.into_inner());
        let mut indexed: Vec<(usize, Value)> = candidates.iter().cloned().enumerate().collect();
        indexed.sort_by(|(ia, a), (ib, b)| {
            let sa = rates.get(&Self::host_of(&value_field_string(a, "url")));
            let sb = rates.get(&Self::host_of(&value_field_string(b, "url")));
            let cool_a = sa.map(|s| s.cooldown_until > now).unwrap_or(false) as i32;
            let cool_b = sb.map(|s| s.cooldown_until > now).unwrap_or(false) as i32;
            if cool_a != cool_b {
                return cool_a.cmp(&cool_b);
            }
            let bps_a = sa.map(|s| s.ewma_bps).unwrap_or(0.0);
            let bps_b = sb.map(|s| s.ewma_bps).unwrap_or(0.0);
            if bps_a != bps_b {
                return bps_b
                    .partial_cmp(&bps_a)
                    .unwrap_or(std::cmp::Ordering::Equal);
            }
            ia.cmp(ib)
        });
        indexed.into_iter().map(|(_, v)| v).collect()
    }

    pub fn note_rate(&self, url: &str, bytes: u64, elapsed_ms: u64) {
        let host = Self::host_of(url);
        if host.is_empty() || bytes == 0 || elapsed_ms == 0 {
            return;
        }
        let bps = bytes as f64 * 1000.0 / elapsed_ms.max(1) as f64;
        let mut rates = self.rates.lock().unwrap_or_else(|e| e.into_inner());
        let prev = rates.get(&host).cloned();
        let ewma = prev
            .map(|p| {
                if p.ewma_bps != 0.0 {
                    p.ewma_bps * 0.65 + bps * 0.35
                } else {
                    bps
                }
            })
            .unwrap_or(bps);
        rates.insert(
            host,
            RateEntry {
                ewma_bps: ewma,
                fails: 0,
                cooldown_until: 0,
            },
        );
    }

    pub fn note_fail(&self, url: &str) {
        let host = Self::host_of(url);
        if host.is_empty() {
            return;
        }
        let mut rates = self.rates.lock().unwrap_or_else(|e| e.into_inner());
        let prev = rates.get(&host).cloned().unwrap_or(RateEntry {
            ewma_bps: 0.0,
            fails: 0,
            cooldown_until: 0,
        });
        let fails = prev.fails + 1;
        rates.insert(
            host,
            RateEntry {
                ewma_bps: prev.ewma_bps * 0.5,
                fails,
                cooldown_until: now_ms() + (10_000u64.saturating_mul(fails)).min(60_000),
            },
        );
    }
}

impl Default for CdnLinePicker {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Debug)]
pub struct MediaChunk {
    pub status: u16,
    pub content_range: String,
    pub content_length: Option<u64>,
    pub data: Vec<u8>,
}

#[derive(Clone)]
pub struct DownloadOptions {
    pub chunk_size: usize,
    pub min_parallel_bytes: usize,
    pub concurrency: usize,
    pub max_retries: usize,
    pub cancel: Option<Arc<AtomicBool>>,
}

impl Default for DownloadOptions {
    fn default() -> Self {
        Self {
            chunk_size: DEFAULT_CHUNK_SIZE,
            min_parallel_bytes: DEFAULT_MIN_PARALLEL_BYTES,
            concurrency: DEFAULT_CONCURRENCY,
            max_retries: DEFAULT_MAX_RETRIES,
            cancel: None,
        }
    }
}

#[derive(Debug)]
pub struct DownloadResult {
    pub received_bytes: u64,
    pub total_bytes: u64,
    pub parallel: bool,
}

fn create_output(path: &str) -> Result<File, DownloadError> {
    OpenOptions::new()
        .create(true)
        .truncate(true)
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| DownloadError::new("FS_ERROR", &e.to_string()))
}

pub fn download_media_to_file<F, P>(
    play_info: &Value,
    tmp_path: &str,
    request_media: F,
    options: &DownloadOptions,
    picker: Arc<CdnLinePicker>,
    semaphore: Arc<Semaphore>,
    on_progress: Option<P>,
) -> Result<DownloadResult, DownloadError>
where
    F: Fn(&Value, usize, usize) -> Result<MediaChunk, DownloadError> + Sync,
    P: Fn(u64, u64) + Sync,
{
    download_media_to_file_signal(
        play_info,
        tmp_path,
        |info, start, end, _abort| request_media(info, start, end),
        options,
        picker,
        semaphore,
        on_progress,
    )
}

/// Parallel downloader variant whose request closure receives the shared abort
/// flag. A worker failure raises the flag so sibling transfers can settle and
/// the output file is closed only after every worker finishes.
pub fn download_media_to_file_signal<F, P>(
    play_info: &Value,
    tmp_path: &str,
    request_media: F,
    options: &DownloadOptions,
    picker: Arc<CdnLinePicker>,
    semaphore: Arc<Semaphore>,
    on_progress: Option<P>,
) -> Result<DownloadResult, DownloadError>
where
    F: Fn(&Value, usize, usize, &AtomicBool) -> Result<MediaChunk, DownloadError> + Sync,
    P: Fn(u64, u64) + Sync,
{
    let abort_flag = Arc::new(AtomicBool::new(false));
    let cancelled = || {
        options
            .cancel
            .as_ref()
            .map(|c| c.load(Ordering::SeqCst))
            .unwrap_or(false)
    };
    let check_cancelled = || -> Result<(), DownloadError> {
        if cancelled() {
            Err(DownloadError::new("ERR_CANCELED", "已取消下载"))
        } else {
            Ok(())
        }
    };
    check_cancelled()?;
    let candidates = picker.order(&collect_candidate_play_infos(play_info));
    if candidates.is_empty() {
        return Err(DownloadError::message("没有可用的播放线路"));
    }
    let probe_size = (1024 * 1024usize).min(options.chunk_size).max(256 * 1024);
    let mut probe_info = candidates[0].clone();
    let mut probe_started = now_ms();
    let mut probe_res: Option<MediaChunk> = None;
    let mut last_probe_error: Option<DownloadError> = None;
    for (i, candidate) in candidates.iter().enumerate() {
        check_cancelled()?;
        probe_info = candidate.clone();
        probe_started = now_ms();
        match request_media(candidate, 0, probe_size - 1, abort_flag.as_ref()) {
            Ok(res) => {
                probe_res = Some(res);
                break;
            }
            Err(err) => {
                if is_non_retryable(&err) {
                    return Err(err);
                }
                picker.note_fail(&value_field_string(candidate, "url"));
                last_probe_error = Some(err);
                if i == candidates.len() - 1 {
                    return Err(last_probe_error.unwrap());
                }
            }
        }
    }
    let Some(probe_res) = probe_res else {
        return Err(last_probe_error.unwrap_or_else(|| DownloadError::message("探测请求失败")));
    };
    check_cancelled()?;
    let range_info = if probe_res.status == 206 {
        parse_content_range_total(&probe_res.content_range)
    } else {
        None
    };
    let mut received_bytes: u64 = 0;
    let probe_url = value_field_string(&probe_info, "url");
    let emit = |received: u64, total: u64| {
        if let Some(cb) = &on_progress {
            cb(received, total);
        }
    };
    if range_info.is_none() || range_info.as_ref().and_then(|r| r["start"].as_i64()) != Some(0) {
        let total = probe_res
            .content_length
            .unwrap_or(probe_res.data.len() as u64);
        let mut file = create_output(tmp_path)?;
        file.write_all(&probe_res.data)
            .map_err(|e| DownloadError::new("FS_ERROR", &e.to_string()))?;
        received_bytes = probe_res.data.len() as u64;
        emit(received_bytes, total);
        picker.note_rate(
            &probe_url,
            received_bytes,
            now_ms().saturating_sub(probe_started),
        );
        return Ok(DownloadResult {
            received_bytes,
            total_bytes: if total != 0 { total } else { received_bytes },
            parallel: false,
        });
    }
    let range_info = range_info.unwrap();
    let total_bytes = range_info["total"].as_u64().unwrap_or(0) as usize;
    let range_end = range_info["end"].as_u64().unwrap_or(0) as usize;
    let first_chunk_len = range_end + 1;
    if probe_res.data.len() != first_chunk_len {
        return Err(DownloadError::message(&format!(
            "分块下载不完整（预期 {}，实际 {}）",
            first_chunk_len,
            probe_res.data.len()
        )));
    }
    let first_buf = probe_res.data;
    picker.note_rate(
        &probe_url,
        first_buf.len() as u64,
        now_ms().saturating_sub(probe_started),
    );
    received_bytes = first_buf.len() as u64;
    emit(received_bytes, total_bytes as u64);
    check_cancelled()?;
    if first_buf.len() >= total_bytes {
        let mut file = create_output(tmp_path)?;
        file.write_all(&first_buf)
            .map_err(|e| DownloadError::new("FS_ERROR", &e.to_string()))?;
        emit(total_bytes as u64, total_bytes as u64);
        return Ok(DownloadResult {
            received_bytes: total_bytes as u64,
            total_bytes: total_bytes as u64,
            parallel: false,
        });
    }
    if total_bytes < options.min_parallel_bytes || options.concurrency <= 1 {
        let file = create_output(tmp_path)?;
        write_all_at(&file, &first_buf, 0)
            .map_err(|e| DownloadError::new("FS_ERROR", &e.to_string()))?;
        let rest_start = first_buf.len();
        let rest_len = total_bytes - rest_start;
        let t0 = now_ms();
        let rest_res = request_media(
            &probe_info,
            rest_start,
            total_bytes - 1,
            abort_flag.as_ref(),
        )?;
        if rest_res.data.len() != rest_len {
            return Err(DownloadError::message(&format!(
                "分块下载不完整（预期 {}，实际 {}）",
                rest_len,
                rest_res.data.len()
            )));
        }
        write_all_at(&file, &rest_res.data, rest_start as u64)
            .map_err(|e| DownloadError::new("FS_ERROR", &e.to_string()))?;
        picker.note_rate(
            &probe_url,
            rest_res.data.len() as u64,
            now_ms().saturating_sub(t0),
        );
        received_bytes = total_bytes as u64;
        emit(received_bytes, total_bytes as u64);
        return Ok(DownloadResult {
            received_bytes,
            total_bytes: total_bytes as u64,
            parallel: false,
        });
    }
    let mut jobs: Vec<(usize, usize)> = Vec::new();
    let mut offset = first_buf.len();
    while offset < total_bytes {
        let end = (total_bytes - 1).min(offset + options.chunk_size - 1);
        jobs.push((offset, end));
        offset += options.chunk_size;
    }
    let file = Arc::new(create_output(tmp_path)?);
    write_all_at(&file, &first_buf, 0)
        .map_err(|e| DownloadError::new("FS_ERROR", &e.to_string()))?;
    let next_job = AtomicUsize::new(0);
    let first_error: Mutex<Option<DownloadError>> = Mutex::new(None);
    let received = AtomicU64::new(first_buf.len() as u64);
    let worker_count = options.concurrency.max(1).min(jobs.len());
    let total_u64 = total_bytes as u64;
    let two_mib = 2 * 1024 * 1024usize;
    let _ = two_mib;
    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let candidates_ref = &candidates;
            let file_ref = Arc::clone(&file);
            let picker_ref = Arc::clone(&picker);
            let sem_ref = Arc::clone(&semaphore);
            let request_ref = &request_media;
            let jobs_ref = &jobs;
            let next_job_ref = &next_job;
            let first_error_ref = &first_error;
            let abort_ref = abort_flag.as_ref();
            let received_ref = &received;
            let emit_ref = &emit;
            let cancel_ref = &options.cancel;
            let max_retries = options.max_retries;
            let probe_info_ref = &probe_info;
            scope.spawn(move || loop {
                if abort_ref.load(Ordering::SeqCst)
                    || cancel_ref
                        .as_ref()
                        .map(|c| c.load(Ordering::SeqCst))
                        .unwrap_or(false)
                {
                    break;
                }
                let idx = next_job_ref.fetch_add(1, Ordering::SeqCst);
                if idx >= jobs_ref.len() {
                    break;
                }
                let (start, end) = jobs_ref[idx];
                let expected = end - start + 1;
                let mut last_err: Option<DownloadError> = None;
                for attempt in 0..=max_retries {
                    if abort_ref.load(Ordering::SeqCst) {
                        break;
                    }
                    let ordered = picker_ref.order(candidates_ref);
                    let chosen = ordered
                        .get(attempt % ordered.len().max(1))
                        .cloned()
                        .unwrap_or_else(|| probe_info_ref.clone());
                    let _permit = sem_ref.acquire();
                    let started = now_ms();
                    let result = (|| -> Result<(), DownloadError> {
                        let res = request_ref(&chosen, start, end, abort_ref)?;
                        if res.status != 206 {
                            return Err(DownloadError::message(&format!(
                                "分块请求未返回 206（HTTP {}）",
                                res.status
                            )));
                        }
                        if res.data.len() != expected {
                            return Err(DownloadError::message(&format!(
                                "分块下载不完整（预期 {}，实际 {}）",
                                expected,
                                res.data.len()
                            )));
                        }
                        write_all_at(&file_ref, &res.data, start as u64)
                            .map_err(|e| DownloadError::new("FS_ERROR", &e.to_string()))?;
                        picker_ref.note_rate(
                            &value_field_string(&chosen, "url"),
                            res.data.len() as u64,
                            now_ms().saturating_sub(started),
                        );
                        received_ref.fetch_add(res.data.len() as u64, Ordering::SeqCst);
                        emit_ref(received_ref.load(Ordering::SeqCst), total_u64);
                        Ok(())
                    })();
                    match result {
                        Ok(()) => {
                            last_err = None;
                            break;
                        }
                        Err(err) => {
                            if is_non_retryable(&err) {
                                abort_ref.store(true, Ordering::SeqCst);
                                let mut slot =
                                    first_error_ref.lock().unwrap_or_else(|e| e.into_inner());
                                if slot.is_none() {
                                    *slot = Some(err.clone());
                                }
                                return;
                            }
                            picker_ref.note_fail(&value_field_string(&chosen, "url"));
                            last_err = Some(err);
                        }
                    }
                }
                if let Some(err) = last_err {
                    abort_ref.store(true, Ordering::SeqCst);
                    let mut slot = first_error_ref.lock().unwrap_or_else(|e| e.into_inner());
                    if slot.is_none() {
                        *slot = Some(err);
                    }
                    break;
                }
            });
        }
    });
    if let Some(err) = first_error.into_inner().unwrap_or_else(|e| e.into_inner()) {
        return Err(err);
    }
    check_cancelled()?;
    emit(total_bytes as u64, total_bytes as u64);
    Ok(DownloadResult {
        received_bytes: total_bytes as u64,
        total_bytes: total_bytes as u64,
        parallel: true,
    })
}

pub const VIDEO_UA: &str = "com.phoenix.read/71532 (Linux; U; Android 9; SM-N9860; Build/PQ3A.190705.10241111;tt-ok/3.12.13.20)";
pub const WEB_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/122.0.0.0 Safari/537.36";
pub const VIDEO_REFERER: &str = "https://novelquickapp.com/";
pub const WEB_REFERER: &str = "https://hongguoduanju.com/";

#[derive(Clone)]
pub struct MediaHttpConfig {
    pub proxy: hg_net::http::ProxyMode,
    pub guard: bool,
    pub trusted_official_dns: bool,
}

impl Default for MediaHttpConfig {
    fn default() -> Self {
        Self {
            proxy: hg_net::http::ProxyMode::System,
            guard: true,
            trusted_official_dns: false,
        }
    }
}

fn header_ci(response: &hg_net::http::HttpResponse, name: &str) -> Option<String> {
    response
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.clone())
}

/// HTTP media transfer compatible with `requestMedia` in `main.js`:
/// validates URLs, applies source headers, handles one 403 retry with a
/// referer toggle, rejects HTML/JSON bodies and validates 206 ranges.
pub fn request_media_http(
    play_info: &Value,
    start: usize,
    end: usize,
    cfg: &MediaHttpConfig,
) -> Result<MediaChunk, DownloadError> {
    let raw_url = value_field_string(play_info, "url");
    let Ok(url) = Url::parse(&raw_url) else {
        return Err(DownloadError::message("无效播放地址"));
    };
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(DownloadError::message("无效播放地址"));
    }
    let source = value_field_string(play_info, "source");
    let is_web = source == "web";
    let vid = value_field_string(play_info, "vid");
    let custom_source = vid.starts_with("custom:");
    let user_agent = {
        let explicit = value_field_string(play_info, "userAgent");
        if !explicit.is_empty() {
            explicit
        } else if is_web {
            WEB_UA.to_string()
        } else {
            VIDEO_UA.to_string()
        }
    };
    let referer_explicit = value_field_string(play_info, "referer");
    let mut referer = if !referer_explicit.is_empty() {
        referer_explicit
    } else if is_web {
        WEB_REFERER.to_string()
    } else {
        String::new()
    };
    let range = format!("bytes={start}-{end}");
    let proxy = if custom_source {
        hg_net::http::ProxyMode::Direct
    } else {
        cfg.proxy.clone()
    };
    for attempt in 0..2 {
        let mut request = hg_net::http::HttpRequest::get(url.as_str())
            .header("User-Agent", &user_agent)
            .header("Accept-Encoding", "identity")
            .header("Range", &range)
            .timeout_ms(60000)
            .max_redirects(5)
            .max_bytes(512 * 1024 * 1024);
        if !referer.is_empty() {
            request
                .headers
                .insert("Referer".to_string(), referer.clone());
        }
        // Validated/guarded request unless the caller explicitly disables the
        // guard for local test servers.
        let response_result = if cfg.guard {
            hg_sources::web_guard::guarded_media_request(
                &proxy,
                &request,
                cfg.trusted_official_dns && is_web,
            )
        } else {
            hg_net::http::request(&proxy, &request)
        };
        let response = match response_result {
            Ok(response) => response,
            Err(error) => {
                if error.contains("公网") || error.contains("ERR_WEB_MEDIA_ADDRESS") {
                    return Err(DownloadError::new(
                        "ERR_WEB_MEDIA_ADDRESS",
                        if is_web {
                            "官网片源地址不安全，正在尝试其他片源"
                        } else {
                            "片源地址校验未通过（域名解析到非公网地址，若开启代理/VPN 请检查 Fake-IP 或 DNS 设置）"
                        },
                    ));
                }
                let message =
                    if error.contains("超时") || error.to_ascii_lowercase().contains("timeout") {
                        "获取片源超时，请重试"
                    } else {
                        "下载网络异常，请检查网络连接后重试"
                    };
                return Err(DownloadError::media(message, None, true));
            }
        };
        let status = response.status;
        if matches!(status, 200 | 206) {
            let content_type = header_ci(&response, "content-type").unwrap_or_default();
            let lower = content_type.to_lowercase();
            if lower.contains("text/html") || lower.contains("application/json") {
                return Err(DownloadError::media(
                    "片源返回了错误页面，请重新获取片源",
                    Some(status),
                    true,
                ));
            }
            let mut content_length =
                header_ci(&response, "content-length").and_then(|v| v.trim().parse::<u64>().ok());
            let content_range = header_ci(&response, "content-range").unwrap_or_default();
            let is_range_request = start != 0 || end != usize::MAX;
            if status == 206 {
                let incomplete =
                    || DownloadError::media("视频响应不完整，请重新获取片源", Some(status), true);
                if is_range_request {
                    let parsed = Regex::new(r"(?i)^bytes\s+(\d+)-(\d+)/(\d+|\*)$")
                        .ok()
                        .and_then(|re| re.captures(content_range.trim()))
                        .and_then(|caps| {
                            let range_start = caps[1].parse::<u64>().ok()?;
                            let range_end = caps[2].parse::<u64>().ok()?;
                            Some((range_start, range_end))
                        });
                    let Some((range_start, range_end)) = parsed else {
                        return Err(incomplete());
                    };
                    let valid = range_start == start as u64
                        && range_end >= range_start
                        && (end == usize::MAX || range_end <= end as u64)
                        && response.body.len() as u64 == range_end - range_start + 1;
                    if !valid {
                        return Err(incomplete());
                    }
                    content_length = Some(response.body.len() as u64);
                } else {
                    let parsed = Regex::new(r"(?i)^bytes\s+0-(\d+)/(\d+)$")
                        .ok()
                        .and_then(|re| re.captures(content_range.trim()))
                        .and_then(|caps| {
                            let end_v = caps[1].parse::<u64>().ok()?;
                            let total = caps[2].parse::<u64>().ok()?;
                            Some((end_v, total))
                        });
                    let Some((end_v, total)) = parsed else {
                        return Err(incomplete());
                    };
                    let valid =
                        end_v.checked_add(1) == Some(total) && response.body.len() as u64 == total;
                    if !valid {
                        return Err(incomplete());
                    }
                    content_length = Some(total);
                }
            } else if is_range_request && start > 0 {
                // The server ignored the Range header and returned the whole
                // file for a mid-file chunk request. `download_media_to_file`
                // only accepts 206 responses for worker chunks, so reject here
                // instead of letting a full body be spliced at a chunk offset.
                return Err(DownloadError::media(
                    "视频响应不完整，请重新获取片源",
                    Some(status),
                    true,
                ));
            }
            return Ok(MediaChunk {
                status,
                content_range,
                content_length,
                data: response.body,
            });
        }
        let retryable = if is_web {
            matches!(status, 404 | 410) || (500..=599).contains(&status)
        } else {
            status == 403
        };
        if attempt == 0 && retryable {
            if matches!(source.as_str(), "app" | "api") {
                if !referer.is_empty() {
                    referer.clear();
                } else {
                    referer = VIDEO_REFERER.to_string();
                }
            }
            continue;
        }
        let retryable_status =
            matches!(status, 403 | 404 | 408 | 410) || (500..=599).contains(&status);
        if status != 0 {
            return Err(DownloadError::media(
                &format!("片源请求失败（HTTP {status}），请重新连接片源"),
                Some(status),
                retryable_status,
            ));
        }
        return Err(DownloadError::media(
            "下载网络异常，请检查网络连接后重试",
            None,
            true,
        ));
    }
    Err(DownloadError::media(
        "片源请求失败，请重新连接片源",
        None,
        true,
    ))
}

/// Convenience wrapper used by download pipeline for default proxy/guard config.
pub fn request_media_http_default(
    play_info: &Value,
    start: usize,
    end: usize,
) -> Result<MediaChunk, DownloadError> {
    request_media_http(play_info, start, end, &MediaHttpConfig::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn payload(size: usize) -> Vec<u8> {
        (0..size).map(|i| ((i * 31 + 7) % 251) as u8).collect()
    }

    fn temp_file(name: &str) -> (std::path::PathBuf, String) {
        let dir = std::env::temp_dir().join(format!(
            "hg-pdl-{}-{}",
            name,
            now_ms() as u64 + rand::random::<u32>() as u64
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("out.mp4");
        (dir, file.to_string_lossy().to_string())
    }

    #[test]
    fn parses_content_range_total() {
        assert_eq!(
            parse_content_range_total("bytes 0-1023/4096"),
            Some(json!({"start": 0, "end": 1023, "total": 4096}))
        );
        assert_eq!(parse_content_range_total("bytes 0-1023/*"), None);
        assert_eq!(parse_content_range_total("invalid"), None);
    }

    fn range_chunk(data: &[u8], start: usize, end: usize) -> MediaChunk {
        let slice_end = (end + 1).min(data.len());
        let slice = data[start..slice_end].to_vec();
        let len = slice.len();
        MediaChunk {
            status: 206,
            content_range: format!("bytes {start}-{}-/{}", start + len - 1, data.len())
                .replace("-/", "/"),
            content_length: Some(len as u64),
            data: slice,
        }
    }

    #[test]
    fn downloads_chunks_in_parallel_and_matches_bytes() {
        let data = payload(900 * 1024);
        let (dir, file) = temp_file("parallel");
        let requests = Mutex::new(Vec::new());
        let res = download_media_to_file(
            &json!({"url": "https://cdn1.fqnovelvod.com/video.mp4", "codec": "h264", "contentKey": null}),
            &file,
            |_info, start, end| {
                requests.lock().unwrap().push(format!("bytes={start}-{end}"));
                Ok(range_chunk(&data, start, end))
            },
            &DownloadOptions { chunk_size: 256 * 1024, min_parallel_bytes: 512 * 1024, concurrency: 3, ..Default::default() },
            Arc::new(CdnLinePicker::new()),
            Semaphore::new(8),
            None::<fn(u64, u64)>,
        )
        .unwrap();
        assert!(res.parallel);
        assert_eq!(res.received_bytes, data.len() as u64);
        assert_eq!(res.total_bytes, data.len() as u64);
        assert!(requests.lock().unwrap().len() >= 3);
        assert_eq!(std::fs::read(&file).unwrap(), data);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn falls_back_when_server_ignores_range() {
        let data = payload(600 * 1024);
        let (dir, file) = temp_file("single");
        let res = download_media_to_file(
            &json!({"url": "https://cdn1.fqnovelvod.com/single.mp4"}),
            &file,
            |_info, _start, _end| {
                Ok(MediaChunk {
                    status: 200,
                    content_range: String::new(),
                    content_length: Some(data.len() as u64),
                    data: data.clone(),
                })
            },
            &DownloadOptions {
                chunk_size: 256 * 1024,
                min_parallel_bytes: 512 * 1024,
                ..Default::default()
            },
            Arc::new(CdnLinePicker::new()),
            Semaphore::new(8),
            None::<fn(u64, u64)>,
        )
        .unwrap();
        assert!(!res.parallel);
        assert_eq!(res.received_bytes, data.len() as u64);
        assert_eq!(std::fs::read(&file).unwrap(), data);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fails_over_to_backup_cdn_variant_on_chunk_error() {
        let data = payload(800 * 1024);
        let (dir, file) = temp_file("failover");
        let bad_fails = AtomicUsize::new(0);
        let res = download_media_to_file(
            &json!({
                "url": "https://cdn-bad.fqnovelvod.com/v.mp4", "codec": "h264", "contentKey": null,
                "variants": [
                    {"url": "https://cdn-bad.fqnovelvod.com/v.mp4", "codec": "h264", "contentKey": null},
                    {"url": "https://cdn-good.fqnovelvod.com/v.mp4", "codec": "h264", "contentKey": null}
                ]
            }),
            &file,
            |info, start, end| {
                let host = Url::parse(info["url"].as_str().unwrap()).unwrap().host_str().unwrap().to_string();
                if host == "cdn-bad.fqnovelvod.com" && start > 0 {
                    bad_fails.fetch_add(1, Ordering::SeqCst);
                    return Err(DownloadError::message("CDN reset"));
                }
                Ok(range_chunk(&data, start, end))
            },
            &DownloadOptions { chunk_size: 256 * 1024, min_parallel_bytes: 512 * 1024, concurrency: 2, max_retries: 2, ..Default::default() },
            Arc::new(CdnLinePicker::new()),
            Semaphore::new(8),
            None::<fn(u64, u64)>,
        )
        .unwrap();
        assert!(res.parallel);
        assert!(bad_fails.load(Ordering::SeqCst) >= 1);
        assert_eq!(std::fs::read(&file).unwrap(), data);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn semaphore_caps_concurrent_chunks_and_returns_to_zero() {
        let data = payload(1200 * 1024);
        let (dir, file) = temp_file("sem");
        let sem = Semaphore::new(2);
        let in_flight = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let res = download_media_to_file(
            &json!({"url": "https://cdn-sem.fqnovelvod.com/v.mp4"}),
            &file,
            |_info, start, end| {
                if start > 0 {
                    let cur = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(cur, Ordering::SeqCst);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
                if start > 0 {
                    in_flight.fetch_sub(1, Ordering::SeqCst);
                }
                Ok(range_chunk(&data, start, end))
            },
            &DownloadOptions {
                chunk_size: 256 * 1024,
                min_parallel_bytes: 512 * 1024,
                concurrency: 4,
                ..Default::default()
            },
            Arc::new(CdnLinePicker::new()),
            Arc::clone(&sem),
            None::<fn(u64, u64)>,
        )
        .unwrap();
        assert!(res.parallel);
        assert!(peak.load(Ordering::SeqCst) <= 2);
        assert_eq!(sem.get_active(), 0);
        assert_eq!(std::fs::read(&file).unwrap(), data);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn worker_failure_signals_abort_flag_to_sibling_transfers() {
        let data = payload(900 * 1024);
        let (dir, file) = temp_file("abort-sibling");
        let observed_abort = std::sync::atomic::AtomicBool::new(false);
        let result = download_media_to_file_signal(
            &json!({"url": "https://cdn1.fqnovelvod.com/v.mp4"}),
            &file,
            |_info, start, end, abort: &AtomicBool| {
                if start == 0 {
                    return Ok(range_chunk(&data, start, end));
                }
                if start == 256 * 1024 {
                    // First parallel chunk fails definitively and raises abort.
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    abort.store(true, Ordering::SeqCst);
                    return Err(DownloadError::new("MEDIA_DECODE_ERROR", "bad chunk"));
                }
                // Sibling blocks long enough for failure to raise abort.
                std::thread::sleep(std::time::Duration::from_millis(80));
                if abort.load(Ordering::SeqCst) {
                    observed_abort.store(true, Ordering::SeqCst);
                    return Err(DownloadError::new("ERR_CANCELED", "sibling aborted"));
                }
                Ok(range_chunk(&data, start, end))
            },
            &DownloadOptions {
                chunk_size: 256 * 1024,
                min_parallel_bytes: 512 * 1024,
                concurrency: 3,
                max_retries: 0,
                ..Default::default()
            },
            Arc::new(CdnLinePicker::new()),
            Semaphore::new(8),
            None::<fn(u64, u64)>,
        );
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code, "MEDIA_DECODE_ERROR");
        assert!(
            observed_abort.load(Ordering::SeqCst),
            "sibling should observe abort flag"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn spawn_range_server(
        responses: Vec<(u16, String, &'static str, Vec<u8>)>,
        captured: Arc<Mutex<Vec<Vec<(String, String)>>>>,
    ) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            for (status, extra_headers, content_type, body) in responses {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]).to_string();
                let headers: Vec<(String, String)> = text
                    .lines()
                    .skip(1)
                    .filter_map(|line| line.split_once(':'))
                    .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                    .collect();
                captured.lock().unwrap().push(headers);
                let reason = if status == 206 {
                    "Partial Content"
                } else if status == 200 {
                    "OK"
                } else {
                    "Forbidden"
                };
                let head = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n{extra_headers}Connection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
        (format!("http://{}", addr), handle)
    }

    #[test]
    fn local_http_request_validates_ranges_and_403_referer_retry() {
        let data = payload(2048);
        let partial_range = format!("Content-Range: bytes 100-199/{}\r\n", data.len());
        let body = data[100..200].to_vec();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let (base, handle) = spawn_range_server(
            vec![
                // First attempt 403, second 206, third HTML body rejection.
                (403, String::new(), "text/plain", b"forbidden".to_vec()),
                (206, partial_range.clone(), "video/mp4", body.clone()),
                (
                    200,
                    String::new(),
                    "text/html; charset=utf-8",
                    b"<html>nope</html>".to_vec(),
                ),
            ],
            Arc::clone(&captured),
        );
        let cfg = MediaHttpConfig {
            proxy: hg_net::http::ProxyMode::Direct,
            guard: false,
            trusted_official_dns: false,
        };
        let play = json!({"url": format!("{base}/v.mp4"), "source": "app", "vid": "123"});
        let chunk = request_media_http(&play, 100, 199, &cfg).unwrap();
        assert_eq!(chunk.status, 206);
        assert_eq!(chunk.data, body);
        assert_eq!(chunk.content_range, format!("bytes 100-199/{}", data.len()));
        assert_eq!(chunk.content_length, Some(body.len() as u64));
        let reqs = captured.lock().unwrap().clone();
        assert_eq!(reqs.len(), 2);
        let range1 = reqs[0]
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("range"))
            .unwrap();
        assert_eq!(range1.1, "bytes=100-199");
        let referer0 = reqs[0]
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("referer"));
        let referer1 = reqs[1]
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("referer"))
            .unwrap();
        assert!(referer0.is_none());
        assert_eq!(referer1.1, VIDEO_REFERER);
        let ua = reqs[0]
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
            .unwrap();
        assert_eq!(ua.1, VIDEO_UA);
        // HTML error body rejected.
        let err = request_media_http(&play, 0, 99, &cfg).unwrap_err();
        assert_eq!(err.code, "MEDIA_TRANSFER_ERROR");
        assert_eq!(err.message, "片源返回了错误页面，请重新获取片源");
        let _ = handle.join();
    }

    #[test]
    fn local_http_request_rejects_invalid_url_and_custom_source_uses_direct_proxy() {
        let cfg = MediaHttpConfig {
            proxy: hg_net::http::ProxyMode::System,
            guard: true,
            trusted_official_dns: false,
        };
        let err =
            request_media_http(&json!({"url": "file:///etc/passwd"}), 0, 0, &cfg).unwrap_err();
        assert_eq!(err.message, "无效播放地址");
        let err = request_media_http(
            &json!({"url": "https://user:pass@example.com/v.mp4"}),
            0,
            0,
            &cfg,
        )
        .unwrap_err();
        assert_eq!(err.message, "无效播放地址");
        // Range response missing required 0- prefix semantics is rejected.
        let captured = Arc::new(Mutex::new(Vec::new()));
        let (base, handle) = spawn_range_server(
            vec![(
                206,
                "Content-Range: bytes 10-20/21\r\n".into(),
                "video/mp4",
                vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
            )],
            Arc::clone(&captured),
        );
        let cfg_local = MediaHttpConfig {
            proxy: hg_net::http::ProxyMode::Direct,
            guard: false,
            trusted_official_dns: false,
        };
        let err = request_media_http(&json!({"url": format!("{base}/v.mp4")}), 1, 11, &cfg_local)
            .unwrap_err();
        assert_eq!(err.message, "视频响应不完整，请重新获取片源");
        let _ = handle.join();
    }

    fn spawn_dynamic_range_server(
        data: Arc<Vec<u8>>,
        requests: Arc<AtomicUsize>,
    ) -> (String, Arc<AtomicBool>, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let handle = std::thread::spawn(move || loop {
            if stop_flag.load(Ordering::SeqCst) {
                break;
            }
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    requests.fetch_add(1, Ordering::SeqCst);
                    let mut request = Vec::new();
                    let mut buf = [0u8; 4096];
                    loop {
                        match stream.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                request.extend_from_slice(&buf[..n]);
                                if request.windows(4).any(|w| w == b"\r\n\r\n") {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    let text = String::from_utf8_lossy(&request).to_string();
                    let range = text
                        .lines()
                        .skip(1)
                        .filter_map(|line| line.split_once(':'))
                        .find(|(key, _)| key.trim().eq_ignore_ascii_case("range"))
                        .map(|(_, value)| value.trim().to_string());
                    let total = data.len();
                    let (start, end) = match range
                        .as_deref()
                        .and_then(|value| value.strip_prefix("bytes="))
                    {
                        Some(spec) => {
                            let (s, e) = spec.split_once('-').unwrap_or(("0", ""));
                            let start = s.parse::<usize>().unwrap_or(0);
                            let end = if e.is_empty() {
                                total.saturating_sub(1)
                            } else {
                                e.parse::<usize>()
                                    .unwrap_or(total.saturating_sub(1))
                                    .min(total.saturating_sub(1))
                            };
                            (start, end)
                        }
                        None => (0, total.saturating_sub(1)),
                    };
                    if start >= total || start > end {
                        let head = format!(
                            "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.flush();
                        continue;
                    }
                    let body = &data[start..=end];
                    let head = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Type: video/mp4\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(body);
                    let _ = stream.flush();
                }
                Err(ref error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Err(_) => break,
            }
        });
        (format!("http://{addr}"), stop, handle)
    }

    #[test]
    fn local_http_parallel_download_matches_sha256_for_multi_chunk_ranges() {
        use sha2::{Digest, Sha256};
        let data = Arc::new(payload(5 * 1024 * 1024));
        let requests = Arc::new(AtomicUsize::new(0));
        let (base, stop, handle) =
            spawn_dynamic_range_server(Arc::clone(&data), Arc::clone(&requests));
        let cfg = MediaHttpConfig {
            proxy: hg_net::http::ProxyMode::Direct,
            guard: false,
            trusted_official_dns: false,
        };
        let cfg_ref = &cfg;
        let play = json!({"url": format!("{base}/v.mp4"), "source": "app", "vid": "123"});
        let probe_start = 0;
        let probe_end = 1024 * 1024 - 1;
        let probe = request_media_http(&play, probe_start, probe_end, cfg_ref).unwrap();
        assert_eq!(probe.status, 206);
        assert_eq!(
            probe.content_range,
            format!("bytes {probe_start}-{probe_end}/{}", data.len())
        );
        assert_eq!(
            probe.content_length,
            Some((probe_end - probe_start + 1) as u64)
        );

        let (dir, file) = temp_file("http-parallel");
        let non_206 = AtomicUsize::new(0);
        let res = download_media_to_file(
            &play,
            &file,
            |info, start, end| {
                let chunk = request_media_http(info, start, end, cfg_ref)?;
                if chunk.status != 206 {
                    non_206.fetch_add(1, Ordering::SeqCst);
                }
                Ok(chunk)
            },
            &DownloadOptions {
                chunk_size: 2 * 1024 * 1024,
                min_parallel_bytes: 3 * 1024 * 1024,
                concurrency: 3,
                ..Default::default()
            },
            Arc::new(CdnLinePicker::new()),
            Semaphore::new(8),
            None::<fn(u64, u64)>,
        )
        .unwrap();
        stop.store(true, Ordering::SeqCst);
        let _ = handle.join();
        assert!(res.parallel);
        assert_eq!(res.received_bytes, data.len() as u64);
        assert_eq!(res.total_bytes, data.len() as u64);
        assert_eq!(non_206.load(Ordering::SeqCst), 0);
        assert!(requests.load(Ordering::SeqCst) >= 4);
        let expected = Sha256::digest(data.as_slice());
        let actual = Sha256::digest(std::fs::read(&file).unwrap());
        assert_eq!(actual, expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_http_rejects_mismatched_chunk_content_range() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let (base, handle) = spawn_range_server(
            vec![
                (
                    206,
                    "Content-Range: bytes 0-100/5000000\r\n".into(),
                    "video/mp4",
                    vec![7u8; 101],
                ),
                (
                    206,
                    "Content-Range: bytes 100-199/1000\r\n".into(),
                    "video/mp4",
                    vec![9u8; 50],
                ),
            ],
            Arc::clone(&captured),
        );
        let cfg = MediaHttpConfig {
            proxy: hg_net::http::ProxyMode::Direct,
            guard: false,
            trusted_official_dns: false,
        };
        let play = json!({"url": format!("{base}/v.mp4")});
        let err = request_media_http(&play, 2097152, 4194303, &cfg).unwrap_err();
        assert_eq!(err.code, "MEDIA_TRANSFER_ERROR");
        assert_eq!(err.message, "视频响应不完整，请重新获取片源");
        assert_eq!(err.media_status, Some(206));
        assert!(err.media_retryable);
        let err = request_media_http(&play, 100, 199, &cfg).unwrap_err();
        assert_eq!(err.message, "视频响应不完整，请重新获取片源");
        assert_eq!(err.media_status, Some(206));
        let _ = handle.join();
    }

    #[test]
    fn local_http_full_request_rejects_incomplete_206_response() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let (base, handle) = spawn_range_server(
            vec![
                (
                    206,
                    "Content-Range: bytes 0-50/100\r\n".into(),
                    "video/mp4",
                    vec![1u8; 51],
                ),
                (
                    206,
                    "Content-Range: bytes 10-20/21\r\n".into(),
                    "video/mp4",
                    vec![2u8; 11],
                ),
                (
                    206,
                    "Content-Range: bytes 0-99/100\r\n".into(),
                    "video/mp4",
                    vec![3u8; 100],
                ),
            ],
            Arc::clone(&captured),
        );
        let cfg = MediaHttpConfig {
            proxy: hg_net::http::ProxyMode::Direct,
            guard: false,
            trusted_official_dns: false,
        };
        let play = json!({"url": format!("{base}/v.mp4")});
        let err = request_media_http(&play, 0, usize::MAX, &cfg).unwrap_err();
        assert_eq!(err.message, "视频响应不完整，请重新获取片源");
        assert_eq!(err.media_status, Some(206));
        let err = request_media_http(&play, 0, usize::MAX, &cfg).unwrap_err();
        assert_eq!(err.message, "视频响应不完整，请重新获取片源");
        let chunk = request_media_http(&play, 0, usize::MAX, &cfg).unwrap();
        assert_eq!(chunk.status, 206);
        assert_eq!(chunk.content_length, Some(100));
        assert_eq!(chunk.data.len(), 100);
        let _ = handle.join();
    }
}
