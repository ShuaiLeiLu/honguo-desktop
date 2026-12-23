//! Windows portable updater compatible with
//! `src/native/win-portable-updater.js`.

use super::{
    available_release, is_allowed_download_url, parse_json_or_string, sha256_file,
    UpdateCancellationToken, UpdateDownloadProgress, UpdateHttpClient, UpdateHttpError,
    UpdateHttpRequest, UpdateHttpResponse, WaitSlot, RELEASE_LATEST_API, RELEASE_TAG_API_BASE,
    UPDATES_DISABLED, UPDATE_CANCELLED,
};
use crate::system::{CommandRunner, SpawnedProcess};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

pub const WIN_DOWNLOAD_ERROR: &str = "便携版更新下载或校验失败，请检查网络或目录写入权限后重试。";
pub const WIN_INSTALL_ERROR: &str =
    "无法启动便携版替换脚本，当前版本仍可使用，请重试或前往发布页手动更新。";
pub const WIN_DOWNLOAD_USER_AGENT: &str = "Hongguo-Drama-Portable-Updater";

fn normalize_windows_path(raw: &str) -> String {
    let converted = raw.replace('/', "\\");
    let (prefix, rest): (String, String) = if converted.len() >= 3
        && converted.as_bytes()[1] == b':'
        && converted.as_bytes()[2] == b'\\'
    {
        (converted[..3].to_string(), converted[3..].to_string())
    } else if let Some(unc) = converted.strip_prefix("\\\\") {
        let mut parts = unc.split('\\');
        let server = parts.next().unwrap_or("");
        let share = parts.next().unwrap_or("");
        if !server.is_empty() && !share.is_empty() {
            let remainder = parts.collect::<Vec<_>>().join("\\");
            (format!("\\\\{server}\\{share}"), remainder)
        } else {
            ("\\\\".to_string(), unc.to_string())
        }
    } else if let Some(rooted) = converted.strip_prefix('\\') {
        ("\\".to_string(), rooted.to_string())
    } else {
        let cwd = std::env::current_dir()
            .map(|path| path.to_string_lossy().replace('/', "\\"))
            .unwrap_or_else(|_| "\\".to_string());
        let combined = if cwd.ends_with('\\') {
            format!("{}{}", cwd, converted)
        } else {
            format!("{}\\{}", cwd, converted)
        };
        return normalize_windows_path(&combined);
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split('\\') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    if prefix == "\\" {
        format!("\\{}", parts.join("\\"))
    } else if prefix == "\\\\" {
        format!("\\\\{}", parts.join("\\"))
    } else if prefix.starts_with("\\\\") {
        if parts.is_empty() {
            prefix
        } else {
            format!("{prefix}\\{}", parts.join("\\"))
        }
    } else {
        format!("{prefix}{}", parts.join("\\"))
    }
}

fn normalize_posix_test_path(raw: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in raw.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    format!("/{}", parts.join("/"))
}

/// Only accepts win32 `.exe` paths. On a non-Windows host a POSIX absolute
/// path is normalized as POSIX so the updater remains testable offline; real
/// Windows runs use `path.win32.resolve`-equivalent behavior.
pub fn resolve_portable_exe_path(platform: &str, env: &HashMap<String, String>) -> String {
    if platform != "win32" {
        return String::new();
    }
    let raw = env
        .get("PORTABLE_EXECUTABLE_FILE")
        .map(|value| value.trim())
        .unwrap_or("");
    if raw.is_empty() || raw.contains('\0') || !raw.to_lowercase().ends_with(".exe") {
        return String::new();
    }
    if !cfg!(windows) && raw.starts_with('/') && !raw.starts_with("//") && !raw.contains('\\') {
        return normalize_posix_test_path(raw);
    }
    normalize_windows_path(raw)
}

fn checksum_name_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^(?:SHA256SUMS|WINDOWS-SHA256SUMS)\.txt$").unwrap())
}

fn sha_line_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^([a-f0-9]{64})\s+\*?(.+)$").unwrap())
}

#[derive(Debug, Clone)]
pub struct PortableAssets {
    pub exe_asset: Option<Value>,
    pub checksum_asset: Option<Value>,
}

fn asset_name(asset: &Value) -> String {
    asset
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn asset_url(asset: &Value) -> String {
    asset
        .get("browser_download_url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

pub fn select_portable_asset(assets: &Value) -> PortableAssets {
    let Some(items) = assets.as_array() else {
        return PortableAssets {
            exe_asset: None,
            checksum_asset: None,
        };
    };
    let exe_candidates: Vec<&Value> = items
        .iter()
        .filter(|asset| {
            let name = asset_name(asset);
            if !name.to_lowercase().ends_with(".exe") {
                return false;
            }
            let lower = name.to_lowercase();
            if lower.contains("setup") || lower.contains("installer") || lower.contains("blockmap")
            {
                return false;
            }
            is_allowed_download_url(&asset_url(asset))
        })
        .collect();
    let exe_asset = exe_candidates
        .iter()
        .find(|asset| {
            let lower = asset_name(asset).to_lowercase();
            lower.contains("便携版") || lower.contains("portable")
        })
        .or_else(|| {
            exe_candidates
                .iter()
                .find(|asset| asset_name(asset).to_lowercase().ends_with("-win-x64.exe"))
        })
        .map(|asset| (*asset).clone());
    let checksum_asset = items
        .iter()
        .find(|asset| {
            checksum_name_regex().is_match(&asset_name(asset))
                && is_allowed_download_url(&asset_url(asset))
        })
        .cloned();
    PortableAssets {
        exe_asset,
        checksum_asset,
    }
}

fn base_name_for_match(value: &str) -> String {
    let normalized = value.trim().replace('\\', "/");
    normalized.rsplit('/').next().unwrap_or("").to_lowercase()
}

pub fn parse_sha256_for_asset(text: &str, asset_name: &str) -> String {
    let target = base_name_for_match(asset_name);
    if target.is_empty() {
        return String::new();
    }
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(captures) = sha_line_regex().captures(line) else {
            continue;
        };
        let digest = captures.get(1).map(|m| m.as_str()).unwrap_or("");
        let name = captures.get(2).map(|m| m.as_str()).unwrap_or("");
        if base_name_for_match(name) == target {
            return digest.to_lowercase();
        }
    }
    String::new()
}

pub fn has_pe_header(file_path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = fs::File::open(file_path) else {
        return false;
    };
    let mut header = [0u8; 2];
    file.read_exact(&mut header).is_ok() && header[0] == b'M' && header[1] == b'Z'
}

pub fn build_windows_replace_script() -> String {
    [
        "$ErrorActionPreference = 'Stop'",
        "$oldPid = [int]$env:HG_OLD_PID",
        "$target = $env:HG_TARGET_EXE",
        "$staged = $env:HG_STAGED_EXE",
        "$backup = $env:HG_BACKUP_EXE",
        "$relaunch = $env:HG_RELAUNCH",
        "$scriptSelf = $MyInvocation.MyCommand.Path",
        "$targetDir = Split-Path -Parent $target",
        "try {",
        "  for ($i = 0; $i -lt 150; $i++) {",
        "    if (-not (Get-Process -Id $oldPid -ErrorAction SilentlyContinue)) { break }",
        "    Start-Sleep -Milliseconds 200",
        "  }",
        "  if (Get-Process -Id $oldPid -ErrorAction SilentlyContinue) { exit 1 }",
        "  if (-not (Test-Path -LiteralPath $staged)) { exit 1 }",
        "  if (Test-Path -LiteralPath $backup) { Remove-Item -LiteralPath $backup -Force -ErrorAction SilentlyContinue }",
        "  $movedOriginal = $false",
        "  try {",
        "    if (Test-Path -LiteralPath $target) {",
        "      $backupOk = $false",
        "      for ($r = 0; $r -lt 40; $r++) {",
        "        try {",
        "          Move-Item -LiteralPath $target -Destination $backup -Force",
        "          $backupOk = $true",
        "          break",
        "        } catch {",
        "          Start-Sleep -Milliseconds 250",
        "        }",
        "      }",
        "      if (-not $backupOk) { throw \"Failed to move original portable exe\" }",
        "      $movedOriginal = $true",
        "    }",
        "    $replaceOk = $false",
        "    for ($r = 0; $r -lt 12; $r++) {",
        "      try {",
        "        Move-Item -LiteralPath $staged -Destination $target -Force",
        "        $replaceOk = $true",
        "        break",
        "      } catch {",
        "        Start-Sleep -Milliseconds 250",
        "      }",
        "    }",
        "    if (-not $replaceOk) { throw \"Failed to place new portable exe\" }",
        "  } catch {",
        "    if ($movedOriginal -and (Test-Path -LiteralPath $backup) -and -not (Test-Path -LiteralPath $target)) {",
        "      try { Move-Item -LiteralPath $backup -Destination $target -Force } catch {}",
        "    }",
        "    exit 1",
        "  }",
        "  if (Test-Path -LiteralPath $backup) {",
        "    for ($r = 0; $r -lt 8; $r++) {",
        "      try {",
        "        Remove-Item -LiteralPath $backup -Force -ErrorAction Stop",
        "        break",
        "      } catch {",
        "        Start-Sleep -Milliseconds 200",
        "      }",
        "    }",
        "  }",
        "  if ($relaunch -eq '1') {",
        "    Remove-Item Env:PORTABLE_EXECUTABLE_FILE -ErrorAction SilentlyContinue",
        "    Remove-Item Env:PORTABLE_EXECUTABLE_DIR -ErrorAction SilentlyContinue",
        "    Remove-Item Env:PORTABLE_EXECUTABLE_APP_FILENAME -ErrorAction SilentlyContinue",
        "    Remove-Item Env:ELECTRON_RUN_AS_NODE -ErrorAction SilentlyContinue",
        "    Start-Sleep -Milliseconds 300",
        "    try {",
        "      Start-Process -FilePath $target -WorkingDirectory $targetDir",
        "    } catch {",
        "      try { Start-Process -FilePath \"cmd.exe\" -ArgumentList @(\"/c\", \"start\", \"\", \"/D\", $targetDir, $target) -WindowStyle Hidden } catch {}",
        "    }",
        "  }",
        "} finally {",
        "  if ($scriptSelf -and (Test-Path -LiteralPath $scriptSelf)) {",
        "    Remove-Item -LiteralPath $scriptSelf -Force -ErrorAction SilentlyContinue",
        "  }",
        "}",
        "",
    ]
    .join("\r\n")
}

/// Map portable update failures to user-facing messages distinguishing
/// permission, timeout, network/proxy and generic download/verification errors.
pub fn classify_portable_error(error: &str) -> String {
    let upper = error.to_uppercase();
    let lower = error.to_lowercase();
    let has_code = |codes: &[&str]| codes.iter().any(|code| upper.contains(code));
    if has_code(&["EACCES", "EPERM", "EROFS"])
        || lower.contains("permission denied")
        || lower.contains("read-only file system")
    {
        return "便携版所在目录没有写入权限，请移动到可写目录后重试，或前往发布页手动更新。"
            .to_string();
    }
    if has_code(&[
        "ECONNABORTED",
        "ETIMEDOUT",
        "UND_ERR_CONNECT_TIMEOUT",
        "UND_ERR_BODY_TIMEOUT",
    ]) || lower.contains("timeout")
        || lower.contains("timed out")
        || lower.contains("err_timed_out")
    {
        return "便携版更新下载超时，请检查网络或代理设置后重试。".to_string();
    }
    if has_code(&[
        "ECONNREFUSED",
        "ENOTFOUND",
        "ECONNRESET",
        "EAI_AGAIN",
        "EHOSTUNREACH",
        "ENETUNREACH",
    ]) || lower.contains("err_proxy")
        || lower.contains("err_connection")
        || lower.contains("err_name_not_resolved")
        || lower.contains("err_tunnel")
        || lower.contains("fetch failed")
        || lower.contains("dns error")
        || lower.contains("connection refused")
        || lower.contains("connection reset")
        || lower.contains("network is unreachable")
    {
        return "便携版更新连接失败，请检查网络或代理设置后重试。".to_string();
    }
    WIN_DOWNLOAD_ERROR.to_string()
}

fn encode_uri_component(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric()
            || matches!(ch, '-' | '_' | '.' | '!' | '~' | '*' | '\'' | '(' | ')')
        {
            out.push(ch);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(unix)]
fn dir_is_writable(path: &Path) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let Ok(bytes) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { libc::access(bytes.as_ptr(), libc::W_OK) == 0 }
}

#[cfg(not(unix))]
fn dir_is_writable(path: &Path) -> bool {
    fs::metadata(path)
        .map(|metadata| metadata.is_dir() && !metadata.permissions().readonly())
        .unwrap_or(false)
}

#[cfg(target_os = "windows")]
struct HiddenChild {
    child: Mutex<std::process::Child>,
}

#[cfg(target_os = "windows")]
impl SpawnedProcess for HiddenChild {
    fn is_running(&self) -> bool {
        let mut child = self.child.lock().unwrap();
        matches!(child.try_wait(), Ok(None))
    }

    fn stop(&self) {
        let mut child = self.child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Spawn the PowerShell helper without flashing a console window on Windows.
#[cfg(target_os = "windows")]
fn spawn_hidden(
    program: &str,
    args: &[String],
    envs: &[(String, String)],
) -> Result<Arc<dyn SpawnedProcess>, String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    let mut command = Command::new(program);
    command.args(args);
    for (key, value) in envs {
        command.env(key, value);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command.creation_flags(CREATE_NO_WINDOW);
    let child = command
        .spawn()
        .map_err(|error| format!("{program}: {error}"))?;
    Ok(Arc::new(HiddenChild {
        child: Mutex::new(child),
    }))
}

struct WinPublicState {
    supported: bool,
    reason: String,
    status: String,
    version: Option<String>,
    percent: u64,
    error: String,
    downloaded: bool,
}

impl Default for WinPublicState {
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

impl WinPublicState {
    fn to_json(&self) -> Value {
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

struct WinActiveOperation {
    op_generation: u64,
    slot: Arc<WaitSlot<Value>>,
}

struct WinShared {
    state: WinPublicState,
    generation: u64,
    operation: Option<WinActiveOperation>,
    cancel_token: Option<Arc<UpdateCancellationToken>>,
    staged_file: PathBuf,
    staged_sha256: String,
}

pub struct WinPortableUpdaterOptions {
    pub http: Arc<dyn UpdateHttpClient>,
    pub current_version: String,
    pub is_enabled: Box<dyn Fn() -> bool + Send + Sync>,
    pub install_blocker: Box<dyn Fn() -> String + Send + Sync>,
    pub emit: Box<dyn Fn(&Value) + Send + Sync>,
    pub env: HashMap<String, String>,
    pub pid: u32,
    pub platform: String,
    pub quit_app: Arc<dyn Fn() + Send + Sync>,
    pub runner: Arc<dyn CommandRunner>,
    pub relaunch: bool,
    pub temp_dir: PathBuf,
    pub now_ms: Box<dyn Fn() -> i64 + Send + Sync>,
}

struct WinInner {
    options: WinPortableUpdaterOptions,
    shared: Mutex<WinShared>,
}

#[derive(Clone)]
pub struct WinPortableUpdater {
    inner: Arc<WinInner>,
}

#[derive(Default)]
struct WinDownloadFailure {
    user_message: Option<String>,
    detail: Option<String>,
    cancelled: bool,
}

impl WinDownloadFailure {
    fn user(message: impl Into<String>) -> Self {
        Self {
            user_message: Some(message.into()),
            detail: None,
            cancelled: false,
        }
    }

    fn from_error(error: impl ToString) -> Self {
        Self {
            user_message: None,
            detail: Some(error.to_string()),
            cancelled: false,
        }
    }

    fn cancelled() -> Self {
        Self {
            user_message: None,
            detail: None,
            cancelled: true,
        }
    }
}

impl WinPortableUpdater {
    pub fn new(options: WinPortableUpdaterOptions) -> Self {
        Self {
            inner: Arc::new(WinInner {
                options,
                shared: Mutex::new(WinShared {
                    state: WinPublicState::default(),
                    generation: 0,
                    operation: None,
                    cancel_token: None,
                    staged_file: PathBuf::new(),
                    staged_sha256: String::new(),
                }),
            }),
        }
    }

    pub fn get_state(&self) -> Value {
        self.inner.shared.lock().unwrap().state.to_json()
    }

    pub fn staged_info(&self) -> Value {
        let shared = self.inner.shared.lock().unwrap();
        json!({
            "stagedFile": shared.staged_file.to_string_lossy(),
            "stagedSha256": shared.staged_sha256,
        })
    }

    fn emit_state(&self, state: &Value) {
        (self.inner.options.emit)(state);
    }

    fn set_state_and_emit(&self, patch: impl FnOnce(&mut WinPublicState)) -> Value {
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

    fn cleanup_file(path: &Path) {
        if !path.as_os_str().is_empty() {
            let _ = fs::remove_file(path);
        }
    }

    fn stale_download(&self, request: u64) -> bool {
        request != self.inner.shared.lock().unwrap().generation
            || !(self.inner.options.is_enabled)()
    }

    pub fn download(&self, expected_version: &str) -> Value {
        enum Action {
            Wait(Arc<WaitSlot<Value>>, Option<u64>),
            Start {
                request: u64,
                slot: Arc<WaitSlot<Value>>,
                target_exe: String,
                token: Arc<UpdateCancellationToken>,
                old_staged: PathBuf,
            },
        }
        loop {
            if !(self.inner.options.is_enabled)() {
                return self.make_fail(UPDATES_DISABLED);
            }
            let target_exe =
                resolve_portable_exe_path(&self.inner.options.platform, &self.inner.options.env);
            let action = {
                let mut shared = self.inner.shared.lock().unwrap();
                if shared.state.status == "installing" {
                    drop(shared);
                    return self.make_fail("正在安装更新。");
                }
                if target_exe.is_empty() {
                    drop(shared);
                    return self.make_fail("未检测到便携版启动路径，请前往发布页手动更新。");
                }
                if let Some(operation) = &shared.operation {
                    if operation.op_generation == shared.generation {
                        Action::Wait(operation.slot.clone(), None)
                    } else {
                        Action::Wait(operation.slot.clone(), Some(shared.generation))
                    }
                } else if shared.state.downloaded
                    && shared.state.version.as_deref() == Some(expected_version)
                    && !shared.staged_file.as_os_str().is_empty()
                    && shared.staged_file.exists()
                {
                    drop(shared);
                    return self.make_success();
                } else {
                    let request = shared.generation + 1;
                    shared.generation = request;
                    let old_staged = std::mem::take(&mut shared.staged_file);
                    shared.staged_sha256.clear();
                    shared.state.status = "checking".to_string();
                    shared.state.version = Some(expected_version.to_string());
                    shared.state.percent = 0;
                    shared.state.error.clear();
                    shared.state.downloaded = false;
                    let slot = Arc::new(WaitSlot::new());
                    shared.operation = Some(WinActiveOperation {
                        op_generation: request,
                        slot: slot.clone(),
                    });
                    let token = Arc::new(UpdateCancellationToken::new());
                    shared.cancel_token = Some(token.clone());
                    Action::Start {
                        request,
                        slot,
                        target_exe,
                        token,
                        old_staged,
                    }
                }
            };
            match action {
                Action::Wait(slot, queued_generation) => {
                    let previous = slot.wait();
                    if let Some(queued) = queued_generation {
                        let current = self.inner.shared.lock().unwrap().generation;
                        if current != queued {
                            return self.make_fail(UPDATE_CANCELLED);
                        }
                        continue;
                    }
                    return previous;
                }
                Action::Start {
                    request,
                    slot,
                    target_exe,
                    token,
                    old_staged,
                } => {
                    Self::cleanup_file(&old_staged);
                    let checking = self.get_state();
                    self.emit_state(&checking);
                    let this = self.clone();
                    let slot_clone = slot.clone();
                    let expected = expected_version.to_string();
                    let spawn_target = target_exe.clone();
                    let spawn_token = token.clone();
                    let spawned = std::thread::Builder::new()
                        .name("hg-win-portable-download".to_string())
                        .spawn(move || {
                            let result =
                                this.run_download(&expected, request, &spawn_target, spawn_token);
                            this.complete_operation(request, &slot_clone, result);
                        });
                    if spawned.is_err() {
                        let result =
                            self.run_download(expected_version, request, &target_exe, token);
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
            shared.cancel_token = None;
        }
        slot.set(result);
    }

    pub fn cancel(&self) -> Value {
        let (token, staged) = {
            let mut shared = self.inner.shared.lock().unwrap();
            shared.generation += 1;
            let token = shared.cancel_token.take();
            let staged = std::mem::take(&mut shared.staged_file);
            shared.staged_sha256.clear();
            shared.state.status = "idle".to_string();
            shared.state.version = None;
            shared.state.percent = 0;
            shared.state.error.clear();
            shared.state.downloaded = false;
            (token, staged)
        };
        if let Some(token) = token {
            token.cancel();
        }
        Self::cleanup_file(&staged);
        let state = self.get_state();
        self.emit_state(&state);
        json!({"success": true, "state": state})
    }

    fn run_download(
        &self,
        expected_version: &str,
        request: u64,
        target_exe: &str,
        token: Arc<UpdateCancellationToken>,
    ) -> Value {
        let mut part_path: Option<PathBuf> = None;
        let outcome = (|| -> Result<(), WinDownloadFailure> {
            let stripped = expected_version
                .strip_prefix('v')
                .or_else(|| expected_version.strip_prefix('V'))
                .unwrap_or(expected_version);
            let tag = format!("v{stripped}");
            let mut release_request = UpdateHttpRequest::get(&format!(
                "{RELEASE_TAG_API_BASE}/{}",
                encode_uri_component(&tag)
            ));
            release_request.timeout_ms = 15_000;
            release_request.max_redirects = 5;
            release_request.max_bytes = 4 * 1024 * 1024;
            release_request.headers.insert(
                "Accept".to_string(),
                "application/vnd.github+json".to_string(),
            );
            release_request.headers.insert(
                "User-Agent".to_string(),
                WIN_DOWNLOAD_USER_AGENT.to_string(),
            );
            let mut response = self
                .inner
                .options
                .http
                .get(&release_request)
                .map_err(WinDownloadFailure::from_error)?;
            if response.status == 404 {
                let mut latest = UpdateHttpRequest::get(RELEASE_LATEST_API);
                latest.timeout_ms = 15_000;
                latest.max_redirects = 5;
                latest.max_bytes = 4 * 1024 * 1024;
                latest.headers = release_request.headers.clone();
                response = self
                    .inner
                    .options
                    .http
                    .get(&latest)
                    .map_err(WinDownloadFailure::from_error)?;
            }
            if !(200..300).contains(&response.status) {
                return Err(WinDownloadFailure::default());
            }
            let data = parse_json_or_string(&response.body);
            if self.stale_download(request) {
                return Err(WinDownloadFailure::cancelled());
            }
            let release = available_release(Some(&data), &self.inner.options.current_version);
            if release
                .as_ref()
                .map(|release| release.version == expected_version)
                .unwrap_or(false)
                == false
            {
                return Err(WinDownloadFailure::user("新版信息已变化，请重新检查更新。"));
            }
            let assets = data.get("assets").cloned().unwrap_or(Value::Null);
            let selected = select_portable_asset(&assets);
            let (Some(exe_asset), Some(checksum_asset)) =
                (selected.exe_asset, selected.checksum_asset)
            else {
                return Err(WinDownloadFailure::user(
                    "发布页未找到对应的 Windows 便携版或校验文件，请前往发布页手动下载。",
                ));
            };
            let exe_name = asset_name(&exe_asset);
            let exe_url = asset_url(&exe_asset);
            let checksum_url = asset_url(&checksum_asset);
            let asset_size = exe_asset.get("size").and_then(Value::as_u64).unwrap_or(0);
            let mut checksum_request = UpdateHttpRequest::get(&checksum_url);
            checksum_request.timeout_ms = 15_000;
            checksum_request.max_redirects = 5;
            checksum_request.max_bytes = 2 * 1024 * 1024;
            checksum_request.headers.insert(
                "User-Agent".to_string(),
                WIN_DOWNLOAD_USER_AGENT.to_string(),
            );
            let checksum_response = self
                .inner
                .options
                .http
                .get(&checksum_request)
                .map_err(WinDownloadFailure::from_error)?;
            if !(200..300).contains(&checksum_response.status) {
                return Err(WinDownloadFailure::default());
            }
            if self.stale_download(request) {
                return Err(WinDownloadFailure::cancelled());
            }
            let checksum_text = checksum_response.text();
            let expected_hash = parse_sha256_for_asset(&checksum_text, &exe_name);
            if expected_hash.is_empty() {
                return Err(WinDownloadFailure::user(
                    "未在校验清单中找到便携版摘要，已取消下载。",
                ));
            }
            let target_dir = Path::new(target_exe)
                .parent()
                .map(|path| path.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("."));
            if !dir_is_writable(&target_dir) {
                return Err(WinDownloadFailure::user(
                    "便携版所在目录没有写入权限，请移动到可写目录后重试，或前往发布页手动更新。",
                ));
            }
            let part = target_dir.join(format!(
                ".hongguo-update-{}-{}.part",
                self.inner.options.pid, request
            ));
            let ready = target_dir.join(format!(
                ".hongguo-update-{}-{}.new.exe",
                self.inner.options.pid, request
            ));
            Self::cleanup_file(&part);
            Self::cleanup_file(&ready);
            part_path = Some(part.clone());
            self.set_state_and_emit(|state| {
                state.status = "downloading".to_string();
                state.percent = 0;
            });
            let mut download_request = UpdateHttpRequest::get(&exe_url);
            download_request.timeout_ms = 60_000;
            download_request.max_redirects = 5;
            download_request.max_bytes = 0;
            download_request.headers.insert(
                "User-Agent".to_string(),
                WIN_DOWNLOAD_USER_AGENT.to_string(),
            );
            let this = self.clone();
            let progress = move |progress: UpdateDownloadProgress| {
                let total = progress
                    .total
                    .filter(|total| *total > 0)
                    .unwrap_or(asset_size);
                if total == 0 || request != this.inner.shared.lock().unwrap().generation {
                    return;
                }
                if !(this.inner.options.is_enabled)() {
                    return;
                }
                let percent = ((progress.received.saturating_mul(100)) / total).min(99) as u64;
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
            let cancel_token = token.clone();
            let cancel = move || cancel_token.is_cancelled();
            match self
                .inner
                .options
                .http
                .download(&download_request, &part, &progress, &cancel)
            {
                Ok(_) => {}
                Err(error) => {
                    if error.cancelled || token.is_cancelled() {
                        return Err(WinDownloadFailure::cancelled());
                    }
                    return Err(WinDownloadFailure::from_error(error.message));
                }
            }
            if self.stale_download(request) {
                return Err(WinDownloadFailure::cancelled());
            }
            let actual_hash = sha256_file(&part).map_err(WinDownloadFailure::from_error)?;
            if actual_hash != expected_hash || !has_pe_header(&part) {
                return Err(WinDownloadFailure::user(
                    "便携版更新包校验失败，已自动清理，请重试。",
                ));
            }
            fs::rename(&part, &ready).map_err(WinDownloadFailure::from_error)?;
            part_path = None;
            {
                let mut shared = self.inner.shared.lock().unwrap();
                shared.staged_file = ready;
                shared.staged_sha256 = actual_hash;
            }
            Ok(())
        })();

        match outcome {
            Ok(()) => {
                self.set_state_and_emit(|state| {
                    state.status = "downloaded".to_string();
                    state.percent = 100;
                    state.error.clear();
                    state.downloaded = true;
                });
                self.make_success()
            }
            Err(failure) => {
                if let Some(part) = part_path.take() {
                    Self::cleanup_file(&part);
                }
                if self.stale_download(request) || failure.cancelled {
                    return self.make_fail(UPDATE_CANCELLED);
                }
                let message = failure.user_message.unwrap_or_else(|| {
                    failure
                        .detail
                        .as_deref()
                        .map(classify_portable_error)
                        .unwrap_or_else(|| WIN_DOWNLOAD_ERROR.to_string())
                });
                self.set_state_and_emit(|state| {
                    state.status = "error".to_string();
                    state.error = message.clone();
                });
                self.make_fail(&message)
            }
        }
    }

    pub fn install(&self) -> Value {
        if !(self.inner.options.is_enabled)() {
            return self.make_fail("请先完成更新下载。");
        }
        let (downloaded, status) = {
            let shared = self.inner.shared.lock().unwrap();
            (shared.state.downloaded, shared.state.status.clone())
        };
        if !downloaded || !matches!(status.as_str(), "downloaded" | "error") {
            return self.make_fail("请先完成更新下载。");
        }
        let blocker = (self.inner.options.install_blocker)();
        if !blocker.is_empty() {
            return self.make_fail(&blocker);
        }
        let target_exe =
            resolve_portable_exe_path(&self.inner.options.platform, &self.inner.options.env);
        let staged_file = self.inner.shared.lock().unwrap().staged_file.clone();
        if target_exe.is_empty()
            || staged_file.as_os_str().is_empty()
            || !staged_file.exists()
            || !has_pe_header(&staged_file)
        {
            return self.make_fail("更新文件已失效，请重新下载。");
        }
        let state = self.set_state_and_emit(|state| {
            state.status = "installing".to_string();
            state.error.clear();
        });
        let backup_exe = format!("{}.old-{}.exe", target_exe, self.inner.options.pid);
        let script_path = self.inner.options.temp_dir.join(format!(
            "hongguo-portable-replace-{}-{}.ps1",
            self.inner.options.pid,
            (self.inner.options.now_ms)()
        ));
        let write_result = fs::write(
            &script_path,
            format!("\u{feff}{}", build_windows_replace_script()),
        );
        if write_result.is_ok() {
            let args = vec![
                "-NoProfile".to_string(),
                "-NonInteractive".to_string(),
                "-ExecutionPolicy".to_string(),
                "Bypass".to_string(),
                "-WindowStyle".to_string(),
                "Hidden".to_string(),
                "-File".to_string(),
                script_path.to_string_lossy().to_string(),
            ];
            let mut envs: Vec<(String, String)> = self
                .inner
                .options
                .env
                .iter()
                .filter(|(key, _)| !key.starts_with("HG_"))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            envs.sort_by(|left, right| left.0.cmp(&right.0));
            envs.push(("HG_OLD_PID".to_string(), self.inner.options.pid.to_string()));
            envs.push(("HG_TARGET_EXE".to_string(), target_exe.clone()));
            envs.push((
                "HG_STAGED_EXE".to_string(),
                staged_file.to_string_lossy().to_string(),
            ));
            envs.push(("HG_BACKUP_EXE".to_string(), backup_exe));
            envs.push((
                "HG_RELAUNCH".to_string(),
                if self.inner.options.relaunch {
                    "1"
                } else {
                    "0"
                }
                .to_string(),
            ));
            #[cfg(target_os = "windows")]
            let spawn_result = spawn_hidden("powershell.exe", &args, &envs);
            #[cfg(not(target_os = "windows"))]
            let spawn_result = self
                .inner
                .options
                .runner
                .spawn("powershell.exe", &args, &envs);
            match spawn_result {
                Ok(_) => {
                    let quit = self.inner.options.quit_app.clone();
                    let _ = std::thread::Builder::new()
                        .name("hg-win-portable-quit".to_string())
                        .spawn(move || quit());
                    return json!({"success": true, "state": state});
                }
                Err(_) => {}
            }
        }
        self.set_state_and_emit(|state| {
            state.status = "error".to_string();
            state.error = WIN_INSTALL_ERROR.to_string();
        });
        self.make_fail(WIN_INSTALL_ERROR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::{CommandOutput, CommandRunner};
    use crate::update::{
        app_update_support, assert_allowed_redirect, is_allowed_download_url, UpdateSupportInput,
    };
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    struct DummyProcess;

    impl SpawnedProcess for DummyProcess {
        fn is_running(&self) -> bool {
            false
        }

        fn stop(&self) {}
    }

    struct FakeRunner {
        spawns: Mutex<Vec<(String, Vec<String>, Vec<(String, String)>)>>,
    }

    impl FakeRunner {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                spawns: Mutex::new(Vec::new()),
            })
        }
    }

    impl CommandRunner for FakeRunner {
        fn run(
            &self,
            _program: &str,
            _args: &[String],
            _envs: &[(String, String)],
            _timeout_ms: Option<u64>,
        ) -> Result<CommandOutput, String> {
            Err("not used".to_string())
        }

        fn run_with_input(
            &self,
            _program: &str,
            _args: &[String],
            _input: &str,
            _timeout_ms: Option<u64>,
        ) -> Result<CommandOutput, String> {
            Err("not used".to_string())
        }

        fn spawn(
            &self,
            program: &str,
            args: &[String],
            envs: &[(String, String)],
        ) -> Result<Arc<dyn SpawnedProcess>, String> {
            self.spawns
                .lock()
                .unwrap()
                .push((program.to_string(), args.to_vec(), envs.to_vec()));
            Ok(Arc::new(DummyProcess))
        }
    }

    enum DownloadBehavior {
        Immediate {
            bytes: Vec<u8>,
            progress_steps: Vec<u64>,
            total: Option<u64>,
            error: Option<UpdateHttpError>,
        },
        Blocking {
            bytes: Vec<u8>,
            started: Arc<(Mutex<bool>, Condvar)>,
            release: Arc<(Mutex<Option<Result<u64, UpdateHttpError>>>, Condvar)>,
        },
    }

    struct FakeHttp {
        get_queue: Mutex<VecDeque<Result<UpdateHttpResponse, UpdateHttpError>>>,
        gets: Mutex<Vec<UpdateHttpRequest>>,
        downloads: Mutex<Vec<UpdateHttpRequest>>,
        download_behavior: Mutex<DownloadBehavior>,
    }

    impl FakeHttp {
        fn new(
            get_queue: Vec<Result<UpdateHttpResponse, UpdateHttpError>>,
            behavior: DownloadBehavior,
        ) -> Arc<Self> {
            Arc::new(Self {
                get_queue: Mutex::new(get_queue.into()),
                gets: Mutex::new(Vec::new()),
                downloads: Mutex::new(Vec::new()),
                download_behavior: Mutex::new(behavior),
            })
        }
    }

    impl UpdateHttpClient for FakeHttp {
        fn get(&self, request: &UpdateHttpRequest) -> Result<UpdateHttpResponse, UpdateHttpError> {
            self.gets.lock().unwrap().push(request.clone());
            let mut queue = self.get_queue.lock().unwrap();
            queue
                .pop_front()
                .unwrap_or_else(|| Err(UpdateHttpError::new("no queued response")))
        }

        fn download(
            &self,
            request: &UpdateHttpRequest,
            destination: &Path,
            progress: &(dyn Fn(UpdateDownloadProgress) + Send + Sync),
            cancel: &(dyn Fn() -> bool + Send + Sync),
        ) -> Result<u64, UpdateHttpError> {
            self.downloads.lock().unwrap().push(request.clone());
            let behavior = std::mem::replace(
                &mut *self.download_behavior.lock().unwrap(),
                DownloadBehavior::Immediate {
                    bytes: Vec::new(),
                    progress_steps: Vec::new(),
                    total: None,
                    error: Some(UpdateHttpError::new("download called twice")),
                },
            );
            match behavior {
                DownloadBehavior::Immediate {
                    bytes,
                    progress_steps,
                    total,
                    error,
                } => {
                    if let Some(error) = error {
                        return Err(error);
                    }
                    fs::write(destination, &bytes)
                        .map_err(|error| UpdateHttpError::new(error.to_string()))?;
                    let total = total.or(Some(bytes.len() as u64));
                    for received in progress_steps {
                        progress(UpdateDownloadProgress {
                            received: received.min(bytes.len() as u64),
                            total,
                        });
                    }
                    progress(UpdateDownloadProgress {
                        received: bytes.len() as u64,
                        total,
                    });
                    Ok(bytes.len() as u64)
                }
                DownloadBehavior::Blocking {
                    bytes,
                    started,
                    release,
                } => {
                    fs::write(destination, &bytes)
                        .map_err(|error| UpdateHttpError::new(error.to_string()))?;
                    {
                        let (lock, cvar) = &*started;
                        *lock.lock().unwrap() = true;
                        cvar.notify_all();
                    }
                    let (lock, cvar) = &*release;
                    let mut guard = lock.lock().unwrap();
                    loop {
                        if cancel() {
                            return Err(UpdateHttpError::cancelled());
                        }
                        if let Some(result) = guard.take() {
                            return result;
                        }
                        let (next, _) = cvar.wait_timeout(guard, Duration::from_millis(5)).unwrap();
                        guard = next;
                    }
                }
            }
        }
    }

    fn response_with_json(value: Value) -> UpdateHttpResponse {
        UpdateHttpResponse {
            status: 200,
            headers: HashMap::new(),
            body: value.to_string().into_bytes(),
        }
    }

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "hg-desktop-win-updater-{}-{}-{}",
            name,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(bytes);
        digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    }

    fn release_json(version: &str, payload_len: usize) -> Value {
        json!({
            "tag_name": version,
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": "hongguo-downloader-10.0.2-win-x64-setup.exe",
                    "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.0.2/setup.exe"
                },
                {
                    "name": "红果短剧-10.0.2-便携版.exe",
                    "size": payload_len,
                    "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.0.2/portable.exe"
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.0.2/SHA256SUMS.txt"
                }
            ]
        })
    }

    fn checksum_response(hash: &str, name: &str) -> UpdateHttpResponse {
        UpdateHttpResponse {
            status: 200,
            headers: HashMap::new(),
            body: format!("{hash}  dist/{name}\n").into_bytes(),
        }
    }

    fn updater_fixture(
        name: &str,
        http: Arc<FakeHttp>,
        target_exe: PathBuf,
        payload_len: usize,
        temp_dir: Option<PathBuf>,
    ) -> (
        WinPortableUpdater,
        Arc<FakeRunner>,
        Arc<AtomicBool>,
        PathBuf,
    ) {
        let root = temp_root(name);
        let temp_dir = temp_dir.unwrap_or_else(|| root.clone());
        let mut env = HashMap::new();
        env.insert(
            "PORTABLE_EXECUTABLE_FILE".to_string(),
            target_exe.to_string_lossy().to_string(),
        );
        let runner = FakeRunner::new();
        let quit = Arc::new(AtomicBool::new(false));
        let quit_clone = quit.clone();
        let updater = WinPortableUpdater::new(WinPortableUpdaterOptions {
            http,
            current_version: "10.0.1".to_string(),
            is_enabled: Box::new(|| true),
            install_blocker: Box::new(String::new),
            emit: Box::new(|_| {}),
            env,
            pid: 43210,
            platform: "win32".to_string(),
            quit_app: Arc::new(move || quit_clone.store(true, Ordering::SeqCst)),
            runner: runner.clone(),
            relaunch: true,
            temp_dir,
            now_ms: Box::new(|| 1_800_000_000_000),
        });
        let _ = payload_len;
        (updater, runner, quit, root)
    }

    #[test]
    fn pure_windows_helpers_match_oracle() {
        let mut env = HashMap::new();
        env.insert(
            "PORTABLE_EXECUTABLE_FILE".to_string(),
            "C:\\Tools\\hongguo.exe".to_string(),
        );
        assert_eq!(resolve_portable_exe_path("darwin", &env), "");
        assert_eq!(
            resolve_portable_exe_path("win32", &env),
            "C:\\Tools\\hongguo.exe"
        );
        let mut zip_env = env.clone();
        zip_env.insert(
            "PORTABLE_EXECUTABLE_FILE".to_string(),
            "C:\\Tools\\hongguo.zip".to_string(),
        );
        assert_eq!(resolve_portable_exe_path("win32", &zip_env), "");

        let assets = json!([
            {"name": "hongguo-downloader-10.0.2-win-x64-setup.exe", "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.0.2/setup.exe"},
            {"name": "红果短剧-10.0.2-便携版.exe", "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.0.2/%E7%BA%A2%E6%9E%9C%E7%9F%AD%E5%89%A7-10.0.2-%E4%BE%BF%E6%90%BA%E7%89%88.exe", "size": 100},
            {"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.0.2/SHA256SUMS.txt"}
        ]);
        let selected = select_portable_asset(&assets);
        assert_eq!(
            asset_name(&selected.exe_asset.unwrap()),
            "红果短剧-10.0.2-便携版.exe"
        );
        assert_eq!(
            asset_name(&selected.checksum_asset.unwrap()),
            "SHA256SUMS.txt"
        );
        let release_assets = json!([
            {"name": "hongguo-downloader-10.0.2-win-x64-setup.exe", "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.0.2/setup.exe"},
            {"name": "hongguo-downloader-10.0.2-win-x64.exe", "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.0.2/hongguo.exe", "size": 100},
            {"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/jackotom/hongguo-drama/releases/download/v10.0.2/SHA256SUMS.txt"}
        ]);
        let picked = select_portable_asset(&release_assets);
        assert_eq!(
            asset_name(&picked.exe_asset.unwrap()),
            "hongguo-downloader-10.0.2-win-x64.exe"
        );
        assert_eq!(
            asset_name(&picked.checksum_asset.unwrap()),
            "SHA256SUMS.txt"
        );

        let digest = "a".repeat(64);
        assert_eq!(
            parse_sha256_for_asset(
                &format!("{digest}  dist/红果短剧-10.0.2-便携版.exe\n"),
                "红果短剧-10.0.2-便携版.exe"
            ),
            digest
        );
        assert_eq!(
            parse_sha256_for_asset(
                &format!("{digest}  C:\\build\\Hongguo.EXE\r\n"),
                "hongguo.exe"
            ),
            digest
        );
        assert_eq!(parse_sha256_for_asset("bad line", "x.exe"), "");
        assert!(assert_allowed_redirect("https:", "objects.githubusercontent.com").is_ok());
        assert!(assert_allowed_redirect("http:", "github.com").is_err());
        assert!(assert_allowed_redirect("https:", "evil.example.com").is_err());
        assert!(is_allowed_download_url("https://github.com/a/b.exe"));
        assert!(!is_allowed_download_url("https://api.github.com/a/b.exe"));
        assert!(!is_allowed_download_url("http://github.com/a/b.exe"));
        let script = build_windows_replace_script();
        assert!(script.contains("Move-Item -LiteralPath $target -Destination $backup -Force"));
        assert!(script.contains("Move-Item -LiteralPath $backup -Destination $target -Force"));
        assert!(script.contains("\r\n"));
        assert!(script.contains("$targetDir = Split-Path -Parent $target"));
        assert!(script.contains("for ($r = 0; $r -lt 40; $r++)"));
        assert!(script.contains("for ($r = 0; $r -lt 12; $r++)"));
        assert!(script.contains("for ($r = 0; $r -lt 8; $r++)"));
        assert!(script.contains("Start-Sleep -Milliseconds 250"));
        assert!(script.contains("Start-Sleep -Milliseconds 200"));
        for name in [
            "PORTABLE_EXECUTABLE_FILE",
            "PORTABLE_EXECUTABLE_DIR",
            "PORTABLE_EXECUTABLE_APP_FILENAME",
            "ELECTRON_RUN_AS_NODE",
        ] {
            assert!(script.contains(&format!(
                "Remove-Item Env:{name} -ErrorAction SilentlyContinue"
            )));
        }
        assert!(script.contains("Start-Sleep -Milliseconds 300"));
        assert!(script.contains("Start-Process -FilePath $target -WorkingDirectory $targetDir"));
        assert!(script.contains("cmd.exe"));
        assert!(script.contains("-WindowStyle Hidden"));

        assert_eq!(
            classify_portable_error("EACCES: permission denied"),
            "便携版所在目录没有写入权限，请移动到可写目录后重试，或前往发布页手动更新。"
        );
        assert_eq!(
            classify_portable_error("EPERM"),
            "便携版所在目录没有写入权限，请移动到可写目录后重试，或前往发布页手动更新。"
        );
        assert_eq!(
            classify_portable_error("ETIMEDOUT: request timed out"),
            "便携版更新下载超时，请检查网络或代理设置后重试。"
        );
        assert_eq!(
            classify_portable_error("request timeout"),
            "便携版更新下载超时，请检查网络或代理设置后重试。"
        );
        assert_eq!(
            classify_portable_error("ECONNREFUSED"),
            "便携版更新连接失败，请检查网络或代理设置后重试。"
        );
        assert_eq!(
            classify_portable_error("net::ERR_PROXY_CONNECTION_FAILED"),
            "便携版更新连接失败，请检查网络或代理设置后重试。"
        );
        assert_eq!(classify_portable_error("HTTP 500"), WIN_DOWNLOAD_ERROR);
        assert_eq!(classify_portable_error(""), WIN_DOWNLOAD_ERROR);

        let root = temp_root("pe");
        let pe = root.join("a.exe");
        let not_pe = root.join("b.exe");
        fs::write(&pe, b"MZold").unwrap();
        fs::write(&not_pe, b"ELF").unwrap();
        assert!(has_pe_header(&pe));
        assert!(!has_pe_header(&not_pe));
        assert!(!has_pe_header(&root.join("missing.exe")));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn app_update_support_handles_preview_portable_and_platforms() {
        let empty_env = HashMap::new();
        let input = UpdateSupportInput {
            platform: "win32",
            is_packaged: true,
            is_preview: false,
            portable_mode: "default",
            portable_dir: "",
            env: &empty_env,
            exec_path: "C:\\Program Files\\Hongguo\\Hongguo.exe",
        };
        let support = app_update_support(&input);
        assert!(support.supported);
        assert_eq!(support.reason, "");

        let mut portable_env = HashMap::new();
        portable_env.insert(
            "PORTABLE_EXECUTABLE_FILE".to_string(),
            "C:\\Tools\\hongguo.exe".to_string(),
        );
        let self_replace = UpdateSupportInput {
            env: &portable_env,
            ..input
        };
        assert!(app_update_support(&self_replace).supported);

        let manual_portable = UpdateSupportInput {
            platform: "win32",
            is_packaged: true,
            is_preview: false,
            portable_mode: "portable",
            portable_dir: "",
            env: &empty_env,
            exec_path: "C:\\Tools\\hongguo.exe",
        };
        let support = app_update_support(&manual_portable);
        assert!(!support.supported);
        assert!(support.reason.contains("便携版需手动更新"));

        let linux = UpdateSupportInput {
            platform: "linux",
            ..input
        };
        let support = app_update_support(&linux);
        assert!(!support.supported);
        assert_eq!(support.reason, "当前系统请前往发布页手动更新。");

        let mac_volume = UpdateSupportInput {
            platform: "darwin",
            is_packaged: true,
            is_preview: false,
            portable_mode: "default",
            portable_dir: "",
            env: &empty_env,
            exec_path: "/Volumes/Hongguo/Hongguo.app/Contents/MacOS/Hongguo",
        };
        let support = app_update_support(&mac_volume);
        assert!(!support.supported);
        assert!(support.reason.contains("应用程序"));
        assert!(support.to_json()["supported"] == false);

        let dev = UpdateSupportInput {
            is_packaged: false,
            ..input
        };
        let support = app_update_support(&dev);
        assert!(!support.supported);
        assert!(support.reason.contains("开发或预览版本"));
    }

    #[test]
    fn downloads_verifies_sha256_pe_and_spawns_replace_script() {
        let payload = b"MZnew-portable-binary-content".to_vec();
        let sha = sha256_hex(&payload);
        let http = FakeHttp::new(
            vec![
                Ok(response_with_json(release_json("v10.0.2", payload.len()))),
                Ok(checksum_response(&sha, "红果短剧-10.0.2-便携版.exe")),
            ],
            DownloadBehavior::Immediate {
                bytes: payload.clone(),
                progress_steps: vec![10, 20],
                total: Some(payload.len() as u64),
                error: None,
            },
        );
        let root = temp_root("flow");
        let target_exe = root.join("hongguo.exe");
        fs::write(&target_exe, b"MZold-binary").unwrap();
        let (updater, runner, quit, _) = updater_fixture(
            "flow-updater",
            http.clone(),
            target_exe.clone(),
            payload.len(),
            Some(root.clone()),
        );
        let dl = updater.download("10.0.2");
        assert_eq!(dl["success"], true);
        assert_eq!(dl["state"]["status"], "downloaded");
        assert_eq!(dl["state"]["percent"], 100);
        let staged = updater.staged_info();
        let staged_file = PathBuf::from(staged["stagedFile"].as_str().unwrap());
        assert!(staged_file.exists());
        assert_eq!(staged["stagedSha256"], sha);
        assert!(staged_file.to_string_lossy().ends_with(".new.exe"));
        let gets = http.gets.lock().unwrap();
        assert_eq!(gets.len(), 2);
        assert_eq!(
            gets[0].url,
            "https://api.github.com/repos/ShuaiLeiLu/honguo-desktop/releases/tags/v10.0.2"
        );
        assert_eq!(gets[0].timeout_ms, 15_000);
        assert_eq!(
            gets[0].headers.get("Accept").unwrap(),
            "application/vnd.github+json"
        );
        assert_eq!(
            gets[0].headers.get("User-Agent").unwrap(),
            WIN_DOWNLOAD_USER_AGENT
        );
        assert!(gets[1].url.ends_with("SHA256SUMS.txt"));
        let downloads = http.downloads.lock().unwrap();
        assert_eq!(downloads.len(), 1);
        assert_eq!(downloads[0].timeout_ms, 60_000);
        assert_eq!(
            downloads[0].headers.get("User-Agent").unwrap(),
            WIN_DOWNLOAD_USER_AGENT
        );
        drop(gets);
        drop(downloads);

        let install = updater.install();
        assert_eq!(install["success"], true);
        assert_eq!(install["state"]["status"], "installing");
        let spawns = runner.spawns.lock().unwrap();
        assert_eq!(spawns.len(), 1);
        let (program, args, envs) = &spawns[0];
        assert_eq!(program, "powershell.exe");
        assert_eq!(args[0], "-NoProfile");
        let script_path = PathBuf::from(args.last().unwrap());
        assert!(script_path.exists());
        let script_text = fs::read_to_string(&script_path).unwrap();
        assert!(script_text.starts_with('\u{feff}'));
        assert!(script_text.contains("Move-Item -LiteralPath $target -Destination $backup -Force"));
        let env_map: HashMap<_, _> = envs.iter().cloned().collect();
        assert_eq!(
            env_map.get("HG_TARGET_EXE").unwrap(),
            &target_exe.to_string_lossy()
        );
        assert_eq!(env_map.get("HG_OLD_PID").unwrap(), "43210");
        assert_eq!(
            env_map.get("HG_STAGED_EXE").unwrap(),
            &staged_file.to_string_lossy()
        );
        assert_eq!(
            env_map.get("HG_BACKUP_EXE").unwrap(),
            &format!("{}.old-43210.exe", target_exe.to_string_lossy())
        );
        assert_eq!(env_map.get("HG_RELAUNCH").unwrap(), "1");
        for _ in 0..200 {
            if quit.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(quit.load(Ordering::SeqCst));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_bad_hash_or_pe_and_falls_back_on_tag_404() {
        let payload = b"MZpayload".to_vec();
        let http = FakeHttp::new(
            vec![
                Ok(response_with_json(release_json("v10.0.2", payload.len()))),
                Ok(checksum_response(
                    &"0".repeat(64),
                    "红果短剧-10.0.2-便携版.exe",
                )),
            ],
            DownloadBehavior::Immediate {
                bytes: payload.clone(),
                progress_steps: Vec::new(),
                total: Some(payload.len() as u64),
                error: None,
            },
        );
        let root = temp_root("bad-hash");
        let target = root.join("hongguo.exe");
        fs::write(&target, b"MZold").unwrap();
        let (updater, runner, quit, _) = updater_fixture(
            "bad-hash-updater",
            http,
            target,
            payload.len(),
            Some(root.clone()),
        );
        let result = updater.download("10.0.2");
        assert_eq!(result["success"], false);
        assert!(result["error"].as_str().unwrap().contains("校验失败"));
        assert_eq!(updater.get_state()["downloaded"], false);
        assert_eq!(updater.install()["success"], false);
        assert!(runner.spawns.lock().unwrap().is_empty());
        assert!(!quit.load(Ordering::SeqCst));
        assert!(updater.staged_info()["stagedFile"]
            .as_str()
            .unwrap()
            .is_empty());
        let _ = fs::remove_dir_all(root);

        // Hash matches but PE header is missing.
        let bad_pe = b"ELFpayload".to_vec();
        let sha = sha256_hex(&bad_pe);
        let http = FakeHttp::new(
            vec![
                Ok(response_with_json(release_json("v10.0.2", bad_pe.len()))),
                Ok(checksum_response(&sha, "红果短剧-10.0.2-便携版.exe")),
            ],
            DownloadBehavior::Immediate {
                bytes: bad_pe.clone(),
                progress_steps: Vec::new(),
                total: None,
                error: None,
            },
        );
        let root = temp_root("bad-pe");
        let target = root.join("hongguo.exe");
        fs::write(&target, b"MZold").unwrap();
        let (updater, runner, _, _) = updater_fixture(
            "bad-pe-updater",
            http,
            target,
            bad_pe.len(),
            Some(root.clone()),
        );
        let result = updater.download("10.0.2");
        assert!(result["error"].as_str().unwrap().contains("校验失败"));
        assert!(runner.spawns.lock().unwrap().is_empty());
        let _ = fs::remove_dir_all(root);

        // Tag 404 falls back to the releases/latest endpoint.
        let payload = b"MZfallback".to_vec();
        let sha = sha256_hex(&payload);
        let http = FakeHttp::new(
            vec![
                Ok(UpdateHttpResponse {
                    status: 404,
                    headers: HashMap::new(),
                    body: b"not found".to_vec(),
                }),
                Ok(response_with_json(release_json("v10.0.2", payload.len()))),
                Ok(checksum_response(&sha, "红果短剧-10.0.2-便携版.exe")),
            ],
            DownloadBehavior::Immediate {
                bytes: payload.clone(),
                progress_steps: Vec::new(),
                total: None,
                error: None,
            },
        );
        let root = temp_root("fallback");
        let target = root.join("hongguo.exe");
        fs::write(&target, b"MZold").unwrap();
        let (updater, _, _, _) = updater_fixture(
            "fallback-updater",
            http.clone(),
            target,
            payload.len(),
            Some(root.clone()),
        );
        let result = updater.download("10.0.2");
        assert_eq!(result["success"], true);
        let gets = http.gets.lock().unwrap();
        assert_eq!(gets.len(), 3);
        assert_eq!(gets[1].url, RELEASE_LATEST_API);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn version_change_missing_assets_and_unwritable_directory_fail_safely() {
        let payload = b"MZx".to_vec();
        let http = FakeHttp::new(
            vec![Ok(response_with_json(release_json(
                "v10.0.3",
                payload.len(),
            )))],
            DownloadBehavior::Immediate {
                bytes: payload.clone(),
                progress_steps: Vec::new(),
                total: None,
                error: None,
            },
        );
        let root = temp_root("changed");
        let target = root.join("hongguo.exe");
        fs::write(&target, b"MZold").unwrap();
        let (updater, _, _, _) = updater_fixture(
            "changed-updater",
            http,
            target,
            payload.len(),
            Some(root.clone()),
        );
        let result = updater.download("10.0.2");
        assert!(result["error"].as_str().unwrap().contains("新版信息已变化"));
        let _ = fs::remove_dir_all(root);

        let http = FakeHttp::new(
            vec![Ok(response_with_json(
                json!({"tag_name": "v10.0.2", "draft": false, "prerelease": false, "assets": []}),
            ))],
            DownloadBehavior::Immediate {
                bytes: payload.clone(),
                progress_steps: Vec::new(),
                total: None,
                error: None,
            },
        );
        let root = temp_root("no-assets");
        let target = root.join("hongguo.exe");
        fs::write(&target, b"MZold").unwrap();
        let (updater, _, _, _) = updater_fixture(
            "no-assets-updater",
            http,
            target,
            payload.len(),
            Some(root.clone()),
        );
        let result = updater.download("10.0.2");
        assert!(result["error"].as_str().unwrap().contains("发布页未找到"));
        let _ = fs::remove_dir_all(root);

        let sha = sha256_hex(&payload);
        let http = FakeHttp::new(
            vec![
                Ok(response_with_json(release_json("v10.0.2", payload.len()))),
                Ok(checksum_response(&sha, "红果短剧-10.0.2-便携版.exe")),
            ],
            DownloadBehavior::Immediate {
                bytes: payload.clone(),
                progress_steps: Vec::new(),
                total: None,
                error: None,
            },
        );
        let root = temp_root("unwritable");
        let missing_dir = root.join("missing").join("hongguo.exe");
        let (updater, _, _, _) = updater_fixture(
            "unwritable-updater",
            http.clone(),
            missing_dir,
            payload.len(),
            Some(root.clone()),
        );
        let result = updater.download("10.0.2");
        assert!(result["error"].as_str().unwrap().contains("没有写入权限"));
        assert_eq!(http.downloads.lock().unwrap().len(), 0);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn cancellation_stops_download_and_cleans_staging() {
        let payload = b"MZcancel".to_vec();
        let sha = sha256_hex(&payload);
        let started = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(None), Condvar::new()));
        let http = FakeHttp::new(
            vec![
                Ok(response_with_json(release_json("v10.0.2", payload.len()))),
                Ok(checksum_response(&sha, "红果短剧-10.0.2-便携版.exe")),
            ],
            DownloadBehavior::Blocking {
                bytes: payload.clone(),
                started: started.clone(),
                release: release.clone(),
            },
        );
        let root = temp_root("cancel");
        let target = root.join("hongguo.exe");
        fs::write(&target, b"MZold").unwrap();
        let (updater, runner, quit, _) = updater_fixture(
            "cancel-updater",
            http,
            target,
            payload.len(),
            Some(root.clone()),
        );
        let worker = updater.clone();
        let handle = std::thread::spawn(move || worker.download("10.0.2"));
        {
            let (lock, cvar) = &*started;
            let mut guard = lock.lock().unwrap();
            while !*guard {
                guard = cvar
                    .wait_timeout(guard, Duration::from_millis(50))
                    .unwrap()
                    .0;
            }
        }
        assert_eq!(updater.get_state()["status"], "downloading");
        let cancelled = updater.cancel();
        assert_eq!(cancelled["success"], true);
        assert_eq!(cancelled["state"]["status"], "idle");
        let result = handle.join().unwrap();
        assert_eq!(result["success"], false);
        assert_eq!(result["error"], UPDATE_CANCELLED);
        assert_eq!(updater.get_state()["status"], "idle");
        assert_eq!(updater.install()["success"], false);
        assert!(runner.spawns.lock().unwrap().is_empty());
        assert!(!quit.load(Ordering::SeqCst));
        let parent_entries: Vec<_> = root
            .read_dir()
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .filter(|name| name.starts_with(".hongguo-update-"))
            .collect();
        assert!(parent_entries.is_empty(), "{parent_entries:?}");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn concurrent_downloads_share_one_operation() {
        let payload = b"MZshared".to_vec();
        let sha = sha256_hex(&payload);
        let started = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(None), Condvar::new()));
        let http = FakeHttp::new(
            vec![
                Ok(response_with_json(release_json("v10.0.2", payload.len()))),
                Ok(checksum_response(&sha, "红果短剧-10.0.2-便携版.exe")),
            ],
            DownloadBehavior::Blocking {
                bytes: payload.clone(),
                started: started.clone(),
                release: release.clone(),
            },
        );
        let root = temp_root("shared");
        let target = root.join("hongguo.exe");
        fs::write(&target, b"MZold").unwrap();
        let (updater, _, _, _) = updater_fixture(
            "shared-updater",
            http.clone(),
            target,
            payload.len(),
            Some(root.clone()),
        );
        let first = updater.clone();
        let first_handle = std::thread::spawn(move || first.download("10.0.2"));
        {
            let (lock, cvar) = &*started;
            let mut guard = lock.lock().unwrap();
            while !*guard {
                guard = cvar
                    .wait_timeout(guard, Duration::from_millis(50))
                    .unwrap()
                    .0;
            }
        }
        let second = updater.clone();
        let second_handle = std::thread::spawn(move || second.download("10.0.2"));
        std::thread::sleep(Duration::from_millis(30));
        {
            let (lock, cvar) = &*release;
            *lock.lock().unwrap() = Some(Ok(payload.len() as u64));
            cvar.notify_all();
        }
        let first_result = first_handle.join().unwrap();
        let second_result = second_handle.join().unwrap();
        assert_eq!(first_result["success"], true);
        assert_eq!(second_result["success"], true);
        assert_eq!(http.gets.lock().unwrap().len(), 2);
        assert_eq!(http.downloads.lock().unwrap().len(), 1);
        let _ = fs::remove_dir_all(root);
    }
}
