//! Software update service compatible with `src/native/app-update-ipc.js`,
//! `app-update-installer.js`, `mac-unsigned-updater.js` and
//! `win-portable-updater.js`.

pub use hg_core::update::*;

pub mod mac_unsigned;
pub mod win_portable;

pub use mac_unsigned::*;
pub use win_portable::*;

use regex::Regex;
use reqwest::redirect::Policy;
use serde_json::{json, Value};
use sha2::{Digest, Sha256, Sha512};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

pub const CHECK_INTERVAL_MS: i64 = 6 * 60 * 60 * 1000;
pub const RELEASE_LATEST_API: &str =
    "https://api.github.com/repos/ShuaiLeiLu/honguo-desktop/releases/latest";
pub const RELEASE_TAG_API_BASE: &str =
    "https://api.github.com/repos/ShuaiLeiLu/honguo-desktop/releases/tags";
pub const RELEASES_LATEST_URL: &str =
    "https://github.com/ShuaiLeiLu/honguo-desktop/releases/latest";
pub const UPDATE_CHECK_TIMEOUT_MS: u64 = 10_000;
pub const UPDATE_MAX_BYTES: usize = 1024 * 1024;
pub const CHECK_ERROR: &str = "暂时无法检查更新，请检查网络后重试。";
pub const MANUAL_INSTALL_ERROR: &str =
    "安装更新失败，当前版本仍可使用。请重试或前往发布页下载安装。";
pub const START_INSTALL_ERROR: &str = "无法启动更新安装，请重试或前往发布页下载安装。";
pub const DOWNLOAD_ERROR: &str = "更新下载或校验失败，请检查网络后重试。";
pub const UPDATE_CANCELLED: &str = "更新已取消。";
pub const UPDATES_DISABLED: &str = "自动检测更新已关闭，请先在设置中开启。";
pub const FINAL_URL_HEADER: &str = "x-hg-final-url";

pub const ALLOWED_DOWNLOAD_HOSTS: [&str; 4] = [
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

#[derive(Debug, Clone)]
pub struct UpdateHttpRequest {
    pub url: String,
    pub timeout_ms: u64,
    pub max_redirects: usize,
    pub max_bytes: usize,
    pub headers: HashMap<String, String>,
}

impl UpdateHttpRequest {
    pub fn get(url: &str) -> Self {
        Self {
            url: url.to_string(),
            timeout_ms: 15_000,
            max_redirects: 5,
            max_bytes: 16 * 1024 * 1024,
            headers: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct UpdateHttpResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl UpdateHttpResponse {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

#[derive(Debug, Clone)]
pub struct UpdateHttpError {
    pub status: Option<u16>,
    pub message: String,
    pub cancelled: bool,
}

impl UpdateHttpError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            status: None,
            message: message.into(),
            cancelled: false,
        }
    }

    pub fn with_status(status: u16, message: impl Into<String>) -> Self {
        Self {
            status: Some(status),
            message: message.into(),
            cancelled: false,
        }
    }

    pub fn cancelled() -> Self {
        Self {
            status: None,
            message: "cancelled".to_string(),
            cancelled: true,
        }
    }
}

impl std::fmt::Display for UpdateHttpError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct UpdateDownloadProgress {
    pub received: u64,
    pub total: Option<u64>,
}

pub trait UpdateHttpClient: Send + Sync {
    fn get(&self, request: &UpdateHttpRequest) -> Result<UpdateHttpResponse, UpdateHttpError>;

    fn download(
        &self,
        request: &UpdateHttpRequest,
        destination: &Path,
        progress: &(dyn Fn(UpdateDownloadProgress) + Send + Sync),
        cancel: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<u64, UpdateHttpError>;
}

fn url_allowed_for_update(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let host = parsed.host_str().unwrap_or("").to_lowercase();
    ALLOWED_DOWNLOAD_HOSTS
        .iter()
        .any(|allowed| *allowed == host)
}

/// Pure redirect validation matching `assertAllowedRedirect`.
pub fn assert_allowed_redirect(protocol: &str, hostname: &str) -> Result<(), String> {
    let protocol = protocol.trim_end_matches(':').to_lowercase();
    let host = hostname.split(':').next().unwrap_or("").to_lowercase();
    if protocol != "https"
        || !ALLOWED_DOWNLOAD_HOSTS
            .iter()
            .any(|allowed| *allowed == host)
    {
        return Err("更新下载地址跳转到不受信任域名，已取消下载。".to_string());
    }
    Ok(())
}

pub fn is_allowed_download_url(raw_url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw_url) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let host = parsed.host_str().unwrap_or("").to_lowercase();
    host != "api.github.com"
        && ALLOWED_DOWNLOAD_HOSTS
            .iter()
            .any(|allowed| *allowed == host)
}

fn map_reqwest_error(error: reqwest::Error) -> UpdateHttpError {
    if error.is_timeout() {
        UpdateHttpError::new("请求超时")
    } else {
        UpdateHttpError::new(error.to_string())
    }
}

pub struct ReqwestUpdateHttpClient {
    pub proxy: hg_net::http::ProxyMode,
}

impl ReqwestUpdateHttpClient {
    pub fn new(proxy: hg_net::http::ProxyMode) -> Self {
        Self { proxy }
    }

    fn build_client(
        &self,
        timeout_ms: u64,
        max_redirects: usize,
    ) -> Result<reqwest::blocking::Client, UpdateHttpError> {
        let builder = hg_net::http::base_client_builder_with_redirects(
            &self.proxy,
            timeout_ms,
            max_redirects,
        )
        .map_err(UpdateHttpError::new)?;
        let builder = if max_redirects > 0 {
            let limit = max_redirects;
            builder.redirect(Policy::custom(move |attempt| {
                let current = attempt.url().as_str();
                if !url_allowed_for_update(current) || attempt.previous().len() >= limit {
                    return attempt.error("更新下载地址跳转到不受信任域名，已取消下载。");
                }
                attempt.follow()
            }))
        } else {
            builder
        };
        builder
            .build()
            .map_err(|error| UpdateHttpError::new(error.to_string()))
    }
}

impl UpdateHttpClient for ReqwestUpdateHttpClient {
    fn get(&self, request: &UpdateHttpRequest) -> Result<UpdateHttpResponse, UpdateHttpError> {
        let client = self.build_client(request.timeout_ms.max(1), request.max_redirects)?;
        let mut builder = client.get(&request.url);
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        let response = builder.send().map_err(map_reqwest_error)?;
        let status = response.status().as_u16();
        let final_url = response.url().as_str().to_string();
        let mut headers = HashMap::new();
        for (name, value) in response.headers() {
            if let Ok(text) = value.to_str() {
                headers.insert(name.as_str().to_lowercase(), text.to_string());
            }
        }
        headers.insert(FINAL_URL_HEADER.to_string(), final_url.clone());
        headers.insert("x-final-url".to_string(), final_url);
        let mut body = Vec::new();
        response
            .take(request.max_bytes as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|error| UpdateHttpError::new(error.to_string()))?;
        if request.max_bytes > 0 && body.len() > request.max_bytes {
            return Err(UpdateHttpError::with_status(status, "响应内容超过大小限制"));
        }
        Ok(UpdateHttpResponse {
            status,
            headers,
            body,
        })
    }

    fn download(
        &self,
        request: &UpdateHttpRequest,
        destination: &Path,
        progress: &(dyn Fn(UpdateDownloadProgress) + Send + Sync),
        cancel: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<u64, UpdateHttpError> {
        if cancel() {
            return Err(UpdateHttpError::cancelled());
        }
        // Axios' timeout is an inactivity timeout; keep a generous overall cap
        // for large downloads while still bounding hangs.
        let timeout_ms = request.timeout_ms.max(15 * 60 * 1000);
        let client = self.build_client(timeout_ms, request.max_redirects)?;
        let mut builder = client.get(&request.url);
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        let mut response = builder.send().map_err(|error| {
            if error.is_timeout() {
                UpdateHttpError::new("请求超时")
            } else {
                UpdateHttpError::new(error.to_string())
            }
        })?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(UpdateHttpError::with_status(
                status,
                format!("Request failed with status code {status}"),
            ));
        }
        let total = response
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok());
        let mut file = std::fs::File::create(destination)
            .map_err(|error| UpdateHttpError::new(error.to_string()))?;
        let mut buffer = [0u8; 64 * 1024];
        let mut received = 0u64;
        loop {
            if cancel() {
                drop(file);
                let _ = std::fs::remove_file(destination);
                return Err(UpdateHttpError::cancelled());
            }
            let read = match response.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) => {
                    drop(file);
                    let _ = std::fs::remove_file(destination);
                    return Err(UpdateHttpError::new(error.to_string()));
                }
            };
            if let Err(error) = file.write_all(&buffer[..read]) {
                drop(file);
                let _ = std::fs::remove_file(destination);
                return Err(UpdateHttpError::new(error.to_string()));
            }
            received += read as u64;
            progress(UpdateDownloadProgress { received, total });
        }
        file.flush()
            .map_err(|error| UpdateHttpError::new(error.to_string()))?;
        Ok(received)
    }
}

#[derive(Debug)]
pub struct UpdateCancellationToken {
    cancelled: std::sync::atomic::AtomicBool,
}

impl Default for UpdateCancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

impl UpdateCancellationToken {
    pub fn new() -> Self {
        Self {
            cancelled: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

pub(crate) struct WaitSlot<T> {
    value: Mutex<Option<T>>,
    cvar: Condvar,
}

impl<T: Clone> WaitSlot<T> {
    pub(crate) fn new() -> Self {
        Self {
            value: Mutex::new(None),
            cvar: Condvar::new(),
        }
    }

    pub(crate) fn set(&self, value: T) {
        let mut guard = self.value.lock().unwrap();
        if guard.is_none() {
            *guard = Some(value);
            self.cvar.notify_all();
        }
    }

    pub(crate) fn wait(&self) -> T {
        let mut guard = self.value.lock().unwrap();
        while guard.is_none() {
            guard = self.cvar.wait(guard).unwrap();
        }
        guard.as_ref().unwrap().clone()
    }
}

#[derive(Debug, Clone)]
pub struct UpdateSupportInput<'a> {
    pub platform: &'a str,
    pub is_packaged: bool,
    pub is_preview: bool,
    pub portable_mode: &'a str,
    pub portable_dir: &'a str,
    pub env: &'a HashMap<String, String>,
    pub exec_path: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateSupport {
    pub supported: bool,
    pub reason: String,
}

impl UpdateSupport {
    pub fn to_json(&self) -> Value {
        json!({"supported": self.supported, "reason": self.reason})
    }
}

pub const PORTABLE_MANUAL_REASON: &str = "便携版需手动更新。请先退出旧程序，再运行发布页中的 setup 安装包，并从安装后生成的快捷方式启动；安装版支持后续应用内更新。若仍用便携版，请完整解压新版并直接运行新版文件。";
pub const NON_DARWIN_WIN_REASON: &str = "当前系统请前往发布页手动更新。";
pub const VOLUMES_REASON: &str = "请先将应用放入“应用程序”文件夹后重新打开，再使用应用内更新。";
pub const DEV_PREVIEW_REASON: &str = "开发或预览版本不支持应用内安装，请使用正式安装版。";

pub fn is_win_portable_self_replace(platform: &str, env: &HashMap<String, String>) -> bool {
    if platform != "win32" {
        return false;
    }
    resolve_portable_update_target(platform, env, &default_exec_path()).is_some()
}

pub fn app_update_support(input: &UpdateSupportInput<'_>) -> UpdateSupport {
    let portable_self_replace = input.platform == "win32"
        && resolve_portable_update_target(input.platform, input.env, input.exec_path).is_some();
    let reason = if input.is_preview || !input.is_packaged {
        DEV_PREVIEW_REASON.to_string()
    } else if input.platform == "win32"
        && !portable_self_replace
        && (input.portable_mode == "portable"
            || !input.portable_dir.is_empty()
            || input.env.contains_key("PORTABLE_EXECUTABLE_FILE")
            || input.env.contains_key("PORTABLE_EXECUTABLE_DIR"))
    {
        PORTABLE_MANUAL_REASON.to_string()
    } else if input.platform != "darwin" && input.platform != "win32" {
        NON_DARWIN_WIN_REASON.to_string()
    } else if input.platform == "darwin"
        && (input.exec_path.starts_with("/Volumes/")
            || input.exec_path.contains("/AppTranslocation/"))
    {
        VOLUMES_REASON.to_string()
    } else {
        String::new()
    };
    UpdateSupport {
        supported: reason.is_empty(),
        reason,
    }
}

/// Mirrors `getInstallBlocker` in main.js.
pub struct InstallBlockerInput {
    pub pending_update_operations: bool,
    pub download_runs: usize,
    pub download_queue_len: usize,
    pub source_retry_timers: usize,
    pub merge_running: bool,
    pub compat_preparing: usize,
    pub online_preparing: usize,
    pub storage_error: bool,
}

pub fn install_blocker_reason(input: &InstallBlockerInput) -> String {
    if input.pending_update_operations {
        return "正在处理任务或保存设置，请稍后再安装更新。".to_string();
    }
    if input.download_runs > 0 || input.download_queue_len > 0 || input.source_retry_timers > 0 {
        return "还有下载或等待重试的任务，请先在下载管理中暂停全部任务，再安装更新。".to_string();
    }
    if input.merge_running || input.compat_preparing > 0 || input.online_preparing > 0 {
        return "正在合并或准备视频，请等待完成或取消后再安装。".to_string();
    }
    if input.storage_error {
        return "本地数据保存异常，请先处理保存问题，再安装更新。".to_string();
    }
    String::new()
}

pub struct UpdateSchedule {
    interval_ms: i64,
    last_check_ms: Mutex<Option<i64>>,
}

impl Default for UpdateSchedule {
    fn default() -> Self {
        Self::new(CHECK_INTERVAL_MS)
    }
}

impl UpdateSchedule {
    pub fn new(interval_ms: i64) -> Self {
        Self {
            interval_ms,
            last_check_ms: Mutex::new(None),
        }
    }

    pub fn should_check(&self, now_ms: i64, force: bool) -> bool {
        if force {
            return true;
        }
        let guard = self.last_check_ms.lock().unwrap();
        match *guard {
            None => true,
            Some(last) => now_ms.saturating_sub(last) >= self.interval_ms,
        }
    }

    pub fn mark_checked(&self, now_ms: i64) {
        *self.last_check_ms.lock().unwrap() = Some(now_ms);
    }

    pub fn last_check_ms(&self) -> Option<i64> {
        *self.last_check_ms.lock().unwrap()
    }
}

#[derive(Clone)]
struct FetchOutcome {
    release: Option<AvailableRelease>,
    error: String,
}

pub struct UpdateServiceOptions {
    pub http: Arc<dyn UpdateHttpClient>,
    pub current_version: String,
    pub is_preview: bool,
    pub is_packaged: bool,
    pub platform: String,
    pub portable_mode: String,
    pub portable_dir: String,
    pub env: HashMap<String, String>,
    pub exec_path: String,
    pub is_enabled: Box<dyn Fn() -> bool + Send + Sync>,
    pub is_proxy_startup_fallback: Box<dyn Fn() -> bool + Send + Sync>,
    pub is_trusted_sender: Box<dyn Fn() -> bool + Send + Sync>,
    pub open_external: Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>,
    pub now_ms: Box<dyn Fn() -> i64 + Send + Sync>,
}

pub struct UpdateService {
    options: UpdateServiceOptions,
    ppid: u32,
    inflight: Mutex<Option<Arc<WaitSlot<FetchOutcome>>>>,
    latest_release: Mutex<Option<AvailableRelease>>,
    download_generation: AtomicU64,
    schedule: UpdateSchedule,
}

fn parse_json_or_string(body: &[u8]) -> Value {
    match serde_json::from_slice::<Value>(body) {
        Ok(value) => value,
        Err(_) => Value::String(String::from_utf8_lossy(body).to_string()),
    }
}

fn update_check_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^https://github\.com/ShuaiLeiLu/honguo-desktop/releases/tag/(v?\d+\.\d+(?:\.\d+)?)$",
        )
        .unwrap()
    })
}

impl UpdateService {
    pub fn new(options: UpdateServiceOptions) -> Self {
        Self {
            options,
            ppid: 0,
            inflight: Mutex::new(None),
            latest_release: Mutex::new(None),
            download_generation: AtomicU64::new(0),
            schedule: UpdateSchedule::default(),
        }
    }

    /// Parent process PID used by the Windows portable replacement helper.
    /// Defaults to 0 when omitted.
    pub fn with_ppid(mut self, ppid: u32) -> Self {
        self.ppid = ppid;
        self
    }

    pub fn ppid(&self) -> u32 {
        self.ppid
    }

    pub fn resolve_portable_update_target(&self) -> Option<PortableUpdateTarget> {
        win_portable::resolve_portable_update_target(
            &self.options.platform,
            &self.options.env,
            &self.options.exec_path,
        )
    }

    pub fn app_update_support(&self) -> Value {
        let input = UpdateSupportInput {
            platform: &self.options.platform,
            is_packaged: self.options.is_packaged,
            is_preview: self.options.is_preview,
            portable_mode: &self.options.portable_mode,
            portable_dir: &self.options.portable_dir,
            env: &self.options.env,
            exec_path: &self.options.exec_path,
        };
        app_update_support(&input).to_json()
    }

    pub fn app_update_state(&self) -> Value {
        let support = self.app_update_support();
        json!({
            "supported": support["supported"],
            "reason": support["reason"],
            "status": "idle",
            "version": null,
            "percent": 0,
            "error": "",
            "downloaded": false,
        })
    }

    pub fn latest_release(&self) -> Option<AvailableRelease> {
        self.latest_release.lock().unwrap().clone()
    }

    fn set_latest_release(&self, release: Option<AvailableRelease>) {
        *self.latest_release.lock().unwrap() = release;
    }

    pub fn download_generation(&self) -> u64 {
        self.download_generation.load(Ordering::SeqCst)
    }

    pub fn bump_download_generation(&self) -> u64 {
        self.download_generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn schedule(&self) -> &UpdateSchedule {
        &self.schedule
    }

    fn primary_request() -> UpdateHttpRequest {
        let mut request = UpdateHttpRequest::get(RELEASE_LATEST_API);
        request.timeout_ms = UPDATE_CHECK_TIMEOUT_MS;
        request.max_redirects = 0;
        request.max_bytes = UPDATE_MAX_BYTES;
        request.headers.insert(
            "Accept".to_string(),
            "application/vnd.github+json".to_string(),
        );
        request.headers.insert(
            "User-Agent".to_string(),
            "Hongguo-Drama-Update-Check".to_string(),
        );
        request
    }

    fn fallback_request() -> UpdateHttpRequest {
        let mut request = UpdateHttpRequest::get(RELEASES_LATEST_URL);
        request.timeout_ms = UPDATE_CHECK_TIMEOUT_MS;
        request.max_redirects = 0;
        request.max_bytes = UPDATE_MAX_BYTES;
        request
            .headers
            .insert("Accept".to_string(), "application/json".to_string());
        request.headers.insert(
            "User-Agent".to_string(),
            "Hongguo-Drama-Update-Check".to_string(),
        );
        request
    }

    fn fetch_primary_data(&self) -> Option<Value> {
        let response = self.options.http.get(&Self::primary_request()).ok()?;
        if !(200..300).contains(&response.status) {
            return None;
        }
        Some(parse_json_or_string(&response.body))
    }

    fn fetch_fallback_data(&self) -> Result<Value, ()> {
        let response = self
            .options
            .http
            .get(&Self::fallback_request())
            .map_err(|_| ())?;
        match response.status {
            200 => {
                // When a client follows redirects, the HTTP status is 200 and
                // any redirect target must be validated through its final URL.
                let final_url = response
                    .header(FINAL_URL_HEADER)
                    .or_else(|| response.header("x-final-url"))
                    .or_else(|| response.header("final-url"))
                    .or_else(|| response.header("location"))
                    .map(str::trim)
                    .filter(|url| !url.is_empty());
                let mut tag_from_url: Option<String> = None;
                if let Some(url) = final_url {
                    if url != RELEASES_LATEST_URL {
                        let captures = update_check_regex().captures(url).ok_or(())?;
                        tag_from_url = Some(captures.get(1).ok_or(())?.as_str().to_string());
                    }
                }
                let data = parse_json_or_string(&response.body);
                if let Some(tag) = tag_from_url {
                    if data
                        .as_object()
                        .and_then(|object| object.get("tag_name"))
                        .and_then(Value::as_str)
                        .is_some()
                    {
                        return Ok(data);
                    }
                    return Ok(json!({"tag_name": tag}));
                }
                Ok(data)
            }
            301 | 302 | 303 | 307 | 308 => {
                let location = response.header("location").ok_or(())?;
                let captures = update_check_regex().captures(location.trim()).ok_or(())?;
                let tag = captures.get(1).ok_or(())?.as_str().to_string();
                Ok(json!({"tag_name": tag}))
            }
            _ => Err(()),
        }
    }

    fn fetch_outcome(&self) -> FetchOutcome {
        if let Some(data) = self.fetch_primary_data() {
            let release = available_release(Some(&data), &self.options.current_version);
            return FetchOutcome {
                release,
                error: String::new(),
            };
        }
        match self.fetch_fallback_data() {
            Ok(data) => FetchOutcome {
                release: available_release(Some(&data), &self.options.current_version),
                error: String::new(),
            },
            Err(()) => FetchOutcome {
                release: None,
                error: CHECK_ERROR.to_string(),
            },
        }
    }

    fn finish_check(&self, outcome: FetchOutcome) -> Value {
        let enabled = (self.options.is_enabled)();
        let next_release = if enabled { outcome.release } else { None };
        self.set_latest_release(next_release.clone());
        let release_value = next_release
            .map(|release| json!({"version": release.version, "url": release.url}))
            .unwrap_or(Value::Null);
        let error = if enabled {
            outcome.error
        } else {
            String::new()
        };
        json!({
            "enabled": enabled,
            "release": release_value,
            "error": error,
        })
    }

    pub fn check_app_update(&self) -> Value {
        if (self.options.is_proxy_startup_fallback)() {
            return json!({
                "enabled": false,
                "release": null,
                "error": "请先修复或明确关闭代理。",
            });
        }
        if self.options.is_preview || !(self.options.is_trusted_sender)() {
            return json!({"enabled": false, "release": null});
        }
        if !(self.options.is_enabled)() {
            self.set_latest_release(None);
            return json!({"enabled": false, "release": null});
        }
        let (slot, leader) = {
            let mut inflight = self.inflight.lock().unwrap();
            if let Some(existing) = inflight.as_ref().cloned() {
                (existing, false)
            } else {
                let slot = Arc::new(WaitSlot::new());
                *inflight = Some(slot.clone());
                (slot, true)
            }
        };
        let outcome = if leader {
            let fetched = self.fetch_outcome();
            let mut inflight = self.inflight.lock().unwrap();
            slot.set(fetched.clone());
            *inflight = None;
            fetched
        } else {
            slot.wait()
        };
        self.finish_check(outcome)
    }

    pub fn open_app_update(&self) -> Value {
        if self.options.is_preview
            || !(self.options.is_trusted_sender)()
            || !(self.options.is_enabled)()
        {
            return json!({"success": false, "error": "更新信息已失效，请稍后重试"});
        }
        let url = self
            .latest_release()
            .map(|release| release.url)
            .unwrap_or_else(|| RELEASES_LATEST_URL.to_string());
        match (self.options.open_external)(&url) {
            Ok(()) => json!({"success": true}),
            Err(_) => json!({"success": false, "error": "无法打开浏览器，请稍后重试"}),
        }
    }

    pub fn open_download_page(&self) -> Value {
        if self.options.is_preview || !(self.options.is_trusted_sender)() {
            return json!({"success": false, "error": "无法打开浏览器，请稍后重试"});
        }
        match (self.options.open_external)(DOWNLOAD_PAGE_URL) {
            Ok(()) => json!({"success": true}),
            Err(_) => json!({"success": false, "error": "无法打开浏览器，请稍后重试"}),
        }
    }
}

#[derive(Debug, Clone)]
pub struct UpdateBackendConfig {
    pub auto_download: bool,
    pub auto_install_on_app_quit: bool,
    pub allow_downgrade: bool,
    pub allow_prerelease: bool,
    pub disable_web_installer: bool,
    pub disable_differential_download: bool,
    pub feed_provider: String,
    pub feed_owner: String,
    pub feed_repo: String,
}

impl Default for UpdateBackendConfig {
    fn default() -> Self {
        Self {
            auto_download: false,
            auto_install_on_app_quit: false,
            allow_downgrade: false,
            allow_prerelease: false,
            disable_web_installer: true,
            disable_differential_download: true,
            feed_provider: "github".to_string(),
            feed_owner: "ShuaiLeiLu".to_string(),
            feed_repo: "honguo-desktop".to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct UpdateCheckResult {
    pub version: Option<String>,
    pub token: Arc<UpdateCancellationToken>,
}

#[derive(Debug, Clone, Default)]
pub struct UpdateDownloadResult {
    pub files: Vec<String>,
    pub downloaded_file: Option<String>,
}

pub trait UpdateBackend: Send + Sync {
    fn configure(&self, _config: &UpdateBackendConfig) {}

    fn check_for_updates(&self) -> Result<UpdateCheckResult, String>;

    fn download_update(
        &self,
        token: &Arc<UpdateCancellationToken>,
        progress: &(dyn Fn(f64) + Send + Sync),
    ) -> Result<UpdateDownloadResult, String>;

    fn has_native_updater(&self) -> bool {
        false
    }

    fn native_check_for_updates(&self) -> Result<(), String> {
        Ok(())
    }

    fn wait_native_update_downloaded(
        &self,
        _token: &Arc<UpdateCancellationToken>,
    ) -> Result<(), String> {
        Ok(())
    }

    fn quit_and_install(&self) -> Result<(), String> {
        Ok(())
    }

    fn close_server_if_exists(&self) {}
}

#[derive(Debug, Clone)]
pub struct MacUpdateError {
    pub user_message: String,
    pub diagnostic: String,
}

impl MacUpdateError {
    pub fn new(user_message: impl Into<String>) -> Self {
        let user_message = user_message.into();
        Self {
            diagnostic: user_message.clone(),
            user_message,
        }
    }

    pub fn with_diagnostic(user_message: impl Into<String>, diagnostic: impl Into<String>) -> Self {
        Self {
            user_message: user_message.into(),
            diagnostic: diagnostic.into(),
        }
    }
}

impl std::fmt::Display for MacUpdateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.user_message)
    }
}

impl std::error::Error for MacUpdateError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacInstallOutcome {
    pub handed_off: bool,
}

pub trait MacSelfReplace: Send + Sync {
    fn should_use(&self) -> bool;

    fn install(
        &self,
        zip_path: &str,
        expected_version: &str,
        can_proceed: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<MacInstallOutcome, MacUpdateError>;
}

#[derive(Debug, Clone)]
pub struct InstallerPublicState {
    pub supported: bool,
    pub reason: String,
    pub status: String,
    pub version: Option<String>,
    pub percent: u64,
    pub error: String,
    pub downloaded: bool,
}

impl Default for InstallerPublicState {
    fn default() -> Self {
        Self {
            supported: true,
            reason: String::new(),
            status: "idle".to_string(),
            version: None,
            percent: 0,
            error: String::new(),
            downloaded: false,
        }
    }
}

impl InstallerPublicState {
    pub fn to_json(&self) -> Value {
        json!({
            "supported": self.supported,
            "reason": self.reason,
            "status": self.status,
            "version": self.version,
            "percent": self.percent,
            "error": self.error,
            "downloaded": self.downloaded,
        })
    }
}

pub struct UpdateInstallerOptions {
    pub backend: Arc<dyn UpdateBackend>,
    pub current_version: String,
    pub is_enabled: Box<dyn Fn() -> bool + Send + Sync>,
    pub install_blocker: Box<dyn Fn() -> String + Send + Sync>,
    pub emit: Box<dyn Fn(&Value) + Send + Sync>,
    pub mac_self_replace: Option<Arc<dyn MacSelfReplace>>,
}

struct ActiveOperation {
    op_generation: u64,
    slot: Arc<WaitSlot<Value>>,
}

struct InstallerShared {
    state: InstallerPublicState,
    generation: u64,
    operation: Option<ActiveOperation>,
    cancellation: Option<Arc<UpdateCancellationToken>>,
    downloaded_file: String,
    native_ready_version: Option<String>,
}

struct InstallerInner {
    options: UpdateInstallerOptions,
    shared: Mutex<InstallerShared>,
}

#[derive(Clone)]
pub struct UpdateInstaller {
    inner: Arc<InstallerInner>,
}

impl UpdateInstaller {
    pub fn new(options: UpdateInstallerOptions) -> Self {
        let config = UpdateBackendConfig::default();
        options.backend.configure(&config);
        Self {
            inner: Arc::new(InstallerInner {
                options,
                shared: Mutex::new(InstallerShared {
                    state: InstallerPublicState::default(),
                    generation: 0,
                    operation: None,
                    cancellation: None,
                    downloaded_file: String::new(),
                    native_ready_version: None,
                }),
            }),
        }
    }

    pub fn get_state(&self) -> Value {
        self.inner.shared.lock().unwrap().state.to_json()
    }

    fn emit_state(&self, state: &Value) {
        (self.inner.options.emit)(state);
    }

    fn set_state_and_emit(&self, patch: impl FnOnce(&mut InstallerPublicState)) -> Value {
        let value = {
            let mut shared = self.inner.shared.lock().unwrap();
            patch(&mut shared.state);
            shared.state.to_json()
        };
        self.emit_state(&value);
        value
    }

    fn make_fail(&self, error: &str) -> Value {
        json!({"success": false, "error": error, "state": self.get_state()})
    }

    fn make_success(&self) -> Value {
        json!({"success": true, "state": self.get_state()})
    }

    pub fn download(&self, expected_version: &str) -> Value {
        enum Action {
            Wait(Arc<WaitSlot<Value>>, Option<u64>),
            Start(u64, Arc<WaitSlot<Value>>),
        }
        loop {
            if !(self.inner.options.is_enabled)() {
                return self.make_fail(UPDATES_DISABLED);
            }
            let action = {
                let mut shared = self.inner.shared.lock().unwrap();
                if shared.state.status == "installing" {
                    drop(shared);
                    return self.make_fail("正在安装更新。");
                }
                if let Some(operation) = &shared.operation {
                    if operation.op_generation == shared.generation {
                        Action::Wait(operation.slot.clone(), None)
                    } else {
                        Action::Wait(operation.slot.clone(), Some(shared.generation))
                    }
                } else if shared.state.downloaded
                    && shared.state.version.as_deref() == Some(expected_version)
                {
                    drop(shared);
                    return self.make_success();
                } else {
                    let request = shared.generation + 1;
                    shared.generation = request;
                    shared.downloaded_file.clear();
                    shared.state.status = "checking".to_string();
                    shared.state.version = Some(expected_version.to_string());
                    shared.state.percent = 0;
                    shared.state.error.clear();
                    shared.state.downloaded = false;
                    let slot = Arc::new(WaitSlot::new());
                    shared.operation = Some(ActiveOperation {
                        op_generation: request,
                        slot: slot.clone(),
                    });
                    Action::Start(request, slot)
                }
            };
            match action {
                Action::Wait(slot, queued_generation) => {
                    let previous_result = slot.wait();
                    if let Some(queued) = queued_generation {
                        let current = self.inner.shared.lock().unwrap().generation;
                        if current != queued {
                            return self.make_fail(UPDATE_CANCELLED);
                        }
                        continue;
                    }
                    return previous_result;
                }
                Action::Start(request, slot) => {
                    let checking_state = self.get_state();
                    self.emit_state(&checking_state);
                    let this = self.clone();
                    let slot_clone = slot.clone();
                    let expected = expected_version.to_string();
                    let spawned = std::thread::Builder::new()
                        .name("hg-update-download".to_string())
                        .spawn(move || {
                            let result = this.run_download(&expected, request);
                            this.complete_operation(request, &slot_clone, result);
                        });
                    if spawned.is_err() {
                        let result = self.run_download(expected_version, request);
                        self.complete_operation(request, &slot, result);
                    }
                    return slot.wait();
                }
            }
        }
    }

    fn complete_operation(&self, request: u64, slot: &Arc<WaitSlot<Value>>, result: Value) {
        {
            let mut shared = self.inner.shared.lock().unwrap();
            if shared
                .operation
                .as_ref()
                .map(|operation| operation.op_generation)
                == Some(request)
            {
                shared.operation = None;
            }
            shared.cancellation = None;
        }
        slot.set(result);
    }

    fn stale_download(&self, request: u64) -> bool {
        request != self.inner.shared.lock().unwrap().generation
            || !(self.inner.options.is_enabled)()
    }

    fn download_failure(&self, request: u64) -> Value {
        if self.stale_download(request) {
            return self.make_fail(UPDATE_CANCELLED);
        }
        self.inner.shared.lock().unwrap().downloaded_file.clear();
        self.set_state_and_emit(|state| {
            state.status = "error".to_string();
            state.error = DOWNLOAD_ERROR.to_string();
        });
        self.make_fail(DOWNLOAD_ERROR)
    }

    fn run_download(&self, expected_version: &str, request: u64) -> Value {
        let check = match self.inner.options.backend.check_for_updates() {
            Ok(result) => result,
            Err(_) => return self.download_failure(request),
        };
        if self.stale_download(request) {
            check.token.cancel();
            return self.make_fail(UPDATE_CANCELLED);
        }
        let release = available_release(
            check
                .version
                .as_deref()
                .map(|version| json!({"tag_name": version}))
                .as_ref(),
            &self.inner.options.current_version,
        );
        if release
            .as_ref()
            .map(|release| release.version == expected_version)
            .unwrap_or(false)
            == false
        {
            self.set_state_and_emit(|state| {
                state.status = "error".to_string();
                state.error = "新版信息已变化，请重新检查更新。".to_string();
            });
            return self.make_fail("新版信息已变化，请重新检查更新。");
        }
        {
            let mut shared = self.inner.shared.lock().unwrap();
            shared.cancellation = Some(check.token.clone());
        }
        self.set_state_and_emit(|state| {
            state.status = "downloading".to_string();
        });
        let this = self.clone();
        let progress = move |percent_value: f64| {
            let downloading = {
                let shared = this.inner.shared.lock().unwrap();
                shared.state.status == "downloading"
            };
            if !downloading || !(this.inner.options.is_enabled)() {
                return;
            }
            let floored = if percent_value.is_finite() {
                percent_value.floor()
            } else {
                0.0
            };
            let percent = floored.clamp(0.0, 100.0) as u64;
            let changed = {
                let mut shared = this.inner.shared.lock().unwrap();
                if shared.state.status == "downloading" && shared.state.percent != percent {
                    shared.state.percent = percent;
                    true
                } else {
                    false
                }
            };
            if changed {
                let state = this.get_state();
                this.emit_state(&state);
            }
        };
        match self
            .inner
            .options
            .backend
            .download_update(&check.token, &progress)
        {
            Ok(result) => {
                if self.stale_download(request) {
                    return self.make_fail(UPDATE_CANCELLED);
                }
                {
                    let mut shared = self.inner.shared.lock().unwrap();
                    if shared.downloaded_file.is_empty() {
                        if let Some(file) = result
                            .downloaded_file
                            .as_ref()
                            .filter(|file| !file.is_empty())
                        {
                            shared.downloaded_file = file.clone();
                        } else if let Some(file) = result.files.first() {
                            shared.downloaded_file = file.clone();
                        }
                    }
                }
                self.set_state_and_emit(|state| {
                    state.status = "downloaded".to_string();
                    state.percent = 100;
                    state.error.clear();
                    state.downloaded = true;
                });
                self.make_success()
            }
            Err(_) => self.download_failure(request),
        }
    }

    pub fn cancel(&self) -> Value {
        let (token, state) = {
            let mut shared = self.inner.shared.lock().unwrap();
            shared.generation += 1;
            shared.native_ready_version = None;
            shared.downloaded_file.clear();
            shared.state.status = "idle".to_string();
            shared.state.version = None;
            shared.state.percent = 0;
            shared.state.error.clear();
            shared.state.downloaded = false;
            let token = shared.cancellation.take();
            (token, shared.state.to_json())
        };
        self.emit_state(&state);
        if let Some(token) = token {
            token.cancel();
        }
        json!({"success": true, "state": state})
    }

    pub fn install(&self) -> Value {
        if !(self.inner.options.is_enabled)() {
            return self.make_fail("请先完成更新下载。");
        }
        {
            let shared = self.inner.shared.lock().unwrap();
            if !shared.state.downloaded
                || !matches!(shared.state.status.as_str(), "downloaded" | "error")
            {
                drop(shared);
                return self.make_fail("请先完成更新下载。");
            }
        }
        let blocker = (self.inner.options.install_blocker)();
        if !blocker.is_empty() {
            return self.make_fail(&blocker);
        }
        let ready_to_install = {
            let shared = self.inner.shared.lock().unwrap();
            shared.state.downloaded
                && matches!(shared.state.status.as_str(), "downloaded" | "error")
        };
        if !ready_to_install || !(self.inner.options.is_enabled)() {
            return self.make_fail("请先完成更新下载。");
        }
        let state = self.set_state_and_emit(|state| {
            state.status = "installing".to_string();
            state.error.clear();
        });
        let this = self.clone();
        let spawned = std::thread::Builder::new()
            .name("hg-update-install".to_string())
            .spawn(move || {
                this.finish_install();
            });
        if spawned.is_err() {
            self.set_state_and_emit(|state| {
                state.status = "error".to_string();
                state.error = START_INSTALL_ERROR.to_string();
            });
            return self.make_fail(START_INSTALL_ERROR);
        }
        json!({"success": true, "state": state})
    }

    fn can_install_proceed(&self, install_generation: u64) -> bool {
        let (generation, status) = {
            let shared = self.inner.shared.lock().unwrap();
            (shared.generation, shared.state.status.clone())
        };
        if generation != install_generation
            || status != "installing"
            || !(self.inner.options.is_enabled)()
        {
            return false;
        }
        let blocker = (self.inner.options.install_blocker)();
        if !blocker.is_empty() {
            self.set_state_and_emit(|state| {
                state.status = "downloaded".to_string();
                state.error = blocker;
            });
            return false;
        }
        true
    }

    fn finish_install(&self) {
        if !(self.inner.options.is_enabled)() {
            return;
        }
        let (status, install_generation, version) = {
            let shared = self.inner.shared.lock().unwrap();
            (
                shared.state.status.clone(),
                shared.generation,
                shared.state.version.clone(),
            )
        };
        if status != "installing" {
            return;
        }
        let blocker = (self.inner.options.install_blocker)();
        if !blocker.is_empty() {
            self.set_state_and_emit(|state| {
                state.status = "downloaded".to_string();
                state.error = blocker;
            });
            return;
        }
        if let Some(mac_self_replace) = &self.inner.options.mac_self_replace {
            if mac_self_replace.should_use() {
                let zip_path = self.inner.shared.lock().unwrap().downloaded_file.clone();
                let version_text = version.clone().unwrap_or_default();
                self.inner.options.backend.close_server_if_exists();
                let this = self.clone();
                let can_proceed = move || this.can_install_proceed(install_generation);
                match mac_self_replace.install(&zip_path, &version_text, &can_proceed) {
                    Ok(_) => {}
                    Err(error) => {
                        let stale = {
                            let shared = self.inner.shared.lock().unwrap();
                            shared.generation != install_generation
                                || shared.state.status != "installing"
                        } || !(self.inner.options.is_enabled)();
                        if stale {
                            return;
                        }
                        let message = if !error.user_message.trim().is_empty() {
                            error.user_message
                        } else {
                            MANUAL_INSTALL_ERROR.to_string()
                        };
                        self.set_state_and_emit(|state| {
                            state.status = "error".to_string();
                            state.error = message;
                        });
                    }
                }
                return;
            }
        }
        if self.inner.options.backend.has_native_updater() {
            loop {
                let (current_status, current_generation, enabled) = {
                    let shared = self.inner.shared.lock().unwrap();
                    (
                        shared.state.status.clone(),
                        shared.generation,
                        (self.inner.options.is_enabled)(),
                    )
                };
                if !enabled
                    || current_status != "installing"
                    || current_generation != install_generation
                {
                    return;
                }
                let blocker = (self.inner.options.install_blocker)();
                if !blocker.is_empty() {
                    self.set_state_and_emit(|state| {
                        state.status = "downloaded".to_string();
                        state.error = blocker;
                    });
                    return;
                }
                let ready = self
                    .inner
                    .shared
                    .lock()
                    .unwrap()
                    .native_ready_version
                    .clone();
                if ready.as_deref() != version.as_deref() {
                    if self
                        .inner
                        .options
                        .backend
                        .native_check_for_updates()
                        .is_err()
                    {
                        self.inner.shared.lock().unwrap().native_ready_version = None;
                        self.set_state_and_emit(|state| {
                            state.status = "error".to_string();
                            state.error = START_INSTALL_ERROR.to_string();
                        });
                        return;
                    }
                    let token = {
                        let mut shared = self.inner.shared.lock().unwrap();
                        if shared.cancellation.is_none() {
                            shared.cancellation = Some(Arc::new(UpdateCancellationToken::new()));
                        }
                        shared
                            .cancellation
                            .clone()
                            .unwrap_or_else(|| Arc::new(UpdateCancellationToken::new()))
                    };
                    match self
                        .inner
                        .options
                        .backend
                        .wait_native_update_downloaded(&token)
                    {
                        Ok(()) => {
                            let (status_now, generation_now, enabled_now) = {
                                let shared = self.inner.shared.lock().unwrap();
                                (
                                    shared.state.status.clone(),
                                    shared.generation,
                                    (self.inner.options.is_enabled)(),
                                )
                            };
                            if generation_now != install_generation
                                || status_now != "installing"
                                || !enabled_now
                            {
                                return;
                            }
                            self.inner.shared.lock().unwrap().native_ready_version =
                                version.clone();
                            continue;
                        }
                        Err(_) => {
                            let (status_now, generation_now, enabled_now) = {
                                let shared = self.inner.shared.lock().unwrap();
                                (
                                    shared.state.status.clone(),
                                    shared.generation,
                                    (self.inner.options.is_enabled)(),
                                )
                            };
                            if generation_now != install_generation
                                || status_now != "installing"
                                || !enabled_now
                            {
                                return;
                            }
                            self.inner.shared.lock().unwrap().native_ready_version = None;
                            self.set_state_and_emit(|state| {
                                state.status = "error".to_string();
                                state.error = MANUAL_INSTALL_ERROR.to_string();
                            });
                            return;
                        }
                    }
                } else {
                    if self.inner.options.backend.quit_and_install().is_err() {
                        self.set_state_and_emit(|state| {
                            state.status = "error".to_string();
                            state.error = START_INSTALL_ERROR.to_string();
                        });
                    }
                    return;
                }
            }
        } else if self.inner.options.backend.quit_and_install().is_err() {
            self.set_state_and_emit(|state| {
                state.status = "error".to_string();
                state.error = START_INSTALL_ERROR.to_string();
            });
        }
    }
}

pub fn sha256_file(path: &Path) -> Result<String, std::io::Error> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    let mut text = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut text, "{byte:02x}");
    }
    Ok(text)
}

pub fn sha512_base64_file(path: &Path) -> Result<String, std::io::Error> {
    use base64::Engine;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha512::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    Ok(base64::engine::general_purpose::STANDARD.encode(digest))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod download_page_tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    struct QueueHttp {
        responses: Mutex<VecDeque<UpdateHttpResponse>>,
    }

    impl UpdateHttpClient for QueueHttp {
        fn get(&self, _request: &UpdateHttpRequest) -> Result<UpdateHttpResponse, UpdateHttpError> {
            self.responses
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| UpdateHttpError::new("no queued response"))
        }

        fn download(
            &self,
            _request: &UpdateHttpRequest,
            _destination: &Path,
            _progress: &(dyn Fn(UpdateDownloadProgress) + Send + Sync),
            _cancel: &(dyn Fn() -> bool + Send + Sync),
        ) -> Result<u64, UpdateHttpError> {
            Err(UpdateHttpError::new("not used"))
        }
    }

    fn service_with(
        responses: Vec<UpdateHttpResponse>,
        is_preview: bool,
        enabled: bool,
        trusted: bool,
        opened: Arc<Mutex<Vec<String>>>,
        open_result: Result<(), String>,
    ) -> UpdateService {
        let open_result = Arc::new(Mutex::new(open_result));
        UpdateService::new(UpdateServiceOptions {
            http: Arc::new(QueueHttp {
                responses: Mutex::new(responses.into()),
            }),
            current_version: "10.0.3".to_string(),
            is_preview,
            is_packaged: true,
            platform: "darwin".to_string(),
            portable_mode: "default".to_string(),
            portable_dir: String::new(),
            env: HashMap::new(),
            exec_path: "/Applications/红果短剧.app/Contents/MacOS/红果短剧".to_string(),
            is_enabled: Box::new(move || enabled),
            is_proxy_startup_fallback: Box::new(|| false),
            is_trusted_sender: Box::new(move || trusted),
            open_external: Box::new(move |url: &str| {
                opened.lock().unwrap().push(url.to_string());
                open_result.lock().unwrap().clone()
            }),
            now_ms: Box::new(|| 1_800_000_000_000),
        })
    }

    #[test]
    fn open_download_page_uses_official_url_and_checks_access() {
        let opened = Arc::new(Mutex::new(Vec::new()));
        let service = service_with(Vec::new(), false, true, true, opened.clone(), Ok(()));
        assert_eq!(service.open_download_page(), json!({"success": true}));
        assert_eq!(
            opened.lock().unwrap().as_slice(),
            &[DOWNLOAD_PAGE_URL.to_string()]
        );
        assert_eq!(DOWNLOAD_PAGE_URL, "https://jaoktom.cv/");

        let failure_opened = Arc::new(Mutex::new(Vec::new()));
        let failing = service_with(
            Vec::new(),
            false,
            true,
            true,
            failure_opened.clone(),
            Err("no browser".to_string()),
        );
        assert_eq!(
            failing.open_download_page(),
            json!({"success": false, "error": "无法打开浏览器，请稍后重试"})
        );
        assert_eq!(
            failure_opened.lock().unwrap().as_slice(),
            &[DOWNLOAD_PAGE_URL.to_string()]
        );

        let gated = service_with(
            Vec::new(),
            true,
            true,
            true,
            Arc::new(Mutex::new(Vec::new())),
            Ok(()),
        );
        assert_eq!(
            gated.open_download_page(),
            json!({"success": false, "error": "无法打开浏览器，请稍后重试"})
        );
        let disabled_opened = Arc::new(Mutex::new(Vec::new()));
        let disabled = service_with(
            Vec::new(),
            false,
            false,
            true,
            disabled_opened.clone(),
            Ok(()),
        );
        assert_eq!(disabled.open_download_page(), json!({"success": true}));
        assert_eq!(
            disabled_opened.lock().unwrap().as_slice(),
            &[DOWNLOAD_PAGE_URL.to_string()]
        );
        let preview_disabled_opened = Arc::new(Mutex::new(Vec::new()));
        let preview_disabled = service_with(
            Vec::new(),
            true,
            false,
            true,
            preview_disabled_opened.clone(),
            Ok(()),
        );
        assert_eq!(
            preview_disabled.open_download_page(),
            json!({"success": false, "error": "无法打开浏览器，请稍后重试"})
        );
        assert!(preview_disabled_opened.lock().unwrap().is_empty());
        let untrusted_opened = Arc::new(Mutex::new(Vec::new()));
        let untrusted = service_with(
            Vec::new(),
            false,
            true,
            false,
            untrusted_opened.clone(),
            Ok(()),
        );
        assert_eq!(untrusted.open_download_page()["success"], false);
        assert!(untrusted_opened.lock().unwrap().is_empty());
    }

    #[test]
    fn fallback_followed_redirect_validates_final_url() {
        // Primary API fails, fallback follows redirect and returns 200 HTML with
        // an official release-tag final URL.
        let mut official_headers = HashMap::new();
        official_headers.insert(
            FINAL_URL_HEADER.to_string(),
            "https://github.com/ShuaiLeiLu/honguo-desktop/releases/tag/v10.1.0".to_string(),
        );
        let service = service_with(
            vec![
                UpdateHttpResponse {
                    status: 500,
                    headers: HashMap::new(),
                    body: Vec::new(),
                },
                UpdateHttpResponse {
                    status: 200,
                    headers: official_headers,
                    body: b"<html>release page</html>".to_vec(),
                },
            ],
            false,
            true,
            true,
            Arc::new(Mutex::new(Vec::new())),
            Ok(()),
        );
        let result = service.check_app_update();
        assert_eq!(result["release"]["version"], "10.1");
        assert_eq!(
            result["release"]["url"],
            "https://github.com/ShuaiLeiLu/honguo-desktop/releases/tag/v10.1.0"
        );

        // Final URL matching the official tag also accepts a JSON payload.
        let mut json_headers = HashMap::new();
        json_headers.insert(
            "x-final-url".to_string(),
            "https://github.com/ShuaiLeiLu/honguo-desktop/releases/tag/10.1.0".to_string(),
        );
        let service = service_with(
            vec![
                UpdateHttpResponse {
                    status: 500,
                    headers: HashMap::new(),
                    body: Vec::new(),
                },
                UpdateHttpResponse {
                    status: 200,
                    headers: json_headers,
                    body: json!({"tag_name": "v10.1.0", "draft": false})
                        .to_string()
                        .into_bytes(),
                },
            ],
            false,
            true,
            true,
            Arc::new(Mutex::new(Vec::new())),
            Ok(()),
        );
        assert_eq!(service.check_app_update()["release"]["version"], "10.1");

        // A followed redirect to an untrusted host is rejected even with a 200.
        let mut evil_headers = HashMap::new();
        evil_headers.insert(
            FINAL_URL_HEADER.to_string(),
            "https://evil.example/releases/tag/v10.1.0".to_string(),
        );
        let service = service_with(
            vec![
                UpdateHttpResponse {
                    status: 500,
                    headers: HashMap::new(),
                    body: Vec::new(),
                },
                UpdateHttpResponse {
                    status: 200,
                    headers: evil_headers,
                    body: json!({"tag_name": "v10.1.0", "draft": false})
                        .to_string()
                        .into_bytes(),
                },
            ],
            false,
            true,
            true,
            Arc::new(Mutex::new(Vec::new())),
            Ok(()),
        );
        let result = service.check_app_update();
        assert_eq!(result["release"], Value::Null);
        assert_eq!(result["error"], CHECK_ERROR);
    }
}
