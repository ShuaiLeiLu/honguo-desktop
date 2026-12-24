//! Merge temporary directory ownership and atomic publish helpers compatible with
//! `src/native/merge-runner.js`.

use rand::RngCore;
use regex::Regex;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub const MERGE_OWNER_FILE: &str = ".hongguo-merge-owner";

fn random_alnum(len: usize) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::thread_rng();
    (0..len)
        .map(|_| CHARS[(rng.next_u32() as usize) % CHARS.len()] as char)
        .collect()
}

fn merge_owner(value: Option<&str>) -> String {
    let raw = value
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            let mut bytes = [0u8; 16];
            rand::thread_rng().fill_bytes(&mut bytes);
            bytes.iter().map(|b| format!("{b:02x}")).collect()
        });
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(128)
        .collect();
    let token = if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned
    };
    format!("hongguo-merge-v1:{token}\n")
}

pub fn create_merge_temporary(out_dir: &Path, owner: Option<&str>) -> Result<PathBuf, String> {
    fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    for _ in 0..16 {
        let temporary = out_dir.join(format!(".merge-{}", random_alnum(6)));
        match fs::create_dir(&temporary) {
            Ok(()) => {
                let marker = temporary.join(MERGE_OWNER_FILE);
                let write_result = (|| -> Result<(), String> {
                    let mut options = fs::OpenOptions::new();
                    options.write(true).create_new(true);
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::OpenOptionsExt;
                        options.mode(0o600);
                    }
                    use std::io::Write;
                    let mut file = options.open(&marker).map_err(|e| e.to_string())?;
                    file.write_all(merge_owner(owner).as_bytes())
                        .map_err(|e| e.to_string())?;
                    Ok(())
                })();
                if let Err(err) = write_result {
                    let _ = fs::remove_dir_all(&temporary);
                    return Err(err);
                }
                return Ok(temporary);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.to_string()),
        }
    }
    Err("无法创建合并临时目录".into())
}

fn has_merge_owner(temporary: &Path) -> bool {
    let marker = temporary.join(MERGE_OWNER_FILE);
    let Ok(meta) = fs::symlink_metadata(&marker) else {
        return false;
    };
    if !meta.file_type().is_file() || meta.file_type().is_symlink() || meta.len() > 160 {
        return false;
    }
    let Ok(text) = fs::read_to_string(&marker) else {
        return false;
    };
    Regex::new(r"^hongguo-merge-v1:[A-Za-z0-9_-]{1,128}\n$")
        .unwrap()
        .is_match(&text)
}

pub fn cleanup_merge_temps(directories: &[PathBuf]) -> Result<(), String> {
    let temp_name = Regex::new(r"^\.merge-[A-Za-z0-9]{6}$").unwrap();
    let allowed_file = Regex::new(r"^(?:\d+\.(?:mp4|ts)|list\.ffconcat|output\.mp4)$").unwrap();
    for directory in directories {
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err.to_string()),
        };
        for entry in entries {
            let Ok(entry) = entry else { continue };
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if !file_type.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if !temp_name.is_match(&name) {
                continue;
            }
            let temporary = entry.path();
            if !has_merge_owner(&temporary) {
                continue;
            }
            let Ok(children) = fs::read_dir(&temporary) else {
                continue;
            };
            let mut safe = true;
            for child in children {
                let Ok(child) = child else {
                    safe = false;
                    break;
                };
                let Ok(ft) = child.file_type() else {
                    safe = false;
                    break;
                };
                let cname = child.file_name().to_string_lossy().to_string();
                if !ft.is_file() || (cname != MERGE_OWNER_FILE && !allowed_file.is_match(&cname)) {
                    safe = false;
                    break;
                }
            }
            if safe {
                let _ = fs::remove_dir_all(&temporary);
            }
        }
    }
    Ok(())
}

pub fn publish_merged_output(source: &Path, destination: &Path) -> Result<(), std::io::Error> {
    match fs::hard_link(source, destination) {
        Ok(()) => Ok(()),
        Err(err) => {
            let raw = err.raw_os_error().unwrap_or(0);
            // ENOTSUP/EOPNOTSUPP (95), EPERM (1), EXDEV (18), ENOSYS (38) fall back to exclusive copy.
            if matches!(raw, 95 | 1 | 18 | 38)
                || err.kind() == std::io::ErrorKind::Unsupported
                || err.kind() == std::io::ErrorKind::PermissionDenied
            {
                let mut options = fs::OpenOptions::new();
                options.write(true).create_new(true);
                let mut out = options.open(destination)?;
                let mut input = fs::File::open(source)?;
                std::io::copy(&mut input, &mut out)?;
                Ok(())
            } else {
                Err(err)
            }
        }
    }
}

// ===================== Merge execution =====================

use crate::merge_plan::{build_merge_plan, can_use_hardware_frames, read_merge_info};
use hg_media::ffmpeg::{local_media_env, pick_h264_encoder, probe_video_info_json, ProcessRunner};
use hg_media::hardware::{hardware_encoder_input_args, platform_h264_candidates};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

fn merge_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
pub struct MergeEpisode {
    pub path: String,
    pub vid_index: i64,
}

pub fn probe_merge_info(
    runner: &dyn ProcessRunner,
    ffprobe: &str,
    file: &str,
    cancel: Option<Arc<AtomicBool>>,
) -> Option<Value> {
    let json = probe_video_info_json(runner, ffprobe, file, cancel, false)
        .ok()
        .flatten()?;
    read_merge_info(&json)
}

pub fn pick_merge_encoder(
    runner: &dyn ProcessRunner,
    ffmpeg: &str,
    platform: &str,
    cancel: Option<Arc<AtomicBool>>,
) -> String {
    pick_h264_encoder(runner, ffmpeg, platform, cancel)
}

pub fn load_merge_tasks(raw: Vec<Value>) -> Vec<Value> {
    raw.into_iter()
        .map(|mut task| {
            if task.get("status").and_then(Value::as_str) == Some("running") {
                if let Some(obj) = task.as_object_mut() {
                    obj.insert("status".into(), json!("stopped"));
                    obj.insert("stage".into(), json!("stopped"));
                    obj.insert("stageText".into(), json!("已中断"));
                    obj.insert("error".into(), json!("应用关闭时中断"));
                    obj.insert("endTime".into(), json!(merge_now_ms()));
                }
            }
            task
        })
        .collect()
}

pub fn merge_temp_directories(tasks: &[Value]) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut dirs = Vec::new();
    for task in tasks {
        if let Some(output) = task.get("output").and_then(Value::as_str) {
            if Path::new(output).is_absolute() {
                if let Some(parent) = Path::new(output).parent() {
                    let text = parent.display().to_string();
                    if seen.insert(text.clone()) {
                        dirs.push(parent.to_path_buf());
                    }
                }
            }
        }
    }
    dirs
}

pub fn serializable_merge_tasks(tasks: &[Value]) -> Value {
    Value::Array(
        tasks
            .iter()
            .map(|task| {
                let mut clone = task.clone();
                if let Some(obj) = clone.as_object_mut() {
                    obj.remove("child");
                    if let Some(error) = obj
                        .get("error")
                        .and_then(Value::as_str)
                        .map(|s| s.to_string())
                    {
                        obj.insert(
                            "error".into(),
                            json!(hg_core::error_text::safe_error_text_default(&error)),
                        );
                    }
                }
                clone
            })
            .collect(),
    )
}

/// Default filesystem free-space probe backed by `statvfs` (baavail, block size).
pub fn statfs_available(path: &Path) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
        if rc != 0 {
            return None;
        }
        Some((stat.f_bavail as u64, stat.f_frsize as u64))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

fn ffconcat_escape(file: &str) -> String {
    file.replace('\\', "/").replace('\'', "'\\''")
}

fn merge_env(ffmpeg: &str, platform: &str) -> std::collections::HashMap<String, String> {
    local_media_env(&std::env::vars().collect(), ffmpeg, platform)
}

fn platform_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

fn merge_encoder_cache() -> &'static Mutex<HashMap<String, String>> {
    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn clear_merge_encoder_cache() {
    merge_encoder_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clear();
}

/// Removes cached picks for `ffmpeg_path` that selected `failed_encoder`.
pub fn invalidate_merge_encoder_cache(ffmpeg_path: &str, failed_encoder: &str) {
    let prefix = format!("{ffmpeg_path}::");
    let mut cache = merge_encoder_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    cache.retain(|key, value| !(key.starts_with(&prefix) && value == failed_encoder));
}

/// Matches `pickMergeH264Encoder`: honors the user's `download_encoder`
/// preference, probes candidates on a synthetic clip, caches the result and
/// falls back to libx264.
pub fn pick_merge_h264_encoder(
    runner: &dyn ProcessRunner,
    ffmpeg_path: &str,
    platform: &str,
    download_encoder: Option<&str>,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<String, String> {
    let pref = download_encoder
        .filter(|value| !value.is_empty())
        .unwrap_or("auto")
        .trim()
        .to_lowercase();
    let cache_key = format!("{ffmpeg_path}::{pref}");
    if let Some(cached) = merge_encoder_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&cache_key)
        .cloned()
    {
        return Ok(cached);
    }
    let cancelled = || {
        cancel
            .as_ref()
            .map(|flag| flag.load(Ordering::SeqCst))
            .unwrap_or(false)
    };
    if cancelled() {
        return Err("已取消".into());
    }
    let env = merge_env(ffmpeg_path, platform);
    let listed = runner.run(
        ffmpeg_path,
        &["-hide_banner".into(), "-encoders".into()],
        Some(&env),
        20000,
        cancel.clone(),
    );
    if cancelled() {
        return Err("已取消".into());
    }
    let list = listed.stdout;
    let hw_candidates: Vec<String> = if pref == "cpu" {
        Vec::new()
    } else {
        platform_h264_candidates(platform)
            .iter()
            .map(|name| name.to_string())
            .collect()
    };
    let preferred_hw = if !pref.is_empty() && pref != "auto" && pref != "cpu" {
        format!("h264_{pref}")
    } else {
        String::new()
    };
    let ordered_hw: Vec<String> =
        if !preferred_hw.is_empty() && hw_candidates.contains(&preferred_hw) {
            let mut ordered = vec![preferred_hw.clone()];
            ordered.extend(
                hw_candidates
                    .iter()
                    .filter(|name| **name != preferred_hw)
                    .cloned(),
            );
            ordered
        } else {
            hw_candidates.clone()
        };
    let sw_candidates: Vec<&str> = if platform == "linux" {
        vec!["libx264", "libopenh264"]
    } else {
        vec!["libx264"]
    };
    let mut candidates: Vec<String> = Vec::new();
    for name in ordered_hw
        .into_iter()
        .chain(sw_candidates.into_iter().map(|name| name.to_string()))
    {
        if !candidates.contains(&name) && list.contains(&name) {
            candidates.push(name);
        }
    }
    if !candidates
        .iter()
        .any(|name| name == "libx264" || name == "libopenh264")
    {
        candidates.push("libx264".into());
    }
    let probe_plan = json!({"fps": 30, "videoBitrate": 4000000});
    let mut picked = String::new();
    for encoder in candidates {
        if cancelled() {
            return Err("已取消".into());
        }
        let is_hw = hw_candidates.contains(&encoder);
        let mut args: Vec<String> = vec!["-hide_banner".into(), "-v".into(), "error".into()];
        if is_hw {
            args.extend(hardware_encoder_input_args(&encoder));
        }
        args.extend(
            [
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=256x256:d=0.1:r=24",
                "-frames:v",
                "2",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        args.extend(build_merge_video_encoder_args(&encoder, &probe_plan, false));
        args.extend(["-f", "null", "-"].iter().map(|s| s.to_string()));
        let result = runner.run(ffmpeg_path, &args, Some(&env), 15000, cancel.clone());
        if cancelled() {
            return Err("已取消".into());
        }
        if result.ok() {
            picked = encoder;
            break;
        }
    }
    if picked.is_empty() {
        picked = "libx264".into();
    }
    merge_encoder_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(cache_key, picked.clone());
    Ok(picked)
}

fn run_ffmpeg(
    runner: &dyn ProcessRunner,
    executable: &str,
    args: &[String],
    cancel: &Arc<AtomicBool>,
    on_time: &mut dyn FnMut(f64),
) -> Result<(), String> {
    if cancel.load(Ordering::SeqCst) {
        return Err("已取消".into());
    }
    let env = merge_env(executable, platform_name());
    let mut pending = String::new();
    let output = runner.run_streaming(
        executable,
        args,
        Some(&env),
        0,
        Some(cancel.clone()),
        &mut |chunk| {
            pending.push_str(chunk);
            let mut lines: Vec<String> = pending.split('\n').map(|s| s.to_string()).collect();
            pending = lines.pop().unwrap_or_default();
            for line in lines {
                if let Some(value) = line.strip_prefix("out_time_us=") {
                    if let Ok(us) = value.trim().parse::<f64>() {
                        on_time((us / 1_000_000.0).max(0.0));
                    }
                }
            }
        },
    );
    if cancel.load(Ordering::SeqCst) || output.cancelled {
        return Err("已取消".into());
    }
    if let Some(error) = output.spawn_error {
        return Err(format!("无法启动 FFmpeg: {error}"));
    }
    if output.code != Some(0) {
        let detail: String = output
            .stderr
            .trim()
            .chars()
            .rev()
            .take(2400)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        return Err(format!(
            "FFmpeg 退出码 {}：{}",
            output.code.unwrap_or(-1),
            if detail.is_empty() {
                "没有返回错误详情".to_string()
            } else {
                detail
            }
        ));
    }
    Ok(())
}

pub type MergePlan = Value;

fn js_number_text(value: f64) -> String {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

/// Ports `buildMergeVideoEncoderArgs` from `src/native/merge-runner.js`.
pub fn build_merge_video_encoder_args(
    encoder: &str,
    plan: &MergePlan,
    hardware_frames: bool,
) -> Vec<String> {
    let fps = plan.get("fps").and_then(Value::as_f64).unwrap_or(30.0);
    let bitrate = plan
        .get("videoBitrate")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let vf = format!(
        "setsar=1,fps={},settb=1/90000,setpts=PTS-STARTPTS{}",
        js_number_text(fps),
        if encoder == "h264_vaapi" {
            ",format=nv12,hwupload"
        } else {
            ""
        }
    );
    let mut args: Vec<String> = vec!["-vf".into(), vf, "-c:v".into(), encoder.to_string()];
    if encoder == "libx264" {
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let sw_threads = (cpus / 2).clamp(4, 8);
        args.extend([
            "-preset".into(),
            "veryfast".into(),
            "-threads".into(),
            sw_threads.to_string(),
        ]);
    } else if encoder == "h264_nvenc" {
        args.extend(["-preset".into(), "p4".into()]);
    } else if encoder == "h264_amf" {
        args.extend(["-quality".into(), "speed".into()]);
    } else if encoder == "h264_qsv" {
        args.extend(["-preset".into(), "veryfast".into()]);
    }
    args.extend([
        "-b:v".into(),
        js_number_text(bitrate),
        "-maxrate".into(),
        js_number_text(bitrate * 1.5),
        "-bufsize".into(),
        js_number_text(bitrate * 3.0),
    ]);
    if encoder != "libopenh264" {
        args.extend(["-profile:v".into(), "high".into()]);
    }
    if !hardware_frames && encoder != "h264_vaapi" {
        args.extend([
            "-pix_fmt".into(),
            if encoder == "h264_qsv" {
                "nv12".into()
            } else {
                "yuv420p".into()
            },
        ]);
    }
    if encoder != "h264_mf" {
        args.extend(["-bf".into(), "0".into()]);
    }
    args.extend(["-g".into(), (fps * 2.0).round().to_string()]);
    args
}

#[allow(clippy::too_many_arguments)]
fn normalize_episode_args(
    info: &Value,
    index: usize,
    path: &str,
    target: &str,
    plan: &Value,
    encoder: &str,
    hardware_frames: bool,
) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    if !hardware_frames && plan["videoMode"] == "encode" {
        args.extend(hardware_encoder_input_args(encoder));
    }
    if hardware_frames {
        args.extend(
            [
                "-hwaccel",
                "videotoolbox",
                "-hwaccel_output_format",
                "videotoolbox_vld",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
    }
    args.extend(["-i".into(), path.to_string()]);
    if plan["audioMode"] == "encode" && info.get("audio").and_then(Value::as_bool) != Some(true) {
        args.extend([
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            "anullsrc=r=48000:cl=stereo".into(),
        ]);
    }
    args.extend(["-map".into(), "0:v:0".into()]);
    if plan["audioMode"] != "none" {
        if info.get("audio").and_then(Value::as_bool) == Some(true) {
            args.extend(["-map".into(), "0:a:0".into()]);
        } else {
            args.extend(["-map".into(), "1:a:0".into()]);
        }
    }
    if plan["videoMode"] == "encode" {
        args.extend(build_merge_video_encoder_args(
            encoder,
            plan,
            hardware_frames,
        ));
    } else {
        args.extend(["-c:v".into(), "copy".into()]);
        if plan["videoContainer"] == "mpegts" {
            args.extend(["-bsf:v".into(), "hevc_mp4toannexb".into()]);
        }
    }
    args.extend(["-video_track_timescale".into(), "90000".into()]);
    if plan["audioMode"] == "encode" {
        args.extend([
            "-af".into(),
            "aresample=48000:async=1:first_pts=0,apad".into(),
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            format!("{}", plan["audioBitrate"].as_i64().unwrap_or(96000)),
            "-ar".into(),
            "48000".into(),
            "-ac".into(),
            "2".into(),
        ]);
    } else if plan["audioMode"] == "copy" {
        args.extend(["-c:a".into(), "copy".into()]);
    } else {
        args.push("-an".into());
    }
    args.extend([
        "-t".into(),
        format!(
            "{}",
            info.get("duration").and_then(Value::as_f64).unwrap_or(0.0)
        ),
        "-map_metadata".into(),
        "-1".into(),
        "-f".into(),
        if plan["videoContainer"] == "mpegts" {
            "mpegts".into()
        } else {
            "mp4".into()
        },
        target.to_string(),
    ]);
    let _ = index;
    args
}

fn concat_args(list_path: &Path, output: &Path, video_tag: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-y".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-f".into(),
        "concat".into(),
        "-safe".into(),
        "0".into(),
        "-i".into(),
        list_path.display().to_string(),
        "-map".into(),
        "0:v:0".into(),
        "-map".into(),
        "0:a:0?".into(),
        "-c".into(),
        "copy".into(),
    ];
    if let Some(tag) = video_tag {
        args.extend(["-tag:v".into(), tag.to_string()]);
    }
    args.extend([
        "-movflags".into(),
        "+faststart".into(),
        "-f".into(),
        "mp4".into(),
        output.display().to_string(),
    ]);
    args
}

/// Executes `runMerge` from `src/native/merge-runner.js`. `task` is the
/// persisted merge task object with `id`, `output`, `startTime`, `totalBytes`.
/// Returns Err with the original error message; the caller sets final status.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn run_merge(
    task: &mut Value,
    ordered: &[MergeEpisode],
    out_dir: &Path,
    ffmpeg_path: &str,
    ffprobe_path: &str,
    probe: &mut dyn FnMut(&str, &str) -> Option<Value>,
    prechecked_infos: Option<&[Value]>,
    pick_encoder: &mut dyn FnMut(&str) -> String,
    compatible: bool,
    runner: &dyn ProcessRunner,
    cancel: Arc<AtomicBool>,
    update: &mut dyn FnMut(&Value),
    mut statfs_free: Option<&mut dyn FnMut(&Path) -> Option<(u64, u64)>>,
    mut on_encoder_fallback: Option<&mut dyn FnMut(&str)>,
) -> Result<(), String> {
    let start_time = task
        .get("startTime")
        .and_then(Value::as_i64)
        .unwrap_or_else(merge_now_ms);
    let total_bytes = task
        .get("totalBytes")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let task_id = task
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("merge")
        .to_string();
    let mut temporary: Option<PathBuf> = None;
    let mut last_update: i64 = 0;
    let mut stage_started = merge_now_ms();
    if let Some(obj) = task.as_object_mut() {
        obj.insert("phaseTimings".into(), json!({}));
    }
    let check = |cancel: &Arc<AtomicBool>| -> Result<(), String> {
        if cancel.load(Ordering::SeqCst) {
            Err("已取消".into())
        } else {
            Ok(())
        }
    };
    fn emit(
        task: &mut Value,
        update: &mut dyn FnMut(&Value),
        start_time: i64,
        last_update: &mut i64,
        force: bool,
    ) {
        let elapsed = (merge_now_ms() - start_time) as f64 / 1000.0;
        if let Some(obj) = task.as_object_mut() {
            obj.insert("elapsedSeconds".into(), json!(elapsed));
        }
        let now = merge_now_ms();
        if force || now - *last_update > 500 {
            *last_update = now;
            update(task);
        }
    }
    fn record_stage(task: &mut Value, stage_started: &mut i64) {
        let now = merge_now_ms();
        if let Some(stage) = task
            .get("stage")
            .and_then(Value::as_str)
            .map(|s| s.to_string())
        {
            let elapsed = (now - *stage_started) as f64 / 1000.0;
            if let Some(map) = task.get_mut("phaseTimings").and_then(Value::as_object_mut) {
                let prev = map.get(&stage).and_then(Value::as_f64).unwrap_or(0.0);
                map.insert(stage, json!(prev + elapsed));
            }
        }
        *stage_started = now;
    }
    #[allow(clippy::too_many_arguments)]
    fn set_stage(
        task: &mut Value,
        name: &str,
        text: &str,
        update: &mut dyn FnMut(&Value),
        start_time: i64,
        last_update: &mut i64,
        stage_started: &mut i64,
    ) {
        record_stage(task, stage_started);
        if let Some(obj) = task.as_object_mut() {
            obj.insert("stage".into(), json!(name));
            obj.insert("stageText".into(), json!(text));
            obj.insert("speed".into(), json!(0));
            obj.insert("etaSeconds".into(), Value::Null);
        }
        emit(task, update, start_time, last_update, true);
    }
    let result = (|| -> Result<(), String> {
        set_stage(
            task,
            "checking",
            "检查分集",
            update,
            start_time,
            &mut last_update,
            &mut stage_started,
        );
        let infos: Vec<Value> =
            if let Some(pre) = prechecked_infos.filter(|pre| pre.len() == ordered.len()) {
                if let Some(obj) = task.as_object_mut() {
                    obj.insert("checked".into(), json!(ordered.len()));
                }
                emit(task, update, start_time, &mut last_update, true);
                pre.to_vec()
            } else {
                let mut list = Vec::new();
                for (i, episode) in ordered.iter().enumerate() {
                    check(&cancel)?;
                    let info = probe(ffprobe_path, &episode.path);
                    check(&cancel)?;
                    let Some(info) = info
                        .filter(|v| v.get("duration").and_then(Value::as_f64).unwrap_or(0.0) > 0.0)
                    else {
                        return Err(format!(
                            "第 {} 集无法读取有效视频信息，请重新下载本集",
                            episode.vid_index
                        ));
                    };
                    list.push(info);
                    if let Some(obj) = task.as_object_mut() {
                        obj.insert("checked".into(), json!(i + 1));
                    }
                    emit(task, update, start_time, &mut last_update, false);
                }
                list
            };
        let plan = build_merge_plan(&infos, compatible)?;
        if let Some(obj) = task.as_object_mut() {
            obj.insert(
                "episodeDurations".into(),
                json!(infos
                    .iter()
                    .map(|info| info
                        .get("duration")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0)
                        .max(0.0))
                    .collect::<Vec<f64>>()),
            );
        }
        let total_duration = plan["totalDuration"].as_f64().unwrap_or(0.0);
        let normalize = plan["videoMode"] == "encode"
            || plan["audioMode"] == "encode"
            || plan["remux"].as_bool() == Some(true)
            || plan["videoContainer"] == "mpegts";
        if let Some(obj) = task.as_object_mut() {
            obj.insert("totalDuration".into(), json!(total_duration));
            obj.insert("hasAudio".into(), json!(plan["audioMode"] != "none"));
            obj.insert(
                "method".into(),
                json!(if plan["videoMode"] == "encode" {
                    "统一视频编码"
                } else if plan["audioMode"] == "encode" {
                    "保留画质，仅统一音频"
                } else if plan["remux"].as_bool() == Some(true)
                    || plan["videoContainer"] == "mpegts"
                {
                    "无损统一封装"
                } else {
                    "无损快速合并"
                }),
            );
            obj.insert(
                "codecWarning".into(),
                json!(if plan["videoMode"] == "encode" {
                    "分集编码不一致，按各自原分辨率统一为 H.264；原文件保留"
                } else {
                    ""
                }),
            );
            obj.insert(
                "targetBitrate".into(),
                if plan["videoMode"] == "encode" {
                    plan["videoBitrate"].clone()
                } else {
                    Value::Null
                },
            );
        }
        let estimate = if plan["videoMode"] == "encode" {
            plan["estimatedBytes"].as_f64().unwrap_or(0.0)
        } else {
            total_bytes * 1.1
        };
        let required = estimate * if normalize { 3.2 } else { 2.2 };
        let free_result = match statfs_free.as_mut() {
            Some(cb) => cb(out_dir),
            None => statfs_available(out_dir),
        };
        if let Some((bavail, bsize)) = free_result {
            let free = bavail as f64 * bsize as f64;
            if free < required {
                return Err(format!(
                    "磁盘空间不足：需要约 {:.1} GB，可用 {:.1} GB",
                    required / 1_073_741_824.0,
                    free / 1_073_741_824.0
                ));
            }
        }
        check(&cancel)?;
        temporary = Some(create_merge_temporary(out_dir, Some(&task_id))?);
        let temp_dir = temporary.clone().unwrap();
        let mut files: Vec<PathBuf> = ordered.iter().map(|e| PathBuf::from(&e.path)).collect();
        if normalize {
            let mut encoder = if plan["videoMode"] == "encode" {
                Some(pick_encoder(ffmpeg_path))
            } else {
                None
            };
            let mut hardware_frames = encoder
                .as_deref()
                .map(|enc| can_use_hardware_frames(&infos, enc))
                .unwrap_or(false);
            check(&cancel)?;
            let container_ext = if plan["videoContainer"] == "mpegts" {
                "ts"
            } else {
                "mp4"
            };
            loop {
                check(&cancel)?;
                let stage_text = if plan["videoMode"] == "encode" {
                    "统一视频编码"
                } else if plan["audioMode"] == "encode" {
                    "统一音频"
                } else {
                    "无损统一封装"
                };
                set_stage(
                    task,
                    "preparing",
                    stage_text,
                    update,
                    start_time,
                    &mut last_update,
                    &mut stage_started,
                );
                let started = merge_now_ms();
                let targets: Vec<PathBuf> = (0..ordered.len())
                    .map(|i| temp_dir.join(format!("{i}.{container_ext}")))
                    .collect();
                let concurrency = match encoder.as_deref() {
                    Some(enc) if enc != "libx264" => 2usize,
                    _ => 1usize,
                };
                if let Some(obj) = task.as_object_mut() {
                    obj.insert("done".into(), json!(0));
                    obj.insert("progress".into(), json!(0));
                    obj.insert(
                        "encoder".into(),
                        json!(encoder.clone().unwrap_or_else(|| "copy".into())),
                    );
                    obj.insert(
                        "decoder".into(),
                        json!(if hardware_frames {
                            "videotoolbox"
                        } else {
                            "software"
                        }),
                    );
                    obj.insert("concurrency".into(), json!(concurrency));
                }
                emit(task, update, start_time, &mut last_update, true);
                let times: Vec<std::sync::Mutex<f64>> = (0..ordered.len())
                    .map(|_| std::sync::Mutex::new(0.0))
                    .collect();
                let next = std::sync::atomic::AtomicUsize::new(0);
                let failure: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
                let (tx, rx) = std::sync::mpsc::channel::<(usize, f64)>();
                std::thread::scope(|scope| {
                    for _ in 0..concurrency {
                        let infos_ref = &infos;
                        let ordered_ref = ordered;
                        let targets_ref = &targets;
                        let times_ref = &times;
                        let next_ref = &next;
                        let failure_ref = &failure;
                        let plan_ref = &plan;
                        let encoder_ref = encoder.clone();
                        let cancel_ref = &cancel;
                        let tx_ref = tx.clone();
                        scope.spawn(move || loop {
                            if failure_ref.lock().unwrap().is_some()
                                || cancel_ref.load(Ordering::SeqCst)
                            {
                                break;
                            }
                            let i = next_ref.fetch_add(1, Ordering::SeqCst);
                            if i >= ordered_ref.len() {
                                break;
                            }
                            let enc = encoder_ref.as_deref().unwrap_or("copy");
                            let args = normalize_episode_args(
                                &infos_ref[i],
                                i,
                                &ordered_ref[i].path,
                                &targets_ref[i].display().to_string(),
                                plan_ref,
                                enc,
                                hardware_frames,
                            );
                            let mut full_args: Vec<String> = vec![
                                "-y".into(),
                                "-hide_banner".into(),
                                "-loglevel".into(),
                                "error".into(),
                            ];
                            full_args.extend(args);
                            let episode_duration = infos_ref[i]["duration"].as_f64().unwrap_or(0.0);
                            let run_result = run_ffmpeg(
                                runner,
                                ffmpeg_path,
                                &full_args,
                                cancel_ref,
                                &mut |seconds| {
                                    let clipped = seconds.min(episode_duration);
                                    if let Ok(mut slot) = times_ref[i].lock() {
                                        *slot = clipped;
                                    }
                                    let _ = tx_ref.send((i, clipped));
                                },
                            );
                            if let Err(error) = run_result {
                                let mut slot = failure_ref.lock().unwrap();
                                if slot.is_none() {
                                    *slot = Some(error);
                                }
                                break;
                            }
                            if let Ok(mut slot) = times_ref[i].lock() {
                                *slot = episode_duration;
                            }
                            let _ = tx_ref.send((i, episode_duration));
                        });
                    }
                    drop(tx);
                    while let Ok((_idx, _seconds)) = rx.recv() {
                        let processed: f64 = times.iter().map(|m| *m.lock().unwrap()).sum();
                        let progress = ((processed / plan["totalDuration"].as_f64().unwrap_or(1.0)
                            * 90.0)
                            .floor() as i64)
                            .min(89);
                        let speed =
                            processed / ((merge_now_ms() - started) as f64 / 1000.0).max(0.1);
                        let eta = if speed > 0.0 {
                            (total_duration - processed).max(0.0) / speed
                        } else {
                            0.0
                        };
                        if let Some(obj) = task.as_object_mut() {
                            obj.insert("progress".into(), json!(progress));
                            obj.insert("speed".into(), json!(speed));
                            obj.insert("etaSeconds".into(), json!(eta));
                        }
                        emit(task, update, start_time, &mut last_update, false);
                    }
                });
                if cancel.load(Ordering::SeqCst) {
                    return Err("已取消".into());
                }
                if let Some(error) = failure.into_inner().unwrap_or_else(|p| p.into_inner()) {
                    check(&cancel)?;
                    let can_retry = encoder.as_deref().map(|e| e != "libx264").unwrap_or(false);
                    if !can_retry {
                        return Err(error);
                    }
                    for target in &targets {
                        let _ = fs::remove_file(target);
                    }
                    if hardware_frames {
                        hardware_frames = false;
                        if let Some(obj) = task.as_object_mut() {
                            obj.insert(
                                "codecWarning".into(),
                                json!("硬件解码不可用，已切换常规解码；仍使用硬件编码"),
                            );
                        }
                    } else {
                        if let Some(callback) = on_encoder_fallback.as_mut() {
                            callback(encoder.as_deref().unwrap_or("libx264"));
                        }
                        encoder = Some("libx264".into());
                        if let Some(obj) = task.as_object_mut() {
                            obj.insert(
                                "codecWarning".into(),
                                json!("硬件编码不可用，已完整切换软件编码；原文件保留"),
                            );
                        }
                    }
                    continue;
                }
                // Mark done progress after all episodes.
                if let Some(obj) = task.as_object_mut() {
                    obj.insert("progress".into(), json!(89));
                    obj.insert("done".into(), json!(ordered.len()));
                    obj.insert(
                        "speed".into(),
                        json!(
                            total_duration / ((merge_now_ms() - started) as f64 / 1000.0).max(0.1)
                        ),
                    );
                    obj.insert("etaSeconds".into(), json!(0));
                }
                emit(task, update, start_time, &mut last_update, true);
                files = targets;
                break;
            }
        }
        check(&cancel)?;
        set_stage(
            task,
            "joining",
            "写入合并文件",
            update,
            start_time,
            &mut last_update,
            &mut stage_started,
        );
        let list_path = temp_dir.join("list.ffconcat");
        let tmp_output = temp_dir.join("output.mp4");
        let list_content: String = files
            .iter()
            .map(|file| format!("file '{}'", ffconcat_escape(&file.display().to_string())))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let mut list_file = fs::File::create(&list_path).map_err(|e| e.to_string())?;
        list_file
            .write_all(list_content.as_bytes())
            .map_err(|e| e.to_string())?;
        drop(list_file);
        let joined_at = merge_now_ms();
        let video_tag = plan["videoTag"].as_str();
        let args = concat_args(&list_path, &tmp_output, video_tag);
        let mut full_args: Vec<String> = vec![
            "-y".into(),
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
        ];
        full_args.extend(args);
        run_ffmpeg(runner, ffmpeg_path, &full_args, &cancel, &mut |seconds| {
            let progress = if normalize {
                (90.0 + (seconds / total_duration.max(0.1)).min(1.0) * 7.0)
                    .floor()
                    .min(97.0) as i64
            } else {
                ((seconds / total_duration.max(0.1)).min(1.0) * 97.0).floor() as i64
            };
            let speed = seconds / ((merge_now_ms() - joined_at) as f64 / 1000.0).max(0.1);
            let eta = if speed > 0.0 {
                (total_duration - seconds).max(0.0) / speed
            } else {
                0.0
            };
            if let Some(obj) = task.as_object_mut() {
                obj.insert("progress".into(), json!(progress));
                obj.insert("speed".into(), json!(speed));
                obj.insert("etaSeconds".into(), json!(eta));
                if !normalize {
                    let mut sum = 0.0;
                    let done = infos
                        .iter()
                        .filter(|info| {
                            sum += info.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
                            sum <= seconds
                        })
                        .count();
                    obj.insert("done".into(), json!(done));
                }
            }
            emit(task, update, start_time, &mut last_update, false);
        })?;
        check(&cancel)?;
        let output = PathBuf::from(task.get("output").and_then(Value::as_str).unwrap_or(""));
        publish_merged_output(&tmp_output, &output).map_err(|e| e.to_string())?;
        let size = fs::metadata(&output).map(|m| m.len()).unwrap_or(0);
        record_stage(task, &mut stage_started);
        if let Some(obj) = task.as_object_mut() {
            obj.insert("verified".into(), json!(""));
            obj.insert("outputBytes".into(), json!(size));
            obj.insert("status".into(), json!("completed"));
            obj.insert("stage".into(), json!("completed"));
            obj.insert("stageText".into(), json!("合并完成"));
            obj.insert("progress".into(), json!(100));
            obj.insert("done".into(), json!(ordered.len()));
            obj.insert("etaSeconds".into(), json!(0));
            obj.insert("totalDuration".into(), json!(total_duration));
        }
        Ok(())
    })();
    record_stage(task, &mut stage_started);
    if let Some(temp) = temporary {
        if let Err(error) = fs::remove_dir_all(&temp) {
            if error.kind() != std::io::ErrorKind::NotFound {
                if let Some(obj) = task.as_object_mut() {
                    obj.insert(
                        "cleanupWarning".into(),
                        json!(format!("临时文件未清理：{}", temp.display())),
                    );
                }
            }
        }
    }
    let elapsed = (merge_now_ms() - start_time) as f64 / 1000.0;
    if let Some(obj) = task.as_object_mut() {
        obj.insert("elapsedSeconds".into(), json!(elapsed));
        obj.remove("children");
        obj.remove("child");
    }
    result
}

/// Post-merge verification from `merge-series`: duration, dimensions and audio presence.
pub fn verify_merge_output(
    probe: &mut dyn FnMut(&str, &str) -> Option<Value>,
    ffprobe_path: &str,
    output: &str,
    total_duration: f64,
    expected_audio: bool,
) -> Result<Value, String> {
    let info = probe(ffprobe_path, output);
    let Some(info) = info else {
        return Err("合并输出时长或音视频轨校验失败，分集未删除；请检查输出文件后重试".into());
    };
    let duration = info.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
    let w = info.get("w").and_then(Value::as_f64).unwrap_or(0.0);
    let h = info.get("h").and_then(Value::as_f64).unwrap_or(0.0);
    let tolerance = (total_duration * 0.02).max(2.0);
    if duration <= 0.0
        || w <= 0.0
        || h <= 0.0
        || (total_duration > 0.0 && duration < total_duration - tolerance)
        || (expected_audio && info.get("audio").and_then(Value::as_bool) != Some(true))
    {
        return Err("合并输出时长或音视频轨校验失败，分集未删除；请检查输出文件后重试".into());
    }
    Ok(json!({"verified": "合并输出时长与轨道校验通过", "info": info}))
}

/// Validate merge output then optionally delete source records. Returns a JSON
/// patch containing `verified`, `fileIdentity`, `cleanedCount`, `cleanedBytes`,
/// `cleanupWarning`.
#[allow(clippy::too_many_arguments)]
pub fn finish_merged_task(
    task: &mut Value,
    probe: &mut dyn FnMut(&str, &str) -> Option<Value>,
    ffprobe_path: &str,
    delete_sources: bool,
    source_task_ids: &[String],
    download_tasks: &mut Vec<Value>,
    merge_tasks: &[Value],
    on_save_tasks: &mut dyn FnMut(&[Value]) -> Result<(), String>,
    stop_task: &mut dyn FnMut(&Value) -> Result<(), String>,
) -> Result<(), String> {
    let output = task
        .get("output")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let expected = task
        .get("totalDuration")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let has_audio = task.get("hasAudio").and_then(Value::as_bool) == Some(true);
    let verified = verify_merge_output(probe, ffprobe_path, &output, expected, has_audio)?;
    if let Some(obj) = task.as_object_mut() {
        obj.insert("verified".into(), verified["verified"].clone());
        let identity = hg_core::file_identity::read_file_identity(Path::new(&output), true)
            .ok()
            .and_then(|id| serde_json::to_value(id).ok())
            .unwrap_or(Value::Null);
        obj.insert("fileIdentity".into(), identity);
    }
    if delete_sources && !source_task_ids.is_empty() {
        let merged_paths: HashSet<String> = source_task_ids
            .iter()
            .filter_map(|id| {
                download_tasks
                    .iter()
                    .find(|t| t.get("id").and_then(Value::as_str) == Some(id.as_str()))
                    .and_then(|t| t.get("savePath").and_then(Value::as_str))
                    .map(|s| s.to_string())
            })
            .collect();
        let ids: Vec<Value> = source_task_ids
            .iter()
            .filter(|id| {
                download_tasks.iter().any(|t| {
                    t.get("id").and_then(Value::as_str) == Some(id.as_str())
                        && t.get("status").and_then(Value::as_str) == Some("completed")
                        && t.get("savePath")
                            .and_then(Value::as_str)
                            .map(|s| merged_paths.contains(s))
                            .unwrap_or(false)
                })
            })
            .map(|id| json!(id))
            .collect();
        let cleanup = crate::cleanup::delete_task_records(
            download_tasks,
            merge_tasks,
            &ids,
            true,
            &mut *on_save_tasks,
            &mut *stop_task,
            |_| Ok(()),
        );
        if let Some(obj) = task.as_object_mut() {
            obj.insert("cleanedCount".into(), json!(cleanup.file_count));
            obj.insert("cleanedBytes".into(), json!(cleanup.freed));
            obj.insert(
                "cleanupWarning".into(),
                json!(if cleanup.success {
                    ""
                } else {
                    cleanup
                        .error
                        .as_deref()
                        .or(cleanup.warning.as_deref())
                        .unwrap_or("分集删除未完全完成")
                }),
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_temp_with_owner_marker_and_cleans_only_owned_dirs() {
        let root = std::env::temp_dir().join(format!("hongguo-merge-{}", random_alnum(8)));
        fs::create_dir_all(&root).unwrap();
        let temporary = create_merge_temporary(&root, Some("merge_fixture")).unwrap();
        assert_eq!(
            fs::read_to_string(temporary.join(MERGE_OWNER_FILE)).unwrap(),
            "hongguo-merge-v1:merge_fixture\n"
        );
        let owned = root.join(".merge-Ab1234");
        let unmarked = root.join(".merge-Cd5678");
        let mixed = root.join(".merge-Ef9012");
        fs::create_dir_all(&owned).unwrap();
        fs::create_dir_all(&unmarked).unwrap();
        fs::create_dir_all(&mixed).unwrap();
        fs::write(owned.join(MERGE_OWNER_FILE), "hongguo-merge-v1:fixture\n").unwrap();
        fs::write(owned.join("0.mp4"), "owned").unwrap();
        fs::write(unmarked.join("0.mp4"), "unmarked").unwrap();
        fs::write(mixed.join(MERGE_OWNER_FILE), "hongguo-merge-v1:fixture\n").unwrap();
        fs::write(mixed.join("notes.txt"), "foreign").unwrap();
        cleanup_merge_temps(std::slice::from_ref(&root)).unwrap();
        assert!(!owned.exists());
        assert!(unmarked.join("0.mp4").exists());
        assert!(mixed.join("notes.txt").exists());
        let _ = fs::remove_dir_all(&root);
    }
    fn merge_fixture_info() -> Value {
        read_merge_info(&json!({
            "streams": [
                {"codec_type": "video", "codec_name": "h264", "codec_tag_string": "avc1", "profile": "High",
                 "width": 1080, "height": 1920, "pix_fmt": "yuv420p", "r_frame_rate": "30/1", "time_base": "1/90000",
                 "bit_rate": "2000000"},
                {"codec_type": "audio", "codec_name": "aac", "profile": "LC", "sample_rate": "44100",
                 "channels": 2, "channel_layout": "stereo", "extradata_hash": "aa", "time_base": "1/44100", "bit_rate": "128000"}
            ],
            "format": {"duration": "60", "bit_rate": "2200000", "size": "1000"}
        }))
        .unwrap()
    }

    struct MergeMockRunner {
        calls: std::sync::Mutex<Vec<Vec<String>>>,
    }

    impl ProcessRunner for MergeMockRunner {
        fn run(
            &self,
            _executable: &str,
            args: &[String],
            _env: Option<&std::collections::HashMap<String, String>>,
            _timeout: u64,
            _cancel: Option<Arc<AtomicBool>>,
        ) -> hg_media::ffmpeg::ProcessOutput {
            self.calls.lock().unwrap().push(args.to_vec());
            hg_media::ffmpeg::ProcessOutput {
                code: Some(0),
                ..Default::default()
            }
        }
        fn run_streaming(
            &self,
            _executable: &str,
            args: &[String],
            env: Option<&std::collections::HashMap<String, String>>,
            _timeout: u64,
            _cancel: Option<Arc<AtomicBool>>,
            on_stdout: &mut dyn FnMut(&str),
        ) -> hg_media::ffmpeg::ProcessOutput {
            let _ = env;
            self.calls.lock().unwrap().push(args.to_vec());
            let is_concat = args.windows(2).any(|w| w[0] == "-f" && w[1] == "concat");
            if is_concat {
                if let Some(output) = args.last() {
                    let _ = fs::write(output, b"merged-video-output");
                }
            }
            on_stdout("out_time_us=60000000\n");
            hg_media::ffmpeg::ProcessOutput {
                code: Some(0),
                stdout: "out_time_us=60000000\n".into(),
                ..Default::default()
            }
        }
    }

    fn merge_temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("hongguo-merge-run-{}-{}", name, random_alnum(6)));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn run_merge_copy_plan_publishes_output_and_reports_progress() {
        let dir = merge_temp_dir("copy");
        let output = dir.join("merged.mp4");
        let info = merge_fixture_info();
        let ordered = vec![
            MergeEpisode {
                path: dir.join("1.mp4").display().to_string(),
                vid_index: 1,
            },
            MergeEpisode {
                path: dir.join("2.mp4").display().to_string(),
                vid_index: 2,
            },
        ];
        let mut task = json!({
            "id": "merge-1",
            "output": output.display().to_string(),
            "startTime": merge_now_ms(),
            "totalBytes": 10_000_000,
        });
        let runner = MergeMockRunner {
            calls: std::sync::Mutex::new(Vec::new()),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let updates = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let updates_sink = updates.clone();
        let mut update = move |snapshot: &Value| updates_sink.borrow_mut().push(snapshot.clone());
        let mut probe = |_ffprobe: &str, _file: &str| -> Option<Value> { None };
        let mut pick = |_ffmpeg: &str| -> String { "libx264".into() };
        let mut free = |_path: &Path| -> Option<(u64, u64)> { Some((u64::MAX / 1024, 1024)) };
        run_merge(
            &mut task,
            &ordered,
            &dir,
            "/usr/bin/ffmpeg",
            "/usr/bin/ffprobe",
            &mut probe,
            Some(&[info.clone(), info.clone()]),
            &mut pick,
            false,
            &runner,
            cancel.clone(),
            &mut update,
            Some(&mut free),
            None,
        )
        .unwrap();
        assert_eq!(fs::read(&output).unwrap(), b"merged-video-output");
        assert_eq!(task["status"], json!("completed"));
        assert_eq!(task["progress"], json!(100));
        assert_eq!(task["done"], json!(2));
        assert_eq!(task["totalDuration"], json!(120.0));
        assert_eq!(task["episodeDurations"], json!([60.0, 60.0]));
        assert_eq!(task["outputBytes"], json!(19));
        assert_eq!(task["stage"], json!("completed"));
        assert!(task.get("cleanupWarning").is_none());
        assert!(updates
            .borrow()
            .iter()
            .any(|u| u.get("stage").and_then(Value::as_str) == Some("joining")));
        // Temporary merge directories are cleaned up.
        assert!(!fs::read_dir(&dir).unwrap().any(|entry| {
            entry
                .ok()
                .map(|e| e.file_name().to_string_lossy().starts_with(".merge-"))
                .unwrap_or(false)
        }));
        let calls = runner.calls.lock().unwrap();
        assert!(calls
            .iter()
            .any(|args| args.windows(2).any(|w| w[0] == "-f" && w[1] == "concat")));
        // Disk preflight failure keeps output absent and returns exact message shape.
        let output2 = dir.join("merged2.mp4");
        let mut task2 = json!({"id": "merge-2", "output": output2.display().to_string(), "totalBytes": 10_000_000});
        let mut free_low = |_path: &Path| -> Option<(u64, u64)> { Some((1, 1)) };
        let err = run_merge(
            &mut task2,
            &ordered,
            &dir,
            "/usr/bin/ffmpeg",
            "/usr/bin/ffprobe",
            &mut probe,
            Some(&[info.clone(), info.clone()]),
            &mut pick,
            false,
            &runner,
            Arc::new(AtomicBool::new(false)),
            &mut update,
            Some(&mut free_low),
            None,
        )
        .unwrap_err();
        assert!(err.starts_with("磁盘空间不足：需要约 "));
        assert!(!output2.exists());
        // Cancellation aborts before creating temp and returns 已取消.
        let mut task3 = json!({"id": "merge-3", "output": output2.display().to_string()});
        let err = run_merge(
            &mut task3,
            &ordered,
            &dir,
            "/usr/bin/ffmpeg",
            "/usr/bin/ffprobe",
            &mut probe,
            Some(&[info.clone(), info.clone()]),
            &mut pick,
            false,
            &runner,
            Arc::new(AtomicBool::new(true)),
            &mut update,
            Some(&mut free),
            None,
        )
        .unwrap_err();
        assert_eq!(err, "已取消");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_merge_records_probed_episode_durations_in_order() {
        let dir = merge_temp_dir("durations");
        let output = dir.join("merged.mp4");
        let ordered: Vec<MergeEpisode> = [("1.mp4", 10.25), ("2.mp4", 20.5), ("3.mp4", 60.0)]
            .iter()
            .enumerate()
            .map(|(i, (name, _))| MergeEpisode {
                path: dir.join(name).display().to_string(),
                vid_index: i as i64 + 1,
            })
            .collect();
        let mut task = json!({
            "id": "merge-durations",
            "output": output.display().to_string(),
            "startTime": merge_now_ms(),
            "totalBytes": 10_000_000,
        });
        let runner = MergeMockRunner {
            calls: std::sync::Mutex::new(Vec::new()),
        };
        let mut probe = |_ffprobe: &str, file: &str| -> Option<Value> {
            let duration = match Path::new(file).file_name().and_then(|n| n.to_str()) {
                Some("1.mp4") => 10.25,
                Some("2.mp4") => 20.5,
                Some("3.mp4") => 60.0,
                _ => return None,
            };
            let mut info = merge_fixture_info();
            info["duration"] = json!(duration);
            Some(info)
        };
        let mut pick = |_ffmpeg: &str| -> String { "libx264".into() };
        let mut free = |_path: &Path| -> Option<(u64, u64)> { Some((u64::MAX / 1024, 1024)) };
        let mut update = |_snapshot: &Value| {};
        run_merge(
            &mut task,
            &ordered,
            &dir,
            "/usr/bin/ffmpeg",
            "/usr/bin/ffprobe",
            &mut probe,
            None,
            &mut pick,
            false,
            &runner,
            Arc::new(AtomicBool::new(false)),
            &mut update,
            Some(&mut free),
            None,
        )
        .unwrap();
        assert_eq!(task["status"], json!("completed"));
        assert_eq!(task["totalDuration"], json!(90.75));
        assert_eq!(task["episodeDurations"], json!([10.25, 20.5, 60.0]));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_merge_video_encoder_args_configures_hardware_and_software() {
        let plan = json!({"fps": 30, "videoBitrate": 4000000});
        let nvenc = build_merge_video_encoder_args("h264_nvenc", &plan, false);
        assert!(nvenc.contains(&"h264_nvenc".to_string()));
        assert!(nvenc.windows(2).any(|w| w == ["-preset", "p4"]));
        assert!(nvenc.windows(2).any(|w| w == ["-pix_fmt", "yuv420p"]));
        assert!(nvenc.windows(2).any(|w| w == ["-bf", "0"]));
        assert!(nvenc.windows(2).any(|w| w == ["-g", "60"]));
        assert!(nvenc.windows(2).any(|w| w == ["-maxrate", "6000000"]));
        assert!(nvenc.windows(2).any(|w| w == ["-bufsize", "12000000"]));

        let vaapi = build_merge_video_encoder_args("h264_vaapi", &plan, false);
        let vf_index = vaapi.iter().position(|a| a == "-vf").unwrap();
        assert!(vaapi[vf_index + 1].ends_with("format=nv12,hwupload"));
        assert!(!vaapi.contains(&"-pix_fmt".to_string()));

        let qsv = build_merge_video_encoder_args("h264_qsv", &plan, false);
        assert!(qsv.windows(2).any(|w| w == ["-preset", "veryfast"]));
        assert!(qsv.windows(2).any(|w| w == ["-pix_fmt", "nv12"]));

        let mf = build_merge_video_encoder_args("h264_mf", &plan, false);
        assert!(!mf.contains(&"-bf".to_string()));

        let openh264 = build_merge_video_encoder_args("libopenh264", &plan, false);
        assert!(!openh264.contains(&"-profile:v".to_string()));

        let sw = build_merge_video_encoder_args("libx264", &plan, false);
        assert!(sw.windows(2).any(|w| w == ["-preset", "veryfast"]));
        assert!(sw.contains(&"-threads".to_string()));

        // Hardware frames keep the pixel format implicit.
        let hw_frames = build_merge_video_encoder_args("h264_nvenc", &plan, true);
        assert!(!hw_frames.contains(&"-pix_fmt".to_string()));
    }

    #[test]
    fn pick_merge_h264_encoder_honors_preference_and_invalidates_cache() {
        clear_merge_encoder_cache();
        let runner = MergeMockRunner {
            calls: std::sync::Mutex::new(Vec::new()),
        };
        // Listing advertises NVENC + AMF + libx264; probes fail for NVENC only.
        struct PickRunner {
            calls: std::sync::Mutex<Vec<Vec<String>>>,
        }
        impl ProcessRunner for PickRunner {
            fn run(
                &self,
                _executable: &str,
                args: &[String],
                _env: Option<&std::collections::HashMap<String, String>>,
                _timeout: u64,
                _cancel: Option<Arc<AtomicBool>>,
            ) -> hg_media::ffmpeg::ProcessOutput {
                self.calls.lock().unwrap().push(args.to_vec());
                if args.contains(&"-encoders".to_string()) {
                    return hg_media::ffmpeg::ProcessOutput {
                        code: Some(0),
                        stdout: " V....D h264_nvenc NVIDIA\n V....D h264_amf AMD\n V....D libx264 x264\n".into(),
                        ..Default::default()
                    };
                }
                if args.contains(&"h264_nvenc".to_string()) {
                    return hg_media::ffmpeg::ProcessOutput {
                        code: Some(1),
                        stderr: "Cannot load nvcuda.dll".into(),
                        ..Default::default()
                    };
                }
                hg_media::ffmpeg::ProcessOutput {
                    code: Some(0),
                    ..Default::default()
                }
            }
        }
        let pick_runner = PickRunner {
            calls: std::sync::Mutex::new(Vec::new()),
        };
        let picked =
            pick_merge_h264_encoder(&pick_runner, "/ffmpeg-a", "win32", Some("auto"), None)
                .unwrap();
        assert_eq!(picked, "h264_amf");
        // Cached: second call does not spawn new probes.
        let call_count = pick_runner.calls.lock().unwrap().len();
        assert_eq!(
            pick_merge_h264_encoder(&pick_runner, "/ffmpeg-a", "win32", Some("auto"), None)
                .unwrap(),
            "h264_amf"
        );
        assert_eq!(pick_runner.calls.lock().unwrap().len(), call_count);
        invalidate_merge_encoder_cache("/ffmpeg-a", "h264_amf");
        assert_eq!(
            pick_merge_h264_encoder(&pick_runner, "/ffmpeg-a", "win32", Some("auto"), None)
                .unwrap(),
            "h264_amf"
        );
        assert!(pick_runner.calls.lock().unwrap().len() > call_count);
        // CPU preference never probes hardware and selects libx264.
        clear_merge_encoder_cache();
        let before_cpu = pick_runner.calls.lock().unwrap().len();
        assert_eq!(
            pick_merge_h264_encoder(&pick_runner, "/ffmpeg-b", "win32", Some("cpu"), None).unwrap(),
            "libx264"
        );
        let all_cpu_calls = pick_runner.calls.lock().unwrap();
        let cpu_calls = &all_cpu_calls[before_cpu..];
        assert!(!cpu_calls
            .iter()
            .any(|args| args.contains(&"h264_nvenc".to_string())
                && !args.contains(&"-encoders".to_string())));
        assert!(cpu_calls
            .iter()
            .any(|args| args.contains(&"libx264".to_string())));
        let _ = runner;
    }
}
