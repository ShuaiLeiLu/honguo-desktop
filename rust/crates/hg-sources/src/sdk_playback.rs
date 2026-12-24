//! SDK playback helper process compatibility port of `src/native/sdk-playback.js`.

use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const MAX_OUTPUT: usize = 512 * 1024;
pub const MAX_BATCH_OUTPUT: usize = 2 * 1024 * 1024;
pub const DEFAULT_TIMEOUT_MS: u64 = 45_000;
pub const MAX_CONCURRENT_HELPERS: usize = 3;
pub const MAX_BATCH_VIDEOS: usize = 8;
pub const MODEL_CACHE_TTL_MS: i64 = 2 * 60 * 1000;
pub const MAX_MODEL_CACHE: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SdkError {
    pub message: String,
    pub code: String,
}

impl SdkError {
    pub fn new(message: &str, code: &str) -> Self {
        Self {
            message: message.to_string(),
            code: code.to_string(),
        }
    }
    fn to_json(&self) -> Value {
        json!({"code": self.code, "message": self.message})
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn safe_detail(value: &str) -> String {
    let re = regex::Regex::new(r"https?://\S+").unwrap();
    let replaced = re.replace_all(value, "[url]");
    let collapsed = regex::Regex::new(r"\s+")
        .unwrap()
        .replace_all(&replaced, " ");
    collapsed.trim().chars().take(200).collect()
}

pub fn valid_video(vid: &str) -> bool {
    let bytes = vid.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 30
        && bytes[0] >= b'1'
        && bytes[0] <= b'9'
        && bytes[1..].iter().all(|b| b.is_ascii_digit())
}

#[derive(Clone, Debug)]
pub struct TargetSpec {
    pub dir: String,
    pub binary: String,
}

pub fn target_spec(platform: &str, arch: &str) -> Option<TargetSpec> {
    if platform == "darwin" && (arch == "arm64" || arch == "x64") {
        return Some(TargetSpec {
            dir: format!("darwin-{arch}"),
            binary: "hongguo-sdk-playback".into(),
        });
    }
    if platform == "win32" && arch == "x64" {
        return Some(TargetSpec {
            dir: "win32-x64".into(),
            binary: "hongguo-sdk-playback.exe".into(),
        });
    }
    None
}

pub fn executable_path(
    resources_path: Option<&Path>,
    dev_root: &Path,
    packaged: bool,
    platform: &str,
    arch: &str,
) -> Option<PathBuf> {
    let target = target_spec(platform, arch)?;
    if packaged {
        let resources = resources_path?;
        return Some(
            resources
                .join("app.asar.unpacked")
                .join("build")
                .join("sdk-playback")
                .join(&target.dir)
                .join(&target.binary),
        );
    }
    Some(
        dev_root
            .join("build")
            .join("sdk-playback")
            .join(&target.dir)
            .join(&target.binary),
    )
}

pub fn resolve_cache_dir(
    user_data_dir: Option<&Path>,
    explicit: Option<&Path>,
    platform: &str,
    env: &HashMap<String, String>,
) -> PathBuf {
    if let Some(dir) = explicit {
        return dir.to_path_buf();
    }
    if let Some(user_data) = user_data_dir {
        return user_data.join("sdk-playback");
    }
    let home = env
        .get("HOME")
        .cloned()
        .or_else(|| env.get("USERPROFILE").cloned())
        .unwrap_or_default();
    if platform == "win32" {
        let base = env
            .get("LOCALAPPDATA")
            .cloned()
            .unwrap_or_else(|| format!("{home}/AppData/Local"));
        return PathBuf::from(base)
            .join("hongguo-drama")
            .join("sdk-playback");
    }
    if platform == "darwin" {
        return PathBuf::from(home).join("Library/Application Support/hongguo-drama/sdk-playback");
    }
    let base = env
        .get("XDG_CACHE_HOME")
        .cloned()
        .unwrap_or_else(|| format!("{home}/.cache"));
    PathBuf::from(base)
        .join("hongguo-drama")
        .join("sdk-playback")
}

pub fn parse_single_payload(raw: &str) -> Result<Value, SdkError> {
    let payload: Value = serde_json::from_str(raw)
        .map_err(|_| SdkError::new("SDK 返回数据无法解析", "SDK_INVALID_RESPONSE"))?;
    let model_ok = payload.get("model").map(Value::is_object).unwrap_or(false);
    let ua = payload
        .get("userAgent")
        .and_then(Value::as_str)
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    if payload.get("ok") != Some(&Value::Bool(true)) || !model_ok || !ua {
        return Err(SdkError::new("SDK 返回数据无效", "SDK_INVALID_RESPONSE"));
    }
    let user_agent: String = payload["userAgent"]
        .as_str()
        .unwrap_or("")
        .chars()
        .take(512)
        .collect();
    Ok(json!({"model": payload["model"].clone(), "userAgent": user_agent}))
}

pub fn parse_batch_payload(
    raw: &str,
    requested: &[String],
) -> Result<HashMap<String, Value>, SdkError> {
    let payload: Value = serde_json::from_str(raw)
        .map_err(|_| SdkError::new("SDK 批量返回数据无法解析", "SDK_INVALID_RESPONSE"))?;
    let models_obj = payload.get("models").and_then(Value::as_object);
    let ua = payload
        .get("userAgent")
        .and_then(Value::as_str)
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    if payload.get("ok") != Some(&Value::Bool(true)) || models_obj.is_none() || !ua {
        return Err(SdkError::new(
            "SDK 批量返回数据无效",
            "SDK_INVALID_RESPONSE",
        ));
    }
    let user_agent: String = payload["userAgent"]
        .as_str()
        .unwrap_or("")
        .chars()
        .take(512)
        .collect();
    let mut models = HashMap::new();
    for vid in requested {
        if let Some(model) = models_obj
            .and_then(|m| m.get(vid))
            .filter(|v| v.is_object())
        {
            models.insert(
                vid.clone(),
                json!({"model": model, "userAgent": user_agent}),
            );
        }
    }
    if models.is_empty() {
        return Err(SdkError::new(
            "SDK 批量结果未包含请求分集",
            "SDK_INVALID_RESPONSE",
        ));
    }
    Ok(models)
}

pub fn normalize_batch_vids(vids: &[Value]) -> Vec<String> {
    let mut ordered = Vec::new();
    for raw in vids {
        let vid = match raw {
            Value::String(s) => s.trim().to_string(),
            Value::Null => String::new(),
            other => other.to_string(),
        };
        if !valid_video(&vid) || ordered.contains(&vid) {
            continue;
        }
        ordered.push(vid);
        if ordered.len() >= MAX_BATCH_VIDEOS {
            break;
        }
    }
    ordered
}

pub fn cache_key(vid: &str, content_type: &str) -> String {
    format!(
        "{}:{vid}",
        if content_type.is_empty() {
            "1004"
        } else {
            content_type
        }
    )
}

struct ModelCacheEntry {
    value: Value,
    expires_at: i64,
}

fn model_cache() -> &'static Mutex<(HashMap<String, ModelCacheEntry>, VecDeque<String>)> {
    static CACHE: OnceLock<Mutex<(HashMap<String, ModelCacheEntry>, VecDeque<String>)>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new((HashMap::new(), VecDeque::new())))
}

pub fn read_cached_model(vid: &str, content_type: &str) -> Option<Value> {
    let key = cache_key(vid, content_type);
    let mut guard = model_cache().lock().unwrap_or_else(|p| p.into_inner());
    let expired = guard
        .0
        .get(&key)
        .map(|e| e.expires_at <= now_ms())
        .unwrap_or(false);
    if expired {
        guard.0.remove(&key);
        guard.1.retain(|k| k != &key);
        return None;
    }
    guard.0.get(&key).map(|e| e.value.clone())
}

pub fn store_cached_models(models: &HashMap<String, Value>, content_type: &str) {
    let expires_at = now_ms() + MODEL_CACHE_TTL_MS;
    let mut guard = model_cache().lock().unwrap_or_else(|p| p.into_inner());
    for (vid, value) in models {
        let key = cache_key(vid, content_type);
        guard.0.remove(&key);
        guard.1.retain(|k| k != &key);
        guard.0.insert(
            key.clone(),
            ModelCacheEntry {
                value: value.clone(),
                expires_at,
            },
        );
        guard.1.push_back(key);
    }
    while guard.0.len() > MAX_MODEL_CACHE {
        if let Some(oldest) = guard.1.pop_front() {
            guard.0.remove(&oldest);
        } else {
            break;
        }
    }
}

pub fn clear_sdk_model_cache() {
    let mut guard = model_cache().lock().unwrap_or_else(|p| p.into_inner());
    guard.0.clear();
    guard.1.clear();
}

// ===================== helper concurrency gate =====================

struct HelperGate {
    active: usize,
    normal_waiters: VecDeque<Arc<(Mutex<bool>, Condvar)>>,
    priority_waiters: VecDeque<Arc<(Mutex<bool>, Condvar)>>,
}

fn helper_gate() -> &'static Mutex<HelperGate> {
    static GATE: OnceLock<Mutex<HelperGate>> = OnceLock::new();
    GATE.get_or_init(|| {
        Mutex::new(HelperGate {
            active: 0,
            normal_waiters: VecDeque::new(),
            priority_waiters: VecDeque::new(),
        })
    })
}

fn acquire_helper(priority: bool) {
    let mut gate = helper_gate().lock().unwrap_or_else(|p| p.into_inner());
    if gate.active < MAX_CONCURRENT_HELPERS {
        gate.active += 1;
        return;
    }
    let pair = Arc::new((Mutex::new(false), Condvar::new()));
    if priority {
        gate.priority_waiters.push_back(pair.clone());
    } else {
        gate.normal_waiters.push_back(pair.clone());
    }
    drop(gate);
    let (lock, cvar) = &*pair;
    let mut ready = lock.lock().unwrap_or_else(|p| p.into_inner());
    while !*ready {
        ready = cvar.wait(ready).unwrap_or_else(|p| p.into_inner());
    }
}

fn release_helper() {
    let mut gate = helper_gate().lock().unwrap_or_else(|p| p.into_inner());
    let waiter = gate
        .priority_waiters
        .pop_front()
        .or_else(|| gate.normal_waiters.pop_front());
    if let Some(pair) = waiter {
        let (lock, cvar) = &*pair;
        let mut ready = lock.lock().unwrap_or_else(|p| p.into_inner());
        *ready = true;
        cvar.notify_one();
    } else {
        gate.active = gate.active.saturating_sub(1);
    }
}

fn local_media_env(executable: Option<&Path>) -> Vec<(String, String)> {
    const PROXY_ENV_KEYS: [&str; 8] = [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "http_proxy",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
    ];
    let mut env = Vec::new();
    for (key, value) in std::env::vars() {
        if PROXY_ENV_KEYS.contains(&key.as_str()) {
            continue;
        }
        env.push((key, value));
    }
    #[cfg(target_os = "linux")]
    {
        let app_dir = std::env::var("APPDIR").ok().map(PathBuf::from);
        if let (Some(app_dir), Some(exe)) = (app_dir, executable) {
            let resolved_exe = exe.to_path_buf();
            if resolved_exe != app_dir && !resolved_exe.starts_with(&app_dir) {
                for key in ["LD_LIBRARY_PATH", "LD_PRELOAD"] {
                    if let Some((_, raw)) = env.iter().find(|(k, _)| k == key).cloned() {
                        let filtered: Vec<String> = raw
                            .split(':')
                            .filter(|entry| {
                                if entry.is_empty() {
                                    return false;
                                }
                                let item = PathBuf::from(entry);
                                item != app_dir && !item.starts_with(&app_dir)
                            })
                            .map(|s| s.to_string())
                            .collect();
                        env.retain(|(k, _)| k != key);
                        if !filtered.is_empty() {
                            env.push((key.to_string(), filtered.join(":")));
                        }
                    }
                }
            }
        }
    }
    env
}

// ===================== runner =====================

#[derive(Clone, Debug)]
pub struct RunOutcome {
    pub unsupported_batch: bool,
    pub error: Option<SdkError>,
    pub result: Option<Value>,
    pub batch_result: Option<HashMap<String, Value>>,
}

impl RunOutcome {
    fn error(err: SdkError) -> Self {
        Self {
            unsupported_batch: false,
            error: Some(err),
            result: None,
            batch_result: None,
        }
    }
}

pub trait HelperRunner: Send + Sync {
    fn run(
        &self,
        executable: &Path,
        args: &[String],
        timeout_ms: u64,
        max_output: usize,
    ) -> Result<(i32, Vec<u8>, Vec<u8>, bool), SdkError>;
}

pub struct ProcessRunner;

fn kill_child_safely(child: &mut Child) {
    let _ = child.kill();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    #[cfg(unix)]
    {
        let id = child.id() as i32;
        unsafe {
            libc::kill(id, libc::SIGKILL);
        }
    }
    let _ = child.wait();
}

impl HelperRunner for ProcessRunner {
    fn run(
        &self,
        executable: &Path,
        args: &[String],
        timeout_ms: u64,
        max_output: usize,
    ) -> Result<(i32, Vec<u8>, Vec<u8>, bool), SdkError> {
        let mut command = Command::new(executable);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command.env_clear();
        for (k, v) in local_media_env(Some(executable)) {
            command.env(k, v);
        }
        let mut child = command
            .spawn()
            .map_err(|_| SdkError::new("SDK 执行文件启动失败", "SDK_SPAWN_FAILED"))?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let out_reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut s) = stdout {
                let mut chunk = [0u8; 8192];
                loop {
                    match s.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            if buf.len() > max_output {
                                buf.truncate(max_output + 1);
                                break;
                            }
                        }
                    }
                }
            }
            buf
        });
        let err_reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut s) = stderr {
                let mut chunk = [0u8; 4096];
                loop {
                    match s.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            if buf.len() > 64 * 1024 {
                                let keep = buf.len() - 4096;
                                buf.drain(..keep);
                            }
                        }
                    }
                }
            }
            buf
        });
        let start = Instant::now();
        let mut timed_out = false;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if start.elapsed() >= Duration::from_millis(timeout_ms) {
                        timed_out = true;
                        kill_child_safely(&mut child);
                        break child
                            .wait()
                            .unwrap_or_else(|_| std::process::ExitStatus::default());
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break std::process::ExitStatus::default(),
            }
        };
        if timed_out {
            let _ = out_reader.join();
            let _ = err_reader.join();
            return Err(SdkError::new("SDK 取源超时", "SDK_TIMEOUT"));
        }
        let out = out_reader.join().unwrap_or_default();
        let err = err_reader.join().unwrap_or_default();
        if out.len() > max_output {
            return Err(SdkError::new("SDK 返回数据过长", "SDK_INVALID_RESPONSE"));
        }
        Ok((status.code().unwrap_or(-1), out, err, false))
    }
}

pub fn stream_pixels_placeholder() {}

fn run_with_runner<R: HelperRunner>(
    runner: &R,
    executable: &Path,
    args: &[String],
    timeout_ms: u64,
    max_output: usize,
    batch_requested: Option<&[String]>,
) -> RunOutcome {
    match runner.run(executable, args, timeout_ms, max_output) {
        Ok((code, stdout_bytes, stderr_bytes, _)) => {
            let stdout = String::from_utf8_lossy(&stdout_bytes).to_string();
            if stdout.len() > max_output {
                return RunOutcome::error(SdkError::new(
                    "SDK 返回数据过长",
                    "SDK_INVALID_RESPONSE",
                ));
            }
            let stderr = String::from_utf8_lossy(&stderr_bytes).to_string();
            let stderr_tail: String = stderr
                .chars()
                .rev()
                .take(4096)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            if code != 0 {
                if args.first().map(|s| s == "--videos").unwrap_or(false)
                    && regex::Regex::new(r"(?i)unrecognized arguments:\s*--videos")
                        .unwrap()
                        .is_match(&stderr_tail)
                {
                    return RunOutcome {
                        unsupported_batch: true,
                        error: None,
                        result: None,
                        batch_result: None,
                    };
                }
                let mut detail = String::new();
                if let Ok(parsed) = serde_json::from_str::<Value>(&stdout) {
                    if let Some(err) = parsed.get("error") {
                        detail = safe_detail(&match err {
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        });
                    }
                }
                if detail.is_empty() {
                    detail = safe_detail(&stderr_tail);
                }
                let message = if detail.is_empty() {
                    format!("SDK 取源失败（退出码 {code}）")
                } else {
                    format!("SDK 取源失败：{detail}")
                };
                return RunOutcome::error(SdkError::new(&message, "SDK_HELPER_FAILED"));
            }
            if let Some(requested) = batch_requested {
                match parse_batch_payload(&stdout, requested) {
                    Ok(models) => RunOutcome {
                        unsupported_batch: false,
                        error: None,
                        result: None,
                        batch_result: Some(models),
                    },
                    Err(e) => RunOutcome::error(e),
                }
            } else {
                match parse_single_payload(&stdout) {
                    Ok(result) => RunOutcome {
                        unsupported_batch: false,
                        error: None,
                        result: Some(result),
                        batch_result: None,
                    },
                    Err(e) => RunOutcome::error(e),
                }
            }
        }
        Err(error) => RunOutcome::error(error),
    }
}

struct ResolvedEnv {
    executable: PathBuf,
    cache_dir: PathBuf,
}

fn resolve_environment<R: HelperRunner>(
    _runner: &R,
    app_available: bool,
    executable: Option<PathBuf>,
    user_data_dir: Option<&Path>,
    options_cache_dir: Option<&Path>,
    platform: &str,
    env_vars: &HashMap<String, String>,
) -> Result<ResolvedEnv, SdkError> {
    if !app_available {
        return Err(SdkError::new("SDK 运行环境不可用", "SDK_UNAVAILABLE"));
    }
    let Some(executable) = executable else {
        return Err(SdkError::new("当前平台未启用后续集 SDK", "SDK_UNAVAILABLE"));
    };
    if !std::fs::metadata(&executable)
        .map(|m| m.is_file())
        .unwrap_or(false)
    {
        return Err(SdkError::new("SDK 执行文件不存在", "SDK_UNAVAILABLE"));
    }
    let cache_dir = resolve_cache_dir(user_data_dir, options_cache_dir, platform, env_vars);
    std::fs::create_dir_all(&cache_dir)
        .map_err(|_| SdkError::new("SDK 运行环境不可用", "SDK_UNAVAILABLE"))?;
    let cache_dir = std::fs::canonicalize(&cache_dir).unwrap_or(cache_dir);
    Ok(ResolvedEnv {
        executable,
        cache_dir,
    })
}

fn report_failure(callback: &mut dyn FnMut(&SdkError), error: &SdkError) {
    if error.code != "ERR_CANCELED" {
        callback(error);
    }
}

fn batch_args(vids: &[String], cache_dir: &Path, content_type: &str) -> Vec<String> {
    let mut args = vec![
        "--videos".to_string(),
        vids.join(","),
        "--cache".to_string(),
        cache_dir.to_string_lossy().to_string(),
    ];
    if content_type != "1004" {
        args.push("--content-type".to_string());
        args.push(content_type.to_string());
    }
    args
}

pub struct SdkEnvConfig {
    pub app_available: bool,
    pub executable: Option<PathBuf>,
    pub user_data_dir: Option<PathBuf>,
    pub cache_dir: Option<PathBuf>,
    pub platform: String,
    pub env_vars: HashMap<String, String>,
}

impl SdkEnvConfig {
    pub fn host(app_available: bool, packaged: bool) -> Self {
        let platform = if cfg!(windows) {
            "win32"
        } else if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        };
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x64"
        };
        let dev_root = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|x| x.to_path_buf()))
            .unwrap_or_default();
        let executable = executable_path(
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|x| x.to_path_buf()))
                .as_deref(),
            &dev_root,
            packaged,
            platform,
            arch,
        );
        Self {
            app_available,
            executable,
            user_data_dir: None,
            cache_dir: None,
            platform: platform.to_string(),
            env_vars: std::env::vars().collect(),
        }
    }
}

pub fn resolve_sdk_playback_with<R: HelperRunner>(
    runner: &R,
    config: &SdkEnvConfig,
    vid: &str,
    content_type: &str,
    fresh: bool,
    timeout_ms: Option<u64>,
    on_error: &mut dyn FnMut(&SdkError),
) -> Option<Value> {
    let key = vid.to_string();
    let content_type = if content_type.is_empty() {
        "1004"
    } else {
        content_type
    };
    if !valid_video(&key) {
        report_failure(
            on_error,
            &SdkError::new("分集编号无效", "SDK_INVALID_VIDEO"),
        );
        return None;
    }
    let env = match resolve_environment(
        runner,
        config.app_available,
        config.executable.clone(),
        config.user_data_dir.as_deref(),
        config.cache_dir.as_deref(),
        &config.platform,
        &config.env_vars,
    ) {
        Ok(env) => env,
        Err(error) => {
            report_failure(
                on_error,
                &SdkError::new(
                    &format!("SDK 初始化失败：{}", safe_detail(&error.message)),
                    if error.code.is_empty() {
                        "SDK_INIT_FAILED"
                    } else {
                        &error.code
                    },
                ),
            );
            return None;
        }
    };
    let timeout = timeout_ms.filter(|v| *v > 0).unwrap_or(DEFAULT_TIMEOUT_MS);
    if !fresh {
        if let Some(cached) = read_cached_model(&key, content_type) {
            return Some(cached);
        }
    } else {
        let mut guard = model_cache().lock().unwrap_or_else(|p| p.into_inner());
        let cache_key_value = cache_key(&key, content_type);
        guard.0.remove(&cache_key_value);
        guard.1.retain(|k| k != &cache_key_value);
    }
    acquire_helper(false);
    let mut args = vec![
        "--video".to_string(),
        key.clone(),
        "--cache".to_string(),
        env.cache_dir.to_string_lossy().to_string(),
    ];
    if content_type != "1004" {
        args.push("--content-type".to_string());
        args.push(content_type.to_string());
    }
    let outcome = run_with_runner(runner, &env.executable, &args, timeout, MAX_OUTPUT, None);
    release_helper();
    if let Some(error) = outcome.error {
        report_failure(on_error, &error);
        return None;
    }
    if let Some(result) = outcome.result {
        let mut map = HashMap::new();
        map.insert(key, result.clone());
        store_cached_models(&map, content_type);
        return Some(result);
    }
    None
}

pub fn resolve_sdk_playback(vid: &str, content_type: &str) -> Option<Value> {
    let config = SdkEnvConfig::host(true, false);
    resolve_sdk_playback_with(
        &ProcessRunner,
        &config,
        vid,
        content_type,
        false,
        None,
        &mut |_: &SdkError| {},
    )
}

pub fn resolve_sdk_playback_batch_with<R: HelperRunner>(
    runner: &R,
    config: &SdkEnvConfig,
    vids: &[Value],
    content_type: &str,
    fresh: bool,
    timeout_ms: Option<u64>,
    on_error: &mut dyn FnMut(&SdkError),
) -> Option<HashMap<String, Value>> {
    let requested = normalize_batch_vids(vids);
    let content_type = if content_type.is_empty() {
        "1004"
    } else {
        content_type
    };
    if requested.is_empty() {
        return None;
    }
    let env = match resolve_environment(
        runner,
        config.app_available,
        config.executable.clone(),
        config.user_data_dir.as_deref(),
        config.cache_dir.as_deref(),
        &config.platform,
        &config.env_vars,
    ) {
        Ok(env) => env,
        Err(error) => {
            report_failure(on_error, &error);
            return None;
        }
    };
    let mut results = HashMap::new();
    let mut missing = Vec::new();
    for vid in requested {
        let cached = if fresh {
            None
        } else {
            read_cached_model(&vid, content_type)
        };
        if let Some(value) = cached {
            results.insert(vid, value);
        } else {
            missing.push(vid);
        }
    }
    if missing.is_empty() {
        return Some(results);
    }
    acquire_helper(false);
    let args = batch_args(&missing, &env.cache_dir, content_type);
    let timeout = timeout_ms.filter(|v| *v > 0).unwrap_or(DEFAULT_TIMEOUT_MS);
    let outcome = run_with_runner(
        runner,
        &env.executable,
        &args,
        timeout,
        MAX_BATCH_OUTPUT,
        Some(&missing),
    );
    release_helper();
    if let Some(error) = outcome.error {
        report_failure(on_error, &error);
        return if results.is_empty() {
            None
        } else {
            Some(results)
        };
    }
    if let Some(batch) = outcome.batch_result {
        store_cached_models(&batch, content_type);
        for (vid, value) in batch {
            results.insert(vid, value);
        }
    }
    if results.is_empty() {
        None
    } else {
        Some(results)
    }
}

// ===================== persistent session =====================

struct SessionPending {
    sender: std::sync::mpsc::Sender<Value>,
}

struct SessionInner {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    pending: HashMap<u64, SessionPending>,
    next_id: u64,
    buffer: String,
    stderr: String,
    closed: bool,
    holds_slot: bool,
    error_callback: Option<Box<dyn FnMut(SdkError) + Send>>,
}

pub struct SdkPlaybackSession {
    executable: Option<PathBuf>,
    cache_dir: PathBuf,
    inner: Arc<Mutex<SessionInner>>,
}

impl SdkPlaybackSession {
    pub fn new(executable: Option<PathBuf>, cache_dir: PathBuf) -> Self {
        Self {
            executable,
            cache_dir,
            inner: Arc::new(Mutex::new(SessionInner {
                child: None,
                stdin: None,
                pending: HashMap::new(),
                next_id: 1,
                buffer: String::new(),
                stderr: String::new(),
                closed: false,
                holds_slot: false,
                error_callback: None,
            })),
        }
    }

    fn reset_worker(inner: &Arc<Mutex<SessionInner>>) {
        let mut guard = inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(mut child) = guard.child.take() {
            kill_child_safely(&mut child);
        }
        guard.stdin = None;
        guard.buffer.clear();
        let detail = safe_detail(&guard.stderr);
        guard.stderr.clear();
        let pending = std::mem::take(&mut guard.pending);
        if let Some(mut cb) = guard.error_callback.take() {
            for _ in pending.values() {
                let error = SdkError::new(
                    &if detail.is_empty() {
                        "SDK 会话失败".into()
                    } else {
                        format!("SDK 会话失败：{detail}")
                    },
                    "SDK_HELPER_FAILED",
                );
                cb(error);
            }
            guard.error_callback = Some(cb);
        }
        for (_, entry) in pending {
            let _ = entry.sender.send(Value::Null);
        }
        if guard.holds_slot {
            guard.holds_slot = false;
            drop(guard);
            release_helper();
        }
    }

    fn ensure_worker(&self) -> Result<bool, SdkError> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if guard.closed {
            return Ok(false);
        }
        let Some(executable) = self.executable.clone() else {
            return Ok(false);
        };
        if guard.child.is_some() {
            return Ok(true);
        }
        if !std::fs::metadata(&executable)
            .map(|m| m.is_file())
            .unwrap_or(false)
        {
            return Err(SdkError::new("SDK 执行文件不存在", "SDK_UNAVAILABLE"));
        }
        std::fs::create_dir_all(&self.cache_dir)
            .map_err(|_| SdkError::new("SDK 运行环境不可用", "SDK_UNAVAILABLE"))?;
        let cache_dir = std::fs::canonicalize(&self.cache_dir).unwrap_or(self.cache_dir.clone());
        drop(guard);
        acquire_helper(false);
        let mut command = Command::new(&executable);
        command
            .args(["--serve", "--cache", &cache_dir.to_string_lossy()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command.env_clear();
        for (k, v) in local_media_env(Some(&executable)) {
            command.env(k, v);
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                release_helper();
                return Err(SdkError::new(
                    &format!("SDK 初始化失败：{}", safe_detail(&error.to_string())),
                    "SDK_SPAWN_FAILED",
                ));
            }
        };
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        {
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            guard.child = Some(child);
            guard.stdin = stdin;
            guard.holds_slot = true;
        }
        let inner_clone = self.inner.clone();
        if let Some(out) = stdout {
            std::thread::spawn(move || {
                let reader = BufReader::new(out);
                for line in reader.lines().map_while(Result::ok) {
                    let line = line.trim().to_string();
                    if line.is_empty() {
                        continue;
                    }
                    let raw: Value = match serde_json::from_str(&line) {
                        Ok(v) => v,
                        Err(_) => {
                            Self::reset_worker(&inner_clone);
                            return;
                        }
                    };
                    let id = raw.get("id").and_then(Value::as_u64);
                    let entry = id.and_then(|id| {
                        let mut guard = inner_clone.lock().unwrap_or_else(|p| p.into_inner());
                        guard.pending.remove(&id)
                    });
                    let Some(entry) = entry else { continue };
                    if raw.get("ok") == Some(&Value::Bool(true)) {
                        let parsed = parse_single_payload(&line)
                            .map_err(|e| e.message)
                            .unwrap_or_else(|msg| {
                                let _ = msg;
                                Value::Null
                            });
                        let _ = entry.sender.send(parsed);
                    } else {
                        let detail = safe_detail(
                            raw.get("error")
                                .map(|v| match v {
                                    Value::String(s) => s.clone(),
                                    other => other.to_string(),
                                })
                                .unwrap_or_default()
                                .as_str(),
                        );
                        let message = format!(
                            "SDK 会话取源失败：{}",
                            if detail.is_empty() {
                                "未知错误".to_string()
                            } else {
                                detail
                            }
                        );
                        {
                            let mut guard = inner_clone.lock().unwrap_or_else(|p| p.into_inner());
                            if let Some(mut cb) = guard.error_callback.take() {
                                cb(SdkError::new(&message, "SDK_HELPER_FAILED"));
                                guard.error_callback = Some(cb);
                            }
                        }
                        let _ = entry.sender.send(Value::Null);
                    }
                }
                Self::reset_worker(&inner_clone);
            });
        }
        let inner_clone = self.inner.clone();
        if let Some(err) = stderr {
            std::thread::spawn(move || {
                let mut reader = BufReader::new(err);
                let mut line = String::new();
                while reader.read_line(&mut line).map(|n| n > 0).unwrap_or(false) {
                    let mut guard = inner_clone.lock().unwrap_or_else(|p| p.into_inner());
                    let combined = format!("{}{}", guard.stderr, line);
                    let chars: Vec<char> = combined.chars().collect();
                    let tail: String = if chars.len() > 4096 {
                        chars[chars.len() - 4096..].iter().collect()
                    } else {
                        combined
                    };
                    guard.stderr = tail;
                    line.clear();
                }
            });
        }
        Ok(true)
    }

    pub fn resolve(&self, vid: &str, content_type: &str, timeout_ms: u64) -> Option<Value> {
        if !valid_video(vid) {
            return None;
        }
        let ready = match self.ensure_worker() {
            Ok(v) => v,
            Err(error) => {
                let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(cb) = guard.error_callback.as_mut() {
                    cb(error);
                }
                return None;
            }
        };
        if !ready {
            return None;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let id = {
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let id = guard.next_id;
            guard.next_id += 1;
            guard.pending.insert(id, SessionPending { sender: tx });
            let payload = json!({"id": id, "video": vid, "contentType": if content_type.is_empty() { "1004" } else { content_type }});
            let line = format!("{}\n", payload);
            if let Some(stdin) = guard.stdin.as_mut() {
                if stdin.write_all(line.as_bytes()).is_err() || stdin.flush().is_err() {
                    drop(guard);
                    Self::reset_worker(&self.inner);
                    return None;
                }
            }
            id
        };
        let timeout = if timeout_ms == 0 {
            DEFAULT_TIMEOUT_MS
        } else {
            timeout_ms
        };
        match rx.recv_timeout(Duration::from_millis(timeout)) {
            Ok(Value::Null) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                guard.pending.remove(&id);
                drop(guard);
                if matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
                    Self::reset_worker(&self.inner);
                }
                None
            }
            Ok(value) => Some(value),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => None,
        }
    }

    pub fn set_error_callback(&self, callback: Box<dyn FnMut(SdkError) + Send>) {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .error_callback = Some(callback);
    }

    pub fn close(&self) {
        {
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            guard.closed = true;
        }
        Self::reset_worker(&self.inner);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    struct MockRunner {
        responses: StdMutex<Vec<Result<(i32, Vec<u8>, Vec<u8>, bool), SdkError>>>,
        calls: StdMutex<Vec<Vec<String>>>,
    }
    impl MockRunner {
        fn new(responses: Vec<Result<(i32, Vec<u8>, Vec<u8>, bool), SdkError>>) -> Self {
            Self {
                responses: StdMutex::new(responses),
                calls: StdMutex::new(Vec::new()),
            }
        }
    }
    impl HelperRunner for MockRunner {
        fn run(
            &self,
            _executable: &Path,
            args: &[String],
            _timeout_ms: u64,
            _max_output: usize,
        ) -> Result<(i32, Vec<u8>, Vec<u8>, bool), SdkError> {
            self.calls.lock().unwrap().push(args.to_vec());
            let mut list = self.responses.lock().unwrap();
            if list.len() > 1 {
                list.remove(0)
            } else {
                list[0].clone()
            }
        }
    }

    fn config(executable: &Path) -> SdkEnvConfig {
        SdkEnvConfig {
            app_available: true,
            executable: Some(executable.to_path_buf()),
            user_data_dir: None,
            cache_dir: Some(
                std::env::temp_dir().join(format!("hg-sdk-test-{}", std::process::id())),
            ),
            platform: "linux".into(),
            env_vars: HashMap::new(),
        }
    }

    #[test]
    fn parses_payloads_and_validation_contracts() {
        let single =
            parse_single_payload(r#"{"ok":true,"model":{"video_list":{}},"userAgent":"UA"}"#)
                .unwrap();
        assert_eq!(single["userAgent"], "UA");
        assert_eq!(
            parse_single_payload(r#"{"ok":true,"model":[],"userAgent":"UA"}"#)
                .unwrap_err()
                .code,
            "SDK_INVALID_RESPONSE"
        );
        assert!(parse_single_payload(r#"{"ok":true,"model":{},"userAgent":" "}"#).is_err());
        let batch = parse_batch_payload(
            r#"{"ok":true,"models":{"1":{"a":1}},"userAgent":"UA"}"#,
            &["1".into(), "2".into()],
        )
        .unwrap();
        assert!(batch.contains_key("1") && !batch.contains_key("2"));
        assert_eq!(
            parse_batch_payload(r#"{"ok":true,"models":{},"userAgent":"UA"}"#, &["1".into()])
                .unwrap_err()
                .message,
            "SDK 批量结果未包含请求分集"
        );
        assert!(valid_video("1234567890123456789"));
        assert!(!valid_video("0"));
        assert_eq!(
            normalize_batch_vids(&[json!("1"), json!("1"), json!("2"), json!("bad")]),
            vec!["1", "2"]
        );
        assert_eq!(
            target_spec("darwin", "arm64").unwrap().binary,
            "hongguo-sdk-playback"
        );
        assert!(target_spec("linux", "x64").is_none());
        assert_eq!(safe_detail("boom https://x.test/a  b"), "boom [url] b");
    }

    #[test]
    fn resolve_caches_fresh_and_reports_helper_errors() {
        clear_sdk_model_cache();
        let exe = std::env::current_exe().unwrap();
        let runner = MockRunner::new(vec![
            Ok((
                0,
                br#"{"ok":true,"model":{"video_id":"42"},"userAgent":"UA"}"#.to_vec(),
                Vec::new(),
                false,
            )),
            Ok((
                0,
                br#"{"ok":true,"model":{"video_id":"42"},"userAgent":"UA"}"#.to_vec(),
                Vec::new(),
                false,
            )),
        ]);
        let cfg = config(&exe);
        let mut errors = Vec::new();
        let value = resolve_sdk_playback_with(&runner, &cfg, "42", "1004", false, None, &mut |e| {
            errors.push(e.clone())
        })
        .unwrap();
        assert_eq!(value["model"]["video_id"], "42");
        assert!(errors.is_empty());
        // cached hit avoids running helper
        let cached =
            resolve_sdk_playback_with(&runner, &cfg, "42", "1004", false, None, &mut |e| {
                errors.push(e.clone())
            })
            .unwrap();
        assert_eq!(cached, value);
        assert_eq!(runner.calls.lock().unwrap().len(), 1);
        // fresh forces helper
        let forced = resolve_sdk_playback_with(&runner, &cfg, "42", "1004", true, None, &mut |e| {
            errors.push(e.clone())
        })
        .unwrap();
        assert_eq!(forced, value);
        assert_eq!(runner.calls.lock().unwrap().len(), 2);
        // invalid video
        assert!(
            resolve_sdk_playback_with(&runner, &cfg, "bad", "1004", false, None, &mut |e| errors
                .push(e.clone()))
            .is_none()
        );
        assert_eq!(errors.last().unwrap().code, "SDK_INVALID_VIDEO");
    }

    #[test]
    fn batch_helpers_unsupported_and_retry_contract() {
        clear_sdk_model_cache();
        let exe = std::env::current_exe().unwrap();
        let cfg = config(&exe);
        let batch_ok = (0, br#"{"ok":true,"models":{"10":{"video_id":"10"},"11":{"video_id":"11"}},"userAgent":"UA"}"#.to_vec(), Vec::new(), false);
        let runner = MockRunner::new(vec![Ok(batch_ok)]);
        let mut errors = Vec::new();
        let result = resolve_sdk_playback_batch_with(
            &runner,
            &cfg,
            &[json!("10"), json!("11"), json!("bad")],
            "1004",
            true,
            None,
            &mut |e| errors.push(e.clone()),
        )
        .unwrap();
        assert_eq!(result.len(), 2);
        let expected_cache = cfg
            .cache_dir
            .as_ref()
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert_eq!(
            runner.calls.lock().unwrap()[0],
            vec![
                "--videos".to_string(),
                "10,11".to_string(),
                "--cache".to_string(),
                expected_cache
            ]
        );
        assert!(errors.is_empty());

        let unsupported = (
            2,
            Vec::new(),
            b"error: unrecognized arguments: --videos".to_vec(),
            false,
        );
        let runner2 = MockRunner::new(vec![Ok(unsupported)]);
        let outcome = run_with_runner(
            &runner2,
            &exe,
            &["--videos".into(), "1".into()],
            1000,
            MAX_BATCH_OUTPUT,
            Some(&["1".into()]),
        );
        assert!(outcome.unsupported_batch);

        let failure = (
            1,
            br#"{"error":"bad https://secret.test/x"}"#.to_vec(),
            Vec::new(),
            false,
        );
        let runner3 = MockRunner::new(vec![Ok(failure)]);
        let outcome = run_with_runner(
            &runner3,
            &exe,
            &["--video".into(), "1".into()],
            1000,
            MAX_OUTPUT,
            None,
        );
        assert_eq!(outcome.error.unwrap().message, "SDK 取源失败：bad [url]");
    }

    #[test]
    fn session_process_fixture_communicates_and_recovers() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = std::env::temp_dir().join(format!("hg-sdk-session-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let exe = dir.join("helper.sh");
            std::fs::write(&exe, "#!/bin/sh\nread line\nid=$(printf '%s' \"$line\" | sed -E 's/.*\"id\":([0-9]+).*/\\1/')\nprintf '{\"id\":%s,\"ok\":true,\"model\":{\"video_id\":\"42\"},\"userAgent\":\"UA\"}\\n' \"$id\"\n").unwrap();
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
            let session = SdkPlaybackSession::new(Some(exe), dir.join("cache"));
            let value = session.resolve("42", "1004", 3000).unwrap();
            assert_eq!(value["userAgent"], "UA");
            assert_eq!(value["model"]["video_id"], "42");
            session.close();
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
