//! Single-slot priority queue for compatibility transcoding (`compat-queue.js`).

#[derive(Clone)]
enum QueuePriority {
    Static(i64),
    Dynamic(std::sync::Arc<dyn Fn() -> i64 + Send + Sync>),
}

impl QueuePriority {
    fn value(&self) -> i64 {
        match self {
            QueuePriority::Static(v) => *v,
            QueuePriority::Dynamic(f) => f(),
        }
    }
}

#[derive(Clone)]
struct QueueEntry {
    id: usize,
    priority: QueuePriority,
}

pub struct CompatQueue {
    waiting: Vec<QueueEntry>,
    running: Option<usize>,
    next_id: usize,
}

impl CompatQueue {
    pub fn new() -> Self {
        Self {
            waiting: Vec::new(),
            running: None,
            next_id: 1,
        }
    }

    fn drain(&mut self) {
        if self.running.is_some() || self.waiting.is_empty() {
            return;
        }
        // Stable max-priority selection (higher priority first, earlier enqueue wins ties).
        let mut best = 0usize;
        let mut best_priority = self.waiting[0].priority.value();
        for i in 1..self.waiting.len() {
            let pri = self.waiting[i].priority.value();
            if pri > best_priority {
                best = i;
                best_priority = pri;
            }
        }
        let next = self.waiting.remove(best);
        self.running = Some(next.id);
    }

    pub fn acquire(&mut self, priority: i64) -> usize {
        self.acquire_with_priority(QueuePriority::Static(priority))
    }

    pub fn acquire_dynamic(
        &mut self,
        get_priority: impl Fn() -> i64 + Send + Sync + 'static,
    ) -> usize {
        self.acquire_with_priority(QueuePriority::Dynamic(std::sync::Arc::new(get_priority)))
    }

    fn acquire_with_priority(&mut self, priority: QueuePriority) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        self.waiting.push(QueueEntry { id, priority });
        self.drain();
        id
    }

    /// Cancels a queued task. Running tasks cannot be cancelled through the queue.
    pub fn cancel_queued(&mut self, id: usize) -> bool {
        self.cancel(id)
    }

    /// Releases a specific running id, returning the next started task id.
    pub fn release_id(&mut self, id: usize) -> Option<usize> {
        if self.running != Some(id) {
            return None;
        }
        self.release()
    }

    /// Cancels a queued (not running) entry. Returns true when removed.
    pub fn cancel(&mut self, id: usize) -> bool {
        if let Some(pos) = self.waiting.iter().position(|e| e.id == id) {
            self.waiting.remove(pos);
            true
        } else {
            false
        }
    }

    /// Releases current running slot and automatically starts the next queued entry.
    pub fn release(&mut self) -> Option<usize> {
        if self.running.take().is_none() {
            return None;
        }
        self.drain();
        self.running
    }

    pub fn current(&self) -> Option<usize> {
        self.running
    }

    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    pub fn pending_count(&self) -> usize {
        self.waiting.len()
    }

    pub fn is_busy(&self) -> bool {
        self.running.is_some() || !self.waiting.is_empty()
    }
}

impl Default for CompatQueue {
    fn default() -> Self {
        Self::new()
    }
}

use crate::quality::playback_quality;
use hg_core::file_identity::{read_file_identity, same_file_object, FileIdentity};
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub const COMPAT_MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;

pub fn compat_series_stem(series_id: &str) -> String {
    let raw = series_id;
    let safe = hg_core::naming::sanitize_folder_name(raw);
    if safe == raw && !safe.is_empty() {
        return safe;
    }
    let hash = Sha256::digest(raw.as_bytes());
    let short: String = hash.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}",
        if safe.is_empty() {
            "series".to_string()
        } else {
            safe
        },
        short
    )
}

fn valid_vid_index(value: &Value) -> Option<i64> {
    let parsed = match value {
        Value::Number(n) => n
            .as_f64()
            .filter(|v| v.is_finite() && v.fract() == 0.0 && *v <= 9007199254740991.0)?
            as i64,
        Value::String(s) => {
            if !Regex::new(r"^[1-9]\d*$").unwrap().is_match(s) {
                return None;
            }
            let v: i64 = s.parse().ok()?;
            if v > 9007199254740991 {
                return None;
            }
            v
        }
        _ => return None,
    };
    if parsed <= 0 {
        None
    } else {
        Some(parsed)
    }
}

pub fn compat_file_name(
    series_id: &str,
    vid_index: &Value,
    quality: &str,
    vid: &str,
) -> Result<String, String> {
    let Some(index) = valid_vid_index(vid_index) else {
        return Err("集数必须是有效正整数".into());
    };
    let quality = playback_quality(Some(quality), if vid.is_empty() { series_id } else { vid })?;
    let stem = compat_series_stem(series_id);
    Ok(format!(
        "{}_{:03}{}.mp4",
        stem,
        index,
        if quality == "auto" {
            String::new()
        } else {
            format!("_{quality}")
        }
    ))
}

pub fn compat_path_for(
    dir: &Path,
    series_id: &str,
    vid_index: &Value,
    quality: &str,
    vid: &str,
) -> Result<PathBuf, String> {
    Ok(dir.join(compat_file_name(series_id, vid_index, quality, vid)?))
}

pub fn compat_source_receipt_path(file: &Path) -> PathBuf {
    PathBuf::from(format!("{}.source.json", file.to_string_lossy()))
}

pub fn compat_source_receipt(payload: &Value, file_path: Option<&Path>) -> Value {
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
        .map(|v| match v {
            Value::Number(n) => n.as_f64().unwrap_or(0.0) as i64,
            Value::String(s) => s.trim().parse::<f64>().map(|f| f as i64).unwrap_or(0),
            Value::Bool(b) => {
                if *b {
                    1
                } else {
                    0
                }
            }
            _ => 0,
        })
        .unwrap_or(0);
    let vid = payload
        .get("vid")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let quality = playback_quality(
        payload.get("quality").and_then(Value::as_str),
        if vid.is_empty() { &series_id } else { &vid },
    )
    .unwrap_or_else(|_| "auto".into());
    let file = file_path
        .filter(|p| p.exists())
        .and_then(|p| read_file_identity(p, false).ok())
        .and_then(|identity| serde_json::to_value(identity).ok());
    json!({
        "version": 1,
        "seriesId": series_id,
        "vidIndex": vid_index,
        "quality": quality,
        "vid": vid,
        "file": file.unwrap_or(Value::Null),
    })
}

fn js_number(value: Option<&Value>) -> f64 {
    match value {
        None | Some(Value::Null) => 0.0,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                0.0
            } else {
                t.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        _ => f64::NAN,
    }
}

pub fn compat_receipt_matches(file: &Path, payload: &Value, file_path: Option<&Path>) -> bool {
    let raw = match std::fs::read_to_string(compat_source_receipt_path(file)) {
        Ok(raw) => raw,
        Err(_) => return false,
    };
    let actual: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let expected = compat_source_receipt(payload, file_path);
    if actual.get("version").and_then(Value::as_i64) != Some(1)
        || actual
            .get("seriesId")
            .map(|v| match v {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            })
            .unwrap_or_default()
            != expected["seriesId"].as_str().unwrap_or("")
        || js_number(actual.get("vidIndex")) != js_number(expected.get("vidIndex"))
        || actual.get("quality").and_then(Value::as_str) != expected["quality"].as_str()
        || actual.get("vid").and_then(Value::as_str).unwrap_or("")
            != expected["vid"].as_str().unwrap_or("")
    {
        return false;
    }
    let expected_file_present = file_path.map(|p| p.exists()).unwrap_or(false);
    if expected_file_present {
        let actual_file: Option<FileIdentity> = actual
            .get("file")
            .and_then(|v| serde_json::from_value(v.clone()).ok());
        let expected_file: Option<FileIdentity> = expected
            .get("file")
            .filter(|v| !v.is_null())
            .and_then(|v| serde_json::from_value(v.clone()).ok());
        same_file_object(actual_file.as_ref(), expected_file.as_ref())
    } else {
        actual.get("file").map(|v| v.is_null()).unwrap_or(true)
    }
}

pub fn write_compat_receipt(
    file: &Path,
    payload: &Value,
    file_path: Option<&Path>,
) -> Result<(), String> {
    use std::io::Write;
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut options = std::fs::OpenOptions::new();
        options.create(true).truncate(true).write(true).mode(0o600);
        let mut handle = options
            .open(compat_source_receipt_path(file))
            .map_err(|e| e.to_string())?;
        handle
            .write_all(
                compat_source_receipt(payload, file_path)
                    .to_string()
                    .as_bytes(),
            )
            .map_err(|e| e.to_string())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(
            compat_source_receipt_path(file),
            compat_source_receipt(payload, file_path).to_string(),
        )
        .map_err(|e| e.to_string())
    }
}

pub fn remove_compat_output(file: &Path) -> Result<(), String> {
    let mut targets = vec![
        file.to_path_buf(),
        PathBuf::from(format!("{}.part", file.to_string_lossy())),
        compat_source_receipt_path(file),
    ];
    targets.dedup();
    for target in targets {
        match std::fs::remove_file(&target) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

pub fn cleanup_compat_dir_leftovers(dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if (name.starts_with(".tmp_") && name.ends_with(".mp4")) || name.ends_with(".mp4.part")
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct CompatCacheStatus {
    pub files: u64,
    pub bytes: u64,
}

impl CompatCacheStatus {
    pub fn to_json(&self, dir: &Path, max_bytes: u64) -> Value {
        json!({"success": true, "dir": dir.to_string_lossy(), "files": self.files, "bytes": self.bytes, "maxBytes": max_bytes})
    }
}

pub fn compat_cache_status(dir: &Path) -> CompatCacheStatus {
    let mut files = 0u64;
    let mut bytes = 0u64;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.ends_with(".mp4") || name.starts_with(".tmp_") {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                bytes += meta.len();
                files += 1;
            }
        }
    }
    CompatCacheStatus { files, bytes }
}

/// Deletes least-recently-accessed compat MP4 files until under the cap.
/// Files in `protected` plus `current_output` are never deleted.
pub fn trim_compat_cache(
    dir: &Path,
    current_output: Option<&Path>,
    protected: &HashSet<PathBuf>,
    max_bytes: u64,
) -> u64 {
    let mut protected_files = protected.clone();
    if let Some(current) = current_output {
        protected_files.insert(current.to_path_buf());
    }
    let mut entries: Vec<(PathBuf, u64, u128)> = Vec::new();
    if let Ok(read) = std::fs::read_dir(dir) {
        for entry in read.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.ends_with(".mp4") || name.starts_with(".tmp_") {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = entry.metadata() else { continue };
            let at = meta
                .accessed()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis())
                .or_else(|| {
                    meta.modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_millis())
                })
                .unwrap_or(0);
            entries.push((path, meta.len(), at));
        }
    }
    let mut total: u64 = entries.iter().map(|(_, s, _)| *s).sum();
    if total <= max_bytes {
        return 0;
    }
    entries.sort_by_key(|(_, _, at)| *at);
    let mut freed = 0u64;
    for (path, size, _) in entries {
        if total <= max_bytes {
            break;
        }
        let key = path.to_string_lossy().to_string();
        if protected_files
            .iter()
            .any(|p| p.to_string_lossy() == key || path == *p)
        {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            let _ = std::fs::remove_file(compat_source_receipt_path(&path));
            total = total.saturating_sub(size);
            freed += size;
        }
    }
    freed
}

pub fn h264_compat_candidates(platform: &str, available: &[String]) -> Vec<String> {
    let base: &[&str] = match platform {
        "darwin" => &["h264_videotoolbox", "libx264"],
        "linux" => &["libx264", "libopenh264"],
        _ => &["libx264"],
    };
    let mut candidates: Vec<String> = base
        .iter()
        .filter(|e| available.iter().any(|a| a == **e))
        .map(|s| s.to_string())
        .collect();
    if !candidates
        .iter()
        .any(|c| c == "libx264" || c == "libopenh264")
    {
        candidates.push("libx264".into());
    }
    candidates
}

pub fn pick_compat_encoder<F>(platform: &str, available: &[String], mut probe_works: F) -> String
where
    F: FnMut(&str) -> bool,
{
    let candidates = h264_compat_candidates(platform, available);
    for encoder in candidates {
        if probe_works(&encoder) {
            return encoder;
        }
    }
    "libx264".into()
}

pub fn compat_encoder_args(
    encoder: &str,
    fast_conversion: bool,
    background_only: bool,
) -> Vec<String> {
    let args: &[&str] = if fast_conversion && encoder != "libx264" {
        match encoder {
            "h264_videotoolbox" => &[
                "-c:v",
                "h264_videotoolbox",
                "-allow_sw",
                "0",
                "-realtime",
                "0",
                "-q:v",
                "68",
                "-profile:v",
                "high",
                "-pix_fmt",
                "yuv420p",
                "-threads:v",
                "2",
            ],
            "h264_nvenc" => &[
                "-c:v",
                "h264_nvenc",
                "-preset",
                "p4",
                "-rc",
                "vbr",
                "-cq",
                "21",
                "-b:v",
                "0",
                "-pix_fmt",
                "yuv420p",
                "-threads:v",
                "2",
            ],
            "h264_amf" => &[
                "-c:v",
                "h264_amf",
                "-quality",
                "speed",
                "-rc",
                "cqp",
                "-qp_i",
                "26",
                "-qp_p",
                "26",
                "-pix_fmt",
                "yuv420p",
                "-threads:v",
                "2",
            ],
            _ => &["-c:v", "libx264", "-preset", "veryfast", "-crf", "23"],
        }
    } else if encoder == "libx264" {
        &[
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "23",
            "-profile:v",
            "high",
            "-level",
            "4.2",
        ]
    } else if encoder == "libopenh264" {
        &["-c:v", "libopenh264", "-b:v", "4M", "-profile:v", "main"]
    } else if encoder == "h264_videotoolbox" {
        &[
            "-c:v",
            "h264_videotoolbox",
            "-b:v",
            "6M",
            "-pix_fmt",
            "yuv420p",
        ]
    } else if encoder == "h264_nvenc" {
        &[
            "-c:v",
            "h264_nvenc",
            "-preset",
            "p4",
            "-cq",
            "23",
            "-b:v",
            "0",
        ]
    } else if encoder == "h264_qsv" {
        &["-c:v", "h264_qsv", "-global_quality", "23"]
    } else if encoder == "h264_amf" {
        &[
            "-c:v", "h264_amf", "-quality", "speed", "-rc", "cqp", "-qp_i", "23", "-qp_p", "23",
        ]
    } else {
        &["-c:v", "libx264", "-preset", "veryfast", "-crf", "23"]
    };
    let mut out: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    if background_only {
        if encoder == "libx264" {
            out.extend(
                ["-threads:v", "2", "-x264-params", "lookahead_threads=1"]
                    .iter()
                    .map(|s| s.to_string()),
            );
        } else if encoder == "libopenh264" {
            out.extend(["-threads:v", "2"].iter().map(|s| s.to_string()));
        }
    }
    out
}

pub fn compat_ffmpeg_args(
    input: &str,
    output: &str,
    encoder: &str,
    fast_conversion: bool,
    background_only: bool,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-y".into(),
        "-hide_banner".into(),
        "-protocol_whitelist".into(),
        "file,pipe".into(),
        "-i".into(),
        input.into(),
    ];
    args.extend(compat_encoder_args(
        encoder,
        fast_conversion,
        background_only,
    ));
    args.extend([
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        "128k".into(),
        "-movflags".into(),
        "+faststart".into(),
        "-progress".into(),
        "pipe:1".into(),
        "-nostats".into(),
        "-f".into(),
        "mp4".into(),
        output.into(),
    ]);
    args
}

pub fn conversion_notice(
    fast_conversion: bool,
    encoder: &str,
    hardware_fallback_reason: Option<&str>,
) -> String {
    if !fast_conversion {
        return String::new();
    }
    if hardware_fallback_reason == Some("unavailable") {
        return "显卡加速不可用，已回退CPU转换".into();
    }
    if hardware_fallback_reason.is_some() {
        return "显卡加速失败，已回退CPU转换".into();
    }
    if !encoder.is_empty() && encoder != "libx264" {
        "正在使用显卡加速转换".into()
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_enforces_single_concurrency_and_foreground_priority() {
        let mut queue = CompatQueue::new();
        let first = queue.acquire(1);
        assert_eq!(queue.current(), Some(first));
        assert!(queue.is_running());
        assert!(queue.is_busy());
        let bg = queue.acquire(1);
        let fg = queue.acquire(2);
        assert_eq!(queue.pending_count(), 2);
        let started = queue.release();
        assert_eq!(started, Some(fg));
        assert_eq!(queue.current(), Some(fg));
        assert_eq!(queue.pending_count(), 1);
        let next = queue.release();
        assert_eq!(next, Some(bg));
        assert_eq!(queue.pending_count(), 0);
        assert_eq!(queue.release(), None);
        assert!(!queue.is_busy());
    }

    #[test]
    fn cancels_queued_task_without_blocking_remaining() {
        let mut queue = CompatQueue::new();
        let first = queue.acquire(2);
        let cancelled = queue.acquire(1);
        let next = queue.acquire(1);
        assert!(queue.cancel(cancelled));
        assert!(!queue.cancel(first));
        assert_eq!(queue.pending_count(), 1);
        assert_eq!(queue.release(), Some(next));
        assert_eq!(queue.release(), None);
        assert!(!queue.is_busy());
    }

    #[test]
    fn compat_cache_file_names_receipts_and_trim() {
        let dir = std::env::temp_dir().join(format!(
            "hg-compat-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(
            compat_series_stem("7412345678901234567"),
            "7412345678901234567"
        );
        assert!(compat_series_stem("a/b:c").contains('-'));
        assert_eq!(
            compat_file_name("123", &json!(3), "auto", "").unwrap(),
            "123_003.mp4"
        );
        assert_eq!(
            compat_file_name("123", &json!("3"), "720p", "1").unwrap(),
            "123_003_720p.mp4"
        );
        assert!(compat_file_name("123", &json!(0), "auto", "").is_err());
        assert!(compat_file_name("123", &json!("01"), "auto", "").is_err());
        assert!(compat_file_name("123", &json!(1), "4k", "").is_err());
        let out = compat_path_for(&dir, "123", &json!(1), "auto", "").unwrap();
        let payload = json!({"seriesId": "123", "vidIndex": 1, "quality": "auto", "vid": "v1"});
        assert!(!compat_receipt_matches(&out, &payload, None));
        std::fs::write(&out, vec![0u8; 200 * 1024]).unwrap();
        write_compat_receipt(&out, &payload, None).unwrap();
        assert!(compat_receipt_matches(&out, &payload, None));
        assert!(!compat_receipt_matches(
            &out,
            &json!({"seriesId": "999", "vidIndex": 1, "quality": "auto", "vid": "v1"}),
            None
        ));
        let src = std::env::temp_dir().join(format!(
            "hg-compat-input-{}-{}.mp4",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&src, b"input").unwrap();
        let payload_with_file =
            json!({"seriesId": "123", "vidIndex": 2, "quality": "auto", "vid": "v2"});
        let out2 = compat_path_for(&dir, "123", &json!(2), "auto", "").unwrap();
        std::fs::write(&out2, vec![1u8; 200 * 1024]).unwrap();
        write_compat_receipt(&out2, &payload_with_file, Some(&src)).unwrap();
        assert!(compat_receipt_matches(
            &out2,
            &payload_with_file,
            Some(&src)
        ));
        std::fs::write(&src, b"different").unwrap();
        assert!(!compat_receipt_matches(
            &out2,
            &payload_with_file,
            Some(&src)
        ));
        remove_compat_output(&out2).unwrap();
        let _ = std::fs::remove_file(&src);
        assert!(!out2.exists());
        assert!(!compat_source_receipt_path(&out2).exists());
        // Cache status excludes temp files and trim respects protected/current.
        std::fs::write(dir.join(".tmp_x.mp4"), vec![0u8; 10]).unwrap();
        let status = compat_cache_status(&dir);
        assert_eq!(status.files, 1);
        let old = dir.join("old.mp4");
        std::fs::write(&old, vec![2u8; 100]).unwrap();
        std::fs::write(compat_source_receipt_path(&old), "{}").unwrap();
        let mut protected = HashSet::new();
        protected.insert(out.clone());
        let freed = trim_compat_cache(&dir, None, &protected, 150 * 1024);
        assert_eq!(freed, 100);
        assert!(out.exists());
        assert!(!old.exists());
        // Leftovers cleanup.
        cleanup_compat_dir_leftovers(&dir);
        assert!(!dir.join(".tmp_x.mp4").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compat_encoder_selection_args_and_notices() {
        let available = vec!["h264_videotoolbox".to_string(), "libx264".to_string()];
        assert_eq!(
            h264_compat_candidates("darwin", &available),
            vec!["h264_videotoolbox", "libx264"]
        );
        assert_eq!(h264_compat_candidates("win32", &available), vec!["libx264"]);
        assert_eq!(
            pick_compat_encoder("darwin", &available, |e| e == "libx264"),
            "libx264"
        );
        let args = compat_ffmpeg_args("/in.mp4", "/out.part", "libx264", false, true);
        assert!(args.windows(2).any(|w| w == ["-threads:v", "2"]));
        assert!(args
            .windows(2)
            .any(|w| w == ["-x264-params", "lookahead_threads=1"]));
        let hw = compat_encoder_args("h264_nvenc", true, false);
        assert!(hw.contains(&"h264_nvenc".to_string()));
        assert_eq!(
            conversion_notice(true, "libx264", Some("unavailable")),
            "显卡加速不可用，已回退CPU转换"
        );
        assert_eq!(
            conversion_notice(true, "h264_nvenc", None),
            "正在使用显卡加速转换"
        );
        assert_eq!(conversion_notice(false, "h264_nvenc", None), "");
    }

    #[test]
    fn dynamic_priority_is_evaluated_when_slot_frees() {
        let mut queue = CompatQueue::new();
        let first = queue.acquire(0);
        let promoted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let p = promoted.clone();
        let bg = queue.acquire_dynamic(move || {
            if p.load(std::sync::atomic::Ordering::SeqCst) {
                5
            } else {
                1
            }
        });
        let fg = queue.acquire_dynamic(|| 3);
        promoted.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(queue.release(), Some(bg));
        assert_eq!(queue.release_id(bg), Some(fg));
        assert_eq!(queue.release_id(first), None);
        assert_eq!(queue.release(), None);
        assert!(!queue.is_busy());
    }
}
