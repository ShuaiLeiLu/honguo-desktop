//! Playback diagnostics service compatible with `main.js` diagnostics IPC
//! handlers and `src/native/diagnostics.js`.

pub use hg_core::diagnostics::*;

use crate::power::current_platform;
use crate::system::find_on_path;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

type PortProbe = dyn Fn(&str, u16) -> bool + Send + Sync;
type SettingsSave = dyn Fn(&Value) -> Result<(), String> + Send + Sync;
type ProxyApply = dyn Fn(&Value) -> Result<(), String> + Send + Sync;
type OpenExternal = dyn Fn(&str) -> Result<(), String> + Send + Sync;
type SpawnControl = dyn Fn() -> Result<(), String> + Send + Sync;
type HevcGet = dyn Fn() -> Option<Value> + Send + Sync;
type HevcSet = dyn Fn(Option<Value>) -> Result<Option<Value>, String> + Send + Sync;
type ValueProvider = dyn Fn() -> Option<Value> + Send + Sync;
type TasksGet = dyn Fn() -> Vec<Value> + Send + Sync;
type TasksSet = dyn Fn(&[Value]) + Send + Sync;
type DirsGet = dyn Fn() -> Vec<PathBuf> + Send + Sync;
type IdentityRead = dyn Fn(&Path) -> Value + Send + Sync;
type SettingsGet = dyn Fn() -> Value + Send + Sync;

pub struct DiagnosticsDeps {
    pub env: HashMap<String, String>,
    pub settings: Value,
    pub settings_provider: Option<Box<SettingsGet>>,
    pub gpu_status: Value,
    pub ffmpeg_info: Option<Value>,
    pub hevc_cache: Option<Value>,
    pub stream_stats: Option<Value>,
    pub sqlite_status: Option<Value>,
    pub platform: Option<String>,
    pub probe_port: Option<Box<PortProbe>>,
    pub save_settings: Option<Box<SettingsSave>>,
    pub apply_proxy: Option<Box<ProxyApply>>,
    pub open_external: Option<Box<OpenExternal>>,
    pub spawn_firewall_control: Option<Box<SpawnControl>>,
    pub get_hevc_cache: Option<Box<HevcGet>>,
    pub set_hevc_cache: Option<Box<HevcSet>>,
    pub get_stream_stats: Option<Box<ValueProvider>>,
    pub get_sqlite_status: Option<Box<ValueProvider>>,
    pub get_tasks: Option<Box<TasksGet>>,
    pub set_tasks: Option<Box<TasksSet>>,
    pub get_relink_dirs: Option<Box<DirsGet>>,
    pub read_directory_identity: Option<Box<IdentityRead>>,
    pub now_ms: Option<Box<dyn Fn() -> i64 + Send + Sync>>,
}

impl Default for DiagnosticsDeps {
    fn default() -> Self {
        Self {
            env: HashMap::new(),
            settings: json!({}),
            settings_provider: None,
            gpu_status: json!({}),
            ffmpeg_info: None,
            hevc_cache: None,
            stream_stats: None,
            sqlite_status: None,
            platform: None,
            probe_port: None,
            save_settings: None,
            apply_proxy: None,
            open_external: None,
            spawn_firewall_control: None,
            get_hevc_cache: None,
            set_hevc_cache: None,
            get_stream_stats: None,
            get_sqlite_status: None,
            get_tasks: None,
            set_tasks: None,
            get_relink_dirs: None,
            read_directory_identity: None,
            now_ms: None,
        }
    }
}

fn system_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn js_truthy_string(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => String::new(),
        Some(Value::Bool(true)) => "true".to_string(),
        Some(Value::Number(number)) => number
            .as_f64()
            .map(|value| {
                if value == 0.0 {
                    String::new()
                } else {
                    number.to_string()
                }
            })
            .unwrap_or_default(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => "[object Object]".to_string(),
    }
}

pub fn normalize_hevc_entry(entry: Option<&Value>, now_ms: i64) -> Option<Value> {
    let entry = entry.filter(|value| !value.is_null());
    let Some(entry) = entry else {
        return None;
    };
    let status = if entry.get("status").and_then(Value::as_str) == Some("bad") {
        "bad"
    } else {
        "ok"
    };
    let reason_raw = js_truthy_string(entry.get("reason"));
    let reason: String = reason_raw.chars().take(200).collect();
    Some(json!({
        "status": status,
        "reason": reason,
        "updatedAt": now_ms,
    }))
}

pub struct DiagnosticsService {
    deps: DiagnosticsDeps,
    env: Mutex<HashMap<String, String>>,
    hevc_cache: Mutex<Option<Value>>,
}

impl DiagnosticsService {
    pub fn new(deps: DiagnosticsDeps) -> Self {
        let env = Mutex::new(deps.env.clone());
        let hevc_cache = Mutex::new(deps.hevc_cache.clone());
        Self {
            deps,
            env,
            hevc_cache,
        }
    }

    pub fn env_snapshot(&self) -> HashMap<String, String> {
        self.env.lock().unwrap().clone()
    }

    fn now_ms(&self) -> i64 {
        self.deps
            .now_ms
            .as_ref()
            .map(|clock| clock())
            .unwrap_or_else(system_now_ms)
    }

    fn current_settings(&self) -> Value {
        if let Some(provider) = &self.deps.settings_provider {
            provider()
        } else {
            self.deps.settings.clone()
        }
    }

    fn probe_port(&self, host: &str, port: u16) -> bool {
        match &self.deps.probe_port {
            Some(probe) => probe(host, port),
            None => hg_core::diagnostics::probe_tcp_port(host, port, 1200),
        }
    }

    fn current_hevc_cache(&self) -> Option<Value> {
        if let Some(getter) = &self.deps.get_hevc_cache {
            return getter();
        }
        self.hevc_cache.lock().unwrap().clone()
    }

    fn store_hevc_cache(&self, entry: Option<Value>) -> Result<Option<Value>, String> {
        if let Some(setter) = &self.deps.set_hevc_cache {
            return setter(entry);
        }
        let mut cache = self.hevc_cache.lock().unwrap();
        *cache = entry;
        Ok(cache.clone())
    }

    fn current_stream_stats(&self) -> Option<Value> {
        if let Some(provider) = &self.deps.get_stream_stats {
            return provider();
        }
        self.deps.stream_stats.clone()
    }

    fn current_sqlite_status(&self) -> Option<Value> {
        if let Some(provider) = &self.deps.get_sqlite_status {
            return provider();
        }
        self.deps.sqlite_status.clone()
    }

    fn current_ffmpeg_info(&self) -> Option<Value> {
        if let Some(info) = &self.deps.ffmpeg_info {
            return Some(info.clone());
        }
        find_on_path("ffmpeg").map(|path| json!({"ffmpeg": path, "source": "系统环境"}))
    }

    /// IPC `diagnose-local-play`.
    pub fn diagnose_local_play(&self) -> Value {
        let env = self.env_snapshot();
        let input = DiagnoseInput {
            env,
            settings: self.current_settings(),
            gpu_status: self.deps.gpu_status.clone(),
            ffmpeg_info: self.current_ffmpeg_info(),
            hevc_cache: self.current_hevc_cache(),
            stream_stats: self.current_stream_stats(),
            sqlite_status: self.current_sqlite_status(),
        };
        let report = diagnose_local_play_with(input, |host, port| self.probe_port(host, port));
        serde_json::to_value(report)
            .unwrap_or_else(|_| json!({"success": false, "error": "诊断失败"}))
    }

    /// IPC `fix-loopback-proxy`.
    pub fn fix_loopback_proxy(&self) -> Value {
        let mut env = self.env_snapshot();
        let settings = self.current_settings();
        let save_error: Mutex<Option<String>> = Mutex::new(None);
        let apply_error: Mutex<Option<String>> = Mutex::new(None);
        let save = self.deps.save_settings.as_ref().map(|save| {
            let save_error = &save_error;
            move |next: &Value| {
                if let Err(error) = save(next) {
                    *save_error.lock().unwrap() = Some(error);
                }
            }
        });
        let apply = self.deps.apply_proxy.as_ref().map(|apply| {
            let apply_error = &apply_error;
            move |next: &Value| {
                if let Err(error) = apply(next) {
                    *apply_error.lock().unwrap() = Some(error);
                }
            }
        });
        let result = hg_core::diagnostics::fix_loopback_proxy(
            &mut env,
            &settings,
            |host, port| self.probe_port(host, port),
            save.as_ref(),
            apply.as_ref(),
        );
        *self.env.lock().unwrap() = env;
        if let Some(error) = save_error.lock().unwrap().clone() {
            return json!({"success": false, "error": error});
        }
        if let Some(error) = apply_error.lock().unwrap().clone() {
            return json!({"success": false, "error": error});
        }
        serde_json::to_value(result)
            .unwrap_or_else(|_| json!({"success": false, "error": "修复回环代理失败"}))
    }

    /// IPC `open-firewall-settings`.
    pub fn open_firewall_settings(&self) -> Value {
        let platform = self
            .deps
            .platform
            .clone()
            .unwrap_or_else(|| current_platform().to_string());
        let spawn_error: Mutex<Option<String>> = Mutex::new(None);
        let spawn = self.deps.spawn_firewall_control.as_ref().map(|spawn| {
            let spawn_error = &spawn_error;
            move || {
                if let Err(error) = spawn() {
                    *spawn_error.lock().unwrap() = Some(error);
                }
            }
        });
        let open_closure = |url: &str| -> Result<(), String> {
            match self.deps.open_external.as_ref() {
                Some(open) => open(url),
                None => Err("missing opener".to_string()),
            }
        };
        let open_ref: Option<&dyn Fn(&str) -> Result<(), String>> =
            if self.deps.open_external.is_some() {
                Some(&open_closure)
            } else {
                None
            };
        let spawn_ref: Option<&dyn Fn()> = spawn.as_ref().map(|spawn| spawn as &dyn Fn());
        match hg_core::diagnostics::open_firewall_settings(&platform, open_ref, spawn_ref) {
            Ok(result) => serde_json::to_value(result)
                .unwrap_or_else(|_| json!({"success": false, "error": "无法打开防火墙设置"})),
            Err(error) => json!({"success": false, "error": error}),
        }
    }

    /// IPC `hevc-cache-get`.
    pub fn hevc_cache_get(&self) -> Value {
        json!({
            "success": true,
            "cache": self.current_hevc_cache().unwrap_or(Value::Null),
        })
    }

    /// IPC `hevc-cache-set`.
    pub fn hevc_cache_set(&self, entry: Option<&Value>) -> Value {
        let normalized = normalize_hevc_entry(entry, self.now_ms());
        match self.store_hevc_cache(normalized) {
            Ok(cache) => json!({"success": true, "cache": cache.unwrap_or(Value::Null)}),
            Err(error) => json!({"success": false, "error": error}),
        }
    }

    /// IPC `media-stream-stats`.
    pub fn media_stream_stats(&self) -> Value {
        json!({
            "success": true,
            "stats": self.current_stream_stats().unwrap_or_else(|| json!({})),
        })
    }

    /// IPC `sqlite-status`.
    pub fn sqlite_status(&self) -> Value {
        json!({
            "success": true,
            "status": self.current_sqlite_status().unwrap_or_else(|| {
                json!({"healthy": false, "message": "SQLite 未启用"})
            }),
        })
    }

    /// IPC `relink-downloads`: scan media directories and reattach missing
    /// completed download task paths.
    pub fn relink_downloads(&self, custom_dir: Option<&str>) -> Value {
        let Some(get_tasks) = &self.deps.get_tasks else {
            return json!({"success": false, "error": "未配置下载任务存储"});
        };
        let mut tasks = get_tasks();
        let dirs: Vec<PathBuf> = match custom_dir {
            Some(dir) if !dir.trim().is_empty() => vec![PathBuf::from(dir.trim())],
            _ => {
                if let Some(provider) = &self.deps.get_relink_dirs {
                    provider()
                } else {
                    let mut collected: Vec<PathBuf> = Vec::new();
                    let settings = self.current_settings();
                    let root = settings
                        .get("download_dir")
                        .and_then(Value::as_str)
                        .or_else(|| settings.get("root").and_then(Value::as_str))
                        .unwrap_or("");
                    if !root.trim().is_empty() {
                        collected.push(PathBuf::from(root.trim()));
                    }
                    for task in &tasks {
                        if let Some(dir) = task.get("customDir").and_then(Value::as_str) {
                            if !dir.trim().is_empty() {
                                collected.push(PathBuf::from(dir.trim()));
                            }
                        }
                    }
                    collected
                }
            }
        };
        let identity = self
            .deps
            .read_directory_identity
            .as_ref()
            .map(|reader| reader.as_ref() as &dyn Fn(&Path) -> Value);
        let summary = hg_core::offline_extras::relink_download_tasks(&mut tasks, &dirs, identity);
        if summary.relinked > 0 || summary.extras_updated > 0 {
            if let Some(save) = &self.deps.set_tasks {
                save(&tasks);
            }
        }
        json!({
            "success": true,
            "scannedFiles": summary.scanned_files,
            "intact": summary.intact,
            "relinked": summary.relinked,
            "missing": summary.missing,
            "extrasUpdated": summary.extras_updated,
        })
    }
}

/// Wrapper around `hg_core::diagnostics::diagnose_local_play` that accepts a
/// pre-built `DiagnoseInput` (re-exported name avoids clashing with the core fn).
pub fn diagnose_local_play_with<P>(input: DiagnoseInput, probe_port: P) -> DiagnosticReport
where
    P: Fn(&str, u16) -> bool,
{
    hg_core::diagnostics::diagnose_local_play(input, probe_port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn fixture() -> (
        DiagnosticsService,
        Arc<Mutex<HashMap<String, String>>>,
        Arc<Mutex<Value>>,
        Arc<Mutex<Option<Value>>>,
    ) {
        let env = Arc::new(Mutex::new(HashMap::from([(
            "HTTP_PROXY".to_string(),
            "http://127.0.0.1:7890".to_string(),
        )])));
        let settings = Arc::new(Mutex::new(json!({
            "proxy_mode": "custom",
            "proxy_url": "http://127.0.0.1:7890",
            "proxy_enabled": true
        })));
        let hevc = Arc::new(Mutex::new(Some(
            json!({"status": "bad", "reason": "decode timeout"}),
        )));
        let env_get = env.clone();
        let settings_get = settings.clone();
        let settings_save = settings.clone();
        let settings_apply = settings.clone();
        let hevc_get = hevc.clone();
        let hevc_set = hevc.clone();
        let deps = DiagnosticsDeps {
            env: env.lock().unwrap().clone(),
            settings_provider: Some(Box::new(move || settings_get.lock().unwrap().clone())),
            gpu_status: json!({"video_decode": "enabled"}),
            ffmpeg_info: Some(json!({"ffmpeg": "/usr/bin/ffmpeg", "source": "bundled"})),
            stream_stats: Some(json!({
                "cachedBytes": 2 * 1024 * 1024,
                "hits": 8,
                "misses": 2,
                "lines": [{"host": "cdn.example.com", "avgMs": 42}]
            })),
            sqlite_status: Some(json!({"healthy": true, "pendingCount": 1})),
            platform: Some("darwin".to_string()),
            probe_port: Some(Box::new(|_, _| false)),
            save_settings: Some(Box::new(move |next: &Value| {
                *settings_save.lock().unwrap() = next.clone();
                Ok(())
            })),
            apply_proxy: Some(Box::new(move |next: &Value| {
                *settings_apply.lock().unwrap() = next.clone();
                Ok(())
            })),
            get_hevc_cache: Some(Box::new(move || hevc_get.lock().unwrap().clone())),
            set_hevc_cache: Some(Box::new(move |entry| {
                *hevc_set.lock().unwrap() = entry.clone();
                Ok(entry)
            })),
            ..Default::default()
        };
        let mut service = DiagnosticsService::new(deps);
        // Keep the env map shared with assertions by replacing the service's
        // internal copy provider behavior through snapshot checks.
        let _ = &mut service;
        (service, env, settings, hevc)
    }

    #[test]
    fn detects_proxy_hevc_ffmpeg_stream_and_sqlite_checks() {
        let (service, _, _, _) = fixture();
        let report = service.diagnose_local_play();
        assert_eq!(report["success"], true);
        assert_eq!(report["overall"], "error");
        let checks = report["checks"].as_array().unwrap();
        let proxy = checks.iter().find(|c| c["id"] == "proxy-loopback").unwrap();
        assert_eq!(proxy["status"], "error");
        assert_eq!(proxy["action"], "fix-loopback-proxy");
        let hevc = checks.iter().find(|c| c["id"] == "hevc-decode").unwrap();
        assert_eq!(hevc["status"], "warn");
        assert!(hevc["detail"].as_str().unwrap().contains("decode timeout"));
        let cache = checks.iter().find(|c| c["id"] == "stream-cache").unwrap();
        assert!(cache["detail"]
            .as_str()
            .unwrap()
            .contains("已缓存 2.0 MB（命中率 80%），最快线路 cdn.example.com (42ms)"));
        let sqlite = checks.iter().find(|c| c["id"] == "sqlite-store").unwrap();
        assert_eq!(sqlite["status"], "ok");
        assert!(sqlite["detail"].as_str().unwrap().contains("待同步 1 条"));
        let ffmpeg = checks.iter().find(|c| c["id"] == "ffmpeg").unwrap();
        assert_eq!(ffmpeg["status"], "ok");
        assert!(ffmpeg["detail"].as_str().unwrap().contains("bundled"));
    }

    #[test]
    fn fixes_loopback_proxy_env_vars_and_switch_to_direct() {
        let (service, env, settings, _) = fixture();
        let result = service.fix_loopback_proxy();
        assert_eq!(result["success"], true);
        assert_eq!(result["switchedToDirect"], true);
        assert!(!service.env_snapshot().contains_key("HTTP_PROXY"));
        assert!(service.env_snapshot()["NO_PROXY"].contains("127.0.0.1"));
        assert_eq!(settings.lock().unwrap()["proxy_mode"], "direct");
        assert!(result["actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a.as_str().unwrap().contains("已刷新应用网络代理会话")));
        let _ = env;
        // Diagnostics after the fix see the updated settings through provider.
        let report = service.diagnose_local_play();
        let proxy = report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == "proxy-loopback")
            .unwrap();
        assert_ne!(proxy["status"], "error");
    }

    #[test]
    fn reports_firewall_dispatch_and_errors() {
        let opened = Arc::new(Mutex::new(String::new()));
        let mut deps = DiagnosticsDeps {
            platform: Some("darwin".to_string()),
            open_external: Some(Box::new({
                let opened = opened.clone();
                move |url: &str| {
                    *opened.lock().unwrap() = url.to_string();
                    Ok(())
                }
            })),
            ..Default::default()
        };
        let service = DiagnosticsService::new(deps);
        let result = service.open_firewall_settings();
        assert_eq!(result["success"], true);
        assert!(opened.lock().unwrap().contains("Firewall"));

        deps = DiagnosticsDeps {
            platform: Some("win32".to_string()),
            open_external: Some(Box::new(|_| Err("fallback".to_string()))),
            spawn_firewall_control: Some(Box::new(|| Ok(()))),
            ..Default::default()
        };
        let context = DiagnosticsService::new(deps);
        let result = context.open_firewall_settings();
        assert_eq!(result["success"], true);
        assert!(result["message"].as_str().unwrap().contains("控制面板"));

        let linux = DiagnosticsService::new(DiagnosticsDeps {
            platform: Some("linux".to_string()),
            ..Default::default()
        });
        let result = linux.open_firewall_settings();
        assert_eq!(result["success"], true);
        assert_eq!(result["unsupported"], true);
    }

    #[test]
    fn hevc_cache_stream_stats_and_sqlite_status_shapes() {
        let (service, _, _, hevc) = fixture();
        let get = service.hevc_cache_get();
        assert_eq!(get["success"], true);
        assert_eq!(get["cache"]["status"], "bad");

        let cleared = service.hevc_cache_set(None);
        assert_eq!(cleared["success"], true);
        assert!(cleared["cache"].is_null());
        assert!(hevc.lock().unwrap().is_none());

        let set = service.hevc_cache_set(Some(&json!({
            "status": "weird",
            "reason": format!("{}", "x".repeat(250)),
        })));
        assert_eq!(set["success"], true);
        assert_eq!(set["cache"]["status"], "ok");
        assert_eq!(set["cache"]["reason"].as_str().unwrap().len(), 200);
        assert!(set["cache"]["updatedAt"].as_i64().unwrap() > 0);

        assert_eq!(service.media_stream_stats()["stats"]["hits"], 8);
        assert_eq!(service.sqlite_status()["status"]["healthy"], true);

        let empty = DiagnosticsService::new(DiagnosticsDeps::default());
        assert_eq!(empty.media_stream_stats()["stats"], json!({}));
        assert_eq!(empty.sqlite_status()["status"]["message"], "SQLite 未启用");
    }

    #[test]
    fn relink_scan_reconnects_missing_task_files_and_updates_sidecars() {
        let root = std::env::temp_dir().join(format!(
            "hg-desktop-diag-relink-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let series_dir = root.join("测试剧-abc");
        std::fs::create_dir_all(&series_dir).unwrap();
        let video = series_dir.join("第1集.mp4");
        std::fs::write(&video, b"video-bytes").unwrap();
        let sidecar = series_dir.join("第1集.danmaku.json");
        std::fs::write(&sidecar, b"{\"items\":[]}").unwrap();

        let tasks = Arc::new(Mutex::new(vec![json!({
            "id": "t1",
            "status": "completed",
            "savePath": "/missing/old/path/第1集.mp4",
            "filename": "第1集.mp4",
            "hongguoInfo": {"series_title": "测试剧", "vid_index": 1},
            "hasDanmaku": false,
            "hasComments": false,
        })]));
        let tasks_get = tasks.clone();
        let tasks_set = tasks.clone();
        let root_clone = root.clone();
        let deps = DiagnosticsDeps {
            get_tasks: Some(Box::new(move || tasks_get.lock().unwrap().clone())),
            set_tasks: Some(Box::new(move |next: &[Value]| {
                *tasks_set.lock().unwrap() = next.to_vec();
            })),
            get_relink_dirs: Some(Box::new(move || vec![root_clone.clone()])),
            ..Default::default()
        };
        let service = DiagnosticsService::new(deps);
        let result = service.relink_downloads(None);
        assert_eq!(result["success"], true, "{result}");
        assert_eq!(result["scannedFiles"], 1);
        assert_eq!(result["relinked"], 1);
        assert_eq!(result["missing"], 0);
        let updated = tasks.lock().unwrap().clone();
        assert_eq!(updated[0]["savePath"], video.to_string_lossy().as_ref());
        assert_eq!(updated[0]["hasDanmaku"], true);
        assert_eq!(updated[0]["hasComments"], false);

        let no_store = DiagnosticsService::new(DiagnosticsDeps::default());
        assert_eq!(no_store.relink_downloads(None)["success"], false);
        let _ = std::fs::remove_dir_all(root);
    }
}
