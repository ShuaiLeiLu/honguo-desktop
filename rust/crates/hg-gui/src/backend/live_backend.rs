//! Production live backend. Every operation goes through the real pure-Rust
//! crates (hg-core / hg-sources / hg-media / hg-download / hg-account /
//! hg-desktop / hg-net). No demo or placeholder data paths exist here.

use super::{
    Backend, BOSS_KEY_STATE_KEY, DANMAKU_SOURCE_KEY, HISTORY_DECISIONS_KEY, HISTORY_PREFS_KEY,
    IMMERSIVE_HIDDEN_KEY, IMMERSIVE_LOCK_KEY, ONLINE_QUALITY_KEY, POSTER_SIZE_KEY,
    REDUCED_MOTION_KEY, SIDEBAR_COLLAPSED_KEY, THEME_KEY,
};
use crate::live_runtime::{arg_first_str, LiveRuntime};
use crate::util::{
    as_i64_value, data_dir, ensure_runtime_data_dir, home_dir, jarr, jbool, ji64, jstr, jstr_at,
    jstr_list, now_ms, platform, truncate_chars,
};
use hg_account::pending_sync::PendingSyncService;
use hg_account::session::AccountService;
use hg_core::local_library;
use hg_core::proxy::ProxyConfig;
use hg_desktop::announcement::{NetAnnouncementTransport, SharedAnnouncementService};
use hg_desktop::boss_key::{accelerators_conflict, GlobalShortcutBackend};
use hg_desktop::shell::{CommandShellBackend, ShellService};
use hg_desktop::source_pack::{DesktopSourcePackService, NetSourcePackTransport};
use hg_desktop::update::{
    is_win_portable_self_replace, parse_sha256_for_asset, select_portable_asset, sha256_file,
    sha512_base64_file, MacSelfReplace, MacUnsignedUpdater, ReqwestUpdateHttpClient, UpdateBackend,
    UpdateBackendConfig, UpdateCancellationToken, UpdateCheckResult, UpdateDownloadResult,
    UpdateHttpClient, UpdateHttpError, UpdateHttpRequest, UpdateInstaller, UpdateInstallerOptions,
    UpdateService, UpdateServiceOptions, WinPortableUpdater, WinPortableUpdaterOptions,
};
use hg_desktop::web_login::{WebLoginEvent, WebLoginSession};
use hg_media::hardware::{detect_hardware_encoders, HardwareEncoderDetection};
use hg_media::source_service::{EpisodeListOptions, PlayUrlOptions, SourceService};
use hg_net::http::{HttpRequest, ProxyMode};
use hg_sources::transport::{GuardedTransport, HttpTransport};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const HEVC_CACHE_KEY: &str = "hongguo:hevc-cache";
const STREAM_STATS_KEY: &str = "hongguo:media-stream-stats";
const LAST_DIAGNOSTIC_KEY: &str = "hongguo:last-diagnostic-report";
const SOFTWARE_BACKEND_KEY: &str = "hongguo:software-backend";
const FINGERPRINT_KEY: &str = "hongguo:device-fingerprint";
const DESKTOP_STATE_KEY: &str = "hongguo:desktop-state";

fn proxy_mode(proxy_config: &ProxyConfig, settings: &Value) -> ProxyMode {
    if jbool(settings, "proxy_enabled", false) {
        hg_net::http::proxy_mode_from_resolved(&proxy_config.resolve(Some(settings)))
    } else {
        ProxyMode::System
    }
}

const PLAYBACK_TEST_SAMPLE_TTL_MS: i64 = 10 * 60 * 1000;

fn current_parent_pid() -> u32 {
    #[cfg(unix)]
    {
        let ppid = unsafe { libc::getppid() };
        if ppid > 0 {
            ppid as u32
        } else {
            0
        }
    }
    #[cfg(windows)]
    {
        windows_parent_pid()
    }
    #[cfg(not(any(unix, windows)))]
    {
        0
    }
}

#[cfg(windows)]
fn windows_parent_pid() -> u32 {
    use std::ffi::c_void;
    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut c_void;
        fn Process32FirstW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
    }
    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    let current = std::process::id();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot.is_null() || snapshot == (-1isize as *mut c_void) {
            return 0;
        }
        let mut entry: ProcessEntry32W = std::mem::zeroed();
        entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
        let mut parent = 0u32;
        let mut ok = Process32FirstW(snapshot, &mut entry);
        while ok != 0 {
            if entry.th32_process_id == current {
                parent = entry.th32_parent_process_id;
                break;
            }
            ok = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
        parent
    }
}

fn playback_sample_is_fresh(sample: &Value, now: i64) -> bool {
    sample
        .get("expiresAt")
        .and_then(Value::as_i64)
        .map(|expires_at| expires_at > now)
        .unwrap_or(false)
}

fn cached_playback_test_sample(
    numeric_cache: Option<&Value>,
    web_cache: Option<&Value>,
    allow_web_token: bool,
    now: i64,
) -> Option<Value> {
    if let Some(sample) = numeric_cache.filter(|sample| playback_sample_is_fresh(sample, now)) {
        return Some(sample.clone());
    }
    if allow_web_token {
        if let Some(sample) = web_cache.filter(|sample| playback_sample_is_fresh(sample, now)) {
            return Some(sample.clone());
        }
    }
    None
}

fn is_numeric_playback_series_id(value: &str) -> bool {
    (4..=30).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_digit())
}

fn is_numeric_playback_vid(value: &str) -> bool {
    (1..=30).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_digit())
}

fn playback_test_episodes(detail: &Value) -> Vec<Value> {
    match detail {
        Value::Array(items) => items.clone(),
        Value::Object(_) => jarr(detail, "episodes"),
        _ => Vec::new(),
    }
}

fn resolve_playback_test_episodes<S, W>(
    allow_web_token: bool,
    standard: S,
    web_fallback: W,
) -> Vec<Value>
where
    S: FnOnce() -> Result<Value, String>,
    W: FnOnce() -> Result<Value, String>,
{
    let detail = match standard() {
        Ok(value) => Some(value),
        Err(_) if allow_web_token => web_fallback().ok(),
        Err(_) => None,
    };
    detail
        .as_ref()
        .map(playback_test_episodes)
        .unwrap_or_default()
}

fn pick_playback_test_vid(episodes: &[Value], allow_web_token: bool) -> Option<(String, bool)> {
    let episode = episodes
        .iter()
        .find(|ep| !jstr(ep, "vid").is_empty() && !jbool(ep, "locked", false))
        .or_else(|| episodes.first())?;
    let vid = jstr(episode, "vid");
    if vid.is_empty() {
        return None;
    }
    let numeric = is_numeric_playback_vid(&vid);
    if !numeric && !allow_web_token {
        return None;
    }
    Some((vid, numeric))
}

fn sync_max_concurrent_transcodes(settings: &Value) {
    let normalized = hg_core::download_codec::normalize_max_concurrent_transcodes(
        settings.get("max_concurrent_transcode"),
    );
    hg_media::transcode::set_max_concurrent_transcodes(normalized);
}

fn normalize_delete_history_result(mut value: Value) -> Value {
    if !value.is_object() {
        value = json!({});
    }
    if let Some(obj) = value.as_object_mut() {
        obj.entry("success").or_insert(json!(false));
        obj.entry("confirmed").or_insert(json!(false));
        obj.entry("deleted").or_insert(json!(0));
        obj.entry("deletedIds").or_insert(json!([]));
        obj.entry("remainingIds").or_insert(json!([]));
        obj.entry("results").or_insert(json!([]));
        obj.entry("error").or_insert(json!(""));
    }
    value
}

fn task_owned(rt: &LiveRuntime, path: &str) -> bool {
    let tasks = rt.snapshot_tasks();
    tasks
        .iter()
        .any(|t| jstr(t, "savePath") == path || jstr(t, "customDir") == path)
}

fn safe_local_path(path: &str) -> bool {
    !path.trim().is_empty() && Path::new(path).exists()
}

fn format_date_iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|dt| dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_string())
}

fn local_uuid(seed: i64) -> String {
    use sha2::{Digest, Sha256};
    let first = Sha256::digest(format!("hg-gui:{seed}").as_bytes());
    let second = Sha256::digest(format!("hg-gui-2:{seed}").as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&first[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes[6] ^= second[0];
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

// ===================== Real update backend =====================

struct LiveUpdateBackend {
    http: Arc<dyn UpdateHttpClient>,
    current_version: String,
    temp_dir: PathBuf,
    latest_release: Mutex<Option<Value>>,
}

impl LiveUpdateBackend {
    fn fetch_latest(&self) -> Result<Value, String> {
        let mut request = UpdateHttpRequest::get(hg_desktop::update::RELEASE_LATEST_API);
        request.timeout_ms = 10_000;
        request.max_redirects = 0;
        request.max_bytes = 1024 * 1024;
        request
            .headers
            .insert("Accept".into(), "application/vnd.github+json".into());
        request
            .headers
            .insert("User-Agent".into(), "Hongguo-Drama-Update".into());
        let response = self.http.get(&request).map_err(|e| e.to_string())?;
        if !(200..300).contains(&response.status) {
            return Err(format!("检查更新失败（HTTP {}）", response.status));
        }
        serde_json::from_slice::<Value>(&response.body).map_err(|_| "更新信息格式无效".to_string())
    }

    fn fetch_tag(&self, tag: &str) -> Result<Value, String> {
        let mut request = UpdateHttpRequest::get(&format!(
            "{}/{}",
            hg_desktop::update::RELEASE_TAG_API_BASE,
            tag
        ));
        request.timeout_ms = 10_000;
        request.max_redirects = 0;
        request.max_bytes = 4 * 1024 * 1024;
        request
            .headers
            .insert("Accept".into(), "application/vnd.github+json".into());
        request
            .headers
            .insert("User-Agent".into(), "Hongguo-Drama-Update".into());
        let response = self.http.get(&request).map_err(|e| e.to_string())?;
        if !(200..300).contains(&response.status) {
            return Err(format!("读取更新信息失败（HTTP {}）", response.status));
        }
        serde_json::from_slice::<Value>(&response.body).map_err(|_| "更新信息格式无效".to_string())
    }

    fn download_asset(
        &self,
        url: &str,
        dest: &Path,
        token: &Arc<UpdateCancellationToken>,
        progress: &(dyn Fn(f64) + Send + Sync),
        total_hint: u64,
    ) -> Result<(), String> {
        let mut request = UpdateHttpRequest::get(url);
        request.timeout_ms = 60_000;
        request.max_redirects = 5;
        request.timeout_ms = 60_000;
        request.max_bytes = 0;
        request
            .headers
            .insert("User-Agent".into(), "Hongguo-Drama-Update".into());
        let cancel_token = token.clone();
        let cancel = move || cancel_token.is_cancelled();
        self.http
            .download(
                &request,
                dest,
                &|p| {
                    let total = p.total.filter(|v| *v > 0).unwrap_or(total_hint);
                    if total > 0 {
                        progress((p.received as f64 / total as f64) * 100.0);
                    }
                },
                &cancel,
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

impl UpdateBackend for LiveUpdateBackend {
    fn configure(&self, _config: &UpdateBackendConfig) {}

    fn check_for_updates(&self) -> Result<UpdateCheckResult, String> {
        let data = self.fetch_latest()?;
        *self
            .latest_release
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(data.clone());
        let release = hg_core::update::available_release(Some(&data), &self.current_version);
        Ok(UpdateCheckResult {
            version: release.map(|r| r.version),
            token: Arc::new(UpdateCancellationToken::new()),
        })
    }

    fn download_update(
        &self,
        token: &Arc<UpdateCancellationToken>,
        progress: &(dyn Fn(f64) + Send + Sync),
    ) -> Result<UpdateDownloadResult, String> {
        let latest = {
            let guard = self
                .latest_release
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            guard.clone()
        };
        let data = match latest {
            Some(v) => v,
            None => self.fetch_latest()?,
        };
        let tag = data
            .get("tag_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let assets = data.get("assets").cloned().unwrap_or_else(|| json!([]));
        let items = assets.as_array().cloned().unwrap_or_default();
        let asset_name = |a: &Value| {
            a.get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let asset_url = |a: &Value| {
            a.get("browser_download_url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let _ = std::fs::create_dir_all(&self.temp_dir);
        if platform() == "win32" {
            let selected = select_portable_asset(&assets);
            let Some(exe) = selected.exe_asset else {
                return Err("发布页未找到 Windows 便携版更新文件".into());
            };
            let Some(checksum) = selected.checksum_asset else {
                return Err("发布页未找到 Windows 校验文件".into());
            };
            let name = asset_name(&exe);
            let checksum_url = asset_url(&checksum);
            let mut req = UpdateHttpRequest::get(&checksum_url);
            req.timeout_ms = 15_000;
            req.max_redirects = 5;
            req.max_bytes = 2 * 1024 * 1024;
            let resp = self.http.get(&req).map_err(|e| e.to_string())?;
            if !(200..300).contains(&resp.status) {
                return Err("读取校验文件失败".into());
            }
            let expected = parse_sha256_for_asset(&resp.text(), &name);
            if expected.is_empty() {
                return Err("校验文件中未找到便携版摘要".into());
            }
            let dest = self.temp_dir.join(format!("hongguo-update-{tag}.exe"));
            let size = exe.get("size").and_then(Value::as_u64).unwrap_or(0);
            let exe_url = asset_url(&exe);
            self.download_asset(&exe_url, &dest, token, progress, size)?;
            let actual = sha256_file(&dest).map_err(|e| e.to_string())?;
            if !actual.eq_ignore_ascii_case(&expected) {
                let _ = std::fs::remove_file(&dest);
                return Err("更新包校验失败，请重试".into());
            }
            return Ok(UpdateDownloadResult {
                files: vec![dest.display().to_string()],
                downloaded_file: Some(dest.display().to_string()),
            });
        }
        // macOS unsigned zip
        let zip = items
            .iter()
            .find(|a| {
                let n = asset_name(a).to_lowercase();
                n.ends_with(".zip") && !n.contains("blockmap")
            })
            .cloned();
        let Some(zip) = zip else {
            return Err("发布页未找到 macOS 更新包".into());
        };
        let zip_name = asset_name(&zip);
        let mut expected_sha512 = String::new();
        if let Some(meta) = items
            .iter()
            .find(|a| asset_name(a) == "latest-mac.yml" || asset_name(a).ends_with(".yml"))
        {
            let meta_url = asset_url(meta);
            let mut req = UpdateHttpRequest::get(&meta_url);
            req.timeout_ms = 15_000;
            req.max_redirects = 5;
            req.max_bytes = 1024 * 1024;
            if let Ok(resp) = self.http.get(&req) {
                if (200..300).contains(&resp.status) {
                    let text = resp.text();
                    let mut in_target = false;
                    for line in text.lines() {
                        let t = line.trim();
                        if t.starts_with("- url:") || t.starts_with("url:") {
                            in_target = t.contains(&zip_name);
                        }
                        if in_target && t.starts_with("sha512:") {
                            expected_sha512 = t.trim_start_matches("sha512:").trim().to_string();
                            break;
                        }
                    }
                }
            }
        }
        let dest = self.temp_dir.join(format!("hongguo-update-{tag}.zip"));
        let size = zip.get("size").and_then(Value::as_u64).unwrap_or(0);
        let zip_url = asset_url(&zip);
        self.download_asset(&zip_url, &dest, token, progress, size)?;
        if expected_sha512.is_empty() {
            if let Some(sum) = items.iter().find(|a| {
                asset_name(a).eq_ignore_ascii_case("SHA256SUMS.txt")
                    || asset_name(a).eq_ignore_ascii_case("SHA512SUMS.txt")
            }) {
                let sum_url = asset_url(sum);
                let mut req = UpdateHttpRequest::get(&sum_url);
                req.timeout_ms = 15_000;
                req.max_redirects = 5;
                req.max_bytes = 2 * 1024 * 1024;
                if let Ok(resp) = self.http.get(&req) {
                    let text = resp.text();
                    let actual = sha256_file(&dest).map_err(|e| e.to_string())?;
                    if !text.to_lowercase().contains(&actual.to_lowercase()) {
                        let _ = std::fs::remove_file(&dest);
                        return Err("更新包校验失败，请重试".into());
                    }
                }
            }
        } else {
            let actual = sha512_base64_file(&dest).map_err(|e| e.to_string())?;
            if actual != expected_sha512 {
                let _ = std::fs::remove_file(&dest);
                return Err("更新包校验失败，请重试".into());
            }
        }
        Ok(UpdateDownloadResult {
            files: vec![dest.display().to_string()],
            downloaded_file: Some(dest.display().to_string()),
        })
    }
}

// ===================== Live backend =====================

pub struct LiveBackend {
    runtime: Arc<LiveRuntime>,
    proxy_config: ProxyConfig,
    account: Mutex<Option<AccountService>>,
    source_pack: Mutex<Option<DesktopSourcePackService>>,
    announcement: SharedAnnouncementService,
    update_service: UpdateService,
    update_installer: UpdateInstaller,
    update_backend: Arc<LiveUpdateBackend>,
    win_updater: Mutex<Option<WinPortableUpdater>>,
    shell: ShellService,
    casting: hg_media::casting::CastingService,
    desktop_state: Arc<Mutex<Value>>,
    firewall_opened: Arc<Mutex<String>>,
    boss_backend: Mutex<Option<Arc<dyn GlobalShortcutBackend>>>,
    boss_registered: Mutex<String>,
    boss_error: Mutex<String>,
    boss_hidden: Arc<AtomicBool>,
    passthrough_registered: Mutex<String>,
    passthrough_error: Mutex<String>,
    web_login: WebLoginSession,
    power: hg_desktop::power::PowerController,
    hardware_detect_cache: Mutex<HashMap<String, HardwareEncoderDetection>>,
    playback_test_sample: Mutex<Option<Value>>,
    playback_web_test_sample: Mutex<Option<Value>>,
}

fn web_login_poll_result<F>(event: Option<WebLoginEvent>, is_open: bool, complete: F) -> Value
where
    F: FnOnce(&str) -> Result<Value, String>,
{
    match event {
        Some(WebLoginEvent::CookiesCaptured(cookie)) => match complete(&cookie) {
            Ok(value) => {
                let account = value.get("account").cloned().unwrap_or(Value::Null);
                let mut out = json!({
                    "success": true,
                    "status": "signed-in",
                    "account": account,
                });
                if let Some(warning) = value.get("storageWarning") {
                    out["storageWarning"] = warning.clone();
                }
                out
            }
            Err(err) => json!({"success": false, "status": "error", "error": err}),
        },
        Some(WebLoginEvent::Closed) => {
            json!({"success": true, "status": "closed", "open": false})
        }
        Some(WebLoginEvent::Error(err)) => {
            json!({"success": false, "status": "error", "error": err, "open": false})
        }
        None => json!({
            "success": true,
            "status": if is_open { "pending" } else { "idle" },
            "open": is_open,
        }),
    }
}

fn hardware_detection_json(detection: &HardwareEncoderDetection, cached: bool) -> Value {
    json!({
        "success": true,
        "platform": detection.platform,
        "ffmpegAvailable": detection.ffmpeg_available,
        "compiled": serde_json::to_value(&detection.compiled).unwrap_or_else(|_| json!({"h264": [], "hevc": []})),
        "available": serde_json::to_value(&detection.available).unwrap_or_else(|_| json!({"h264": [], "hevc": []})),
        "hasLibx264": detection.has_libx264,
        "hasLibx265": detection.has_libx265,
        "recommendedH264": detection.recommended_h264,
        "recommendedHevc": detection.recommended_hevc,
        "encoders": detection.encoders.iter().map(|encoder| json!({
            "id": encoder.id,
            "label": encoder.label,
            "compiledH264": encoder.compiled_h264,
            "compiledHevc": encoder.compiled_hevc,
            "h264": encoder.h264,
            "hevc": encoder.hevc,
        })).collect::<Vec<_>>(),
        "cached": cached,
    })
}

fn default_desktop_state() -> Value {
    json!({
        "opacity": 1.0,
        "passthrough": false,
        "mousePassthrough": false,
        "stealthMode": false,
        "alwaysOnTop": false,
        "windowLayout": "landscape",
        "zoom": 1.0,
        "keepAwake": false,
        "bossHidden": false,
        "fullscreen": false,
        "hiddenToTray": false
    })
}

impl LiveBackend {
    pub fn new() -> Self {
        Self::with_data_dir(ensure_runtime_data_dir())
    }

    pub fn with_data_dir(dir: PathBuf) -> Self {
        let shortcut_backend = hg_desktop::boss_key::platform_global_shortcut_backend().ok();
        Self::with_data_dir_and_shortcuts(dir, shortcut_backend)
    }

    fn with_data_dir_and_shortcuts(
        dir: PathBuf,
        shortcut_backend: Option<Arc<dyn GlobalShortcutBackend>>,
    ) -> Self {
        let _ = std::fs::create_dir_all(&dir);
        let env: HashMap<String, String> = std::env::vars().collect();
        let proxy_config = ProxyConfig::new(&env, None);
        let runtime = LiveRuntime::new(dir.clone(), proxy_config.clone());
        let account_path = dir.join("account-session.json");
        let account = AccountService::new(account_path, hg_core::secret::system_safe_storage());
        let source_transport = Arc::new(NetSourcePackTransport {
            proxy: ProxyMode::System,
        });
        let source_pack = DesktopSourcePackService::new(
            &dir.join("source-pack-state.json"),
            hg_core::source_pack::builtin_keyring(),
            source_transport,
            Box::new(now_ms),
            None,
            Box::new(|| false),
        );
        let rt_ann = Arc::clone(&runtime);
        let announcement = SharedAnnouncementService::new(
            "10.2.7",
            Arc::new(NetAnnouncementTransport {
                proxy: ProxyMode::System,
            }),
            Box::new(move || {
                rt_ann
                    .with_store(|store| store.get_announcement_state().map_err(|e| e.to_string()))
                    .unwrap_or_else(|| json!({}))
            }),
            Box::new({
                let rt = Arc::clone(&runtime);
                move |patch| {
                    if rt
                        .with_store(|store| {
                            store
                                .save_announcement_state(patch)
                                .map_err(|e| e.to_string())
                        })
                        .is_some()
                    {
                        Ok(())
                    } else {
                        Err("保存公告状态失败".into())
                    }
                }
            }),
            None,
            Some(Box::new({
                let rt = Arc::clone(&runtime);
                move || {
                    jbool(
                        &rt.snapshot_settings_for_closure(),
                        "app_updates_enabled",
                        true,
                    )
                }
            })),
        );
        let http: Arc<dyn UpdateHttpClient> =
            Arc::new(ReqwestUpdateHttpClient::new(ProxyMode::System));
        let update_backend = Arc::new(LiveUpdateBackend {
            http: http.clone(),
            current_version: "10.2.7".into(),
            temp_dir: dir.join("updates"),
            latest_release: Mutex::new(None),
        });
        let rt_is_enabled = Arc::clone(&runtime);
        let update_service = UpdateService::new(UpdateServiceOptions {
            http: http.clone(),
            current_version: "10.2.7".into(),
            is_preview: false,
            is_packaged: true,
            platform: platform().to_string(),
            portable_mode: String::new(),
            portable_dir: String::new(),
            env: env.clone(),
            exec_path: std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            is_enabled: Box::new(move || {
                jbool(
                    &rt_is_enabled.snapshot_settings_for_closure(),
                    "app_updates_enabled",
                    true,
                )
            }),
            is_proxy_startup_fallback: Box::new(|| false),
            is_trusted_sender: Box::new(|| true),
            open_external: Box::new(|url| {
                let shell = ShellService::new(Arc::new(CommandShellBackend::current_platform()));
                let res = shell.open_external_url(url);
                if res.get("success") == Some(&Value::Bool(true)) {
                    Ok(())
                } else {
                    Err(jstr(&res, "error"))
                }
            }),
            now_ms: Box::new(now_ms),
        })
        .with_ppid(current_parent_pid());
        let rt_inst_enabled = Arc::clone(&runtime);
        let shell_for_update = ShellService::new(Arc::new(CommandShellBackend::current_platform()));
        let _ = &shell_for_update;
        let exec_path = std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let mac_replace: Option<Arc<dyn MacSelfReplace>> = if platform() == "darwin" {
            Some(Arc::new(MacUnsignedUpdater::new(
                exec_path.clone(),
                std::process::id(),
                platform(),
                if cfg!(target_arch = "aarch64") {
                    "arm64"
                } else {
                    "x64"
                },
                Box::new(|| std::process::exit(0)),
                Arc::new(hg_desktop::system::SystemCommandRunner),
            )))
        } else {
            None
        };
        let update_installer = UpdateInstaller::new(UpdateInstallerOptions {
            backend: update_backend.clone(),
            current_version: "10.2.7".into(),
            is_enabled: Box::new(move || {
                jbool(
                    &rt_inst_enabled.snapshot_settings_for_closure(),
                    "app_updates_enabled",
                    true,
                )
            }),
            install_blocker: Box::new(|| String::new()),
            emit: Box::new(|_| {}),
            mac_self_replace: mac_replace,
        });
        let mut desktop_state = runtime
            .kv_get(DESKTOP_STATE_KEY)
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .filter(|v| v.is_object())
            .unwrap_or_else(default_desktop_state);
        // Transient visibility flags must not persist across launches.
        desktop_state["bossHidden"] = json!(false);
        desktop_state["hiddenToTray"] = json!(false);
        let passthrough_now = jbool(&desktop_state, "passthrough", false);
        desktop_state["passthrough"] = json!(passthrough_now);
        desktop_state["mousePassthrough"] = json!(passthrough_now);
        runtime.kv_set(DESKTOP_STATE_KEY, Some(&desktop_state.to_string()));

        let boss_hidden = Arc::new(AtomicBool::new(false));
        let backend = Self {
            runtime,
            proxy_config,
            account: Mutex::new(Some(account)),
            source_pack: Mutex::new(Some(source_pack)),
            announcement,
            update_service,
            update_installer,
            update_backend,
            win_updater: Mutex::new(None),
            shell: ShellService::new(Arc::new(CommandShellBackend::current_platform())),
            casting: hg_media::casting::CastingService::default_live(),
            desktop_state: Arc::new(Mutex::new(desktop_state)),
            firewall_opened: Arc::new(Mutex::new(String::new())),
            boss_backend: Mutex::new(shortcut_backend),
            boss_registered: Mutex::new(String::new()),
            boss_error: Mutex::new(String::new()),
            boss_hidden,
            passthrough_registered: Mutex::new(String::new()),
            passthrough_error: Mutex::new(String::new()),
            web_login: WebLoginSession::new(),
            power: hg_desktop::power::PowerController::with_system(),
            hardware_detect_cache: Mutex::new(HashMap::new()),
            playback_test_sample: Mutex::new(None),
            playback_web_test_sample: Mutex::new(None),
        };
        backend.restore_boss_shortcut();
        backend.restore_passthrough_shortcut();
        sync_max_concurrent_transcodes(&backend.settings_snapshot());
        backend
    }

    fn shortcut_backend(&self) -> Option<Arc<dyn GlobalShortcutBackend>> {
        match self.boss_backend.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    fn boss_toggle_callback(&self) -> Arc<dyn Fn() + Send + Sync> {
        let hidden = Arc::clone(&self.boss_hidden);
        Arc::new(move || {
            hidden.fetch_xor(true, Ordering::SeqCst);
        })
    }

    fn passthrough_toggle_callback(&self) -> Arc<dyn Fn() + Send + Sync> {
        let state = Arc::clone(&self.desktop_state);
        let runtime = Arc::clone(&self.runtime);
        Arc::new(move || {
            let mut guard = state.lock().unwrap_or_else(|p| p.into_inner());
            let current =
                jbool(&guard, "passthrough", false) || jbool(&guard, "mousePassthrough", false);
            let next = !current;
            guard["passthrough"] = json!(next);
            guard["mousePassthrough"] = json!(next);
            runtime.kv_set(DESKTOP_STATE_KEY, Some(&guard.to_string()));
        })
    }

    fn restore_boss_shortcut(&self) {
        let Some(saved) = self
            .runtime
            .kv_get(BOSS_KEY_STATE_KEY)
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        else {
            return;
        };
        if !jbool(&saved, "enabled", false) {
            return;
        }
        let acc = jstr(&saved, "accelerator");
        let Ok(config) = hg_core::boss_key::normalize_boss_key(true, &acc, platform()) else {
            return;
        };
        let callback = self.boss_toggle_callback();
        match self.shortcut_backend() {
            Some(backend) => match backend.register(&config.accelerator, callback) {
                Ok(()) => {
                    *self
                        .boss_registered
                        .lock()
                        .unwrap_or_else(|p| p.into_inner()) = config.accelerator;
                }
                Err(err) => {
                    *self.boss_error.lock().unwrap_or_else(|p| p.into_inner()) = err;
                }
            },
            None => {
                *self.boss_error.lock().unwrap_or_else(|p| p.into_inner()) =
                    "当前系统不支持全局老板键注册".into();
            }
        }
    }

    fn restore_passthrough_shortcut(&self) {
        let key = self.configured_passthrough_key();
        if key.is_empty() {
            return;
        }
        if self.passthrough_conflicts_boss(&key) {
            *self
                .passthrough_error
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = "该快捷键与老板键冲突，请换一组按键".into();
            return;
        }
        if !self.register_passthrough_shortcut(&key) {
            let message = self
                .passthrough_error
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            if message.is_empty() {
                *self
                    .passthrough_error
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = "鼠标穿透全局快捷键注册失败".into();
            }
        }
    }

    fn boss_conflict_accelerator(&self) -> Option<String> {
        let saved = self
            .runtime
            .kv_get(BOSS_KEY_STATE_KEY)
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())?;
        if !jbool(&saved, "enabled", false) {
            return None;
        }
        let acc = jstr(&saved, "accelerator");
        if acc.trim().is_empty() {
            return None;
        }
        Some(
            hg_core::boss_key::normalize_boss_key(true, &acc, platform())
                .map(|config| config.accelerator)
                .unwrap_or(acc),
        )
    }

    fn passthrough_conflicts_boss(&self, normalized: &str) -> bool {
        if normalized.trim().is_empty() {
            return false;
        }
        let Some(boss) = self.boss_conflict_accelerator() else {
            return false;
        };
        accelerators_conflict(normalized, &boss, platform())
    }

    fn configured_passthrough_key(&self) -> String {
        let settings = self.settings_snapshot();
        match settings.get("mouse_passthrough_key") {
            None => hg_core::desktop::DEFAULT_PASSTHROUGH_KEY.to_string(),
            Some(Value::String(text)) => text.trim().to_string(),
            Some(Value::Null) => String::new(),
            Some(Value::Bool(flag)) => flag.to_string(),
            Some(Value::Number(number)) => number.to_string(),
            Some(_) => String::new(),
        }
    }

    fn passthrough_registered_key(&self) -> String {
        self.passthrough_registered
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn register_passthrough_shortcut(&self, accelerator: &str) -> bool {
        let normalized =
            match hg_core::desktop::normalize_passthrough_key(Some(accelerator), platform()) {
                Ok(value) => value,
                Err(_) => return false,
            };
        if !normalized.is_empty() && self.passthrough_conflicts_boss(&normalized) {
            *self
                .passthrough_error
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = "该快捷键与老板键冲突，请换一组按键".into();
            return false;
        }
        let previous = {
            let mut registered = self
                .passthrough_registered
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            std::mem::take(&mut *registered)
        };
        if let Some(backend) = self.shortcut_backend() {
            if !previous.is_empty() {
                backend.unregister(&previous);
            }
        }
        if normalized.is_empty() {
            *self
                .passthrough_error
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = String::new();
            return false;
        }
        let Some(backend) = self.shortcut_backend() else {
            *self
                .passthrough_error
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = "当前系统不支持全局鼠标穿透键注册".into();
            return false;
        };
        let callback = self.passthrough_toggle_callback();
        match backend.register(&normalized, callback.clone()) {
            Ok(()) => {
                *self
                    .passthrough_registered
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = normalized;
                *self
                    .passthrough_error
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = String::new();
                true
            }
            Err(err) => {
                *self
                    .passthrough_error
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = err;
                if !previous.is_empty() && previous != normalized {
                    if backend.register(&previous, callback).is_ok() {
                        *self
                            .passthrough_registered
                            .lock()
                            .unwrap_or_else(|p| p.into_inner()) = previous;
                    }
                }
                false
            }
        }
    }

    fn sync_passthrough_key(&self, accelerator: &str) -> Value {
        let normalized =
            match hg_core::desktop::normalize_passthrough_key(Some(accelerator), platform()) {
                Ok(value) => value,
                Err(err) => {
                    let message = if err.is_empty() {
                        "快捷键格式无效".to_string()
                    } else {
                        err
                    };
                    return json!({"success": false, "error": message});
                }
            };
        if !normalized.is_empty() && self.passthrough_conflicts_boss(&normalized) {
            return json!({"success": false, "error": "该快捷键与老板键冲突，请换一组按键"});
        }
        let registered = self.register_passthrough_shortcut(&normalized);
        if !normalized.is_empty() && !registered {
            let error = self
                .passthrough_error
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            let message = if error.is_empty() {
                "该全局快捷键已被其他程序占用，请换一个组合键".to_string()
            } else {
                error
            };
            return json!({"success": false, "error": message});
        }
        let current = self.passthrough_registered_key();
        let key = if current.is_empty() {
            normalized
        } else {
            current
        };
        json!({
            "success": true,
            "key": key,
            "shortcutRegistered": registered,
        })
    }

    fn persist_settings_patch(&self, patch: &Value) -> Result<Value, String> {
        let current = self.settings_snapshot();
        let next = hg_core::settings::apply_editable_settings(
            &current,
            Some(patch),
            &self.proxy_config,
            platform(),
        )?;
        {
            let mut state = self.runtime.inner.lock().unwrap_or_else(|p| p.into_inner());
            state.settings = next.clone();
        }
        self.runtime.sync_queue_settings(&next);
        self.runtime.persist_settings(&next);
        sync_max_concurrent_transcodes(&next);
        self.runtime.log("settings.save".into());
        Ok(next)
    }

    fn settings_snapshot(&self) -> Value {
        self.runtime.snapshot_settings()
    }

    fn proxy_mode(&self) -> ProxyMode {
        proxy_mode(&self.proxy_config, &self.settings_snapshot())
    }

    fn is_offline(&self) -> bool {
        self.runtime
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .offline
    }

    fn source_service(&self) -> Result<Arc<Mutex<SourceService<GuardedTransport>>>, String> {
        let guard = self.runtime.inner.lock().unwrap_or_else(|p| p.into_inner());
        if guard.offline {
            return Err("离线模式下无法访问在线片源".into());
        }
        guard
            .source_service
            .clone()
            .ok_or_else(|| "在线片源服务尚未初始化".into())
    }

    fn search_service(&self) -> Arc<Mutex<SourceService<GuardedTransport>>> {
        let guard = self.runtime.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.source_service.clone().unwrap_or_else(|| {
            Arc::new(Mutex::new(SourceService::new(Arc::new(
                GuardedTransport::default(),
            ))))
        })
    }

    fn guarded_transport(&self) -> GuardedTransport {
        GuardedTransport {
            trusted_official_dns: false,
            proxy: self.proxy_mode(),
        }
    }

    fn custom_sources(&self) -> Vec<Value> {
        self.settings_snapshot()
            .get("custom_sources")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    fn save_custom_sources(&self, sources: Vec<Value>) {
        let mut settings = self.settings_snapshot();
        if let Some(obj) = settings.as_object_mut() {
            obj.insert("custom_sources".into(), Value::Array(sources));
        }
        if let Ok(mut state) = self.runtime.inner.lock() {
            state.settings = settings.clone();
        }
        self.runtime.persist_settings(&settings);
    }

    fn attach_local_episodes(&self, detail: &mut Value) -> (i64, f64) {
        let sid = jstr(detail, "series_id");
        let tasks = self.runtime.snapshot_tasks();
        let playback = {
            let state = self.runtime.inner.lock().unwrap_or_else(|p| p.into_inner());
            state.playback.get(&sid).cloned().unwrap_or(Value::Null)
        };
        let resume_index = ji64(&playback, "vid_index", 0);
        let resume_time = crate::util::jf64(&playback, "currentTime", 0.0);
        for ep in detail
            .get_mut("episodes")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            let idx = ji64(ep, "vid_index", 0);
            let vid = jstr(ep, "vid");
            let task = tasks.iter().find(|t| {
                jstr(t, "status") == "completed"
                    && ((jstr(t, "series_id") == sid && ji64(t, "vid_index", 0) == idx)
                        || t.get("hongguoInfo")
                            .and_then(|i| i.get("vid"))
                            .and_then(Value::as_str)
                            == Some(vid.as_str()))
            });
            if let Some(task) = task {
                let path = jstr(task, "savePath");
                if safe_local_path(&path) {
                    ep["downloaded"] = json!(true);
                    ep["local_path"] = json!(path);
                }
            }
        }
        (resume_index, resume_time)
    }

    fn load_series_detail(&self, series_id: &str) -> Result<Value, String> {
        let sid = series_id.trim();
        if sid.is_empty() {
            return Err("剧集编号无效".into());
        }
        let transport = self.guarded_transport();
        let result = if sid.starts_with("xifan:") {
            hg_sources::live_adapters::xifan_fetch_episode_list_with(&transport, sid)
        } else if sid.starts_with("hema:") {
            hg_sources::live_adapters::hema_fetch_episode_list_with(&transport, sid)
        } else if sid.starts_with("reelshort:") {
            hg_sources::live_adapters::reelshort_fetch_episode_list_with(&transport, sid)
        } else if sid.starts_with("dramabox:") {
            hg_sources::live_adapters::dramabox_fetch_episode_list_with(&transport, sid)
        } else if sid.starts_with("custom:") {
            hg_sources::custom::fetch_episode_list_with(
                &hg_sources::custom::GuardedDirectTransport,
                &self.custom_sources(),
                sid,
            )
        } else {
            let service = self.source_service()?;
            let mut guard = service.lock().unwrap_or_else(|p| p.into_inner());
            let mut options = EpisodeListOptions::default();
            options.deadline_ms = now_ms() + 25_000;
            options.content_type = Some("1004".into());
            guard.fetch_episode_list_fresh(sid, &options)
        };
        match result {
            Ok(mut detail) => {
                if jstr(&detail, "series_id").is_empty() {
                    detail["series_id"] = json!(sid);
                }
                if !detail
                    .get("success")
                    .map(Value::is_boolean)
                    .unwrap_or(false)
                {
                    detail["success"] = json!(true);
                }
                let stored = self.runtime.upsert_registry(detail.clone());
                Ok(stored)
            }
            Err(err) => Err(err),
        }
    }

    fn account_service(&self) -> std::sync::MutexGuard<'_, Option<AccountService>> {
        self.account.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn signed_account_id(&self) -> Option<String> {
        let mut guard = self.account_service();
        let svc = guard.as_mut()?;
        let status = svc.status();
        if !jbool(&status, "signedIn", false) {
            return None;
        }
        Some(jstr(status.get("account").unwrap_or(&Value::Null), "id"))
    }

    fn account_result(&self, op: &str, args: &Value) -> Value {
        if op == "open_web_login" {
            return match self.web_login.open() {
                Ok(()) => json!({"success": true, "open": true}),
                Err(err) => json!({"success": false, "error": err}),
            };
        }
        if op == "cancel_web_login" {
            self.web_login.close();
            return json!({"success": true, "open": false});
        }
        let mut guard = self.account_service();
        let Some(svc) = guard.as_mut() else {
            return json!({"success": false, "error": "账号服务不可用"});
        };
        if op == "poll_web_login" {
            let event = self.web_login.try_recv_event();
            let is_open = self.web_login.is_open();
            return web_login_poll_result(event, is_open, |cookie| svc.complete_web_login(cookie));
        }
        let result: Result<Value, String> = match op {
            "status" => Ok(svc.status()),
            "logout" => Ok(svc.logout()),
            "login_regions" => Ok(svc.get_login_regions()),
            "qr_start" => svc.start_login(),
            "qr_poll" => svc.poll_login(&jstr(args, "loginId")),
            "qr_cancel" => Ok(svc.cancel_login(args.get("loginId").and_then(Value::as_str))),
            "complete_web_login" => svc.complete_web_login(&jstr(args, "cookie")),
            "sms_send" => Ok(svc.send_sms_code(&jstr(args, "region"), &jstr(args, "phone"))),
            "sms_login" => svc.login_with_sms(
                &jstr(args, "region"),
                &jstr(args, "phone"),
                &jstr(args, "code"),
            ),
            "sms_mfa" => svc.verify_sms_mfa(),
            "sms_cancel" => Ok(svc.cancel_sms_login()),
            "history" => svc.history(jbool(args, "refresh", false)),
            "favorites" => svc.favorites(),
            "folder_favorites" => {
                svc.favorite_folder(&jstr(args, "folder_id"), &jstr(args, "folder_name"))
            }
            "set_favorite" => {
                svc.set_favorite(&jstr(args, "series_id"), jbool(args, "favorite", true))
            }
            "move_favorite" => self.move_favorite_with(svc, args),
            "create_folder" => svc.create_folder(&jstr(args, "name")),
            "rename_folder" => svc.rename_folder(&jstr(args, "folder_id"), &jstr(args, "name")),
            "delete_folder" => {
                let ids: Vec<String> = jstr_list(args, "folder_ids");
                svc.delete_folders(&ids)
            }
            "likes" => svc.get_likes(crate::util::jf64(args, "offset", 0.0)),
            "reservations" => svc.get_reservations(
                jbool(args, "online", false),
                crate::util::jf64(args, "offset", 0.0),
            ),
            "delete_reservation" => svc.delete_reservations(&[json!(jstr(args, "item_id"))]),
            "set_series_reservation" => {
                svc.set_reservation(&jstr(args, "item_id"), jbool(args, "reserved", true))
            }
            "messages" => svc.get_messages(ji64(args, "group", 10), &jstr(args, "cursor")),
            "unread" => svc.get_message_unread(),
            "creator_profile" => svc.get_user_profile(&jstr(args, "user_id")),
            "creator_works" => svc.get_user_works(&jstr(args, "user_id"), &jstr(args, "cursor")),
            "follow" => svc.set_follow_user(&jstr(args, "user_id"), jbool(args, "following", true)),
            "set_series_like" => svc.set_series_like(
                &jstr(args, "series_id"),
                &jstr(args, "video_id"),
                jbool(args, "liked", true),
            ),
            "publish_interaction" => {
                let content = jstr(args, "content");
                let ep = jstr(args, "episode_id");
                let reply_to = jstr(args, "reply_to");
                let sid = jstr(args, "series_id");
                let kind = if !reply_to.is_empty() {
                    "replies"
                } else {
                    "comments"
                };
                let mut payload = json!({
                    "kind": kind,
                    "seriesId": if sid.is_empty() { jstr(args, "seriesId") } else { sid },
                    "videoId": if ep.is_empty() { jstr(args, "videoId") } else { ep },
                    "text": content,
                    "offsetMs": args.get("offsetMs").cloned().unwrap_or(json!(0)),
                    "durationMs": args.get("durationMs").cloned().unwrap_or(json!(0)),
                });
                if !reply_to.is_empty() {
                    payload["replyTarget"] = json!({"commentId": reply_to});
                }
                svc.publish_interaction(&payload)
            }
            "like_interaction" => svc.like_interaction(&json!({
                "kind": args.get("kind").and_then(Value::as_str).unwrap_or("comments"),
                "commentId": jstr(args, "comment_id"),
                "videoId": jstr(args, "video_id"),
                "liked": jbool(args, "liked", true),
            })),
            "delete_interaction" => svc.delete_interaction(&json!({
                "kind": args.get("kind").and_then(Value::as_str).unwrap_or("comments"),
                "commentId": jstr(args, "comment_id"),
            })),
            "delete_history" => {
                let ids: Vec<Value> = args
                    .get("series_ids")
                    .or_else(|| args.get("ids"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let value = match svc.delete_history(&ids) {
                    Ok(value) => value,
                    Err(error) => json!({"success": false, "error": error}),
                };
                Ok(normalize_delete_history_result(value))
            }
            "progress_sync" => {
                let enabled = jbool(args, "enabled", false);
                let status = svc.status();
                let aid = jstr(status.get("account").unwrap_or(&Value::Null), "id");
                match svc.set_progress_sync(&aid, enabled) {
                    Ok(mut v) => {
                        v["enabled"] = json!(enabled);
                        Ok(v)
                    }
                    Err(err) => Err(err),
                }
            }
            "upload_local_history" => {
                let status = svc.status();
                let aid = jstr(status.get("account").unwrap_or(&Value::Null), "id");
                let playback = {
                    let state = self.runtime.inner.lock().unwrap_or_else(|p| p.into_inner());
                    state.playback.clone()
                };
                let registry = self.runtime.series_list();
                let rows = hg_core::watch_history::list_history(&registry, &playback, false);
                let items: Vec<Value> = rows
                    .into_iter()
                    .map(|r| {
                        let idx = ji64(&r, "vid_index", 1);
                        let episodes = jarr(
                            &registry
                                .iter()
                                .find(|s| jstr(s, "series_id") == jstr(&r, "series_id"))
                                .cloned()
                                .unwrap_or(Value::Null),
                            "episodes",
                        );
                        let vid = episodes
                            .iter()
                            .find(|e| ji64(e, "vid_index", 0) == idx)
                            .map(|e| jstr(e, "vid"))
                            .unwrap_or_default();
                        json!({
                            "series_id": jstr(&r, "series_id"),
                            "series_title": jstr(&r, "series_title"),
                            "cover": jstr(&r, "cover"),
                            "vid_index": idx,
                            "item_id": vid,
                            "vid": vid,
                            "currentTime": crate::util::jf64(&r, "currentTime", 0.0),
                            "duration": crate::util::jf64(&r, "duration", 0.0),
                            "updatedAt": ji64(&r, "updatedAt", 0),
                        })
                    })
                    .collect();
                match svc.upload_local_history(&aid, &items) {
                    Ok(mut v) => {
                        v["message"] =
                            json!(format!("已上传 {} 部本机记录", ji64(&v, "uploaded", 0)));
                        Ok(v)
                    }
                    Err(err) => Err(err),
                }
            }
            _ => Ok(json!({"success": false, "error": format!("未知账号操作：{op}")})),
        };
        match result {
            Ok(mut v) => {
                if op == "qr_start" {
                    v["success"] = json!(true);
                } else if op == "qr_poll" {
                    let st = jstr(&v, "status");
                    if st == "pending" {
                        v["status"] = json!("waiting");
                        v["message"] = json!("请使用手机红果 App 扫描并确认");
                    } else if st == "expired" {
                        v["success"] = json!(false);
                        v["error"] = json!("二维码已过期，请重新获取");
                    } else if st == "cancelled" {
                        v["success"] = json!(false);
                        v["error"] = json!("扫码已取消，请重新获取二维码");
                    }
                } else if op == "sms_send" && jbool(&v, "success", false) {
                    if jstr(&v, "message").is_empty() {
                        v["message"] = json!(format!(
                            "验证码已发送，请稍候 {} 秒",
                            ji64(&v, "retryAfter", 60)
                        ));
                    }
                }
                v
            }
            Err(err) => json!({"success": false, "error": err}),
        }
    }

    fn move_favorite_with(&self, svc: &mut AccountService, args: &Value) -> Result<Value, String> {
        let sid = jstr(args, "series_id");
        let folder_id = jstr(args, "folder_id");
        let favs = svc.favorites()?;
        let rows = jarr(&favs, "results");
        let Some(row) = rows.into_iter().find(|r| jstr(r, "series_id") == sid) else {
            return Ok(json!({"success": false, "error": "收藏记录不存在"}));
        };
        let item_id = jstr(&row, "itemId");
        let memberships = jarr(&row, "folderMemberships");
        let membership = memberships
            .iter()
            .find(|m| jstr(m, "folderId") == folder_id)
            .or_else(|| memberships.first())
            .cloned()
            .unwrap_or_else(|| json!({}));
        let source_folder = jstr(&membership, "folderId");
        let content_type = membership
            .get("contentType")
            .and_then(Value::as_f64)
            .unwrap_or(1.0);
        let book_type = membership
            .get("bookType")
            .and_then(Value::as_f64)
            .unwrap_or(2.0);
        svc.move_favorite(&json!({
            "itemId": item_id,
            "sourceFolderId": source_folder,
            "targetFolderId": folder_id,
            "content_type": content_type,
            "book_type": book_type,
        }))
    }
}

impl Default for LiveBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl Backend for LiveBackend {
    fn app_info(&self) -> Value {
        json!({
            "version": "10.2.7",
            "appName": "红果短剧",
            "brand": "红果短剧",
            "preview": false,
            "platform": platform(),
            "dataDir": data_dir().display().to_string(),
            "configMode": "portable",
            "root": jstr(&self.settings_snapshot(), "root"),
            "backend": "live-rust"
        })
    }

    fn kv_get(&mut self, key: &str) -> Option<String> {
        self.runtime.kv_get(key)
    }

    fn kv_set(&mut self, key: &str, value: Option<&str>) {
        self.runtime.kv_set(key, value);
    }

    fn settings(&mut self) -> Value {
        self.settings_snapshot()
    }

    fn save_settings(&mut self, patch: &Value) -> Result<Value, String> {
        let current = self.settings_snapshot();
        let next = hg_core::settings::apply_editable_settings(
            &current,
            Some(patch),
            &self.proxy_config,
            platform(),
        )?;
        let previous_passthrough = jstr(&current, "mouse_passthrough_key");
        let next_passthrough = jstr(&next, "mouse_passthrough_key");
        if previous_passthrough != next_passthrough {
            let synced = self.sync_passthrough_key(&next_passthrough);
            if !jbool(&synced, "success", false) {
                let _ = self.sync_passthrough_key(&previous_passthrough);
                let error = jstr(&synced, "error");
                return Err(if error.is_empty() {
                    "快捷键设置失败".to_string()
                } else {
                    error
                });
            }
        }
        {
            let mut state = self.runtime.inner.lock().unwrap_or_else(|p| p.into_inner());
            state.settings = next.clone();
        }
        self.runtime.sync_queue_settings(&next);
        self.runtime.persist_settings(&next);
        sync_max_concurrent_transcodes(&next);
        self.runtime.log("settings.save".into());
        Ok(next)
    }

    fn browse_categories(&mut self) -> Value {
        hg_sources::discover::browse_categories()
    }

    fn browse_list(
        &mut self,
        source: &str,
        catalog_channel: &str,
        category: &str,
        genre: &str,
        page: i64,
        force_refresh: bool,
    ) -> Value {
        if self.is_offline() {
            return json!({
                "success": true,
                "items": [],
                "hasMore": false,
                "offline": true,
                "emptyMessage": "离线模式未加载在线片单",
            });
        }
        let settings = self.settings_snapshot();
        let channel = if source == "hongguo" && !catalog_channel.is_empty() {
            Some(catalog_channel)
        } else {
            None
        };
        let opts = hg_sources::discover::BrowseOptions {
            source: if source.is_empty() { "hongguo" } else { source },
            category,
            genre,
            page,
            force_refresh,
            catalog_channel: channel,
            catalog_scope: "default",
            allow_trusted_dns: false,
            proxy_startup_fallback: false,
        };
        hg_sources::discover::browse_list(&opts, Some(&settings))
    }

    fn search(&mut self, keyword: &str, source: &str, page: i64) -> Value {
        if self.is_offline() {
            return json!({
                "success": true,
                "items": [],
                "total": 0,
                "hasMore": false,
                "offline": true,
                "error": "离线模式下无法搜索在线片源",
            });
        }
        let settings = self.settings_snapshot();
        let transport = self.guarded_transport();
        if source.starts_with("custom:") {
            let sources = self.custom_sources();
            return hg_sources::custom::search_series_with(
                &hg_sources::custom::GuardedDirectTransport,
                &sources,
                keyword,
                source,
                page,
            );
        }
        let mut config = hg_sources::search::HongguoSearchConfig::default();
        if source.is_empty() || source == "hongguo" {
            let app_enabled = jbool(&settings, "search_app_enabled", false);
            config.app_search_enabled = app_enabled;
            if app_enabled {
                let svc = self.search_service();
                config.app_search = Some(Box::new(move |kw, pg| {
                    let mut guard = svc.lock().unwrap_or_else(|p| p.into_inner());
                    guard.search_app(kw, pg, None).map_err(|e| e.message)
                }));
            }
            let svc2 = self.search_service();
            config.new_releases = Some(Box::new(move |kw| {
                let new_kw = kw.to_string();
                let guard = svc2.lock().unwrap_or_else(|p| p.into_inner());
                guard.new_releases(&new_kw)
            }));
        }
        let deadline = Some(now_ms() + 20_000);
        let result = hg_sources::search::search_at_source_page_with(
            &transport,
            source,
            keyword,
            page,
            deadline,
            Some(&settings),
            None,
            &mut config,
        );
        result
    }

    fn search_suggestions(&mut self, keyword: &str) -> Vec<Value> {
        if self.is_offline() {
            return Vec::new();
        }
        let value = hg_sources::discovery::fetch_search_suggest(keyword);
        if !jbool(&value, "success", false) {
            return Vec::new();
        }
        jarr(&value, "items")
            .into_iter()
            .filter_map(|item| {
                let text = jstr(&item, "text");
                if text.is_empty() { None } else {
                    Some(json!({
                        "seriesId": jstr(&item, "seriesId"),
                        "text": text,
                        "subtitle": if jstr(&item, "subtitle").is_empty() { "搜索联想".to_string() } else { jstr(&item, "subtitle") },
                        "cover": jstr(&item, "cover"),
                        "kind": jstr(&item, "kind"),
                    }))
                }
            })
            .collect()
    }

    fn resolve_series(&mut self, input: &str) -> Result<Value, String> {
        let text = input.trim();
        if text.is_empty() {
            return Err("请输入红果短剧分享链接或剧集 ID".into());
        }
        let mode = self.proxy_mode();
        let resolved = hg_sources::discovery::resolve_share_link(text, |url| {
            let mut req = HttpRequest::get(url)
                .timeout_ms(10_000)
                .max_redirects(0)
                .max_bytes(256 * 1024);
            req.headers
                .insert("User-Agent".into(), "Mozilla/5.0 HongguoDrama".into());
            match hg_net::http::request(&mode, &req) {
                Ok(resp) => Ok(hg_sources::discovery::HttpResponse {
                    status: resp.status,
                    headers: resp.headers.into_iter().collect(),
                    data: String::new(),
                }),
                Err(e) => Err(e),
            }
        });
        let mut sid = if jbool(&resolved, "success", false) {
            jstr(&resolved, "seriesId")
        } else {
            String::new()
        };
        if sid.is_empty() {
            let maybe_prefixed = text.split(':').last().unwrap_or(text);
            if text.starts_with("xifan:")
                || text.starts_with("hema:")
                || text.starts_with("reelshort:")
                || text.starts_with("dramabox:")
                || text.starts_with("custom:")
            {
                sid = text.to_string();
            } else if maybe_prefixed.len() >= 6
                && maybe_prefixed.chars().all(|c| c.is_ascii_digit())
            {
                sid = maybe_prefixed.to_string();
            }
        }
        if sid.is_empty() {
            if let Some(pos) = text.find("series_id=") {
                sid = text[pos + 10..]
                    .split(|c: char| !c.is_ascii_digit())
                    .next()
                    .unwrap_or("")
                    .to_string();
            }
        }
        if sid.is_empty() {
            let kw = text.trim_matches('《').trim_matches('》');
            let searched = self.search(kw, "hongguo", 1);
            if jbool(&searched, "success", false) {
                if let Some(first) = jarr(&searched, "results").first().cloned() {
                    sid = jstr(&first, "series_id");
                }
            }
            if sid.is_empty() {
                return Err("未找到这部剧，请检查链接、剧名或剧集 ID".into());
            }
        }
        let mut detail = self.load_series_detail(&sid)?;
        let (resume_index, resume_time) = self.attach_local_episodes(&mut detail);
        if resume_index > 0 {
            detail["resume_index"] = json!(resume_index);
            detail["resume_time"] = json!(resume_time);
        }
        let vid_index = ji64(&resolved, "vidIndex", 0);
        if vid_index > 0 {
            detail["target_vid_index"] = json!(vid_index);
        }
        Ok(detail)
    }

    fn series_episodes(&mut self, series_id: &str) -> Result<Value, String> {
        let sid = series_id.trim();
        let clean = if sid.starts_with("xifan:")
            || sid.starts_with("hema:")
            || sid.starts_with("reelshort:")
            || sid.starts_with("dramabox:")
            || sid.starts_with("custom:")
        {
            sid.to_string()
        } else {
            sid.rsplit(':').next().unwrap_or(sid).to_string()
        };
        let mut detail = if let Some(cached) = self
            .runtime
            .series_list()
            .into_iter()
            .find(|s| jstr(s, "series_id") == clean)
        {
            if jarr(&cached, "episodes").is_empty() {
                self.load_series_detail(&clean)?
            } else {
                cached
            }
        } else {
            self.load_series_detail(&clean)?
        };
        let (resume_index, resume_time) = self.attach_local_episodes(&mut detail);
        if resume_index > 0 {
            detail["resume_index"] = json!(resume_index);
            detail["resume_time"] = json!(resume_time);
        }
        Ok(detail)
    }

    fn play_series(
        &mut self,
        series_id: &str,
        vid_index: i64,
        resume: bool,
    ) -> Result<Value, String> {
        let mut detail = self.series_episodes(series_id)?;
        if vid_index > 0 {
            detail["target_vid_index"] = json!(vid_index);
            if !resume {
                detail["resume_index"] = Value::Null;
                detail["resume_time"] = json!(0.0);
            }
        } else if !resume {
            detail["resume_index"] = Value::Null;
            detail["resume_time"] = json!(0.0);
        }
        Ok(detail)
    }

    fn resolve_episode_play(&mut self, series_id: &str, vid: &str, quality: &str) -> Value {
        let transport = self.guarded_transport();
        let sid_clean = if series_id.starts_with("xifan:")
            || series_id.starts_with("hema:")
            || series_id.starts_with("reelshort:")
            || series_id.starts_with("dramabox:")
            || series_id.starts_with("custom:")
        {
            series_id.to_string()
        } else {
            series_id
                .rsplit(':')
                .next()
                .unwrap_or(series_id)
                .to_string()
        };
        let result = if vid.starts_with("xifan:") {
            hg_sources::live_adapters::xifan_fetch_play_url_single_with(
                &transport,
                vid,
                Some(&sid_clean),
            )
        } else if vid.starts_with("hema:") {
            hg_sources::live_adapters::hema_fetch_play_url_single_with(
                &transport,
                vid,
                Some(&sid_clean),
            )
        } else if vid.starts_with("reelshort:") {
            hg_sources::live_adapters::reelshort_fetch_play_url_single_with(
                &transport,
                vid,
                Some(&sid_clean),
            )
        } else if vid.starts_with("dramabox:") {
            hg_sources::live_adapters::dramabox_fetch_play_url_single_with(
                &transport,
                vid,
                Some(&sid_clean),
            )
        } else if vid.starts_with("custom:") {
            hg_sources::custom::fetch_play_url_single(&self.custom_sources(), vid, Some(&sid_clean))
        } else {
            let settings = self.settings_snapshot();
            let mut options =
                match PlayUrlOptions::new(if quality.is_empty() { "auto" } else { quality }) {
                    Ok(o) => o,
                    Err(err) => return json!({"success": false, "url": null, "error": err}),
                };
            options.sid = Some(sid_clean.clone());
            options.content_type = "1004".into();
            options.prefer_h264 = jbool(&settings, "prefer_h264", false);
            options.allow_lower_quality =
                jbool(&settings, "download_allow_lower_quality", true) && options.quality != "auto";
            let codec = jstr(&settings, "download_codec");
            if codec == "h264" || codec == "hevc" {
                options.prefer_codec = codec;
            }
            let disabled: Vec<String> = jstr_list(&settings, "playback_disabled_sources");
            let mut order: Vec<String> = jstr_list(&settings, "playback_source_order")
                .into_iter()
                .filter(|id| !disabled.contains(id))
                .collect();
            if order.is_empty() {
                order = vec!["app_race".into(), "app".into(), "web".into()];
            }
            options.source_order = Some(order);
            let service = match self.source_service() {
                Ok(s) => s,
                Err(err) => return json!({"success": false, "url": null, "error": err}),
            };
            let mut guard = service.lock().unwrap_or_else(|p| p.into_inner());
            guard.fetch_play_url_single(vid, &options)
        };
        if jstr(&result, "url").is_empty() {
            let err = jstr(&result, "error");
            return json!({"success": false, "url": null, "error": if err.is_empty() { "未取得可播放的在线片源".into() } else { err }});
        }
        let mut out = result;
        out["success"] = json!(true);
        out["series_id"] = json!(sid_clean);
        out
    }

    fn public_details(
        &mut self,
        series_id: &str,
        episode_id: Option<&str>,
    ) -> Result<Value, String> {
        if self.is_offline() {
            return Err("离线模式下无法加载在线详情".into());
        }
        let sid = series_id.rsplit(':').next().unwrap_or(series_id);
        let vid = episode_id.unwrap_or("");
        let details = hg_sources::public_details::fetch_public_details(sid, vid, 50, true);
        if jbool(&details, "success", false) {
            Ok(details)
        } else {
            let err = jstr(&details, "error");
            Err(if err.is_empty() {
                "公开详情加载失败".into()
            } else {
                err
            })
        }
    }

    fn find_seasons(&mut self, series_id: &str, direction: &str) -> Result<Value, String> {
        if self.is_offline() {
            return Err("离线模式下无法搜索关联季".into());
        }
        let clean = series_id.rsplit(':').next().unwrap_or(series_id);
        let series = self
            .runtime
            .series_list()
            .into_iter()
            .find(|s| jstr(s, "series_id") == series_id || jstr(s, "series_id") == clean)
            .map(Ok)
            .unwrap_or_else(|| self.load_series_detail(series_id))?;
        let locals = self.runtime.series_list();
        let source = hg_sources::series_search::source_of(&jstr(&series, "series_id"))
            .unwrap_or("hongguo")
            .to_string();
        let settings = self.settings_snapshot();
        let search = |kw: &str, opts: &hg_sources::series_search::SearchOptions| -> Value {
            let transport = self.guarded_transport();
            let mut config = hg_sources::search::HongguoSearchConfig::default();
            config.fuzzy = opts.fuzzy;
            hg_sources::search::search_at_source_page_with(
                &transport,
                &source,
                kw,
                1,
                Some(opts.deadline as i64),
                Some(&settings),
                None,
                &mut config,
            )
        };
        let deadline = (now_ms() as u64) + 20_000;
        let result = hg_sources::series_search::find_series_sequels(
            &series,
            &locals,
            search,
            false,
            direction,
            deadline,
            || now_ms() as u64,
        );
        let results = jarr(&result, "results");
        let enriched: Vec<Value> = results
            .into_iter()
            .map(|item| {
                let sid = jstr(&item, "series_id");
                let full = self
                    .runtime
                    .series_list()
                    .into_iter()
                    .find(|s| jstr(s, "series_id") == sid)
                    .unwrap_or(Value::Null);
                let season = item.get("season").cloned().unwrap_or_else(|| {
                    hg_core::watch_history::season_title(&jstr(&item, "series_title"))
                        .get("season")
                        .cloned()
                        .unwrap_or(json!(1))
                });
                json!({
                    "series_id": sid,
                    "series_title": jstr(&item, "series_title"),
                    "cover": if jstr(&full, "cover").is_empty() { jstr(&item, "cover") } else { jstr(&full, "cover") },
                    "season": season,
                })
            })
            .collect();
        let mut out = json!({
            "success": jbool(&result, "success", true),
            "results": enriched,
            "atFirstSeason": jbool(&result, "atFirstSeason", false),
            "partial": jbool(&result, "partial", false),
            "error": jstr(&result, "error"),
            "localOnly": false,
        });
        if let Some(cands) = result.get("candidates") {
            out["candidates"] = cands.clone();
        }
        Ok(out)
    }

    fn danmaku(&mut self, series_id: &str, vid: &str, source: &str) -> Value {
        if source == "comments" && !self.is_offline() {
            let details = self
                .public_details(series_id, Some(vid))
                .unwrap_or(Value::Null);
            let items = jarr(
                details.pointer("/episode_reviews").unwrap_or(&Value::Null),
                "items",
            );
            return json!({
                "success": true,
                "source": "comments",
                "series_id": series_id,
                "episode_id": vid,
                "items": items,
                "total": items.len(),
                "notice": ""
            });
        }
        // Offline sidecar first when this episode is downloaded locally.
        if let Some(task) = self.runtime.snapshot_tasks().into_iter().find(|t| {
            jstr(t, "status") == "completed"
                && t.get("hongguoInfo")
                    .and_then(|i| i.get("vid"))
                    .and_then(Value::as_str)
                    == Some(vid)
        }) {
            let offline =
                hg_core::offline_extras::load_offline_extras(&jstr(&task, "savePath"), "danmaku");
            if let Some(dm) = offline.danmaku.filter(|v| !v.is_null()) {
                if jbool(&dm, "success", true) {
                    return dm;
                }
            }
        }
        if self.is_offline() {
            return json!({
                "success": false,
                "items": [],
                "error": "离线模式下无法加载在线弹幕",
            });
        }
        let result = hg_sources::danmaku::fetch_danmaku(&json!({
            "seriesId": series_id.rsplit(':').next().unwrap_or(series_id),
            "vid": vid,
            "limit": 3000,
            "fresh": false
        }));
        if jbool(&result, "success", false) {
            let mut out = result;
            let items = jarr(&out, "items");
            if items.is_empty() {
                out["notice"] = json!("本集暂无弹幕");
            }
            out["source"] = json!("official");
            out["series_id"] = json!(series_id);
            out["episode_id"] = json!(vid);
            out["total"] = json!(items.len());
            out
        } else {
            json!({
                "success": false,
                "source": "official",
                "series_id": series_id,
                "episode_id": vid,
                "items": [],
                "total": 0,
                "notice": "",
                "error": jstr(&result, "error"),
                "partial": jbool(&result, "partial", false),
                "truncated": jbool(&result, "truncated", false),
            })
        }
    }

    fn send_danmaku(&mut self, series_id: &str, vid: &str, text: &str) -> Result<Value, String> {
        self.send_danmaku_at(series_id, vid, text, 0, 0)
    }

    fn send_danmaku_at(
        &mut self,
        series_id: &str,
        vid: &str,
        text: &str,
        offset_ms: u64,
        duration_ms: u64,
    ) -> Result<Value, String> {
        let content = text.trim();
        if content.is_empty() {
            return Err("请输入弹幕内容".into());
        }
        if content.encode_utf16().count() > 50 {
            return Err("弹幕需为 1–50 字".into());
        }
        let mut guard = self.account_service();
        let Some(svc) = guard.as_mut() else {
            return Err("账号服务不可用".into());
        };
        if !jbool(&svc.status(), "signedIn", false) {
            return Err("发送弹幕失败，请先登录红果账号".into());
        }
        let res = svc
            .publish_interaction(&json!({
                "kind": "danmaku",
                "seriesId": series_id.rsplit(':').next().unwrap_or(series_id),
                "videoId": vid,
                "text": content,
                "offsetMs": offset_ms,
                "durationMs": duration_ms
            }))
            .map_err(|e| e)?;
        if jbool(&res, "success", false) {
            Ok(res)
        } else {
            Err(jstr(&res, "error"))
        }
    }

    fn record_playback(
        &mut self,
        series_id: &str,
        vid_index: i64,
        seconds: f64,
        duration: f64,
        ended: bool,
    ) -> Result<(), String> {
        self.runtime
            .record_playback(series_id, vid_index, seconds, duration, ended)?;
        // Report cloud progress when signed in and sync enabled.
        let mut guard = self.account_service();
        if let Some(svc) = guard.as_mut() {
            let status = svc.status();
            if jbool(&status, "signedIn", false) {
                let sync_id = jstr(status.get("progress").unwrap_or(&Value::Null), "syncId");
                if !sync_id.is_empty() {
                    let clean = series_id.rsplit(':').next().unwrap_or(series_id);
                    if let Some(series) = self
                        .runtime
                        .series_list()
                        .into_iter()
                        .find(|s| jstr(s, "series_id") == clean)
                    {
                        let report =
                            svc.report_progress(&sync_id, &series, vid_index, seconds, duration);
                        if let Some(v) = report {
                            self.runtime
                                .kv_set("hongguo:last-progress-report", Some(&v.to_string()));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn download_tasks(&mut self) -> Vec<Value> {
        self.runtime.snapshot_tasks()
    }

    fn download_action(&mut self, op: &str, args: &Value) -> Value {
        self.runtime.log(format!("download.{op}"));
        if op == "open_export_folder" {
            let dir_path = arg_first_str(args, "dirPath", "dir_path");
            return self
                .runtime
                .open_export_folder_with_shell(&dir_path, &self.shell);
        }
        self.runtime.download_action(op, args)
    }

    fn merge_tasks(&mut self) -> Vec<Value> {
        self.runtime.snapshot_merge_tasks()
    }

    fn merge_action(&mut self, op: &str, args: &Value) -> Value {
        self.runtime.log(format!("merge.{op}"));
        self.runtime.merge_action(op, args)
    }

    fn nas_export(
        &mut self,
        series_id: &str,
        quality: &str,
        create_folder: bool,
    ) -> Result<Value, String> {
        let title = self
            .runtime
            .series_list()
            .into_iter()
            .find(|s| jstr(s, "series_id") == series_id)
            .map(|s| jstr(&s, "series_title"))
            .unwrap_or_default();
        let prompt = if create_folder {
            format!("选择 NAS 导出目录（将新建《{}》文件夹）", title)
        } else {
            "选择 NAS 导出目录".to_string()
        };
        let dir = match self.shell.choose_directory(Some(&prompt)) {
            Ok(Some(path)) => path,
            Ok(None) => {
                return Ok(
                    json!({"success": false, "canceled": true, "error": "已取消选择 NAS 目录"}),
                )
            }
            Err(err) => return Err(err),
        };
        let result = self
            .runtime
            .nas_export(series_id, quality, create_folder, &dir)?;
        self.runtime.log("nas.export".into());
        Ok(result)
    }

    fn series_list(&mut self) -> Vec<Value> {
        self.runtime.series_list()
    }

    fn storage_usage(&mut self) -> Value {
        self.runtime.storage_usage()
    }

    fn history_rows(&mut self) -> Vec<Value> {
        let state = self.runtime.inner.lock().unwrap_or_else(|p| p.into_inner());
        hg_core::watch_history::list_history(&state.registry, &state.playback, true)
    }

    fn history_action(&mut self, op: &str, args: &Value) -> Value {
        self.runtime.log(format!("history.{op}"));
        match op {
            "refresh" | "check_item" | "acknowledge" | "remove" | "cleanup" | "mark_all" => {
                let target = jstr(args, "series_id");
                if op == "refresh" || op == "check_item" {
                    let scope = jstr(args, "scope");
                    let (sids, registry) = {
                        let state = self.runtime.inner.lock().unwrap_or_else(|p| p.into_inner());
                        let keys: Vec<String> = state
                            .playback
                            .as_object()
                            .map(|m| m.keys().cloned().collect())
                            .unwrap_or_default();
                        (keys, state.registry.clone())
                    };
                    let mut checked = 0usize;
                    let mut failed = 0usize;
                    for sid in sids {
                        if !target.is_empty() && sid != target {
                            continue;
                        }
                        let rec = {
                            let state =
                                self.runtime.inner.lock().unwrap_or_else(|p| p.into_inner());
                            state.playback.get(&sid).cloned().unwrap_or(Value::Null)
                        };
                        if target.is_empty() {
                            if !jbool(&rec, "watched", false) {
                                continue;
                            }
                            let family = hg_core::watch_history::season_title(
                                &registry
                                    .iter()
                                    .find(|s| jstr(s, "series_id") == sid)
                                    .map(|s| jstr(s, "series_title"))
                                    .unwrap_or_default(),
                            );
                            let season = family.get("season").and_then(Value::as_i64).unwrap_or(1);
                            if scope == "latest" && season < 2 {
                                continue;
                            }
                            if scope == "unfinished" && ji64(&rec, "completedEpisode", 0) > 0 {
                                continue;
                            }
                        }
                        let Some(series) = registry
                            .iter()
                            .find(|s| jstr(s, "series_id") == sid)
                            .cloned()
                        else {
                            failed += 1;
                            continue;
                        };
                        let old = self
                            .runtime
                            .inner
                            .lock()
                            .ok()
                            .and_then(|s| s.playback.get(&sid).cloned())
                            .unwrap_or(Value::Null);
                        let mut next = hg_core::watch_history::apply_episode_update(
                            &old,
                            &series,
                            &series,
                            now_ms() as f64,
                        );
                        let seqs = hg_core::watch_history::find_sequels(&series, &registry, 0);
                        if let Some(obj) = next.as_object_mut() {
                            if !seqs.is_empty() {
                                obj.insert("sequels".into(), Value::Array(seqs.into_iter().map(|s| json!({"series_id": jstr(&s, "series_id"), "series_title": jstr(&s, "series_title")})).collect()));
                            }
                            obj.insert("lastSequelCheckError".into(), json!(""));
                        }
                        {
                            let mut state =
                                self.runtime.inner.lock().unwrap_or_else(|p| p.into_inner());
                            if let Some(map) = state.playback.as_object_mut() {
                                map.insert(sid.clone(), next);
                            }
                        }
                        checked += 1;
                    }
                    let playback = {
                        let state = self.runtime.inner.lock().unwrap_or_else(|p| p.into_inner());
                        state.playback.clone()
                    };
                    self.runtime.persist_playback(playback.clone());
                    let rows = hg_core::watch_history::list_history(&registry, &playback, true);
                    if !target.is_empty() {
                        let row = rows
                            .into_iter()
                            .find(|r| jstr(r, "series_id") == target)
                            .unwrap_or(Value::Null);
                        return json!({"success": true, "checked": checked > 0, "error": "", "row": row});
                    }
                    return json!({"success": true, "checked": checked, "failed": failed, "remaining": 0});
                }
                match op {
                    "acknowledge" => {
                        let sid = jstr(args, "series_id");
                        let snapshot = args.get("snapshot");
                        let mut state =
                            self.runtime.inner.lock().unwrap_or_else(|p| p.into_inner());
                        let old = state.playback.get(&sid).cloned().unwrap_or(Value::Null);
                        let next = hg_core::watch_history::acknowledge(&old, snapshot);
                        if let Some(map) = state.playback.as_object_mut() {
                            map.insert(sid, next);
                        }
                        let playback = state.playback.clone();
                        drop(state);
                        self.runtime.persist_playback(playback);
                        return json!({"success": true});
                    }
                    "remove" => {
                        let sid = jstr(args, "series_id");
                        let mut state =
                            self.runtime.inner.lock().unwrap_or_else(|p| p.into_inner());
                        if let Some(map) = state.playback.as_object_mut() {
                            map.remove(&sid);
                        }
                        let playback = state.playback.clone();
                        drop(state);
                        self.runtime.persist_playback(playback);
                        return json!({"success": true});
                    }
                    "cleanup" => {
                        let mode = jstr(args, "mode");
                        let mut state =
                            self.runtime.inner.lock().unwrap_or_else(|p| p.into_inner());
                        let rows = hg_core::watch_history::list_history(
                            &state.registry,
                            &state.playback,
                            false,
                        );
                        let mut removed = 0usize;
                        for row in rows {
                            let sid = jstr(&row, "series_id");
                            let remove = match mode.as_str() {
                                "completed" => jbool(&row, "completed", false),
                                "all" | "clear" => true,
                                "low" => jbool(&row, "hasHigherSeason", false),
                                _ => false,
                            };
                            if remove {
                                if let Some(map) = state.playback.as_object_mut() {
                                    map.remove(&sid);
                                }
                                removed += 1;
                            }
                        }
                        let playback = state.playback.clone();
                        drop(state);
                        self.runtime.persist_playback(playback);
                        return json!({"success": true, "removed": removed});
                    }
                    _ => return json!({"success": true}),
                }
            }
            _ => json!({"success": false, "error": format!("未知观看记录操作：{op}")}),
        }
    }

    fn account_status(&mut self) -> Value {
        self.account_result("status", &json!({}))
    }

    fn account_action(&mut self, op: &str, args: &Value) -> Value {
        self.runtime.log(format!("account.{op}"));
        self.account_result(op, args)
    }

    fn local_library(&mut self) -> Value {
        let raw = self.runtime.kv_get(local_library::STORAGE_KEY);
        let snapshot = local_library::read_local_library(raw.as_deref());
        let items: Vec<Value> = snapshot.items.iter().map(|i| i.to_json()).collect();
        json!({"items": items, "error": snapshot.error})
    }

    fn local_action(&mut self, op: &str, args: &Value) -> Value {
        let raw = self.runtime.kv_get(local_library::STORAGE_KEY);
        let snapshot = local_library::read_local_library(raw.as_deref());
        let previous = snapshot.items;
        let items_json = |items: &[local_library::LocalSeries]| -> Vec<Value> {
            items.iter().map(|i| i.to_json()).collect()
        };
        match op {
            "save" => {
                let sid = jstr(args, "series_id");
                let title = jstr(args, "title");
                let published = args.get("published_at");
                let favorite = args.get("favorite").and_then(Value::as_bool);
                let cover = jstr_at(args, "cover");
                let liked = args.get("liked_episode_ids");
                match local_library::save_local_series(
                    &previous,
                    &sid,
                    &title,
                    published,
                    favorite,
                    cover.as_deref(),
                    liked,
                ) {
                    Ok(items) => {
                        self.runtime.kv_set(
                            local_library::STORAGE_KEY,
                            Some(&local_library::serialize_library(&items)),
                        );
                        json!({"success": true, "items": items_json(&items)})
                    }
                    Err(failure) => {
                        json!({"success": false, "error": failure.error, "items": items_json(&failure.items)})
                    }
                }
            }
            "remove" => {
                let sid = jstr(args, "series_id");
                let items = local_library::remove_local_series(&previous, &sid);
                self.runtime.kv_set(
                    local_library::STORAGE_KEY,
                    Some(&local_library::serialize_library(&items)),
                );
                json!({"success": true, "items": items_json(&items)})
            }
            "toggle_favorite" => {
                let sid = jstr(args, "series_id");
                let title = jstr(args, "title");
                let existing = previous.iter().find(|i| i.id == sid);
                let next_fav = !existing.map(|i| i.favorite).unwrap_or(false);
                let cover = existing.map(|i| i.cover.clone()).unwrap_or_default();
                match local_library::save_local_series(
                    &previous,
                    &sid,
                    &title,
                    None,
                    Some(next_fav),
                    if cover.is_empty() {
                        None
                    } else {
                        Some(cover.as_str())
                    },
                    None,
                ) {
                    Ok(items) => {
                        self.runtime.kv_set(
                            local_library::STORAGE_KEY,
                            Some(&local_library::serialize_library(&items)),
                        );
                        json!({"success": true, "favorite": next_fav, "items": items_json(&items)})
                    }
                    Err(failure) => {
                        json!({"success": false, "error": failure.error, "items": items_json(&failure.items)})
                    }
                }
            }
            "toggle_episode_like" => {
                let sid = jstr(args, "series_id");
                let title = jstr(args, "title");
                let episode_id = jstr(args, "episode_id");
                let existing = previous.iter().find(|i| i.id == sid);
                let mut ids = existing
                    .map(|i| i.liked_episode_ids.clone())
                    .unwrap_or_default();
                if ids.iter().any(|id| id == &episode_id) {
                    ids.retain(|id| id != &episode_id);
                } else if !episode_id.is_empty() {
                    ids.push(episode_id);
                }
                let cover = existing.map(|i| i.cover.clone()).unwrap_or_default();
                match local_library::save_local_series(
                    &previous,
                    &sid,
                    &title,
                    None,
                    None,
                    if cover.is_empty() {
                        None
                    } else {
                        Some(cover.as_str())
                    },
                    Some(&json!(ids)),
                ) {
                    Ok(items) => {
                        self.runtime.kv_set(
                            local_library::STORAGE_KEY,
                            Some(&local_library::serialize_library(&items)),
                        );
                        json!({"success": true, "items": items_json(&items)})
                    }
                    Err(failure) => {
                        json!({"success": false, "error": failure.error, "items": items_json(&failure.items)})
                    }
                }
            }
            _ => json!({"success": false, "error": format!("未知本机收藏操作：{op}")}),
        }
    }

    fn announcement_action(&mut self, op: &str, args: &Value) -> Value {
        match op {
            "preferences" => {
                json!({"success": true, "preferences": self.announcement.get_announcement_preferences()})
            }
            "set_preferences" => {
                json!({"success": true, "preferences": self.announcement.set_announcement_preferences(args)})
            }
            "current" => self.announcement.get_current_announcement(),
            "check" => {
                if self.is_offline() {
                    return json!({
                        "announcement": null,
                        "offline": true,
                        "error": "离线模式下无法检查公告",
                    });
                }
                self.announcement.check_announcements(Some(args))
            }
            "acknowledge" => self.announcement.acknowledge_announcement(args),
            "dismiss" => self.announcement.dismiss_announcement(args),
            _ => json!({"success": false, "error": format!("未知公告操作：{op}")}),
        }
    }

    fn update_action(&mut self, op: &str, args: &Value) -> Value {
        let enabled = jbool(&self.settings_snapshot(), "app_updates_enabled", true);
        match op {
            "status" => {
                let support = self.update_service.app_update_support();
                let release = self.update_service.latest_release();
                let installer = if platform() == "win32" {
                    self.win_updater
                        .lock()
                        .ok()
                        .and_then(|g| g.as_ref().map(|w| w.get_state()))
                        .unwrap_or_else(|| self.update_installer.get_state())
                } else {
                    self.update_installer.get_state()
                };
                let installed_version = installer.get("version").cloned().unwrap_or(Value::Null);
                let version_matches = release
                    .as_ref()
                    .map(|r| installed_version.as_str() == Some(r.version.as_str()))
                    .unwrap_or(false);
                let has_update = release.is_some()
                    && (!jbool(&installer, "downloaded", false) || !version_matches);
                json!({
                    "success": true,
                    "currentVersion": "10.2.7",
                    "downloadPageUrl": hg_core::update::DOWNLOAD_PAGE_URL,
                    "hasUpdate": has_update,
                    "version": release.as_ref().map(|r| r.version.clone()).unwrap_or_default(),
                    "url": release.as_ref().map(|r| r.url.clone()).unwrap_or_default(),
                    "checking": installer.get("status").and_then(Value::as_str) == Some("checking"),
                    "downloading": installer.get("status").and_then(Value::as_str) == Some("downloading"),
                    "downloaded": jbool(&installer, "downloaded", false),
                    "installing": installer.get("status").and_then(Value::as_str) == Some("installing"),
                    "percent": ji64(&installer, "percent", 0),
                    "checked": self.update_service.latest_release().is_some(),
                    "error": jstr(&installer, "error"),
                    "supported": jbool(&support, "supported", false),
                    "message": if !jbool(&support, "supported", false) { jstr(&support, "reason") } else if has_update { format!("发现新版本 v{}", release.as_ref().map(|r| r.version.as_str()).unwrap_or("")) } else if self.update_service.latest_release().is_some() { "当前已是最新版本".to_string() } else { String::new() },
                })
            }
            "check" => {
                if !enabled {
                    return json!({"success": false, "error": "自动检测更新已关闭，可在设置中开启后保存。"});
                }
                if self.is_offline() {
                    let mut status = self.update_action("status", &json!({}));
                    status["offline"] = json!(true);
                    return status;
                }
                let check = self.update_service.check_app_update();
                if !jstr(&check, "error").is_empty() {
                    let mut status = self.update_action("status", &json!({}));
                    status["success"] = json!(false);
                    status["error"] = json!(jstr(&check, "error"));
                    status
                } else {
                    self.update_action("status", &json!({}))
                }
            }
            "download" => {
                let status = self.update_action("status", &json!({}));
                if !jbool(&status, "hasUpdate", false) {
                    return json!({"success": false, "error": "请先检查更新"});
                }
                let version = jstr(&status, "version");
                if platform() == "win32" {
                    let updater = self.win_updater_instance();
                    let result = updater.download(&version);
                    if !jbool(&result, "success", false) {
                        return json!({"success": false, "error": jstr(&result, "error")});
                    }
                    return json!({"success": true, "status": self.update_action("status", &json!({}))});
                }
                let installer = self.update_installer.clone();
                let v = version.clone();
                let _ = std::thread::Builder::new()
                    .name("hg-update-dl".into())
                    .spawn(move || {
                        let _ = installer.download(&v);
                    });
                json!({"success": true, "status": self.update_action("status", &json!({}))})
            }
            "tick" => {
                if platform() == "win32"
                    && self
                        .win_updater
                        .lock()
                        .ok()
                        .and_then(|g| g.as_ref().map(|w| w.get_state()))
                        .is_some()
                {
                    self.update_action("status", &json!({}))
                } else {
                    self.update_action("status", &json!({}))
                }
            }
            "cancel" => {
                if platform() == "win32" {
                    if let Some(w) = self
                        .win_updater
                        .lock()
                        .ok()
                        .and_then(|g| g.as_ref().cloned())
                    {
                        let _ = w.cancel();
                    }
                } else {
                    let _ = self.update_installer.cancel();
                }
                json!({"success": true, "status": self.update_action("status", &json!({}))})
            }
            "install" => {
                let status = self.update_action("status", &json!({}));
                if !jbool(&status, "downloaded", false) {
                    return json!({"success": false, "error": "更新尚未下载完成"});
                }
                if platform() == "win32" {
                    let updater = self.win_updater_instance();
                    let result = updater.install();
                    if !jbool(&result, "success", false) {
                        return json!({"success": false, "error": jstr(&result, "error")});
                    }
                    return json!({"success": true, "status": self.update_action("status", &json!({}))});
                }
                let result = self.update_installer.install();
                if !jbool(&result, "success", false) {
                    return json!({"success": false, "error": jstr(&result, "error")});
                }
                json!({"success": true, "status": self.update_action("status", &json!({}))})
            }
            "open" => self.update_service.open_app_update(),
            "open_download_page" => self.update_service.open_download_page(),
            "dismiss" => {
                let version = jstr(args, "version");
                self.runtime
                    .kv_set("hongguo:update-dismissed:v1", Some(&version));
                json!({"success": true})
            }
            _ => json!({"success": false, "error": format!("未知更新操作：{op}")}),
        }
    }

    fn diagnostics_action(&mut self, op: &str, args: &Value) -> Value {
        let sqlite = || -> Option<Arc<hg_core::sqlite_store::SqliteStore>> { None };
        let _ = sqlite;
        let sqlite_status = self.sqlite_status_value();
        match op {
            "status" => {
                let report = self
                    .runtime
                    .kv_get(LAST_DIAGNOSTIC_KEY)
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .unwrap_or_else(|| json!({}));
                let hevc = self
                    .runtime
                    .kv_get(HEVC_CACHE_KEY)
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .unwrap_or(Value::Null);
                let stats = self
                    .runtime
                    .kv_get(STREAM_STATS_KEY)
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .unwrap_or_else(|| json!({}));
                let pending = self.pending_items();
                let fingerprint = self.fingerprint_value();
                let backend = self
                    .runtime
                    .kv_get(SOFTWARE_BACKEND_KEY)
                    .unwrap_or_else(|| "auto".into());
                json!({
                    "success": true,
                    "report": report,
                    "hevcCache": hevc,
                    "streamStats": stats,
                    "sqliteStatus": sqlite_status,
                    "pending": pending,
                    "fingerprint": fingerprint,
                    "softwareBackend": backend,
                })
            }
            "diagnose" => {
                let ffmpeg = crate::live_runtime::ffmpeg_tool("ffmpeg");
                let env: HashMap<String, String> = std::env::vars().collect();
                let input = hg_core::diagnostics::DiagnoseInput {
                    env,
                    settings: self.settings_snapshot(),
                    gpu_status: json!({"available": true, "hardware_acceleration": "auto"}),
                    ffmpeg_info: Some(
                        json!({"available": Path::new(&ffmpeg).exists(), "path": ffmpeg}),
                    ),
                    hevc_cache: self
                        .runtime
                        .kv_get(HEVC_CACHE_KEY)
                        .and_then(|s| serde_json::from_str::<Value>(&s).ok()),
                    stream_stats: self
                        .runtime
                        .kv_get(STREAM_STATS_KEY)
                        .and_then(|s| serde_json::from_str::<Value>(&s).ok()),
                    sqlite_status: Some(sqlite_status.clone()),
                };
                let report = hg_core::diagnostics::diagnose_local_play(input, |host, port| {
                    hg_core::diagnostics::probe_tcp_port(host, port, 250)
                });
                let value = serde_json::to_value(&report).unwrap_or_else(|_| json!({}));
                self.runtime
                    .kv_set(LAST_DIAGNOSTIC_KEY, Some(&value.to_string()));
                json!({"success": true, "report": value})
            }
            "fix_proxy" => {
                let mut env: HashMap<String, String> = std::env::vars().collect();
                let settings = self.settings_snapshot();
                let rt = Arc::clone(&self.runtime);
                let save = move |next: &Value| {
                    if let Ok(mut state) = rt.inner.lock() {
                        state.settings = next.clone();
                    }
                    rt.persist_settings(next);
                };
                let result = hg_core::diagnostics::fix_loopback_proxy(
                    &mut env,
                    &settings,
                    |host, port| hg_core::diagnostics::probe_tcp_port(host, port, 250),
                    Some(&save),
                    None::<&fn(&Value)>,
                );
                json!({"success": result.success, "switchedToDirect": result.switched_to_direct, "actions": result.actions})
            }
            "firewall" => {
                let shell = ShellService::new(Arc::new(CommandShellBackend::current_platform()));
                let open = |url: &str| -> Result<(), String> {
                    let mut req = HttpRequest::get(url);
                    let _ = &mut req;
                    let backend = CommandShellBackend::current_platform();
                    use hg_desktop::shell::ShellBackend;
                    backend.open_external(url)
                };
                match hg_core::diagnostics::open_firewall_settings(platform(), Some(&open), None) {
                    Ok(v) => {
                        json!({"success": v.success, "unsupported": v.unsupported.unwrap_or(false), "message": v.message})
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "relink" => {
                let (root, settings) = {
                    let state = self.runtime.inner.lock().unwrap_or_else(|p| p.into_inner());
                    (jstr(&state.settings, "root"), state.settings.clone())
                };
                let custom = args.get("dir").and_then(Value::as_str);
                let mut tasks = self.runtime.snapshot_tasks();
                let dirs = if let Some(dir) = custom.filter(|d| !d.trim().is_empty()) {
                    vec![PathBuf::from(dir.trim())]
                } else {
                    let mut collected = vec![PathBuf::from(&root)];
                    for t in &tasks {
                        if let Some(d) = t
                            .get("customDir")
                            .and_then(Value::as_str)
                            .filter(|d| !d.trim().is_empty())
                        {
                            collected.push(PathBuf::from(d.trim()));
                        }
                    }
                    collected
                };
                let registry = self.runtime.series_list();
                let merge_tasks = self.runtime.snapshot_merge_tasks();
                let scanned = hg_download::cleanup::scan_download_directories(
                    &root, &tasks, &settings, &registry,
                )
                .len();
                let relinked = hg_download::cleanup::relink_downloads(&mut tasks, &dirs);
                let _ = merge_tasks;
                let missing = tasks
                    .iter()
                    .filter(|t| jstr(t, "status") != "completed" && jstr(t, "savePath").is_empty())
                    .count();
                let mut state = self.runtime.inner.lock().unwrap_or_else(|p| p.into_inner());
                state.queue.tasks = tasks;
                let snapshot = state.queue.serializable_tasks();
                drop(state);
                self.runtime.persist_tasks(&snapshot);
                json!({
                    "success": true,
                    "scannedFiles": scanned,
                    "intact": scanned.saturating_sub(missing),
                    "relinked": relinked.relinked,
                    "missing": missing
                })
            }
            "rotate_fingerprint" => {
                let rotations = ji64(&self.fingerprint_value(), "rotations", 0) + 1;
                let device = hg_sources::app_runtime::rotate_device_profile();
                hg_sources::app_runtime::reset_playback_state();
                hg_sources::hongguo::clear_response_cache();
                hg_sources::app_race_runtime::reset_app_race_source();
                if let Ok(mut guard) = self.runtime.inner.lock() {
                    if let Some(service) = guard.source_service.as_ref() {
                        let mut svc = service.lock().unwrap_or_else(|p| p.into_inner());
                        svc.reset_playback_identity(true);
                        svc.race.reset();
                    }
                    if guard.source_service.is_some() {
                        let mut fresh = SourceService::new(Arc::new(GuardedTransport::default()));
                        for _ in 0..hg_media::playback_device::DEVICE_PROFILES.len() {
                            if fresh.device.current_device_profile().id == device.id {
                                break;
                            }
                            fresh.device.rotate_device_profile();
                        }
                        guard.source_service = Some(Arc::new(Mutex::new(fresh)));
                    }
                    guard.queue.clear_source_backoff();
                    guard.fingerprint_rotations = rotations;
                    hg_sources::danmaku::set_device_identity(None, None);
                }
                let profile = json!({
                    "id": device.id,
                    "label": format!(
                        "{} {} (Android {})",
                        device.device_brand, device.device_model, device.os_version
                    ),
                    "deviceModel": device.device_model,
                    "deviceBrand": device.device_brand,
                    "osVersion": device.os_version,
                    "rotations": rotations,
                });
                self.runtime
                    .kv_set(FINGERPRINT_KEY, Some(&profile.to_string()));
                json!({
                    "success": true,
                    "profile": profile,
                    "totalProfiles": hg_sources::app_runtime::DEVICE_PROFILES.len(),
                    "rotations": rotations,
                })
            }
            "detect_hardware_encoders" => {
                let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
                let ffmpeg = crate::live_runtime::ffmpeg_tool("ffmpeg");
                if !force {
                    if let Ok(cache) = self.hardware_detect_cache.lock() {
                        if let Some(detection) = cache.get(&ffmpeg) {
                            return hardware_detection_json(detection, true);
                        }
                    }
                }
                let detection = detect_hardware_encoders(Some(&ffmpeg), platform());
                if let Ok(mut cache) = self.hardware_detect_cache.lock() {
                    cache.insert(ffmpeg, detection.clone());
                }
                hardware_detection_json(&detection, false)
            }
            "hevc_get" => {
                let cache = self
                    .runtime
                    .kv_get(HEVC_CACHE_KEY)
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .unwrap_or(Value::Null);
                json!({"success": true, "cache": cache})
            }
            "hevc_set" => {
                let entry = hg_desktop::diagnostics::normalize_hevc_entry(
                    args.get("entry").or_else(|| args.get("cache")),
                    now_ms(),
                );
                if let Some(e) = &entry {
                    self.runtime.kv_set(HEVC_CACHE_KEY, Some(&e.to_string()));
                } else {
                    self.runtime.kv_set(HEVC_CACHE_KEY, None);
                }
                json!({"success": true, "cache": entry})
            }
            "reset_hevc" => {
                self.runtime.kv_set(HEVC_CACHE_KEY, None);
                json!({"success": true, "cache": Value::Null})
            }
            "media_stream_stats" => {
                let stats = self
                    .runtime
                    .kv_get(STREAM_STATS_KEY)
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .unwrap_or_else(|| json!({}));
                json!({"success": true, "stats": stats})
            }
            "sqlite_status" => json!({"success": true, "status": sqlite_status}),
            "pending_list" => json!({"success": true, "items": self.pending_items()}),
            "pending_flush" => {
                let items = self.pending_items();
                let count = items.len();
                let rt = Arc::clone(&self.runtime);
                let flushed = {
                    let sqlite = self.sqlite_clone();
                    match sqlite {
                        Some(store) => {
                            let service = PendingSyncService::new(store);
                            let mut result = service.flush_default();
                            // Any non-progress pending items that cannot be synced stay queued.
                            let remaining = rt.kv_get("__pending_remaining");
                            let _ = remaining;
                            if !jbool(&result, "success", false) {
                                result = json!({"success": true, "total": count, "synced": 0, "failed": count, "pendingCount": count});
                            }
                            result
                        }
                        None => {
                            json!({"success": true, "total": count, "synced": 0, "failed": count, "pendingCount": count})
                        }
                    }
                };
                flushed
            }
            "backend_get" => {
                let backend = self
                    .runtime
                    .kv_get(SOFTWARE_BACKEND_KEY)
                    .unwrap_or_else(|| "auto".into());
                json!({"success": true, "backend": backend})
            }
            "backend_set" => {
                let backend = jstr(args, "backend");
                if !matches!(backend.as_str(), "auto" | "wasm" | "native") {
                    return json!({"success": false, "error": "不支持的软件解码后端"});
                }
                self.runtime.kv_set(SOFTWARE_BACKEND_KEY, Some(&backend));
                json!({"success": true, "backend": backend})
            }
            _ => json!({"success": false, "error": format!("未知诊断操作：{op}")}),
        }
    }

    fn source_pack_action(&mut self, op: &str, args: &Value) -> Value {
        match op {
            "status" => {
                let service = self
                    .source_pack
                    .lock()
                    .ok()
                    .and_then(|g| g.as_ref().map(|s| s.status()))
                    .unwrap_or_else(hg_desktop::source_pack::source_pack_unavailable);
                let settings = self.settings_snapshot();
                let mut status = service;
                status["sourceOrder"] = settings
                    .get("playback_source_order")
                    .cloned()
                    .unwrap_or_else(|| json!(["app_race", "app", "web"]));
                status["defaultSourceOrder"] = json!(["app_race", "app", "web"]);
                status["disabledSources"] = settings
                    .get("playback_disabled_sources")
                    .cloned()
                    .unwrap_or(json!([]));
                status["probes"] = {
                    let state = self.runtime.inner.lock().unwrap_or_else(|p| p.into_inner());
                    state.source_probes.clone()
                };
                json!({"success": true, "status": status})
            }
            "set_enabled" => {
                let enabled = args.get("enabled").and_then(Value::as_bool) != Some(false);
                let res = self
                    .source_pack
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .as_ref()
                    .map(|s| s.set_enabled(enabled))
                    .unwrap_or_else(hg_desktop::source_pack::source_pack_unavailable);
                if jbool(&res, "success", false) {
                    json!({"success": true, "status": res, "message": if enabled { "已开启自动取源" } else { "已关闭自动取源" }})
                } else {
                    res
                }
            }
            "check" => {
                let force = jbool(args, "force", true);
                let res = self
                    .source_pack
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .as_ref()
                    .map(|s| s.check(force))
                    .unwrap_or_else(hg_desktop::source_pack::source_pack_unavailable);
                let ok = jbool(&res, "success", true) && jstr(&res, "error").is_empty();
                let message = if jbool(&res, "updated", false) {
                    "已更新动态取源策略"
                } else if jbool(&res, "upToDate", false) {
                    "当前已是最新策略"
                } else if jbool(&res, "suppressed", false) {
                    "当前策略仍在抑制期"
                } else if !jstr(&res, "error").is_empty() {
                    ""
                } else {
                    "取源策略检查完成"
                };
                let mut out = json!({"success": ok, "status": res, "message": message});
                if !ok && !jstr(&res, "error").is_empty() {
                    out["error"] = json!(jstr(&res, "error"));
                }
                out
            }
            "rollback" => {
                let res = self
                    .source_pack
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .as_ref()
                    .map(|s| s.rollback())
                    .unwrap_or_else(hg_desktop::source_pack::source_pack_unavailable);
                let ok = jbool(&res, "success", false);
                let mut out = json!({"success": ok, "status": res, "message": if ok { "已回滚到上一版取源策略" } else { "" }});
                if !ok {
                    out["error"] = json!(jstr(&res, "error"));
                }
                out
            }
            "set_order" => {
                let order = args.get("order").cloned().unwrap_or_else(|| json!([]));
                match self.save_settings(&json!({"playback_source_order": order})) {
                    Ok(settings) => {
                        let order = jstr_list(&settings, "playback_source_order");
                        json!({"success": true, "sourceOrder": order, "disabledSources": jstr_list(&settings, "playback_disabled_sources")})
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "set_disabled" => {
                let disabled = args.get("disabled").cloned().unwrap_or_else(|| json!([]));
                match self.save_settings(&json!({"playback_disabled_sources": disabled})) {
                    Ok(settings) => {
                        json!({"success": true, "sourceOrder": jstr_list(&settings, "playback_source_order"), "disabledSources": jstr_list(&settings, "playback_disabled_sources")})
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "test_source" => {
                let id = jstr(args, "id");
                let started = now_ms();
                let probe = if id == "custom"
                    || id.starts_with("custom:")
                    || id == "hongguo"
                    || id == "app"
                    || id == "app_race"
                    || id == "web"
                {
                    let vid_arg = jstr(args, "vid");
                    let series_id_arg = jstr(args, "series_id");
                    let resolved_sample = if vid_arg.is_empty() {
                        self.pick_playback_test_sample(&id)
                    } else {
                        Some(json!({"seriesId": series_id_arg, "vid": vid_arg}))
                    };
                    if let Some(sample) = resolved_sample {
                        let res = self.resolve_episode_play(
                            &jstr(&sample, "seriesId"),
                            &jstr(&sample, "vid"),
                            &jstr(args, "quality"),
                        );
                        if jbool(&res, "success", false) {
                            json!({"id": id, "status": "ok", "quality": jstr(&res, "quality"), "elapsedMs": now_ms() - started, "error": ""})
                        } else {
                            json!({"id": id, "status": "failed", "quality": "", "elapsedMs": now_ms() - started, "error": jstr(&res, "error")})
                        }
                    } else {
                        json!({"id": id, "status": "failed", "quality": "", "elapsedMs": now_ms() - started, "error": "无法获取测试剧集样本，请检查网络连接"})
                    }
                } else {
                    let settings = self.settings_snapshot();
                    let opts = hg_sources::discover::BrowseOptions {
                        source: &id,
                        category: "real-drama",
                        genre: "",
                        page: 1,
                        force_refresh: true,
                        catalog_channel: None,
                        catalog_scope: "default",
                        allow_trusted_dns: false,
                        proxy_startup_fallback: false,
                    };
                    let result = hg_sources::discover::browse_list(&opts, Some(&settings));
                    if jbool(&result, "success", false) {
                        json!({"id": id, "status": "ok", "quality": format!("{} 部", jarr(&result, "results").len()), "elapsedMs": now_ms() - started, "error": ""})
                    } else {
                        json!({"id": id, "status": "failed", "quality": "", "elapsedMs": now_ms() - started, "error": jstr(&result, "error")})
                    }
                };
                {
                    let mut state = self.runtime.inner.lock().unwrap_or_else(|p| p.into_inner());
                    if let Some(obj) = state.source_probes.as_object_mut() {
                        obj.insert(id, probe.clone());
                    }
                }
                json!({"success": jstr(&probe, "status") == "ok", "probe": probe})
            }
            _ => json!({"success": false, "error": format!("未知取源操作：{op}")}),
        }
    }

    fn proxy_action(&mut self, op: &str, args: &Value) -> Value {
        let settings = self.settings_snapshot();
        match op {
            "status" => {
                let resolved = self.proxy_config.resolve(Some(&settings));
                let enabled = jbool(&settings, "proxy_enabled", false);
                let mode = jstr(&settings, "proxy_mode");
                let text = if !enabled {
                    "未启用（所有请求直连）".to_string()
                } else if mode == "direct" {
                    "已开启但模式为「强制直连」".to_string()
                } else if mode == "custom" {
                    let host = jstr(&settings, "proxy_host");
                    let port = ji64(&settings, "proxy_port", 0);
                    if host.trim().is_empty() {
                        "已开启，但未填写代理地址".to_string()
                    } else {
                        format!("{}:{}", host.trim(), port)
                    }
                } else {
                    "接口/下载跟随启动环境，浏览器跟随系统".to_string()
                };
                let password_set = !jstr(&settings, "proxy_password").is_empty()
                    || jbool(&settings, "proxy_password_set", false);
                json!({"success": true, "enabled": enabled, "mode": mode, "text": text, "url": resolved.url, "passwordSet": password_set})
            }
            "validate" | "test" => {
                let draft = args.get("draft").cloned().unwrap_or_else(|| args.clone());
                if let Err(err) = self.proxy_config.validate_draft(Some(&draft)) {
                    return json!({"success": false, "error": err});
                }
                let resolved = self.proxy_config.resolve(Some(&draft));
                let via = match resolved.url.as_deref() {
                    Some(url) => url::Url::parse(url)
                        .ok()
                        .and_then(|u| {
                            u.host_str()
                                .map(|h| format!("{h}:{}", u.port().unwrap_or(80)))
                        })
                        .unwrap_or_else(|| "(直连)".into()),
                    None => "(直连)".into(),
                };
                let started = now_ms();
                let mode = proxy_mode(&self.proxy_config, &draft);
                let mut req = HttpRequest::get(&self.proxy_config.test_url());
                req.timeout_ms = 6000;
                req.max_redirects = 3;
                req.max_bytes = 64 * 1024;
                match hg_net::http::request(&mode, &req) {
                    Ok(resp) => {
                        json!({"success": true, "via": via, "elapsedMs": now_ms() - started, "message": format!("代理连通性正常（HTTP {}）", resp.status)})
                    }
                    Err(err) => json!({"success": false, "error": format!("代理测试失败：{err}")}),
                }
            }
            "save" => {
                let draft = args.get("draft").cloned().unwrap_or_else(|| args.clone());
                if let Err(err) = self.proxy_config.validate_draft(Some(&draft)) {
                    return json!({"success": false, "error": err});
                }
                match self.save_settings(&draft) {
                    Ok(settings) => {
                        json!({"success": true, "settings": hg_core::settings::settings_for_renderer(&settings)})
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            _ => json!({"success": false, "error": format!("未知代理操作：{op}")}),
        }
    }

    fn custom_action(&mut self, op: &str, args: &Value) -> Value {
        let sources = self.custom_sources();
        match op {
            "list" => json!({"success": true, "sources": sources}),
            "save" => {
                let draft = json!({
                    "id": args.get("id").cloned().unwrap_or(Value::Null),
                    "name": args.get("name").cloned().unwrap_or(Value::Null),
                    "url": args.get("url").cloned().unwrap_or(Value::Null),
                    "enabled": args.get("enabled").cloned().unwrap_or(json!(true)),
                });
                match hg_sources::custom_import::validate_source(&draft) {
                    Ok(validated) => {
                        let raw_id = jstr(args, "id");
                        let raw_id = raw_id
                            .strip_prefix("custom:")
                            .unwrap_or(&raw_id)
                            .to_string();
                        let id = if raw_id.is_empty() {
                            format!("custom:{}", local_uuid(now_ms()))
                        } else {
                            format!("custom:{raw_id}")
                        };
                        let entry = json!({"id": id, "name": validated.name, "url": validated.url, "enabled": validated.enabled});
                        let mut next = sources;
                        if let Some(pos) = next.iter().position(|s| jstr(s, "id") == id) {
                            next[pos] = entry.clone();
                        } else {
                            next.push(entry.clone());
                        }
                        self.save_custom_sources(next.clone());
                        json!({"success": true, "source": entry, "sources": next})
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "delete" => {
                let id = jstr(args, "id");
                let mut next = sources;
                next.retain(|s| jstr(s, "id") != id);
                self.save_custom_sources(next.clone());
                json!({"success": true, "sources": next})
            }
            "toggle" => {
                let id = jstr(args, "id");
                let enabled = jbool(args, "enabled", true);
                let mut next = sources;
                for s in next.iter_mut() {
                    if jstr(s, "id") == id {
                        s["enabled"] = json!(enabled);
                    }
                }
                self.save_custom_sources(next.clone());
                json!({"success": true, "sources": next})
            }
            "test" => {
                let draft =
                    json!({"name": jstr(args, "name"), "url": jstr(args, "url"), "enabled": true});
                let result = hg_sources::custom::test_custom_source(&draft, &sources);
                if jbool(&result, "success", false) {
                    json!({
                        "success": true,
                        "count": ji64(&result, "count", 0),
                        "genres": result.get("genres").cloned().unwrap_or(json!([])),
                        "message": format!("目录连接成功，返回 {} 部。", ji64(&result, "count", 0))
                    })
                } else {
                    result
                }
            }
            "import_plan" => {
                let text = jstr(args, "text");
                match hg_sources::custom_import::plan_custom_source_import(&text, &sources, 50) {
                    Ok(plan) => {
                        if let Ok(mut state) = self.runtime.inner.lock() {
                            state.last_custom_plan = Some(plan.clone());
                        }
                        json!({"success": true, "plan": plan})
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "import_fetch" => {
                let url_text = jstr(args, "url");
                match hg_sources::custom::fetch_custom_source_plan_live(&url_text, &sources) {
                    Ok(value) => {
                        let plan = value.get("preview").cloned().unwrap_or_else(|| json!({}));
                        let label = jstr(&value, "sourceLabel");
                        if let Ok(mut state) = self.runtime.inner.lock() {
                            state.last_custom_plan = Some(plan.clone());
                        }
                        json!({"success": true, "plan": plan, "sourceLabel": label})
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "import_commit" => {
                let plan = args.get("plan").cloned().unwrap_or(Value::Null);
                let selected: Vec<String> = jstr_list(args, "urls");
                let enabled = jbool(args, "enabled", true);
                let incoming: Vec<Value> = jarr(&plan, "items")
                    .into_iter()
                    .filter(|item| selected.is_empty() || selected.contains(&jstr(item, "url")))
                    .collect();
                let counter = std::sync::Mutex::new(now_ms());
                match hg_sources::custom_import::commit_custom_source_import(
                    &sources,
                    &incoming,
                    enabled,
                    50,
                    || {
                        let mut c = counter.lock().unwrap_or_else(|p| p.into_inner());
                        *c += 1;
                        format!("custom:{}", local_uuid(*c))
                    },
                ) {
                    Ok(committed) => {
                        let next = committed
                            .get("nextSources")
                            .cloned()
                            .unwrap_or_else(|| json!([]));
                        self.save_custom_sources(next.as_array().cloned().unwrap_or_default());
                        json!({
                            "success": true,
                            "sources": next,
                            "addedCount": committed.get("addedCount").cloned().unwrap_or(json!(0)),
                            "duplicateCount": committed.get("duplicateCount").cloned().unwrap_or(json!(0)),
                            "invalidCount": committed.get("invalidCount").cloned().unwrap_or(json!(0)),
                            "overflowCount": committed.get("overflowCount").cloned().unwrap_or(json!(0)),
                        })
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "export" => {
                let text = hg_sources::custom_import::serialize_custom_sources_for_export(
                    &sources,
                    &format_date_iso(now_ms()),
                );
                json!({"success": true, "text": text, "count": sources.len()})
            }
            _ => json!({"success": false, "error": format!("未知自定义源操作：{op}")}),
        }
    }

    fn desktop_action(&mut self, op: &str, args: &Value) -> Value {
        let mut state = self.desktop_state.lock().unwrap_or_else(|p| p.into_inner());
        let persist = |rt: &LiveRuntime, state: &Value| {
            rt.kv_set(DESKTOP_STATE_KEY, Some(&state.to_string()));
        };
        match op {
            "boss_key_get" => {
                let saved = self
                    .runtime
                    .kv_get(BOSS_KEY_STATE_KEY)
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .unwrap_or_else(
                        || json!({"enabled": false, "accelerator": "CommandOrControl+Shift+H"}),
                    );
                let registered = self
                    .boss_registered
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone();
                let error = self
                    .boss_error
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone();
                json!({
                    "success": true,
                    "enabled": jbool(&saved, "enabled", false),
                    "accelerator": jstr(&saved, "accelerator"),
                    "registered": !registered.is_empty(),
                    "error": error
                })
            }
            "boss_key_set" => {
                let enabled = jbool(args, "enabled", false);
                let accelerator = jstr(args, "accelerator");
                match hg_core::boss_key::normalize_boss_key(enabled, &accelerator, platform()) {
                    Ok(config) => {
                        if config.enabled {
                            let passthrough_key = {
                                let registered = self.passthrough_registered_key();
                                if registered.is_empty() {
                                    self.configured_passthrough_key()
                                } else {
                                    registered
                                }
                            };
                            if !passthrough_key.is_empty()
                                && accelerators_conflict(
                                    &config.accelerator,
                                    &passthrough_key,
                                    platform(),
                                )
                            {
                                return json!({
                                    "success": false,
                                    "error": "该快捷键与鼠标穿透快捷键冲突，请换一组按键"
                                });
                            }
                        }
                        let previous = {
                            let mut reg = self
                                .boss_registered
                                .lock()
                                .unwrap_or_else(|p| p.into_inner());
                            std::mem::take(&mut *reg)
                        };
                        if let Some(backend) = self
                            .boss_backend
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .clone()
                        {
                            if !previous.is_empty()
                                && (!config.enabled || previous != config.accelerator)
                            {
                                backend.unregister(&previous);
                            }
                        }
                        if config.enabled {
                            let callback = self.boss_toggle_callback();
                            let result = match self.shortcut_backend() {
                                Some(backend) => backend.register(&config.accelerator, callback),
                                None => Err("当前系统不支持全局老板键注册".into()),
                            };
                            match result {
                                Ok(()) => {
                                    *self
                                        .boss_registered
                                        .lock()
                                        .unwrap_or_else(|p| p.into_inner()) =
                                        config.accelerator.clone();
                                    *self.boss_error.lock().unwrap_or_else(|p| p.into_inner()) =
                                        String::new();
                                }
                                Err(err) => {
                                    *self.boss_error.lock().unwrap_or_else(|p| p.into_inner()) =
                                        err.clone();
                                    return json!({"success": false, "error": err});
                                }
                            }
                        } else {
                            self.boss_hidden.store(false, Ordering::SeqCst);
                            *self.boss_error.lock().unwrap_or_else(|p| p.into_inner()) =
                                String::new();
                        }
                        let value =
                            json!({"enabled": config.enabled, "accelerator": config.accelerator});
                        self.runtime
                            .kv_set(BOSS_KEY_STATE_KEY, Some(&value.to_string()));
                        let registered = !self
                            .boss_registered
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .is_empty();
                        json!({
                            "success": true,
                            "enabled": config.enabled,
                            "accelerator": config.accelerator,
                            "registered": registered,
                            "error": ""
                        })
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "select_folder" | "choose_directory" => {
                let title = args.get("title").and_then(Value::as_str);
                match self.shell.choose_directory(title) {
                    Ok(Some(path)) => json!({"success": true, "path": path}),
                    Ok(None) => json!({"success": false, "canceled": true, "error": "未选择目录"}),
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "open_external" => self.shell.open_external_url(&jstr(args, "url")),
            "copy" => self.shell.copy_text(&jstr(args, "text")),
            "share_link" => {
                let generated = hg_sources::discovery::generate_share_link(
                    &jstr(args, "series_id"),
                    &jstr(args, "series_title"),
                    ji64(args, "vid_index", 0),
                );
                if jbool(&generated, "success", false) {
                    let copy = args.get("copy").and_then(Value::as_bool).unwrap_or(true);
                    if copy {
                        let copied = self.shell.copy_text(&jstr(&generated, "text"));
                        let mut out = generated;
                        out["copied"] = json!(jbool(&copied, "success", false));
                        out
                    } else {
                        generated
                    }
                } else {
                    generated
                }
            }
            "window_layout" => {
                let layout = jstr(args, "layout");
                let next = if layout == "portrait" {
                    "landscape"
                } else {
                    "portrait"
                };
                state["windowLayout"] = json!(next);
                persist(&self.runtime, &state);
                json!({"success": true, "mode": next})
            }
            "stealth_mode" => {
                let enabled = jbool(args, "enabled", false);
                state["stealthMode"] = json!(enabled);
                persist(&self.runtime, &state);
                json!({"success": true, "stealthMode": enabled})
            }
            "always_on_top" => {
                let enabled = jbool(args, "enabled", false);
                state["alwaysOnTop"] = json!(enabled);
                persist(&self.runtime, &state);
                json!({"success": true, "alwaysOnTop": enabled})
            }
            "opacity" => {
                let value = args
                    .get("value")
                    .and_then(Value::as_f64)
                    .unwrap_or(1.0)
                    .clamp(0.2, 1.0);
                state["opacity"] = json!(value);
                persist(&self.runtime, &state);
                json!({"success": true, "opacity": value})
            }
            "set_mouse_passthrough" | "toggle_mouse_passthrough" => {
                let current =
                    jbool(&state, "passthrough", false) || jbool(&state, "mousePassthrough", false);
                let enabled = if op == "toggle_mouse_passthrough" {
                    !current
                } else {
                    jbool(args, "enabled", false)
                };
                if enabled && self.passthrough_registered_key().is_empty() {
                    let configured = self.configured_passthrough_key();
                    if !configured.is_empty() {
                        let _ = self.register_passthrough_shortcut(&configured);
                    }
                }
                state["passthrough"] = json!(enabled);
                state["mousePassthrough"] = json!(enabled);
                persist(&self.runtime, &state);
                let registered = self.passthrough_registered_key();
                let key = if registered.is_empty() {
                    self.configured_passthrough_key()
                } else {
                    registered
                };
                json!({
                    "success": true,
                    "enabled": enabled,
                    "key": key,
                    "shortcutRegistered": !self.passthrough_registered_key().is_empty()
                })
            }
            "get_mouse_passthrough" => {
                let registered = self.passthrough_registered_key();
                let key = if registered.is_empty() {
                    self.configured_passthrough_key()
                } else {
                    registered
                };
                json!({
                    "success": true,
                    "enabled": jbool(&state, "passthrough", false) || jbool(&state, "mousePassthrough", false),
                    "key": key,
                    "shortcutRegistered": !self.passthrough_registered_key().is_empty()
                })
            }
            "set_mouse_passthrough_key" => {
                let key = args
                    .get("key")
                    .or_else(|| args.get("accelerator"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let persist_key = args.get("persist").and_then(Value::as_bool).unwrap_or(true);
                let result = self.sync_passthrough_key(key);
                if !jbool(&result, "success", false) {
                    return result;
                }
                if persist_key {
                    let normalized = jstr(&result, "key");
                    if let Err(err) =
                        self.persist_settings_patch(&json!({"mouse_passthrough_key": normalized}))
                    {
                        let previous = self.configured_passthrough_key();
                        let _ = self.sync_passthrough_key(&previous);
                        return json!({"success": false, "error": err});
                    }
                }
                result
            }
            "sync_mouse_passthrough_key" => {
                let key = args
                    .get("key")
                    .or_else(|| args.get("accelerator"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                self.sync_passthrough_key(key)
            }
            "keep_awake" => {
                let enabled = jbool(args, "enabled", false);
                let result = self.power.set_keep_awake(enabled);
                if jbool(&result, "success", false) {
                    state["keepAwake"] = json!(enabled);
                    persist(&self.runtime, &state);
                }
                result
            }
            "boss_toggle" => {
                let hidden = self.boss_hidden.fetch_xor(true, Ordering::SeqCst);
                let hidden = !hidden;
                json!({"success": true, "hidden": hidden})
            }
            "zoom" => {
                let current = crate::util::jf64(&self.settings_snapshot(), "ui_zoom", 1.0);
                let direction = jstr(args, "direction");
                match hg_core::window_layout::save_window_zoom(Some(current), &direction) {
                    Ok(zoom) => {
                        state["zoom"] = json!(zoom);
                        persist(&self.runtime, &state);
                        json!({"success": true, "zoom": zoom})
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "state" | "get_state" => {
                let mut out = state.clone();
                out["success"] = json!(true);
                out["bossHidden"] = json!(self.boss_hidden.load(Ordering::SeqCst));
                out["keepAwake"] = json!(self.power.is_active());
                out
            }
            "hide_to_tray" => {
                state["hiddenToTray"] = json!(true);
                persist(&self.runtime, &state);
                json!({"success": true})
            }
            "show_main_window" => {
                state["hiddenToTray"] = json!(false);
                state["passthrough"] = json!(false);
                state["mousePassthrough"] = json!(false);
                self.boss_hidden.store(false, Ordering::SeqCst);
                persist(&self.runtime, &state);
                json!({"success": true})
            }
            "cast_discover" => match self.casting.discover() {
                Ok(devices) => json!({"success": true, "devices": devices}),
                Err(err) => json!({"success": false, "error": err}),
            },
            "cast_start" => {
                let url = jstr(args, "url");
                let path = jstr(args, "path");
                let title = jstr(args, "title");
                let media = if !path.is_empty() {
                    hg_media::casting::CastMedia::from_file(&path).with_title(&title)
                } else if !url.is_empty() {
                    match hg_net::http::request(
                        &self.proxy_mode(),
                        &HttpRequest::get(&url)
                            .timeout_ms(60_000)
                            .max_bytes(512 * 1024 * 1024),
                    ) {
                        Ok(resp) => {
                            hg_media::casting::CastMedia::from_buffer(resp.body).with_title(&title)
                        }
                        Err(err) => return json!({"success": false, "error": err}),
                    }
                } else {
                    return json!({"success": false, "error": "没有可投屏的本地文件或片源"});
                };
                match self.casting.start(&jstr(args, "device_id"), media) {
                    Ok(v) => v,
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "cast_control" => match self.casting.control(&jstr(args, "action")) {
                Ok(()) => json!({"success": true, "status": self.casting.status()}),
                Err(err) => json!({"success": false, "error": err}),
            },
            "cast_status" => json!({"success": true, "status": self.casting.status()}),
            "cast_close" => {
                self.casting.close();
                json!({"success": true})
            }
            "prepare_group_movie" => {
                let result = self.runtime.prepare_group_movie(args);
                drop(state);
                result
            }
            "release_group_movie" => {
                let id = arg_first_str(args, "id", "requestId");
                drop(state);
                self.runtime.release_group_movie(&id)
            }
            _ => json!({"success": false, "error": format!("未知桌面操作：{op}")}),
        }
    }

    fn action_log(&self) -> Vec<String> {
        self.runtime
            .inner
            .lock()
            .map(|s| s.action_log.clone())
            .unwrap_or_default()
    }
}

impl Drop for LiveBackend {
    fn drop(&mut self) {
        let _ = self.power.set_keep_awake(false);
        self.web_login.close();
        self.runtime.cancel_active_text_exports();
        let _ = self.runtime.clear_group_movies();
        let registered = self
            .boss_registered
            .lock()
            .map(|mut r| std::mem::take(&mut *r))
            .unwrap_or_default();
        let passthrough = self
            .passthrough_registered
            .lock()
            .map(|mut r| std::mem::take(&mut *r))
            .unwrap_or_default();
        if let Ok(backend) = self.boss_backend.lock() {
            if let Some(backend) = backend.as_ref() {
                if !registered.is_empty() {
                    backend.unregister(&registered);
                }
                if !passthrough.is_empty() {
                    backend.unregister(&passthrough);
                }
            }
        }
    }
}

impl LiveBackend {
    fn sqlite_clone(&self) -> Option<Arc<hg_core::sqlite_store::SqliteStore>> {
        // SqliteStore is not Clone; open a fresh writer on the same db path for
        // pending-sync orchestration.
        let path = data_dir().join(hg_core::sqlite_store::DB_FILENAME);
        if !path.exists() {
            return None;
        }
        hg_core::sqlite_store::SqliteStore::open(&data_dir(), None)
            .ok()
            .map(Arc::new)
    }

    fn pending_items(&self) -> Vec<Value> {
        match self.sqlite_clone() {
            Some(store) => store.list_pending("").iter().map(|i| i.to_json()).collect(),
            None => Vec::new(),
        }
    }

    fn sqlite_status_value(&self) -> Value {
        match self.sqlite_clone() {
            Some(store) => {
                let s = store.get_status();
                json!({
                    "success": true,
                    "enabled": true,
                    "healthy": s.healthy,
                    "integrityOk": s.integrity_ok,
                    "repaired": s.repaired,
                    "backupPath": s.backup_path,
                    "message": s.message,
                    "pendingCount": s.pending_count,
                    "path": s.db_path,
                    "closed": s.closed,
                })
            }
            None => {
                json!({"success": true, "enabled": false, "healthy": false, "message": "SQLite 未启用"})
            }
        }
    }

    fn fingerprint_value(&self) -> Value {
        self.runtime
            .kv_get(FINGERPRINT_KEY)
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or_else(|| json!({"label": "默认设备", "rotations": 0}))
    }

    fn pick_playback_test_sample(&mut self, source_id: &str) -> Option<Value> {
        if self.is_offline() {
            return None;
        }
        let allow_web_token = source_id == "web";
        let now = now_ms();
        let cached = {
            let numeric = self
                .playback_test_sample
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            let web = if allow_web_token {
                self.playback_web_test_sample
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone()
            } else {
                None
            };
            cached_playback_test_sample(numeric.as_ref(), web.as_ref(), allow_web_token, now)
        };
        if let Some(sample) = cached {
            return Some(sample);
        }
        let settings = self.settings_snapshot();
        let allow_trusted_dns = self.proxy_config.resolve(Some(&settings)).mode == "direct";
        let loaders: [(&str, Option<&str>, bool); 3] = [
            ("hot-drama", None, false),
            ("real-drama", None, false),
            ("hot-drama", Some("web"), allow_trusted_dns),
        ];
        let mut candidates: Vec<Value> = Vec::new();
        for (category, channel, trusted) in loaders {
            let options = hg_sources::discover::BrowseOptions {
                source: "hongguo",
                category,
                genre: "",
                page: 1,
                force_refresh: false,
                catalog_channel: channel,
                catalog_scope: "default",
                allow_trusted_dns: trusted,
                proxy_startup_fallback: false,
            };
            let result = hg_sources::discover::browse_list(&options, Some(&settings));
            candidates = jarr(&result, "results")
                .into_iter()
                .filter(|item| is_numeric_playback_series_id(&jstr(item, "series_id")))
                .take(5)
                .collect();
            if !candidates.is_empty() {
                break;
            }
        }
        for candidate in candidates {
            let sid = jstr(&candidate, "series_id");
            let episodes = resolve_playback_test_episodes(
                allow_web_token,
                || self.load_series_detail(&sid),
                || {
                    hg_sources::hongguo::fetch_episode_list_from_web_with_deadline(
                        &self.guarded_transport(),
                        &sid,
                        Some(now_ms() + 10_000),
                    )
                },
            );
            let Some((vid, numeric)) = pick_playback_test_vid(&episodes, allow_web_token) else {
                continue;
            };
            let sample = json!({
                "seriesId": sid,
                "vid": vid,
                "expiresAt": now + PLAYBACK_TEST_SAMPLE_TTL_MS,
            });
            let mut slot = if numeric {
                self.playback_test_sample
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
            } else {
                self.playback_web_test_sample
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
            };
            *slot = Some(sample.clone());
            return Some(sample);
        }
        None
    }

    fn win_updater_instance(&self) -> WinPortableUpdater {
        if let Ok(mut guard) = self.win_updater.lock() {
            if let Some(existing) = guard.clone() {
                return existing;
            }
            let env: HashMap<String, String> = std::env::vars().collect();
            let rt_enabled = Arc::clone(&self.runtime);
            let exec_path = std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            let updater = WinPortableUpdater::new_with_context(
                WinPortableUpdaterOptions {
                    http: Arc::new(ReqwestUpdateHttpClient::new(ProxyMode::System)),
                    current_version: "10.2.7".into(),
                    is_enabled: Box::new(move || {
                        jbool(
                            &rt_enabled.snapshot_settings_for_closure(),
                            "app_updates_enabled",
                            true,
                        )
                    }),
                    install_blocker: Box::new(|| String::new()),
                    emit: Box::new(|_| {}),
                    env,
                    pid: std::process::id(),
                    platform: platform().to_string(),
                    quit_app: Arc::new(|| std::process::exit(0)),
                    runner: Arc::new(hg_desktop::system::SystemCommandRunner),
                    relaunch: true,
                    temp_dir: data_dir().join("updates"),
                    now_ms: Box::new(now_ms),
                },
                exec_path,
                current_parent_pid(),
            );
            *guard = Some(updater.clone());
            return updater;
        }
        unreachable!()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hg_account::http::{
        AccountHttpTransport as TestAccountHttpTransport, HttpRequest as TestAccountHttpRequest,
        HttpResponse as TestAccountHttpResponse, TransportError as TestAccountTransportError,
    };
    use hg_core::store::SafeStorage as TestSafeStorageTrait;

    static BACKEND_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn backend_test_guard() -> std::sync::MutexGuard<'static, ()> {
        BACKEND_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner())
    }

    struct MemorySafeStorage;
    impl TestSafeStorageTrait for MemorySafeStorage {
        fn is_encryption_available(&self) -> bool {
            true
        }
        fn selected_storage_backend(&self) -> Option<String> {
            Some("test-keyring".into())
        }
        fn encrypt_string(&self, plaintext: &str) -> Result<Vec<u8>, String> {
            Ok(plaintext.as_bytes().to_vec())
        }
        fn decrypt_string(&self, ciphertext: &[u8]) -> Result<String, String> {
            Ok(String::from_utf8_lossy(ciphertext).into_owned())
        }
    }

    struct DeleteHistoryMockTransport {
        rows: Arc<Mutex<Vec<Value>>>,
    }

    impl TestAccountHttpTransport for DeleteHistoryMockTransport {
        fn send(
            &self,
            request: &TestAccountHttpRequest,
        ) -> Result<TestAccountHttpResponse, TestAccountTransportError> {
            let ok = |body: Value| {
                Ok(TestAccountHttpResponse {
                    status: 200,
                    headers: HashMap::new(),
                    body: body.to_string().into_bytes(),
                })
            };
            let url = request.url.as_str();
            if url.contains("/passport/account/info/v2/") {
                return ok(json!({
                    "code": 0,
                    "data": {"user_id_str": "1234567890123456789", "name": "测试账号"}
                }));
            }
            if url.contains("/read_history/list/") {
                let rows = self.rows.lock().unwrap_or_else(|p| p.into_inner()).clone();
                return ok(json!({"code": 0, "data": {"data_list": rows}}));
            }
            if url.contains("/read_progress/list/") {
                return ok(json!({"code": 0, "data": {"video_data": []}}));
            }
            if url.contains("/read_history/update/") {
                let text = request
                    .body
                    .as_deref()
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                let marker = "\"book_id\":";
                let mut ids: Vec<String> = Vec::new();
                let mut rest = text.as_str();
                while let Some(pos) = rest.find(marker) {
                    let after = &rest[pos + marker.len()..];
                    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
                    if !digits.is_empty() {
                        ids.push(digits.clone());
                    }
                    rest = &rest[pos + marker.len() + digits.len()..];
                }
                let mut rows = self.rows.lock().unwrap_or_else(|p| p.into_inner());
                rows.retain(|row| !ids.contains(&jstr(row, "book_id")));
                return ok(json!({"code": 0, "data": null}));
            }
            Err(TestAccountTransportError::code(
                "UNEXPECTED",
                format!("Unexpected account request: {url}"),
            ))
        }
    }

    #[test]
    fn live_backend_local_actions_work_without_demo_backend() {
        let _guard = backend_test_guard();
        let dir = std::env::temp_dir().join(format!(
            "hg-live-backend-test-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut backend = LiveBackend::with_data_dir(dir.clone());
        let info = backend.app_info();
        assert_eq!(jstr(&info, "version"), "10.2.7");

        let saved = backend
            .save_settings(&json!({"download_quality": "1080p", "tray_enabled": true}))
            .unwrap();
        assert_eq!(jstr(&saved, "download_quality"), "1080p");

        let top = backend.desktop_action("always_on_top", &json!({"enabled": true}));
        assert_eq!(top.get("success"), Some(&Value::Bool(true)));
        let state = backend.desktop_action("state", &json!({}));
        assert_eq!(state.get("alwaysOnTop"), Some(&Value::Bool(true)));
        let opacity = backend.desktop_action("opacity", &json!({"value": 0.75}));
        assert_eq!(opacity.get("success"), Some(&Value::Bool(true)));
        let boss = backend.desktop_action(
            "boss_key_set",
            &json!({"enabled": false, "accelerator": "CommandOrControl+Shift+H"}),
        );
        assert_eq!(boss.get("success"), Some(&Value::Bool(true)));

        let diag = backend.diagnostics_action("status", &json!({}));
        assert_eq!(diag.get("success"), Some(&Value::Bool(true)));
        assert!(backend.download_tasks().is_empty());
        assert!(backend.merge_tasks().is_empty());
        let account = backend.account_status();
        assert_eq!(account.get("signedIn"), Some(&Value::Bool(false)));
        let custom = backend.custom_action("list", &json!({}));
        assert_eq!(custom.get("success"), Some(&Value::Bool(true)));

        drop(backend);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_backend_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hg-live-backend-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn web_login_poll_result_state_machine_covers_all_events() {
        let idle = web_login_poll_result(None, false, |_| unreachable!());
        assert_eq!(idle["success"], true);
        assert_eq!(idle["status"], "idle");
        assert_eq!(idle["open"], false);

        let pending = web_login_poll_result(None, true, |_| unreachable!());
        assert_eq!(pending["success"], true);
        assert_eq!(pending["status"], "pending");
        assert_eq!(pending["open"], true);

        let signed = web_login_poll_result(
            Some(WebLoginEvent::CookiesCaptured("sessionid=abc".into())),
            true,
            |cookie| {
                assert_eq!(cookie, "sessionid=abc");
                Ok(json!({
                    "success": true,
                    "account": {"id": "42", "nickname": "demo"},
                    "storageWarning": "disk"
                }))
            },
        );
        assert_eq!(signed["success"], true);
        assert_eq!(signed["status"], "signed-in");
        assert_eq!(signed["account"]["id"], "42");
        assert_eq!(signed["storageWarning"], "disk");

        let rejected = web_login_poll_result(
            Some(WebLoginEvent::CookiesCaptured("bad".into())),
            true,
            |_| Err("登录态无效".into()),
        );
        assert_eq!(rejected["success"], false);
        assert_eq!(rejected["status"], "error");
        assert_eq!(rejected["error"], "登录态无效");

        let closed = web_login_poll_result(Some(WebLoginEvent::Closed), false, |_| unreachable!());
        assert_eq!(closed["success"], true);
        assert_eq!(closed["status"], "closed");
        assert_eq!(closed["open"], false);

        let errored = web_login_poll_result(
            Some(WebLoginEvent::Error("browser missing".into())),
            false,
            |_| unreachable!(),
        );
        assert_eq!(errored["success"], false);
        assert_eq!(errored["status"], "error");
        assert_eq!(errored["error"], "browser missing");
        assert_eq!(errored["open"], false);
    }

    #[test]
    fn live_backend_web_login_poll_and_cancel_actions() {
        let _guard = backend_test_guard();
        let dir = temp_backend_dir("weblogin");
        let shortcuts: Arc<dyn GlobalShortcutBackend> =
            Arc::new(hg_desktop::boss_key::MemoryShortcutBackend::default());
        let mut backend = LiveBackend::with_data_dir_and_shortcuts(dir.clone(), Some(shortcuts));

        let poll = backend.account_action("poll_web_login", &json!({}));
        assert_eq!(poll["success"], true);
        assert_eq!(poll["status"], "idle");
        assert_eq!(poll["open"], false);

        let cancel = backend.account_action("cancel_web_login", &json!({}));
        assert_eq!(cancel["success"], true);
        assert_eq!(cancel["open"], false);

        drop(backend);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn global_shortcuts_register_passthrough_and_reject_boss_conflicts() {
        let _guard = backend_test_guard();
        let dir = temp_backend_dir("shortcuts");
        let memory = Arc::new(hg_desktop::boss_key::MemoryShortcutBackend::default());
        let factory: Arc<dyn GlobalShortcutBackend> = memory.clone();
        let mut backend = LiveBackend::with_data_dir_and_shortcuts(dir.clone(), Some(factory));

        let boss = backend.desktop_action(
            "boss_key_set",
            &json!({"enabled": true, "accelerator": "CommandOrControl+Shift+H"}),
        );
        assert_eq!(boss["success"], true, "{boss}");
        assert_eq!(boss["registered"], true);
        assert!(memory.is_registered("Control+Shift+H"));

        let conflict = backend.desktop_action(
            "set_mouse_passthrough_key",
            &json!({"key": "CommandOrControl+Shift+H"}),
        );
        assert_eq!(conflict["success"], false);
        assert!(jstr(&conflict, "error").contains("冲突"));

        let set = backend.desktop_action(
            "set_mouse_passthrough_key",
            &json!({"key": "CommandOrControl+Shift+T"}),
        );
        assert_eq!(set["success"], true, "{set}");
        assert_eq!(set["shortcutRegistered"], true);
        assert!(memory.is_registered("CommandOrControl+Shift+T"));

        assert_eq!(
            backend.desktop_action("state", &json!({}))["passthrough"],
            false
        );
        assert!(memory.trigger("CommandOrControl+Shift+T"));
        let state = backend.desktop_action("state", &json!({}));
        assert_eq!(state["passthrough"], true);
        assert_eq!(state["mousePassthrough"], true);
        assert!(memory.trigger("CommandOrControl+Shift+T"));
        let state = backend.desktop_action("state", &json!({}));
        assert_eq!(state["passthrough"], false);
        assert_eq!(state["mousePassthrough"], false);

        // Saving settings syncs and registers the new passthrough shortcut.
        let saved = backend
            .save_settings(&json!({"mouse_passthrough_key": "Alt+Shift+P"}))
            .unwrap();
        assert_eq!(jstr(&saved, "mouse_passthrough_key"), "Alt+Shift+P");
        assert!(memory.is_registered("Alt+Shift+P"));
        assert!(!memory.is_registered("CommandOrControl+Shift+T"));

        // Boss key cannot reuse the active passthrough key either.
        let reverse = backend.desktop_action(
            "boss_key_set",
            &json!({"enabled": true, "accelerator": "Alt+Shift+P"}),
        );
        assert_eq!(reverse["success"], false);
        assert!(jstr(&reverse, "error").contains("冲突"));

        let cleared = backend.desktop_action("set_mouse_passthrough_key", &json!({"key": ""}));
        assert_eq!(cleared["success"], true);
        assert_eq!(cleared["shortcutRegistered"], false);
        assert!(!memory.is_registered("Alt+Shift+P"));

        drop(backend);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_backend_offline_mode_short_circuits_network_entries() {
        let _guard = backend_test_guard();
        let dir = temp_backend_dir("offline");
        let mut backend = LiveBackend::with_data_dir(dir.clone());
        backend
            .save_settings(&json!({"app_updates_enabled": true}))
            .unwrap();
        backend.runtime.inner.lock().unwrap().offline = true;

        let browse = backend.browse_list("hongguo", "", "real-drama", "", 1, true);
        assert_eq!(browse["success"], true);
        assert_eq!(browse["items"], json!([]));
        assert_eq!(browse["hasMore"], false);
        assert_eq!(browse["offline"], true);
        assert_eq!(browse["emptyMessage"], "离线模式未加载在线片单");

        let search = backend.search("测试", "hongguo", 1);
        assert_eq!(search["success"], true);
        assert_eq!(search["items"], json!([]));
        assert_eq!(search["total"], 0);
        assert_eq!(search["hasMore"], false);
        assert_eq!(search["offline"], true);
        assert_eq!(search["error"], "离线模式下无法搜索在线片源");

        assert!(backend.search_suggestions("测试").is_empty());
        assert_eq!(
            backend.public_details("123", None).unwrap_err(),
            "离线模式下无法加载在线详情"
        );
        assert_eq!(
            backend.find_seasons("123", "next").unwrap_err(),
            "离线模式下无法搜索关联季"
        );
        let dm = backend.danmaku("123", "456", "official");
        assert_eq!(dm["success"], false);
        assert_eq!(dm["items"], json!([]));
        assert_eq!(dm["error"], "离线模式下无法加载在线弹幕");

        let ann = backend.announcement_action("check", &json!({}));
        assert!(ann.get("announcement").map(Value::is_null).unwrap_or(false));
        assert_eq!(ann["offline"], true);

        let update = backend.update_action("check", &json!({}));
        assert_eq!(update["success"], true);
        assert_eq!(update["offline"], true);
        assert_eq!(update["checking"], false);

        drop(backend);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_backend_version_settings_queue_and_download_page() {
        let _guard = backend_test_guard();
        let dir = temp_backend_dir("version-settings");
        let mut backend = LiveBackend::with_data_dir(dir.clone());

        assert_eq!(jstr(&backend.app_info(), "version"), "10.2.7");
        let status = backend.update_action("status", &json!({}));
        assert_eq!(status["currentVersion"], "10.2.7");
        assert_eq!(
            status["downloadPageUrl"],
            hg_core::update::DOWNLOAD_PAGE_URL
        );

        let saved = backend
            .save_settings(&json!({"max_concurrent_transcode": 4}))
            .unwrap();
        assert_eq!(saved["max_concurrent_transcode"], 4);
        assert_eq!(hg_media::transcode::get_max_concurrent_transcodes(), 4);
        let queue = backend.download_action("queue_status", &json!({}));
        assert_eq!(queue["maxConcurrentTranscode"], 4);

        let opened: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&opened);
        backend.update_service = UpdateService::new(UpdateServiceOptions {
            http: Arc::new(ReqwestUpdateHttpClient::new(ProxyMode::System)),
            current_version: "10.2.7".into(),
            is_preview: false,
            is_packaged: true,
            platform: platform().to_string(),
            portable_mode: String::new(),
            portable_dir: String::new(),
            env: HashMap::new(),
            exec_path: String::new(),
            is_enabled: Box::new(|| true),
            is_proxy_startup_fallback: Box::new(|| false),
            is_trusted_sender: Box::new(|| true),
            open_external: Box::new(move |url| {
                captured
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(url.to_string());
                Ok(())
            }),
            now_ms: Box::new(now_ms),
        });
        let open = backend.update_action("open_download_page", &json!({}));
        assert_eq!(open["success"], true, "{open}");
        assert_eq!(
            *opened.lock().unwrap_or_else(|p| p.into_inner()),
            vec![hg_core::update::DOWNLOAD_PAGE_URL.to_string()]
        );

        hg_media::transcode::set_max_concurrent_transcodes(1);
        drop(backend);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_backend_delete_history_requires_login_and_runs_call_chain() {
        let _guard = backend_test_guard();
        let dir = temp_backend_dir("delete-history");
        let mut backend = LiveBackend::with_data_dir(dir.clone());

        let unauth = backend.account_action(
            "delete_history",
            &json!({"series_ids": ["7491234567890123457"]}),
        );
        assert_eq!(unauth["success"], false);
        assert_eq!(unauth["signedIn"], false);
        assert_eq!(unauth["error"], "请先登录红果账号");
        assert_eq!(unauth["confirmed"], false);
        assert_eq!(unauth["deleted"], 0);
        assert_eq!(unauth["deletedIds"], json!([]));
        assert_eq!(unauth["remainingIds"], json!([]));
        assert_eq!(unauth["results"], json!([]));
        assert!(unauth.get("error").is_some());

        let rows = Arc::new(Mutex::new(vec![
            json!({"book_id": "7491234567890123457", "book_name": "待删剧集", "vid": "7491234567890123499",
                   "vid_index": 4, "current_play_position": 12500, "read_timestamp_ms": 1700000000000i64}),
            json!({"book_id": "7491234567890123458", "book_name": "保留剧集", "vid": "7491234567890123500",
                   "vid_index": 2, "current_play_position": 6000, "read_timestamp_ms": 1699999999000i64}),
            json!({"book_id": "7491234567890123459", "book_name": "批量剧集", "vid": "7491234567890123501",
                   "vid_index": 1, "current_play_position": 1000, "read_timestamp_ms": 1699999998000i64}),
        ]));
        let mock = Arc::new(DeleteHistoryMockTransport { rows });
        let mut service = AccountService::with_transport(
            dir.join("mock-account-session.json"),
            Box::new(MemorySafeStorage),
            mock,
        );
        service.complete_web_login("sessionid=fixture").unwrap();
        backend.account = Mutex::new(Some(service));

        let single = backend.account_action(
            "delete_history",
            &json!({"series_ids": ["7491234567890123457"]}),
        );
        assert_eq!(single["success"], true, "{single}");
        assert_eq!(single["confirmed"], true);
        assert_eq!(single["deleted"], 1);
        assert_eq!(single["deletedIds"], json!(["7491234567890123457"]));
        assert_eq!(single["remainingIds"], json!([]));
        assert_eq!(single["error"], "");
        let results = single["results"].as_array().cloned().unwrap_or_default();
        assert!(results
            .iter()
            .all(|row| jstr(row, "series_id") != "7491234567890123457"));
        assert!(results
            .iter()
            .any(|row| jstr(row, "series_id") == "7491234567890123458"));

        let batch = backend.account_action(
            "delete_history",
            &json!({"ids": ["7491234567890123458", "7491234567890123459"]}),
        );
        assert_eq!(batch["success"], true, "{batch}");
        assert_eq!(batch["confirmed"], true);
        assert_eq!(batch["deleted"], 2);
        assert_eq!(
            batch["deletedIds"],
            json!(["7491234567890123458", "7491234567890123459"])
        );
        assert_eq!(batch["remainingIds"], json!([]));
        assert_eq!(batch["results"], json!([]));

        let empty = backend.account_action("delete_history", &json!({"series_ids": []}));
        assert_eq!(empty["success"], false);
        assert_eq!(empty["confirmed"], false);
        assert_eq!(empty["deleted"], 0);
        assert!(jstr(&empty, "error").contains("请选择要删除的云端观看记录"));

        drop(backend);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_backend_rotate_fingerprint_covers_26_profiles_and_clears_state() {
        let _guard = backend_test_guard();
        let dir = temp_backend_dir("fingerprint");
        let mut backend = LiveBackend::with_data_dir(dir.clone());

        {
            let mut runtime = hg_sources::app_runtime::global_app_source_runtime()
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            runtime.playback.playback_ready_at = now_ms() + 60_000;
            runtime.playback.playback_empty_rounds = 3;
            runtime.playback.playback_rejection = Some(hg_sources::app_runtime::AppError::new(
                "接口拒绝",
                "BUSINESS_REJECTED",
            ));
        }
        {
            let mut state = backend
                .runtime
                .inner
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            state.queue.source_rejection_streak = 7;
            state.queue.cooldown_until = now_ms() + 60_000;
        }

        let total = hg_sources::app_runtime::DEVICE_PROFILES.len();
        assert_eq!(total, 26);
        let mut seen = std::collections::HashSet::new();
        for rotation in 1..=total {
            let res = backend.diagnostics_action("rotate_fingerprint", &json!({}));
            assert_eq!(res["success"], true, "{res}");
            assert_eq!(res["totalProfiles"], total);
            assert_eq!(res["rotations"], rotation as i64);
            let profile = &res["profile"];
            let id = jstr(profile, "id");
            assert!(!id.is_empty());
            assert!(
                seen.insert(id.clone()),
                "profile {id} repeated before 26 rotations"
            );
            assert!(jstr(profile, "label").contains("Android"));
            assert_eq!(
                jstr(profile, "deviceModel"),
                hg_sources::app_runtime::device_profile_by_id(&id)
                    .map(|p| p.device_model.to_string())
                    .unwrap_or_default()
            );

            let state = backend
                .runtime
                .inner
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            assert_eq!(state.queue.source_rejection_streak, 0);
            assert_eq!(state.queue.cooldown_until, 0);
            let service = state
                .source_service
                .as_ref()
                .expect("source service must stay enabled");
            let svc = service.lock().unwrap_or_else(|p| p.into_inner());
            assert_eq!(svc.device.current_device_profile().id, id);
            assert_eq!(svc.race.cache_len(), 0);
        }
        assert_eq!(seen.len(), 26);

        let playback = hg_sources::app_runtime::playback_state_snapshot();
        assert_eq!(playback["readyAt"], 0);
        assert_eq!(playback["emptyRounds"], 0);
        assert_eq!(playback["rejected"], Value::Null);
        let status = backend.diagnostics_action("status", &json!({}));
        assert_eq!(status["fingerprint"]["rotations"], 26);

        drop(backend);
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct RecordingShell {
        opened: Arc<Mutex<Vec<String>>>,
    }

    impl hg_desktop::shell::ShellBackend for RecordingShell {
        fn choose_directory(&self, _title: Option<&str>) -> Result<Option<String>, String> {
            Ok(None)
        }
        fn show_item_in_folder(&self, _path: &str) -> Result<(), String> {
            Ok(())
        }
        fn open_path(&self, path: &str) -> Result<(), String> {
            self.opened
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(path.to_string());
            Ok(())
        }
        fn open_external(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }
        fn copy_text(&self, _text: &str) -> Result<(), String> {
            Ok(())
        }
    }

    fn wait_until(timeout_ms: i64, mut check: impl FnMut() -> bool) -> bool {
        let deadline = now_ms() + timeout_ms;
        while now_ms() < deadline {
            if check() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        check()
    }

    #[test]
    fn live_backend_download_encoder_setting_and_max_post_processing() {
        let _guard = backend_test_guard();
        let dir = temp_backend_dir("encoder-setting");
        let root = dir.join("downloads");
        std::fs::create_dir_all(&root).unwrap();
        let mut backend = LiveBackend::with_data_dir(dir.clone());

        assert_eq!(jstr(&backend.settings(), "download_encoder"), "auto");
        let saved = backend
            .save_settings(&json!({
                "root": root.display().to_string(),
                "download_encoder": " NVENC ",
                "max_concurrent_transcode": 4,
            }))
            .unwrap();
        assert_eq!(saved["download_encoder"], "nvenc");
        assert_eq!(saved["max_concurrent_transcode"], 4);
        let queue = backend.download_action("queue_status", &json!({}));
        assert_eq!(queue["downloadEncoder"], "nvenc");
        assert_eq!(queue["maxConcurrentTranscode"], 4);
        assert_eq!(
            queue["maxPostProcessing"],
            hg_download::queue::max_post_processing_tasks(4)
        );
        assert_eq!(queue["maxPostProcessing"], 5);

        let invalid = backend
            .save_settings(&json!({"download_encoder": "gpu"}))
            .unwrap_err();
        assert_eq!(invalid, "下载编码器设置无效，请选择自动、显卡加速或仅 CPU");
        assert_eq!(backend.settings()["download_encoder"], "nvenc");
        let queue_after = backend.download_action("queue_status", &json!({}));
        assert_eq!(queue_after["downloadEncoder"], "nvenc");

        let reset = backend
            .save_settings(&json!({"download_encoder": "cpu"}))
            .unwrap();
        assert_eq!(reset["download_encoder"], "cpu");

        drop(backend);
        let mut reloaded = LiveBackend::with_data_dir(dir.clone());
        assert_eq!(reloaded.settings()["download_encoder"], "cpu");
        assert_eq!(
            reloaded.download_action("queue_status", &json!({}))["downloadEncoder"],
            "cpu"
        );
        drop(reloaded);
        hg_media::transcode::set_max_concurrent_transcodes(1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_backend_detect_hardware_encoders_caches_and_honors_force() {
        let _guard = backend_test_guard();
        let dir = temp_backend_dir("hardware-detect");
        let mut backend = LiveBackend::with_data_dir(dir.clone());

        let first = backend.diagnostics_action("detect_hardware_encoders", &json!({}));
        assert_eq!(first["success"], true, "{first}");
        assert_eq!(first["cached"], false);
        assert_eq!(first["platform"], platform());
        assert!(first["ffmpegAvailable"].is_boolean());
        assert!(first["compiled"]["h264"].is_array());
        assert!(first["available"]["hevc"].is_array());
        assert!(first["encoders"].is_array());
        assert!(first["hasLibx264"].is_boolean());
        assert!(first["hasLibx265"].is_boolean());
        if let Some(encoders) = first["encoders"].as_array() {
            for encoder in encoders {
                assert!(encoder.get("id").is_some());
                assert!(encoder.get("label").is_some());
                assert!(encoder.get("compiledH264").is_some());
                assert!(encoder.get("compiledHevc").is_some());
                assert!(encoder.get("h264").is_some());
                assert!(encoder.get("hevc").is_some());
            }
        }
        let cached = backend.diagnostics_action("detect_hardware_encoders", &json!({}));
        assert_eq!(cached["success"], true);
        assert_eq!(cached["cached"], true);
        assert_eq!(cached["platform"], first["platform"]);
        let forced =
            backend.diagnostics_action("detect_hardware_encoders", &json!({"force": true}));
        assert_eq!(forced["success"], true);
        assert_eq!(forced["cached"], false);

        drop(backend);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_backend_text_export_lifecycle_and_open_folder() {
        let _guard = backend_test_guard();
        let dir = temp_backend_dir("text-export");
        let root = dir.join("downloads");
        std::fs::create_dir_all(&root).unwrap();
        let mut backend = LiveBackend::with_data_dir(dir.clone());
        backend
            .save_settings(&json!({"root": root.display().to_string()}))
            .unwrap();

        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let started = Arc::new(AtomicBool::new(false));
        let gate_for_fetch = Arc::clone(&gate);
        let started_for_fetch = Arc::clone(&started);
        {
            let mut state = backend
                .runtime
                .inner
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            state.text_export_fetchers = crate::live_runtime::TextExportFetchers {
                danmaku: Arc::new(move |_, _, _| {
                    started_for_fetch.store(true, Ordering::SeqCst);
                    let mut released = gate_for_fetch.0.lock().unwrap_or_else(|p| p.into_inner());
                    while !*released {
                        released = gate_for_fetch
                            .1
                            .wait(released)
                            .unwrap_or_else(|p| p.into_inner());
                    }
                    json!({
                        "success": true,
                        "source": "official",
                        "items": [{"time": 1.0, "text": "测试", "color": "#FFFFFF", "mode": "scroll"}],
                        "total": 1,
                        "truncated": false,
                        "partial": false,
                        "error": "",
                        "notice": ""
                    })
                }),
                comments: Arc::new(|_, _| Value::Null),
                details: Arc::new(|_, _| Value::Null),
            };
        }
        let sid = "7503745441910017049";
        let vid = "7503780574541122622";
        let started_export = backend.download_action(
            "export_danmaku_only",
            &json!({
                "seriesId": sid,
                "seriesTitle": "测试剧",
                "episodes": [{"vid": vid, "vid_index": 1, "title": "第一集"}],
                "requestId": "req-live-export-1",
            }),
        );
        assert_eq!(started_export["success"], true, "{started_export}");
        assert_eq!(started_export["exportRequested"], true);
        assert_eq!(started_export["requestId"], "req-live-export-1");
        assert_eq!(started_export["count"], 1);
        assert!(wait_until(5000, || started.load(Ordering::SeqCst)));

        let status = backend.download_action(
            "text_export_status",
            &json!({"requestId": "req-live-export-1"}),
        );
        assert_eq!(status["success"], true, "{status}");
        assert_eq!(status["active"], true);
        assert_eq!(status["status"], "running");
        assert_eq!(status["total"], 1);
        let directory = jstr(&status, "directory");
        assert!(!directory.is_empty());
        assert!(Path::new(&directory).is_dir());

        let paused = backend.download_action(
            "pause_text_export",
            &json!({"requestId": "req-live-export-1"}),
        );
        assert_eq!(paused["success"], true, "{paused}");
        assert_eq!(paused["paused"], true);
        let status = backend.download_action(
            "text_export_status",
            &json!({"requestId": "req-live-export-1"}),
        );
        assert_eq!(status["status"], "paused");
        assert_eq!(status["paused"], true);
        assert_eq!(status["active"], true);

        let resumed = backend.download_action(
            "resume_text_export",
            &json!({"requestId": "req-live-export-1"}),
        );
        assert_eq!(resumed["success"], true, "{resumed}");
        assert_eq!(resumed["paused"], false);
        let status = backend.download_action(
            "text_export_status",
            &json!({"requestId": "req-live-export-1"}),
        );
        assert_eq!(status["status"], "running");
        assert_eq!(status["paused"], false);

        let cancelled = backend.download_action(
            "cancel_text_export",
            &json!({"requestId": "req-live-export-1"}),
        );
        assert_eq!(cancelled["success"], true, "{cancelled}");
        assert_eq!(cancelled["cancelled"], true);
        {
            let mut released = gate.0.lock().unwrap_or_else(|p| p.into_inner());
            *released = true;
            gate.1.notify_all();
        }
        assert!(wait_until(5000, || {
            let value = backend.download_action(
                "text_export_status",
                &json!({"requestId": "req-live-export-1"}),
            );
            value["active"] == json!(false) && value["status"] == json!("cancelled")
        }));
        let status = backend.download_action(
            "text_export_status",
            &json!({"requestId": "req-live-export-1"}),
        );
        assert_eq!(status["cancelled"], true);
        assert_eq!(status["active"], false);
        assert_eq!(
            backend.download_action(
                "pause_text_export",
                &json!({"requestId": "req-live-export-1"})
            )["error"],
            "当前没有进行中的弹幕导出任务"
        );
        assert_eq!(
            backend.download_action(
                "resume_text_export",
                &json!({"requestId": "req-live-export-1"})
            )["error"],
            "当前没有可继续的弹幕导出任务"
        );
        assert_eq!(
            backend.download_action(
                "cancel_text_export",
                &json!({"requestId": "req-live-export-1"})
            )["error"],
            "当前没有可取消的弹幕导出任务"
        );

        // Successful export with immediate mock fetcher.
        {
            let mut state = backend
                .runtime
                .inner
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            state.text_export_fetchers = crate::live_runtime::TextExportFetchers {
                danmaku: Arc::new(|_, _, _| {
                    json!({
                        "success": true,
                        "source": "official",
                        "items": [
                            {"time": 1.0, "text": "好看", "color": "#FFFFFF", "mode": "scroll"},
                            {"time": 2.0, "text": "冲", "color": "#FFFFFF", "mode": "scroll"}
                        ],
                        "total": 2,
                        "truncated": false,
                        "partial": false,
                        "error": "",
                        "notice": ""
                    })
                }),
                comments: Arc::new(|_, _| Value::Null),
                details: Arc::new(|_, _| Value::Null),
            };
        }
        let success_fetch = backend.download_action(
            "export_danmaku_only",
            &json!({
                "seriesId": sid,
                "seriesTitle": "测试剧",
                "episodes": [{"vid": "7503780574541122623", "vid_index": 2, "title": "第二集"}],
                "requestId": "req-live-export-2",
            }),
        );
        assert_eq!(success_fetch["success"], true, "{success_fetch}");
        assert_eq!(success_fetch["exportRequested"], true);
        assert!(wait_until(5000, || {
            let value = backend.download_action(
                "text_export_status",
                &json!({"requestId": "req-live-export-2"}),
            );
            value["active"] == json!(false) && value["status"] == json!("done")
        }));
        let done = backend.download_action(
            "text_export_status",
            &json!({"requestId": "req-live-export-2"}),
        );
        assert_eq!(done["status"], "done", "{done}");
        assert_eq!(done["active"], false);
        assert_eq!(done["percent"], 100);
        assert_eq!(done["done"], 1);
        assert_eq!(done["ok"], 1);
        assert_eq!(done["items"], 2);
        assert_eq!(done["danmaku"]["ok"], 1);
        assert_eq!(done["danmaku"]["items"], 2);
        assert_eq!(done["cancelled"], false);
        let directory = jstr(&done, "directory");
        assert!(std::fs::read_dir(&directory)
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| entry
                .file_name()
                .to_string_lossy()
                .ends_with(".danmaku.json")));

        // open_export_folder validates and delegates to the injected shell.
        let opened: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        backend.shell = ShellService::new(Arc::new(RecordingShell {
            opened: Arc::clone(&opened),
        }));
        let open = backend.download_action("open_export_folder", &json!({"dirPath": directory}));
        assert_eq!(open["success"], true, "{open}");
        {
            let calls = opened.lock().unwrap_or_else(|p| p.into_inner());
            assert_eq!(calls.len(), 1);
            assert_eq!(
                calls[0],
                std::fs::canonicalize(Path::new(&directory))
                    .unwrap()
                    .display()
                    .to_string()
            );
        }
        assert_eq!(
            backend.download_action("open_export_folder", &json!({"dirPath": ""}))["error"],
            "缺少文件夹路径"
        );
        let outside = std::env::temp_dir().join(format!(
            "hg-outside-export-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&outside).unwrap();
        assert_eq!(
            backend.download_action(
                "open_export_folder",
                &json!({"dirPath": outside.display().to_string()})
            )["error"],
            "只能打开下载目录中的文件夹"
        );
        let _ = std::fs::remove_dir_all(&outside);

        drop(backend);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_backend_group_movie_prepare_and_release() {
        let _guard = backend_test_guard();
        let dir = temp_backend_dir("group-movie");
        let root = dir.join("downloads");
        std::fs::create_dir_all(&root).unwrap();
        let mut backend = LiveBackend::with_data_dir(dir.clone());
        backend
            .save_settings(&json!({"root": root.display().to_string()}))
            .unwrap();

        let ffmpeg = crate::live_runtime::ffmpeg_tool("ffmpeg");
        let media_dir = dir.join("media");
        std::fs::create_dir_all(&media_dir).unwrap();
        let mut files = Vec::new();
        for index in 1..=2 {
            let file = media_dir.join(format!("clip-{index}.mp4"));
            let status = std::process::Command::new(&ffmpeg)
                .args([
                    "-y",
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=black:s=64x64:d=0.5:r=24",
                    "-f",
                    "lavfi",
                    "-i",
                    "anullsrc=r=44100:cl=stereo",
                    "-t",
                    "0.5",
                    "-c:v",
                    "libx264",
                    "-pix_fmt",
                    "yuv420p",
                    "-c:a",
                    "aac",
                    "-movflags",
                    "+faststart",
                    &file.display().to_string(),
                ])
                .status()
                .expect("spawn ffmpeg");
            assert!(status.success(), "ffmpeg failed to build test clip");
            files.push(file);
        }
        let sid = "7503745441910017049";
        let vid1 = "7503780574541122622";
        let vid2 = "7503780574541122623";
        {
            let mut state = backend
                .runtime
                .inner
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            for (index, (task_id, vid, file)) in [
                ("group-task-1", vid1, &files[0]),
                ("group-task-2", vid2, &files[1]),
            ]
            .into_iter()
            .enumerate()
            {
                state.queue.tasks.push(json!({
                    "id": task_id,
                    "status": "completed",
                    "savePath": file.display().to_string(),
                    "hongguoInfo": {
                        "vid": vid,
                        "series_id": sid,
                        "vid_index": index + 1,
                        "series_title": "测试剧",
                    },
                }));
            }
        }
        let waiting = backend.desktop_action(
            "prepare_group_movie",
            &json!({
                "requestId": "group-wait",
                "seriesId": sid,
                "parts": [
                    {"vid": "7503780574541122998", "index": 5},
                    {"vid": "7503780574541122999", "index": 6}
                ],
            }),
        );
        assert_eq!(waiting["success"], false, "{waiting}");
        assert_eq!(waiting["waiting"], true);

        let denied_path = backend.desktop_action(
            "prepare_group_movie",
            &json!({
                "requestId": "group-path",
                "seriesId": sid,
                "parts": [
                    {"vid": vid1, "index": 1, "local_path": "/etc/passwd"},
                    {"vid": vid2, "index": 2}
                ],
            }),
        );
        assert_eq!(denied_path["success"], false, "{denied_path}");
        assert_eq!(denied_path["waiting"], true);

        let prepared = backend.desktop_action(
            "prepare_group_movie",
            &json!({
                "requestId": "group-1",
                "seriesId": sid,
                "parts": [
                    {"vid": vid1, "index": 1},
                    {"vid": vid2, "index": 2}
                ],
            }),
        );
        assert_eq!(prepared["success"], true, "{prepared}");
        let url = jstr(&prepared, "url");
        assert!(Path::new(&url).is_file());
        let clips = jarr(&prepared, "clips");
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[0]["index"], 1);
        assert_eq!(clips[0]["vid"], vid1);
        assert_eq!(clips[0]["start"], 0.0);
        assert!(crate::util::jf64(&clips[0], "duration", 0.0) > 0.0);
        assert_eq!(clips[1]["index"], 2);
        assert_eq!(clips[1]["vid"], vid2);
        assert!(
            crate::util::jf64(&clips[1], "start", 0.0)
                >= crate::util::jf64(&clips[0], "duration", 0.0) - 0.01
        );

        let released = backend.desktop_action("release_group_movie", &json!({"id": "group-1"}));
        assert_eq!(released["success"], true, "{released}");
        assert!(ji64(&released, "freed", 0) > 0);
        assert!(!Path::new(&url).exists());
        if let Some(parent) = Path::new(&url).parent() {
            assert!(!parent.exists());
        }

        drop(backend);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn platform_global_shortcut_factory_matches_current_platform() {
        assert!(matches!(platform(), "linux" | "darwin" | "win32"));
        let config =
            hg_core::boss_key::normalize_boss_key(true, "CommandOrControl+Shift+H", platform())
                .unwrap();
        assert!(config.accelerator.ends_with("+Shift+H"));
        match hg_desktop::boss_key::platform_global_shortcut_backend() {
            Ok(backend) => {
                // Invalid accelerators must be rejected before touching the OS.
                assert!(backend.register("Bogus+H", Arc::new(|| {})).is_err());
                backend.unregister("Bogus+H");
            }
            Err(message) => assert!(!message.is_empty()),
        }
    }

    #[test]
    fn live_backend_merge_inspect_reports_coverage_and_danmaku() {
        let _guard = backend_test_guard();
        let dir = temp_backend_dir("merge-inspect");
        let mut backend = LiveBackend::with_data_dir(dir.clone());
        let sid = "7400000000000000099";
        let title = "合并测试剧";
        let media_dir = dir.join("media");
        std::fs::create_dir_all(&media_dir).unwrap();
        let now = now_ms();
        let mut tasks: Vec<Value> = Vec::new();
        for index in 1..=4i64 {
            let path = media_dir.join(format!("合并测试剧 第{index:03}集.mp4"));
            std::fs::write(&path, vec![7u8; 110_000]).unwrap();
            let path_text = path.display().to_string();
            if index <= 2 {
                hg_core::offline_extras::save_offline_extras(
                    &path_text,
                    Some(&json!([{"time": 1.0, "text": "测试弹幕"}])),
                    None,
                    None,
                )
                .unwrap();
            }
            tasks.push(json!({
                "id": format!("task-{index}"),
                "status": "completed",
                "savePath": path_text,
                "startTime": now - 300_000,
                "endTime": now + 300_000,
                "hongguoInfo": {
                    "series_id": sid,
                    "series_title": title,
                    "vid_index": index,
                    "vid": format!("70000000000000{index:03}"),
                },
                "progress": 100,
                "totalBytes": 110_000,
                "receivedBytes": 110_000,
            }));
        }
        for (index, status) in [(5i64, "downloading"), (6, "queued")] {
            tasks.push(json!({
                "id": format!("task-{index}"),
                "status": status,
                "hongguoInfo": {
                    "series_id": sid,
                    "series_title": title,
                    "vid_index": index,
                    "vid": format!("70000000000000{index:03}"),
                },
                "progress": 10,
            }));
        }
        {
            let mut state = backend
                .runtime
                .inner
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            state.queue.tasks = tasks;
            state.merge_tasks.clear();
            state.registry = vec![json!({
                "series_id": sid,
                "series_title": title,
                "total": 6,
                "episodes": [],
            })];
        }

        let coverage = backend.merge_action("inspect", &json!({"seriesId": sid}));
        assert_eq!(coverage["success"], true, "{coverage}");
        assert_eq!(coverage["seriesId"], sid);
        assert_eq!(coverage["seriesTitle"], title);
        assert_eq!(coverage["downloadedCount"], 4);
        assert_eq!(coverage["expectedTotal"], 6);
        assert_eq!(coverage["missingEpisodes"], json!([5, 6]));
        assert_eq!(coverage["missingSummary"], "第 5–6 集");
        assert_eq!(coverage["pendingCount"], 2);
        assert_eq!(coverage["danmakuCount"], 2);

        let snake = backend.merge_action("inspect", &json!({"series_id": sid}));
        assert_eq!(snake["success"], true, "{snake}");
        assert_eq!(snake["downloadedCount"], 4);
        let empty = backend.merge_action("inspect", &json!({}));
        assert_eq!(
            empty,
            json!({"success": false, "error": "请选择要合并的短剧"})
        );

        drop(backend);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_backend_merge_danmaku_records_counts_after_merge() {
        let dir = temp_backend_dir("merge-danmaku");
        let sid = "7400000000000000098";
        let title = "弹幕合并测试剧";
        let ep1 = dir.join("ep1.mp4");
        let ep2 = dir.join("ep2.mp4");
        std::fs::write(&ep1, b"mp4").unwrap();
        std::fs::write(&ep2, b"mp4").unwrap();
        let ep1_text = ep1.display().to_string();
        let ep2_text = ep2.display().to_string();
        hg_core::offline_extras::save_offline_extras(
            &ep1_text,
            Some(&json!([
                {"time": 2.5, "text": "第一集弹幕A"},
                {"time": 10.0, "text": "第一集弹幕B"}
            ])),
            None,
            None,
        )
        .unwrap();
        hg_core::offline_extras::save_offline_extras(
            &ep2_text,
            Some(&json!([{"time": 5.0, "text": "第二集弹幕"}])),
            None,
            None,
        )
        .unwrap();
        let output = dir.join("弹幕合并测试剧_合集.mp4");
        let output_text = output.display().to_string();
        let entries = vec![
            hg_core::offline_extras::MergeEpisodeEntry {
                vid_index: 1,
                path: ep1_text,
            },
            hg_core::offline_extras::MergeEpisodeEntry {
                vid_index: 2,
                path: ep2_text,
            },
        ];
        let mut task = json!({
            "seriesId": sid,
            "seriesTitle": title,
            "output": output_text,
            "episodeDurations": [60.0, 45.0],
        });
        crate::live_runtime::apply_merged_danmaku(&mut task, &entries);
        assert_eq!(task["danmakuMergedCount"], 3);
        assert_eq!(task["danmakuMatchedEpisodes"], 2);
        let danmaku_path = hg_core::offline_extras::sidecar_paths_for(&output_text).danmaku_path;
        assert_eq!(task["danmakuOutput"], danmaku_path);
        assert_eq!(task["danmakuWarning"], "");
        assert!(Path::new(&danmaku_path).is_file());
        let loaded = hg_core::offline_extras::load_offline_extras(&output_text, "danmaku");
        let danmaku = loaded.danmaku.unwrap();
        assert_eq!(danmaku["merged"], true);
        assert_eq!(danmaku["items"][0]["time"], 2.5);
        assert_eq!(danmaku["items"][1]["time"], 10.0);
        assert_eq!(danmaku["items"][2]["time"], 65.0);

        let mut without_danmaku = json!({
            "seriesId": sid,
            "seriesTitle": title,
            "output": output_text,
            "episodeDurations": [10.0],
        });
        let no_entries = vec![hg_core::offline_extras::MergeEpisodeEntry {
            vid_index: 3,
            path: dir.join("ep3.mp4").display().to_string(),
        }];
        crate::live_runtime::apply_merged_danmaku(&mut without_danmaku, &no_entries);
        assert_eq!(without_danmaku["danmakuMergedCount"], 0);
        assert_eq!(without_danmaku["danmakuOutput"], "");
        assert_eq!(
            without_danmaku["danmakuWarning"],
            "所选分集暂无可合并的本地弹幕"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_backend_playback_test_sample_distinguishes_web_and_numeric_sources() {
        let numeric_vid = "7000000000000000123";
        let web_vid = "v1234567890_abcdefgh";
        let numeric_episode = json!({"vid": numeric_vid, "locked": false});
        let web_episode = json!({"vid": web_vid, "locked": false});

        assert_eq!(
            pick_playback_test_vid(std::slice::from_ref(&numeric_episode), false),
            Some((numeric_vid.to_string(), true))
        );
        assert_eq!(
            pick_playback_test_vid(std::slice::from_ref(&numeric_episode), true),
            Some((numeric_vid.to_string(), true))
        );
        assert_eq!(
            pick_playback_test_vid(std::slice::from_ref(&web_episode), false),
            None
        );
        assert_eq!(
            pick_playback_test_vid(std::slice::from_ref(&web_episode), true),
            Some((web_vid.to_string(), false))
        );
        assert_eq!(
            pick_playback_test_vid(
                &[
                    json!({"vid": numeric_vid, "locked": true}),
                    json!({"vid": "7000000000000000124", "locked": false}),
                ],
                false
            ),
            Some(("7000000000000000124".to_string(), true))
        );

        let now = 1_000_000i64;
        let numeric_sample = json!({
            "seriesId": "7000000000000000001",
            "vid": numeric_vid,
            "expiresAt": now + 60_000,
        });
        let web_sample = json!({
            "seriesId": "7000000000000000002",
            "vid": web_vid,
            "expiresAt": now + 60_000,
        });
        assert_eq!(
            cached_playback_test_sample(Some(&numeric_sample), Some(&web_sample), false, now),
            Some(numeric_sample.clone())
        );
        assert_eq!(
            cached_playback_test_sample(None, Some(&web_sample), false, now),
            None
        );
        assert_eq!(
            cached_playback_test_sample(None, Some(&web_sample), true, now),
            Some(web_sample.clone())
        );
        assert_eq!(
            cached_playback_test_sample(Some(&json!({"expiresAt": now})), None, false, now),
            None
        );

        let web_detail = json!({"episodes": [web_episode.clone()]});
        let mut fallback_called = false;
        let episodes = resolve_playback_test_episodes(
            false,
            || Err("standard failed".to_string()),
            || {
                fallback_called = true;
                Ok(web_detail.clone())
            },
        );
        assert!(episodes.is_empty());
        assert!(!fallback_called);

        let mut fallback_called = false;
        let episodes = resolve_playback_test_episodes(
            true,
            || Err("standard failed".to_string()),
            || {
                fallback_called = true;
                Ok(web_detail.clone())
            },
        );
        assert_eq!(episodes, vec![web_episode]);
        assert!(fallback_called);

        let mut fallback_called = false;
        let episodes = resolve_playback_test_episodes(
            true,
            || Ok(json!({"episodes": [numeric_episode]})),
            || {
                fallback_called = true;
                Ok(web_detail)
            },
        );
        assert_eq!(episodes.len(), 1);
        assert!(!fallback_called);
    }

    #[test]
    fn live_backend_account_status_and_history_expose_avatar() {
        let _guard = backend_test_guard();
        let dir = temp_backend_dir("account-avatar");
        let mut backend = LiveBackend::with_data_dir(dir.clone());
        let avatar = "https://p3-reading.byteimg.com/img/tos-cn-i-0000/avatar~tplv-obj.image";

        struct AvatarMockTransport {
            avatar: String,
        }
        impl TestAccountHttpTransport for AvatarMockTransport {
            fn send(
                &self,
                request: &TestAccountHttpRequest,
            ) -> Result<TestAccountHttpResponse, TestAccountTransportError> {
                let ok = |body: Value| {
                    Ok(TestAccountHttpResponse {
                        status: 200,
                        headers: HashMap::new(),
                        body: body.to_string().into_bytes(),
                    })
                };
                let url = request.url.as_str();
                if url.contains("/passport/account/info/v2/") {
                    return ok(json!({
                        "code": 0,
                        "data": {"user_id_str": "1234567890123456789", "name": "测试账号"}
                    }));
                }
                if url.contains("/reading/user/info/v1/") {
                    return ok(json!({
                        "code": 0,
                        "data": {"user_info": {
                            "user_id_str": "1234567890123456789",
                            "user_name": "测试账号",
                            "user_avatar": self.avatar,
                        }}
                    }));
                }
                if url.contains("/reading/user/profile/get/v") {
                    return ok(json!({
                        "code": 0,
                        "data": {"user_info": {
                            "user_id_str": "1234567890123456789",
                            "screen_name": "测试账号",
                            "avatar_url": self.avatar,
                        }}
                    }));
                }
                if url.contains("/read_history/list/") {
                    return ok(json!({"code": 0, "data": {"data_list": []}}));
                }
                if url.contains("/read_progress/list/") {
                    return ok(json!({"code": 0, "data": {"video_data": []}}));
                }
                Err(TestAccountTransportError::code(
                    "UNEXPECTED",
                    format!("Unexpected account request: {url}"),
                ))
            }
        }

        let mut service = AccountService::with_transport(
            dir.join("mock-account-session.json"),
            Box::new(MemorySafeStorage),
            Arc::new(AvatarMockTransport {
                avatar: avatar.to_string(),
            }),
        );
        service.complete_web_login("sessionid=fixture").unwrap();
        backend.account = Mutex::new(Some(service));

        let history = backend.account_action("history", &json!({"refresh": true}));
        assert_eq!(history["success"], true, "{history}");
        assert_eq!(history["signedIn"], true);
        assert_eq!(history["account"]["nickname"], "测试账号");
        assert_eq!(history["account"]["avatar"], avatar);

        let status = backend.account_status();
        assert_eq!(status["success"], true, "{status}");
        assert_eq!(status["signedIn"], true);
        assert_eq!(status["account"]["avatar"], avatar);

        drop(backend);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
