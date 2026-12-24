//! Short-lived MP4 for a run of compatible episodes, compatible with
//! `src/native/group-movie.js`.

use crate::ffmpeg::local_media_env;
use crate::transcode::RunResult;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupMovieClip {
    pub start: f64,
    pub duration: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupMovieResult {
    pub output: PathBuf,
    pub clips: Vec<GroupMovieClip>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupMovieTools {
    pub ffmpeg: String,
    pub probe: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartInspection {
    pub duration: f64,
    pub scale: u64,
    pub signature: String,
}

fn check_cancel(cancel: Option<&AtomicBool>) -> Result<(), String> {
    if cancel
        .map(|flag| flag.load(Ordering::SeqCst))
        .unwrap_or(false)
    {
        Err("已取消".into())
    } else {
        Ok(())
    }
}

fn js_number(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                0.0
            } else {
                trimmed.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Some(Value::Bool(flag)) => {
            if *flag {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::Null) | None => f64::NAN,
        _ => f64::NAN,
    }
}

fn js_component(value: Option<&Value>) -> String {
    match value {
        Some(Value::Number(number)) => {
            if let Some(int) = number.as_i64() {
                int.to_string()
            } else if let Some(uint) = number.as_u64() {
                uint.to_string()
            } else if let Some(float) = number.as_f64() {
                if float.fract() == 0.0 && float.abs() < 9_007_199_254_740_992.0 {
                    format!("{}", float as i64)
                } else {
                    number.to_string()
                }
            } else {
                number.to_string()
            }
        }
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) => "null".into(),
        Some(other) => other.to_string(),
        None => "undefined".into(),
    }
}

fn time_base_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^1/(\d+)$").unwrap())
}

fn inspect_stdout(stdout: &str) -> Result<PartInspection, String> {
    let parsed: Value =
        serde_json::from_str(stdout).map_err(|_| "invalid probe output".to_string())?;
    let streams = parsed
        .get("streams")
        .and_then(Value::as_array)
        .ok_or_else(|| "invalid probe output".to_string())?;
    let video = streams
        .iter()
        .find(|s| s.get("codec_type").and_then(Value::as_str) == Some("video"));
    let audio = streams
        .iter()
        .find(|s| s.get("codec_type").and_then(Value::as_str) == Some("audio"));
    let Some(video) = video else {
        return Err("incompatible group streams".into());
    };
    let Some(audio) = audio else {
        return Err("incompatible group streams".into());
    };
    let codec_name = video.get("codec_name").and_then(Value::as_str);
    let extradata = video
        .get("extradata_hash")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty());
    if codec_name != Some("h264") || extradata.is_none() {
        return Err("incompatible group streams".into());
    }
    let duration = js_number(video.get("duration"));
    if !(duration > 0.1 && duration < 3600.0) {
        return Err("incompatible group streams".into());
    }
    let video_start = js_number(video.get("start_time"));
    let audio_start = js_number(audio.get("start_time"));
    if !(video_start.abs() < 0.05 && audio_start.abs() < 0.05) {
        return Err("incompatible group streams".into());
    }
    let audio_duration = js_number(audio.get("duration"));
    let duration_diff = (duration - audio_duration).abs();
    if !(duration_diff.is_finite() && duration_diff < 0.25) {
        return Err("incompatible group streams".into());
    }
    let time_base = video.get("time_base").and_then(Value::as_str).unwrap_or("");
    let scale = time_base_regex()
        .captures(time_base)
        .and_then(|caps| caps.get(1))
        .and_then(|m| m.as_str().parse::<u64>().ok());
    let Some(scale) = scale.filter(|value| (1000..=1_000_000_000).contains(value)) else {
        return Err("unsupported video timescale".into());
    };
    let signature = format!(
        "{}/{}/{}",
        js_component(video.get("width")),
        js_component(video.get("height")),
        extradata.unwrap_or("")
    );
    Ok(PartInspection {
        duration,
        scale,
        signature,
    })
}

fn inspect_args(file: &str) -> Vec<String> {
    [
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-f",
        "mov",
        "-show_entries",
        "stream=codec_type,codec_name,width,height,time_base,start_time,duration,extradata_hash",
        "-show_data_hash",
        "sha256",
        "-of",
        "json",
        file,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// Inspects one MP4 part using an injectable command runner.
pub fn inspect_part_with<F>(
    file: &Path,
    tools: &GroupMovieTools,
    cancel: Option<&AtomicBool>,
    mut run: F,
) -> Result<PartInspection, String>
where
    F: FnMut(&str, &[String], Option<&Path>, u64) -> Result<RunResult, String>,
{
    check_cancel(cancel)?;
    let args = inspect_args(&file.to_string_lossy());
    let result = run(&tools.probe, &args, None, 12_000)?;
    if result.code != 0 {
        let detail = result.stderr.trim();
        return Err(format!(
            "probe failed: {}",
            if detail.is_empty() {
                result.code.to_string()
            } else {
                detail.to_string()
            }
        ));
    }
    inspect_stdout(&result.stdout)
}

#[cfg(unix)]
fn statfs_available(path: &Path) -> Option<(u64, u64)> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc != 0 {
        return None;
    }
    Some((stat.f_bavail as u64, stat.f_bsize as u64))
}

#[cfg(not(unix))]
fn statfs_available(_path: &Path) -> Option<(u64, u64)> {
    None
}

/// Builds a grouped MP4 using an injectable command runner, matching
/// `buildMovie` in `src/native/group-movie.js`.
pub fn build_movie_with<F>(
    files: &[PathBuf],
    dir: &Path,
    tools: &GroupMovieTools,
    cancel: Option<Arc<AtomicBool>>,
    mut run: F,
) -> Result<GroupMovieResult, String>
where
    F: FnMut(&str, &[String], Option<&Path>, u64) -> Result<RunResult, String>,
{
    if files.len() < 2 || files.len() > 24 {
        return Err("invalid run".into());
    }
    let mut clips: Vec<GroupMovieClip> = Vec::new();
    let mut video_lines: Vec<String> = vec!["ffconcat version 1.0".into()];
    let mut inputs: Vec<String> = Vec::new();
    let mut filters: Vec<String> = Vec::new();
    let mut aliases: Vec<String> = Vec::new();
    let output = dir.join("group.mp4");
    let space = statfs_available(dir);
    let mut total = 0.0f64;
    let mut bytes: u64 = 0;
    let mut signature: Option<String> = None;
    let mut scale: Option<u64> = None;
    let cancel_ref = cancel.as_deref();
    for (i, original) in files.iter().enumerate() {
        check_cancel(cancel_ref)?;
        let stat = fs::symlink_metadata(original).map_err(|e| e.to_string())?;
        if !stat.is_file() {
            return Err("not a regular file".into());
        }
        bytes = bytes.saturating_add(stat.len());
        if bytes > 2 * 1024 * 1024 * 1024 {
            return Err("group disk budget".into());
        }
        if let Some((bavail, bsize)) = space {
            let budget = bytes as f64 * 2.25 + 768.0 * 1024.0 * 1024.0;
            if budget > bavail as f64 * bsize as f64 {
                return Err("group disk budget".into());
            }
        }
        let name = format!("part-{i}.mp4");
        let file = dir.join(&name);
        fs::copy(original, &file).map_err(|e| e.to_string())?;
        let info = inspect_part_with(&file, tools, cancel_ref, &mut run)?;
        if let Some(expected) = signature.as_deref() {
            if info.signature != expected {
                return Err("video configuration changed".into());
            }
        }
        signature = Some(info.signature.clone());
        let duration = info.duration;
        clips.push(GroupMovieClip {
            start: total,
            duration,
        });
        total += duration;
        // concat interprets all video packet timestamps in the first track's
        // timebase. A 30 -> 24 fps switch can change 1/15360 to 1/12288 with the
        // same SPS/PPS. Rescale those timestamps without dropping/creating frames.
        let target_scale = *scale.get_or_insert(info.scale);
        let mut source = name.clone();
        if info.scale != target_scale {
            source = format!("clock-{i}.mp4");
            let rescale_args: Vec<String> = [
                "-nostdin".to_string(),
                "-loglevel".into(),
                "error".into(),
                "-protocol_whitelist".into(),
                "file".into(),
                "-f".into(),
                "mov".into(),
                "-i".into(),
                name.clone(),
                "-map".into(),
                "0:v:0".into(),
                "-map".into(),
                "0:a:0".into(),
                "-c".into(),
                "copy".into(),
                "-video_track_timescale".into(),
                target_scale.to_string(),
                "-map_metadata".into(),
                "-1".into(),
                "-map_chapters".into(),
                "-1".into(),
                source.clone(),
            ]
            .to_vec();
            let rescale = run(&tools.ffmpeg, &rescale_args, Some(dir), 30_000)?;
            if rescale.code != 0 {
                return Err(format!(
                    "FFmpeg 退出码 {}：{}",
                    rescale.code,
                    rescale.stderr.trim()
                ));
            }
            let normalized = inspect_part_with(&dir.join(&source), tools, cancel_ref, &mut run)?;
            if normalized.scale != target_scale
                || normalized.signature != signature.clone().unwrap_or_default()
                || (normalized.duration - duration).abs() > 0.002
            {
                return Err("rescale failed".into());
            }
            let _ = fs::remove_file(&file);
        }
        aliases.push(source.clone());
        video_lines.push(format!("file {source}"));
        video_lines.push(format!("duration {duration:.6}"));
        inputs.extend(
            ["-protocol_whitelist", "file", "-f", "mov", "-i", &source]
                .iter()
                .map(|s| s.to_string()),
        );
        // Decode each track separately to honor its own AAC priming. Align to the
        // video clock, keeping both sides of a cut at zero without overlapping speech.
        let clip_start = clips[i].start;
        let samples = (total * 44100.0).round() as i64 - (clip_start * 44100.0).round() as i64;
        // A 10 ms raised-cosine ramp and 2 ms at zero on each side avoid
        // truncating speech at full scale and leave room for AAC pre-echo.
        filters.push(format!(
            "[{}:a:0]aresample=44100,aformat=channel_layouts=stereo,apad=whole_len={samples},atrim=end_sample={samples},asetpts=N/SR/TB,afade=t=in:ss=88:ns=441:curve=hsin,afade=t=out:ss={}:ns=441:curve=hsin[a{}]",
            i + 1,
            samples - 529,
            i
        ));
    }
    let concat_inputs: String = (0..clips.len())
        .map(|i| format!("[a{i}]"))
        .collect::<Vec<_>>()
        .join("");
    filters.push(format!(
        "{concat_inputs}concat=n={}:v=0:a=1[sound]",
        clips.len()
    ));
    check_cancel(cancel_ref)?;
    let ffconcat = format!("{}\n", video_lines.join("\n"));
    let ffconcat_path = dir.join("input.ffconcat");
    {
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        use std::io::Write;
        let mut file = options.open(&ffconcat_path).map_err(|e| e.to_string())?;
        file.write_all(ffconcat.as_bytes())
            .map_err(|e| e.to_string())?;
    }
    let mut args: Vec<String> = vec![
        "-nostdin".to_string(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-protocol_whitelist".into(),
        "file".into(),
        "-copyts".into(),
        "-f".into(),
        "concat".into(),
        "-safe".into(),
        "1".into(),
        "-i".into(),
        "input.ffconcat".into(),
    ];
    args.extend(inputs);
    let filter_graph = filters.join(";");
    args.extend(
        [
            "-filter_complex_threads",
            "1",
            "-filter_complex",
            filter_graph.as_str(),
            "-map",
            "0:v:0",
            "-map",
            "[sound]",
            "-c:v",
            "copy",
            "-c:a",
            "aac",
            "-b:a",
            "160k",
            "-threads:a",
            "1",
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
            "group.mp4",
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    check_cancel(cancel_ref)?;
    let final_run = run(&tools.ffmpeg, &args, Some(dir), 150_000)?;
    if final_run.code != 0 {
        return Err(format!(
            "FFmpeg 退出码 {}：{}",
            final_run.code,
            final_run.stderr.trim()
        ));
    }
    let result = inspect_part_with(&output, tools, cancel_ref, &mut run)?;
    if (result.duration - total).abs() > 0.01 {
        return Err("unexpected group duration".into());
    }
    let mut cleanup_names = aliases;
    cleanup_names.push("input.ffconcat".into());
    for name in &cleanup_names {
        let _ = fs::remove_file(dir.join(name));
    }
    Ok(GroupMovieResult { output, clips })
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

fn run_command(
    executable: &str,
    args: &[String],
    cwd: Option<&Path>,
    timeout_ms: u64,
    cancel: Option<&AtomicBool>,
) -> Result<RunResult, String> {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    check_cancel(cancel)?;
    let env = local_media_env(&std::env::vars().collect(), executable, host_platform());
    let mut command = Command::new(executable);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    command.env_clear();
    for (key, value) in env {
        command.env(key, value);
    }
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let stdout_handle = std::thread::spawn(move || {
        use std::io::Read;
        let mut buf = Vec::new();
        if let Some(pipe) = stdout_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });
    let stderr_handle = std::thread::spawn(move || {
        use std::io::Read;
        let mut buf = Vec::new();
        if let Some(pipe) = stderr_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });
    let started = Instant::now();
    let mut timed_out = false;
    let mut cancelled = false;
    let mut exit_code: Option<i32> = None;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                exit_code = status.code();
                break;
            }
            Ok(None) => {
                if cancel.map(|f| f.load(Ordering::SeqCst)).unwrap_or(false) {
                    cancelled = true;
                } else if timeout_ms > 0 && started.elapsed() >= Duration::from_millis(timeout_ms) {
                    timed_out = true;
                }
                if cancelled || timed_out {
                    let _ = child.kill();
                    exit_code = child.wait().ok().and_then(|s| s.code());
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break,
        }
    }
    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();
    if cancelled {
        return Err("已取消".into());
    }
    if timed_out {
        return Err("command timed out".into());
    }
    Ok(RunResult {
        code: exit_code.unwrap_or(-1),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

/// Builds a grouped MP4 using real ffmpeg and ffprobe processes.
pub fn build_movie(
    files: &[PathBuf],
    dir: &Path,
    tools: &GroupMovieTools,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<GroupMovieResult, String> {
    let cancel_for_run = cancel.clone();
    build_movie_with(files, dir, tools, cancel, |exe, args, cwd, timeout| {
        run_command(exe, args, cwd, timeout, cancel_for_run.as_deref())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn probe_json(duration: f64, scale: u64, width: u32, height: u32) -> String {
        json!({
            "streams": [
                {"codec_type":"video","codec_name":"h264","width":width,"height":height,
                 "time_base":format!("1/{scale}"),"start_time":"0.000000","duration":format!("{duration}"),
                 "extradata_hash":"abc123"},
                {"codec_type":"audio","codec_name":"aac","start_time":"0.000000",
                 "duration":format!("{duration}"),"extradata_hash":"def456"}
            ]
        })
        .to_string()
    }

    fn setup_files(dir: &Path) -> Vec<PathBuf> {
        let first = dir.join("source-1.mp4");
        let second = dir.join("source-2.mp4");
        fs::write(&first, b"first-media").unwrap();
        fs::write(&second, b"second-media").unwrap();
        vec![first, second]
    }

    fn tools() -> GroupMovieTools {
        GroupMovieTools {
            ffmpeg: "/usr/bin/ffmpeg".into(),
            probe: "/usr/bin/ffprobe".into(),
        }
    }

    #[test]
    fn builds_movie_and_cleans_private_aliases() {
        let dir = std::env::temp_dir().join(format!(
            "hg-group-movie-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let files = setup_files(&dir);
        let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let calls_sink = calls.clone();
        let dir_sink = dir.clone();
        let result = build_movie_with(
            &files,
            &dir,
            &tools(),
            None,
            move |exe, args, cwd, timeout| {
                calls_sink
                    .borrow_mut()
                    .push((exe.to_string(), args.to_vec(), timeout));
                let is_probe = exe == "/usr/bin/ffprobe";
                if is_probe {
                    let file = args.last().cloned().unwrap_or_default();
                    if file.ends_with("group.mp4") {
                        return Ok(RunResult {
                            code: 0,
                            stdout: probe_json(20.0, 15360, 1080, 1920),
                            stderr: String::new(),
                        });
                    }
                    let dur = 10.0;
                    return Ok(RunResult {
                        code: 0,
                        stdout: probe_json(dur, 15360, 1080, 1920),
                        stderr: String::new(),
                    });
                }
                if let Some(cwd) = cwd {
                    if let Some(last) = args.last() {
                        let _ = fs::write(cwd.join(last), b"group-output");
                    }
                } else if let Some(last) = args.last() {
                    let _ = fs::write(dir_sink.join(last), b"unused");
                }
                Ok(RunResult {
                    code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            },
        )
        .unwrap();
        assert_eq!(result.output, dir.join("group.mp4"));
        assert_eq!(
            result.clips,
            vec![
                GroupMovieClip {
                    start: 0.0,
                    duration: 10.0
                },
                GroupMovieClip {
                    start: 10.0,
                    duration: 10.0
                }
            ]
        );
        // Intermediate private aliases and concat manifest are removed.
        assert!(!dir.join("part-0.mp4").exists());
        assert!(!dir.join("part-1.mp4").exists());
        assert!(!dir.join("input.ffconcat").exists());
        let recorded = calls.borrow();
        // Final ffmpeg invocation has exact audio filtergraph.
        let final_call = recorded
            .iter()
            .rev()
            .find(|(exe, args, _)| {
                exe == "/usr/bin/ffmpeg" && args.contains(&"input.ffconcat".to_string())
            })
            .expect("final ffmpeg call");
        let filter_index = final_call
            .1
            .iter()
            .position(|a| a == "-filter_complex")
            .unwrap();
        let graph = &final_call.1[filter_index + 1];
        assert_eq!(
            graph,
            "[1:a:0]aresample=44100,aformat=channel_layouts=stereo,apad=whole_len=441000,atrim=end_sample=441000,asetpts=N/SR/TB,afade=t=in:ss=88:ns=441:curve=hsin,afade=t=out:ss=440471:ns=441:curve=hsin[a0];[2:a:0]aresample=44100,aformat=channel_layouts=stereo,apad=whole_len=441000,atrim=end_sample=441000,asetpts=N/SR/TB,afade=t=in:ss=88:ns=441:curve=hsin,afade=t=out:ss=440471:ns=441:curve=hsin[a1];[a0][a1]concat=n=2:v=0:a=1[sound]"
        );
        assert_eq!(final_call.2, 150_000);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rescales_mismatched_timescale_and_removes_part() {
        let dir = std::env::temp_dir().join(format!(
            "hg-group-rescale-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let files = setup_files(&dir);
        let rescale_seen = std::rc::Rc::new(std::cell::RefCell::new(false));
        let rescale_seen_sink = rescale_seen.clone();
        let dir_sink = dir.clone();
        let _ = build_movie_with(&files, &dir, &tools(), None, move |exe, args, cwd, _| {
            if exe == "/usr/bin/ffprobe" {
                let file = args.last().cloned().unwrap_or_default();
                let scale = if file.ends_with("part-1.mp4") {
                    12288
                } else {
                    15360
                };
                let duration = if file.ends_with("group.mp4") {
                    20.0
                } else {
                    10.0
                };
                return Ok(RunResult {
                    code: 0,
                    stdout: probe_json(duration, scale, 1080, 1920),
                    stderr: String::new(),
                });
            }
            if args.iter().any(|a| a == "-video_track_timescale") {
                let pos = args
                    .iter()
                    .position(|a| a == "-video_track_timescale")
                    .unwrap();
                assert_eq!(args[pos + 1], "15360");
                assert!(args.contains(&"copy".to_string()));
                *rescale_seen_sink.borrow_mut() = true;
                let out = args.last().unwrap();
                let base = cwd.unwrap_or(&dir_sink);
                fs::write(base.join(out), b"rescaled").unwrap();
            } else if let Some(base) = cwd {
                if let Some(out) = args.last() {
                    fs::write(base.join(out), b"output").unwrap();
                }
            }
            Ok(RunResult {
                code: 0,
                stdout: String::new(),
                stderr: String::new(),
            })
        })
        .unwrap();
        assert!(*rescale_seen.borrow());
        assert!(!dir.join("part-1.mp4").exists());
        assert!(!dir.join("part-0.mp4").exists());
        assert!(!dir.join("clock-1.mp4").exists());
        assert!(!dir.join("input.ffconcat").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_incompatible_streams_signatures_and_invalid_runs() {
        let dir = std::env::temp_dir().join(format!(
            "hg-group-reject-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let files = setup_files(&dir);
        // Too few / too many files.
        let err = build_movie_with(&files[..1], &dir, &tools(), None, |_e, _a, _c, _t| {
            Ok(RunResult::default())
        })
        .unwrap_err();
        assert_eq!(err, "invalid run");
        let many: Vec<PathBuf> = (0..25).map(|_| files[0].clone()).collect();
        let err = build_movie_with(&many, &dir, &tools(), None, |_e, _a, _c, _t| {
            Ok(RunResult::default())
        })
        .unwrap_err();
        assert_eq!(err, "invalid run");
        // Non-H.264 streams rejected.
        let err = build_movie_with(&files, &dir, &tools(), None, |_e, _a, _c, _t| {
            Ok(RunResult {
                code: 0,
                stdout: json!({
                    "streams": [
                        {"codec_type":"video","codec_name":"hevc","width":1080,"height":1920,
                         "time_base":"1/15360","start_time":"0","duration":"10","extradata_hash":"abc"},
                        {"codec_type":"audio","start_time":"0","duration":"10"}
                    ]
                })
                .to_string(),
                stderr: String::new(),
            })
        })
        .unwrap_err();
        assert_eq!(err, "incompatible group streams");
        // Configuration change between parts rejected.
        let mut probe_count = 0;
        let err = build_movie_with(&files, &dir, &tools(), None, move |_e, _a, _c, _t| {
            probe_count += 1;
            Ok(RunResult {
                code: 0,
                stdout: probe_json(10.0, 15360, 1080, 1920).replace(
                    "abc123",
                    if probe_count == 1 {
                        "abc123"
                    } else {
                        "different"
                    },
                ),
                stderr: String::new(),
            })
        })
        .unwrap_err();
        assert_eq!(err, "video configuration changed");
        // Cancellation aborts before doing work.
        let cancel = Arc::new(AtomicBool::new(true));
        let err = build_movie_with(&files, &dir, &tools(), Some(cancel), |_e, _a, _c, _t| {
            panic!("cancelled run must not spawn")
        })
        .unwrap_err();
        assert_eq!(err, "已取消");
        // Symlink inputs are not regular files.
        #[cfg(unix)]
        {
            let link = dir.join("link.mp4");
            let _ = fs::remove_file(&link);
            std::os::unix::fs::symlink(&files[0], &link).unwrap();
            let err = build_movie_with(
                &[link, files[1].clone()],
                &dir,
                &tools(),
                None,
                |_e, _a, _c, _t| Ok(RunResult::default()),
            )
            .unwrap_err();
            assert_eq!(err, "not a regular file");
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
