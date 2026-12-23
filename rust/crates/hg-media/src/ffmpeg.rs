//! FFmpeg/FFprobe discovery, child-process helpers, probing and decode checks
//! compatible with `resolveFfmpeg`, `probeDuration`, `probeVideoInfo`,
//! `verifyDownloadDecode`, `decryptContentKeyFile`, `pickH264Encoder` and
//! `pickHardwareEncoder` in `main.js` / `hardware-encoder.js`.

use crate::hardware::{
    hardware_candidates, hardware_encoder_args, parse_available_encoders, parse_progress_seconds,
    validate_probe_input,
};
use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

pub const PROXY_ENV_KEYS: [&str; 8] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "http_proxy",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
    "NO_PROXY",
    "no_proxy",
];

#[derive(Debug, Clone, Default)]
pub struct ProcessOutput {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub spawn_error: Option<String>,
    pub cancelled: bool,
}

impl ProcessOutput {
    pub fn ok(&self) -> bool {
        !self.timed_out && !self.cancelled && self.spawn_error.is_none() && self.code == Some(0)
    }
}

pub trait ProcessRunner: Send + Sync {
    fn run(
        &self,
        executable: &str,
        args: &[String],
        env: Option<&HashMap<String, String>>,
        timeout_ms: u64,
        cancel: Option<Arc<AtomicBool>>,
    ) -> ProcessOutput;

    /// Runs a process and delivers stdout text progressively. Default
    /// implementations call `run` and deliver the complete stdout at the end.
    fn run_streaming(
        &self,
        executable: &str,
        args: &[String],
        env: Option<&HashMap<String, String>>,
        timeout_ms: u64,
        cancel: Option<Arc<AtomicBool>>,
        on_stdout: &mut dyn FnMut(&str),
    ) -> ProcessOutput {
        let out = self.run(executable, args, env, timeout_ms, cancel);
        if !out.stdout.is_empty() {
            on_stdout(&out.stdout);
        }
        out
    }
}

#[derive(Debug, Default)]
pub struct StdProcessRunner;

impl ProcessRunner for StdProcessRunner {
    fn run(
        &self,
        executable: &str,
        args: &[String],
        env: Option<&HashMap<String, String>>,
        timeout_ms: u64,
        cancel: Option<Arc<AtomicBool>>,
    ) -> ProcessOutput {
        if cancel
            .as_ref()
            .map(|c| c.load(Ordering::SeqCst))
            .unwrap_or(false)
        {
            return ProcessOutput {
                cancelled: true,
                ..Default::default()
            };
        }
        let mut command = Command::new(executable);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(env) = env {
            command.env_clear();
            for (key, value) in env {
                command.env(key, value);
            }
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                return ProcessOutput {
                    spawn_error: Some(error.to_string()),
                    ..Default::default()
                }
            }
        };
        let mut stdout_pipe = child.stdout.take();
        let mut stderr_pipe = child.stderr.take();
        let stdout_handle = thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(pipe) = stdout_pipe.as_mut() {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        });
        let stderr_handle = thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(pipe) = stderr_pipe.as_mut() {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        });
        let started = Instant::now();
        let mut timed_out = false;
        let mut cancelled = false;
        let mut exit_code = None;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    exit_code = status.code();
                    break;
                }
                Ok(None) => {
                    if cancel
                        .as_ref()
                        .map(|c| c.load(Ordering::SeqCst))
                        .unwrap_or(false)
                    {
                        cancelled = true;
                    } else if timeout_ms > 0
                        && started.elapsed() >= Duration::from_millis(timeout_ms)
                    {
                        timed_out = true;
                    }
                    if cancelled || timed_out {
                        terminate_child(&mut child);
                        exit_code = child.wait().ok().and_then(|s| s.code());
                        break;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
        let stdout = stdout_handle.join().unwrap_or_default();
        let stderr = stderr_handle.join().unwrap_or_default();
        ProcessOutput {
            code: exit_code,
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
            timed_out,
            spawn_error: None,
            cancelled,
        }
    }

    fn run_streaming(
        &self,
        executable: &str,
        args: &[String],
        env: Option<&HashMap<String, String>>,
        timeout_ms: u64,
        cancel: Option<Arc<AtomicBool>>,
        on_stdout: &mut dyn FnMut(&str),
    ) -> ProcessOutput {
        if cancel
            .as_ref()
            .map(|c| c.load(Ordering::SeqCst))
            .unwrap_or(false)
        {
            return ProcessOutput {
                cancelled: true,
                ..Default::default()
            };
        }
        let mut command = Command::new(executable);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(env) = env {
            command.env_clear();
            for (key, value) in env {
                command.env(key, value);
            }
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                return ProcessOutput {
                    spawn_error: Some(error.to_string()),
                    ..Default::default()
                }
            }
        };
        let mut stdout_pipe = child.stdout.take();
        let mut stderr_pipe = child.stderr.take();
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let stdout_handle = thread::spawn(move || {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 8192];
            if let Some(pipe) = stdout_pipe.as_mut() {
                loop {
                    match pipe.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            let text = String::from_utf8_lossy(&chunk[..n]).into_owned();
                            if tx.send(text).is_err() {
                                // Continue draining so the child never blocks on a full pipe.
                            }
                        }
                        Err(_) => break,
                    }
                }
            }
            buf
        });
        let stderr_handle = thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(pipe) = stderr_pipe.as_mut() {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        });
        let started = Instant::now();
        let mut timed_out = false;
        let mut cancelled = false;
        let mut exit_code = None;
        loop {
            while let Ok(text) = rx.try_recv() {
                on_stdout(&text);
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    exit_code = status.code();
                    break;
                }
                Ok(None) => {
                    if cancel
                        .as_ref()
                        .map(|c| c.load(Ordering::SeqCst))
                        .unwrap_or(false)
                    {
                        cancelled = true;
                    } else if timeout_ms > 0
                        && started.elapsed() >= Duration::from_millis(timeout_ms)
                    {
                        timed_out = true;
                    }
                    if cancelled || timed_out {
                        terminate_child(&mut child);
                        exit_code = child.wait().ok().and_then(|s| s.code());
                        break;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
        let mut trailing = String::new();
        while let Ok(text) = rx.try_recv() {
            trailing.push_str(&text);
        }
        let stdout = stdout_handle.join().unwrap_or_default();
        let stderr = stderr_handle.join().unwrap_or_default();
        if !trailing.is_empty() {
            on_stdout(&trailing);
        }
        ProcessOutput {
            code: exit_code,
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
            timed_out,
            spawn_error: None,
            cancelled,
        }
    }
}

fn terminate_child(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        if pid > 0 {
            unsafe {
                libc::kill(pid, libc::SIGTERM);
            }
        }
    }
    #[cfg(windows)]
    {
        let _ = child.kill();
    }
    let deadline = Instant::now() + Duration::from_millis(2000);
    while Instant::now() < deadline {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        if pid > 0 {
            unsafe {
                libc::kill(pid, libc::SIGKILL);
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = child.kill();
    }
}

fn strip_appimage_library_paths(
    env: &mut HashMap<String, String>,
    executable: &str,
    app_dir: &str,
) {
    if app_dir.is_empty() || executable.is_empty() {
        return;
    }
    let app = absolute_clean(Path::new(app_dir));
    let exe = absolute_clean(Path::new(executable));
    if exe == app || exe.starts_with(&app) {
        return;
    }
    for key in ["LD_LIBRARY_PATH", "LD_PRELOAD"] {
        let Some(raw) = env.get(key).cloned() else {
            continue;
        };
        if raw.is_empty() {
            continue;
        }
        let kept: Vec<String> = raw
            .split(':')
            .filter(|entry| {
                if entry.is_empty() {
                    return false;
                }
                let item = absolute_clean(Path::new(entry));
                item != app && !item.starts_with(&app)
            })
            .map(|s| s.to_string())
            .collect();
        if kept.is_empty() {
            env.remove(key);
        } else {
            env.insert(key.to_string(), kept.join(":"));
        }
    }
}

fn absolute_clean(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut out = PathBuf::new();
    for component in joined.components() {
        use std::path::Component;
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Copies the environment for media child processes: strips proxy variables and
/// AppImage LD_LIBRARY_PATH/LD_PRELOAD entries that point at the bundled tools.
pub fn local_media_env(
    base: &HashMap<String, String>,
    executable: &str,
    platform: &str,
) -> HashMap<String, String> {
    let mut copy = base.clone();
    for key in PROXY_ENV_KEYS {
        copy.remove(key);
    }
    if platform == "linux" {
        if let Some(app_dir) = copy.get("APPDIR").cloned() {
            if !app_dir.is_empty() {
                strip_appimage_library_paths(&mut copy, executable, &app_dir);
            }
        }
    }
    copy
}

pub struct ResolveOptions<'a> {
    pub platform: &'a str,
    pub arch: &'a str,
    pub packaged: bool,
    pub resources_path: Option<&'a Path>,
    pub app_dir: &'a Path,
    pub path_env: &'a str,
    pub local_appdata: Option<&'a str>,
    pub env: HashMap<String, String>,
    pub runner: &'a dyn ProcessRunner,
}

fn linux_probe_cache() -> &'static Mutex<HashMap<String, (u64, bool)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (u64, bool)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn file_mtime_ms(file: &str) -> Option<u64> {
    let meta = fs::metadata(file).ok()?;
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
}

fn can_run_on_linux(file: &str, opts: &ResolveOptions) -> bool {
    if opts.platform != "linux" {
        return true;
    }
    let Some(mtime_ms) = file_mtime_ms(file) else {
        return false;
    };
    if let Ok(cache) = linux_probe_cache().lock() {
        if let Some((cached_mtime, ok)) = cache.get(file) {
            if *cached_mtime == mtime_ms {
                return *ok;
            }
        }
    }
    let mut env = opts.env.clone();
    if let Some(app_dir) = env.get("APPDIR").cloned() {
        if !app_dir.is_empty() {
            strip_appimage_library_paths(&mut env, file, &app_dir);
        }
    }
    let result = opts
        .runner
        .run(file, &["-version".to_string()], Some(&env), 3000, None);
    let ok = result.ok();
    if let Ok(mut cache) = linux_probe_cache().lock() {
        cache.insert(file.to_string(), (mtime_ms, ok));
    }
    ok
}

fn path_is_executable(file: &Path, platform: &str) -> bool {
    let Ok(meta) = fs::metadata(file) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    if platform == "win32" {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn find_file_recursive(dir: &Path, file_name: &str, depth: i32) -> Option<PathBuf> {
    if depth < 0 {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    let entries: Vec<_> = entries.flatten().collect();
    for entry in &entries {
        if entry.file_type().map(|t| t.is_file()).unwrap_or(false)
            && entry
                .file_name()
                .to_string_lossy()
                .eq_ignore_ascii_case(file_name)
        {
            return Some(entry.path());
        }
    }
    for entry in &entries {
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            if let Some(found) = find_file_recursive(&entry.path(), file_name, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

/// Discovery order: bundled binaries first, then (dev builds, and Linux system
/// fallback for ffmpeg/ffprobe) PATH/standard directories and WinGet.
pub fn resolve_ffmpeg(name: &str, opts: &ResolveOptions) -> Option<PathBuf> {
    let executable = if opts.platform == "win32" {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let dev_lookup = !opts.packaged;
    let linux_system_fallback = opts.platform == "linux" && (name == "ffmpeg" || name == "ffprobe");
    let mut bundled: Vec<PathBuf> = Vec::new();
    if let Some(resources) = opts.resources_path {
        bundled.push(resources.join("bin").join(&executable));
    }
    bundled.push(
        opts.app_dir
            .join("build")
            .join("ffmpeg")
            .join(format!("{}-{}", opts.platform, opts.arch))
            .join(&executable),
    );
    bundled.push(opts.app_dir.join("build").join("ffmpeg").join(&executable));
    let mut system: Vec<PathBuf> = Vec::new();
    if dev_lookup || linux_system_fallback {
        let delimiter = if opts.platform == "win32" { ';' } else { ':' };
        let mut seen = Vec::new();
        let mut push_dir = |dir: &str| {
            let bare = if opts.platform == "win32" {
                dir.trim_matches('"').to_string()
            } else {
                dir.to_string()
            };
            if bare.is_empty() || seen.contains(&bare) {
                return;
            }
            seen.push(bare.clone());
            system.push(Path::new(&bare).join(&executable));
        };
        for dir in opts.path_env.split(delimiter) {
            push_dir(dir);
        }
        if linux_system_fallback {
            push_dir("/usr/local/bin");
            push_dir("/usr/bin");
            push_dir("/bin");
        }
    }
    for candidate in bundled.into_iter().chain(system.into_iter()) {
        if !path_is_executable(&candidate, opts.platform) {
            continue;
        }
        let Some(text) = candidate.to_str() else {
            continue;
        };
        if can_run_on_linux(text, opts) {
            return Some(candidate);
        }
    }
    if !dev_lookup || opts.platform != "win32" {
        return None;
    }
    let base = opts.local_appdata?;
    if base.is_empty() {
        return None;
    }
    let packages = Path::new(base)
        .join("Microsoft")
        .join("WinGet")
        .join("Packages");
    let entries = fs::read_dir(packages).ok()?;
    let mut dirs: Vec<_> = entries.flatten().collect();
    dirs.sort_by_key(|entry| entry.file_name());
    for entry in dirs {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.to_lowercase().contains("ffmpeg") {
            continue;
        }
        if let Some(found) = find_file_recursive(&entry.path(), &executable, 6) {
            return Some(found);
        }
    }
    None
}

pub fn resolve_ffmpeg_from_process(
    name: &str,
    packaged: bool,
    runner: &dyn ProcessRunner,
) -> Option<PathBuf> {
    let platform = if cfg!(target_os = "windows") {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    let env: HashMap<String, String> = std::env::vars().collect();
    let exe_dir = std::env::current_exe().ok();
    let app_dir = exe_dir
        .as_ref()
        .and_then(|p| p.parent().map(|x| x.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let resources = std::env::var("HONGGUO_RESOURCES_PATH")
        .ok()
        .map(PathBuf::from)
        .or_else(|| exe_dir.as_ref().and_then(|_| None));
    let path_env = env.get("PATH").cloned().unwrap_or_default();
    let local_appdata = env.get("LOCALAPPDATA").cloned();
    let opts = ResolveOptions {
        platform,
        arch,
        packaged,
        resources_path: resources.as_deref(),
        app_dir: &app_dir,
        path_env: &path_env,
        local_appdata: local_appdata.as_deref(),
        env,
        runner,
    };
    resolve_ffmpeg(name, &opts)
}

pub fn require_bytevc2_executable(opts: &ResolveOptions) -> Result<PathBuf, String> {
    resolve_ffmpeg("librempeg", opts)
        .ok_or_else(|| "未找到内置 ByteVC2 解码组件，请重新下载完整版本后重试".to_string())
}

pub fn probe_duration_args(file: &str) -> Vec<String> {
    vec![
        "-v".into(),
        "error".into(),
        "-protocol_whitelist".into(),
        "file,pipe".into(),
        "-show_entries".into(),
        "format=duration".into(),
        "-of".into(),
        "default=nw=1:nk=1".into(),
        file.into(),
    ]
}

pub fn probe_video_args(file: &str) -> Vec<String> {
    vec![
        "-v".into(), "error".into(), "-protocol_whitelist".into(), "file,pipe".into(),
        "-show_data_hash".into(), "sha256".into(),
        "-show_entries".into(),
        "stream=codec_type,codec_name,codec_tag_string,profile,level,width,height,pix_fmt,sample_aspect_ratio,r_frame_rate,time_base,extradata_hash,sample_rate,channels,channel_layout,bit_rate,color_range,color_space,color_transfer,color_primaries,field_order:format=duration,bit_rate,size".into(),
        "-of".into(), "json".into(), file.into(),
    ]
}

pub fn probe_duration(
    runner: &dyn ProcessRunner,
    ffprobe: &str,
    file: &str,
    cancel: Option<Arc<AtomicBool>>,
) -> f64 {
    let env = local_media_env(
        &std::env::vars().collect(),
        ffprobe,
        if cfg!(target_os = "linux") {
            "linux"
        } else {
            ""
        },
    );
    let out = runner.run(
        ffprobe,
        &probe_duration_args(file),
        Some(&env),
        30000,
        cancel,
    );
    if !out.ok() {
        return 0.0;
    }
    out.stdout
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
}

pub fn probe_video_info_json(
    runner: &dyn ProcessRunner,
    ffprobe: &str,
    file: &str,
    cancel: Option<Arc<AtomicBool>>,
    reject_tool_errors: bool,
) -> Result<Option<Value>, String> {
    let env = local_media_env(
        &std::env::vars().collect(),
        ffprobe,
        if cfg!(target_os = "linux") {
            "linux"
        } else {
            ""
        },
    );
    let out = runner.run(ffprobe, &probe_video_args(file), Some(&env), 30000, cancel);
    if !out.ok() {
        if reject_tool_errors && (out.spawn_error.is_some() || out.timed_out || out.cancelled) {
            return Err("视频检查工具无法运行，请检查安装与权限后重试".into());
        }
        return Ok(None);
    }
    Ok(serde_json::from_str::<Value>(&out.stdout).ok())
}

pub fn verify_decode_args(file: &str) -> Vec<String> {
    vec![
        "-v".into(),
        "error".into(),
        "-xerror".into(),
        "-nostdin".into(),
        "-protocol_whitelist".into(),
        "file,pipe".into(),
        "-i".into(),
        file.into(),
        "-t".into(),
        "3".into(),
        "-f".into(),
        "null".into(),
        "-".into(),
    ]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyDecodeError {
    ToolUnavailable(String),
    MediaDecode(String),
    Cancelled,
}

pub fn verify_download_decode(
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
        .map(|c| c.load(Ordering::SeqCst))
        .unwrap_or(false)
    {
        return Err(VerifyDecodeError::Cancelled);
    }
    let env = local_media_env(
        &std::env::vars().collect(),
        ffmpeg,
        if cfg!(target_os = "linux") {
            "linux"
        } else {
            ""
        },
    );
    let out = runner.run(ffmpeg, &verify_decode_args(file), Some(&env), 30000, cancel);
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

pub fn decrypt_content_key_args(input: &str, output: &str, content_key: &str) -> Vec<String> {
    vec![
        "-y".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-protocol_whitelist".into(),
        "file,pipe".into(),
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

/// Uses native FFmpeg for CENC `senc` and `saiz`/`saio` layouts. Diagnostics are
/// discarded: they may include private paths or key material.
pub fn decrypt_content_key_file<R, C>(
    runner: &dyn ProcessRunner,
    ffmpeg: Option<&str>,
    input: &str,
    output: &str,
    content_key: &str,
    cancel: Option<Arc<AtomicBool>>,
    mut cleanup_output: C,
) -> Result<(), String>
where
    C: FnMut() -> Result<(), String>,
{
    let key_re = Regex::new(r"(?i)^[a-f\d]{32}$").unwrap();
    if !key_re.is_match(content_key) {
        return Err("片源解密密钥格式无效".into());
    }
    if cancel
        .as_ref()
        .map(|c| c.load(Ordering::SeqCst))
        .unwrap_or(false)
    {
        return Err("已取消媒体解密".into());
    }
    let executable = ffmpeg.ok_or_else(|| {
        "未找到内置 FFmpeg，无法准备该片源。请重新下载完整发行包并运行；若已自行安装 FFmpeg，请完全退出软件后重启再试".to_string()
    })?;
    let _ = &mut cleanup_output;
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
        &decrypt_content_key_args(input, output, content_key),
        Some(&env),
        0,
        cancel.clone(),
    );
    let result = if out.cancelled
        || cancel
            .as_ref()
            .map(|c| c.load(Ordering::SeqCst))
            .unwrap_or(false)
    {
        Err("已取消媒体解密".to_string())
    } else if out.spawn_error.is_some() {
        Err("无法启动内置 FFmpeg".into())
    } else if out.code != Some(0) {
        Err(format!(
            "媒体解密失败（FFmpeg 退出码 {}），请重新获取片源后重试",
            out.code.unwrap_or(-1)
        ))
    } else {
        let size = fs::metadata(output).map(|m| m.len()).unwrap_or(0);
        if size == 0 {
            Err("媒体解密没有生成可用文件".into())
        } else {
            Ok(())
        }
    };
    if let Err(error) = result {
        let _ = cleanup_output();
        return Err(error);
    }
    Ok(())
}

pub fn pick_h264_encoder(
    runner: &dyn ProcessRunner,
    ffmpeg: &str,
    platform: &str,
    cancel: Option<Arc<AtomicBool>>,
) -> String {
    let env = local_media_env(
        &std::env::vars().collect(),
        ffmpeg,
        if platform == "linux" { "linux" } else { "" },
    );
    let listed = runner.run(
        ffmpeg,
        &["-hide_banner".into(), "-encoders".into()],
        Some(&env),
        20000,
        cancel.clone(),
    );
    if cancel
        .as_ref()
        .map(|c| c.load(Ordering::SeqCst))
        .unwrap_or(false)
    {
        return "libx264".into();
    }
    let available: Vec<String> = parse_available_encoders(&listed.stdout);
    let preferred: Vec<&str> = match platform {
        "darwin" => vec!["h264_videotoolbox", "libx264"],
        "linux" => vec!["libx264", "libopenh264"],
        _ => vec!["libx264"],
    };
    let mut candidates: Vec<&str> = preferred
        .into_iter()
        .filter(|enc| available.iter().any(|a| a == enc))
        .collect();
    if !candidates.contains(&"libx264") && !candidates.contains(&"libopenh264") {
        candidates.push("libx264");
    }
    for enc in candidates {
        if cancel
            .as_ref()
            .map(|c| c.load(Ordering::SeqCst))
            .unwrap_or(false)
        {
            break;
        }
        let mut args = vec![
            "-hide_banner".into(),
            "-v".into(),
            "error".into(),
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            "color=c=black:s=64x64:d=0.1".into(),
            "-frames:v".into(),
            "1".into(),
            "-c:v".into(),
            enc.to_string(),
            "-f".into(),
            "null".into(),
            "-".into(),
        ];
        let result = runner.run(ffmpeg, &args, Some(&env), 25000, cancel.clone());
        if result.code == Some(0) {
            return enc.to_string();
        }
        args.clear();
    }
    "libx264".into()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardwareEncoderPick {
    pub encoder: String,
}

pub fn pick_hardware_encoder(
    runner: &dyn ProcessRunner,
    executable: &str,
    platform: &str,
    input: Option<&str>,
    content_key: Option<&str>,
    cancel: Option<Arc<AtomicBool>>,
    timeout_ms: u64,
) -> Result<Option<HardwareEncoderPick>, String> {
    if cancel
        .as_ref()
        .map(|c| c.load(Ordering::SeqCst))
        .unwrap_or(false)
    {
        return Err("硬件编码检测已取消".into());
    }
    let candidates = hardware_candidates(platform);
    if candidates.is_empty() {
        return Ok(None);
    }
    let mut input_args: Vec<String> = Vec::new();
    if let Some(key) = content_key {
        input_args.push("-decryption_key".into());
        input_args.push(key.to_string());
    }
    if let Some(path) = input {
        input_args.push("-i".into());
        input_args.push(path.to_string());
    }
    validate_probe_input(&input_args).map_err(|code| {
        if code == "HARDWARE_PROBE_INPUT_FAILED" {
            "硬件编码检测无法读取当前视频，请重新获取片源后重试".to_string()
        } else {
            code.to_string()
        }
    })?;
    let bound = if timeout_ms == 0 {
        12000
    } else {
        timeout_ms.clamp(1, 12000)
    };
    let env = local_media_env(
        &std::env::vars().collect(),
        executable,
        if platform == "linux" { "linux" } else { "" },
    );
    let listed = runner.run(
        executable,
        &["-hide_banner".into(), "-encoders".into()],
        Some(&env),
        bound.min(3000),
        cancel.clone(),
    );
    if !listed.ok() {
        return Ok(None);
    }
    let available = parse_available_encoders(&listed.stdout);
    for encoder in candidates {
        if !available.iter().any(|item| item == encoder) {
            continue;
        }
        let mut args: Vec<String> = vec![
            "-hide_banner".into(),
            "-nostdin".into(),
            "-v".into(),
            "error".into(),
            "-progress".into(),
            "pipe:1".into(),
            "-nostats".into(),
            "-protocol_whitelist".into(),
            "file,pipe".into(),
            "-threads".into(),
            "2".into(),
        ];
        args.extend(input_args.clone());
        args.extend([
            "-t".into(),
            "1".into(),
            "-frames:v".into(),
            "12".into(),
            "-map".into(),
            "0:v:0".into(),
            "-an".into(),
        ]);
        args.extend(hardware_encoder_args(encoder).map_err(|e| e)?);
        args.extend(["-f".into(), "null".into(), "-".into()]);
        let result = runner.run(executable, &args, Some(&env), bound, cancel.clone());
        let input_error_re = Regex::new(r"Error opening input|Error reading input|Invalid data found|moov atom not found|No such file|Permission denied|No space left|Read-only file system|Disk quota|Input/output error|File too large|Cannot allocate memory|Out of memory|Error while decoding|Error submitting packet|corrupt|decryption").unwrap();
        if input_error_re.is_match(&result.stderr) {
            return Err("硬件编码检测无法读取当前视频，请重新获取片源后重试".into());
        }
        let frame_re = Regex::new(r"(?m)^frame=\s*[1-9]\d*\s*$").unwrap();
        if result.ok() && frame_re.is_match(&result.stdout) {
            return Ok(Some(HardwareEncoderPick {
                encoder: encoder.to_string(),
            }));
        }
    }
    Ok(None)
}

pub fn parse_progress_output(stdout: &str) -> Vec<f64> {
    parse_progress_seconds(stdout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    struct MockRunner {
        calls: StdMutex<Vec<(String, Vec<String>, Option<HashMap<String, String>>)>>,
        outputs: StdMutex<Vec<ProcessOutput>>,
    }

    impl MockRunner {
        fn new(outputs: Vec<ProcessOutput>) -> Self {
            Self {
                calls: StdMutex::new(Vec::new()),
                outputs: StdMutex::new(outputs),
            }
        }
    }

    impl ProcessRunner for MockRunner {
        fn run(
            &self,
            executable: &str,
            args: &[String],
            env: Option<&HashMap<String, String>>,
            _timeout: u64,
            _cancel: Option<Arc<AtomicBool>>,
        ) -> ProcessOutput {
            self.calls
                .lock()
                .unwrap()
                .push((executable.to_string(), args.to_vec(), env.cloned()));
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

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hg-ffmpeg-{}-{}-{}",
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

    fn touch_exec(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn opts<'a>(
        dir: &'a Path,
        platform: &'a str,
        packaged: bool,
        resources: Option<&'a Path>,
        path_env: &'a str,
        env: HashMap<String, String>,
        runner: &'a dyn ProcessRunner,
    ) -> ResolveOptions<'a> {
        ResolveOptions {
            platform,
            arch: "x64",
            packaged,
            resources_path: resources,
            app_dir: dir,
            path_env,
            local_appdata: None,
            env,
            runner,
        }
    }

    #[test]
    fn windows_path_quoting_bundled_priority_and_winget() {
        let dir = temp_dir("win");
        let runner = MockRunner::new(vec![ProcessOutput {
            code: Some(0),
            ..Default::default()
        }]);
        let ff = dir.join("tools with spaces").join("ffmpeg.exe");
        touch_exec(&ff);
        let path_env = format!("missing;\"{}\";other", ff.parent().unwrap().display());
        let mut o = opts(
            &dir,
            "win32",
            false,
            None,
            &path_env,
            HashMap::new(),
            &runner,
        );
        o.local_appdata = Some(dir.to_str().unwrap());
        assert_eq!(resolve_ffmpeg("ffmpeg", &o), Some(ff.clone()));
        let bundled = dir.join("resources").join("bin").join("ffmpeg.exe");
        touch_exec(&bundled);
        let sys = dir.join("system").join("ffmpeg.exe");
        touch_exec(&sys);
        let res_dir = dir.join("resources");
        let sys_parent = sys.parent().unwrap().to_str().unwrap().to_string();
        let o2 = opts(
            &dir,
            "win32",
            false,
            Some(&res_dir),
            &sys_parent,
            HashMap::new(),
            &runner,
        );
        assert_eq!(resolve_ffmpeg("ffmpeg", &o2), Some(bundled.clone()));
        fs::remove_file(&bundled).unwrap();
        assert_eq!(resolve_ffmpeg("ffmpeg", &o2), Some(sys.clone()));
        let winget = dir.join("Microsoft/WinGet/Packages/Gyan.FFmpeg/build/bin/ffmpeg.exe");
        touch_exec(&winget);
        let o3 = opts(&dir, "win32", false, None, "", HashMap::new(), &runner);
        let mut o3 = o3;
        o3.local_appdata = Some(dir.to_str().unwrap());
        assert_eq!(resolve_ffmpeg("ffmpeg", &o3), Some(winget.clone()));
        // Packaged builds ignore PATH and WinGet.
        let o4 = opts(
            &dir,
            "win32",
            true,
            Some(&res_dir),
            &sys_parent,
            HashMap::new(),
            &runner,
        );
        let mut o4 = o4;
        o4.local_appdata = Some(dir.to_str().unwrap());
        assert_eq!(resolve_ffmpeg("ffmpeg", &o4), None);
        touch_exec(&bundled);
        assert_eq!(resolve_ffmpeg("ffmpeg", &o4), Some(bundled));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn linux_packaged_falls_back_to_runnable_system_tool_and_strips_appdir_env() {
        let dir = temp_dir("linux");
        let bundled = dir.join("resources/bin/ffmpeg");
        let librempeg = dir.join("resources/bin/librempeg");
        let system = dir.join("usr/bin/ffmpeg");
        touch_exec(&bundled);
        touch_exec(&librempeg);
        touch_exec(&system);
        struct Runner {
            system: String,
        }
        impl ProcessRunner for Runner {
            fn run(
                &self,
                executable: &str,
                _args: &[String],
                env: Option<&HashMap<String, String>>,
                _t: u64,
                _c: Option<Arc<AtomicBool>>,
            ) -> ProcessOutput {
                if executable == self.system {
                    let env = env.unwrap();
                    assert!(!env.get("LD_LIBRARY_PATH").unwrap().contains(&env["APPDIR"]));
                    return ProcessOutput {
                        code: Some(0),
                        ..Default::default()
                    };
                }
                ProcessOutput {
                    code: Some(127),
                    stderr: "GLIBC_2.34 not found".into(),
                    ..Default::default()
                }
            }
        }
        let runner = Runner {
            system: system.to_str().unwrap().to_string(),
        };
        let appimage_dir = dir.join("AppDir");
        fs::create_dir_all(appimage_dir.join("usr/lib")).unwrap();
        let mut env = HashMap::new();
        env.insert("APPDIR".into(), appimage_dir.display().to_string());
        env.insert(
            "LD_LIBRARY_PATH".into(),
            format!("{}/usr/lib:/lib64", appimage_dir.display()),
        );
        let res_dir = dir.join("resources");
        let sys_parent = system.parent().unwrap().to_str().unwrap().to_string();
        let mut o = opts(
            &dir,
            "linux",
            true,
            Some(&res_dir),
            &sys_parent,
            env,
            &runner,
        );
        o.local_appdata = None;
        assert_eq!(resolve_ffmpeg("ffmpeg", &o), Some(system.clone()));
        assert_eq!(resolve_ffmpeg("librempeg", &o), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_media_env_strips_proxy_keys_and_appimage_paths() {
        let mut base = HashMap::new();
        base.insert("HTTP_PROXY".into(), "http://p".into());
        base.insert("PATH".into(), "/bin".into());
        base.insert("APPDIR".into(), "/app".into());
        base.insert("LD_LIBRARY_PATH".into(), "/app/lib:/usr/lib".into());
        base.insert("LD_PRELOAD".into(), "/app/x.so".into());
        let env = local_media_env(&base, "/usr/bin/ffmpeg", "linux");
        assert!(!env.contains_key("HTTP_PROXY"));
        assert_eq!(env.get("LD_LIBRARY_PATH").unwrap(), "/usr/lib");
        assert!(!env.contains_key("LD_PRELOAD"));
        assert_eq!(env.get("PATH").unwrap(), "/bin");
    }

    #[test]
    fn decrypt_content_key_validates_key_and_maps_errors() {
        let dir = temp_dir("decrypt");
        let output = dir.join("out.mp4");
        let runner = MockRunner::new(vec![ProcessOutput {
            code: Some(0),
            ..Default::default()
        }]);
        assert!(decrypt_content_key_file::<(), _>(
            &runner,
            None,
            "in",
            output.to_str().unwrap(),
            &"01".repeat(16),
            None,
            || Ok(())
        )
        .unwrap_err()
        .contains("重新下载完整发行包"));
        assert!(decrypt_content_key_file::<(), _>(
            &runner,
            Some("ffmpeg"),
            "in",
            output.to_str().unwrap(),
            "bad",
            None,
            || Ok(())
        )
        .unwrap_err()
        .contains("密钥格式无效"));
        let err = decrypt_content_key_file::<(), _>(
            &runner,
            Some("ffmpeg"),
            "in",
            output.to_str().unwrap(),
            &"01".repeat(16),
            None,
            || Ok(()),
        )
        .unwrap_err();
        assert!(err.contains("没有生成可用文件"));
        let runner2 = MockRunner::new(vec![ProcessOutput {
            code: Some(1),
            ..Default::default()
        }]);
        let err = decrypt_content_key_file::<(), _>(
            &runner2,
            Some("ffmpeg"),
            "in",
            output.to_str().unwrap(),
            &"01".repeat(16),
            None,
            || Ok(()),
        )
        .unwrap_err();
        assert!(err.contains("媒体解密失败（FFmpeg 退出码 1）"));
        fs::write(&output, b"ok").unwrap();
        decrypt_content_key_file::<(), _>(
            &runner,
            Some("ffmpeg"),
            "in",
            output.to_str().unwrap(),
            &"01".repeat(16),
            None,
            || Ok(()),
        )
        .unwrap();
        let calls = runner.calls.lock().unwrap();
        let args = &calls[0].1;
        assert_eq!(args[0], "-y");
        assert!(args.contains(&"-decryption_key".to_string()));
        assert!(args.contains(&"file,pipe".to_string()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn verifies_decode_and_probes_with_injected_runner() {
        let runner = MockRunner::new(vec![
            ProcessOutput {
                code: Some(0),
                stdout: "3.5\n".into(),
                ..Default::default()
            },
            ProcessOutput {
                code: Some(0),
                stdout: "{\"streams\":[]}".into(),
                ..Default::default()
            },
            ProcessOutput {
                code: Some(0),
                ..Default::default()
            },
        ]);
        assert_eq!(probe_duration(&runner, "ffprobe", "/tmp/a.mp4", None), 3.5);
        let json = probe_video_info_json(&runner, "ffprobe", "/tmp/a.mp4", None, true)
            .unwrap()
            .unwrap();
        assert!(json["streams"].is_array());
        assert!(verify_download_decode(&runner, Some("ffmpeg"), "/tmp/a.mp4", None).is_ok());
        assert_eq!(
            verify_download_decode(&runner, None, "/tmp/a.mp4", None),
            Err(VerifyDecodeError::ToolUnavailable(
                "视频解码校验工具不可用，请修复安装后重试".into()
            ))
        );
        let failed = MockRunner::new(vec![ProcessOutput {
            code: Some(1),
            ..Default::default()
        }]);
        assert!(matches!(
            verify_download_decode(&failed, Some("ffmpeg"), "/tmp/a.mp4", None),
            Err(VerifyDecodeError::MediaDecode(_))
        ));
    }
}
