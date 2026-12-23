//! Native web-login window compatible with `account-controller.js` and
//! `account-web-login.js`:
//!
//! - Same login URL allowlist as `isAllowedLoginUrl`.
//! - Launches an isolated Chromium-family browser window with a temporary
//!   `--user-data-dir` (0700, removed on exit) and `--app=https://hongguoduanju.com/`.
//! - Reads `DevToolsActivePort`, connects to the DevTools page target with a
//!   lightweight pure-Rust RFC6455 WebSocket client, periodically polls
//!   `Network.getAllCookies` (falling back to `Storage.getCookies`), and emits
//!   the standard `name=value; ...` Cookie header once a non-empty
//!   `sessionid`/`sessionid_ss` cookie appears under `hongguoduanju.com`.
//! - macOS uses the same isolated-browser CDP fallback engine when no
//!   WKWebView host is present (the engine also probes macOS Chrome/Edge).
//!
//! The session is single-instance: opening while already open focuses the
//! existing login window, and closing/manual close/capture/timeout always kills
//! the isolated browser and removes the temporary profile directory.

use base64::Engine as _;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use url::Url;

pub const LOGIN_START_URL: &str = "https://hongguoduanju.com/";
const SESSION_COOKIE_NAMES: [&str; 2] = ["sessionid", "sessionid_ss"];
const MAX_WS_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

/// Login window navigation allowlist from `account-controller.js`.
pub fn is_allowed_login_url(value: &str) -> bool {
    let Ok(url) = Url::parse(value) else {
        return false;
    };
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let host = url.host_str().unwrap_or("");
    if host == "hongguoduanju.com" || host.ends_with(".hongguoduanju.com") {
        return true;
    }
    host == "open.douyin.com" && url.path().starts_with("/platform/oauth/")
}

/// Optional URL allowlist check applied before accepting captured cookies.
pub fn url_allows_capture(url: Option<&str>) -> bool {
    match url {
        None => true,
        Some(value) if value.is_empty() || value == "about:blank" => true,
        Some(value) => is_allowed_login_url(value),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebLoginEvent {
    CookiesCaptured(String),
    Closed,
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
}

pub fn is_login_cookie_domain(domain: &str) -> bool {
    let normalized = domain.trim_start_matches('.').to_ascii_lowercase();
    normalized == "hongguoduanju.com" || normalized.ends_with(".hongguoduanju.com")
}

/// Assemble the `name=value; ...` header from login-domain cookies when a
/// non-empty `sessionid` or `sessionid_ss` cookie is present.
pub fn session_cookie_header(cookies: &[CapturedCookie]) -> Option<String> {
    let has_session = cookies.iter().any(|cookie| {
        SESSION_COOKIE_NAMES.contains(&cookie.name.as_str())
            && !cookie.value.is_empty()
            && is_login_cookie_domain(&cookie.domain)
    });
    if !has_session {
        return None;
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    for cookie in cookies {
        if !is_login_cookie_domain(&cookie.domain)
            || cookie.name.is_empty()
            || cookie.value.is_empty()
        {
            continue;
        }
        if let Some(existing) = pairs.iter_mut().find(|(name, _)| name == &cookie.name) {
            existing.1 = cookie.value.clone();
        } else {
            pairs.push((cookie.name.clone(), cookie.value.clone()));
        }
    }
    if pairs.is_empty() {
        return None;
    }
    Some(
        pairs
            .into_iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; "),
    )
}

#[derive(Debug, Clone)]
pub struct WebLoginOptions {
    pub start_url: String,
    pub window_size: (u32, u32),
    pub timeout: Duration,
    pub poll_interval: Duration,
}

impl Default for WebLoginOptions {
    fn default() -> Self {
        Self {
            start_url: LOGIN_START_URL.to_string(),
            window_size: (1000, 760),
            timeout: Duration::from_secs(300),
            poll_interval: Duration::from_millis(500),
        }
    }
}

enum WorkerCommand {
    Focus,
    Shutdown,
}

struct ActiveLogin {
    generation: u64,
    stop: Arc<AtomicBool>,
    command_tx: Sender<WorkerCommand>,
    join: Option<JoinHandle<()>>,
}

struct WebLoginState {
    active: Option<ActiveLogin>,
}

type WebLoginCallback = Arc<dyn Fn(WebLoginEvent) + Send + Sync>;

struct WebLoginShared {
    state: Mutex<WebLoginState>,
    events: Mutex<VecDeque<WebLoginEvent>>,
    callback: Mutex<Option<WebLoginCallback>>,
    generation: AtomicU64,
}

impl WebLoginShared {
    fn finish(&self, generation: u64) {
        let mut state = self.state.lock().unwrap();
        if state.active.as_ref().map(|active| active.generation) == Some(generation) {
            state.active = None;
        }
    }

    fn emit(&self, event: WebLoginEvent) {
        self.events.lock().unwrap().push_back(event.clone());
        let callback = self.callback.lock().unwrap().clone();
        if let Some(callback) = callback {
            callback(event);
        }
    }
}

/// Single-instance manager for the native web-login window.
#[derive(Clone)]
pub struct WebLoginSession {
    inner: Arc<WebLoginShared>,
}

impl Default for WebLoginSession {
    fn default() -> Self {
        Self::new()
    }
}

impl WebLoginSession {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(WebLoginShared {
                state: Mutex::new(WebLoginState { active: None }),
                events: Mutex::new(VecDeque::new()),
                callback: Mutex::new(None),
                generation: AtomicU64::new(0),
            }),
        }
    }

    pub fn set_event_callback(&self, callback: WebLoginCallback) {
        *self.inner.callback.lock().unwrap() = Some(callback);
    }

    pub fn try_recv_event(&self) -> Option<WebLoginEvent> {
        self.inner.events.lock().unwrap().pop_front()
    }

    pub fn is_open(&self) -> bool {
        self.inner.state.lock().unwrap().active.is_some()
    }

    /// Open (or focus) the login window with default options.
    pub fn open(&self) -> Result<(), String> {
        self.open_with_options(WebLoginOptions::default())
    }

    /// Open the isolated login window. If one is already open it is focused
    /// (`Page.bringToFront`) and no second window is launched.
    pub fn open_with_options(&self, options: WebLoginOptions) -> Result<(), String> {
        {
            let state = self.inner.state.lock().unwrap();
            if let Some(active) = &state.active {
                let _ = active.command_tx.send(WorkerCommand::Focus);
                return Ok(());
            }
        }
        if options.timeout.is_zero() {
            return Err("登录超时时间必须大于 0".to_string());
        }
        let browser = detect_chromium_browser().ok_or_else(|| {
            "未找到可用的 Chrome / Edge / Chromium 浏览器，无法打开登录窗口".to_string()
        })?;
        let profile = TempProfileDir::new()?;
        let generation = self.inner.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let stop = Arc::new(AtomicBool::new(false));
        let (command_tx, command_rx) = mpsc::channel();
        let mut state = self.inner.state.lock().unwrap();
        if let Some(active) = &state.active {
            let _ = active.command_tx.send(WorkerCommand::Focus);
            drop(state);
            drop(profile);
            return Ok(());
        }
        let shared = self.inner.clone();
        let stop_for_thread = stop.clone();
        let options_for_thread = options.clone();
        let join = std::thread::Builder::new()
            .name("hg-web-login".to_string())
            .spawn(move || {
                run_worker(
                    shared,
                    generation,
                    browser,
                    profile,
                    options_for_thread,
                    stop_for_thread,
                    command_rx,
                );
            })
            .map_err(|error| format!("无法启动网页登录线程：{error}"))?;
        state.active = Some(ActiveLogin {
            generation,
            stop,
            command_tx,
            join: Some(join),
        });
        Ok(())
    }

    /// Close the active login window, kill its isolated browser, remove the
    /// temporary profile directory and emit `WebLoginEvent::Closed`.
    pub fn close(&self) {
        let active = self.inner.state.lock().unwrap().active.take();
        if let Some(mut active) = active {
            active.stop.store(true, Ordering::SeqCst);
            let _ = active.command_tx.send(WorkerCommand::Shutdown);
            if let Some(join) = active.join.take() {
                let current = std::thread::current().id();
                let can_join = join.thread().id() != current;
                if can_join {
                    let _ = join.join();
                }
            }
        }
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn find_in_path_ordered(names: &[&str]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    for name in names {
        for dir in &dirs {
            let candidate = dir.join(name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// Probe the platform's Chromium-family browsers in preference order.
pub fn detect_chromium_browser() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        find_in_path_ordered(&[
            "google-chrome",
            "chromium",
            "chromium-browser",
            "microsoft-edge",
            "brave-browser",
            "google-chrome-stable",
        ])
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(found) = find_in_path_ordered(&["msedge.exe", "chrome.exe"]) {
            return Some(found);
        }
        let mut roots = Vec::new();
        for variable in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
            if let Some(root) = std::env::var_os(variable) {
                roots.push(PathBuf::from(root));
            }
        }
        for root in roots {
            for relative in [
                "Microsoft\\Edge\\Application\\msedge.exe",
                "Google\\Chrome\\Application\\chrome.exe",
            ] {
                let candidate = root.join(relative);
                if is_executable_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        let mut candidates = vec![
            PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
            PathBuf::from("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"),
            PathBuf::from("/Applications/Chromium.app/Contents/MacOS/Chromium"),
            PathBuf::from("/Applications/Brave Browser.app/Contents/MacOS/Brave Browser"),
        ];
        if let Some(home) = std::env::var_os("HOME") {
            let apps = PathBuf::from(home).join("Applications");
            candidates.push(apps.join("Google Chrome.app/Contents/MacOS/Google Chrome"));
            candidates.push(apps.join("Microsoft Edge.app/Contents/MacOS/Microsoft Edge"));
        }
        candidates.into_iter().find(|path| is_executable_file(path))
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        None
    }
}

struct TempProfileDir {
    path: PathBuf,
}

impl TempProfileDir {
    fn new() -> Result<Self, String> {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let name = format!(
            "hongguo-web-login-{}-{}-{}",
            std::process::id(),
            nanos,
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir(&path).map_err(|error| format!("无法创建登录临时目录：{error}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(error) =
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
            {
                let _ = std::fs::remove_dir_all(&path);
                return Err(format!("无法设置登录临时目录权限：{error}"));
            }
        }
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempProfileDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn browser_args(profile: &Path, options: &WebLoginOptions) -> Vec<String> {
    vec![
        format!("--user-data-dir={}", profile.display()),
        format!("--app={}", options.start_url),
        format!(
            "--window-size={},{}",
            options.window_size.0, options.window_size.1
        ),
        "--remote-debugging-port=0".to_string(),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
    ]
}

fn spawn_browser(
    browser: &Path,
    profile: &Path,
    options: &WebLoginOptions,
) -> Result<Child, String> {
    let args = browser_args(profile, options);
    Command::new(browser)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("无法启动登录浏览器 {}：{error}", browser.display()))
}

struct BrowserGuard {
    child: Option<Child>,
}

impl BrowserGuard {
    fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn is_alive(&mut self) -> bool {
        if let Some(child) = &mut self.child {
            match child.try_wait() {
                Ok(Some(_)) => {
                    self.child = None;
                    false
                }
                Ok(None) => true,
                Err(_) => true,
            }
        } else {
            false
        }
    }
}

impl Drop for BrowserGuard {
    fn drop(&mut self) {
        self.kill();
    }
}

enum WorkerOutcome {
    Captured(String),
    Closed,
    Cancelled,
    Timeout,
    Failed(String),
}

fn run_worker(
    shared: Arc<WebLoginShared>,
    generation: u64,
    browser: PathBuf,
    profile: TempProfileDir,
    options: WebLoginOptions,
    stop: Arc<AtomicBool>,
    command_rx: Receiver<WorkerCommand>,
) {
    let deadline = Instant::now() + options.timeout;
    let mut guard = BrowserGuard { child: None };
    let outcome = run_worker_inner(
        &browser,
        profile.path(),
        &options,
        deadline,
        &stop,
        &command_rx,
        &mut guard,
    );
    guard.kill();
    drop(profile);
    shared.finish(generation);
    let event = match outcome {
        WorkerOutcome::Captured(header) => WebLoginEvent::CookiesCaptured(header),
        WorkerOutcome::Closed | WorkerOutcome::Cancelled => WebLoginEvent::Closed,
        WorkerOutcome::Timeout => WebLoginEvent::Error("登录超时，已自动关闭登录窗口".to_string()),
        WorkerOutcome::Failed(message) => WebLoginEvent::Error(message),
    };
    shared.emit(event);
}

fn drain_commands(command_rx: &Receiver<WorkerCommand>) -> bool {
    let mut cancelled = false;
    while let Ok(command) = command_rx.try_recv() {
        if matches!(command, WorkerCommand::Shutdown) {
            cancelled = true;
        }
    }
    cancelled
}

fn run_worker_inner(
    browser: &Path,
    profile_dir: &Path,
    options: &WebLoginOptions,
    deadline: Instant,
    stop: &AtomicBool,
    command_rx: &Receiver<WorkerCommand>,
    guard: &mut BrowserGuard,
) -> WorkerOutcome {
    match spawn_browser(browser, profile_dir, options) {
        Ok(child) => guard.child = Some(child),
        Err(error) => return WorkerOutcome::Failed(error),
    }
    let port_file = profile_dir.join("DevToolsActivePort");
    let port = loop {
        if stop.load(Ordering::SeqCst) || drain_commands(command_rx) {
            return WorkerOutcome::Cancelled;
        }
        if !guard.is_alive() {
            return WorkerOutcome::Closed;
        }
        if let Ok(content) = std::fs::read_to_string(&port_file) {
            if let Some(port) = parse_devtools_active_port(&content) {
                break port;
            }
        }
        if Instant::now() >= deadline {
            return WorkerOutcome::Timeout;
        }
        let sleep_for = options
            .poll_interval
            .min(Duration::from_millis(50))
            .max(Duration::from_millis(5));
        std::thread::sleep(sleep_for);
    };
    let ws_path = loop {
        if stop.load(Ordering::SeqCst) || drain_commands(command_rx) {
            return WorkerOutcome::Cancelled;
        }
        if !guard.is_alive() {
            return WorkerOutcome::Closed;
        }
        match fetch_page_websocket_path(port) {
            Ok(path) => break path,
            Err(error) => {
                if Instant::now() >= deadline {
                    return WorkerOutcome::Failed(error);
                }
            }
        }
        if Instant::now() >= deadline {
            return WorkerOutcome::Timeout;
        }
        let sleep_for = options
            .poll_interval
            .min(Duration::from_millis(100))
            .max(Duration::from_millis(10));
        std::thread::sleep(sleep_for);
    };
    let mut alive = || guard.is_alive();
    match run_cdp_capture_loop(
        port, &ws_path, options, deadline, stop, command_rx, &mut alive,
    ) {
        Ok(CaptureOutcome::Captured(header)) => WorkerOutcome::Captured(header),
        Ok(CaptureOutcome::Closed) => WorkerOutcome::Closed,
        Ok(CaptureOutcome::Cancelled) => WorkerOutcome::Cancelled,
        Ok(CaptureOutcome::Timeout) => WorkerOutcome::Timeout,
        Err(error) => WorkerOutcome::Failed(error),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CaptureOutcome {
    Captured(String),
    Closed,
    Cancelled,
    Timeout,
}

pub fn parse_devtools_active_port(content: &str) -> Option<u16> {
    let port: u16 = content.lines().next()?.trim().parse().ok()?;
    if port == 0 {
        None
    } else {
        Some(port)
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn decode_chunked(mut data: &[u8]) -> Option<Vec<u8>> {
    let mut output = Vec::new();
    loop {
        let line_end = find_subslice(data, b"\r\n")?;
        let line = std::str::from_utf8(&data[..line_end]).ok()?;
        let size = usize::from_str_radix(line.split(';').next()?.trim(), 16).ok()?;
        data = &data[line_end + 2..];
        if size == 0 {
            break;
        }
        if data.len() < size + 2 {
            return None;
        }
        output.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
    Some(output)
}

fn http_get(port: u16, path: &str) -> Result<(u16, Vec<u8>), String> {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(2))
        .map_err(|error| format!("无法连接登录浏览器调试端口：{error}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .map_err(|error| error.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .map_err(|error| error.to_string())?;
    let request =
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .map_err(|error| format!("发送调试接口请求失败：{error}"))?;
    let _ = stream.flush();
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                data.extend_from_slice(&chunk[..count]);
                if data.len() > 2 * 1024 * 1024 {
                    return Err("调试接口响应过大".to_string());
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                break
            }
            Err(error) => return Err(format!("读取调试接口失败：{error}")),
        }
    }
    let header_end =
        find_subslice(&data, b"\r\n\r\n").ok_or_else(|| "调试接口响应不完整".to_string())?;
    let header_text = String::from_utf8_lossy(&data[..header_end]);
    let status_line = header_text.lines().next().unwrap_or("");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| "调试接口状态行无效".to_string())?;
    let body = data[header_end + 4..].to_vec();
    let body = if header_text
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        decode_chunked(&body).unwrap_or(body)
    } else {
        body
    };
    Ok((status, body))
}

fn ws_url_to_path(ws_url: &str) -> Result<String, String> {
    let parsed = Url::parse(ws_url).map_err(|error| format!("调试 WebSocket 地址无效：{error}"))?;
    if parsed.scheme() != "ws" && parsed.scheme() != "wss" {
        return Err("调试 WebSocket 地址协议无效".to_string());
    }
    let host = parsed.host_str().unwrap_or("");
    if !matches!(host, "127.0.0.1" | "localhost" | "::1") {
        return Err("登录浏览器调试地址不是本机回环地址".to_string());
    }
    let mut path = parsed.path().to_string();
    if let Some(query) = parsed.query() {
        path.push('?');
        path.push_str(query);
    }
    if path.is_empty() {
        path.push('/');
    }
    Ok(path)
}

fn fetch_page_websocket_path(port: u16) -> Result<String, String> {
    let (status, body) = http_get(port, "/json")?;
    if status != 200 {
        return Err(format!("调试接口返回 HTTP {status}"));
    }
    let parsed: Value =
        serde_json::from_slice(&body).map_err(|error| format!("调试接口 JSON 无效：{error}"))?;
    let targets = parsed
        .as_array()
        .ok_or_else(|| "调试接口返回的不是目标列表".to_string())?;
    let mut any_ws: Option<&str> = None;
    let mut page_ws: Option<&str> = None;
    for target in targets {
        let Some(ws_url) = target.get("webSocketDebuggerUrl").and_then(Value::as_str) else {
            continue;
        };
        if ws_url.is_empty() {
            continue;
        }
        if any_ws.is_none() {
            any_ws = Some(ws_url);
        }
        let target_type = target.get("type").and_then(Value::as_str).unwrap_or("");
        if target_type != "page" {
            continue;
        }
        if page_ws.is_none() {
            page_ws = Some(ws_url);
        }
        let url = target.get("url").and_then(Value::as_str).unwrap_or("");
        if url.starts_with("about:blank") || is_allowed_login_url(url) {
            return ws_url_to_path(ws_url);
        }
    }
    let chosen = page_ws
        .or(any_ws)
        .ok_or_else(|| "未找到可调试的登录页面".to_string())?;
    ws_url_to_path(chosen)
}

fn captured_cookie_from_json(value: &Value) -> Option<CapturedCookie> {
    Some(CapturedCookie {
        name: value.get("name")?.as_str()?.to_string(),
        value: value.get("value")?.as_str()?.to_string(),
        domain: value
            .get("domain")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        path: value
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("/")
            .to_string(),
    })
}

fn pseudo_random_bytes<const N: usize>() -> [u8; N] {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let seed = nanos
        ^ ((std::process::id() as u64) << 32)
        ^ COUNTER
            .fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed)
            .rotate_left(17);
    let digest = Sha256::digest(seed.to_le_bytes());
    let mut output = [0u8; N];
    for (index, slot) in output.iter_mut().enumerate() {
        *slot = digest[index % digest.len()];
    }
    output
}

fn ws_handshake_key() -> String {
    let bytes = pseudo_random_bytes::<16>();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSocketFrame {
    pub fin: bool,
    pub opcode: u8,
    pub payload: Vec<u8>,
}

/// Encode a RFC6455 frame. `mask_key` is `Some` for client-to-server frames.
pub fn encode_websocket_frame(
    fin: bool,
    opcode: u8,
    payload: &[u8],
    mask_key: Option<[u8; 4]>,
) -> Vec<u8> {
    let mut output = Vec::with_capacity(payload.len() + 14);
    output.push((if fin { 0x80 } else { 0 }) | (opcode & 0x0f));
    let mask_bit = if mask_key.is_some() { 0x80 } else { 0 };
    if payload.len() <= 125 {
        output.push(mask_bit | payload.len() as u8);
    } else if payload.len() <= 65535 {
        output.push(mask_bit | 126);
        output.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        output.push(mask_bit | 127);
        output.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    if let Some(key) = mask_key {
        output.extend_from_slice(&key);
        for (index, byte) in payload.iter().enumerate() {
            output.push(byte ^ key[index % 4]);
        }
    } else {
        output.extend_from_slice(payload);
    }
    output
}

pub fn encode_client_frame(opcode: u8, payload: &[u8], mask_key: [u8; 4]) -> Vec<u8> {
    encode_websocket_frame(true, opcode, payload, Some(mask_key))
}

pub fn encode_server_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    encode_websocket_frame(true, opcode, payload, None)
}

/// Decode one complete RFC6455 frame from `buffer`. Returns `Ok(None)` when
/// more bytes are needed and `Err` on protocol violations.
pub fn decode_websocket_frame(buffer: &[u8]) -> Result<Option<(WebSocketFrame, usize)>, String> {
    if buffer.len() < 2 {
        return Ok(None);
    }
    let first = buffer[0];
    let second = buffer[1];
    if first & 0x70 != 0 {
        return Err("不支持的 WebSocket 扩展帧".to_string());
    }
    let fin = first & 0x80 != 0;
    let opcode = first & 0x0f;
    let masked = second & 0x80 != 0;
    let length_code = (second & 0x7f) as usize;
    if opcode >= 8 && (!fin || length_code > 125) {
        return Err("WebSocket 控制帧格式无效".to_string());
    }
    let mut offset = 2usize;
    let payload_len = match length_code {
        0..=125 => length_code,
        126 => {
            if buffer.len() < offset + 2 {
                return Ok(None);
            }
            let length = u16::from_be_bytes([buffer[offset], buffer[offset + 1]]) as usize;
            offset += 2;
            length
        }
        127 => {
            if buffer.len() < offset + 8 {
                return Ok(None);
            }
            let mut raw = [0u8; 8];
            raw.copy_from_slice(&buffer[offset..offset + 8]);
            let length = u64::from_be_bytes(raw);
            if length > usize::MAX as u64 {
                return Err("WebSocket 帧长度溢出".to_string());
            }
            offset += 8;
            length as usize
        }
        _ => unreachable!(),
    };
    if payload_len > MAX_WS_MESSAGE_BYTES {
        return Err("WebSocket 帧过大".to_string());
    }
    let mask = if masked {
        if buffer.len() < offset + 4 {
            return Ok(None);
        }
        let key = [
            buffer[offset],
            buffer[offset + 1],
            buffer[offset + 2],
            buffer[offset + 3],
        ];
        offset += 4;
        Some(key)
    } else {
        None
    };
    let total = offset + payload_len;
    if buffer.len() < total {
        return Ok(None);
    }
    let mut payload = buffer[offset..total].to_vec();
    if let Some(key) = mask {
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= key[index % 4];
        }
    }
    Ok(Some((
        WebSocketFrame {
            fin,
            opcode,
            payload,
        },
        total,
    )))
}

enum WsError {
    Closed,
    Other(String),
}

struct WsConnection {
    stream: TcpStream,
    buffer: Vec<u8>,
    fragments: Option<(u8, Vec<u8>)>,
}

impl WsConnection {
    fn connect(port: u16, path: &str, timeout: Duration) -> Result<Self, String> {
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        let mut stream = TcpStream::connect_timeout(&address, timeout)
            .map_err(|error| format!("无法连接登录浏览器 WebSocket：{error}"))?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_write_timeout(Some(timeout));
        let key = ws_handshake_key();
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|error| format!("发送 WebSocket 握手失败：{error}"))?;
        let _ = stream.flush();
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 2048];
        let deadline = Instant::now() + timeout;
        loop {
            if find_subslice(&buffer, b"\r\n\r\n").is_some() {
                break;
            }
            if Instant::now() >= deadline {
                return Err("等待 WebSocket 握手响应超时".to_string());
            }
            let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
            match stream.read(&mut chunk) {
                Ok(0) => return Err("WebSocket 握手时连接已关闭".to_string()),
                Ok(count) => buffer.extend_from_slice(&chunk[..count]),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(error) => return Err(format!("读取 WebSocket 握手失败：{error}")),
            }
        }
        let header_end = find_subslice(&buffer, b"\r\n\r\n").unwrap();
        let headers = String::from_utf8_lossy(&buffer[..header_end]);
        let status_line = headers.lines().next().unwrap_or("");
        if !status_line.contains(" 101") {
            return Err(format!("WebSocket 握手被拒绝：{status_line}"));
        }
        let leftover = buffer[header_end + 4..].to_vec();
        Ok(Self {
            stream,
            buffer: leftover,
            fragments: None,
        })
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), WsError> {
        let bytes = pseudo_random_bytes::<4>();
        let frame = encode_client_frame(opcode, payload, bytes);
        let send_error = |error: std::io::Error, context: &str| {
            if matches!(
                error.kind(),
                std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::UnexpectedEof
            ) {
                WsError::Closed
            } else {
                WsError::Other(format!("{context}：{error}"))
            }
        };
        self.stream
            .write_all(&frame)
            .map_err(|error| send_error(error, "发送 WebSocket 帧失败"))?;
        self.stream
            .flush()
            .map_err(|error| send_error(error, "刷新 WebSocket 帧失败"))
    }

    fn send_text(&mut self, text: &str) -> Result<(), WsError> {
        self.send_frame(0x1, text.as_bytes())
    }

    fn read_message(&mut self, timeout: Duration) -> Result<Option<String>, WsError> {
        loop {
            match decode_websocket_frame(&self.buffer) {
                Ok(Some((frame, total))) => {
                    self.buffer.drain(..total);
                    match frame.opcode {
                        0x1 | 0x2 => {
                            if frame.fin {
                                self.fragments = None;
                                if frame.opcode == 0x2 {
                                    continue;
                                }
                                return Ok(Some(
                                    String::from_utf8_lossy(&frame.payload).into_owned(),
                                ));
                            }
                            self.fragments = Some((frame.opcode, frame.payload));
                        }
                        0x0 => {
                            if let Some((opcode, mut data)) = self.fragments.take() {
                                data.extend_from_slice(&frame.payload);
                                if data.len() > MAX_WS_MESSAGE_BYTES {
                                    return Err(WsError::Other("WebSocket 消息过大".to_string()));
                                }
                                if frame.fin {
                                    if opcode == 0x1 {
                                        return Ok(Some(
                                            String::from_utf8_lossy(&data).into_owned(),
                                        ));
                                    }
                                } else {
                                    self.fragments = Some((opcode, data));
                                }
                            }
                        }
                        0x8 => return Err(WsError::Closed),
                        0x9 => {
                            let _ = self.send_frame(0xA, &frame.payload);
                        }
                        0xA => {}
                        _ => {}
                    }
                }
                Ok(None) => {}
                Err(message) => return Err(WsError::Other(message)),
            }
            let _ = self
                .stream
                .set_read_timeout(Some(timeout.max(Duration::from_millis(1))));
            let mut chunk = [0u8; 4096];
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err(WsError::Closed),
                Ok(count) => self.buffer.extend_from_slice(&chunk[..count]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(None)
                }
                Err(error) => {
                    return Err(WsError::Other(format!("读取 WebSocket 数据失败：{error}")))
                }
            }
        }
    }
}

fn run_cdp_capture_loop<F: FnMut() -> bool>(
    port: u16,
    ws_path: &str,
    options: &WebLoginOptions,
    deadline: Instant,
    stop: &AtomicBool,
    command_rx: &Receiver<WorkerCommand>,
    mut browser_alive: F,
) -> Result<CaptureOutcome, String> {
    if stop.load(Ordering::SeqCst) || drain_commands(command_rx) {
        return Ok(CaptureOutcome::Cancelled);
    }
    if !browser_alive() {
        return Ok(CaptureOutcome::Closed);
    }
    let mut ws = match WsConnection::connect(port, ws_path, Duration::from_secs(3)) {
        Ok(ws) => ws,
        Err(error) => {
            if stop.load(Ordering::SeqCst) || drain_commands(command_rx) {
                return Ok(CaptureOutcome::Cancelled);
            }
            if !browser_alive() {
                return Ok(CaptureOutcome::Closed);
            }
            return Err(error);
        }
    };
    let mut next_id: u64 = 1;
    let mut cookie_method = "Network.getAllCookies";
    let mut current_url: Option<String> = None;
    let mut next_poll = Instant::now();
    let poll_interval = options.poll_interval.max(Duration::from_millis(10));
    loop {
        if stop.load(Ordering::SeqCst) {
            return Ok(CaptureOutcome::Cancelled);
        }
        if !browser_alive() {
            return Ok(CaptureOutcome::Closed);
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(CaptureOutcome::Timeout);
        }
        while let Ok(command) = command_rx.try_recv() {
            match command {
                WorkerCommand::Shutdown => return Ok(CaptureOutcome::Cancelled),
                WorkerCommand::Focus => {
                    let id = next_id;
                    next_id += 1;
                    let payload = format!(r#"{{"id":{id},"method":"Page.bringToFront"}}"#);
                    if let Err(error) = ws.send_text(&payload) {
                        return match error {
                            WsError::Closed => Ok(CaptureOutcome::Closed),
                            WsError::Other(message) => Err(message),
                        };
                    }
                }
            }
        }
        if Instant::now() >= next_poll {
            let eval_id = next_id;
            next_id += 1;
            let eval_payload = format!(
                r#"{{"id":{eval_id},"method":"Runtime.evaluate","params":{{"expression":"location.href","returnByValue":true}}}}"#
            );
            if let Err(error) = ws.send_text(&eval_payload) {
                return match error {
                    WsError::Closed => Ok(CaptureOutcome::Closed),
                    WsError::Other(message) => Err(message),
                };
            }
            let cookie_id = next_id;
            next_id += 1;
            let cookie_payload = format!(r#"{{"id":{cookie_id},"method":"{cookie_method}"}}"#);
            if let Err(error) = ws.send_text(&cookie_payload) {
                return match error {
                    WsError::Closed => Ok(CaptureOutcome::Closed),
                    WsError::Other(message) => Err(message),
                };
            }
            next_poll = Instant::now() + poll_interval;
        }
        let read_timeout = poll_interval.min(Duration::from_millis(50));
        match ws.read_message(read_timeout) {
            Ok(Some(text)) => {
                let Ok(value) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if let Some(error) = value.get("error") {
                    let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
                    let message = error.get("message").and_then(Value::as_str).unwrap_or("");
                    if (code == -32601 || message.to_ascii_lowercase().contains("not found"))
                        && cookie_method == "Network.getAllCookies"
                    {
                        cookie_method = "Storage.getCookies";
                        next_poll = Instant::now();
                    }
                }
                let Some(result) = value.get("result") else {
                    continue;
                };
                if let Some(url) = result.pointer("/result/value").and_then(Value::as_str) {
                    current_url = Some(url.to_string());
                }
                if let Some(cookies) = result.get("cookies").and_then(Value::as_array) {
                    let parsed: Vec<CapturedCookie> = cookies
                        .iter()
                        .filter_map(captured_cookie_from_json)
                        .collect();
                    if url_allows_capture(current_url.as_deref()) {
                        if let Some(header) = session_cookie_header(&parsed) {
                            return Ok(CaptureOutcome::Captured(header));
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(WsError::Closed) => return Ok(CaptureOutcome::Closed),
            Err(WsError::Other(message)) => return Err(message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::net::TcpListener;

    fn cookie(name: &str, value: &str, domain: &str) -> CapturedCookie {
        CapturedCookie {
            name: name.into(),
            value: value.into(),
            domain: domain.into(),
            path: "/".into(),
        }
    }

    #[test]
    fn login_url_allowlist_matches_controller_policy() {
        assert!(is_allowed_login_url("https://hongguoduanju.com/"));
        assert!(is_allowed_login_url(
            "https://passport.hongguoduanju.com/login?next=1"
        ));
        assert!(is_allowed_login_url(
            "https://open.douyin.com/platform/oauth/connect/"
        ));
        assert!(!is_allowed_login_url("http://hongguoduanju.com/"));
        assert!(!is_allowed_login_url(
            "https://user:pass@hongguoduanju.com/"
        ));
        assert!(!is_allowed_login_url("https://open.douyin.com/other/"));
        assert!(!is_allowed_login_url(
            "https://evil.example/hongguoduanju.com"
        ));
        assert!(!is_allowed_login_url(
            "https://hongguoduanju.com.evil.example/"
        ));
        assert!(!is_allowed_login_url("javascript:alert(1)"));
        assert!(!is_allowed_login_url("not a url"));
        assert!(url_allows_capture(None));
        assert!(url_allows_capture(Some("about:blank")));
        assert!(!url_allows_capture(Some("https://evil.example/")));
    }

    #[test]
    fn session_cookie_header_filters_domains_and_requires_session_cookie() {
        assert_eq!(
            session_cookie_header(&[cookie("foo", "bar", ".hongguoduanju.com")]),
            None
        );
        assert_eq!(
            session_cookie_header(&[cookie("sessionid", "", ".hongguoduanju.com")]),
            None
        );
        assert_eq!(
            session_cookie_header(&[cookie("sessionid", "abc", "evil.example")]),
            None
        );
        assert_eq!(
            session_cookie_header(&[
                cookie("sessionid", "abc", ".hongguoduanju.com"),
                cookie("sessionid_ss", "def", "hongguoduanju.com"),
                cookie("sid_tt", "ghi", "passport.hongguoduanju.com"),
                cookie("ignore", "x", "douyin.com"),
                cookie("sessionid", "latest", ".hongguoduanju.com"),
            ]),
            Some("sessionid=latest; sessionid_ss=def; sid_tt=ghi".to_string())
        );
        assert_eq!(
            session_cookie_header(&[cookie("sessionid_ss", "only", "hongguoduanju.com")]),
            Some("sessionid_ss=only".to_string())
        );
        assert!(is_login_cookie_domain(".HONGGUODUANJU.com"));
        assert!(!is_login_cookie_domain("not-hongguoduanju.com"));
    }

    #[test]
    fn websocket_frame_roundtrip_and_validation() {
        let encoded = encode_server_frame(0x1, b"{\"id\":1}");
        let (frame, consumed) = decode_websocket_frame(&encoded).unwrap().unwrap();
        assert_eq!(consumed, encoded.len());
        assert!(frame.fin);
        assert_eq!(frame.opcode, 1);
        assert_eq!(frame.payload, b"{\"id\":1}");

        let large = vec![b'x'; 200];
        let encoded = encode_server_frame(0x1, &large);
        assert_eq!(encoded[1] & 0x7f, 126);
        let (frame, consumed) = decode_websocket_frame(&encoded).unwrap().unwrap();
        assert_eq!(consumed, encoded.len());
        assert_eq!(frame.payload, large);

        let huge = vec![b'y'; 70_000];
        let encoded = encode_server_frame(0x2, &huge);
        assert_eq!(encoded[1] & 0x7f, 127);
        let (frame, consumed) = decode_websocket_frame(&encoded).unwrap().unwrap();
        assert_eq!(consumed, encoded.len());
        assert_eq!(frame.opcode, 2);
        assert_eq!(frame.payload, huge);

        let key = [1u8, 2, 3, 4];
        let masked = encode_client_frame(0x1, b"hello", key);
        assert_ne!(masked[1] & 0x80, 0);
        assert_eq!(&masked[2..6], &key);
        let (frame, consumed) = decode_websocket_frame(&masked).unwrap().unwrap();
        assert_eq!(consumed, masked.len());
        assert_eq!(frame.payload, b"hello");

        assert!(decode_websocket_frame(&[]).unwrap().is_none());
        assert!(decode_websocket_frame(&[0x81]).unwrap().is_none());
        assert!(decode_websocket_frame(&encoded[..10]).unwrap().is_none());
        assert!(decode_websocket_frame(&[0b0100_0001, 0x00]).is_err());
        assert!(decode_websocket_frame(&[0x09, 0x00]).is_err());
        let mut too_large = vec![0x82, 127];
        too_large.extend_from_slice(&u64::MAX.to_be_bytes());
        assert!(decode_websocket_frame(&too_large).is_err());
    }

    #[test]
    fn devtools_port_parser_and_browser_arguments() {
        assert_eq!(
            parse_devtools_active_port("9222\n/devtools/browser/abc\n"),
            Some(9222)
        );
        assert_eq!(parse_devtools_active_port("0\n/devtools/browser/a"), None);
        assert_eq!(parse_devtools_active_port("not-a-port\n"), None);
        assert_eq!(parse_devtools_active_port(""), None);
        let options = WebLoginOptions::default();
        let args = browser_args(Path::new("/tmp/profile"), &options);
        assert!(args.iter().any(|arg| arg == "--user-data-dir=/tmp/profile"));
        assert!(args
            .iter()
            .any(|arg| arg == "--app=https://hongguoduanju.com/"));
        assert!(args.iter().any(|arg| arg == "--window-size=1000,760"));
        assert!(args.iter().any(|arg| arg == "--remote-debugging-port=0"));
        assert!(args.iter().any(|arg| arg == "--no-first-run"));
        assert!(args.iter().any(|arg| arg == "--no-default-browser-check"));
    }

    #[test]
    fn temp_profile_dir_uses_private_permissions_and_is_removed_on_drop() {
        let profile = TempProfileDir::new().unwrap();
        let path = profile.path().to_path_buf();
        assert!(path.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
        }
        drop(profile);
        assert!(!path.exists());
    }

    struct MockCdpServer {
        port: u16,
        stop: Arc<AtomicBool>,
        saw_disconnect: Arc<AtomicBool>,
        join: Option<JoinHandle<()>>,
    }

    impl MockCdpServer {
        fn port(&self) -> u16 {
            self.port
        }

        fn wait_disconnect(&self, timeout: Duration) -> bool {
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline {
                if self.saw_disconnect.load(Ordering::SeqCst) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            self.saw_disconnect.load(Ordering::SeqCst)
        }
    }

    impl Drop for MockCdpServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }

    struct MockConfig {
        cookies: Vec<Value>,
        page_url: Option<String>,
        close_immediately: bool,
        multiple_targets: bool,
    }

    fn spawn_mock_cdp(config: MockConfig) -> MockCdpServer {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let saw_disconnect = Arc::new(AtomicBool::new(false));
        let stop_for = stop.clone();
        let saw_for = saw_disconnect.clone();
        let join = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(8);
            let mut http_stream = loop {
                if stop_for.load(Ordering::SeqCst) || Instant::now() > deadline {
                    return;
                }
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => return,
                }
            };
            let _ = http_stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut request = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                match http_stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(count) => {
                        request.extend_from_slice(&chunk[..count]);
                        if find_subslice(&request, b"\r\n\r\n").is_some() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let mut targets = Vec::new();
            if config.multiple_targets {
                targets.push(json!({
                    "type": "service_worker",
                    "url": "https://example.com/sw.js",
                    "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/page/SW"),
                }));
                targets.push(json!({
                    "type": "page",
                    "url": "devtools://devtools/bundled/inspector.html",
                    "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/page/DEV"),
                }));
            }
            targets.push(json!({
                "type": "page",
                "url": config.page_url.clone().unwrap_or_else(|| "https://hongguoduanju.com/".to_string()),
                "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/page/TEST"),
            }));
            let body = Value::Array(targets).to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = http_stream.write_all(response.as_bytes());
            let _ = http_stream.flush();
            drop(http_stream);

            let mut ws_stream = loop {
                if stop_for.load(Ordering::SeqCst) || Instant::now() > deadline {
                    return;
                }
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => return,
                }
            };
            let _ = ws_stream.set_read_timeout(Some(Duration::from_millis(100)));
            let mut buffer = Vec::new();
            loop {
                match ws_stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(count) => {
                        buffer.extend_from_slice(&chunk[..count]);
                        if find_subslice(&buffer, b"\r\n\r\n").is_some() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let handshake =
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n";
            let _ = ws_stream.write_all(handshake.as_bytes());
            let _ = ws_stream.flush();
            if config.close_immediately {
                return;
            }
            let header_end = find_subslice(&buffer, b"\r\n\r\n").unwrap_or(buffer.len());
            let mut frame_buffer = if header_end + 4 <= buffer.len() {
                buffer[header_end + 4..].to_vec()
            } else {
                Vec::new()
            };
            loop {
                if stop_for.load(Ordering::SeqCst) {
                    return;
                }
                while let Ok(Some((frame, consumed))) = decode_websocket_frame(&frame_buffer) {
                    frame_buffer.drain(..consumed);
                    if frame.opcode == 0x8 {
                        saw_for.store(true, Ordering::SeqCst);
                        return;
                    }
                    if frame.opcode != 0x1 {
                        continue;
                    }
                    let Ok(request) = serde_json::from_slice::<Value>(&frame.payload) else {
                        continue;
                    };
                    let Some(id) = request.get("id").cloned() else {
                        continue;
                    };
                    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
                    let response = match method {
                        "Network.getAllCookies" | "Storage.getCookies" => {
                            json!({"id": id, "result": {"cookies": config.cookies}})
                        }
                        "Runtime.evaluate" => match &config.page_url {
                            Some(url) => json!({
                                "id": id,
                                "result": {"result": {"type": "string", "value": url}}
                            }),
                            None => json!({
                                "id": id,
                                "result": {"result": {"type": "string", "value": "https://hongguoduanju.com/"}}
                            }),
                        },
                        "Page.bringToFront" => json!({"id": id, "result": {}}),
                        _ => {
                            json!({"id": id, "error": {"code": -32601, "message": "Method not found"}})
                        }
                    };
                    let payload = response.to_string();
                    let encoded = encode_server_frame(0x1, payload.as_bytes());
                    if ws_stream.write_all(&encoded).is_err() {
                        saw_for.store(true, Ordering::SeqCst);
                        return;
                    }
                    let _ = ws_stream.flush();
                }
                match ws_stream.read(&mut chunk) {
                    Ok(0) => {
                        saw_for.store(true, Ordering::SeqCst);
                        return;
                    }
                    Ok(count) => frame_buffer.extend_from_slice(&chunk[..count]),
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) => {}
                    Err(_) => {
                        saw_for.store(true, Ordering::SeqCst);
                        return;
                    }
                }
            }
        });
        MockCdpServer {
            port,
            stop,
            saw_disconnect,
            join: Some(join),
        }
    }

    fn test_options(timeout_ms: u64, poll_ms: u64) -> WebLoginOptions {
        WebLoginOptions {
            timeout: Duration::from_millis(timeout_ms),
            poll_interval: Duration::from_millis(poll_ms),
            ..WebLoginOptions::default()
        }
    }

    fn run_mock_capture<F: FnMut() -> bool>(
        server: &MockCdpServer,
        options: &WebLoginOptions,
        deadline: Instant,
        stop: &AtomicBool,
        command_rx: &Receiver<WorkerCommand>,
        alive: F,
    ) -> Result<CaptureOutcome, String> {
        let ws_path = fetch_page_websocket_path(server.port())?;
        run_cdp_capture_loop(
            server.port(),
            &ws_path,
            options,
            deadline,
            stop,
            command_rx,
            alive,
        )
    }

    #[test]
    fn fetch_page_websocket_path_prefers_allowed_page_target() {
        let server = spawn_mock_cdp(MockConfig {
            cookies: Vec::new(),
            page_url: Some("https://hongguoduanju.com/".into()),
            close_immediately: false,
            multiple_targets: true,
        });
        let path = fetch_page_websocket_path(server.port()).unwrap();
        assert_eq!(path, "/devtools/page/TEST");
    }

    #[test]
    fn capture_loop_captures_sessionid_and_sessionid_ss_and_closes_connection() {
        let server = spawn_mock_cdp(MockConfig {
            cookies: vec![
                json!({"name": "sessionid", "value": "abc", "domain": ".hongguoduanju.com", "path": "/"}),
                json!({"name": "sessionid_ss", "value": "def", "domain": "hongguoduanju.com", "path": "/"}),
                json!({"name": "other", "value": "track", "domain": ".hongguoduanju.com", "path": "/"}),
                json!({"name": "ignored", "value": "x", "domain": "douyin.com", "path": "/"}),
            ],
            page_url: Some("https://hongguoduanju.com/".into()),
            close_immediately: false,
            multiple_targets: false,
        });
        let (_tx, rx) = mpsc::channel();
        let stop = AtomicBool::new(false);
        let outcome = run_mock_capture(
            &server,
            &test_options(2_000, 20),
            Instant::now() + Duration::from_secs(2),
            &stop,
            &rx,
            || true,
        )
        .unwrap();
        assert!(matches!(
            outcome,
            CaptureOutcome::Captured(ref header)
                if header == "sessionid=abc; sessionid_ss=def; other=track"
        ));
        assert!(
            server.wait_disconnect(Duration::from_secs(1)),
            "capture must close the DevTools connection"
        );
    }

    #[test]
    fn capture_loop_captures_sessionid_ss_only() {
        let server = spawn_mock_cdp(MockConfig {
            cookies: vec![
                json!({"name": "sessionid_ss", "value": "only", "domain": ".hongguoduanju.com", "path": "/"}),
            ],
            page_url: None,
            close_immediately: false,
            multiple_targets: false,
        });
        let (_tx, rx) = mpsc::channel();
        let stop = AtomicBool::new(false);
        let outcome = run_mock_capture(
            &server,
            &test_options(2_000, 20),
            Instant::now() + Duration::from_secs(2),
            &stop,
            &rx,
            || true,
        )
        .unwrap();
        assert_eq!(
            outcome,
            CaptureOutcome::Captured("sessionid_ss=only".into())
        );
    }

    #[test]
    fn capture_loop_times_out_without_session_cookie() {
        let server = spawn_mock_cdp(MockConfig {
            cookies: vec![
                json!({"name": "foo", "value": "bar", "domain": ".hongguoduanju.com", "path": "/"}),
                json!({"name": "sessionid", "value": "", "domain": ".hongguoduanju.com", "path": "/"}),
            ],
            page_url: Some("https://hongguoduanju.com/".into()),
            close_immediately: false,
            multiple_targets: false,
        });
        let (_tx, rx) = mpsc::channel();
        let stop = AtomicBool::new(false);
        let started = Instant::now();
        let outcome = run_mock_capture(
            &server,
            &test_options(250, 20),
            started + Duration::from_millis(250),
            &stop,
            &rx,
            || true,
        )
        .unwrap();
        assert_eq!(outcome, CaptureOutcome::Timeout);
        assert!(started.elapsed() >= Duration::from_millis(220));
    }

    #[test]
    fn capture_loop_reports_closed_on_manual_close_and_browser_exit() {
        let server = spawn_mock_cdp(MockConfig {
            cookies: Vec::new(),
            page_url: None,
            close_immediately: true,
            multiple_targets: false,
        });
        let (_tx, rx) = mpsc::channel();
        let stop = AtomicBool::new(false);
        let outcome = run_mock_capture(
            &server,
            &test_options(2_000, 20),
            Instant::now() + Duration::from_secs(2),
            &stop,
            &rx,
            || true,
        )
        .unwrap();
        assert_eq!(outcome, CaptureOutcome::Closed);

        let server2 = spawn_mock_cdp(MockConfig {
            cookies: vec![
                json!({"name": "sessionid", "value": "abc", "domain": ".hongguoduanju.com", "path": "/"}),
            ],
            page_url: None,
            close_immediately: false,
            multiple_targets: false,
        });
        let (_tx2, rx2) = mpsc::channel();
        let outcome = run_mock_capture(
            &server2,
            &test_options(2_000, 20),
            Instant::now() + Duration::from_secs(2),
            &AtomicBool::new(false),
            &rx2,
            || false,
        )
        .unwrap();
        assert_eq!(outcome, CaptureOutcome::Closed);
    }

    #[test]
    fn capture_loop_cancels_on_stop_flag_and_shutdown_command() {
        let server = spawn_mock_cdp(MockConfig {
            cookies: vec![
                json!({"name": "foo", "value": "bar", "domain": ".hongguoduanju.com", "path": "/"}),
            ],
            page_url: Some("https://hongguoduanju.com/".into()),
            close_immediately: false,
            multiple_targets: false,
        });
        let (_tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_for = stop.clone();
        let trigger = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            stop_for.store(true, Ordering::SeqCst);
        });
        let outcome = run_mock_capture(
            &server,
            &test_options(2_000, 20),
            Instant::now() + Duration::from_secs(2),
            &stop,
            &rx,
            || true,
        )
        .unwrap();
        trigger.join().unwrap();
        assert_eq!(outcome, CaptureOutcome::Cancelled);

        let server2 = spawn_mock_cdp(MockConfig {
            cookies: vec![
                json!({"name": "foo", "value": "bar", "domain": ".hongguoduanju.com", "path": "/"}),
            ],
            page_url: Some("https://hongguoduanju.com/".into()),
            close_immediately: false,
            multiple_targets: false,
        });
        let (tx, rx2) = mpsc::channel();
        let trigger = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            let _ = tx.send(WorkerCommand::Shutdown);
        });
        let outcome = run_mock_capture(
            &server2,
            &test_options(2_000, 20),
            Instant::now() + Duration::from_secs(2),
            &AtomicBool::new(false),
            &rx2,
            || true,
        )
        .unwrap();
        trigger.join().unwrap();
        assert_eq!(outcome, CaptureOutcome::Cancelled);
    }

    #[test]
    fn capture_loop_skips_cookies_on_disallowed_page_url() {
        let server = spawn_mock_cdp(MockConfig {
            cookies: vec![
                json!({"name": "sessionid", "value": "abc", "domain": ".hongguoduanju.com", "path": "/"}),
            ],
            page_url: Some("https://evil.example/".into()),
            close_immediately: false,
            multiple_targets: false,
        });
        let (_tx, rx) = mpsc::channel();
        let stop = AtomicBool::new(false);
        let outcome = run_mock_capture(
            &server,
            &test_options(220, 20),
            Instant::now() + Duration::from_millis(220),
            &stop,
            &rx,
            || true,
        )
        .unwrap();
        assert_eq!(outcome, CaptureOutcome::Timeout);
    }

    #[cfg(unix)]
    #[test]
    fn worker_captures_cookies_kills_mock_browser_and_removes_profile() {
        use std::os::unix::fs::PermissionsExt;

        let server = spawn_mock_cdp(MockConfig {
            cookies: vec![
                json!({"name": "sessionid", "value": "worker-cookie", "domain": ".hongguoduanju.com", "path": "/"}),
            ],
            page_url: Some("https://hongguoduanju.com/".into()),
            close_immediately: false,
            multiple_targets: false,
        });
        let script_dir = TempProfileDir::new().unwrap();
        let script_path = script_dir.path().join("fake-browser");
        let pid_file = script_dir.path().join("fake-browser.pid");
        let script = format!(
            "#!/bin/sh\nfor arg in \"$@\"; do\n  case \"$arg\" in --user-data-dir=*) profile=\"${{arg#--user-data-dir=}}\";; esac\ndone\necho $$ > '{}'\nprintf '%s\\n/devtools/browser/mock\\n' '{}' > \"$profile/DevToolsActivePort\"\nexec sleep 30\n",
            pid_file.display(),
            server.port()
        );
        std::fs::write(&script_path, script).unwrap();
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();

        let shared = Arc::new(WebLoginShared {
            state: Mutex::new(WebLoginState { active: None }),
            events: Mutex::new(VecDeque::new()),
            callback: Mutex::new(None),
            generation: AtomicU64::new(0),
        });
        let profile = TempProfileDir::new().unwrap();
        let profile_path = profile.path().to_path_buf();
        let (_tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        run_worker(
            shared.clone(),
            1,
            script_path.clone(),
            profile,
            test_options(3_000, 20),
            stop,
            rx,
        );

        assert!(!profile_path.exists(), "temporary profile must be removed");
        let events: Vec<WebLoginEvent> =
            std::iter::from_fn(|| shared.events.lock().unwrap().pop_front()).collect();
        assert_eq!(
            events,
            vec![WebLoginEvent::CookiesCaptured(
                "sessionid=worker-cookie".into()
            )]
        );
        assert!(server.wait_disconnect(Duration::from_secs(1)));
        // The fake browser script exec'd `sleep`, which must have been killed
        // and reaped.
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let alive = unsafe { libc::kill(pid, 0) } == 0;
        assert!(!alive, "fake browser process {pid} must be killed");
    }

    #[cfg(unix)]
    #[test]
    fn worker_timeout_emits_error_and_cleans_profile() {
        use std::os::unix::fs::PermissionsExt;

        let script_dir = TempProfileDir::new().unwrap();
        let script_path = script_dir.path().join("silent-browser");
        std::fs::write(&script_path, "#!/bin/sh\nexec sleep 30\n").unwrap();
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let shared = Arc::new(WebLoginShared {
            state: Mutex::new(WebLoginState { active: None }),
            events: Mutex::new(VecDeque::new()),
            callback: Mutex::new(None),
            generation: AtomicU64::new(0),
        });
        let profile = TempProfileDir::new().unwrap();
        let profile_path = profile.path().to_path_buf();
        let (_tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        run_worker(
            shared.clone(),
            1,
            script_path,
            profile,
            test_options(250, 20),
            stop,
            rx,
        );
        assert!(!profile_path.exists());
        let events: Vec<WebLoginEvent> =
            std::iter::from_fn(|| shared.events.lock().unwrap().pop_front()).collect();
        match events.as_slice() {
            [WebLoginEvent::Error(message)] => assert!(message.contains("超时")),
            other => panic!("unexpected events: {other:?}"),
        }
    }

    #[test]
    fn session_lifecycle_is_single_instance_noop_without_active_window() {
        let session = WebLoginSession::new();
        assert!(!session.is_open());
        assert_eq!(session.try_recv_event(), None);
        session.close();
        assert_eq!(session.try_recv_event(), None);
        let bad = WebLoginSession::new();
        let options = WebLoginOptions {
            timeout: Duration::ZERO,
            ..WebLoginOptions::default()
        };
        assert!(bad.open_with_options(options).is_err());
    }
}
