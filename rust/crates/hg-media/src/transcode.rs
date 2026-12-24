//! Download codec unification, ByteVC2 conversion and hardware encoder probing
//! compatible with `download-codec.js`, `bytevc2.js` and `hardware-encoder.js`.

use crate::ffmpeg::{local_media_env, ProcessRunner, StdProcessRunner};
use crate::hardware::{
    hardware_encoder_args, hardware_encoder_input_args, hardware_encoder_label,
    is_hardware_encoder_failure, is_hardware_encoder_name, is_terminal_transcode_diagnostic,
    parse_available_encoders, parse_progress_seconds, platform_h264_candidates,
    stdout_reports_encoded_frames, validate_probe_input,
};
use regex::Regex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

pub const MAX_CONCURRENT_TRANSCODES_MIN: usize = 1;
pub const MAX_CONCURRENT_TRANSCODES_MAX: usize = 8;
pub const DEFAULT_MAX_CONCURRENT_TRANSCODES: usize = 1;
pub const NO_HEVC_ENCODER_MESSAGE: &str =
    "当前内置转码组件不含 HEVC（H.265）编码器，无法将非 HEVC 片源转为 HEVC；请在设置或下载管理中切换为「统一 H.264」或关闭「编码统一」";

#[derive(Clone, Debug, Default)]
pub struct RunResult {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Clone, Debug)]
pub struct TranscodeError {
    pub code: String,
    pub message: String,
    pub hardware_encoder_failed: bool,
}

impl TranscodeError {
    pub fn new(code: &str, message: &str) -> Self {
        Self {
            code: code.to_string(),
            message: message.to_string(),
            hardware_encoder_failed: false,
        }
    }

    pub fn with_hardware(mut self, failed: bool) -> Self {
        self.hardware_encoder_failed = failed;
        self
    }
}

#[derive(Clone)]
struct TranscodeWaiter {
    token: u64,
    priority: i32,
    exclusive_key: Option<String>,
}

struct TranscodeSemaphoreState {
    active: usize,
    limit: usize,
    next_token: u64,
    waiting: Vec<TranscodeWaiter>,
    active_by_key: HashMap<String, usize>,
}

fn transcode_semaphore() -> &'static (Mutex<TranscodeSemaphoreState>, Condvar) {
    static SEMAPHORE: OnceLock<(Mutex<TranscodeSemaphoreState>, Condvar)> = OnceLock::new();
    SEMAPHORE.get_or_init(|| {
        (
            Mutex::new(TranscodeSemaphoreState {
                active: 0,
                limit: DEFAULT_MAX_CONCURRENT_TRANSCODES,
                next_token: 1,
                waiting: Vec::new(),
                active_by_key: HashMap::new(),
            }),
            Condvar::new(),
        )
    })
}

pub fn normalize_max_concurrent_transcodes(value: Option<i64>) -> usize {
    match value {
        Some(v)
            if v >= MAX_CONCURRENT_TRANSCODES_MIN as i64
                && v <= MAX_CONCURRENT_TRANSCODES_MAX as i64 =>
        {
            v as usize
        }
        _ => DEFAULT_MAX_CONCURRENT_TRANSCODES,
    }
}

pub fn get_max_concurrent_transcodes() -> usize {
    let (lock, _) = transcode_semaphore();
    lock.lock().unwrap_or_else(|p| p.into_inner()).limit
}

pub fn get_active_transcode_count() -> usize {
    let (lock, _) = transcode_semaphore();
    lock.lock().unwrap_or_else(|p| p.into_inner()).active
}

/// Updates the dynamic transcode concurrency limit (normalized to 1..=8)
/// and wakes queued waiters so newly available slots start immediately.
pub fn set_max_concurrent_transcodes(value: i64) -> usize {
    let normalized = normalize_max_concurrent_transcodes(Some(value));
    let (lock, cv) = transcode_semaphore();
    let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    guard.limit = normalized;
    cv.notify_all();
    normalized
}

/// True when all transcode slots are in use or another task is already queued.
pub fn transcode_queue_saturated() -> bool {
    is_transcode_busy(None)
}

/// Matches `isTranscodeBusy`: busy when saturated or another task is queued;
/// an exclusive key also reports busy when one slot for that key is active.
pub fn is_transcode_busy(exclusive_key: Option<&str>) -> bool {
    let (lock, _) = transcode_semaphore();
    let guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    if guard.active >= guard.limit || !guard.waiting.is_empty() {
        return true;
    }
    if let Some(key) = exclusive_key.filter(|k| !k.is_empty()) {
        if guard.active_by_key.get(key).copied().unwrap_or(0) >= 1 {
            return true;
        }
    }
    false
}

pub struct TranscodeSlotGuard {
    active: bool,
    exclusive_key: Option<String>,
}

impl TranscodeSlotGuard {
    pub fn release(mut self) {
        self.release_inner();
    }

    fn release_inner(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let (lock, cv) = transcode_semaphore();
        let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        guard.active = guard.active.saturating_sub(1);
        if let Some(key) = self.exclusive_key.take() {
            let remain = guard
                .active_by_key
                .get(&key)
                .copied()
                .unwrap_or(1)
                .saturating_sub(1);
            if remain == 0 {
                guard.active_by_key.remove(&key);
            } else {
                guard.active_by_key.insert(key, remain);
            }
        }
        cv.notify_all();
    }
}

impl Drop for TranscodeSlotGuard {
    fn drop(&mut self) {
        self.release_inner();
    }
}

fn best_waiter_index(guard: &TranscodeSemaphoreState) -> Option<usize> {
    let mut best: Option<(usize, i32)> = None;
    for (index, waiter) in guard.waiting.iter().enumerate() {
        if let Some(key) = waiter.exclusive_key.as_deref() {
            if guard.active_by_key.get(key).copied().unwrap_or(0) >= 1 {
                continue;
            }
        }
        match best {
            None => best = Some((index, waiter.priority)),
            Some((_, priority)) if waiter.priority > priority => {
                best = Some((index, waiter.priority));
            }
            _ => {}
        }
    }
    best.map(|(index, _)| index)
}

fn try_grant_waiter(guard: &mut TranscodeSemaphoreState, token: u64) -> bool {
    if guard.active >= guard.limit {
        return false;
    }
    let Some(best_index) = best_waiter_index(guard) else {
        return false;
    };
    if guard.waiting[best_index].token != token {
        return false;
    }
    let waiter = guard.waiting.remove(best_index);
    guard.active += 1;
    if let Some(key) = waiter.exclusive_key {
        *guard.active_by_key.entry(key).or_insert(0) += 1;
    }
    true
}

fn acquire_transcode_slot_cancellable_impl(
    cancelled: &dyn Fn() -> bool,
    exclusive_key: Option<&str>,
    priority: i32,
) -> Result<TranscodeSlotGuard, TranscodeError> {
    let abort_error = || TranscodeError::new("ERR_CANCELED", "已取消下载编码统一转码");
    if cancelled() {
        return Err(abort_error());
    }
    let key = exclusive_key
        .filter(|k| !k.is_empty())
        .map(|k| k.to_string());
    let (lock, cv) = transcode_semaphore();
    let token = {
        let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let token = guard.next_token;
        guard.next_token += 1;
        guard.waiting.push(TranscodeWaiter {
            token,
            priority,
            exclusive_key: key.clone(),
        });
        if try_grant_waiter(&mut guard, token) {
            return Ok(TranscodeSlotGuard {
                active: true,
                exclusive_key: key,
            });
        }
        token
    };
    loop {
        if cancelled() {
            let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(pos) = guard.waiting.iter().position(|w| w.token == token) {
                guard.waiting.remove(pos);
            }
            cv.notify_all();
            return Err(abort_error());
        }
        let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        if try_grant_waiter(&mut guard, token) {
            return Ok(TranscodeSlotGuard {
                active: true,
                exclusive_key: key,
            });
        }
        let (next, _) = cv
            .wait_timeout(guard, Duration::from_millis(25))
            .unwrap_or_else(|p| p.into_inner());
        guard = next;
        if try_grant_waiter(&mut guard, token) {
            return Ok(TranscodeSlotGuard {
                active: true,
                exclusive_key: key,
            });
        }
    }
}

/// Acquires a transcode slot with an exclusive key (e.g. `"bytevc2"`) and
/// scheduler priority; matches `acquireTranscodeSlot` options.
pub fn acquire_transcode_slot_with(
    exclusive_key: Option<&str>,
    priority: i32,
) -> Result<TranscodeSlotGuard, TranscodeError> {
    acquire_transcode_slot_cancellable_impl(&|| false, exclusive_key, priority)
}

pub fn acquire_transcode_slot_cancellable(
    cancel: Option<Arc<AtomicBool>>,
    exclusive_key: Option<&str>,
    priority: i32,
) -> Result<TranscodeSlotGuard, TranscodeError> {
    let cancelled = || {
        cancel
            .as_ref()
            .map(|c| c.load(Ordering::SeqCst))
            .unwrap_or(false)
    };
    acquire_transcode_slot_cancellable_impl(&cancelled, exclusive_key, priority)
}

pub fn acquire_transcode_slot(
    cancel: Option<Arc<AtomicBool>>,
) -> Result<TranscodeSlotGuard, TranscodeError> {
    acquire_transcode_slot_cancellable(cancel, None, 0)
}

/// FIFO queue with a dynamic concurrency limit (1..=8, default 1) for
/// download codec unification.
pub struct TranscodeQueue {
    waiting: VecDeque<usize>,
    running: Vec<usize>,
    next_id: usize,
    max_concurrent: usize,
}

impl TranscodeQueue {
    pub fn new() -> Self {
        Self {
            waiting: VecDeque::new(),
            running: Vec::new(),
            next_id: 1,
            max_concurrent: DEFAULT_MAX_CONCURRENT_TRANSCODES,
        }
    }

    pub fn with_limit(max_concurrent: i64) -> Self {
        let mut queue = Self::new();
        queue.set_max_concurrent(max_concurrent);
        queue
    }

    pub fn set_max_concurrent(&mut self, value: i64) -> usize {
        self.max_concurrent = normalize_max_concurrent_transcodes(Some(value));
        self.drain();
        self.max_concurrent
    }

    pub fn max_concurrent(&self) -> usize {
        self.max_concurrent
    }

    pub fn enqueue(&mut self) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        self.waiting.push_back(id);
        self.drain();
        id
    }

    pub fn try_start(&mut self) -> Option<usize> {
        if self.running.len() < self.max_concurrent && self.waiting.is_empty() {
            let id = self.next_id;
            self.next_id += 1;
            self.running.push(id);
            Some(id)
        } else {
            None
        }
    }

    fn drain(&mut self) {
        while self.running.len() < self.max_concurrent {
            let Some(next) = self.waiting.pop_front() else {
                break;
            };
            self.running.push(next);
        }
    }

    pub fn cancel_queued(&mut self, id: usize) -> bool {
        if let Some(pos) = self.waiting.iter().position(|x| *x == id) {
            self.waiting.remove(pos);
            true
        } else {
            false
        }
    }

    pub fn release(&mut self) -> Option<usize> {
        if self.running.is_empty() && self.waiting.is_empty() {
            return None;
        }
        if !self.running.is_empty() {
            self.running.remove(0);
        }
        self.drain();
        self.running.last().copied()
    }

    pub fn running(&self) -> Option<usize> {
        self.running.first().copied()
    }

    pub fn running_count(&self) -> usize {
        self.running.len()
    }

    pub fn pending_count(&self) -> usize {
        self.waiting.len()
    }

    pub fn is_busy(&self) -> bool {
        !self.running.is_empty() || !self.waiting.is_empty()
    }
}

impl Default for TranscodeQueue {
    fn default() -> Self {
        Self::new()
    }
}

/// HEVC encoder arguments matching `hevcEncoderArgs` in `download-codec.js`,
/// including QSV (Intel Quick Sync) and Media Foundation (Windows) presets.
pub fn hevc_encoder_args(encoder: &str) -> Vec<String> {
    crate::hardware::hevc_encoder_args(encoder)
}

pub fn no_hevc_encoder_error() -> TranscodeError {
    TranscodeError::new("DOWNLOAD_CODEC_UNSUPPORTED", NO_HEVC_ENCODER_MESSAGE)
}

pub fn hevc_encoder_order_for_platform(platform: &str) -> &'static [&'static str] {
    match platform {
        "darwin" => &["hevc_videotoolbox", "libx265"],
        "win32" => &["hevc_nvenc", "hevc_amf", "hevc_qsv", "hevc_mf", "libx265"],
        "linux" => &["hevc_nvenc", "hevc_vaapi", "hevc_qsv", "libx265"],
        _ => &["libx265"],
    }
}

pub const DOWNLOAD_ENCODER_OPTIONS: [&str; 8] = [
    "auto",
    "nvenc",
    "amf",
    "qsv",
    "mf",
    "videotoolbox",
    "vaapi",
    "cpu",
];

/// Matches `normalizeDownloadEncoder`: missing/empty -> `"auto"`, otherwise a
/// case-insensitive option in `DOWNLOAD_ENCODER_OPTIONS`.
pub fn normalize_download_encoder(value: Option<&str>) -> Result<String, String> {
    match value {
        None => Ok("auto".to_string()),
        Some("") => Ok("auto".to_string()),
        Some(raw) => {
            let normalized = raw.trim().to_lowercase();
            if DOWNLOAD_ENCODER_OPTIONS.contains(&normalized.as_str()) {
                Ok(normalized)
            } else {
                Err("下载编码器设置无效，请选择自动、显卡加速或仅 CPU".to_string())
            }
        }
    }
}

fn encoder_list_cache() -> &'static Mutex<HashMap<String, HashSet<String>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, HashSet<String>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn clear_encoder_list_cache() {
    encoder_list_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clear();
}

pub fn list_available_encoders_with<F>(executable: &str, mut runner: F) -> Option<HashSet<String>>
where
    F: FnMut(&str, &[String]) -> Result<RunResult, String>,
{
    if executable.is_empty() {
        return Some(HashSet::new());
    }
    if let Some(cached) = encoder_list_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(executable)
        .cloned()
    {
        return Some(cached);
    }
    let args = vec!["-hide_banner".to_string(), "-encoders".to_string()];
    let available = match runner(executable, &args) {
        Ok(result) if result.code == 0 => parse_available_encoders(&result.stdout)
            .into_iter()
            .collect::<HashSet<String>>(),
        _ => return None,
    };
    encoder_list_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(executable.to_string(), available.clone());
    Some(available)
}

fn host_platform() -> &'static str {
    if cfg!(target_os = "windows") {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

pub fn list_available_encoders(executable: &str) -> Option<HashSet<String>> {
    let platform = host_platform();
    list_available_encoders_with(executable, |exe, args| {
        let env = local_media_env(&std::env::vars().collect(), exe, platform);
        let output = StdProcessRunner.run(exe, args, Some(&env), 4000, None);
        if output.spawn_error.is_some() {
            return Err(output.spawn_error.unwrap_or_default());
        }
        if output.timed_out || output.cancelled {
            return Err("encoder probe failed".into());
        }
        Ok(RunResult {
            code: output.code.unwrap_or(-1),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    })
}

fn available_has_hevc(available: &HashSet<String>, platform: &str) -> bool {
    hevc_encoder_order_for_platform(platform)
        .iter()
        .any(|name| available.contains(*name))
}

pub fn has_hevc_encoder_with<F>(executable: &str, platform: &str, runner: F) -> bool
where
    F: FnMut(&str, &[String]) -> Result<RunResult, String>,
{
    match list_available_encoders_with(executable, runner) {
        Some(available) => available_has_hevc(&available, platform),
        // Probe failed; let the actual transcode attempt decide.
        None => true,
    }
}

pub fn has_hevc_encoder(executable: &str, platform: &str) -> bool {
    match list_available_encoders(executable) {
        Some(available) => available_has_hevc(&available, platform),
        None => true,
    }
}

pub fn resolve_encoders(
    target_codec: &str,
    fast_conversion: bool,
    platform: &str,
    arch: &str,
    hardware_encoder: Option<&str>,
    available: Option<&HashSet<String>>,
) -> Result<Vec<String>, TranscodeError> {
    resolve_encoders_with_preference(
        target_codec,
        fast_conversion,
        platform,
        arch,
        hardware_encoder,
        available,
        None,
    )
}

pub fn resolve_encoders_with_preference(
    target_codec: &str,
    fast_conversion: bool,
    platform: &str,
    arch: &str,
    hardware_encoder: Option<&str>,
    available: Option<&HashSet<String>>,
    download_encoder: Option<&str>,
) -> Result<Vec<String>, TranscodeError> {
    let encoder_pref: Option<String> = match download_encoder {
        Some(value) if !value.is_empty() => Some(
            normalize_download_encoder(Some(value))
                .map_err(|message| TranscodeError::new("INVALID_OPTIONS", &message))?,
        ),
        _ => None,
    };
    if target_codec == "h264" {
        if encoder_pref.as_deref() == Some("cpu") {
            return Ok(vec!["libx264".to_string()]);
        }
        if let Some(pref) = encoder_pref
            .as_deref()
            .filter(|p| *p != "auto" && *p != "cpu")
        {
            let _ = pref;
            return Ok(match hardware_encoder {
                Some(enc) if is_hardware_encoder_name(enc) => {
                    vec![enc.to_string(), "libx264".to_string()]
                }
                _ => vec!["libx264".to_string()],
            });
        }
        let want_hardware = encoder_pref.as_deref() == Some("auto") || fast_conversion;
        if want_hardware {
            return Ok(match hardware_encoder {
                Some(enc) => vec![enc.to_string(), "libx264".to_string()],
                None => vec!["libx264".to_string()],
            });
        }
        let hardware = if platform == "darwin" && arch == "arm64" {
            Some("h264_videotoolbox")
        } else {
            None
        };
        return Ok(match hardware {
            Some(enc) => vec![enc.to_string(), "libx264".to_string()],
            None => vec!["libx264".to_string()],
        });
    }
    if let Some(available) = available {
        let platform_order = hevc_encoder_order_for_platform(platform);
        let supported: Vec<String> = platform_order
            .iter()
            .filter(|name| available.contains(**name))
            .map(|name| name.to_string())
            .collect();
        if supported.is_empty() {
            return Err(no_hevc_encoder_error());
        }
        if encoder_pref.as_deref() == Some("cpu") {
            if !supported.iter().any(|name| name == "libx265") {
                return Err(no_hevc_encoder_error());
            }
            return Ok(vec!["libx265".to_string()]);
        }
        if let Some(pref) = encoder_pref
            .as_deref()
            .filter(|p| *p != "auto" && *p != "cpu")
        {
            let target_hw = format!("hevc_{pref}");
            if let Some(pos) = supported.iter().position(|name| *name == target_hw) {
                let mut ordered = vec![target_hw];
                ordered.extend(
                    supported
                        .into_iter()
                        .enumerate()
                        .filter(|(index, _)| *index != pos)
                        .map(|(_, name)| name),
                );
                return Ok(ordered);
            }
            if supported.iter().any(|name| name == "libx265") {
                return Ok(vec!["libx265".to_string()]);
            }
            return Ok(supported);
        }
        if encoder_pref.is_none()
            && !fast_conversion
            && platform != "darwin"
            && supported.iter().any(|name| name == "libx265")
        {
            let mut ordered = vec!["libx265".to_string()];
            ordered.extend(supported.into_iter().filter(|name| name != "libx265"));
            return Ok(ordered);
        }
        return Ok(supported);
    }
    if encoder_pref.as_deref() == Some("cpu") {
        return Ok(vec!["libx265".to_string()]);
    }
    let mut candidates: Vec<String> = Vec::new();
    if let Some(pref) = encoder_pref
        .as_deref()
        .filter(|p| *p != "auto" && *p != "cpu")
    {
        let target_hw = format!("hevc_{pref}");
        if hevc_encoder_order_for_platform(platform).contains(&target_hw.as_str()) {
            candidates.push(target_hw);
        }
    } else if platform == "darwin"
        && (encoder_pref.as_deref() == Some("auto") || fast_conversion || arch == "arm64")
    {
        candidates.push("hevc_videotoolbox".to_string());
    } else if (encoder_pref.as_deref() == Some("auto") || fast_conversion)
        && matches!(platform, "win32" | "windows")
    {
        candidates.extend(
            crate::hardware::platform_hevc_candidates(platform)
                .iter()
                .map(|s| s.to_string()),
        );
    } else if (encoder_pref.as_deref() == Some("auto") || fast_conversion) && platform == "linux" {
        candidates.extend(
            crate::hardware::platform_hevc_candidates(platform)
                .iter()
                .map(|s| s.to_string()),
        );
    }
    candidates.push("libx265".to_string());
    let mut deduped = Vec::new();
    for name in candidates {
        if !deduped.contains(&name) {
            deduped.push(name);
        }
    }
    Ok(deduped)
}

pub fn resolve_download_encoders(
    target_codec: &str,
    fast_conversion: bool,
    platform: &str,
    arch: &str,
    hardware_encoder: Option<&str>,
) -> Vec<String> {
    resolve_download_encoders_with_preference(
        target_codec,
        fast_conversion,
        platform,
        arch,
        hardware_encoder,
        None,
    )
}

pub fn resolve_download_encoders_with_preference(
    target_codec: &str,
    fast_conversion: bool,
    platform: &str,
    arch: &str,
    hardware_encoder: Option<&str>,
    download_encoder: Option<&str>,
) -> Vec<String> {
    resolve_encoders_with_preference(
        target_codec,
        fast_conversion,
        platform,
        arch,
        hardware_encoder,
        None,
        download_encoder,
    )
    .unwrap_or_else(|_| vec!["libx265".to_string()])
}

fn last_65536(text: &str) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    if chars.len() > 65536 {
        chars = chars[chars.len() - 65536..].to_vec();
    }
    chars.into_iter().collect()
}

fn download_video_args(encoder: &str, target: &str, fast: bool) -> Vec<String> {
    crate::hardware::video_args_for_encoder(
        encoder,
        target,
        fast || is_hardware_encoder_name(encoder),
    )
}

#[derive(Clone, Default)]
#[allow(clippy::type_complexity)]
pub struct DownloadTranscodeOptions {
    pub executable: Option<String>,
    pub input: String,
    pub output: String,
    pub target_codec: String,
    pub duration: f64,
    pub fast_conversion: bool,
    pub platform: String,
    pub arch: String,
    pub hardware_encoder: Option<String>,
    pub download_encoder: Option<String>,
    pub check_output:
        Option<std::sync::Arc<std::sync::Mutex<dyn FnMut(&Path) -> Result<(), String> + Send>>>,
    pub remove_output:
        Option<std::sync::Arc<std::sync::Mutex<dyn FnMut(&Path) -> Result<(), String> + Send>>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DownloadTranscodeResult {
    pub codec: String,
    pub encoder: String,
    pub encoder_label: String,
    pub is_hardware: bool,
    pub requested_specific_gpu: bool,
    pub hardware_fallback_reason: Option<String>,
    pub size: u64,
}

#[allow(clippy::type_complexity)]
pub fn transcode_download_codec_with<F>(
    options: &DownloadTranscodeOptions,
    mut run: F,
    mut on_progress: Option<&mut dyn FnMut(f64)>,
    mut on_phase: Option<&mut dyn FnMut(&str, Option<&str>, Option<&str>)>,
    cancelled: &dyn Fn() -> bool,
) -> Result<DownloadTranscodeResult, TranscodeError>
where
    F: FnMut(&str, &[String]) -> Result<RunResult, String>,
{
    let target = hg_core::download_codec::normalize_download_codec(Some(&options.target_codec))
        .map_err(|e| TranscodeError::new("INVALID_OPTIONS", &e))?;
    if target == "auto" {
        return Err(TranscodeError::new(
            "INVALID_OPTIONS",
            "无需对自动编码执行转码",
        ));
    }
    let abort = || TranscodeError::new("ERR_CANCELED", "已取消下载编码统一转码");
    if cancelled() {
        return Err(abort());
    }
    let Some(executable) = options.executable.as_deref().filter(|e| !e.is_empty()) else {
        return Err(TranscodeError::new(
            "LOCAL_MEDIA_TOOL_ERROR",
            "视频转码工具不可用，请修复安装后重试",
        ));
    };
    if options.input.is_empty() || options.output.is_empty() || options.input == options.output {
        return Err(TranscodeError::new(
            "INVALID_OPTIONS",
            "下载编码统一转码参数无效",
        ));
    }
    let has_explicit_pref = options
        .download_encoder
        .as_deref()
        .map(|value| !value.is_empty())
        .unwrap_or(false);
    let encoder_pref = if has_explicit_pref {
        Some(
            normalize_download_encoder(options.download_encoder.as_deref())
                .map_err(|message| TranscodeError::new("INVALID_OPTIONS", &message))?,
        )
    } else {
        None
    };
    if is_transcode_busy(None) {
        if let Some(cb) = on_phase.as_deref_mut() {
            cb("queued", None, Some(&target));
        }
    }
    let _slot = acquire_transcode_slot_cancellable_impl(&|| cancelled(), None, 0)?;
    if cancelled() {
        return Err(abort());
    }
    let available = if target == "hevc" {
        list_available_encoders_with(executable, |exe, args| run(exe, args))
    } else {
        None
    };
    let encoders = resolve_encoders_with_preference(
        &target,
        options.fast_conversion,
        &options.platform,
        &options.arch,
        options.hardware_encoder.as_deref(),
        available.as_ref(),
        options.download_encoder.as_deref(),
    )?;
    let software_fallback = encoders.last().cloned().unwrap_or_else(|| {
        if target == "hevc" {
            "libx265".to_string()
        } else {
            "libx264".to_string()
        }
    });
    let requested_hardware = match encoder_pref.as_deref() {
        Some(pref) => pref != "cpu",
        None => options.fast_conversion,
    };
    let requested_specific_gpu = encoder_pref
        .as_deref()
        .map(|pref| pref != "auto" && pref != "cpu")
        .unwrap_or(false);
    let decoder_threads = if requested_hardware { 4 } else { 2 };
    let mut hardware_fallback_reason: Option<String> = if requested_hardware
        && !encoders
            .first()
            .map(|enc| is_hardware_encoder_name(enc))
            .unwrap_or(false)
    {
        Some("unavailable".into())
    } else {
        None
    };
    let label = hg_core::download_codec::download_codec_label(Some(&target)).unwrap_or("H.264");
    let mut last_error: Option<TranscodeError> = None;
    for encoder in &encoders {
        if cancelled() {
            return Err(abort());
        }
        let is_hardware = is_hardware_encoder_name(encoder);
        let encoder_label = hardware_encoder_label(encoder);
        let effective_fallback_reason = if is_hardware {
            None
        } else {
            hardware_fallback_reason.clone()
        };
        if let Some(cb) = on_phase.as_deref_mut() {
            cb("transcoding", Some(encoder.as_str()), Some(&target));
        }
        let video_args = download_video_args(encoder, &target, options.fast_conversion);
        let mut args: Vec<String> = vec![
            "-y".into(),
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-xerror".into(),
            "-protocol_whitelist".into(),
            "file,pipe".into(),
            "-filter_threads".into(),
            "1".into(),
            "-threads:v".into(),
            decoder_threads.to_string(),
        ];
        args.extend(hardware_encoder_input_args(encoder));
        args.extend([
            "-i".into(),
            options.input.clone(),
            "-map".into(),
            "0:v:0".into(),
            "-map".into(),
            "0:a?".into(),
        ]);
        args.extend(video_args);
        args.extend([
            "-c:a".into(),
            "copy".into(),
            "-movflags".into(),
            "+faststart".into(),
            "-progress".into(),
            "pipe:1".into(),
            "-nostats".into(),
            "-f".into(),
            "mp4".into(),
            options.output.clone(),
        ]);
        let result = match run(executable, &args) {
            Ok(result) => result,
            Err(_) => {
                return Err(TranscodeError::new(
                    "LOCAL_MEDIA_TOOL_ERROR",
                    "无法启动视频转码工具，请检查安装与权限后重试",
                ))
            }
        };
        let seconds_list = parse_progress_seconds(&result.stdout);
        let mut seconds = 0.0;
        for value in &seconds_list {
            seconds = *value;
            if let Some(cb) = on_progress.as_deref_mut() {
                cb(*value);
            }
        }
        if cancelled() {
            return Err(abort());
        }
        if result.code != 0 {
            let diagnostics = last_65536(&result.stderr);
            let terminal = is_terminal_transcode_diagnostic(&diagnostics);
            let error = TranscodeError::new(
                "DOWNLOAD_CODEC_TRANSCODE_FAILED",
                &format!("统一编码为 {label} 失败，请重试本集"),
            )
            .with_hardware(encoder.as_str() != software_fallback.as_str() && !terminal);
            if encoder.as_str() != software_fallback.as_str()
                && error.hardware_encoder_failed
                && !cancelled()
            {
                if let Some(check) = options.check_output.as_ref() {
                    if let Ok(mut cb) = check.lock() {
                        let _ = cb(Path::new(&options.output));
                    }
                }
                let _ = std::fs::OpenOptions::new()
                    .write(true)
                    .truncate(true)
                    .open(&options.output);
                if let Some(cb) = on_progress.as_deref_mut() {
                    cb(0.0);
                }
                hardware_fallback_reason = Some("encoder-failed".into());
                last_error = Some(error);
                continue;
            }
            return Err(error);
        }
        if let Some(check) = options.check_output.as_ref() {
            if let Ok(mut cb) = check.lock() {
                if let Err(message) = cb(Path::new(&options.output)) {
                    return Err(TranscodeError::new("OUTPUT_CHECK_FAILED", &message));
                }
            }
        }
        let size = std::fs::metadata(&options.output)
            .map(|m| m.len())
            .unwrap_or(0);
        let incomplete = size == 0
            || (options.duration > 1.0
                && seconds > 0.0
                && seconds < options.duration - (1.0f64).max(options.duration * 0.02));
        if incomplete {
            return Err(TranscodeError::new(
                "INVALID_RESPONSE",
                &format!("统一编码为 {label} 结果不完整，请重试本集"),
            ));
        }
        return Ok(DownloadTranscodeResult {
            codec: target,
            encoder: encoder.clone(),
            encoder_label,
            is_hardware,
            requested_specific_gpu,
            hardware_fallback_reason: if is_hardware {
                None
            } else {
                effective_fallback_reason
            },
            size,
        });
    }
    Err(last_error.unwrap_or_else(|| {
        TranscodeError::new(
            "DOWNLOAD_CODEC_TRANSCODE_FAILED",
            &format!("统一编码为 {label} 失败，请重试本集"),
        )
    }))
}

#[derive(Clone, Debug, Default)]
pub struct Bytevc2ConvertOptions {
    pub executable: Option<String>,
    pub input: String,
    pub output: String,
    pub content_key: Option<String>,
    pub duration: f64,
    pub max_bytes: Option<f64>,
    pub fast_conversion: bool,
    pub platform: String,
    pub arch: String,
    pub hardware_encoder: Option<String>,
    pub download_encoder: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bytevc2ConvertResult {
    pub codec: String,
    pub size: u64,
    pub encoder: String,
    pub encoder_label: String,
    pub is_hardware: bool,
    pub fast_conversion: bool,
    pub decoder_threads: usize,
    pub hardware_fallback_reason: Option<String>,
}

#[allow(clippy::type_complexity)]
pub fn convert_bytevc2_with<F>(
    options: &Bytevc2ConvertOptions,
    mut run: F,
    mut on_progress: Option<&mut dyn FnMut(f64)>,
    mut on_phase: Option<&mut dyn FnMut(&str, Option<&str>, Option<&str>)>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Bytevc2ConvertResult, TranscodeError>
where
    F: FnMut(&str, &[String]) -> Result<RunResult, String>,
{
    let abort = || TranscodeError::new("ERR_CANCELED", "已取消 ByteVC2 转码");
    if cancelled() {
        return Err(abort());
    }
    let Some(executable) = options.executable.as_deref().filter(|e| !e.is_empty()) else {
        return Err(TranscodeError::new(
            "LOCAL_MEDIA_TOOL_ERROR",
            "未找到内置 ByteVC2 解码组件，请重新下载完整版本后重试",
        ));
    };
    if let Some(key) = options.content_key.as_deref() {
        if let Err(message) = crate::bytevc2::validate_content_key(Some(key)) {
            return Err(TranscodeError::new("INVALID_OPTIONS", &message));
        }
    }
    let max_bytes = options.max_bytes.unwrap_or(f64::INFINITY);
    if !options.duration.is_finite()
        || options.duration <= 0.0
        || max_bytes <= 0.0
        || max_bytes.is_nan()
        || options.input == options.output
    {
        return Err(TranscodeError::new(
            "INVALID_OPTIONS",
            "ByteVC2 视频参数无效",
        ));
    }
    if is_transcode_busy(Some("bytevc2")) {
        if let Some(cb) = on_phase.as_deref_mut() {
            cb("queued", None, Some("h264"));
        }
    }
    let _slot = acquire_transcode_slot_cancellable_impl(
        &|| cancelled(),
        Some(crate::bytevc2::BYTEVC2_EXCLUSIVE_KEY),
        0,
    )?;
    if cancelled() {
        return Err(abort());
    }
    let preference = crate::bytevc2::bytevc2_encoder_preference(
        options.fast_conversion,
        options.download_encoder.as_deref(),
    );
    let force_cpu = preference.force_cpu;
    let preferred_encoders: Option<Vec<String>> = if preference.preferred_encoders.is_empty() {
        None
    } else {
        Some(preference.preferred_encoders.clone())
    };
    let use_hardware_probe = preference.use_hardware_probe;
    let hardware_encoder: Option<&str> = if force_cpu {
        None
    } else if use_hardware_probe {
        options.hardware_encoder.as_deref().filter(|enc| {
            if !is_hardware_encoder_name(enc) {
                return false;
            }
            match preferred_encoders.as_ref() {
                Some(list) => list.iter().any(|name| name == enc),
                None => true,
            }
        })
    } else if options.platform == "darwin" && options.arch == "arm64" {
        Some("h264_videotoolbox")
    } else {
        None
    };
    let encoders: Vec<String> = match hardware_encoder {
        Some(enc) => vec![enc.to_string(), "libx264".to_string()],
        None => vec!["libx264".to_string()],
    };
    let decoder_threads = if use_hardware_probe { 4 } else { 2 };
    let mut hardware_fallback_reason: Option<String> =
        if use_hardware_probe && hardware_encoder.is_none() {
            Some("unavailable".into())
        } else {
            None
        };
    let mut last_error: Option<TranscodeError> = None;
    for encoder in &encoders {
        if cancelled() {
            return Err(abort());
        }
        let is_hardware = is_hardware_encoder_name(encoder);
        let encoder_label = hardware_encoder_label(encoder);
        if let Some(cb) = on_phase.as_deref_mut() {
            cb("transcoding", Some(encoder.as_str()), Some("h264"));
        }
        let video_args = if use_hardware_probe && encoder != "libx264" {
            hardware_encoder_args(encoder)
                .unwrap_or_else(|_| crate::hardware::video_args_for_encoder(encoder, "h264", true))
        } else if encoder == "h264_videotoolbox" {
            [
                "-c:v",
                encoder,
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
            ]
            .iter()
            .map(|s| s.to_string())
            .collect()
        } else {
            [
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-crf",
                "23",
                "-pix_fmt",
                "yuv420p",
                "-threads:v",
                "2",
                "-x264-params",
                "lookahead_threads=1",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect()
        };
        let mut args: Vec<String> = vec![
            "-y".into(),
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-xerror".into(),
            "-protocol_whitelist".into(),
            "file,pipe".into(),
            "-filter_threads".into(),
            "1".into(),
        ];
        args.extend(hardware_encoder_input_args(encoder));
        if let Some(key) = options.content_key.as_deref() {
            args.extend(["-decryption_key".into(), key.into()]);
        }
        args.extend([
            "-i".into(),
            options.input.clone(),
            "-map".into(),
            "0:v:0".into(),
            "-map".into(),
            "0:a?".into(),
        ]);
        args.extend(video_args);
        args.extend([
            "-c:a".into(),
            "copy".into(),
            "-movflags".into(),
            "+faststart".into(),
            "-progress".into(),
            "pipe:1".into(),
            "-nostats".into(),
        ]);
        if max_bytes.is_finite() {
            args.extend(["-fs".into(), format!("{}", max_bytes as i64)]);
        }
        args.extend(["-f".into(), "mp4".into(), options.output.clone()]);
        let result = match run(executable, &args) {
            Ok(result) => result,
            Err(_) => {
                return Err(TranscodeError::new(
                    "LOCAL_MEDIA_TOOL_ERROR",
                    "无法启动内置 ByteVC2 解码组件",
                ))
            }
        };
        let mut seconds = 0.0;
        for value in parse_progress_seconds(&result.stdout) {
            seconds = value;
            if let Some(cb) = on_progress.as_deref_mut() {
                cb(value);
            }
        }
        if cancelled() {
            return Err(abort());
        }
        if result.code != 0 {
            let diagnostics = last_65536(&result.stderr);
            let terminal = is_terminal_transcode_diagnostic(&diagnostics);
            let failed =
                encoder != "libx264" && !terminal && is_hardware_encoder_failure(&diagnostics);
            let error = TranscodeError::new(
                "BYTEVC2_CONVERSION_FAILED",
                "ByteVC2 转码失败，请重新获取片源后重试",
            )
            .with_hardware(failed);
            if encoder != "libx264" && failed && !cancelled() {
                hardware_fallback_reason = Some("encoder-failed".into());
                let _ = std::fs::OpenOptions::new()
                    .write(true)
                    .truncate(true)
                    .open(&options.output);
                if let Some(cb) = on_progress.as_deref_mut() {
                    cb(0.0);
                }
                last_error = Some(error);
                continue;
            }
            return Err(error);
        }
        let size = std::fs::metadata(&options.output)
            .map(|m| m.len())
            .unwrap_or(0);
        if size == 0 || seconds < options.duration - 1.0 {
            return Err(TranscodeError::new(
                "INVALID_RESPONSE",
                "ByteVC2 转码结果不完整，请重试本集",
            ));
        }
        if size as f64 >= max_bytes {
            let error = TranscodeError::new("MEDIA_TOO_LARGE", "本集转码后过大，请下载后播放")
                .with_hardware(encoder != "libx264");
            if encoder != "libx264" && !cancelled() {
                hardware_fallback_reason = Some("output-too-large".into());
                let _ = std::fs::OpenOptions::new()
                    .write(true)
                    .truncate(true)
                    .open(&options.output);
                if let Some(cb) = on_progress.as_deref_mut() {
                    cb(0.0);
                }
                last_error = Some(error);
                continue;
            }
            return Err(error);
        }
        return Ok(Bytevc2ConvertResult {
            codec: "h264".into(),
            size,
            encoder: encoder.clone(),
            encoder_label,
            is_hardware,
            fast_conversion: options.fast_conversion,
            decoder_threads,
            hardware_fallback_reason: if is_hardware {
                None
            } else {
                hardware_fallback_reason
            },
        });
    }
    Err(last_error.unwrap_or_else(|| {
        TranscodeError::new(
            "BYTEVC2_CONVERSION_FAILED",
            "ByteVC2 转码失败，请重新获取片源后重试",
        )
    }))
}

pub fn hardware_probe_args(input_args: &[String], encoder: &str) -> Result<Vec<String>, String> {
    validate_probe_input(input_args).map_err(|code| code.to_string())?;
    let mut args: Vec<String> = [
        "-hide_banner",
        "-nostdin",
        "-v",
        "error",
        "-progress",
        "pipe:1",
        "-nostats",
        "-protocol_whitelist",
        "file,pipe",
        "-threads",
        "2",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    args.extend(hardware_encoder_input_args(encoder));
    args.extend(input_args.iter().cloned());
    args.extend(
        ["-t", "1", "-frames:v", "12", "-map", "0:v:0", "-an"]
            .iter()
            .map(|s| s.to_string()),
    );
    args.extend(hardware_encoder_args(encoder).map_err(|e| e.to_string())?);
    args.extend(["-f", "null", "-"].iter().map(|s| s.to_string()));
    Ok(args)
}

fn probe_input_error_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"Error opening input|Error reading input|Invalid data found|moov atom not found|No such file|Permission denied|No space left|Read-only file system|Disk quota|Input/output error|File too large|Cannot allocate memory|Out of memory|Error while decoding|Error submitting packet|corrupt|decryption")
            .unwrap()
    })
}

fn is_probe_input_error(stderr: &str) -> bool {
    probe_input_error_regex().is_match(stderr)
}

/// Matches `pickHardwareEncoder`, including `preferredEncoders` filtering
/// against the platform's allowed candidate list.
pub fn pick_hardware_encoder_with<F>(
    platform: &str,
    executable: Option<&str>,
    input_args: &[String],
    preferred_encoders: Option<&[String]>,
    mut run: F,
) -> Result<Option<String>, TranscodeError>
where
    F: FnMut(&str, &[String]) -> Result<RunResult, String>,
{
    if validate_probe_input(input_args).is_err() {
        return Err(TranscodeError::new(
            "HARDWARE_PROBE_INPUT_FAILED",
            "硬件编码检测无法读取当前视频，请重新获取片源后重试",
        ));
    }
    let allowed = platform_h264_candidates(platform);
    let candidates: Vec<String> = match preferred_encoders.filter(|list| !list.is_empty()) {
        Some(preferred) => preferred
            .iter()
            .filter(|name| allowed.iter().any(|item| item == name))
            .cloned()
            .collect(),
        None => allowed.iter().map(|name| name.to_string()).collect(),
    };
    if candidates.is_empty() {
        return Ok(None);
    }
    let Some(executable) = executable.filter(|e| !e.is_empty()) else {
        return Ok(None);
    };
    let listed = match run(executable, &["-hide_banner".into(), "-encoders".into()]) {
        Ok(result) if result.code == 0 => result,
        _ => return Ok(None),
    };
    let available: Vec<String> = parse_available_encoders(&listed.stdout);
    for encoder in &candidates {
        if !available.iter().any(|e| e == encoder) {
            continue;
        }
        let args = hardware_probe_args(input_args, encoder)
            .map_err(|e| TranscodeError::new("HARDWARE_PROBE_INPUT_FAILED", &e))?;
        let result = run(executable, &args);
        if let Ok(result) = &result {
            if is_probe_input_error(&result.stderr) {
                return Err(TranscodeError::new(
                    "HARDWARE_PROBE_INPUT_FAILED",
                    "硬件编码检测无法读取当前视频，请重新获取片源后重试",
                ));
            }
            if result.code == 0 && stdout_reports_encoded_frames(&result.stdout) {
                return Ok(Some(encoder.clone()));
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    static SERIAL_TEST: Mutex<()> = Mutex::new(());

    fn serial_guard() -> std::sync::MutexGuard<'static, ()> {
        SERIAL_TEST.lock().unwrap_or_else(|p| p.into_inner())
    }

    #[test]
    fn queue_allows_one_running_task_and_cancels_waiting() {
        let mut queue = TranscodeQueue::new();
        let a = queue.try_start().unwrap();
        assert!(queue.try_start().is_none());
        let b = queue.enqueue();
        let c = queue.enqueue();
        assert!(queue.cancel_queued(b));
        assert_eq!(queue.pending_count(), 1);
        assert_eq!(queue.release(), Some(c));
        assert_eq!(queue.release(), None);
        assert!(!queue.is_busy());
        assert_eq!(queue.running(), None);
        assert_eq!(queue.release(), None);
        let _ = a;
    }

    #[test]
    fn resolves_download_encoders_and_transcodes_with_fallback() {
        let _serial = serial_guard();
        assert_eq!(
            resolve_download_encoders("h264", false, "darwin", "arm64", None),
            vec!["h264_videotoolbox", "libx264"]
        );
        assert_eq!(
            resolve_download_encoders("h264", false, "darwin", "x64", None),
            vec!["libx264"]
        );
        assert_eq!(
            resolve_download_encoders("h264", true, "win32", "x64", Some("h264_nvenc")),
            vec!["h264_nvenc", "libx264"]
        );
        assert_eq!(
            resolve_download_encoders("hevc", true, "linux", "x64", None),
            vec!["hevc_nvenc", "hevc_vaapi", "hevc_qsv", "libx265"]
        );
        assert_eq!(
            resolve_download_encoders("hevc", false, "darwin", "x64", None),
            vec!["libx265"]
        );
        let dir = std::env::temp_dir().join(format!("hg-transcode-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let output = dir.join("out.mp4");
        let mut calls = 0;
        let mut progress = Vec::new();
        let opts = DownloadTranscodeOptions {
            executable: Some("ffmpeg".into()),
            input: "/in.mp4".into(),
            output: output.to_string_lossy().to_string(),
            target_codec: "h264".into(),
            duration: 100.0,
            fast_conversion: true,
            platform: "win32".into(),
            arch: "x64".into(),
            hardware_encoder: Some("h264_nvenc".into()),
            download_encoder: None,
            check_output: None,
            remove_output: None,
        };
        let result = transcode_download_codec_with(
            &opts,
            |_exe, args| {
                calls += 1;
                if args.contains(&"h264_nvenc".to_string()) {
                    return Ok(RunResult {
                        code: 1,
                        stdout: String::new(),
                        stderr: "Unknown encoder h264_nvenc".into(),
                    });
                }
                std::fs::write(&output, vec![0u8; 100]).unwrap();
                Ok(RunResult {
                    code: 0,
                    stdout: "out_time_us=100000000\n".into(),
                    stderr: String::new(),
                })
            },
            Some(&mut |seconds| progress.push(seconds)),
            None,
            &|| false,
        )
        .unwrap();
        assert_eq!(calls, 2);
        assert_eq!(result.encoder, "libx264");
        assert_eq!(result.size, 100);
        assert_eq!(progress, vec![0.0, 100.0]);
        // Incomplete output error.
        let opts2 = DownloadTranscodeOptions {
            executable: Some("ffmpeg".into()),
            input: "/in.mp4".into(),
            output: output.to_string_lossy().to_string(),
            target_codec: "h264".into(),
            duration: 100.0,
            fast_conversion: false,
            platform: "linux".into(),
            arch: "x64".into(),
            hardware_encoder: None,
            download_encoder: None,
            check_output: None,
            remove_output: None,
        };
        let err = transcode_download_codec_with(
            &opts2,
            |_e, _a| {
                Ok(RunResult {
                    code: 0,
                    stdout: "out_time_us=10000000\n".into(),
                    stderr: String::new(),
                })
            },
            None,
            None,
            &|| false,
        )
        .unwrap_err();
        assert!(err.message.contains("结果不完整"));
        let err = transcode_download_codec_with(
            &DownloadTranscodeOptions {
                executable: None,
                ..opts2.clone()
            },
            |_e, _a| Ok(RunResult::default()),
            None,
            None,
            &|| false,
        )
        .unwrap_err();
        assert_eq!(err.code, "LOCAL_MEDIA_TOOL_ERROR");
        let err = transcode_download_codec_with(
            &DownloadTranscodeOptions {
                target_codec: "auto".into(),
                ..opts2.clone()
            },
            |_e, _a| Ok(RunResult::default()),
            None,
            None,
            &|| false,
        )
        .unwrap_err();
        assert!(err.message.contains("无需对自动编码"));
        let err = transcode_download_codec_with(
            &opts2,
            |_e, _a| Ok(RunResult::default()),
            None,
            None,
            &|| true,
        )
        .unwrap_err();
        assert_eq!(err.code, "ERR_CANCELED");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bytevc2_conversion_checks_output_and_falls_back_on_too_large_or_encoder_error() {
        let dir = std::env::temp_dir().join(format!("hg-bytevc2-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let output = dir.join("out.mp4");
        let opts = Bytevc2ConvertOptions {
            executable: Some("librempeg".into()),
            input: "/in.mp4".into(),
            output: output.to_string_lossy().to_string(),
            content_key: Some("a".repeat(32)),
            duration: 60.0,
            max_bytes: Some(1000.0),
            fast_conversion: true,
            platform: "darwin".into(),
            arch: "arm64".into(),
            hardware_encoder: Some("h264_videotoolbox".into()),
            download_encoder: None,
        };
        let mut calls = 0;
        let result = convert_bytevc2_with(
            &opts,
            |_e, args| {
                calls += 1;
                assert!(args.contains(&"-decryption_key".to_string()));
                if calls == 1 {
                    std::fs::write(&output, vec![0u8; 2000]).unwrap();
                    return Ok(RunResult {
                        code: 0,
                        stdout: "out_time_us=61000000\n".into(),
                        stderr: String::new(),
                    });
                }
                std::fs::write(&output, vec![0u8; 500]).unwrap();
                Ok(RunResult {
                    code: 0,
                    stdout: "out_time_us=61000000\n".into(),
                    stderr: String::new(),
                })
            },
            None,
            None,
            &|| false,
        )
        .unwrap();
        assert_eq!(calls, 2);
        assert_eq!(result.encoder, "libx264");
        assert_eq!(
            result.hardware_fallback_reason.as_deref(),
            Some("output-too-large")
        );
        assert_eq!(result.codec, "h264");
        assert_eq!(result.decoder_threads, 4);
        let err = convert_bytevc2_with(
            &Bytevc2ConvertOptions {
                executable: None,
                ..opts.clone()
            },
            |_e, _a| Ok(RunResult::default()),
            None,
            None,
            &|| false,
        )
        .unwrap_err();
        assert_eq!(err.code, "LOCAL_MEDIA_TOOL_ERROR");
        let err = convert_bytevc2_with(
            &Bytevc2ConvertOptions {
                content_key: Some("bad".into()),
                ..opts.clone()
            },
            |_e, _a| Ok(RunResult::default()),
            None,
            None,
            &|| false,
        )
        .unwrap_err();
        assert!(err.message.contains("密钥格式无效"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hardware_encoder_probe_lists_tests_and_maps_input_errors() {
        let args = hardware_probe_args(&["-i".into(), "/tmp/v.mp4".into()], "h264_nvenc").unwrap();
        assert!(args.contains(&"h264_nvenc".to_string()));
        assert!(args.contains(&"-frames:v".to_string()));
        assert!(hardware_probe_args(&["-i".into(), "relative.mp4".into()], "h264_nvenc").is_err());
        let picked = pick_hardware_encoder_with(
            "win32",
            Some("ffmpeg"),
            &["-i".into(), "/tmp/v.mp4".into()],
            None,
            |_e, call_args| {
                if call_args.contains(&"-encoders".to_string()) {
                    return Ok(RunResult {
                        code: 0,
                        stdout: " V..... h264_nvenc NVENC\n V..... libx264\n".into(),
                        stderr: String::new(),
                    });
                }
                Ok(RunResult {
                    code: 0,
                    stdout: "frame=   12\n".into(),
                    stderr: String::new(),
                })
            },
        )
        .unwrap();
        assert_eq!(picked.as_deref(), Some("h264_nvenc"));
        let err = pick_hardware_encoder_with(
            "darwin",
            Some("ffmpeg"),
            &["-i".into(), "/tmp/v.mp4".into()],
            None,
            |_e, call_args| {
                if call_args.contains(&"-encoders".to_string()) {
                    return Ok(RunResult {
                        code: 0,
                        stdout: " V..... h264_videotoolbox\n".into(),
                        stderr: String::new(),
                    });
                }
                Ok(RunResult {
                    code: 1,
                    stdout: String::new(),
                    stderr: "Invalid data found when processing input".into(),
                })
            },
        )
        .unwrap_err();
        assert_eq!(err.code, "HARDWARE_PROBE_INPUT_FAILED");
        assert_eq!(
            pick_hardware_encoder_with(
                "linux",
                Some("ffmpeg"),
                &["-i".into(), "/tmp/v.mp4".into()],
                None,
                |_e, _a| Ok(RunResult {
                    code: 1,
                    stdout: String::new(),
                    stderr: String::new()
                })
            )
            .unwrap(),
            None
        );
    }

    #[test]
    fn queue_supports_dynamic_multi_concurrency_limits() {
        let mut queue = TranscodeQueue::new();
        assert_eq!(queue.max_concurrent(), 1);
        assert_eq!(queue.set_max_concurrent(3), 3);
        let a = queue.try_start().unwrap();
        let b = queue.try_start().unwrap();
        let c = queue.try_start().unwrap();
        assert!(queue.try_start().is_none());
        assert_eq!(queue.running_count(), 3);
        let d = queue.enqueue();
        let e = queue.enqueue();
        assert_eq!(queue.pending_count(), 2);
        assert!(queue.cancel_queued(e));
        assert_eq!(queue.pending_count(), 1);
        // Releasing one running slot promotes the next FIFO waiter.
        let promoted = queue.release();
        assert_eq!(promoted, Some(d));
        assert_eq!(queue.running_count(), 3);
        assert_eq!(queue.pending_count(), 0);
        // Raising the limit while idle keeps capacity; lowering cancels nothing.
        while queue.release().is_some() || queue.running_count() > 0 {
            if queue.running_count() == 0 {
                break;
            }
        }
        assert!(!queue.is_busy());
        assert_eq!(queue.set_max_concurrent(99), 1);
        let _ = (a, b, c);
    }

    #[test]
    fn max_concurrent_transcode_limit_normalizes_and_wakes_waiters() {
        let _serial = serial_guard();
        assert_eq!(normalize_max_concurrent_transcodes(None), 1);
        assert_eq!(normalize_max_concurrent_transcodes(Some(0)), 1);
        assert_eq!(normalize_max_concurrent_transcodes(Some(-3)), 1);
        assert_eq!(normalize_max_concurrent_transcodes(Some(99)), 1);
        assert_eq!(normalize_max_concurrent_transcodes(Some(1)), 1);
        assert_eq!(normalize_max_concurrent_transcodes(Some(4)), 4);
        assert_eq!(normalize_max_concurrent_transcodes(Some(8)), 8);
        assert_eq!(set_max_concurrent_transcodes(2), 2);
        assert_eq!(get_max_concurrent_transcodes(), 2);
        let guard1 = acquire_transcode_slot(None).unwrap();
        let guard2 = acquire_transcode_slot(None).unwrap();
        assert_eq!(get_active_transcode_count(), 2);
        assert!(transcode_queue_saturated());
        let (tx, rx) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            let guard = acquire_transcode_slot(None).unwrap();
            tx.send(()).unwrap();
            guard
        });
        assert!(rx.recv_timeout(Duration::from_millis(80)).is_err());
        // Raising concurrency wakes the waiting slot immediately.
        assert_eq!(set_max_concurrent_transcodes(3), 3);
        rx.recv_timeout(Duration::from_millis(1000)).unwrap();
        assert_eq!(get_active_transcode_count(), 3);
        let guard3 = waiter.join().unwrap();
        guard1.release();
        assert_eq!(get_active_transcode_count(), 2);
        guard2.release();
        guard3.release();
        assert_eq!(get_active_transcode_count(), 0);
        assert_eq!(set_max_concurrent_transcodes(1), 1);

        // Cancelling a queued waiter removes it and returns ERR_CANCELED.
        let holder = acquire_transcode_slot(None).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_for_waiter = cancel.clone();
        let queued =
            std::thread::spawn(
                move || match acquire_transcode_slot(Some(cancel_for_waiter)) {
                    Ok(guard) => {
                        guard.release();
                        None
                    }
                    Err(error) => Some(error),
                },
            );
        std::thread::sleep(Duration::from_millis(40));
        cancel.store(true, Ordering::SeqCst);
        let outcome = queued.join().unwrap();
        assert_eq!(outcome.unwrap().code, "ERR_CANCELED");
        assert_eq!(get_active_transcode_count(), 1);
        holder.release();
        assert_eq!(get_active_transcode_count(), 0);
        let pre_cancelled = Arc::new(AtomicBool::new(true));
        let error = match acquire_transcode_slot(Some(pre_cancelled)) {
            Ok(guard) => {
                guard.release();
                panic!("cancelled slot must fail");
            }
            Err(error) => error,
        };
        assert_eq!(error.code, "ERR_CANCELED");
    }

    #[test]
    fn encoder_probe_parses_lists_hevc_and_caches_by_executable() {
        let _serial = serial_guard();
        assert_eq!(
            hevc_encoder_order_for_platform("darwin"),
            &["hevc_videotoolbox", "libx265"]
        );
        assert_eq!(
            hevc_encoder_order_for_platform("win32"),
            &["hevc_nvenc", "hevc_amf", "hevc_qsv", "hevc_mf", "libx265"]
        );
        assert_eq!(
            hevc_encoder_order_for_platform("linux"),
            &["hevc_nvenc", "hevc_vaapi", "hevc_qsv", "libx265"]
        );
        assert_eq!(hevc_encoder_order_for_platform("freebsd"), &["libx265"]);
        clear_encoder_list_cache();
        let exe = "/tmp/hg-test-probe-cache-1/ffmpeg";
        let mut calls = 0;
        let listing = " V..... libx264 H.264\n V..... hevc_qsv Intel QSV HEVC\n";
        let available = list_available_encoders_with(exe, |e, args| {
            calls += 1;
            assert_eq!(e, exe);
            assert_eq!(args, &["-hide_banner".to_string(), "-encoders".to_string()]);
            Ok(RunResult {
                code: 0,
                stdout: listing.into(),
                stderr: String::new(),
            })
        })
        .unwrap();
        assert_eq!(calls, 1);
        assert!(available.contains("hevc_qsv"));
        assert!(!available.contains("libx265"));
        assert!(!available.contains("hevc_nvenc"));
        let cached = list_available_encoders_with(exe, |_e, _a| -> Result<RunResult, String> {
            panic!("cache should avoid re-probing")
        })
        .unwrap();
        assert_eq!(cached, available);
        assert!(has_hevc_encoder_with(
            exe,
            "win32",
            |_e, _a| -> Result<RunResult, String> { panic!("cached") }
        ));
        assert!(has_hevc_encoder_with(
            exe,
            "linux",
            |_e, _a| -> Result<RunResult, String> { panic!("cached") }
        ));
        assert!(!has_hevc_encoder_with(
            exe,
            "freebsd",
            |_e, _a| -> Result<RunResult, String> { panic!("cached") }
        ));
        assert!(!has_hevc_encoder_with(
            exe,
            "darwin",
            |_e, _a| -> Result<RunResult, String> { panic!("cached") }
        ));

        let missing_exe = "/tmp/hg-test-probe-cache-1/fake-ffmpeg";
        let missing = list_available_encoders_with(missing_exe, |_e, _a| {
            Ok(RunResult {
                code: 0,
                stdout: " V..... libx264 H.264\n".into(),
                stderr: String::new(),
            })
        })
        .unwrap();
        assert!(!missing.contains("libx265"));
        assert!(!has_hevc_encoder_with(missing_exe, "win32", |_e, _a| Ok(
            RunResult::default()
        )));

        // Probe failure returns true so the actual transcode attempt decides.
        let broken_exe = "/tmp/hg-test-probe-cache-1/broken";
        assert!(has_hevc_encoder_with(broken_exe, "win32", |_e, _a| {
            Err("spawn failed".into())
        }));
        assert!(!has_hevc_encoder_with(
            "",
            "win32",
            |_e, _a| -> Result<RunResult, String> { panic!("empty executable has no encoders") }
        ));
        let nonzero_exe = "/tmp/hg-test-probe-cache-1/nonzero";
        assert_eq!(
            list_available_encoders_with(nonzero_exe, |_e, _a| Ok(RunResult {
                code: 1,
                ..Default::default()
            })),
            None
        );
        assert!(has_hevc_encoder_with(nonzero_exe, "linux", |_e, _a| {
            Ok(RunResult {
                code: 1,
                ..Default::default()
            })
        }));
        clear_encoder_list_cache();
    }

    #[test]
    fn resolve_encoders_filters_by_probe_and_reports_missing_hevc() {
        let set = |names: &[&str]| {
            names
                .iter()
                .map(|name| name.to_string())
                .collect::<HashSet<String>>()
        };
        let all_win = set(&["hevc_nvenc", "hevc_amf", "hevc_qsv", "hevc_mf", "libx265"]);
        assert_eq!(
            resolve_encoders("hevc", true, "win32", "x64", None, Some(&all_win)).unwrap(),
            vec!["hevc_nvenc", "hevc_amf", "hevc_qsv", "hevc_mf", "libx265"]
        );
        let qsv_mf = set(&["hevc_qsv", "hevc_mf", "libx265", "libx264"]);
        assert_eq!(
            resolve_encoders("hevc", true, "win32", "x64", None, Some(&qsv_mf)).unwrap(),
            vec!["hevc_qsv", "hevc_mf", "libx265"]
        );
        assert_eq!(
            resolve_encoders("hevc", false, "win32", "x64", None, Some(&qsv_mf)).unwrap(),
            vec!["libx265", "hevc_qsv", "hevc_mf"]
        );
        let linux = set(&["libx265", "hevc_vaapi", "hevc_nvenc"]);
        assert_eq!(
            resolve_encoders("hevc", true, "linux", "x64", None, Some(&linux)).unwrap(),
            vec!["hevc_nvenc", "hevc_vaapi", "libx265"]
        );
        assert_eq!(
            resolve_encoders("hevc", false, "linux", "x64", None, Some(&linux)).unwrap(),
            vec!["libx265", "hevc_nvenc", "hevc_vaapi"]
        );
        let darwin = set(&["libx265", "hevc_videotoolbox"]);
        assert_eq!(
            resolve_encoders("hevc", false, "darwin", "arm64", None, Some(&darwin)).unwrap(),
            vec!["hevc_videotoolbox", "libx265"]
        );
        let missing = set(&["libx264", "h264_nvenc"]);
        let error =
            resolve_encoders("hevc", false, "win32", "x64", None, Some(&missing)).unwrap_err();
        assert_eq!(error.code, "DOWNLOAD_CODEC_UNSUPPORTED");
        assert_eq!(error.message, NO_HEVC_ENCODER_MESSAGE);
        assert!(error.message.contains("不含 HEVC（H.265）编码器"));
        // Probe-failure fallback candidates match the legacy platform preference.
        assert_eq!(
            resolve_encoders("hevc", true, "win32", "x64", None, None).unwrap(),
            vec!["hevc_nvenc", "hevc_amf", "hevc_qsv", "hevc_mf", "libx265"]
        );
        assert_eq!(
            resolve_encoders("hevc", false, "darwin", "arm64", None, None).unwrap(),
            vec!["hevc_videotoolbox", "libx265"]
        );
        assert_eq!(
            resolve_encoders("h264", true, "linux", "x64", Some("h264_nvenc"), None).unwrap(),
            vec!["h264_nvenc", "libx264"]
        );
        assert_eq!(
            hevc_encoder_args("hevc_qsv"),
            vec![
                "-c:v",
                "hevc_qsv",
                "-preset",
                "veryfast",
                "-global_quality",
                "25",
                "-tag:v",
                "hvc1",
                "-pix_fmt",
                "nv12",
                "-threads:v",
                "2"
            ]
        );
        assert_eq!(
            hevc_encoder_args("hevc_mf"),
            vec![
                "-c:v",
                "hevc_mf",
                "-rate_control",
                "quality",
                "-quality",
                "70",
                "-tag:v",
                "hvc1",
                "-pix_fmt",
                "yuv420p",
                "-threads:v",
                "2"
            ]
        );
        assert_eq!(hevc_encoder_args("hevc_nvenc")[1], "hevc_nvenc");
        assert_eq!(hevc_encoder_args("libx265")[1], "libx265");
    }

    #[test]
    fn transcode_rejects_missing_hevc_encoder_and_uses_last_encoder_as_software_fallback() {
        let _serial = serial_guard();
        clear_encoder_list_cache();
        let missing_exe = "/tmp/hg-test-transcode-missing-hevc/ffmpeg";
        let mut calls = 0;
        let opts = DownloadTranscodeOptions {
            executable: Some(missing_exe.into()),
            input: "/in.mp4".into(),
            output: "/out.mp4".into(),
            target_codec: "hevc".into(),
            duration: 0.0,
            fast_conversion: false,
            platform: "win32".into(),
            arch: "x64".into(),
            hardware_encoder: None,
            download_encoder: None,
            check_output: None,
            remove_output: None,
        };
        let error = transcode_download_codec_with(
            &opts,
            |_e, args| {
                calls += 1;
                assert!(args.contains(&"-encoders".to_string()));
                Ok(RunResult {
                    code: 0,
                    stdout: " V..... libx264 H.264\n V..... h264_nvenc NVENC\n".into(),
                    stderr: String::new(),
                })
            },
            None,
            None,
            &|| false,
        )
        .unwrap_err();
        assert_eq!(calls, 1);
        assert_eq!(error.code, "DOWNLOAD_CODEC_UNSUPPORTED");
        assert_eq!(error.message, NO_HEVC_ENCODER_MESSAGE);

        // When libx265 is missing, the last available encoder is the software fallback.
        let fallback_exe = "/tmp/hg-test-transcode-fallback-last/ffmpeg";
        let mut calls = 0;
        let opts2 = DownloadTranscodeOptions {
            executable: Some(fallback_exe.into()),
            fast_conversion: true,
            ..opts.clone()
        };
        let error = transcode_download_codec_with(
            &opts2,
            |_e, args| {
                calls += 1;
                if args.contains(&"-encoders".to_string()) {
                    return Ok(RunResult {
                        code: 0,
                        stdout: " V..... hevc_nvenc NVENC HEVC\n V..... hevc_amf AMF HEVC\n".into(),
                        stderr: String::new(),
                    });
                }
                Ok(RunResult {
                    code: 1,
                    stdout: String::new(),
                    stderr: "Unknown encoder".into(),
                })
            },
            None,
            None,
            &|| false,
        )
        .unwrap_err();
        assert_eq!(calls, 3);
        assert_eq!(error.code, "DOWNLOAD_CODEC_TRANSCODE_FAILED");
        assert!(!error.hardware_encoder_failed);
        clear_encoder_list_cache();
    }

    #[test]
    fn shared_transcode_slots_honor_exclusive_key_and_priority() {
        let _serial = serial_guard();
        set_max_concurrent_transcodes(2);
        let held = acquire_transcode_slot_with(Some("bytevc2"), 0).unwrap();
        assert!(is_transcode_busy(Some("bytevc2")));
        assert!(!is_transcode_busy(None));
        let (generic_tx, generic_rx) = std::sync::mpsc::channel();
        let generic = std::thread::spawn(move || {
            let guard = acquire_transcode_slot_with(None, 0).unwrap();
            generic_tx.send(()).unwrap();
            guard
        });
        generic_rx
            .recv_timeout(Duration::from_millis(1000))
            .unwrap();
        assert_eq!(get_active_transcode_count(), 2);
        let (second_tx, second_rx) = std::sync::mpsc::channel();
        let second_bytevc2 = std::thread::spawn(move || {
            let guard = acquire_transcode_slot_with(Some("bytevc2"), 1).unwrap();
            second_tx.send(()).unwrap();
            guard
        });
        assert!(second_rx.recv_timeout(Duration::from_millis(80)).is_err());
        // Releasing the first bytevc2 slot lets the queued bytevc2 run alongside the generic slot.
        held.release();
        second_rx.recv_timeout(Duration::from_millis(1000)).unwrap();
        assert_eq!(get_active_transcode_count(), 2);
        let generic_guard = generic.join().unwrap();
        let second_guard = second_bytevc2.join().unwrap();
        generic_guard.release();
        second_guard.release();
        assert_eq!(get_active_transcode_count(), 0);
        assert_eq!(set_max_concurrent_transcodes(1), 1);

        // Priority ordering selects the highest-priority queued waiter first.
        let holder = acquire_transcode_slot_with(None, 0).unwrap();
        let (low_tx, low_rx) = std::sync::mpsc::channel();
        let low = std::thread::spawn(move || {
            let guard = acquire_transcode_slot_with(None, 0).unwrap();
            low_tx.send("low").unwrap();
            guard
        });
        std::thread::sleep(Duration::from_millis(40));
        let (high_tx, high_rx) = std::sync::mpsc::channel();
        let high = std::thread::spawn(move || {
            let guard = acquire_transcode_slot_with(None, 5).unwrap();
            high_tx.send("high").unwrap();
            guard
        });
        std::thread::sleep(Duration::from_millis(40));
        holder.release();
        assert_eq!(
            high_rx.recv_timeout(Duration::from_millis(1000)).unwrap(),
            "high"
        );
        let high_guard = high.join().unwrap();
        assert!(low_rx.recv_timeout(Duration::from_millis(80)).is_err());
        high_guard.release();
        assert_eq!(
            low_rx.recv_timeout(Duration::from_millis(1000)).unwrap(),
            "low"
        );
        let low_guard = low.join().unwrap();
        low_guard.release();
        assert_eq!(get_active_transcode_count(), 0);
    }

    #[test]
    fn pick_hardware_encoder_supports_preferred_qsv_mf_and_vaapi() {
        let listing = " V....D h264_nvenc NVIDIA\n V....D h264_amf AMD\n V....D h264_qsv Intel\n V....D h264_mf MF\n";
        let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::<Vec<String>>::new()));
        let run = |listing: &'static str,
                   calls: std::rc::Rc<std::cell::RefCell<Vec<Vec<String>>>>| {
            move |_e: &str, args: &[String]| -> Result<RunResult, String> {
                calls.borrow_mut().push(args.to_vec());
                if args.iter().any(|a| a == "-encoders") {
                    return Ok(RunResult {
                        code: 0,
                        stdout: listing.into(),
                        stderr: String::new(),
                    });
                }
                Ok(RunResult {
                    code: 0,
                    stdout: "frame=   12\n".into(),
                    stderr: String::new(),
                })
            }
        };
        let input = vec!["-i".to_string(), "/tmp/v.mp4".to_string()];
        for preferred in ["h264_amf", "h264_qsv", "h264_mf"] {
            let list = vec![preferred.to_string()];
            let picked = pick_hardware_encoder_with(
                "win32",
                Some("ffmpeg"),
                &input,
                Some(&list),
                run(listing, calls.clone()),
            )
            .unwrap();
            assert_eq!(picked.as_deref(), Some(preferred));
        }
        // Linux VAAPI gets the render device prefix before -i.
        calls.borrow_mut().clear();
        let picked = pick_hardware_encoder_with(
            "linux",
            Some("ffmpeg"),
            &input,
            None,
            run(" V....D h264_vaapi VAAPI\n", calls.clone()),
        )
        .unwrap();
        assert_eq!(picked.as_deref(), Some("h264_vaapi"));
        let recorded = calls.borrow();
        let vaapi_call = recorded
            .iter()
            .find(|args| args.contains(&"h264_vaapi".to_string()))
            .unwrap();
        let device_index = vaapi_call
            .iter()
            .position(|a| a == "-vaapi_device")
            .unwrap();
        assert_eq!(vaapi_call[device_index + 1], "/dev/dri/renderD128");
        let input_index = vaapi_call.iter().position(|a| a == "-i").unwrap();
        assert!(device_index < input_index);
        drop(recorded);
        // Linux never probes Windows-only AMF.
        calls.borrow_mut().clear();
        let preferred = vec!["h264_amf".to_string()];
        assert_eq!(
            pick_hardware_encoder_with(
                "linux",
                Some("ffmpeg"),
                &input,
                Some(&preferred),
                run(listing, calls.clone()),
            )
            .unwrap(),
            None
        );
        assert_eq!(calls.borrow().len(), 0);
    }

    #[test]
    fn resolve_encoders_honor_download_encoder_preferences() {
        let set = |names: &[&str]| {
            names
                .iter()
                .map(|name| name.to_string())
                .collect::<HashSet<String>>()
        };
        assert_eq!(normalize_download_encoder(None).unwrap(), "auto");
        assert_eq!(normalize_download_encoder(Some("")).unwrap(), "auto");
        assert_eq!(normalize_download_encoder(Some("NVENC")).unwrap(), "nvenc");
        assert_eq!(normalize_download_encoder(Some("cpu")).unwrap(), "cpu");
        assert!(normalize_download_encoder(Some("bogus"))
            .unwrap_err()
            .contains("下载编码器设置无效"));
        assert_eq!(
            resolve_encoders_with_preference(
                "h264",
                true,
                "win32",
                "x64",
                Some("h264_nvenc"),
                None,
                Some("cpu")
            )
            .unwrap(),
            vec!["libx264"]
        );
        assert_eq!(
            resolve_encoders_with_preference(
                "h264",
                false,
                "win32",
                "x64",
                Some("h264_amf"),
                None,
                Some("amf")
            )
            .unwrap(),
            vec!["h264_amf", "libx264"]
        );
        assert_eq!(
            resolve_encoders_with_preference(
                "h264",
                false,
                "win32",
                "x64",
                None,
                None,
                Some("amf")
            )
            .unwrap(),
            vec!["libx264"]
        );
        // Explicit auto probes hardware even without fast conversion (darwin arm64 fallback only when unset).
        assert_eq!(
            resolve_encoders_with_preference(
                "h264",
                false,
                "darwin",
                "arm64",
                None,
                None,
                Some("auto")
            )
            .unwrap(),
            vec!["libx264"]
        );
        let hevc_available = set(&["hevc_amf", "libx265"]);
        assert_eq!(
            resolve_encoders_with_preference(
                "hevc",
                false,
                "win32",
                "x64",
                None,
                Some(&hevc_available),
                Some("nvenc")
            )
            .unwrap(),
            vec!["libx265"]
        );
        assert_eq!(
            resolve_encoders_with_preference(
                "hevc",
                true,
                "win32",
                "x64",
                None,
                Some(&hevc_available),
                Some("amf")
            )
            .unwrap(),
            vec!["hevc_amf", "libx265"]
        );
        assert_eq!(
            resolve_encoders_with_preference(
                "hevc",
                false,
                "win32",
                "x64",
                None,
                Some(&hevc_available),
                Some("cpu")
            )
            .unwrap(),
            vec!["libx265"]
        );
        let no_libx265 = set(&["hevc_amf"]);
        assert_eq!(
            resolve_encoders_with_preference(
                "hevc",
                false,
                "win32",
                "x64",
                None,
                Some(&no_libx265),
                Some("cpu")
            )
            .unwrap_err()
            .code,
            "DOWNLOAD_CODEC_UNSUPPORTED"
        );
        // Probe-failure candidates honor explicit auto/preferences.
        assert_eq!(
            resolve_encoders_with_preference(
                "hevc",
                true,
                "linux",
                "x64",
                None,
                None,
                Some("auto")
            )
            .unwrap(),
            vec!["hevc_nvenc", "hevc_vaapi", "hevc_qsv", "libx265"]
        );
        assert_eq!(
            resolve_encoders_with_preference(
                "hevc",
                true,
                "linux",
                "x64",
                None,
                None,
                Some("vaapi")
            )
            .unwrap(),
            vec!["hevc_vaapi", "libx265"]
        );
    }

    #[test]
    fn transcode_and_bytevc2_honor_download_encoder_and_prefix_args() {
        let _serial = serial_guard();
        let dir = std::env::temp_dir().join(format!(
            "hg-transcode-pref-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let output = dir.join("out.mp4");
        let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::<Vec<String>>::new()));
        let calls_ref = calls.clone();
        let output_ref = output.clone();
        let opts = DownloadTranscodeOptions {
            executable: Some("ffmpeg".into()),
            input: "/in.mp4".into(),
            output: output.to_string_lossy().to_string(),
            target_codec: "h264".into(),
            duration: 60.0,
            fast_conversion: false,
            platform: "linux".into(),
            arch: "x64".into(),
            hardware_encoder: Some("h264_vaapi".into()),
            download_encoder: Some("auto".into()),
            check_output: None,
            remove_output: None,
        };
        let result = transcode_download_codec_with(
            &opts,
            move |_e, args| {
                calls_ref.borrow_mut().push(args.to_vec());
                std::fs::write(&output_ref, vec![0u8; 10]).unwrap();
                Ok(RunResult {
                    code: 0,
                    stdout: "out_time_us=60000000\n".into(),
                    stderr: String::new(),
                })
            },
            None,
            None,
            &|| false,
        )
        .unwrap();
        assert_eq!(result.encoder, "h264_vaapi");
        assert!(result.is_hardware);
        assert_eq!(result.encoder_label, "Linux VAAPI");
        assert!(!result.requested_specific_gpu);
        assert_eq!(result.hardware_fallback_reason, None);
        let recorded = calls.borrow();
        let vaapi_call = recorded
            .iter()
            .find(|args| args.contains(&"h264_vaapi".to_string()))
            .unwrap();
        let device = vaapi_call
            .iter()
            .position(|a| a == "-vaapi_device")
            .unwrap();
        let input = vaapi_call.iter().position(|a| a == "-i").unwrap();
        assert!(device < input);
        let threads_index = vaapi_call.iter().position(|a| a == "-threads:v").unwrap();
        assert_eq!(vaapi_call[threads_index + 1], "4");
        drop(recorded);
        // CPU preference overrides hardware even with fast conversion enabled.
        calls.borrow_mut().clear();
        let cpu_opts = DownloadTranscodeOptions {
            fast_conversion: true,
            hardware_encoder: Some("h264_nvenc".into()),
            download_encoder: Some("cpu".into()),
            ..opts.clone()
        };
        let calls_ref = calls.clone();
        let output_ref = output.clone();
        let cpu_result = transcode_download_codec_with(
            &cpu_opts,
            move |_e, args| {
                calls_ref.borrow_mut().push(args.to_vec());
                std::fs::write(&output_ref, vec![0u8; 10]).unwrap();
                Ok(RunResult {
                    code: 0,
                    stdout: "out_time_us=60000000\n".into(),
                    stderr: String::new(),
                })
            },
            None,
            None,
            &|| false,
        )
        .unwrap();
        assert_eq!(cpu_result.encoder, "libx264");
        assert!(!cpu_result.is_hardware);
        assert_eq!(cpu_result.encoder_label, "CPU");
        let cpu_call = calls.borrow()[0].clone();
        assert!(!cpu_call.iter().any(|a| a == "-vaapi_device"));
        let threads_index = cpu_call.iter().position(|a| a == "-threads:v").unwrap();
        assert_eq!(cpu_call[threads_index + 1], "2");

        // ByteVC2 generic conversion respects force CPU and preferred hardware.
        let bytevc2_opts = Bytevc2ConvertOptions {
            executable: Some("librempeg".into()),
            input: "/in.mp4".into(),
            output: output.to_string_lossy().to_string(),
            content_key: Some("a".repeat(32)),
            duration: 60.0,
            max_bytes: Some(1000.0),
            fast_conversion: true,
            platform: "linux".into(),
            arch: "x64".into(),
            hardware_encoder: Some("h264_vaapi".into()),
            download_encoder: Some("vaapi".into()),
        };
        calls.borrow_mut().clear();
        let calls_ref = calls.clone();
        let output_ref = output.clone();
        let bytevc2_result = convert_bytevc2_with(
            &bytevc2_opts,
            move |_e, args| {
                calls_ref.borrow_mut().push(args.to_vec());
                std::fs::write(&output_ref, vec![0u8; 10]).unwrap();
                Ok(RunResult {
                    code: 0,
                    stdout: "out_time_us=60000000\n".into(),
                    stderr: String::new(),
                })
            },
            None,
            None,
            &|| false,
        )
        .unwrap();
        assert_eq!(bytevc2_result.encoder, "h264_vaapi");
        assert!(bytevc2_result.is_hardware);
        assert_eq!(bytevc2_result.encoder_label, "Linux VAAPI");
        let byte_calls = calls.borrow();
        let byte_call = byte_calls
            .iter()
            .find(|args| args.contains(&"h264_vaapi".to_string()))
            .unwrap();
        let device = byte_call.iter().position(|a| a == "-vaapi_device").unwrap();
        let decryption = byte_call
            .iter()
            .position(|a| a == "-decryption_key")
            .unwrap();
        assert!(device < decryption);
        drop(byte_calls);
        calls.borrow_mut().clear();
        let cpu_bytevc2 = Bytevc2ConvertOptions {
            download_encoder: Some("cpu".into()),
            hardware_encoder: Some("h264_nvenc".into()),
            ..bytevc2_opts.clone()
        };
        let calls_ref = calls.clone();
        let output_ref = output.clone();
        let cpu_bytevc2_result = convert_bytevc2_with(
            &cpu_bytevc2,
            move |_e, args| {
                calls_ref.borrow_mut().push(args.to_vec());
                std::fs::write(&output_ref, vec![0u8; 10]).unwrap();
                Ok(RunResult {
                    code: 0,
                    stdout: "out_time_us=60000000\n".into(),
                    stderr: String::new(),
                })
            },
            None,
            None,
            &|| false,
        )
        .unwrap();
        assert_eq!(cpu_bytevc2_result.encoder, "libx264");
        assert!(!cpu_bytevc2_result.is_hardware);
        assert_eq!(cpu_bytevc2_result.decoder_threads, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
