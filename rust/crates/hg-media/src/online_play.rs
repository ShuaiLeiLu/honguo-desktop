//! Online playback session/cache manager and custom stream protocol compatible
//! with the `prepare-online-play` / `promote-online-play` /
//! `release-online-play` / `hongguo-stream://` implementation in `main.js`.

use crate::hls::{rewrite_hls_playlist, source_stream_url};
use crate::local_access::{CorsRequest, MediaAccess};
use crate::quality::{online_cache_key, playback_quality};
use rand::RngCore;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

pub const STREAM_SCHEME: &str = "hongguo-stream";
pub const ONLINE_MAX_BYTES: usize = 300 * 1024 * 1024;
pub const REQUIRES_MP4_REMUX: [&str; 6] = ["hls", "webm", "mov", "flv", "ts", "mkv"];

pub fn needs_mp4_remux(play_info: Option<&Value>) -> bool {
    play_info
        .and_then(|info| info.get("format"))
        .and_then(Value::as_str)
        .map(|format| REQUIRES_MP4_REMUX.contains(&format))
        .unwrap_or(false)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaRange {
    None,
    Invalid,
    Some { start: usize, end: usize },
}

/// Single valid byte range only; malformed or unsatisfiable => Invalid (416).
pub fn media_range(range: Option<&str>, size: usize) -> MediaRange {
    let Some(range) = range else {
        return MediaRange::None;
    };
    let re = Regex::new(r"^bytes=(\d*)-(\d*)$").unwrap();
    let Some(caps) = re.captures(range) else {
        return MediaRange::Invalid;
    };
    let raw_start = &caps[1];
    let raw_end = &caps[2];
    if raw_start.is_empty() && raw_end.is_empty() {
        return MediaRange::Invalid;
    }
    const MAX_SAFE: u128 = 9_007_199_254_740_991;
    let start: usize = if raw_start.is_empty() {
        let Ok(suffix) = raw_end.parse::<u128>() else {
            return MediaRange::Invalid;
        };
        if suffix > MAX_SAFE {
            return MediaRange::Invalid;
        }
        size.saturating_sub(suffix.min(usize::MAX as u128) as usize)
    } else {
        let Ok(value) = raw_start.parse::<u128>() else {
            return MediaRange::Invalid;
        };
        if value > MAX_SAFE || value > usize::MAX as u128 {
            return MediaRange::Invalid;
        }
        value as usize
    };
    let end: usize = if !raw_start.is_empty() && !raw_end.is_empty() {
        let Ok(value) = raw_end.parse::<u128>() else {
            return MediaRange::Invalid;
        };
        if value > MAX_SAFE || value > usize::MAX as u128 {
            return MediaRange::Invalid;
        }
        (value as usize).min(size.saturating_sub(1))
    } else {
        size.saturating_sub(1)
    };
    if start > end || start >= size {
        return MediaRange::Invalid;
    }
    MediaRange::Some { start, end }
}

#[derive(Clone, Debug)]
pub struct MediaHttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub origin: Option<String>,
    pub initiator_origin: Option<String>,
}

impl MediaHttpRequest {
    pub fn new(method: &str, url: &str) -> Self {
        Self {
            method: method.to_string(),
            url: url.to_string(),
            headers: Vec::new(),
            origin: None,
            initiator_origin: None,
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Clone, Debug)]
pub struct MediaHttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

impl MediaHttpResponse {
    pub fn text(status: u16, body: &str) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".into(), "text/plain".into())],
            body: Some(body.as_bytes().to_vec()),
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn set_header(&mut self, name: &str, value: &str) {
        if let Some((_, existing)) = self
            .headers
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
        {
            *existing = value.to_string();
        } else {
            self.headers.push((name.to_string(), value.to_string()));
        }
    }
}

pub fn buffered_media_response(
    method: &str,
    range_header: Option<&str>,
    buffer: &[u8],
) -> MediaHttpResponse {
    let size = buffer.len();
    let range = media_range(range_header, size);
    if range == MediaRange::Invalid {
        return MediaHttpResponse {
            status: 416,
            headers: vec![("Content-Range".into(), format!("bytes */{size}"))],
            body: None,
        };
    }
    let (start, end, partial) = match range {
        MediaRange::Some { start, end } => (start, end, true),
        _ => (0, size.saturating_sub(1), false),
    };
    let mut headers = vec![
        ("Content-Type".into(), "video/mp4".into()),
        ("Accept-Ranges".into(), "bytes".into()),
        (
            "Content-Length".into(),
            (end.saturating_sub(start) + 1).to_string(),
        ),
    ];
    if partial {
        headers.push((
            "Content-Range".into(),
            format!("bytes {start}-{end}/{size}"),
        ));
    }
    let body = if method == "HEAD" {
        None
    } else if size == 0 {
        Some(Vec::new())
    } else {
        Some(buffer[start..=end].to_vec())
    };
    MediaHttpResponse {
        status: if partial { 206 } else { 200 },
        headers,
        body,
    }
}

#[derive(Clone, Debug, Default)]
pub struct DiskInfo {
    pub directory: PathBuf,
    pub readers: usize,
}

#[derive(Clone, Debug, Default)]
pub struct SourceStream {
    pub play_info: Value,
    pub roots: Vec<Value>,
    pub allowed: HashSet<String>,
    pub selected: Option<Value>,
}

#[derive(Clone, Debug)]
pub struct OnlineEntry {
    pub vid: String,
    pub series_id: String,
    pub vid_index: i64,
    pub quality: String,
    pub codec: String,
    pub play_source: String,
    pub size: usize,
    pub last_used: u64,
    pub file_path: Option<PathBuf>,
    pub buffer: Option<Vec<u8>>,
    pub play_info: Option<Value>,
    pub source_stream: Option<SourceStream>,
    pub complete: bool,
    pub disk: Option<DiskInfo>,
    pub media_identity: Option<String>,
}

impl Default for OnlineEntry {
    fn default() -> Self {
        Self {
            vid: String::new(),
            series_id: String::new(),
            vid_index: 0,
            quality: "auto".into(),
            codec: String::new(),
            play_source: String::new(),
            size: 0,
            last_used: 0,
            file_path: None,
            buffer: None,
            play_info: None,
            source_stream: None,
            complete: false,
            disk: None,
            media_identity: None,
        }
    }
}

impl OnlineEntry {
    fn directory(&self) -> Option<&PathBuf> {
        self.disk.as_ref().map(|d| &d.directory)
    }
}

#[derive(Clone, Debug)]
pub struct OnlineSession {
    pub vid: String,
    pub series_id: String,
    pub vid_index: i64,
    pub cache_key: String,
    pub request_id: String,
    pub prefetch: bool,
    pub requests_aborted: usize,
    pub entry: Option<OnlineEntry>,
    pub media_started: bool,
    pub media_identity: Option<String>,
    pub job_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct OnlinePrepareError {
    pub message: String,
    pub code: Option<String>,
    pub sources: Option<Vec<Value>>,
}

impl OnlinePrepareError {
    pub fn message(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: None,
            sources: None,
        }
    }

    pub fn coded(code: &str, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: Some(code.to_string()),
            sources: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct OnlinePrepareContext {
    pub vid: String,
    pub series_id: String,
    pub vid_index: i64,
    pub quality: String,
    pub prefer_h264: bool,
    pub allow_lower_quality: bool,
    pub prefetch: bool,
    pub force: bool,
    pub request_id: String,
    pub cache_key: String,
}

pub trait OnlinePrepareProvider {
    fn check_access(&mut self, _vid: &str) -> Result<(), String> {
        Ok(())
    }

    fn fetch_play_info(
        &mut self,
        _ctx: &OnlinePrepareContext,
    ) -> Result<Option<Value>, OnlinePrepareError> {
        Ok(None)
    }

    fn prepare(
        &mut self,
        ctx: &OnlinePrepareContext,
        checked_play_info: Option<&Value>,
    ) -> Result<OnlineEntry, OnlinePrepareError>;
}

pub struct OnlinePlayManager {
    pub cache: HashMap<String, OnlineEntry>,
    pub sessions: HashMap<String, OnlineSession>,
    pub preparing: HashMap<String, String>,
    pub max_bytes: usize,
    media_access: MediaAccess,
    now_ms: u64,
}

fn random_uuid() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

fn now_system() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl OnlinePlayManager {
    pub fn new(dev_url: Option<&str>, max_bytes: usize) -> Self {
        Self {
            cache: HashMap::new(),
            sessions: HashMap::new(),
            preparing: HashMap::new(),
            max_bytes,
            media_access: MediaAccess::new(dev_url),
            now_ms: now_system(),
        }
    }

    pub fn default_manager() -> Self {
        Self::new(None, ONLINE_MAX_BYTES)
    }

    pub fn set_now_ms(&mut self, now_ms: u64) {
        self.now_ms = now_ms;
    }

    pub fn cache_total(&self) -> usize {
        self.cache.values().map(|e| e.size).sum()
    }

    fn dispose_online_disk(&self, entry: Option<&OnlineEntry>) {
        let Some(entry) = entry else { return };
        let Some(disk) = &entry.disk else { return };
        if disk.readers > 0 {
            return;
        }
        if self
            .cache
            .values()
            .any(|e| e.directory() == Some(&disk.directory))
        {
            return;
        }
        if self
            .sessions
            .values()
            .any(|s| s.entry.as_ref().and_then(|e| e.directory()) == Some(&disk.directory))
        {
            return;
        }
        let _ = fs::remove_dir_all(&disk.directory);
    }

    fn delete_cache_entry(&mut self, key: &str) {
        let removed = self.cache.remove(key);
        self.dispose_online_disk(removed.as_ref());
    }

    pub fn trim_cache(&mut self) {
        while self.cache_total() > self.max_bytes && self.cache.len() > 1 {
            let oldest = self
                .cache
                .iter()
                .min_by_key(|(k, e)| (e.last_used, (*k).clone()))
                .map(|(k, _)| k.clone());
            let Some(oldest) = oldest else { break };
            self.delete_cache_entry(&oldest);
        }
    }

    pub fn release_session(&mut self, stream_id: &str) {
        let Some(session) = self.sessions.remove(stream_id) else {
            return;
        };
        // Mark abort on the removed session is meaningless for callers; collect count in a side map.
        let aborted = session.requests_aborted;
        let _ = aborted;
        self.dispose_online_disk(session.entry.as_ref());
        if let Some(job) = &session.job_id {
            let still_used = self
                .sessions
                .values()
                .any(|s| s.job_id.as_ref() == Some(job));
            if !still_used {
                self.preparing.remove(&session.cache_key);
                if self
                    .preparing
                    .get(&session.vid)
                    .map(|j| j == job)
                    .unwrap_or(false)
                {
                    self.preparing.remove(&session.vid);
                }
            }
        }
    }

    pub fn clear_online_cache(&mut self) {
        let ids: Vec<String> = self.sessions.keys().cloned().collect();
        for id in ids {
            self.release_session(&id);
        }
        let keys: Vec<String> = self.cache.keys().cloned().collect();
        for key in keys {
            self.delete_cache_entry(&key);
        }
        self.preparing.clear();
    }

    /// Releases sessions and cache entries belonging to a series.
    pub fn clear_series_playback_cache(&mut self, series_id: &str) -> (usize, usize) {
        let session_ids: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, s)| s.series_id == series_id)
            .map(|(id, _)| id.clone())
            .collect();
        let mut jobs: HashSet<String> = HashSet::new();
        for (_, session) in self
            .sessions
            .iter()
            .filter(|(_, s)| s.series_id == series_id)
        {
            if let Some(job) = &session.job_id {
                jobs.insert(job.clone());
            }
        }
        let session_count = session_ids.len();
        for id in session_ids {
            self.release_session(&id);
        }
        let remaining_jobs: HashSet<&String> = self
            .sessions
            .values()
            .filter_map(|s| s.job_id.as_ref())
            .collect();
        let stale_jobs: Vec<String> = jobs
            .into_iter()
            .filter(|job| !remaining_jobs.contains(job))
            .collect();
        self.preparing.retain(|_, job| !stale_jobs.contains(job));
        let cache_keys: Vec<String> = self
            .cache
            .iter()
            .filter(|(_, e)| e.series_id == series_id)
            .map(|(k, _)| k.clone())
            .collect();
        let cache_count = cache_keys.len();
        for key in cache_keys {
            self.delete_cache_entry(&key);
        }
        (session_count, cache_count)
    }

    pub fn promote_online_play(&mut self, request_id: &str) -> Value {
        for session in self.sessions.values_mut() {
            if session.request_id == request_id {
                session.prefetch = false;
            }
        }
        json!({"success": true})
    }

    pub fn release_online_play(
        &mut self,
        stream_id: Option<&str>,
        request_id: Option<&str>,
    ) -> Value {
        let matching: Vec<String> = self
            .sessions
            .iter()
            .filter(|(id, session)| {
                stream_id
                    .filter(|s| !s.is_empty())
                    .map(|s| id.as_str() == s)
                    .unwrap_or(false)
                    || request_id
                        .filter(|r| !r.is_empty())
                        .map(|r| session.request_id == r)
                        .unwrap_or(false)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in matching {
            self.release_session(&id);
        }
        json!({"success": true})
    }

    pub fn online_cache_status(&self) -> Value {
        let mut items: Vec<Value> = self
            .cache
            .iter()
            .map(|(key, e)| {
                json!({"vid": key, "size": e.size, "vidIndex": e.vid_index, "seriesId": e.series_id})
            })
            .collect();
        items.sort_by(|a, b| a["vid"].as_str().cmp(&b["vid"].as_str()));
        json!({
            "success": true,
            "count": items.len(),
            "bytes": self.cache_total(),
            "items": items,
        })
    }

    pub fn prepare_online_play<P: OnlinePrepareProvider>(
        &mut self,
        payload: &Value,
        provider: &mut P,
    ) -> Value {
        let result = self.prepare_inner(payload, provider);
        match result {
            Ok(value) => value,
            Err((err, stream_id)) => {
                if let Some(id) = stream_id {
                    self.release_session(&id);
                }
                let mut response = json!({
                    "success": false,
                    "error": err.message,
                });
                if let Some(code) = err.code {
                    response["code"] = json!(code);
                }
                if let Some(sources) = err.sources {
                    let compact: Vec<Value> = sources
                        .into_iter()
                        .map(|s| json!({"source": s.get("source").cloned().unwrap_or(Value::Null), "code": s.get("code").cloned().unwrap_or(Value::Null)}))
                        .collect();
                    response["sources"] = Value::Array(compact);
                }
                response
            }
        }
    }

    fn prepare_inner<P: OnlinePrepareProvider>(
        &mut self,
        payload: &Value,
        provider: &mut P,
    ) -> Result<Value, (OnlinePrepareError, Option<String>)> {
        let vid = payload
            .get("vid")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let Some(source_vid) = vid else {
            return Err((OnlinePrepareError::message("缺少 vid"), None));
        };
        let quality =
            match playback_quality(payload.get("quality").and_then(Value::as_str), &source_vid) {
                Ok(q) => q,
                Err(e) => return Err((OnlinePrepareError::message(e), None)),
            };
        let series_id = payload
            .get("seriesId")
            .map(|v| match v {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            })
            .unwrap_or_default();
        let vid_index = payload
            .get("vidIndex")
            .and_then(|v| match v {
                Value::Number(n) => n.as_i64(),
                Value::String(s) => s.parse().ok(),
                _ => None,
            })
            .unwrap_or(0);
        let request_id = payload
            .get("requestId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let prefetch = payload
            .get("prefetch")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let force = payload
            .get("force")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let allow_lower_quality = payload
            .get("allowLowerQuality")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let prefer_h264 = payload
            .get("preferH264")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let key = online_cache_key(&source_vid, &quality, prefer_h264);
        let stream_id = random_uuid();
        let session = OnlineSession {
            vid: source_vid.clone(),
            series_id: series_id.clone(),
            vid_index,
            cache_key: key.clone(),
            request_id: request_id.clone(),
            prefetch,
            requests_aborted: 0,
            entry: None,
            media_started: false,
            media_identity: None,
            job_id: None,
        };
        self.sessions.insert(stream_id.clone(), session);
        let ctx = OnlinePrepareContext {
            vid: source_vid.clone(),
            series_id: series_id.clone(),
            vid_index,
            quality: quality.clone(),
            prefer_h264,
            allow_lower_quality,
            prefetch,
            force,
            request_id,
            cache_key: key.clone(),
        };
        let fail = |err: OnlinePrepareError| (err, Some(stream_id.clone()));
        if let Err(e) = provider.check_access(&source_vid) {
            return Err(fail(OnlinePrepareError::message(e)));
        }
        let third_party = ["xifan:", "hema:", "reelshort:", "dramabox:", "custom:"]
            .iter()
            .any(|p| source_vid.starts_with(p));
        let checked_play_info = if third_party {
            match provider.fetch_play_info(&ctx) {
                Ok(value) => value,
                Err(e) => return Err(fail(e)),
            }
        } else {
            None
        };
        if let Some(info) = &checked_play_info {
            let url_ok = info
                .get("url")
                .and_then(Value::as_str)
                .map(|s| !s.is_empty())
                .unwrap_or(false);
            if !url_ok {
                let message = info
                    .get("error")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("来源未开放该集");
                return Err(fail(OnlinePrepareError::message(message)));
            }
            if source_vid.starts_with("custom:") && needs_mp4_remux(Some(info)) {
                let mut roots: Vec<Value> = vec![info.clone()];
                if let Some(candidates) = info.get("candidates").and_then(Value::as_array) {
                    roots.extend(candidates.iter().cloned());
                }
                let mut seen: HashSet<String> = HashSet::new();
                let roots: Vec<Value> = roots
                    .into_iter()
                    .filter(|item| {
                        let url = item.get("url").and_then(Value::as_str).unwrap_or("");
                        !url.is_empty() && seen.insert(url.to_string())
                    })
                    .collect();
                let allowed: HashSet<String> = roots
                    .iter()
                    .filter_map(|item| {
                        item.get("url")
                            .and_then(Value::as_str)
                            .map(|s| s.to_string())
                    })
                    .collect();
                let entry = OnlineEntry {
                    vid: source_vid.clone(),
                    series_id,
                    vid_index,
                    quality,
                    source_stream: Some(SourceStream {
                        play_info: info.clone(),
                        roots,
                        allowed,
                        selected: None,
                    }),
                    ..Default::default()
                };
                if let Some(session) = self.sessions.get_mut(&stream_id) {
                    session.entry = Some(entry);
                }
                let format = info.get("format").and_then(Value::as_str).unwrap_or("");
                return Ok(json!({
                    "success": true,
                    "url": source_stream_url(&stream_id, info.get("url").and_then(Value::as_str).unwrap_or("")),
                    "streamId": stream_id,
                    "stream": true,
                    "extension": if format == "hls" { "m3u8" } else { format },
                    "cached": false,
                    "streaming": true,
                    "codec": info.get("codec").and_then(Value::as_str).unwrap_or(""),
                }));
            }
        }
        if force {
            self.delete_cache_entry(&key);
        }
        let cached = self.cache.get(&key).cloned();
        let (entry, was_cached) = if let Some(mut cached_entry) = cached {
            cached_entry.last_used = self.now_ms;
            (cached_entry, true)
        } else {
            let mut prepared = match provider.prepare(&ctx, checked_play_info.as_ref()) {
                Ok(entry) => entry,
                Err(e) => return Err(fail(e)),
            };
            if prepared.vid.is_empty() {
                prepared.vid = source_vid.clone();
            }
            if prepared.series_id.is_empty() {
                prepared.series_id = series_id;
            }
            if prepared.vid_index == 0 {
                prepared.vid_index = vid_index;
            }
            if prepared.quality.is_empty() {
                prepared.quality = quality.clone();
            }
            if prepared.size == 0 {
                if let Some(buffer) = &prepared.buffer {
                    prepared.size = buffer.len();
                } else if let (Some(path), Some(disk)) = (&prepared.file_path, &prepared.disk) {
                    let _ = disk;
                    prepared.size = fs::metadata(path).map(|m| m.len() as usize).unwrap_or(0);
                }
            }
            prepared.last_used = self.now_ms;
            if prepared.complete && prepared.play_source != "web" {
                self.cache.insert(key.clone(), prepared.clone());
                self.trim_cache();
            }
            (prepared, false)
        };
        let Some(session) = self.sessions.get_mut(&stream_id) else {
            return Err((OnlinePrepareError::message("已取消播放"), None));
        };
        session.entry = Some(entry.clone());
        Ok(json!({
            "success": true,
            "url": format!("{STREAM_SCHEME}://play/{stream_id}"),
            "streamId": stream_id,
            "size": entry.size,
            "cached": was_cached,
            "streaming": entry.play_info.is_some(),
            "codec": entry.codec,
            "playSource": entry.play_source,
        }))
    }

    fn cors_headers(&self, request: &MediaHttpRequest) -> Option<Vec<(String, String)>> {
        self.media_access.cors_headers(&CorsRequest {
            origin: request.origin.clone(),
            initiator_origin: request.initiator_origin.clone(),
        })
    }

    fn attach_cors(response: &mut MediaHttpResponse, cors: Vec<(String, String)>) {
        for (k, v) in cors {
            response.set_header(&k, &v);
        }
    }

    fn disk_media_response(
        &mut self,
        request: &MediaHttpRequest,
        entry: &OnlineEntry,
        session_id: &str,
    ) -> MediaHttpResponse {
        let size = entry.size;
        let range = media_range(request.header("range"), size);
        if range == MediaRange::Invalid {
            return MediaHttpResponse {
                status: 416,
                headers: vec![("Content-Range".into(), format!("bytes */{size}"))],
                body: None,
            };
        }
        let (start, end, partial) = match range {
            MediaRange::Some { start, end } => (start, end, true),
            _ => (0, size.saturating_sub(1), false),
        };
        let mut headers = vec![
            ("Content-Type".into(), "video/mp4".into()),
            ("Accept-Ranges".into(), "bytes".into()),
            (
                "Content-Length".into(),
                (end.saturating_sub(start) + 1).to_string(),
            ),
        ];
        if partial {
            headers.push((
                "Content-Range".into(),
                format!("bytes {start}-{end}/{size}"),
            ));
        }
        let mut response = MediaHttpResponse {
            status: if partial { 206 } else { 200 },
            headers,
            body: None,
        };
        if request.method == "HEAD" {
            return response;
        }
        let Some(path) = &entry.file_path else {
            return MediaHttpResponse::text(404, "not found");
        };
        if let Some(session) = self.sessions.get_mut(session_id) {
            if let Some(disk) = session.entry.as_mut().and_then(|e| e.disk.as_mut()) {
                disk.readers += 1;
            }
        }
        let read_result = (|| -> Result<Vec<u8>, std::io::Error> {
            let mut file = fs::File::open(path)?;
            file.seek(SeekFrom::Start(start as u64))?;
            let mut buf = vec![0u8; end.saturating_sub(start) + 1];
            file.read_exact(&mut buf)?;
            Ok(buf)
        })();
        let cleanup_entry = if let Some(session) = self.sessions.get_mut(session_id) {
            if let Some(disk) = session.entry.as_mut().and_then(|e| e.disk.as_mut()) {
                disk.readers = disk.readers.saturating_sub(1);
            }
            session.entry.clone()
        } else {
            None
        };
        self.dispose_online_disk(cleanup_entry.as_ref());
        match read_result {
            Ok(body) => response.body = Some(body),
            Err(_) => return MediaHttpResponse::text(404, "not found"),
        }
        response
    }

    fn source_stream_response<F>(
        &mut self,
        request: &MediaHttpRequest,
        session_id: &str,
        token: &str,
        fetch: &mut F,
    ) -> MediaHttpResponse
    where
        F: FnMut(&str, &str, &HashMap<String, String>) -> Result<UpstreamMedia, String>,
    {
        let session = match self.sessions.get(session_id) {
            Some(s) => s.clone(),
            None => return MediaHttpResponse::text(404, "not ready"),
        };
        let Some(entry) = session.entry.as_ref() else {
            return MediaHttpResponse::text(404, "not ready");
        };
        let Some(source) = entry.source_stream.as_ref() else {
            return MediaHttpResponse::text(404, "not ready");
        };
        let decoded = base64::Engine::decode(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD,
            token.as_bytes(),
        )
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok());
        let Some(remote) = decoded else {
            return MediaHttpResponse::text(400, "invalid source");
        };
        if !source.allowed.contains(&remote) {
            return MediaHttpResponse::text(403, "source not allowed");
        }
        if !matches!(request.method.as_str(), "GET" | "HEAD") {
            return MediaHttpResponse {
                status: 405,
                headers: Vec::new(),
                body: None,
            };
        }
        let root_url = source
            .play_info
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("");
        let root_request = remote == root_url;
        let mut candidates: Vec<Value> = Vec::new();
        if root_request {
            if let Some(selected) = &source.selected {
                candidates.push(selected.clone());
            }
            candidates.extend(source.roots.clone());
        } else {
            let mut single = source
                .selected
                .clone()
                .unwrap_or_else(|| source.play_info.clone());
            if let Some(obj) = single.as_object_mut() {
                obj.insert("url".into(), Value::String(remote.clone()));
            }
            candidates.push(single);
        }
        let mut seen: HashSet<String> = HashSet::new();
        candidates.retain(|item| {
            let url = item.get("url").and_then(Value::as_str).unwrap_or("");
            !url.is_empty() && seen.insert(url.to_string())
        });
        let range = request.header("range").map(|s| s.to_string());
        let mut req_headers = HashMap::new();
        if let Some(range) = &range {
            req_headers.insert("Range".to_string(), range.clone());
        }
        let mut upstream: Option<(Value, UpstreamMedia)> = None;
        for candidate in candidates {
            let candidate_url = candidate
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            match fetch(&candidate_url, &request.method, &req_headers) {
                Ok(resp) if matches!(resp.status, 200 | 206 | 416) => {
                    upstream = Some((candidate, resp));
                    break;
                }
                Ok(_) => {}
                Err(_) => {}
            }
        }
        let Some((selected, upstream)) = upstream else {
            return MediaHttpResponse::text(502, "media unavailable");
        };
        if root_request {
            if let Some(session) = self.sessions.get_mut(session_id) {
                if let Some(stream) = session
                    .entry
                    .as_mut()
                    .and_then(|e| e.source_stream.as_mut())
                {
                    stream.selected = Some(selected.clone());
                }
            }
        }
        let content_type = upstream
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        let final_url = upstream
            .final_url
            .clone()
            .or_else(|| {
                selected
                    .get("url")
                    .and_then(Value::as_str)
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| remote.clone());
        let remote_path = Url::parse(&remote)
            .map(|u| u.path().to_string())
            .unwrap_or_default();
        let final_path = Url::parse(&final_url)
            .map(|u| u.path().to_string())
            .unwrap_or_default();
        let m3u8_re = Regex::new(r"(?i)\.m3u8?$").unwrap();
        let playlist = content_type.to_ascii_lowercase().contains("mpegurl")
            || m3u8_re.is_match(&remote_path)
            || m3u8_re.is_match(&final_path)
            || (root_request && selected.get("format").and_then(Value::as_str) == Some("hls"));
        let mut headers: Vec<(String, String)> = vec![("Cache-Control".into(), "no-store".into())];
        for name in [
            "content-type",
            "content-length",
            "content-range",
            "accept-ranges",
        ] {
            if let Some(value) = upstream
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.clone())
            {
                headers.push((name.to_string(), value));
            }
        }
        if request.method == "HEAD" || upstream.status == 416 {
            return MediaHttpResponse {
                status: upstream.status,
                headers,
                body: None,
            };
        }
        if playlist {
            if upstream.body.len() > 2 * 1024 * 1024 {
                return MediaHttpResponse::text(502, "media unavailable");
            }
            let Ok(text) = String::from_utf8(upstream.body) else {
                return MediaHttpResponse::text(502, "media unavailable");
            };
            if !text.trim_start().starts_with("#EXTM3U") {
                return MediaHttpResponse::text(502, "media unavailable");
            }
            let mut allowed = source.allowed.clone();
            let rewritten = match rewrite_hls_playlist(&text, &final_url, session_id, &mut allowed)
            {
                Ok(v) => v,
                Err(_) => return MediaHttpResponse::text(502, "media unavailable"),
            };
            if let Some(session) = self.sessions.get_mut(session_id) {
                if let Some(stream) = session
                    .entry
                    .as_mut()
                    .and_then(|e| e.source_stream.as_mut())
                {
                    stream.allowed = allowed;
                }
            }
            return MediaHttpResponse {
                status: 200,
                headers: vec![
                    (
                        "Content-Type".into(),
                        "application/vnd.apple.mpegurl".into(),
                    ),
                    ("Cache-Control".into(), "no-store".into()),
                ],
                body: Some(rewritten.into_bytes()),
            };
        }
        MediaHttpResponse {
            status: upstream.status,
            headers,
            body: Some(upstream.body),
        }
    }

    /// Serves a `hongguo-stream://` play or source request with CORS validation.
    pub fn handle_stream_request<F>(
        &mut self,
        request: &MediaHttpRequest,
        mut fetch_source: F,
    ) -> MediaHttpResponse
    where
        F: FnMut(&str, &str, &HashMap<String, String>) -> Result<UpstreamMedia, String>,
    {
        let cors = self.cors_headers(request);
        let Some(cors) = cors else {
            return MediaHttpResponse::text(403, "forbidden origin");
        };
        let mut response = self.handle_stream_inner(request, &mut fetch_source);
        Self::attach_cors(&mut response, cors);
        response
    }

    fn handle_stream_inner<F>(
        &mut self,
        request: &MediaHttpRequest,
        fetch_source: &mut F,
    ) -> MediaHttpResponse
    where
        F: FnMut(&str, &str, &HashMap<String, String>) -> Result<UpstreamMedia, String>,
    {
        let Ok(url) = Url::parse(&request.url) else {
            return MediaHttpResponse::text(404, "not ready");
        };
        if url.scheme() != STREAM_SCHEME {
            return MediaHttpResponse::text(404, "not ready");
        }
        if url.host_str() == Some("source") {
            let trimmed = url.path().trim_start_matches('/');
            let (stream_id, token) = match trimmed.split_once('/') {
                Some((a, b)) => (a, b),
                None => (trimmed, ""),
            };
            if !self.sessions.contains_key(stream_id) {
                return MediaHttpResponse::text(404, "not ready");
            }
            let vid = self
                .sessions
                .get(stream_id)
                .map(|s| s.vid.clone())
                .unwrap_or_default();
            let _ = vid;
            return self.source_stream_response(request, stream_id, token, fetch_source);
        }
        let id = url.path().trim_start_matches('/').to_string();
        if url.host_str() != Some("play") {
            return MediaHttpResponse::text(404, "not ready");
        }
        let Some(session) = self.sessions.get(&id).cloned() else {
            return MediaHttpResponse::text(404, "not ready");
        };
        let Some(entry) = session.entry.clone() else {
            return MediaHttpResponse::text(404, "not ready");
        };
        if !matches!(request.method.as_str(), "GET" | "HEAD") {
            return MediaHttpResponse {
                status: 405,
                headers: Vec::new(),
                body: None,
            };
        }
        if entry.file_path.is_some() {
            return self.disk_media_response(request, &entry, &id);
        }
        if let Some(buffer) = &entry.buffer {
            if session.media_started {
                let identity = entry
                    .play_info
                    .as_ref()
                    .map(media_identity)
                    .or_else(|| entry.media_identity.clone());
                if let (Some(current), Some(expected)) = (identity, session.media_identity.clone())
                {
                    if current != expected {
                        return MediaHttpResponse::text(502, "media changed");
                    }
                }
            }
            if let Some(session) = self.sessions.get_mut(&id) {
                if let Some(entry) = session.entry.as_mut() {
                    entry.last_used = self.now_ms;
                }
            }
            return buffered_media_response(&request.method, request.header("range"), buffer);
        }
        let Some(range) = request.header("range") else {
            return MediaHttpResponse::text(502, "media unavailable");
        };
        if !Regex::new(r"^bytes=(?:\d+-\d*|-\d+)$")
            .unwrap()
            .is_match(range)
        {
            return MediaHttpResponse {
                status: 416,
                headers: Vec::new(),
                body: None,
            };
        }
        MediaHttpResponse::text(502, "media unavailable")
    }
}

#[derive(Clone, Debug)]
pub struct UpstreamMedia {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
    pub final_url: Option<String>,
}

fn media_identity(play_info: &Value) -> String {
    json!([
        play_info.get("url").cloned().unwrap_or(Value::Null),
        play_info.get("contentKey").cloned().unwrap_or(Value::Null),
        play_info.get("spadeA").cloned().unwrap_or(Value::Null),
    ])
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    struct MockProvider {
        prepared: Option<OnlineEntry>,
        info: Option<Value>,
        access: bool,
        fail: Option<OnlinePrepareError>,
    }

    impl OnlinePrepareProvider for MockProvider {
        fn check_access(&mut self, _vid: &str) -> Result<(), String> {
            if self.access {
                Ok(())
            } else {
                Err("来源已停用".into())
            }
        }

        fn fetch_play_info(
            &mut self,
            _ctx: &OnlinePrepareContext,
        ) -> Result<Option<Value>, OnlinePrepareError> {
            Ok(self.info.clone())
        }

        fn prepare(
            &mut self,
            _ctx: &OnlinePrepareContext,
            _checked: Option<&Value>,
        ) -> Result<OnlineEntry, OnlinePrepareError> {
            if let Some(err) = &self.fail {
                return Err(err.clone());
            }
            Ok(self.prepared.clone().unwrap_or_default())
        }
    }

    fn mock_prepared_entry(size: usize) -> OnlineEntry {
        OnlineEntry {
            vid: "100".into(),
            series_id: "200".into(),
            vid_index: 1,
            quality: "auto".into(),
            codec: "h264".into(),
            play_source: "app".into(),
            size,
            buffer: Some(vec![7u8; size]),
            complete: true,
            play_info: Some(
                json!({"url": "https://cdn.example/v.mp4", "contentKey": null, "spadeA": null}),
            ),
            ..Default::default()
        }
    }

    #[test]
    fn media_range_validates_single_ranges() {
        assert_eq!(media_range(None, 10), MediaRange::None);
        assert_eq!(
            media_range(Some("bytes=2-4"), 10),
            MediaRange::Some { start: 2, end: 4 }
        );
        assert_eq!(
            media_range(Some("bytes=-3"), 10),
            MediaRange::Some { start: 7, end: 9 }
        );
        assert_eq!(
            media_range(Some("bytes=3-99"), 10),
            MediaRange::Some { start: 3, end: 9 }
        );
        for bad in [
            "bytes=-0",
            "bytes=10-",
            "bytes=3-1",
            "bytes=0-1,3-4",
            "garbage",
            "bytes=-",
        ] {
            assert_eq!(media_range(Some(bad), 10), MediaRange::Invalid);
        }
        let resp = buffered_media_response("GET", Some("bytes=2-4"), &[0, 1, 2, 3, 4, 5]);
        assert_eq!(resp.status, 206);
        assert_eq!(resp.header("Content-Range").unwrap(), "bytes 2-4/6");
        assert_eq!(resp.body.unwrap(), vec![2, 3, 4]);
        let bad = buffered_media_response("GET", Some("bytes=9-"), &[1, 2]);
        assert_eq!(bad.status, 416);
        assert_eq!(bad.header("Content-Range").unwrap(), "bytes */2");
        assert!(bad.body.is_none());
        let head = buffered_media_response("HEAD", None, &[1, 2, 3]);
        assert_eq!(head.status, 200);
        assert!(head.body.is_none());
        assert_eq!(head.header("Content-Length").unwrap(), "3");
    }

    #[test]
    fn prepare_caches_session_range_cors_promote_release() {
        let mut manager = OnlinePlayManager::new(Some("http://localhost:5173"), ONLINE_MAX_BYTES);
        manager.set_now_ms(1000);
        let mut provider = MockProvider {
            prepared: Some(mock_prepared_entry(100)),
            info: None,
            access: true,
            fail: None,
        };
        let payload = json!({"vid": "100", "seriesId": "200", "vidIndex": 1, "requestId": "r1", "prefetch": true});
        let first = manager.prepare_online_play(&payload, &mut provider);
        assert_eq!(first["success"], true);
        assert_eq!(first["size"], 100);
        assert_eq!(first["cached"], false);
        assert_eq!(first["streaming"], true);
        let stream_id = first["streamId"].as_str().unwrap().to_string();
        assert!(first["url"]
            .as_str()
            .unwrap()
            .starts_with("hongguo-stream://play/"));
        assert_eq!(manager.online_cache_status()["count"], 1);
        let second = manager.prepare_online_play(&payload, &mut provider);
        assert_eq!(second["cached"], true);
        assert_ne!(second["streamId"], first["streamId"]);
        assert_eq!(manager.cache_total(), 100);
        manager.promote_online_play("r1");
        assert!(!manager.sessions.get(&stream_id).unwrap().prefetch);
        // Range request with allowed origin and CORS headers.
        let mut req = MediaHttpRequest::new("GET", &first["url"].as_str().unwrap().to_string());
        req.origin = Some("http://localhost:5173".into());
        req.headers.push(("Range".into(), "bytes=2-4".into()));
        let resp = manager.handle_stream_request(&req, |_u, _m, _h| Err("no upstream".into()));
        assert_eq!(resp.status, 206);
        assert_eq!(
            resp.header("Access-Control-Allow-Origin").unwrap(),
            "http://localhost:5173"
        );
        assert_eq!(resp.header("Cache-Control").unwrap(), "no-store");
        assert_eq!(resp.body.unwrap(), vec![7, 7, 7]);
        let forbidden = OnlinePlayManager::new(None, ONLINE_MAX_BYTES);
        let _ = forbidden;
        let mut bad_origin =
            MediaHttpRequest::new("GET", &first["url"].as_str().unwrap().to_string());
        bad_origin.origin = Some("https://evil.test".into());
        assert_eq!(
            manager
                .handle_stream_request(&bad_origin, |_u, _m, _h| Err("".into()))
                .status,
            403
        );
        // HEAD and invalid range.
        let mut head = MediaHttpRequest::new("HEAD", &first["url"].as_str().unwrap().to_string());
        head.origin = Some("null".into());
        let hr = manager.handle_stream_request(&head, |_u, _m, _h| Err("".into()));
        assert_eq!(hr.status, 200);
        assert!(hr.body.is_none());
        let mut method = MediaHttpRequest::new("POST", &first["url"].as_str().unwrap().to_string());
        method.origin = Some("null".into());
        assert_eq!(
            manager
                .handle_stream_request(&method, |_u, _m, _h| Err("".into()))
                .status,
            405
        );
        // Release removes session; cache stays; clearing removes cache and disk.
        manager.release_online_play(None, Some("r1"));
        assert!(manager.sessions.is_empty());
        assert_eq!(manager.cache.len(), 1);
        manager.clear_online_cache();
        assert!(manager.cache.is_empty());
        assert_eq!(manager.online_cache_status()["count"], 0);
    }

    #[test]
    fn prepare_errors_release_session_and_validate_payload() {
        let mut manager = OnlinePlayManager::default_manager();
        let mut provider = MockProvider {
            prepared: None,
            info: None,
            access: true,
            fail: None,
        };
        let r = manager.prepare_online_play(&json!({}), &mut provider);
        assert_eq!(r["success"], false);
        assert_eq!(r["error"], "缺少 vid");
        let r = manager.prepare_online_play(&json!({"vid": "1", "quality": "4k"}), &mut provider);
        assert!(r["error"].as_str().unwrap().contains("在线播放清晰度无效"));
        let r = manager.prepare_online_play(
            &json!({"vid": "xifan:1:2", "quality": "720p"}),
            &mut provider,
        );
        assert!(r["error"]
            .as_str()
            .unwrap()
            .contains("暂不支持指定在线播放清晰度"));
        let mut denied = MockProvider {
            prepared: None,
            info: None,
            access: false,
            fail: None,
        };
        assert_eq!(
            manager.prepare_online_play(&json!({"vid": "custom:abc:1"}), &mut denied)["error"],
            "来源已停用"
        );
        assert!(manager.sessions.is_empty());
        let mut failing = MockProvider {
            prepared: None,
            info: None,
            access: true,
            fail: Some(OnlinePrepareError {
                message: "来源失败".into(),
                code: Some("SOURCE_UNAVAILABLE".into()),
                sources: Some(vec![
                    json!({"source": "app", "code": "HTTP_429", "detail": "secret"}),
                ]),
            }),
        };
        let r = manager.prepare_online_play(&json!({"vid": "1"}), &mut failing);
        assert_eq!(r["code"], "SOURCE_UNAVAILABLE");
        assert_eq!(r["sources"], json!([{"source": "app", "code": "HTTP_429"}]));
        assert!(manager.sessions.is_empty());
        let mut info_provider = MockProvider {
            prepared: None,
            info: Some(json!({"error": "来源未开放该集"})),
            access: true,
            fail: None,
        };
        assert_eq!(
            manager.prepare_online_play(&json!({"vid": "hema:1"}), &mut info_provider)["error"],
            "来源未开放该集"
        );
    }

    #[test]
    fn cache_trim_evicts_oldest_and_respects_single_entry_budget() {
        let mut manager = OnlinePlayManager::new(None, 150);
        manager.set_now_ms(1000);
        let mut provider = MockProvider {
            prepared: Some(mock_prepared_entry(100)),
            info: None,
            access: true,
            fail: None,
        };
        let first =
            manager.prepare_online_play(&json!({"vid": "101", "seriesId": "s1"}), &mut provider);
        assert_eq!(first["success"], true);
        // Prepare another key/vid so cache has 2 entries then evicts oldest.
        provider.prepared = Some(OnlineEntry {
            vid: "102".into(),
            series_id: "s2".into(),
            size: 100,
            buffer: Some(vec![1; 100]),
            play_source: "app".into(),
            complete: true,
            ..Default::default()
        });
        manager.set_now_ms(2000);
        manager.prepare_online_play(&json!({"vid": "102", "seriesId": "s2"}), &mut provider);
        assert_eq!(manager.cache.len(), 1);
        assert!(manager.cache.contains_key("102"));
        // Clear series removes matching session and cache.
        let sessions_before = manager.sessions.len();
        assert!(sessions_before >= 2);
        let (sess, cached) = manager.clear_series_playback_cache("s2");
        assert_eq!(sess, 1);
        assert_eq!(cached, 1);
        assert!(!manager.cache.contains_key("102"));
    }

    #[test]
    fn stream_source_rewrites_playlist_with_capability_whitelist() {
        let mut manager = OnlinePlayManager::new(None, ONLINE_MAX_BYTES);
        let mut provider = MockProvider {
            prepared: None,
            info: None,
            access: true,
            fail: None,
        };
        // Prepare custom HLS sourceStream directly through payload flow.
        provider.info = Some(
            json!({"url": "https://cdn.example.com/list.m3u8", "format": "hls", "codec": "h264", "candidates": [{"url": "https://cdn.example.com/back.m3u8", "format": "hls"}]}),
        );
        let prepared = manager.prepare_online_play(
            &json!({"vid": "custom:12345678-1234-1234-1234-123456789012:1", "seriesId": "s"}),
            &mut provider,
        );
        assert_eq!(prepared["success"], true);
        assert_eq!(prepared["stream"], true);
        assert_eq!(prepared["extension"], "m3u8");
        let url = prepared["url"].as_str().unwrap().to_string();
        // Root source request returns rewritten playlist.
        let mut request = MediaHttpRequest::new("GET", &url);
        request.origin = Some("null".into());
        let fetch =
            |u: &str, _m: &str, _h: &HashMap<String, String>| -> Result<UpstreamMedia, String> {
                assert!(u.ends_with("list.m3u8"));
                let mut headers = HashMap::new();
                headers.insert(
                    "content-type".into(),
                    "application/vnd.apple.mpegurl".into(),
                );
                Ok(UpstreamMedia {
                    status: 200,
                    headers,
                    body: b"#EXTM3U\n#EXTINF:1,\nseg.ts\n#EXT-X-ENDLIST\n".to_vec(),
                    final_url: None,
                })
            };
        let resp = manager.handle_stream_request(&request, fetch);
        assert_eq!(resp.status, 200);
        assert_eq!(
            resp.header("Content-Type").unwrap(),
            "application/vnd.apple.mpegurl"
        );
        let body = String::from_utf8(resp.body.unwrap()).unwrap();
        assert!(body.contains("hongguo-stream://source/"));
        let stream_id = prepared["streamId"].as_str().unwrap();
        let entry = manager.sessions[stream_id].entry.as_ref().unwrap();
        assert!(entry
            .source_stream
            .as_ref()
            .unwrap()
            .allowed
            .contains("https://cdn.example.com/seg.ts"));
        // Unknown source token rejected.
        let mut bad = MediaHttpRequest::new(
            "GET",
            &format!("{STREAM_SCHEME}://source/{stream_id}/aHR0cHM6Ly9ldmlsLmV4YW1wbGUvc2VnLnRz"),
        );
        bad.origin = Some("null".into());
        assert_eq!(
            manager
                .handle_stream_request(&bad, |_u, _m, _h| Err("".into()))
                .status,
            403
        );
        // Source token resolves segment; invalid token 400.
        let token = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode("https://cdn.example.com/seg.ts");
        let mut seg = MediaHttpRequest::new(
            "GET",
            &format!("{STREAM_SCHEME}://source/{stream_id}/{token}"),
        );
        seg.origin = Some("null".into());
        let seg_resp = manager.handle_stream_request(&seg, |u, _m, _h| {
            assert_eq!(u, "https://cdn.example.com/seg.ts");
            let mut headers = HashMap::new();
            headers.insert("content-type".into(), "video/mp2t".into());
            Ok(UpstreamMedia {
                status: 200,
                headers,
                body: b"ts".to_vec(),
                final_url: None,
            })
        });
        assert_eq!(seg_resp.status, 200);
        assert_eq!(seg_resp.body.unwrap(), b"ts");
        let mut invalid =
            MediaHttpRequest::new("GET", &format!("{STREAM_SCHEME}://source/{stream_id}/%%%"));
        invalid.origin = Some("null".into());
        assert_eq!(
            manager
                .handle_stream_request(&invalid, |_u, _m, _h| Err("".into()))
                .status,
            400
        );
    }
}
