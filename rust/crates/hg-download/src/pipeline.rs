//! Download media verification, exclusive publishing, codec unification and
//! ByteVC2 conversion compatible with `verifyDownloadQuality`,
//! `publishDownloadFile`, `download-codec.js` and `bytevc2.js`.

use crate::merge_plan::read_merge_info;
use crate::parallel::DownloadError;
use hg_core::download_codec::{
    download_codec_label, download_codec_matches, normalize_download_codec,
};
use hg_core::download_quality::{meets_download_quality, normalize_download_quality};
use hg_media::bytevc2::{validate_content_key, validate_convert_args};
use hg_media::ffmpeg::{
    local_media_env, probe_video_info_json, ProcessOutput, ProcessRunner, VerifyDecodeError,
};
use hg_media::hardware::{
    hardware_encoder_args, hardware_encoder_input_args, hardware_encoder_label,
    is_hardware_encoder_failure, is_hardware_encoder_name, is_terminal_transcode_diagnostic,
    video_args_for_encoder,
};
use hg_media::transcode::{
    acquire_transcode_slot_cancellable, hevc_encoder_args, hevc_encoder_order_for_platform,
    is_transcode_busy, list_available_encoders_with, normalize_download_encoder,
    pick_hardware_encoder_with, resolve_encoders_with_preference, NO_HEVC_ENCODER_MESSAGE,
};
use regex::Regex;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

pub const MEDIA_TOOL_CONCURRENCY: usize = 2;

struct MediaToolState {
    active: usize,
}

fn media_tool_semaphore() -> &'static (Mutex<MediaToolState>, Condvar) {
    static SEMAPHORE: OnceLock<(Mutex<MediaToolState>, Condvar)> = OnceLock::new();
    SEMAPHORE.get_or_init(|| (Mutex::new(MediaToolState { active: 0 }), Condvar::new()))
}

pub struct MediaToolSlotGuard {
    active: bool,
}

impl Drop for MediaToolSlotGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let (lock, cv) = media_tool_semaphore();
        let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        guard.active = guard.active.saturating_sub(1);
        cv.notify_all();
    }
}

fn acquire_media_tool_slot(cancel: Option<&AtomicBool>) -> Result<MediaToolSlotGuard, ()> {
    let cancelled = || {
        cancel
            .map(|flag| flag.load(Ordering::SeqCst))
            .unwrap_or(false)
    };
    if cancelled() {
        return Err(());
    }
    let (lock, cv) = media_tool_semaphore();
    let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    while guard.active >= MEDIA_TOOL_CONCURRENCY {
        if cancelled() {
            return Err(());
        }
        let (next, _) = cv
            .wait_timeout(guard, Duration::from_millis(25))
            .unwrap_or_else(|p| p.into_inner());
        guard = next;
    }
    if cancelled() {
        return Err(());
    }
    guard.active += 1;
    Ok(MediaToolSlotGuard { active: true })
}

fn verify_decode_args_bounded(file: &str) -> Vec<String> {
    vec![
        "-v".into(),
        "error".into(),
        "-xerror".into(),
        "-nostdin".into(),
        "-protocol_whitelist".into(),
        "file,pipe".into(),
        "-threads".into(),
        "2".into(),
        "-filter_threads".into(),
        "1".into(),
        "-i".into(),
        file.into(),
        "-t".into(),
        "3".into(),
        "-f".into(),
        "null".into(),
        "-".into(),
    ]
}

fn verify_download_decode_locked(
    runner: &dyn ProcessRunner,
    ffmpeg: Option<&str>,
    file: &str,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<(), VerifyDecodeError> {
    let Some(ffmpeg) = ffmpeg else {
        return Err(VerifyDecodeError::ToolUnavailable(
            "视频解码校验工具不可用，请修复安装后重试".into(),
        ));
    };
    if cancel
        .as_ref()
        .map(|flag| flag.load(Ordering::SeqCst))
        .unwrap_or(false)
    {
        return Err(VerifyDecodeError::Cancelled);
    }
    let _slot = match acquire_media_tool_slot(cancel.as_deref()) {
        Ok(guard) => guard,
        Err(()) => return Err(VerifyDecodeError::Cancelled),
    };
    let env = local_media_env(
        &std::env::vars().collect(),
        ffmpeg,
        if cfg!(target_os = "linux") {
            "linux"
        } else {
            ""
        },
    );
    let out = runner.run(
        ffmpeg,
        &verify_decode_args_bounded(file),
        Some(&env),
        30000,
        cancel,
    );
    if out.cancelled {
        return Err(VerifyDecodeError::Cancelled);
    }
    if out.spawn_error.is_some() || out.timed_out || out.code.is_none() {
        return Err(VerifyDecodeError::ToolUnavailable(
            "视频解码校验工具超时或无法运行".into(),
        ));
    }
    if out.code != Some(0) {
        return Err(VerifyDecodeError::MediaDecode(
            "视频解码校验失败，文件可能损坏，请重新下载".into(),
        ));
    }
    if !out.stderr.trim().is_empty() {
        return Err(VerifyDecodeError::MediaDecode(
            "视频解码校验失败，文件可能损坏，请重新下载".into(),
        ));
    }
    Ok(())
}

fn decrypt_content_key_args_bounded(input: &str, output: &str, content_key: &str) -> Vec<String> {
    vec![
        "-y".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-protocol_whitelist".into(),
        "file,pipe".into(),
        "-threads".into(),
        "1".into(),
        "-decryption_key".into(),
        content_key.into(),
        "-i".into(),
        input.into(),
        "-map".into(),
        "0:v:0".into(),
        "-map".into(),
        "0:a?".into(),
        "-c".into(),
        "copy".into(),
        "-movflags".into(),
        "+faststart".into(),
        "-f".into(),
        "mp4".into(),
        output.into(),
    ]
}

pub const BYTEVC2_HEVC_UNSUPPORTED_MESSAGE: &str = "当前内置转码组件不含 HEVC（H.265）编码器，无法将 ByteVC2 片源转为 HEVC；请在设置或下载管理中切换为「统一 H.264」或关闭「编码统一」";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineError {
    pub code: String,
    pub message: String,
}

impl PipelineError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
        }
    }
    pub fn message(message: impl Into<String>) -> Self {
        Self::new("ERR_DOWNLOAD", message)
    }
}

impl From<String> for PipelineError {
    fn from(message: String) -> Self {
        PipelineError::message(message)
    }
}

impl std::fmt::Display for PipelineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

fn js_round_number(value: f64) -> String {
    if !value.is_finite() {
        return "NaN".into();
    }
    if value.fract() == 0.0 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

#[derive(Debug, Clone)]
pub struct VerifiedMedia {
    pub quality: String,
    pub codec: String,
    pub duration: f64,
    pub width: f64,
    pub height: f64,
    pub info: Value,
}

pub struct QualityTools<'a> {
    pub runner: &'a dyn ProcessRunner,
    pub ffprobe: Option<&'a str>,
    pub ffmpeg: Option<&'a str>,
    pub cancel: Option<Arc<AtomicBool>>,
    pub platform: &'a str,
}

/// Mirrors `verifyDownloadQuality` including tool errors, size/quality checks,
/// declared-duration tolerance and decode verification.
pub fn verify_download_quality(
    file: &str,
    quality: &str,
    existing: bool,
    verify_decode: bool,
    expected_duration: f64,
    tools: &QualityTools,
) -> Result<VerifiedMedia, PipelineError> {
    let quality = normalize_download_quality(Some(quality))
        .map_err(|e| PipelineError::new("INVALID_OPTIONS", e))?;
    let ffprobe = tools.ffprobe.ok_or_else(|| {
        PipelineError::new(
            "LOCAL_MEDIA_TOOL_ERROR",
            "视频检查工具不可用，请检查安装与权限后重试",
        )
    })?;
    let info_value =
        match probe_video_info_json(tools.runner, ffprobe, file, tools.cancel.clone(), true) {
            Ok(Some(value)) => value,
            Ok(None) => Value::Null,
            Err(_) => {
                return Err(PipelineError::new(
                    "LOCAL_MEDIA_TOOL_ERROR",
                    "视频检查工具无法运行，请检查安装与权限后重试",
                ))
            }
        };
    let info = if info_value.is_object() {
        read_merge_info(&info_value)
    } else {
        None
    };
    let prefix = if existing {
        "已有本地文件"
    } else {
        "片源文件"
    };
    let Some(info) = info else {
        return Err(PipelineError::message(format!(
            "{prefix}缺少有效视频轨、分辨率或时长，未完成下载{}",
            if existing {
                "；文件已保留，请先自行检查或移除"
            } else {
                ""
            }
        )));
    };
    let w = info.get("w").and_then(Value::as_f64).unwrap_or(0.0);
    let h = info.get("h").and_then(Value::as_f64).unwrap_or(0.0);
    let duration = info.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
    if !(w.is_finite()
        && w > 0.0
        && h.is_finite()
        && h > 0.0
        && duration.is_finite()
        && duration > 0.0)
    {
        return Err(PipelineError::message(format!(
            "{prefix}缺少有效视频轨、分辨率或时长，未完成下载{}",
            if existing {
                "；文件已保留，请先自行检查或移除"
            } else {
                ""
            }
        )));
    }
    if !meets_download_quality(Some(w), Some(h), quality).unwrap_or(false) {
        let pixels = w.min(h);
        return Err(PipelineError::message(format!(
            "{prefix}实际为 {}P（{}×{}），不满足 {}{}",
            js_round_number(pixels),
            js_round_number(w),
            js_round_number(h),
            quality.to_uppercase(),
            if existing {
                "；文件已保留，如需重新下载请先自行移除本地文件"
            } else {
                "，未自动降级"
            }
        )));
    }
    if expected_duration > 0.0 && duration < expected_duration - (expected_duration * 0.01).max(1.0)
    {
        return Err(PipelineError::message(format!(
            "{prefix}仅 {:.1} 秒，短于片源声明的 {:.1} 秒，未完成下载",
            duration, expected_duration
        )));
    }
    if verify_decode {
        match verify_download_decode_locked(tools.runner, tools.ffmpeg, file, tools.cancel.clone())
        {
            Ok(()) => {}
            Err(VerifyDecodeError::Cancelled) => {
                return Err(PipelineError::new("ERR_CANCELED", "已取消视频解码校验"));
            }
            Err(VerifyDecodeError::ToolUnavailable(message)) => {
                return Err(PipelineError::new("LOCAL_MEDIA_TOOL_ERROR", message));
            }
            Err(VerifyDecodeError::MediaDecode(message)) => {
                return Err(PipelineError::new("MEDIA_DECODE_ERROR", message));
            }
        }
    }
    let codec = info
        .get("codec")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    Ok(VerifiedMedia {
        quality: format!("{}p", w.min(h) as i64),
        codec,
        duration,
        width: w,
        height: h,
        info,
    })
}

/// Publish a verified temporary file without replacing an existing file.
/// Mirrors `fsp.copyFile(temporary, destination, COPYFILE_EXCL)`.
pub fn publish_download_file(temporary: &str, destination: &str) -> Result<u64, PipelineError> {
    let mut input =
        fs::File::open(temporary).map_err(|e| PipelineError::new("FS_ERROR", e.to_string()))?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut output = match options.open(destination) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(PipelineError::new("EEXIST", "已有目标文件，未覆盖"));
        }
        Err(error) => return Err(PipelineError::new("FS_ERROR", error.to_string())),
    };
    match std::io::copy(&mut input, &mut output) {
        Ok(bytes) => Ok(bytes),
        Err(error) => {
            drop(output);
            let _ = fs::remove_file(destination);
            Err(PipelineError::new("FS_ERROR", error.to_string()))
        }
    }
}

// ===================== Download codec unification =====================

pub trait TranscodeReservation {
    fn check(&mut self) -> Result<(), String>;
    fn remove(&mut self) -> Result<(), String>;
    fn close(&mut self);
}

pub struct OwnedReservation {
    path: String,
}

impl TranscodeReservation for OwnedReservation {
    fn check(&mut self) -> Result<(), String> {
        let meta = fs::symlink_metadata(&self.path).map_err(|e| e.to_string())?;
        if !meta.is_file() || meta.file_type().is_symlink() {
            return Err("下载临时文件发生冲突或已变化，已有文件已保留，请重试".into());
        }
        Ok(())
    }
    fn remove(&mut self) -> Result<(), String> {
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }
    fn close(&mut self) {}
}

pub fn reserve_owned_output(path: &str) -> Result<Box<dyn TranscodeReservation>, PipelineError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(path) {
        Ok(file) => {
            drop(file);
            Ok(Box::new(OwnedReservation {
                path: path.to_string(),
            }))
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Err(PipelineError::new(
            "EEXIST",
            "下载临时文件发生冲突，已有文件已保留，请重试",
        )),
        Err(error) => Err(PipelineError::new("FS_ERROR", error.to_string())),
    }
}

fn probe_available_encoders(
    runner: &dyn ProcessRunner,
    executable: &str,
    platform: &str,
    cancel: Option<Arc<AtomicBool>>,
) -> Option<HashSet<String>> {
    if executable.is_empty() {
        return Some(HashSet::new());
    }
    let env = local_media_env(&std::env::vars().collect(), executable, platform);
    list_available_encoders_with(executable, |exe, args| {
        let output = runner.run(exe, args, Some(&env), 4000, cancel.clone());
        if output.spawn_error.is_some() {
            return Err(output.spawn_error.unwrap_or_default());
        }
        if output.timed_out || output.cancelled {
            return Err("encoder probe failed".into());
        }
        Ok(hg_media::transcode::RunResult {
            code: output.code.unwrap_or(-1),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    })
}

/// Mirrors `hasHevcEncoder` in `download-codec.js`; a failed probe returns
/// true so the actual transcode attempt decides.
pub fn has_hevc_encoder(
    runner: &dyn ProcessRunner,
    executable: &str,
    platform: &str,
    cancel: Option<Arc<AtomicBool>>,
) -> bool {
    match probe_available_encoders(runner, executable, platform, cancel) {
        Some(available) => hevc_encoder_order_for_platform(platform)
            .iter()
            .any(|name| available.contains(*name)),
        None => true,
    }
}

pub fn ensure_hevc_encoder(
    runner: &dyn ProcessRunner,
    executable: &str,
    platform: &str,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<(), PipelineError> {
    if has_hevc_encoder(runner, executable, platform, cancel) {
        Ok(())
    } else {
        Err(PipelineError::new(
            "DOWNLOAD_CODEC_UNSUPPORTED",
            NO_HEVC_ENCODER_MESSAGE,
        ))
    }
}

/// Precheck required by `main.js` before converting a ByteVC2 source to HEVC.
pub fn ensure_bytevc2_hevc_encoder(
    runner: &dyn ProcessRunner,
    executable: &str,
    platform: &str,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<(), PipelineError> {
    if has_hevc_encoder(runner, executable, platform, cancel) {
        Ok(())
    } else {
        Err(PipelineError::new(
            "DOWNLOAD_CODEC_UNSUPPORTED",
            BYTEVC2_HEVC_UNSUPPORTED_MESSAGE,
        ))
    }
}

fn pick_hardware_encoder_preferred(
    runner: &dyn ProcessRunner,
    executable: &str,
    platform: &str,
    input_args: &[String],
    preferred_encoders: Option<&[String]>,
    cancel: Option<Arc<AtomicBool>>,
    timeout_ms: u64,
) -> Option<String> {
    if executable.is_empty() {
        return None;
    }
    let bound = if timeout_ms == 0 {
        12000
    } else {
        timeout_ms.clamp(1, 12000)
    };
    let env = local_media_env(&std::env::vars().collect(), executable, platform);
    let cancel_for_run = cancel.clone();
    pick_hardware_encoder_with(
        platform,
        Some(executable),
        input_args,
        preferred_encoders,
        |exe, args| {
            let timeout = if args.iter().any(|arg| arg == "-encoders") {
                bound.min(3000)
            } else {
                bound
            };
            let output = runner.run(exe, args, Some(&env), timeout, cancel_for_run.clone());
            if output.spawn_error.is_some() {
                return Err(output.spawn_error.unwrap_or_default());
            }
            if output.timed_out || output.cancelled {
                return Err("probe failed".into());
            }
            Ok(hg_media::transcode::RunResult {
                code: output.code.unwrap_or(-1),
                stdout: output.stdout,
                stderr: output.stderr,
            })
        },
    )
    .ok()
    .flatten()
}

#[allow(clippy::too_many_arguments)]
pub fn resolve_download_encoders(
    runner: &dyn ProcessRunner,
    executable: &str,
    input: &str,
    target_codec: &str,
    fast_conversion: bool,
    cancel: Option<Arc<AtomicBool>>,
    platform: &str,
    arch: &str,
) -> Result<Vec<String>, PipelineError> {
    resolve_download_encoders_with_preference(
        runner,
        executable,
        input,
        target_codec,
        fast_conversion,
        cancel,
        platform,
        arch,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn resolve_download_encoders_with_preference(
    runner: &dyn ProcessRunner,
    executable: &str,
    input: &str,
    target_codec: &str,
    fast_conversion: bool,
    cancel: Option<Arc<AtomicBool>>,
    platform: &str,
    arch: &str,
    download_encoder: Option<&str>,
) -> Result<Vec<String>, PipelineError> {
    let has_explicit_pref = download_encoder
        .map(|value| !value.is_empty())
        .unwrap_or(false);
    let encoder_pref: Option<String> = if has_explicit_pref {
        Some(
            normalize_download_encoder(download_encoder)
                .map_err(|message| PipelineError::new("INVALID_OPTIONS", message))?,
        )
    } else {
        None
    };
    if target_codec == "h264" {
        if encoder_pref.as_deref() == Some("cpu") {
            return Ok(vec!["libx264".into()]);
        }
        let input_args = vec!["-i".to_string(), input.to_string()];
        if let Some(pref) = encoder_pref
            .as_deref()
            .filter(|pref| *pref != "auto" && *pref != "cpu")
        {
            let preferred = vec![format!("h264_{pref}")];
            let picked = pick_hardware_encoder_preferred(
                runner,
                executable,
                platform,
                &input_args,
                Some(&preferred),
                cancel,
                12000,
            );
            return Ok(match picked {
                Some(enc) => vec![enc, "libx264".into()],
                None => vec!["libx264".into()],
            });
        }
        let want_hardware = encoder_pref.as_deref() == Some("auto") || fast_conversion;
        let hardware_encoder = if want_hardware {
            pick_hardware_encoder_preferred(
                runner,
                executable,
                platform,
                &input_args,
                None,
                cancel,
                12000,
            )
        } else if encoder_pref.is_none() && platform == "darwin" && arch == "arm64" {
            Some("h264_videotoolbox".into())
        } else {
            None
        };
        return Ok(match hardware_encoder {
            Some(enc) => vec![enc, "libx264".into()],
            None => vec!["libx264".into()],
        });
    }
    let available = probe_available_encoders(runner, executable, platform, cancel);
    resolve_encoders_with_preference(
        target_codec,
        fast_conversion,
        platform,
        arch,
        None,
        available.as_ref(),
        encoder_pref.as_deref(),
    )
    .map_err(|error| PipelineError::new(&error.code, error.message))
}

/// Formats the in-app transcode progress notice matching `main.js`.
#[allow(clippy::too_many_arguments)]
pub fn format_transcode_notice(
    target_codec: &str,
    phase: &str,
    is_hardware: bool,
    encoder_label: Option<&str>,
    encoder: Option<&str>,
    hardware_fallback_reason: Option<&str>,
    requested_specific_gpu: bool,
    download_encoder: Option<&str>,
) -> String {
    let codec_text = download_codec_label(Some(target_codec)).unwrap_or("H.264");
    if phase == "queued" {
        return format!("视频已下载，等待其他视频统一编码为 {codec_text}");
    }
    if is_hardware {
        let hw_name = encoder_label
            .filter(|value| !value.is_empty())
            .or_else(|| encoder.filter(|value| !value.is_empty()))
            .unwrap_or("显卡");
        return format!("视频已下载，正在使用显卡加速（{hw_name}）统一编码为 {codec_text}");
    }
    if hardware_fallback_reason == Some("encoder-failed") {
        return format!("显卡加速失败，已回退 CPU 统一编码为 {codec_text}");
    }
    if hardware_fallback_reason == Some("unavailable") && requested_specific_gpu {
        return format!("所选显卡编码器不可用，已回退 CPU 统一编码为 {codec_text}");
    }
    if download_encoder == Some("cpu") {
        return format!("视频已下载，正在使用 CPU 统一编码为 {codec_text}（便于无损合并）");
    }
    format!("视频已下载，正在统一编码为 {codec_text}（便于无损合并）")
}

#[allow(clippy::type_complexity)]
pub struct TranscodeOptions<'a, 'b> {
    pub executable: Option<&'a str>,
    pub input: &'a str,
    pub output: &'a str,
    pub target_codec: &'a str,
    pub duration: f64,
    pub fast_conversion: bool,
    pub download_encoder: Option<String>,
    pub cancel: Option<Arc<AtomicBool>>,
    pub runner: &'a dyn ProcessRunner,
    pub platform: &'a str,
    pub arch: &'a str,
    pub on_progress: Option<Box<dyn FnMut(f64) + 'b>>,
    pub on_phase: Option<Box<dyn FnMut(&str, Option<&str>, Option<&str>) + 'b>>,
    pub reserve_output:
        Option<Box<dyn FnMut() -> Result<Box<dyn TranscodeReservation>, PipelineError> + 'b>>,
}

#[derive(Debug, Clone)]
pub struct TranscodeResult {
    pub codec: String,
    pub encoder: String,
    pub encoder_label: String,
    pub is_hardware: bool,
    pub requested_specific_gpu: bool,
    pub hardware_fallback_reason: Option<String>,
    pub size: u64,
}

fn transcode_args(
    executable: &str,
    input: &str,
    output: &str,
    target: &str,
    encoder: &str,
    fast: bool,
    decoder_threads: usize,
) -> Vec<String> {
    let video_args = if target == "hevc" {
        hevc_encoder_args(encoder)
    } else {
        video_args_for_encoder(encoder, target, fast)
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
        "-threads:v".into(),
        decoder_threads.to_string(),
    ];
    args.extend(hardware_encoder_input_args(encoder));
    args.extend([
        "-i".into(),
        input.into(),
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
        output.into(),
    ]);
    let _ = executable;
    args
}

fn run_media_process(
    runner: &dyn ProcessRunner,
    executable: &str,
    args: &[String],
    platform: &str,
    cancel: Option<Arc<AtomicBool>>,
    on_progress: Option<&mut dyn FnMut(f64)>,
    spawn_error_message: &str,
) -> Result<ProcessOutput, PipelineError> {
    let env = local_media_env(&std::env::vars().collect(), executable, platform);
    let mut buffer = String::new();
    let mut seconds = 0.0f64;
    let mut progress_cb = on_progress;
    let output = {
        let mut callback = |chunk: &str| {
            buffer.push_str(chunk);
            let mut lines: Vec<String> = buffer.split('\n').map(|s| s.to_string()).collect();
            buffer = lines.pop().unwrap_or_default();
            for line in lines {
                if let Some(value) = line.strip_prefix("out_time_us=") {
                    if let Ok(us) = value.trim().parse::<f64>() {
                        seconds = us / 1_000_000.0;
                        if let Some(cb) = progress_cb.as_mut() {
                            cb(seconds);
                        }
                    }
                }
            }
        };
        runner.run_streaming(
            executable,
            args,
            Some(&env),
            0,
            cancel.clone(),
            &mut callback,
        )
    };
    if output.cancelled
        || cancel
            .as_ref()
            .map(|c| c.load(Ordering::SeqCst))
            .unwrap_or(false)
    {
        return Ok(output);
    }
    if output.spawn_error.is_some() {
        return Err(PipelineError::new(
            "LOCAL_MEDIA_TOOL_ERROR",
            spawn_error_message,
        ));
    }
    Ok(output)
}

/// `transcodeDownloadCodec`: serialized queue, encoder candidate fallback,
/// output reservation and progress reporting.
pub fn transcode_download_codec(
    opts: &mut TranscodeOptions<'_, '_>,
) -> Result<TranscodeResult, PipelineError> {
    let abort_error = || PipelineError::new("ERR_CANCELED", "已取消下载编码统一转码");
    let cancelled = || {
        opts.cancel
            .as_ref()
            .map(|c| c.load(Ordering::SeqCst))
            .unwrap_or(false)
    };
    let target = normalize_download_codec(Some(opts.target_codec))
        .map_err(|e| PipelineError::new("INVALID_OPTIONS", e))?;
    if target == "auto" {
        return Err(PipelineError::message("无需对自动编码执行转码"));
    }
    let has_explicit_pref = opts
        .download_encoder
        .as_deref()
        .map(|value| !value.is_empty())
        .unwrap_or(false);
    let encoder_pref: Option<String> = if has_explicit_pref {
        Some(
            normalize_download_encoder(opts.download_encoder.as_deref())
                .map_err(|message| PipelineError::new("INVALID_OPTIONS", message))?,
        )
    } else {
        None
    };
    if cancelled() {
        return Err(abort_error());
    }
    let executable = opts.executable.ok_or_else(|| {
        PipelineError::new(
            "LOCAL_MEDIA_TOOL_ERROR",
            "视频转码工具不可用，请修复安装后重试",
        )
    })?;
    if opts.input.is_empty() || opts.output.is_empty() || opts.input == opts.output {
        return Err(PipelineError::new(
            "INVALID_OPTIONS",
            "下载编码统一转码参数无效",
        ));
    }
    if is_transcode_busy(None) {
        if let Some(phase) = opts.on_phase.as_mut() {
            phase("queued", None, Some(&target));
        }
    }
    let _slot = acquire_transcode_slot_cancellable(opts.cancel.clone(), None, 0)
        .map_err(|_| abort_error())?;
    if cancelled() {
        return Err(abort_error());
    }
    if target == "hevc" {
        ensure_hevc_encoder(opts.runner, executable, opts.platform, opts.cancel.clone())?;
    }
    let mut reservation = match opts.reserve_output.as_mut() {
        Some(reserve) => reserve()?,
        None => reserve_owned_output(opts.output)?,
    };
    let owns_reservation = opts.reserve_output.is_none();
    let label = download_codec_label(Some(&target)).unwrap_or("H.264");
    let progress_slot = RefCell::new(opts.on_progress.take());
    let mut progress_forward = |seconds: f64| {
        if let Some(callback) = progress_slot.borrow_mut().as_deref_mut() {
            callback(seconds);
        }
    };
    let requested_hardware = match encoder_pref.as_deref() {
        Some(pref) => pref != "cpu",
        None => opts.fast_conversion,
    };
    let requested_specific_gpu = encoder_pref
        .as_deref()
        .map(|pref| pref != "auto" && pref != "cpu")
        .unwrap_or(false);
    let result = (|| -> Result<TranscodeResult, PipelineError> {
        if cancelled() {
            return Err(abort_error());
        }
        let encoders = resolve_download_encoders_with_preference(
            opts.runner,
            executable,
            opts.input,
            &target,
            opts.fast_conversion,
            opts.cancel.clone(),
            opts.platform,
            opts.arch,
            opts.download_encoder.as_deref(),
        )?;
        if cancelled() {
            return Err(abort_error());
        }
        let software_fallback = encoders.last().cloned().unwrap_or_else(|| {
            if target == "hevc" {
                "libx265".into()
            } else {
                "libx264".into()
            }
        });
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
        for encoder in encoders {
            if cancelled() {
                return Err(abort_error());
            }
            let is_hardware = is_hardware_encoder_name(&encoder);
            let encoder_label = hardware_encoder_label(&encoder);
            let effective_fallback_reason = if is_hardware {
                None
            } else {
                hardware_fallback_reason.clone()
            };
            if let Some(phase) = opts.on_phase.as_mut() {
                phase("transcoding", Some(&encoder), Some(&target));
            }
            let args = transcode_args(
                executable,
                opts.input,
                opts.output,
                &target,
                &encoder,
                opts.fast_conversion,
                decoder_threads,
            );
            let output = run_media_process(
                opts.runner,
                executable,
                &args,
                opts.platform,
                opts.cancel.clone(),
                Some(&mut progress_forward),
                "无法启动视频转码工具，请检查安装与权限后重试",
            )?;
            if cancelled() || output.cancelled {
                return Err(abort_error());
            }
            if output.code != Some(0) {
                let terminal_failure = is_terminal_transcode_diagnostic(&output.stderr);
                if encoder.as_str() != software_fallback.as_str()
                    && !terminal_failure
                    && !cancelled()
                {
                    reservation.check()?;
                    let _ = OpenOptions::new()
                        .write(true)
                        .truncate(true)
                        .open(opts.output);
                    if let Some(progress) = progress_slot.borrow_mut().as_deref_mut() {
                        progress(0.0);
                    }
                    hardware_fallback_reason = Some("encoder-failed".into());
                    continue;
                }
                return Err(PipelineError::new(
                    "DOWNLOAD_CODEC_TRANSCODE_FAILED",
                    format!("统一编码为 {label} 失败，请重试本集"),
                ));
            }
            reservation.check()?;
            let size = fs::metadata(opts.output).map(|m| m.len()).unwrap_or(0);
            let seconds = hg_media::hardware::parse_progress_seconds(&output.stdout)
                .last()
                .copied()
                .unwrap_or(0.0);
            if size == 0
                || (opts.duration > 1.0
                    && seconds > 0.0
                    && seconds < opts.duration - opts.duration.mul_add(0.02, 0.0).max(1.0))
            {
                return Err(PipelineError::new(
                    "INVALID_RESPONSE",
                    format!("统一编码为 {label} 结果不完整，请重试本集"),
                ));
            }
            return Ok(TranscodeResult {
                codec: target.clone(),
                encoder,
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
        Err(PipelineError::new(
            "DOWNLOAD_CODEC_TRANSCODE_FAILED",
            format!("统一编码为 {label} 失败，请重试本集"),
        ))
    })();
    match result {
        Ok(success) => {
            if owns_reservation {
                reservation.close();
            }
            Ok(success)
        }
        Err(error) => {
            let _ = reservation.remove();
            if owns_reservation {
                reservation.close();
            }
            Err(error)
        }
    }
}

// ===================== ByteVC2 conversion =====================

#[allow(clippy::type_complexity)]
pub struct Bytevc2Options<'a, 'b> {
    pub executable: Option<&'a str>,
    pub input: &'a str,
    pub output: &'a str,
    pub content_key: Option<&'a str>,
    pub duration: f64,
    pub fast_conversion: bool,
    pub download_encoder: Option<String>,
    pub max_bytes: f64,
    pub cancel: Option<Arc<AtomicBool>>,
    pub runner: &'a dyn ProcessRunner,
    pub platform: &'a str,
    pub arch: &'a str,
    pub on_progress: Option<Box<dyn FnMut(f64) + 'b>>,
    pub on_phase: Option<Box<dyn FnMut(&str, Option<&str>, Option<f64>) + 'b>>,
    pub on_output_created: Option<Box<dyn FnMut() + 'b>>,
    pub reserve_output:
        Option<Box<dyn FnMut() -> Result<Box<dyn TranscodeReservation>, PipelineError> + 'b>>,
}

#[derive(Debug, Clone)]
pub struct Bytevc2Result {
    pub codec: String,
    pub size: u64,
    pub encoder: String,
    pub encoder_label: String,
    pub is_hardware: bool,
    pub fast_conversion: bool,
    pub decoder_threads: usize,
    pub hardware_fallback_reason: Option<String>,
}

pub fn bytevc2_notice(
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
    if encoder != "libx264" {
        return "正在使用显卡加速转换".into();
    }
    String::new()
}

pub fn convert_bytevc2(opts: &mut Bytevc2Options<'_, '_>) -> Result<Bytevc2Result, PipelineError> {
    let abort_error = || PipelineError::new("ERR_CANCELED", "已取消 ByteVC2 转码");
    let cancelled = || {
        opts.cancel
            .as_ref()
            .map(|c| c.load(Ordering::SeqCst))
            .unwrap_or(false)
    };
    if cancelled() {
        return Err(abort_error());
    }
    let executable = opts.executable.ok_or_else(|| {
        PipelineError::new(
            "LOCAL_MEDIA_TOOL_ERROR",
            "未找到内置 ByteVC2 解码组件，请重新下载完整版本后重试",
        )
    })?;
    if let Err(message) = validate_content_key(opts.content_key) {
        return Err(PipelineError::new("INVALID_OPTIONS", message));
    }
    if !opts.duration.is_finite()
        || opts.duration <= 0.0
        || opts.max_bytes <= 0.0
        || opts.max_bytes.is_nan()
        || opts.input.is_empty()
        || opts.output.is_empty()
        || opts.input == opts.output
    {
        return Err(PipelineError::new(
            "INVALID_OPTIONS",
            "ByteVC2 视频参数无效",
        ));
    }
    let _ = validate_convert_args(
        opts.executable,
        Some(opts.input),
        Some(opts.output),
        opts.content_key,
        opts.duration,
        opts.max_bytes,
    );
    let _ = json!({});
    if is_transcode_busy(Some("bytevc2")) {
        if let Some(phase) = opts.on_phase.as_mut() {
            phase("queued", None, None);
        }
    }
    let _slot = acquire_transcode_slot_cancellable(
        opts.cancel.clone(),
        Some(hg_media::bytevc2::BYTEVC2_EXCLUSIVE_KEY),
        0,
    )
    .map_err(|_| abort_error())?;
    if cancelled() {
        return Err(abort_error());
    }
    let mut reservation = match opts.reserve_output.as_mut() {
        Some(reserve) => reserve()?,
        None => {
            let res = reserve_owned_output(opts.output)?;
            if let Some(cb) = opts.on_output_created.as_mut() {
                cb();
            }
            res
        }
    };
    let owns_reservation = opts.reserve_output.is_none();
    let progress_slot = RefCell::new(opts.on_progress.take());
    let mut progress_forward = |seconds: f64| {
        if let Some(callback) = progress_slot.borrow_mut().as_deref_mut() {
            callback(seconds);
        }
    };
    let result = (|| -> Result<Bytevc2Result, PipelineError> {
        if cancelled() {
            return Err(abort_error());
        }
        let input_args: Vec<String> = match opts.content_key {
            Some(key) => vec![
                "-decryption_key".into(),
                key.into(),
                "-i".into(),
                opts.input.into(),
            ],
            None => vec!["-i".into(), opts.input.into()],
        };
        let preference = hg_media::bytevc2::bytevc2_encoder_preference(
            opts.fast_conversion,
            opts.download_encoder.as_deref(),
        );
        let force_cpu = preference.force_cpu;
        let preferred_encoders: Option<Vec<String>> = if preference.preferred_encoders.is_empty() {
            None
        } else {
            Some(preference.preferred_encoders.clone())
        };
        let use_hardware_probe = preference.use_hardware_probe;
        let hardware = if use_hardware_probe {
            pick_hardware_encoder_preferred(
                opts.runner,
                executable,
                opts.platform,
                &input_args,
                preferred_encoders.as_deref(),
                opts.cancel.clone(),
                12000,
            )
        } else {
            None
        };
        if cancelled() {
            return Err(abort_error());
        }
        let hardware_encoder = if force_cpu {
            None
        } else if use_hardware_probe {
            hardware
        } else if opts.platform == "darwin" && opts.arch == "arm64" {
            Some("h264_videotoolbox".into())
        } else {
            None
        };
        let encoders: Vec<String> = match hardware_encoder {
            Some(enc) => vec![enc, "libx264".into()],
            None => vec!["libx264".into()],
        };
        let decoder_threads = if use_hardware_probe { 4 } else { 2 };
        let mut hardware_fallback_reason: Option<String> =
            if use_hardware_probe && encoders.len() == 1 {
                Some("unavailable".into())
            } else {
                None
            };
        for encoder in encoders {
            if cancelled() {
                return Err(abort_error());
            }
            let is_hardware = is_hardware_encoder_name(&encoder);
            let encoder_label = hardware_encoder_label(&encoder);
            if let Some(phase) = opts.on_phase.as_mut() {
                phase("transcoding", Some(&encoder), Some(opts.duration));
            }
            let video_args: Vec<String> = if use_hardware_probe && encoder != "libx264" {
                hardware_encoder_args(&encoder)
                    .map_err(|e| PipelineError::new("INVALID_OPTIONS", e))?
            } else if encoder == "h264_videotoolbox" {
                [
                    "-c:v",
                    encoder.as_str(),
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
                "-threads:v".into(),
                decoder_threads.to_string(),
            ];
            args.extend(hardware_encoder_input_args(&encoder));
            args.extend(input_args.clone());
            args.extend(["-map".into(), "0:v:0".into(), "-map".into(), "0:a?".into()]);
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
            if opts.max_bytes.is_finite() {
                args.extend(["-fs".into(), format!("{}", opts.max_bytes)]);
            }
            args.extend(["-f".into(), "mp4".into(), opts.output.into()]);
            let output = run_media_process(
                opts.runner,
                executable,
                &args,
                opts.platform,
                opts.cancel.clone(),
                Some(&mut progress_forward),
                "无法启动内置 ByteVC2 解码组件",
            )?;
            if cancelled() || output.cancelled {
                return Err(abort_error());
            }
            if output.code != Some(0) {
                let terminal = is_terminal_transcode_diagnostic(&output.stderr);
                let hardware_failure = encoder != "libx264"
                    && !terminal
                    && is_hardware_encoder_failure(&output.stderr);
                if encoder != "libx264" && hardware_failure {
                    hardware_fallback_reason = Some("encoder-failed".into());
                    reservation.check()?;
                    let _ = OpenOptions::new()
                        .write(true)
                        .truncate(true)
                        .open(opts.output);
                    if let Some(progress) = progress_slot.borrow_mut().as_deref_mut() {
                        progress(0.0);
                    }
                    continue;
                }
                return Err(PipelineError::new(
                    "BYTEVC2_CONVERSION_FAILED",
                    "ByteVC2 转码失败，请重新获取片源后重试",
                ));
            }
            reservation.check()?;
            let size = fs::metadata(opts.output).map(|m| m.len()).unwrap_or(0);
            if size as f64 >= opts.max_bytes {
                if encoder != "libx264" {
                    hardware_fallback_reason = Some("output-too-large".into());
                    reservation.check()?;
                    let _ = OpenOptions::new()
                        .write(true)
                        .truncate(true)
                        .open(opts.output);
                    if let Some(progress) = progress_slot.borrow_mut().as_deref_mut() {
                        progress(0.0);
                    }
                    continue;
                }
                return Err(PipelineError::new(
                    "MEDIA_TOO_LARGE",
                    "本集转码后过大，请下载后播放",
                ));
            }
            let seconds = hg_media::hardware::parse_progress_seconds(&output.stdout)
                .last()
                .copied()
                .unwrap_or(0.0);
            if size == 0 || seconds < opts.duration - 1.0 {
                return Err(PipelineError::message("ByteVC2 转码结果不完整，请重试本集"));
            }
            return Ok(Bytevc2Result {
                codec: "h264".into(),
                size,
                encoder,
                encoder_label,
                is_hardware,
                fast_conversion: opts.fast_conversion,
                decoder_threads,
                hardware_fallback_reason: if is_hardware {
                    None
                } else {
                    hardware_fallback_reason
                },
            });
        }
        Err(PipelineError::new(
            "BYTEVC2_CONVERSION_FAILED",
            "ByteVC2 转码失败，请重新获取片源后重试",
        ))
    })();
    match result {
        Ok(success) => {
            if owns_reservation {
                reservation.close();
            }
            Ok(success)
        }
        Err(error) => {
            let _ = reservation.remove();
            if owns_reservation {
                reservation.close();
            }
            Err(error)
        }
    }
}

// ===================== Unified publish pipeline =====================

#[allow(clippy::type_complexity)]
pub struct FinalizeOptions<'a, 'b> {
    pub source_file: &'a str,
    pub transcoded_path: &'a str,
    pub final_path: &'a str,
    pub target_codec: &'a str,
    pub quality: &'a str,
    pub allow_lower_quality: bool,
    pub strict_quality: bool,
    pub expected_duration: f64,
    pub fast_conversion: bool,
    pub download_encoder: Option<String>,
    pub ffmpeg: Option<&'a str>,
    pub ffprobe: Option<&'a str>,
    pub runner: &'a dyn ProcessRunner,
    pub platform: &'a str,
    pub arch: &'a str,
    pub cancel: Option<Arc<AtomicBool>>,
    pub check_source: Option<Box<dyn FnMut() -> Result<(), String> + 'b>>,
    pub check_transcoded: Option<Box<dyn FnMut() -> Result<(), String> + 'b>>,
    pub on_quality_notice: Option<Box<dyn FnMut(&str) + 'b>>,
    pub on_progress: Option<Box<dyn FnMut(f64, &str) + 'b>>,
    pub reserve_transcoded:
        Option<Box<dyn FnMut() -> Result<Box<dyn TranscodeReservation>, PipelineError> + 'b>>,
}

#[derive(Debug, Clone)]
pub struct FinalizeResult {
    pub quality: String,
    pub codec: String,
    pub duration: f64,
    pub transcoded: bool,
    pub encoder: Option<String>,
    pub size: u64,
    pub quality_notice: String,
}

fn lower_quality_notice(allow_lower: bool, quality: &str, pixels: f64) -> String {
    if !allow_lower || pixels <= 0.0 {
        return String::new();
    }
    let selected = quality.trim_end_matches('p').parse::<f64>().ok();
    if selected.map(|s| pixels < s).unwrap_or(false) {
        format!(
            "正在下载更低质量片源：{}P（原选 {}）",
            pixels as i64,
            quality.to_uppercase()
        )
    } else {
        String::new()
    }
}

/// Mirrors `unifyCodecAndPublish`: verifies source quality/decode, warns on
/// lower-than-selected quality when allowed, unifies codec when mismatched and
/// publishes exclusively to the final path.
pub fn finalize_media_file(
    opts: &mut FinalizeOptions<'_, '_>,
) -> Result<FinalizeResult, PipelineError> {
    let cancel = opts.cancel.clone();
    let cancelled = || {
        cancel
            .as_ref()
            .map(|c| c.load(Ordering::SeqCst))
            .unwrap_or(false)
    };
    let target = normalize_download_codec(Some(opts.target_codec))
        .map_err(|e| PipelineError::new("INVALID_OPTIONS", e))?;
    let selected_quality = normalize_download_quality(Some(opts.quality))
        .map_err(|e| PipelineError::new("INVALID_OPTIONS", e))?;
    let check_quality: &'static str = if opts.strict_quality || !opts.allow_lower_quality {
        selected_quality
    } else {
        "auto"
    };
    let source_file = opts.source_file.to_string();
    let transcoded_path = opts.transcoded_path.to_string();
    let final_path = opts.final_path.to_string();
    let expected_duration = opts.expected_duration;
    let fast_conversion = opts.fast_conversion;
    let download_encoder = opts.download_encoder.clone();
    let platform = opts.platform.to_string();
    let arch = opts.arch.to_string();
    let tools = QualityTools {
        runner: opts.runner,
        ffprobe: opts.ffprobe,
        ffmpeg: opts.ffmpeg,
        cancel: cancel.clone(),
        platform: opts.platform,
    };
    let source_verified = verify_download_quality(
        &source_file,
        check_quality,
        false,
        true,
        expected_duration,
        &tools,
    )?;
    let pixels = source_verified.width.min(source_verified.height);
    let notice = lower_quality_notice(
        opts.allow_lower_quality && !opts.strict_quality,
        selected_quality,
        pixels,
    );
    if let Some(mut callback) = opts.on_quality_notice.take() {
        callback(&notice);
    }
    let actual_codec = source_verified.codec.trim().to_string();
    let matches = target == "auto"
        || actual_codec.is_empty()
        || download_codec_matches(Some(&actual_codec), Some(&target)).unwrap_or(false);
    if matches {
        if let Some(mut check) = opts.check_source.take() {
            check().map_err(|e| PipelineError::new("ERR_DOWNLOAD", e))?;
        }
        if cancelled() {
            return Err(PipelineError::new("ERR_CANCELED", "已取消"));
        }
        let size = publish_download_file(&source_file, &final_path)?;
        return Ok(FinalizeResult {
            quality: source_verified.quality,
            codec: actual_codec,
            duration: source_verified.duration,
            transcoded: false,
            encoder: None,
            size,
            quality_notice: notice,
        });
    }
    let ffmpeg = opts.ffmpeg.ok_or_else(|| {
        PipelineError::new(
            "LOCAL_MEDIA_TOOL_ERROR",
            "视频转码工具不可用，请修复安装后重试",
        )
    })?;
    let total_duration = if expected_duration > 0.0 {
        expected_duration
    } else {
        source_verified.duration
    };
    let label = download_codec_label(Some(&target))
        .unwrap_or("H.264")
        .to_string();
    let transcode_result = {
        let progress_slot = RefCell::new(opts.on_progress.take());
        let notice_slot = RefCell::new(String::new());
        let progress_ref = &progress_slot;
        let notice_ref = &notice_slot;
        let normalized_pref = download_encoder
            .as_deref()
            .filter(|value| !value.is_empty())
            .and_then(|value| normalize_download_encoder(Some(value)).ok());
        let requested_hardware = match normalized_pref.as_deref() {
            Some(pref) => pref != "cpu",
            None => fast_conversion,
        };
        let requested_specific_gpu = normalized_pref
            .as_deref()
            .map(|pref| pref != "auto" && pref != "cpu")
            .unwrap_or(false);
        let target_for_notice = target.clone();
        let download_encoder_for_notice = normalized_pref.clone().unwrap_or_else(|| {
            if fast_conversion {
                "auto".to_string()
            } else {
                "cpu".to_string()
            }
        });
        let mut hardware_fallback_reason: Option<&'static str> = None;
        let mut seen_hardware = false;
        let phase_cb = Box::new(
            move |phase: &str, encoder: Option<&str>, _target_codec: Option<&str>| {
                let encoder_name = encoder.unwrap_or("");
                let is_hardware = is_hardware_encoder_name(encoder_name);
                if phase == "transcoding" {
                    if is_hardware {
                        seen_hardware = true;
                    } else if requested_hardware {
                        if seen_hardware {
                            hardware_fallback_reason = Some("encoder-failed");
                        } else if hardware_fallback_reason.is_none() {
                            hardware_fallback_reason = Some("unavailable");
                        }
                    }
                }
                let effective_reason = if is_hardware {
                    None
                } else {
                    hardware_fallback_reason
                };
                let encoder_label = if encoder_name.is_empty() {
                    None
                } else {
                    Some(hardware_encoder_label(encoder_name))
                };
                let text = format_transcode_notice(
                    &target_for_notice,
                    phase,
                    is_hardware,
                    encoder_label.as_deref(),
                    if encoder_name.is_empty() {
                        None
                    } else {
                        Some(encoder_name)
                    },
                    effective_reason,
                    requested_specific_gpu,
                    Some(download_encoder_for_notice.as_str()),
                );
                *notice_ref.borrow_mut() = text.clone();
                if let Some(progress) = progress_ref.borrow_mut().as_deref_mut() {
                    progress(0.0, &text);
                }
            },
        );
        let unified_progress = Box::new(move |seconds: f64| {
            let text = notice_ref.borrow().clone();
            if let Some(progress) = progress_ref.borrow_mut().as_deref_mut() {
                progress(seconds, &text);
            }
        });
        let reserve = opts.reserve_transcoded.take();
        let mut transcode_opts = TranscodeOptions {
            executable: Some(ffmpeg),
            input: &source_file,
            output: &transcoded_path,
            target_codec: &target,
            duration: total_duration,
            fast_conversion,
            download_encoder: download_encoder.clone(),
            cancel: cancel.clone(),
            runner: opts.runner,
            platform: &platform,
            arch: &arch,
            on_progress: Some(unified_progress),
            on_phase: Some(phase_cb),
            reserve_output: reserve,
        };
        transcode_download_codec(&mut transcode_opts)
    };
    let transcode_result = match transcode_result {
        Ok(result) => result,
        Err(error) => {
            let _ = fs::remove_file(&transcoded_path);
            return Err(error);
        }
    };
    let unified = match verify_download_quality(
        &transcoded_path,
        check_quality,
        false,
        true,
        expected_duration,
        &tools,
    ) {
        Ok(v) => v,
        Err(error) => {
            let _ = fs::remove_file(&transcoded_path);
            return Err(error);
        }
    };
    if !unified.codec.is_empty()
        && !download_codec_matches(Some(&unified.codec), Some(&target)).unwrap_or(false)
    {
        let actual = unified.codec.clone();
        let _ = fs::remove_file(&transcoded_path);
        return Err(PipelineError::message(format!(
            "统一编码校验失败：实际编码为 {actual}，未达到 {label}"
        )));
    }
    if let Some(mut check) = opts.check_transcoded.take() {
        if let Err(error) = check() {
            let _ = fs::remove_file(&transcoded_path);
            return Err(PipelineError::new("ERR_DOWNLOAD", error));
        }
    }
    if cancelled() {
        let _ = fs::remove_file(&transcoded_path);
        return Err(PipelineError::new("ERR_CANCELED", "已取消"));
    }
    let size = match publish_download_file(&transcoded_path, &final_path) {
        Ok(size) => size,
        Err(error) => {
            let _ = fs::remove_file(&transcoded_path);
            return Err(error);
        }
    };
    Ok(FinalizeResult {
        quality: unified.quality,
        codec: unified.codec,
        duration: unified.duration,
        transcoded: true,
        encoder: Some(transcode_result.encoder),
        size,
        quality_notice: notice,
    })
}

fn content_key_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^[a-f\d]{32}$").unwrap())
}

/// Convenience wrapper for CENC decryption errors on the download pipeline.
/// Uses the shared media-tool semaphore and bounded threads, matching
/// `decryptContentKeyFile` in `main.js`.
pub fn decrypt_content_key_download(
    runner: &dyn ProcessRunner,
    ffmpeg: Option<&str>,
    input: &str,
    output: &str,
    content_key: &str,
    cancel: Option<Arc<AtomicBool>>,
    mut cleanup: impl FnMut() -> Result<(), String>,
) -> Result<(), PipelineError> {
    if !content_key_regex().is_match(content_key) {
        return Err(PipelineError::message("片源解密密钥格式无效"));
    }
    let cancelled = || {
        cancel
            .as_ref()
            .map(|flag| flag.load(Ordering::SeqCst))
            .unwrap_or(false)
    };
    if cancelled() {
        return Err(PipelineError::message("已取消媒体解密"));
    }
    let executable = ffmpeg.ok_or_else(|| {
        PipelineError::message(
            "未找到内置 FFmpeg，无法准备该片源。请重新下载完整发行包并运行；若已自行安装 FFmpeg，请完全退出软件后重启再试",
        )
    })?;
    let _slot = match acquire_media_tool_slot(cancel.as_deref()) {
        Ok(guard) => guard,
        Err(()) => return Err(PipelineError::message("已取消媒体解密")),
    };
    let env = local_media_env(
        &std::env::vars().collect(),
        executable,
        if cfg!(target_os = "linux") {
            "linux"
        } else {
            ""
        },
    );
    let out = runner.run(
        executable,
        &decrypt_content_key_args_bounded(input, output, content_key),
        Some(&env),
        0,
        cancel.clone(),
    );
    let result: Result<(), String> = if out.cancelled || cancelled() {
        Err("已取消媒体解密".into())
    } else if out.spawn_error.is_some() {
        Err("无法启动内置 FFmpeg".into())
    } else if out.code != Some(0) {
        Err(format!(
            "媒体解密失败（FFmpeg 退出码 {}），请重新获取片源后重试",
            out.code.unwrap_or(-1)
        ))
    } else {
        let size = fs::metadata(output).map(|meta| meta.len()).unwrap_or(0);
        if size == 0 {
            Err("媒体解密没有生成可用文件".into())
        } else {
            Ok(())
        }
    };
    if let Err(message) = result {
        let _ = cleanup();
        return Err(PipelineError::message(message));
    }
    Ok(())
}

pub fn download_error_to_pipeline(error: DownloadError) -> PipelineError {
    PipelineError::new(&error.code, error.message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merge_plan::build_merge_plan;
    use hg_media::ffmpeg::ProcessRunner;
    use std::collections::HashMap;
    use std::sync::Mutex;

    static SERIAL_TEST: Mutex<()> = Mutex::new(());

    fn serial_guard() -> std::sync::MutexGuard<'static, ()> {
        SERIAL_TEST.lock().unwrap_or_else(|p| p.into_inner())
    }

    struct MockRunner {
        calls: Mutex<Vec<(String, Vec<String>)>>,
        outputs: Mutex<Vec<ProcessOutput>>,
        output_file: Mutex<Option<String>>,
        write_bytes: usize,
    }

    impl MockRunner {
        fn new(outputs: Vec<ProcessOutput>) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                outputs: Mutex::new(outputs),
                output_file: Mutex::new(None),
                write_bytes: 0,
            }
        }
        fn writing(outputs: Vec<ProcessOutput>, output_file: &str, bytes: usize) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                outputs: Mutex::new(outputs),
                output_file: Mutex::new(Some(output_file.to_string())),
                write_bytes: bytes,
            }
        }
    }

    impl ProcessRunner for MockRunner {
        fn run(
            &self,
            executable: &str,
            args: &[String],
            _env: Option<&HashMap<String, String>>,
            _timeout: u64,
            _cancel: Option<Arc<AtomicBool>>,
        ) -> ProcessOutput {
            self.calls
                .lock()
                .unwrap()
                .push((executable.to_string(), args.to_vec()));
            if let Some(out) = self.output_file.lock().unwrap().clone() {
                if args.last().map(|last| last == &out).unwrap_or(false) {
                    let _ = fs::write(&out, vec![2u8; self.write_bytes]);
                }
            }
            let mut outputs = self.outputs.lock().unwrap();
            if outputs.is_empty() {
                return ProcessOutput::default();
            }
            if outputs.len() == 1 {
                outputs[0].clone()
            } else {
                outputs.remove(0)
            }
        }
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hg-pipeline-{}-{}-{}",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn probe_json(w: u64, h: u64, codec: &str, duration: &str) -> String {
        json!({
            "streams": [{"codec_type":"video","codec_name":codec,"codec_tag_string":"avc1","profile":"High",
                "width":w,"height":h,"pix_fmt":"yuv420p","r_frame_rate":"30/1","time_base":"1/90000","bit_rate":"2000000"}],
            "format": {"duration": duration, "bit_rate": "2000000", "size": "1000"}
        }).to_string()
    }

    #[test]
    fn verify_quality_enforces_size_declaration_and_decode_checks() {
        let _serial = serial_guard();
        let runner = MockRunner::new(vec![ProcessOutput {
            code: Some(0),
            stdout: probe_json(1080, 1920, "h264", "60"),
            ..Default::default()
        }]);
        let tools = QualityTools {
            runner: &runner,
            ffprobe: Some("/ffprobe"),
            ffmpeg: None,
            cancel: None,
            platform: "linux",
        };
        let ok =
            verify_download_quality("/tmp/a.mp4", "1080p", false, false, 60.0, &tools).unwrap();
        assert_eq!(ok.quality, "1080p");
        assert_eq!(ok.codec, "h264");
        // Below requested quality fails with exact prefix/message.
        let low_runner = MockRunner::new(vec![ProcessOutput {
            code: Some(0),
            stdout: probe_json(720, 1280, "h264", "60"),
            ..Default::default()
        }]);
        let tools_low = QualityTools {
            runner: &low_runner,
            ffprobe: Some("/ffprobe"),
            ffmpeg: None,
            cancel: None,
            platform: "linux",
        };
        let err = verify_download_quality("/tmp/a.mp4", "1080p", true, false, 0.0, &tools_low)
            .unwrap_err();
        assert!(err
            .message
            .starts_with("已有本地文件实际为 720P（720×1280），不满足 1080P；文件已保留"));
        // Corrupt / missing video stream.
        let broken = MockRunner::new(vec![ProcessOutput {
            code: Some(0),
            stdout: "{\"streams\":[]}".into(),
            ..Default::default()
        }]);
        let tools_broken = QualityTools {
            runner: &broken,
            ffprobe: Some("/ffprobe"),
            ffmpeg: None,
            cancel: None,
            platform: "linux",
        };
        assert!(
            verify_download_quality("/tmp/a.mp4", "auto", true, false, 0.0, &tools_broken)
                .unwrap_err()
                .message
                .contains("有效视频轨")
        );
        // Declared duration mismatch.
        let short = MockRunner::new(vec![ProcessOutput {
            code: Some(0),
            stdout: probe_json(1080, 1920, "h264", "1"),
            ..Default::default()
        }]);
        let tools_short = QualityTools {
            runner: &short,
            ffprobe: Some("/ffprobe"),
            ffmpeg: None,
            cancel: None,
            platform: "linux",
        };
        let err = verify_download_quality("/tmp/a.mp4", "auto", false, false, 60.0, &tools_short)
            .unwrap_err();
        assert!(err.message.contains("短于片源声明"));
        // Missing tool error.
        let tools_none = QualityTools {
            runner: &runner,
            ffprobe: None,
            ffmpeg: None,
            cancel: None,
            platform: "linux",
        };
        assert_eq!(
            verify_download_quality("/tmp/a.mp4", "auto", false, false, 0.0, &tools_none)
                .unwrap_err()
                .code,
            "LOCAL_MEDIA_TOOL_ERROR"
        );
        // Decode verification error mapping.
        let decode_fail = MockRunner::new(vec![
            ProcessOutput {
                code: Some(0),
                stdout: probe_json(1080, 1920, "h264", "60"),
                ..Default::default()
            },
            ProcessOutput {
                code: Some(1),
                stderr: "bad".into(),
                ..Default::default()
            },
        ]);
        let tools_decode = QualityTools {
            runner: &decode_fail,
            ffprobe: Some("/ffprobe"),
            ffmpeg: Some("/ffmpeg"),
            cancel: None,
            platform: "linux",
        };
        assert_eq!(
            verify_download_quality("/tmp/a.mp4", "auto", false, true, 0.0, &tools_decode)
                .unwrap_err()
                .code,
            "MEDIA_DECODE_ERROR"
        );
    }

    #[test]
    fn publish_is_exclusive_and_cleans_partial_destination() {
        let dir = temp_dir("publish");
        let src = dir.join("src.mp4");
        let dst = dir.join("dst.mp4");
        fs::write(&src, b"video-bytes").unwrap();
        assert_eq!(
            publish_download_file(src.to_str().unwrap(), dst.to_str().unwrap()).unwrap(),
            11
        );
        assert_eq!(fs::read(&dst).unwrap(), b"video-bytes");
        let err = publish_download_file(src.to_str().unwrap(), dst.to_str().unwrap()).unwrap_err();
        assert_eq!(err.code, "EEXIST");
        assert_eq!(fs::read(&dst).unwrap(), b"video-bytes");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn transcode_matches_software_args_writes_output_and_reports_progress() {
        let _serial = serial_guard();
        let dir = temp_dir("transcode");
        let input = dir.join("in.mp4");
        let output = dir.join("out.mp4");
        fs::write(&input, b"in").unwrap();
        let runner = MockRunner::writing(
            vec![ProcessOutput {
                code: Some(0),
                stdout: "out_time_us=60000000\n".into(),
                ..Default::default()
            }],
            output.to_str().unwrap(),
            120_000,
        );
        let progress = std::rc::Rc::new(RefCell::new(Vec::new()));
        let phases = std::rc::Rc::new(RefCell::new(Vec::new()));
        let progress_sink = progress.clone();
        let phases_sink = phases.clone();
        let mut opts = TranscodeOptions {
            executable: Some("/ffmpeg"),
            input: input.to_str().unwrap(),
            output: output.to_str().unwrap(),
            target_codec: "h264",
            duration: 60.0,
            fast_conversion: false,
            download_encoder: None,
            cancel: None,
            runner: &runner,
            platform: "linux",
            arch: "x64",
            on_progress: Some(Box::new(move |seconds| {
                progress_sink.borrow_mut().push(seconds)
            })),
            on_phase: Some(Box::new(move |phase, encoder, target| {
                phases_sink.borrow_mut().push((
                    phase.to_string(),
                    encoder.map(|s| s.to_string()),
                    target.map(|s| s.to_string()),
                ))
            })),
            reserve_output: None,
        };
        let result = transcode_download_codec(&mut opts).unwrap();
        opts.on_progress = None;
        opts.on_phase = None;
        assert_eq!(result.codec, "h264");
        assert_eq!(result.encoder, "libx264");
        assert!(result.size > 0);
        assert_eq!(*progress.borrow(), vec![60.0]);
        assert!(phases
            .borrow()
            .iter()
            .any(|phase| phase.0 == "transcoding" && phase.1.as_deref() == Some("libx264")));
        let calls = runner.calls.lock().unwrap();
        let args = &calls[0].1;
        assert_eq!(&args[..4], &["-y", "-hide_banner", "-loglevel", "error"]);
        assert!(args.contains(&"file,pipe".to_string()));
        assert!(args.contains(&"-x264-params".to_string()));
        assert_eq!(args.last().unwrap(), output.to_str().unwrap());
        // auto rejects.
        opts.target_codec = "auto";
        assert_eq!(
            transcode_download_codec(&mut opts).unwrap_err().message,
            "无需对自动编码执行转码"
        );
        // target hevc uses libx265 when no hardware.
        opts.target_codec = "hevc";
        opts.executable = Some("/ffmpeg-hevc-libx265-test");
        opts.on_progress = None;
        opts.on_phase = None;
        let _ = fs::remove_file(&output);
        let runner2 = MockRunner::writing(
            vec![
                ProcessOutput {
                    code: Some(0),
                    stdout: " V..... libx264 H.264\n V..... libx265 HEVC\n".into(),
                    ..Default::default()
                },
                ProcessOutput {
                    code: Some(0),
                    stdout: "out_time_us=60000000\n".into(),
                    ..Default::default()
                },
            ],
            output.to_str().unwrap(),
            120_000,
        );
        opts.runner = &runner2;
        let res = transcode_download_codec(&mut opts).unwrap();
        assert_eq!(res.encoder, "libx265");
        let hevc_calls = runner2.calls.lock().unwrap();
        assert!(hevc_calls
            .iter()
            .any(|c| c.1.contains(&"-encoders".to_string())));
        assert!(hevc_calls
            .iter()
            .any(|c| c.1.contains(&"libx265".to_string())));
        // Missing executable error.
        opts.executable = None;
        assert_eq!(
            transcode_download_codec(&mut opts).unwrap_err().message,
            "视频转码工具不可用，请修复安装后重试"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn transcode_hardware_failure_falls_back_to_software_and_retries() {
        let _serial = serial_guard();
        let dir = temp_dir("hwfallback");
        let input = dir.join("in.mp4");
        let output = dir.join("out.mp4");
        fs::write(&input, b"in").unwrap();
        // First call lists encoders, second is probe input/trial, third hardware transcode fails, fourth software succeeds.
        let runner = MockRunner::writing(
            vec![
                ProcessOutput {
                    code: Some(0),
                    stdout: " V..... h264_nvenc\n V..... libx264\n".into(),
                    ..Default::default()
                },
                ProcessOutput {
                    code: Some(0),
                    stdout: "frame= 12\n".into(),
                    ..Default::default()
                },
                ProcessOutput {
                    code: Some(1),
                    stderr: "Unknown encoder h264_nvenc".into(),
                    ..Default::default()
                },
                ProcessOutput {
                    code: Some(0),
                    stdout: "out_time_us=60000000\n".into(),
                    ..Default::default()
                },
            ],
            output.to_str().unwrap(),
            120_000,
        );
        let mut opts = TranscodeOptions {
            executable: Some("/ffmpeg"),
            input: input.to_str().unwrap(),
            output: output.to_str().unwrap(),
            target_codec: "h264",
            duration: 60.0,
            fast_conversion: true,
            download_encoder: None,
            cancel: None,
            runner: &runner,
            platform: "linux",
            arch: "x64",
            on_progress: None,
            on_phase: None,
            reserve_output: None,
        };
        let result = transcode_download_codec(&mut opts).unwrap();
        assert_eq!(result.encoder, "libx264");
        let calls = runner.calls.lock().unwrap();
        assert!(calls
            .iter()
            .any(|c| c.1.contains(&"h264_nvenc".to_string())));
        assert!(calls.iter().any(|c| c.1.contains(&"libx264".to_string())));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bytevc2_conversion_validates_progress_and_output_limits() {
        let _serial = serial_guard();
        let dir = temp_dir("bytevc2");
        let input = dir.join("in.mp4");
        let output = dir.join("decoded.mp4");
        fs::write(&input, b"in").unwrap();
        let runner = MockRunner::writing(
            vec![ProcessOutput {
                code: Some(0),
                stdout: "out_time_us=12000000\n".into(),
                ..Default::default()
            }],
            output.to_str().unwrap(),
            120_000,
        );
        let mut opts = Bytevc2Options {
            executable: Some("/librempeg"),
            input: input.to_str().unwrap(),
            output: output.to_str().unwrap(),
            content_key: Some(&"a".repeat(32)),
            duration: 12.0,
            fast_conversion: false,
            download_encoder: None,
            max_bytes: f64::INFINITY,
            cancel: None,
            runner: &runner,
            platform: "linux",
            arch: "x64",
            on_progress: None,
            on_phase: None,
            on_output_created: None,
            reserve_output: None,
        };
        let result = convert_bytevc2(&mut opts).unwrap();
        assert_eq!(result.codec, "h264");
        assert_eq!(result.encoder, "libx264");
        let calls = runner.calls.lock().unwrap();
        assert!(calls[0].1.contains(&"-decryption_key".to_string()));
        assert!(!calls[0].1.contains(&"-fs".to_string()));
        // Invalid key.
        opts.content_key = Some("bad");
        assert_eq!(
            convert_bytevc2(&mut opts).unwrap_err().message,
            "片源解密密钥格式无效"
        );
        // Missing executable.
        opts.content_key = None;
        opts.executable = None;
        assert!(convert_bytevc2(&mut opts)
            .unwrap_err()
            .message
            .contains("未找到内置 ByteVC2"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finalize_publishes_directly_when_codec_matches_and_transcodes_when_needed() {
        let _serial = serial_guard();
        let dir = temp_dir("finalize");
        let source = dir.join("source.mp4");
        let transcoded = dir.join("transcoded.mp4");
        fs::write(&source, b"source-media").unwrap();
        let final_path = dir.join("final.mp4");
        let runner = MockRunner::new(vec![
            ProcessOutput {
                code: Some(0),
                stdout: probe_json(1080, 1920, "h264", "60"),
                ..Default::default()
            },
            ProcessOutput {
                code: Some(0),
                ..Default::default()
            }, // decode verify
        ]);
        let notices = std::rc::Rc::new(RefCell::new(Vec::new()));
        let notices_sink = notices.clone();
        let mut opts = FinalizeOptions {
            source_file: source.to_str().unwrap(),
            transcoded_path: transcoded.to_str().unwrap(),
            final_path: final_path.to_str().unwrap(),
            target_codec: "h264",
            quality: "auto",
            allow_lower_quality: false,
            strict_quality: false,
            expected_duration: 0.0,
            fast_conversion: false,
            download_encoder: None,
            ffmpeg: Some("/ffmpeg"),
            ffprobe: Some("/ffprobe"),
            runner: &runner,
            platform: "linux",
            arch: "x64",
            cancel: None,
            check_source: None,
            check_transcoded: None,
            on_quality_notice: Some(Box::new(move |notice| {
                notices_sink.borrow_mut().push(notice.to_string())
            })),
            on_progress: None,
            reserve_transcoded: None,
        };
        let result = finalize_media_file(&mut opts).unwrap();
        opts.on_quality_notice = None;
        assert!(!result.transcoded);
        assert_eq!(result.quality, "1080p");
        assert_eq!(fs::read(&final_path).unwrap(), b"source-media");
        assert_eq!(*notices.borrow(), vec![String::new()]);
        // Lower quality allowed emits notice and still publishes.
        let source2 = dir.join("source2.mp4");
        let final2 = dir.join("final2.mp4");
        fs::write(&source2, b"low").unwrap();
        let runner2 = MockRunner::new(vec![
            ProcessOutput {
                code: Some(0),
                stdout: probe_json(720, 1280, "h264", "60"),
                ..Default::default()
            },
            ProcessOutput {
                code: Some(0),
                ..Default::default()
            },
        ]);
        let mut opts2 = FinalizeOptions {
            source_file: source2.to_str().unwrap(),
            transcoded_path: transcoded.to_str().unwrap(),
            final_path: final2.to_str().unwrap(),
            target_codec: "h264",
            quality: "1080p",
            allow_lower_quality: true,
            strict_quality: false,
            expected_duration: 0.0,
            fast_conversion: false,
            download_encoder: None,
            ffmpeg: Some("/ffmpeg"),
            ffprobe: Some("/ffprobe"),
            runner: &runner2,
            platform: "linux",
            arch: "x64",
            cancel: None,
            check_source: None,
            check_transcoded: None,
            on_quality_notice: None,
            on_progress: None,
            reserve_transcoded: None,
        };
        let result2 = finalize_media_file(&mut opts2).unwrap();
        assert_eq!(result2.quality, "720p");
        assert_eq!(
            result2.quality_notice,
            "正在下载更低质量片源：720P（原选 1080P）"
        );
        assert!(!result2.transcoded);
        // Mismatched codec transcodes to H.264 then verifies and publishes.
        let source3 = dir.join("source3.mp4");
        let final3 = dir.join("final3.mp4");
        let transcoded3 = dir.join("transcoded3.mp4");
        fs::write(&source3, b"hevc-source").unwrap();
        let runner3 = MockRunner::writing(
            vec![
                ProcessOutput {
                    code: Some(0),
                    stdout: probe_json(1080, 1920, "hevc", "60"),
                    ..Default::default()
                },
                ProcessOutput {
                    code: Some(0),
                    ..Default::default()
                }, // source decode verify
                ProcessOutput {
                    code: Some(0),
                    stdout: "out_time_us=60000000\n".into(),
                    ..Default::default()
                }, // transcode
                ProcessOutput {
                    code: Some(0),
                    stdout: probe_json(1080, 1920, "h264", "60"),
                    ..Default::default()
                }, // unified probe
                ProcessOutput {
                    code: Some(0),
                    ..Default::default()
                }, // unified decode
            ],
            transcoded3.to_str().unwrap(),
            200_000,
        );
        let progress_texts = std::rc::Rc::new(RefCell::new(Vec::<String>::new()));
        let progress_sink = progress_texts.clone();
        let mut opts3 = FinalizeOptions {
            source_file: source3.to_str().unwrap(),
            transcoded_path: transcoded3.to_str().unwrap(),
            final_path: final3.to_str().unwrap(),
            target_codec: "h264",
            quality: "auto",
            allow_lower_quality: false,
            strict_quality: false,
            expected_duration: 0.0,
            fast_conversion: false,
            download_encoder: None,
            ffmpeg: Some("/ffmpeg"),
            ffprobe: Some("/ffprobe"),
            runner: &runner3,
            platform: "linux",
            arch: "x64",
            cancel: None,
            check_source: None,
            check_transcoded: None,
            on_quality_notice: None,
            on_progress: Some(Box::new(move |_seconds, text| {
                progress_sink.borrow_mut().push(text.to_string());
            })),
            reserve_transcoded: None,
        };
        let result3 = finalize_media_file(&mut opts3).unwrap();
        assert!(result3.transcoded);
        assert_eq!(result3.codec, "h264");
        assert_eq!(result3.encoder.as_deref(), Some("libx264"));
        assert_eq!(fs::read(&final3).unwrap().len(), 200_000);
        assert!(progress_texts.borrow().iter().any(|text| {
            text == "视频已下载，正在使用 CPU 统一编码为 H.264（便于无损合并）"
        }));
        let _ = build_merge_plan(&[] as &[Value], false).err();
        let _ = fs::remove_dir_all(&dir);
    }

    struct BlockingState {
        active: usize,
        max_active: usize,
        released: bool,
    }

    struct BlockingRunner {
        state: Arc<(Mutex<BlockingState>, std::sync::Condvar)>,
    }

    impl ProcessRunner for BlockingRunner {
        fn run(
            &self,
            _executable: &str,
            args: &[String],
            _env: Option<&HashMap<String, String>>,
            _timeout: u64,
            _cancel: Option<Arc<AtomicBool>>,
        ) -> ProcessOutput {
            let output_path = args.last().cloned().unwrap_or_default();
            {
                let (lock, cv) = &*self.state;
                let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
                guard.active += 1;
                guard.max_active = guard.max_active.max(guard.active);
                cv.notify_all();
                while !guard.released {
                    guard = cv.wait(guard).unwrap_or_else(|p| p.into_inner());
                }
                guard.active -= 1;
                cv.notify_all();
            }
            let _ = fs::write(&output_path, vec![7u8; 256]);
            ProcessOutput {
                code: Some(0),
                stdout: "out_time_us=60000000\n".into(),
                ..Default::default()
            }
        }
    }

    #[test]
    fn max_concurrent_transcodes_normalize_and_schedule_multiple_pipeline_runs() {
        let _serial = serial_guard();
        assert_eq!(
            hg_media::transcode::normalize_max_concurrent_transcodes(None),
            1
        );
        assert_eq!(
            hg_media::transcode::normalize_max_concurrent_transcodes(Some(0)),
            1
        );
        assert_eq!(
            hg_media::transcode::normalize_max_concurrent_transcodes(Some(99)),
            1
        );
        assert_eq!(
            hg_media::transcode::normalize_max_concurrent_transcodes(Some(1)),
            1
        );
        assert_eq!(
            hg_media::transcode::normalize_max_concurrent_transcodes(Some(4)),
            4
        );
        assert_eq!(
            hg_media::transcode::normalize_max_concurrent_transcodes(Some(8)),
            8
        );
        assert_eq!(hg_media::transcode::set_max_concurrent_transcodes(2), 2);
        assert_eq!(hg_media::transcode::get_max_concurrent_transcodes(), 2);

        let dir = temp_dir("concurrent");
        let input1 = dir.join("in1.mp4");
        let input2 = dir.join("in2.mp4");
        let output1 = dir.join("out1.mp4");
        let output2 = dir.join("out2.mp4");
        fs::write(&input1, b"in1").unwrap();
        fs::write(&input2, b"in2").unwrap();
        let state = Arc::new((
            Mutex::new(BlockingState {
                active: 0,
                max_active: 0,
                released: false,
            }),
            std::sync::Condvar::new(),
        ));
        let runner = BlockingRunner {
            state: state.clone(),
        };
        let results: Vec<Result<TranscodeResult, PipelineError>> = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for (input, output) in [(&input1, &output1), (&input2, &output2)] {
                let runner_ref = &runner;
                handles.push(scope.spawn(move || {
                    let mut opts = TranscodeOptions {
                        executable: Some("/ffmpeg-concurrent"),
                        input: input.to_str().unwrap(),
                        output: output.to_str().unwrap(),
                        target_codec: "h264",
                        duration: 60.0,
                        fast_conversion: false,
                        download_encoder: None,
                        cancel: None,
                        runner: runner_ref,
                        platform: "linux",
                        arch: "x64",
                        on_progress: None,
                        on_phase: None,
                        reserve_output: None,
                    };
                    transcode_download_codec(&mut opts)
                }));
            }
            let (lock, cv) = &*state;
            let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while guard.active < 2 && std::time::Instant::now() < deadline {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                let (next, _) = cv
                    .wait_timeout(guard, remaining)
                    .unwrap_or_else(|p| p.into_inner());
                guard = next;
            }
            assert_eq!(guard.active, 2, "both transcodes must run concurrently");
            assert_eq!(guard.max_active, 2);
            assert_eq!(hg_media::transcode::get_active_transcode_count(), 2);
            guard.released = true;
            cv.notify_all();
            drop(guard);
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(results.len(), 2);
        for result in results {
            let result = result.unwrap();
            assert_eq!(result.codec, "h264");
            assert_eq!(result.encoder, "libx264");
            assert_eq!(result.size, 256);
        }
        assert_eq!(hg_media::transcode::get_active_transcode_count(), 0);
        assert_eq!(hg_media::transcode::set_max_concurrent_transcodes(1), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hevc_encoder_precheck_rejects_missing_and_generates_qsv_mf_args() {
        let _serial = serial_guard();
        let dir = temp_dir("hevc-precheck");
        let input = dir.join("in.mp4");
        fs::write(&input, b"in").unwrap();
        // Missing HEVC encoder rejects before any transcode runs.
        let missing_output = dir.join("missing.mp4");
        let missing_runner = MockRunner::new(vec![ProcessOutput {
            code: Some(0),
            stdout: " V..... libx264 H.264\n V..... h264_nvenc NVENC H.264\n".into(),
            ..Default::default()
        }]);
        let mut opts = TranscodeOptions {
            executable: Some("/ffmpeg-hevc-missing-test"),
            input: input.to_str().unwrap(),
            output: missing_output.to_str().unwrap(),
            target_codec: "hevc",
            duration: 60.0,
            fast_conversion: false,
            download_encoder: None,
            cancel: None,
            runner: &missing_runner,
            platform: "win32",
            arch: "x64",
            on_progress: None,
            on_phase: None,
            reserve_output: None,
        };
        let error = transcode_download_codec(&mut opts).unwrap_err();
        assert_eq!(error.code, "DOWNLOAD_CODEC_UNSUPPORTED");
        assert_eq!(error.message, hg_media::transcode::NO_HEVC_ENCODER_MESSAGE);
        assert!(error.message.contains("不含 HEVC（H.265）编码器"));
        assert!(!missing_output.exists());
        let resolve_error = resolve_download_encoders(
            &missing_runner,
            "/ffmpeg-hevc-missing-test",
            input.to_str().unwrap(),
            "hevc",
            false,
            None,
            "win32",
            "x64",
        )
        .unwrap_err();
        assert_eq!(resolve_error.code, "DOWNLOAD_CODEC_UNSUPPORTED");
        assert_eq!(
            resolve_error.message,
            hg_media::transcode::NO_HEVC_ENCODER_MESSAGE
        );

        // hevc_qsv args on Windows fast conversion.
        let qsv_output = dir.join("qsv.mp4");
        let qsv_runner = MockRunner::writing(
            vec![
                ProcessOutput {
                    code: Some(0),
                    stdout: " V..... hevc_qsv Intel QSV HEVC\n".into(),
                    ..Default::default()
                },
                ProcessOutput {
                    code: Some(0),
                    stdout: "out_time_us=60000000\n".into(),
                    ..Default::default()
                },
            ],
            qsv_output.to_str().unwrap(),
            2_000,
        );
        let mut qsv_opts = TranscodeOptions {
            executable: Some("/ffmpeg-hevc-qsv-test"),
            input: input.to_str().unwrap(),
            output: qsv_output.to_str().unwrap(),
            target_codec: "hevc",
            duration: 60.0,
            fast_conversion: true,
            download_encoder: None,
            cancel: None,
            runner: &qsv_runner,
            platform: "win32",
            arch: "x64",
            on_progress: None,
            on_phase: None,
            reserve_output: None,
        };
        let qsv_result = transcode_download_codec(&mut qsv_opts).unwrap();
        assert_eq!(qsv_result.encoder, "hevc_qsv");
        let qsv_calls = qsv_runner.calls.lock().unwrap();
        let qsv_args = &qsv_calls
            .iter()
            .find(|c| c.1.contains(&"hevc_qsv".to_string()))
            .expect("qsv transcode call")
            .1;
        assert!(qsv_args.contains(&"-preset".to_string()));
        assert!(qsv_args.contains(&"veryfast".to_string()));
        assert!(qsv_args.contains(&"-global_quality".to_string()));
        assert!(qsv_args.contains(&"25".to_string()));

        // hevc_mf args on Windows fast conversion.
        let mf_output = dir.join("mf.mp4");
        let mf_runner = MockRunner::writing(
            vec![
                ProcessOutput {
                    code: Some(0),
                    stdout: " V..... hevc_mf MediaFoundation HEVC\n V..... libx265 HEVC\n".into(),
                    ..Default::default()
                },
                ProcessOutput {
                    code: Some(0),
                    stdout: "out_time_us=60000000\n".into(),
                    ..Default::default()
                },
            ],
            mf_output.to_str().unwrap(),
            2_000,
        );
        let mut mf_opts = TranscodeOptions {
            executable: Some("/ffmpeg-hevc-mf-test"),
            input: input.to_str().unwrap(),
            output: mf_output.to_str().unwrap(),
            target_codec: "hevc",
            duration: 60.0,
            fast_conversion: true,
            download_encoder: None,
            cancel: None,
            runner: &mf_runner,
            platform: "win32",
            arch: "x64",
            on_progress: None,
            on_phase: None,
            reserve_output: None,
        };
        let mf_result = transcode_download_codec(&mut mf_opts).unwrap();
        assert_eq!(mf_result.encoder, "hevc_mf");
        let mf_calls = mf_runner.calls.lock().unwrap();
        let mf_args = &mf_calls
            .iter()
            .find(|c| c.1.contains(&"hevc_mf".to_string()))
            .expect("mf transcode call")
            .1;
        assert!(mf_args.contains(&"-rate_control".to_string()));
        assert!(mf_args.contains(&"quality".to_string()));
        assert!(mf_args.contains(&"70".to_string()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bytevc2_to_hevc_precheck_reports_missing_encoder_message() {
        let _serial = serial_guard();
        let missing_runner = MockRunner::new(vec![ProcessOutput {
            code: Some(0),
            stdout: " V..... libx264 H.264\n".into(),
            ..Default::default()
        }]);
        let error = ensure_bytevc2_hevc_encoder(
            &missing_runner,
            "/ffmpeg-bytevc2-missing-test",
            "win32",
            None,
        )
        .unwrap_err();
        assert_eq!(error.code, "DOWNLOAD_CODEC_UNSUPPORTED");
        assert_eq!(
            error.message,
            "当前内置转码组件不含 HEVC（H.265）编码器，无法将 ByteVC2 片源转为 HEVC；请在设置或下载管理中切换为「统一 H.264」或关闭「编码统一」"
        );
        assert!(error.message.contains("无法将 ByteVC2 片源转为 HEVC"));
        let ok_runner = MockRunner::new(vec![ProcessOutput {
            code: Some(0),
            stdout: " V..... libx265 HEVC\n".into(),
            ..Default::default()
        }]);
        assert!(
            ensure_bytevc2_hevc_encoder(&ok_runner, "/ffmpeg-bytevc2-ok-test", "win32", None)
                .is_ok()
        );
        // Probe failure returns true and lets the transcode attempt decide.
        let broken_runner = MockRunner::new(vec![ProcessOutput {
            code: Some(1),
            ..Default::default()
        }]);
        assert!(ensure_bytevc2_hevc_encoder(
            &broken_runner,
            "/ffmpeg-bytevc2-broken-test",
            "win32",
            None
        )
        .is_ok());
        assert!(ensure_bytevc2_hevc_encoder(&ok_runner, "", "win32", None).is_err());
    }

    #[test]
    fn format_transcode_notice_matches_main_js_messages() {
        assert_eq!(
            format_transcode_notice("h264", "queued", false, None, None, None, false, None),
            "视频已下载，等待其他视频统一编码为 H.264"
        );
        assert_eq!(
            format_transcode_notice(
                "hevc",
                "transcoding",
                true,
                Some("NVIDIA NVENC"),
                Some("hevc_nvenc"),
                None,
                true,
                Some("nvenc")
            ),
            "视频已下载，正在使用显卡加速（NVIDIA NVENC）统一编码为 HEVC"
        );
        assert_eq!(
            format_transcode_notice(
                "h264",
                "transcoding",
                true,
                None,
                Some("h264_nvenc"),
                None,
                false,
                None
            ),
            "视频已下载，正在使用显卡加速（h264_nvenc）统一编码为 H.264"
        );
        assert_eq!(
            format_transcode_notice("h264", "transcoding", true, None, None, None, false, None),
            "视频已下载，正在使用显卡加速（显卡）统一编码为 H.264"
        );
        assert_eq!(
            format_transcode_notice(
                "h264",
                "transcoding",
                false,
                Some("CPU"),
                Some("libx264"),
                Some("encoder-failed"),
                true,
                Some("nvenc")
            ),
            "显卡加速失败，已回退 CPU 统一编码为 H.264"
        );
        assert_eq!(
            format_transcode_notice(
                "hevc",
                "transcoding",
                false,
                Some("CPU"),
                Some("libx265"),
                Some("unavailable"),
                true,
                Some("nvenc")
            ),
            "所选显卡编码器不可用，已回退 CPU 统一编码为 HEVC"
        );
        assert_eq!(
            format_transcode_notice(
                "h264",
                "transcoding",
                false,
                Some("CPU"),
                Some("libx264"),
                None,
                false,
                Some("cpu")
            ),
            "视频已下载，正在使用 CPU 统一编码为 H.264（便于无损合并）"
        );
        assert_eq!(
            format_transcode_notice(
                "h264",
                "transcoding",
                false,
                Some("CPU"),
                Some("libx264"),
                Some("unavailable"),
                false,
                None
            ),
            "视频已下载，正在统一编码为 H.264（便于无损合并）"
        );
    }

    #[test]
    fn resolve_download_encoders_honor_download_encoder_preferences() {
        let _serial = serial_guard();
        // CPU only never probes the executable.
        let cpu_runner = MockRunner::new(vec![]);
        assert_eq!(
            resolve_download_encoders_with_preference(
                &cpu_runner,
                "/ffmpeg-pref-cpu-test",
                "/tmp/pref-in.mp4",
                "h264",
                true,
                None,
                "win32",
                "x64",
                Some("cpu")
            )
            .unwrap(),
            vec!["libx264"]
        );
        assert!(cpu_runner.calls.lock().unwrap().is_empty());
        // Specific GPU probes only the preferred encoder.
        let amf_runner = MockRunner::new(vec![
            ProcessOutput {
                code: Some(0),
                stdout: " V....D h264_nvenc NVIDIA\n V....D h264_amf AMD\n V....D libx264 x264\n"
                    .into(),
                ..Default::default()
            },
            ProcessOutput {
                code: Some(0),
                stdout: "frame=   12\n".into(),
                ..Default::default()
            },
        ]);
        let amf = resolve_download_encoders_with_preference(
            &amf_runner,
            "/ffmpeg-pref-amf-test",
            "/tmp/pref-in.mp4",
            "h264",
            false,
            None,
            "win32",
            "x64",
            Some("amf"),
        )
        .unwrap();
        assert_eq!(amf, vec!["h264_amf", "libx264"]);
        let calls = amf_runner.calls.lock().unwrap();
        assert!(calls
            .iter()
            .any(|(_, args)| args.contains(&"h264_amf".to_string())));
        assert!(!calls.iter().any(|(_, args)| {
            args.contains(&"h264_nvenc".to_string()) && !args.contains(&"-encoders".to_string())
        }));
        // Explicit auto probes even when fast conversion is off.
        let auto_runner = MockRunner::new(vec![
            ProcessOutput {
                code: Some(0),
                stdout: " V....D h264_vaapi VAAPI\n".into(),
                ..Default::default()
            },
            ProcessOutput {
                code: Some(0),
                stdout: "frame=   12\n".into(),
                ..Default::default()
            },
        ]);
        assert_eq!(
            resolve_download_encoders_with_preference(
                &auto_runner,
                "/ffmpeg-pref-auto-linux-test",
                "/tmp/pref-in.mp4",
                "h264",
                false,
                None,
                "linux",
                "x64",
                Some("auto")
            )
            .unwrap(),
            vec!["h264_vaapi", "libx264"]
        );
        // Explicit unavailable HEVC GPU falls back to CPU libx265 only.
        let hevc_runner = MockRunner::new(vec![ProcessOutput {
            code: Some(0),
            stdout: " V..... hevc_amf AMD\n V..... libx265 x265\n".into(),
            ..Default::default()
        }]);
        assert_eq!(
            resolve_download_encoders_with_preference(
                &hevc_runner,
                "/ffmpeg-pref-hevc-win-test",
                "/tmp/pref-in.mp4",
                "hevc",
                false,
                None,
                "win32",
                "x64",
                Some("nvenc")
            )
            .unwrap(),
            vec!["libx265"]
        );
        let err = resolve_download_encoders_with_preference(
            &hevc_runner,
            "/ffmpeg-pref-bad-test",
            "/tmp/pref-in.mp4",
            "hevc",
            false,
            None,
            "win32",
            "x64",
            Some("bogus"),
        )
        .unwrap_err();
        assert_eq!(err.code, "INVALID_OPTIONS");
        assert!(err.message.contains("下载编码器设置无效"));
    }

    #[test]
    fn media_tools_use_bounded_threads_and_shared_concurrency_limit() {
        let _serial = serial_guard();
        let dir = temp_dir("media-tools");
        let decoded = dir.join("decoded.mp4");
        fs::write(&decoded, b"decoded-bytes").unwrap();
        let runner = MockRunner::new(vec![ProcessOutput {
            code: Some(0),
            ..Default::default()
        }]);
        decrypt_content_key_download(
            &runner,
            Some("/ffmpeg"),
            "/in.mp4",
            decoded.to_str().unwrap(),
            &"a".repeat(32),
            None,
            || Ok(()),
        )
        .unwrap();
        {
            let calls = runner.calls.lock().unwrap();
            let args = &calls[0].1;
            let threads = args.iter().position(|a| a == "-threads").unwrap();
            assert_eq!(args[threads + 1], "1");
            let key = args.iter().position(|a| a == "-decryption_key").unwrap();
            assert!(threads < key);
        }
        // Decode verification passes bounded decoder/filter threads.
        let decode_runner = MockRunner::new(vec![
            ProcessOutput {
                code: Some(0),
                stdout: probe_json(1080, 1920, "h264", "60"),
                ..Default::default()
            },
            ProcessOutput {
                code: Some(0),
                ..Default::default()
            },
        ]);
        let tools = QualityTools {
            runner: &decode_runner,
            ffprobe: Some("/ffprobe"),
            ffmpeg: Some("/ffmpeg"),
            cancel: None,
            platform: "linux",
        };
        verify_download_quality("/tmp/a.mp4", "auto", false, true, 0.0, &tools).unwrap();
        {
            let calls = decode_runner.calls.lock().unwrap();
            let args = &calls[1].1;
            let threads = args.iter().position(|a| a == "-threads").unwrap();
            assert_eq!(args[threads + 1], "2");
            let filter_threads = args.iter().position(|a| a == "-filter_threads").unwrap();
            assert_eq!(args[filter_threads + 1], "1");
            let input = args.iter().position(|a| a == "-i").unwrap();
            assert!(threads < input && filter_threads < input);
        }
        // Invalid key and failed decryption cleanup.
        let invalid = decrypt_content_key_download(
            &runner,
            Some("/ffmpeg"),
            "/in.mp4",
            decoded.to_str().unwrap(),
            "bad",
            None,
            || Ok(()),
        )
        .unwrap_err();
        assert_eq!(invalid.message, "片源解密密钥格式无效");
        let cleaned = std::rc::Rc::new(std::cell::RefCell::new(false));
        let cleaned_sink = cleaned.clone();
        let fail_runner = MockRunner::new(vec![ProcessOutput {
            code: Some(1),
            ..Default::default()
        }]);
        let failed = decrypt_content_key_download(
            &fail_runner,
            Some("/ffmpeg"),
            "/in.mp4",
            decoded.to_str().unwrap(),
            &"b".repeat(32),
            None,
            move || {
                *cleaned_sink.borrow_mut() = true;
                Ok(())
            },
        )
        .unwrap_err();
        assert!(failed.message.contains("媒体解密失败"));
        assert!(*cleaned.borrow());

        // At most two media-tool processes run concurrently.
        struct BlockingMediaRunner {
            state: Arc<(Mutex<BlockingMediaState>, std::sync::Condvar)>,
        }
        struct BlockingMediaState {
            active: usize,
            max_active: usize,
            released: bool,
        }
        impl ProcessRunner for BlockingMediaRunner {
            fn run(
                &self,
                _executable: &str,
                _args: &[String],
                _env: Option<&HashMap<String, String>>,
                _timeout: u64,
                _cancel: Option<Arc<AtomicBool>>,
            ) -> ProcessOutput {
                let (lock, cv) = &*self.state;
                let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
                guard.active += 1;
                guard.max_active = guard.max_active.max(guard.active);
                cv.notify_all();
                while !guard.released {
                    guard = cv.wait(guard).unwrap_or_else(|p| p.into_inner());
                }
                guard.active -= 1;
                cv.notify_all();
                ProcessOutput {
                    code: Some(0),
                    ..Default::default()
                }
            }
        }
        let blocking_state = Arc::new((
            Mutex::new(BlockingMediaState {
                active: 0,
                max_active: 0,
                released: false,
            }),
            std::sync::Condvar::new(),
        ));
        let blocking_runner = BlockingMediaRunner {
            state: blocking_state.clone(),
        };
        let outputs: Vec<std::path::PathBuf> = (0..3)
            .map(|i| {
                let path = dir.join(format!("blocked-{i}.mp4"));
                fs::write(&path, b"decoded").unwrap();
                path
            })
            .collect();
        let results: Vec<Result<(), PipelineError>> = std::thread::scope(|scope| {
            let handles: Vec<_> = outputs
                .iter()
                .map(|path| {
                    let runner_ref = &blocking_runner;
                    let key = "c".repeat(32);
                    let path = path.clone();
                    scope.spawn(move || {
                        decrypt_content_key_download(
                            runner_ref,
                            Some("/ffmpeg"),
                            "/in.mp4",
                            path.to_str().unwrap(),
                            &key,
                            None,
                            || Ok(()),
                        )
                    })
                })
                .collect();
            let (lock, cv) = &*blocking_state;
            let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while guard.active < 2 && std::time::Instant::now() < deadline {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                let (next, _) = cv
                    .wait_timeout(guard, remaining)
                    .unwrap_or_else(|p| p.into_inner());
                guard = next;
            }
            assert_eq!(guard.active, 2);
            std::thread::sleep(std::time::Duration::from_millis(60));
            assert_eq!(guard.active, 2);
            assert_eq!(guard.max_active, 2);
            guard.released = true;
            cv.notify_all();
            drop(guard);
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert!(results.iter().all(|result| result.is_ok()));
        assert_eq!(MEDIA_TOOL_CONCURRENCY, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pipeline_bytevc2_honors_download_encoder_and_exclusive_slot() {
        let _serial = serial_guard();
        let dir = temp_dir("bytevc2-pref");
        let output = dir.join("decoded.mp4");
        // CPU preference skips probing and uses two decoder threads.
        let cpu_runner = MockRunner::writing(
            vec![ProcessOutput {
                code: Some(0),
                stdout: "out_time_us=60000000\n".into(),
                ..Default::default()
            }],
            output.to_str().unwrap(),
            120_000,
        );
        let mut cpu_opts = Bytevc2Options {
            executable: Some("/librempeg"),
            input: "/in.mp4",
            output: output.to_str().unwrap(),
            content_key: Some(&"a".repeat(32)),
            duration: 60.0,
            fast_conversion: true,
            download_encoder: Some("cpu".into()),
            max_bytes: f64::INFINITY,
            cancel: None,
            runner: &cpu_runner,
            platform: "linux",
            arch: "x64",
            on_progress: None,
            on_phase: None,
            on_output_created: None,
            reserve_output: None,
        };
        let cpu_result = convert_bytevc2(&mut cpu_opts).unwrap();
        assert_eq!(cpu_result.encoder, "libx264");
        assert!(!cpu_result.is_hardware);
        assert_eq!(cpu_result.encoder_label, "CPU");
        assert_eq!(cpu_result.decoder_threads, 2);
        let cpu_calls = cpu_runner.calls.lock().unwrap();
        assert_eq!(cpu_calls.len(), 1);
        assert!(!cpu_calls[0].1.contains(&"-vaapi_device".to_string()));

        // Preferred VAAPI probes the preferred encoder and adds the render device prefix.
        let _ = fs::remove_file(&output);
        let vaapi_runner = MockRunner::writing(
            vec![
                ProcessOutput {
                    code: Some(0),
                    stdout: " V....D h264_nvenc NVIDIA\n V....D h264_vaapi VAAPI\n".into(),
                    ..Default::default()
                },
                ProcessOutput {
                    code: Some(0),
                    stdout: "frame=   12\n".into(),
                    ..Default::default()
                },
                ProcessOutput {
                    code: Some(0),
                    stdout: "out_time_us=60000000\n".into(),
                    ..Default::default()
                },
            ],
            output.to_str().unwrap(),
            120_000,
        );
        let mut vaapi_opts = Bytevc2Options {
            executable: Some("/librempeg-vaapi-test"),
            runner: &vaapi_runner,
            download_encoder: Some("vaapi".into()),
            ..cpu_opts
        };
        // `cpu_opts` was borrowed mutably above; reconstruct references to avoid stale runner.
        vaapi_opts.runner = &vaapi_runner;
        let vaapi_result = convert_bytevc2(&mut vaapi_opts).unwrap();
        assert_eq!(vaapi_result.encoder, "h264_vaapi");
        assert!(vaapi_result.is_hardware);
        assert_eq!(vaapi_result.encoder_label, "Linux VAAPI");
        assert_eq!(vaapi_result.decoder_threads, 4);
        let vaapi_calls = vaapi_runner.calls.lock().unwrap();
        let transcode_call = vaapi_calls
            .iter()
            .find(|(_, args)| args.contains(&"h264_vaapi".to_string()))
            .expect("vaapi transcode call");
        let device = transcode_call
            .1
            .iter()
            .position(|a| a == "-vaapi_device")
            .unwrap();
        let key = transcode_call
            .1
            .iter()
            .position(|a| a == "-decryption_key")
            .unwrap();
        assert!(device < key);
        let _ = fs::remove_dir_all(&dir);
    }
}
