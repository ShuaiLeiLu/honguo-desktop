//! Production download/merge/NAS runtime shared with the live backend.
//! No demo data paths exist here: every operation uses the real hg-download,
//! hg-media and hg-core implementations and persists through `Store`/`SqliteStore`.

use crate::util::{jarr, jbool, ji64, jstr, jstr_list, now_ms, platform};
use hg_core::download_codec::{normalize_download_codec, normalize_max_concurrent_transcodes};
use hg_core::download_quality::normalize_download_quality;
use hg_core::proxy::ProxyConfig;
use hg_core::sqlite_store::SqliteStore;
use hg_core::store::Store;
use hg_download::cleanup;
use hg_download::extras::{
    complete_download_task, complete_published_after_late_cancel, CompletionMode, CompletionRequest,
};
use hg_download::merge_runner::{self, MergeEpisode};
use hg_download::nas;
use hg_download::parallel::{
    self, CdnLinePicker, DownloadOptions, MediaHttpConfig, Semaphore, VIDEO_REFERER, VIDEO_UA,
    WEB_REFERER, WEB_UA,
};
use hg_download::pipeline::{self, FinalizeOptions};
use hg_download::queue::{load_download_tasks, DownloadQueue, QueueFailure};
use hg_media::ffmpeg::{resolve_ffmpeg, ProcessRunner, ResolveOptions, StdProcessRunner};
use hg_media::hls::{remux_direct_media_with, remux_hls_with, HlsFetchResponse};
use hg_media::online_play::needs_mp4_remux;
use hg_media::source_service::{PlayUrlOptions, SourceService};
use hg_sources::transport::GuardedTransport;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

static PERSIST_LOCK: Mutex<()> = Mutex::new(());

fn open_store(data_dir: &Path) -> Option<Store> {
    let data_file = data_dir.join("data.json");
    let mut store = Store::new();
    if store
        .init_with_system_safe_storage(&data_file, None, None)
        .is_ok()
    {
        return Some(store);
    }
    let mut fallback = Store::new();
    if fallback.init(&data_file, None, None, None).is_ok() {
        Some(fallback)
    } else {
        None
    }
}

fn default_download_root(data_dir: &Path) -> String {
    crate::util::home_dir()
        .map(|h| h.join("Downloads"))
        .filter(|p| p.exists())
        .unwrap_or_else(|| data_dir.join("downloads"))
        .display()
        .to_string()
}

pub(crate) fn ffmpeg_tool(name: &str) -> String {
    let env: HashMap<String, String> = std::env::vars().collect();
    let platform_name = platform();
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    let app_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    let path_env = env.get("PATH").cloned().unwrap_or_default();
    let local = env.get("LOCALAPPDATA").cloned();
    let opts = ResolveOptions {
        platform: platform_name,
        arch,
        packaged: false,
        resources_path: None,
        app_dir: &app_dir,
        path_env: &path_env,
        local_appdata: local.as_deref(),
        env,
        runner: &StdProcessRunner,
    };
    resolve_ffmpeg(name, &opts)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| name.to_string())
}

fn sync_task_view(task: &mut Value) {
    let existing_title = task
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let video_title = task
        .get("videoInfo")
        .and_then(|v| v.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let info = task
        .get("hongguoInfo")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let sid = info
        .get("series_id")
        .map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        })
        .unwrap_or_default();
    let title = info
        .get("series_title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let vid_index = info.get("vid_index").and_then(|v| v.as_i64()).unwrap_or(0);
    let quality = task
        .get("downloadQuality")
        .and_then(Value::as_str)
        .unwrap_or("auto")
        .to_string();
    let save_path = task
        .get("savePath")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let start = task
        .get("startTime")
        .and_then(Value::as_i64)
        .unwrap_or_else(now_ms);
    if let Some(obj) = task.as_object_mut() {
        obj.insert("series_id".into(), json!(sid));
        obj.insert("series_title".into(), json!(title));
        obj.insert("vid_index".into(), json!(vid_index));
        obj.insert("quality".into(), json!(quality));
        obj.insert("file".into(), json!(save_path));
        obj.insert("created_at".into(), json!(start));
        if existing_title.is_empty() {
            obj.insert("title".into(), json!(video_title));
        }
    }
}

fn sync_merge_view(task: &mut Value) {
    let sid = task.get("seriesId").cloned().unwrap_or(json!(""));
    let title = task.get("seriesTitle").cloned().unwrap_or(json!(""));
    if let Some(obj) = task.as_object_mut() {
        obj.entry("series_id".to_string()).or_insert(sid);
        obj.entry("series_title".to_string()).or_insert(title);
    }
}

fn task_dir(root: &str, task: &Value, settings: &Value) -> String {
    if let Some(dir) = task
        .get("customDir")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return dir.to_string();
    }
    let info = task
        .get("hongguoInfo")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let sid = jstr(&info, "series_id");
    let title = jstr(&info, "series_title");
    let dir = cleanup::series_download_dir(root, &sid, &title);
    let _ = settings;
    dir
}

fn record_quality_notice(rt: &LiveRuntime, id: &str, notice: &str) {
    if let Ok(mut state) = rt.inner.lock() {
        if let Some(task) = state.queue.tasks.iter_mut().find(|t| jstr(t, "id") == id) {
            task["qualityNotice"] = json!(notice);
        }
    }
}

fn update_task_progress(rt: &LiveRuntime, id: &str, received: u64, total: u64) {
    if let Ok(mut state) = rt.inner.lock() {
        if let Some(task) = state.queue.tasks.iter_mut().find(|t| jstr(t, "id") == id) {
            task["receivedBytes"] = json!(received);
            task["totalBytes"] = json!(total);
            if total > 0 {
                let percent = ((received as f64 / total as f64) * 100.0).floor().min(99.0) as i64;
                task["progress"] = json!(percent);
            }
        }
    }
}

fn update_task_fields(rt: &LiveRuntime, id: &str, patch: Value) {
    if let Ok(mut state) = rt.inner.lock() {
        if let Some(task) = state.queue.tasks.iter_mut().find(|t| jstr(t, "id") == id) {
            if let (Some(obj), Some(patch_obj)) = (task.as_object_mut(), patch.as_object()) {
                for (k, v) in patch_obj {
                    obj.insert(k.clone(), v.clone());
                }
            }
            sync_task_view(task);
        }
    }
}

fn fetch_remote(
    url: &str,
    headers: &[(String, String)],
    proxy: &hg_net::http::ProxyMode,
) -> Result<HlsFetchResponse, String> {
    let mut request = hg_net::http::HttpRequest::get(url)
        .timeout_ms(60_000)
        .max_redirects(5)
        .max_bytes(512 * 1024 * 1024);
    for (name, value) in headers {
        request.headers.insert(name.clone(), value.clone());
    }
    let response = hg_net::http::request(proxy, &request)?;
    Ok(HlsFetchResponse {
        status: response.status,
        headers: response.headers.into_iter().collect(),
        body: response.body,
        final_url: None,
    })
}

fn play_headers(play_info: &Value) -> Vec<(String, String)> {
    let source = jstr(play_info, "source");
    let web = source == "web";
    let ua = {
        let explicit = jstr(play_info, "userAgent");
        if !explicit.is_empty() {
            explicit
        } else if web {
            WEB_UA.to_string()
        } else {
            VIDEO_UA.to_string()
        }
    };
    let referer = {
        let explicit = jstr(play_info, "referer");
        if !explicit.is_empty() {
            explicit
        } else if web {
            WEB_REFERER.to_string()
        } else {
            VIDEO_REFERER.to_string()
        }
    };
    vec![
        ("User-Agent".into(), ua),
        ("Accept-Encoding".into(), "identity".into()),
        ("Referer".into(), referer),
    ]
}

pub struct RuntimeState {
    pub settings: Value,
    pub queue: DownloadQueue,
    pub merge_tasks: Vec<Value>,
    pub registry: Vec<Value>,
    pub playback: Value,
    pub source_probes: Value,
    pub last_custom_plan: Option<Value>,
    pub action_log: Vec<String>,
    pub search_cursors: HashMap<String, Value>,
    pub merge_cancels: HashMap<String, Arc<AtomicBool>>,
    pub nas_busy: HashSet<String>,
    pub fingerprint_rotations: i64,
    pub source_service: Option<Arc<Mutex<SourceService<GuardedTransport>>>>,
    pub offline: bool,
}

pub struct LiveRuntime {
    pub data_dir: PathBuf,
    pub inner: Mutex<RuntimeState>,
    pub proxy_config: ProxyConfig,
    pub sqlite: Mutex<Option<SqliteStore>>,
    pub semaphore: Arc<Semaphore>,
}

impl LiveRuntime {
    pub fn new(data_dir: PathBuf, proxy_config: ProxyConfig) -> Arc<Self> {
        let _ = std::fs::create_dir_all(&data_dir);
        let open = open_store(&data_dir);
        let (saved_settings, raw_tasks, merge_raw, registry, playback, announcement_unused) =
            match open {
                Some(mut store) => {
                    let settings = store.get_settings().ok();
                    let tasks = store.get_tasks().unwrap_or_default();
                    let merges = store.get_merge_tasks().unwrap_or_default();
                    let registry = store.get_series().unwrap_or_default();
                    let playback = store.get_playback().unwrap_or_else(|_| json!({}));
                    (settings, tasks, merges, registry, playback, ())
                }
                None => (None, Vec::new(), Vec::new(), Vec::new(), json!({}), ()),
            };
        let _ = announcement_unused;
        let default_root = default_download_root(&data_dir);
        let settings = hg_core::settings::get_current_settings(
            saved_settings.as_ref(),
            &default_root,
            false,
            &proxy_config,
        );
        let (mut tasks, _migrated) = load_download_tasks(raw_tasks);
        for task in tasks.iter_mut() {
            sync_task_view(task);
        }
        let mut merge_tasks = merge_runner::load_merge_tasks(merge_raw);
        for task in merge_tasks.iter_mut() {
            sync_merge_view(task);
        }
        let root = jstr(&settings, "root");
        let max_concurrent = ji64(&settings, "max_concurrent", 3).max(1) as usize;
        let queue = DownloadQueue::new(tasks, max_concurrent, settings.clone(), &root);
        let sqlite = SqliteStore::open(&data_dir, None).ok();
        let offline = std::env::var("HG_GUI_OFFLINE").ok().as_deref() == Some("1");
        let source_service = if offline {
            None
        } else {
            Some(Arc::new(Mutex::new(SourceService::new(Arc::new(
                GuardedTransport::default(),
            )))))
        };
        let runtime = Arc::new(Self {
            data_dir,
            inner: Mutex::new(RuntimeState {
                settings,
                queue,
                merge_tasks,
                registry,
                playback,
                source_probes: json!({}),
                last_custom_plan: None,
                action_log: Vec::new(),
                search_cursors: HashMap::new(),
                merge_cancels: HashMap::new(),
                nas_busy: HashSet::new(),
                fingerprint_rotations: 0,
                source_service,
                offline,
            }),
            proxy_config,
            sqlite: Mutex::new(sqlite),
            semaphore: Semaphore::new(8),
        });
        // Background scheduler for due retries and queue pumping; exits when runtime drops.
        let weak: Weak<LiveRuntime> = Arc::downgrade(&runtime);
        let _ = std::thread::Builder::new()
            .name("hg-live-scheduler".into())
            .spawn(move || loop {
                std::thread::sleep(Duration::from_millis(1500));
                let Some(rt) = weak.upgrade() else { break };
                rt.tick();
            });
        runtime
    }

    pub fn log(&self, entry: String) {
        if let Ok(mut state) = self.inner.lock() {
            state.action_log.push(entry);
            if state.action_log.len() > 1000 {
                let start = state.action_log.len() - 1000;
                state.action_log.drain(0..start);
            }
        }
    }

    pub fn with_store<T>(&self, f: impl FnOnce(&mut Store) -> Result<T, String>) -> Option<T> {
        let _guard = PERSIST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let mut store = open_store(&self.data_dir)?;
        Some(f(&mut store).ok()?)
    }

    pub fn persist_settings(&self, settings: &Value) {
        let _ = self.with_store(|store| {
            store
                .save_settings(settings, false)
                .map_err(|e| e.to_string())
        });
    }

    pub fn persist_tasks(&self, tasks: &[Value]) {
        let value = Value::Array(tasks.to_vec());
        let _ = self.with_store(|store| store.save_tasks(&value).map_err(|e| e.to_string()));
        if let Ok(mut guard) = self.sqlite.lock() {
            if let Some(sqlite) = guard.as_ref() {
                let _ = sqlite.sync_downloads_snapshot(tasks);
            }
        }
    }

    pub fn persist_merge_tasks(&self, tasks: &[Value]) {
        let value = merge_runner::serializable_merge_tasks(tasks);
        let _ = self.with_store(|store| store.save_merge_tasks(&value).map_err(|e| e.to_string()));
    }

    pub fn persist_series(&self, registry: &[Value]) {
        let _ = self.with_store(|store| {
            store
                .save_series(&Value::Array(registry.to_vec()))
                .map_err(|e| e.to_string())
        });
    }

    pub fn persist_playback(&self, playback: Value) {
        let _ = self.with_store(|store| store.save_playback(playback).map_err(|e| e.to_string()));
    }

    pub fn kv_get(&self, key: &str) -> Option<String> {
        let guard = self.sqlite.lock().ok()?;
        let sqlite = guard.as_ref()?;
        sqlite
            .get_kv(key)
            .and_then(|v| v.as_str().map(ToString::to_string))
    }

    pub fn kv_set(&self, key: &str, value: Option<&str>) {
        if let Ok(guard) = self.sqlite.lock() {
            if let Some(sqlite) = guard.as_ref() {
                match value {
                    Some(v) => sqlite.set_kv(key, Some(&Value::String(v.to_string()))),
                    None => sqlite.set_kv(key, None),
                }
            }
        }
    }

    pub fn snapshot_tasks(&self) -> Vec<Value> {
        let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut tasks = state.queue.serializable_tasks();
        for t in tasks.iter_mut() {
            sync_task_view(t);
        }
        tasks
    }

    pub fn snapshot_merge_tasks(&self) -> Vec<Value> {
        let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut tasks = state.merge_tasks.clone();
        for t in tasks.iter_mut() {
            sync_merge_view(t);
        }
        tasks
    }

    pub(crate) fn snapshot_settings(&self) -> Value {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .settings
            .clone()
    }

    pub(crate) fn snapshot_settings_for_closure(&self) -> Value {
        self.snapshot_settings()
    }

    pub fn tick(self: &Arc<Self>) {
        let now = now_ms();
        {
            let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let due = state.queue.due_retries(now);
            let mut changed = false;
            for id in due {
                let expected = state
                    .queue
                    .tasks
                    .iter()
                    .find(|t| jstr(t, "id") == id)
                    .and_then(|t| t.get("retryAt").and_then(Value::as_i64))
                    .unwrap_or(0);
                if state
                    .queue
                    .fire_retry(&id, expected, |_| Ok(()))
                    .unwrap_or(false)
                {
                    changed = true;
                }
            }
            if changed {
                let tasks = state.queue.serializable_tasks();
                drop(state);
                self.persist_tasks(&tasks);
            }
        }
        self.pump();
    }

    pub fn pump(self: &Arc<Self>) {
        let now = now_ms();
        let started: Vec<(Value, Arc<AtomicBool>)> = {
            let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            state.queue.settings = state.settings.clone();
            let root = jstr(&state.settings, "root");
            if !root.is_empty() {
                state.queue.root = root;
            }
            state.queue.max_concurrent =
                ji64(&state.settings, "max_concurrent", 3).clamp(1, 10) as usize;
            state.queue.enqueue_pending_tasks();
            let tasks = state.queue.pump(now);
            tasks
                .into_iter()
                .filter_map(|task| {
                    let id = jstr(&task, "id");
                    let flag = state.queue.cancel_flag(&id)?;
                    Some((task, flag))
                })
                .collect()
        };
        for (task, cancel) in started {
            let id = jstr(&task, "id");
            update_task_fields(
                self,
                &id,
                json!({"status": "downloading", "progress": 0, "receivedBytes": 0, "totalBytes": 0, "error": "", "retryAt": null}),
            );
            let rt = Arc::clone(self);
            let spawned = std::thread::Builder::new()
                .name(format!("hg-download-{id}"))
                .spawn(move || {
                    rt.run_download_worker(task, cancel);
                });
            if spawned.is_err() {
                update_task_fields(
                    self,
                    &id,
                    json!({"status": "failed", "error": "无法创建下载线程"}),
                );
                if let Ok(mut state) = self.inner.lock() {
                    state.queue.finish_task(&id, "unknown", now_ms());
                }
            }
        }
    }

    fn finish_download_slot(
        self: &Arc<Self>,
        id: &str,
        provider: &str,
        cancelled: bool,
        failure: Option<QueueFailure>,
    ) {
        let mut persist_after = false;
        {
            let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let now = now_ms();
            if cancelled
                || state
                    .queue
                    .tasks
                    .iter()
                    .find(|t| jstr(t, "id") == id)
                    .map(|t| jstr(t, "status") == "stopped")
                    .unwrap_or(false)
            {
                state.queue.finish_task(id, provider, now);
                if let Some(task) = state.queue.tasks.iter_mut().find(|t| jstr(t, "id") == id) {
                    if jstr(task, "status") != "completed" {
                        task["status"] = json!("stopped");
                        if jstr(task, "error").is_empty() {
                            task["error"] = json!("已取消");
                        }
                        sync_task_view(task);
                    }
                }
                persist_after = true;
            } else if let Some(err) = failure {
                state.queue.finish_task(id, provider, now);
                let save = |_tasks: &[Value]| -> Result<(), String> { Ok(()) };
                state.queue.schedule_failure(id, &err, now, save);
                if let Some(task) = state.queue.tasks.iter_mut().find(|t| jstr(t, "id") == id) {
                    sync_task_view(task);
                }
                persist_after = true;
            } else {
                state.queue.finish_task(id, provider, now);
            }
        }
        if persist_after {
            let tasks = {
                let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                state.queue.serializable_tasks()
            };
            self.persist_tasks(&tasks);
        }
        self.pump();
    }

    fn run_download_worker(self: Arc<Self>, mut task: Value, cancel: Arc<AtomicBool>) {
        let id = jstr(&task, "id");
        let result = self.execute_download(&mut task, &cancel, &id);
        let provider = jstr(&task, "sourceProvider");
        let provider = if provider.is_empty() {
            "hongguo".to_string()
        } else {
            provider
        };
        let cancelled = cancel.load(Ordering::SeqCst)
            || result
                .as_ref()
                .err()
                .map(|(code, _)| code == "ERR_CANCELED")
                .unwrap_or(false);
        match result {
            Ok(()) => {
                let mut patch = task.clone();
                patch["status"] = json!("completed");
                update_task_fields(&self, &id, patch);
                self.finish_download_slot(&id, &provider, false, None);
            }
            Err((code, message)) => {
                if cancelled {
                    self.finish_download_slot(&id, &provider, true, None);
                } else {
                    let failure = if code.starts_with("SOURCE_")
                        || code == "DEVICE_REGISTRATION_FAILED"
                        || code == "EMPTY_RESPONSE"
                    {
                        QueueFailure::from_value(
                            &task.get("_lastFailure").cloned().unwrap_or(Value::Null),
                        )
                    } else {
                        QueueFailure::simple(&code, &message)
                    };
                    let _ = failure;
                    self.finish_download_slot(
                        &id,
                        &provider,
                        false,
                        Some(QueueFailure::simple(&code, &message)),
                    );
                }
            }
        }
    }

    fn resolve_download_play(
        &self,
        task: &Value,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Value, (String, String)> {
        if cancel.load(Ordering::SeqCst) {
            return Err(("ERR_CANCELED".into(), "已取消".into()));
        }
        let info = task
            .get("hongguoInfo")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let vid = jstr(&info, "vid");
        let sid = jstr(&info, "series_id");
        let quality =
            normalize_download_quality(task.get("downloadQuality").and_then(Value::as_str))
                .unwrap_or("auto");
        let transport = GuardedTransport::default();
        let result = if vid.starts_with("xifan:") {
            hg_sources::live_adapters::xifan_fetch_play_url_single_with(
                &transport,
                &vid,
                Some(&sid),
            )
        } else if vid.starts_with("hema:") {
            hg_sources::live_adapters::hema_fetch_play_url_single_with(&transport, &vid, Some(&sid))
        } else if vid.starts_with("reelshort:") {
            hg_sources::live_adapters::reelshort_fetch_play_url_single_with(
                &transport,
                &vid,
                Some(&sid),
            )
        } else if vid.starts_with("dramabox:") {
            hg_sources::live_adapters::dramabox_fetch_play_url_single_with(
                &transport,
                &vid,
                Some(&sid),
            )
        } else if vid.starts_with("custom:") {
            let sources = {
                let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                state
                    .settings
                    .get("custom_sources")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
            };
            hg_sources::custom::fetch_play_url_single(&sources, &vid, Some(&sid))
        } else {
            let settings = {
                let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                state.settings.clone()
            };
            let mut options =
                PlayUrlOptions::new(quality).map_err(|e| ("INVALID_OPTIONS".into(), e))?;
            options.sid = Some(sid.clone());
            options.content_type = {
                let ct = jstr(&info, "content_type");
                if ct.is_empty() {
                    "1004".into()
                } else {
                    ct
                }
            };
            options.allow_lower_quality =
                quality != "auto" && jbool(&settings, "download_allow_lower_quality", true);
            let codec = normalize_download_codec(
                task.get("downloadCodec")
                    .and_then(Value::as_str)
                    .or_else(|| settings.get("download_codec").and_then(Value::as_str)),
            )
            .unwrap_or_else(|_| "h264".into());
            if codec == "h264" || codec == "hevc" {
                options.prefer_codec = codec.clone();
            }
            let disabled: Vec<String> = settings
                .get("playback_disabled_sources")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(ToString::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let mut order: Vec<String> = settings
                .get("playback_source_order")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(ToString::to_string))
                        .filter(|id| {
                            ["app_race", "app", "web", "sdk", "openhongguo"].contains(&id.as_str())
                                && !disabled.contains(id)
                        })
                        .collect()
                })
                .unwrap_or_default();
            if order.is_empty() {
                order = vec!["app_race".into(), "app".into(), "web".into()];
            }
            options.source_order = Some(order);
            options.strict_source_order = false;
            options.bypass_cache = true;
            let service_opt = {
                let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                state.source_service.clone()
            };
            let Some(service) = service_opt else {
                return Err(("SOURCE_UNAVAILABLE".into(), "离线模式下无法获取片源".into()));
            };
            let mut guard = service.lock().unwrap_or_else(|p| p.into_inner());
            guard.fetch_play_url_paced(&vid, &options)
        };
        if cancel.load(Ordering::SeqCst) {
            return Err(("ERR_CANCELED".into(), "已取消".into()));
        }
        let url = jstr(&result, "url");
        if url.is_empty() {
            let code = jstr(&result, "code");
            let error = jstr(&result, "error");
            return Err((
                if code.is_empty() {
                    "SOURCE_UNAVAILABLE".into()
                } else {
                    code
                },
                if error.is_empty() {
                    "未取得可播放的片源".into()
                } else {
                    error
                },
            ));
        }
        Ok(result)
    }

    fn execute_download(
        self: &Arc<Self>,
        task: &mut Value,
        cancel: &Arc<AtomicBool>,
        id: &str,
    ) -> Result<(), (String, String)> {
        let settings = {
            let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            state.settings.clone()
        };
        let root = {
            let r = jstr(&settings, "root");
            if r.trim().is_empty() {
                default_download_root(&self.data_dir)
            } else {
                r
            }
        };
        let info = task
            .get("hongguoInfo")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let vid = jstr(&info, "vid");
        let sid = jstr(&info, "series_id");
        let series_title = jstr(&info, "series_title");
        let vid_index = ji64(&info, "vid_index", 0);
        let ep_title = jstr(&info, "ep_title");
        let quality =
            normalize_download_quality(task.get("downloadQuality").and_then(Value::as_str))
                .unwrap_or("auto")
                .to_string();
        let target_codec = normalize_download_codec(
            task.get("downloadCodec")
                .and_then(Value::as_str)
                .or_else(|| settings.get("download_codec").and_then(Value::as_str)),
        )
        .unwrap_or_else(|_| "h264".into());
        let numeric = !vid.is_empty() && vid.len() <= 30 && vid.bytes().all(|b| b.is_ascii_digit());
        let allow_lower =
            quality != "auto" && numeric && jbool(&settings, "download_allow_lower_quality", true);
        let dir = task_dir(&root, task, &settings);
        let final_path = {
            let existing = jstr(task, "savePath");
            if !existing.is_empty() {
                existing
            } else {
                let filename = task
                    .get("filename")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| {
                        cleanup::unique_episode_filename(
                            &settings,
                            &series_title,
                            vid_index,
                            &ep_title,
                        )
                    });
                Path::new(&dir).join(&filename).display().to_string()
            }
        };
        if final_path.is_empty() {
            return Err(("FS_ERROR".into(), "下载保存路径无效".into()));
        }
        let parent = Path::new(&final_path)
            .parent()
            .unwrap_or_else(|| Path::new(&dir));
        if let Err(err) = std::fs::create_dir_all(parent) {
            return Err(("FS_ERROR".into(), err.to_string()));
        }
        let nas_destination = task
            .get("nasDestination")
            .filter(|v| v.is_object())
            .cloned();
        if nas_destination.is_none() {
            if let Some(identity) = task.get("directoryIdentity") {
                if let Err(err) = cleanup::validate_directory_identity(identity, &final_path) {
                    return Err(("FS_ERROR".into(), err));
                }
            }
        }
        update_task_fields(
            self,
            id,
            json!({"savePath": final_path, "customDir": dir, "status": "downloading"}),
        );
        if task.get("directoryIdentity").is_none() && nas_destination.is_none() {
            if let Ok(identity) = cleanup::read_directory_identity(parent) {
                let value = identity.to_json();
                task["directoryIdentity"] = value.clone();
                update_task_fields(self, id, json!({"directoryIdentity": value}));
            }
        }
        let ffmpeg = ffmpeg_tool("ffmpeg");
        let ffprobe = ffmpeg_tool("ffprobe");
        let runner = StdProcessRunner;
        let platform_name = platform();
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x64"
        };
        // Existing complete file: verify and complete without network transfer.
        if Path::new(&final_path).exists() {
            let tools = pipeline::QualityTools {
                runner: &runner,
                ffprobe: Some(&ffprobe),
                ffmpeg: Some(&ffmpeg),
                cancel: Some(cancel.clone()),
                platform: platform_name,
            };
            let verified =
                pipeline::verify_download_quality(&final_path, &quality, true, true, 0.0, &tools)
                    .map_err(|e| (e.code, e.message))?;
            let mut completion_task = task.clone();
            let mut req = CompletionRequest {
                task: &mut completion_task,
                final_path: &final_path,
                mode: CompletionMode::Existing,
                actual_quality: Some(verified.quality.clone()),
                on_nas_export: None,
            };
            let _ = complete_download_task(&mut req).map_err(|e| ("FS_ERROR".into(), e))?;
            completion_task["actualQuality"] = json!(verified.quality);
            if let Some(dest) = nas_destination.as_ref() {
                if let Err(err) = nas::copy_nas_episode_value(&completion_task, dest) {
                    completion_task["nasWarning"] = json!(err);
                }
            }
            *task = completion_task;
            update_task_fields(self, id, task.clone());
            return Ok(());
        }
        let play_info = self.resolve_download_play(task, cancel)?;
        if jstr(&play_info, "codec") == "bytevc2" && target_codec == "hevc" {
            pipeline::ensure_bytevc2_hevc_encoder(
                &runner,
                &ffmpeg,
                platform_name,
                Some(cancel.clone()),
            )
            .map_err(|e| (e.code, e.message))?;
        }
        let provider = {
            let p = jstr(&play_info, "sourceProvider");
            if p.is_empty() {
                jstr(&play_info, "source")
            } else {
                p
            }
        };
        let provider = if provider.is_empty() {
            "hongguo".to_string()
        } else {
            provider
        };
        task["sourceProvider"] = json!(provider);
        update_task_fields(self, id, json!({"sourceProvider": provider}));
        let temp = format!("{final_path}.part.tmp");
        let hls_temp = format!("{final_path}.hls.tmp.mp4");
        let bytevc2_temp = format!("{final_path}.bytevc2.tmp.mp4");
        let _ = std::fs::remove_file(&temp);
        let _ = std::fs::remove_file(&hls_temp);
        let _ = std::fs::remove_file(&bytevc2_temp);
        let format = jstr(&play_info, "format").to_ascii_lowercase();
        let proxy_mode = if jbool(&settings, "proxy_enabled", false) {
            hg_net::http::proxy_mode_from_resolved(&self.proxy_config.resolve(Some(&settings)))
        } else {
            hg_net::http::ProxyMode::System
        };
        let headers = play_headers(&play_info);
        let downloaded_temp: String;
        let duration_expected = play_info
            .get("duration")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        if needs_mp4_remux(Some(&play_info))
            || matches!(
                format.as_str(),
                "hls" | "webm" | "mov" | "flv" | "ts" | "mkv"
            )
        {
            let url = jstr(&play_info, "url");
            let ffmpeg_opt = Some(ffmpeg.as_str());
            let proxy_clone = proxy_mode.clone();
            let headers_clone = headers.clone();
            let cancel_clone = cancel.clone();
            let ffmpeg_clone = ffmpeg.clone();
            let result = if format == "hls" || url.to_ascii_lowercase().contains(".m3u8") {
                remux_hls_with(
                    &url,
                    Path::new(&hls_temp),
                    ffmpeg_opt,
                    &headers,
                    |href, hdrs| {
                        if cancel_clone.load(Ordering::SeqCst) {
                            return Err("已取消".into());
                        }
                        let hdrs = if hdrs.is_empty() {
                            headers_clone.clone()
                        } else {
                            hdrs.to_vec()
                        };
                        fetch_remote(href, &hdrs, &proxy_clone)
                    },
                    |program, args| {
                        let out = runner.run(program, args, None, 0, Some(cancel_clone.clone()));
                        if out.ok() {
                            Ok(())
                        } else if out.cancelled {
                            Err("已取消".into())
                        } else {
                            Err(format!("视频封装失败：{}", out.stderr.trim()))
                        }
                    },
                    None,
                )
            } else {
                remux_direct_media_with(
                    &url,
                    Path::new(&hls_temp),
                    ffmpeg_opt,
                    &format,
                    &headers,
                    |href, hdrs| fetch_remote(href, hdrs, &proxy_clone),
                    |program, args| {
                        let out = runner.run(program, args, None, 0, Some(cancel_clone.clone()));
                        if out.ok() {
                            Ok(())
                        } else if out.cancelled {
                            Err("已取消".into())
                        } else {
                            Err(format!("视频封装失败：{}", out.stderr.trim()))
                        }
                    },
                    None,
                )
            };
            let _ = ffmpeg_clone;
            result.map_err(|e| ("MEDIA_TRANSFER_ERROR".into(), e))?;
            downloaded_temp = hls_temp.clone();
        } else {
            let options = DownloadOptions {
                cancel: Some(cancel.clone()),
                ..Default::default()
            };
            let picker = Arc::new(CdnLinePicker::new());
            let sem = self.semaphore.clone();
            let cfg = MediaHttpConfig {
                proxy: proxy_mode.clone(),
                guard: !vid.starts_with("custom:"),
                trusted_official_dns: false,
            };
            {
                let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(t) = state.queue.tasks.iter_mut().find(|t| jstr(t, "id") == id) {
                    t["status"] = json!("downloading");
                }
            }
            let last_report = Arc::new(AtomicU64::new(0));
            let rt_progress = Arc::clone(self);
            let id_owned = id.to_string();
            let cancel_for_progress = cancel.clone();
            let progress = move |received: u64, total: u64| {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let prev = last_report.load(Ordering::Relaxed);
                if now.saturating_sub(prev) >= 300 || received == total {
                    last_report.store(now, Ordering::Relaxed);
                    if !cancel_for_progress.load(Ordering::SeqCst) {
                        update_task_progress(&rt_progress, &id_owned, received, total);
                    }
                }
            };
            let cfg_ref = &cfg;
            let result = parallel::download_media_to_file_signal(
                &play_info,
                &temp,
                |candidate, start, end, _abort| {
                    parallel::request_media_http(candidate, start, end, cfg_ref)
                },
                &options,
                picker,
                sem,
                Some(progress),
            );
            result.map_err(|e| (e.code, e.message))?;
            downloaded_temp = temp.clone();
        }
        // CENC decrypt / ByteVC2 conversion before finalize.
        let source_key = jstr(&play_info, "contentKey");
        let spade_a = jstr(&play_info, "spadeA");
        let mut current_temp = downloaded_temp.clone();
        let mut decoded_temp: Option<String> = None;
        if !source_key.is_empty() || (!spade_a.is_empty() && jstr(&play_info, "codec") != "bytevc2")
        {
            let key = if !source_key.is_empty() {
                source_key.clone()
            } else {
                hg_download::decrypt::derive_key(&spade_a)
                    .map(|bytes| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>())
                    .unwrap_or_default()
            };
            if key.len() == 32 {
                let dec2 = format!("{final_path}.dec.tmp");
                let out = pipeline::decrypt_content_key_download(
                    &runner,
                    Some(&ffmpeg),
                    &current_temp,
                    &dec2,
                    &key,
                    Some(cancel.clone()),
                    || Ok(()),
                )
                .map_err(|e| (e.code, e.message))?;
                let _ = out;
                current_temp = dec2;
            } else if let Some(key_bytes) = hg_download::decrypt::derive_key(&spade_a) {
                let dec2 = format!("{final_path}.dec.tmp");
                if let Err(e) = hg_download::decrypt::decrypt_mp4_file(
                    Path::new(&current_temp),
                    Path::new(&dec2),
                    &key_bytes,
                    Some(cancel.clone()),
                ) {
                    return Err((e.code, e.message));
                }
                current_temp = dec2;
            }
            decoded_temp = Some(current_temp.clone());
        }
        if jstr(&play_info, "codec") == "bytevc2" {
            let bytevc2_exe = ffmpeg_tool("bytevc2");
            let key_opt = if source_key.is_empty() {
                None
            } else {
                Some(source_key.as_str())
            };
            let mut opts = pipeline::Bytevc2Options {
                executable: Some(bytevc2_exe.as_str()),
                input: &current_temp,
                output: &bytevc2_temp,
                content_key: key_opt,
                duration: duration_expected,
                fast_conversion: jbool(&settings, "fast_conversion", false),
                max_bytes: 8.0 * 1024.0 * 1024.0 * 1024.0,
                cancel: Some(cancel.clone()),
                runner: &runner,
                platform: platform_name,
                arch,
                on_progress: None,
                on_phase: None,
                on_output_created: None,
                reserve_output: None,
            };
            pipeline::convert_bytevc2(&mut opts).map_err(|e| (e.code, e.message))?;
            current_temp = bytevc2_temp.clone();
        }
        if cancel.load(Ordering::SeqCst) {
            let _ = std::fs::remove_file(&current_temp);
            return Err(("ERR_CANCELED".into(), "已取消".into()));
        }
        let transcoded_temp = format!("{final_path}.codec.tmp.mp4");
        let _ = std::fs::remove_file(&transcoded_temp);
        let notice_slot = std::sync::Mutex::new(String::new());
        let mut final_opts = FinalizeOptions {
            source_file: &current_temp,
            transcoded_path: &transcoded_temp,
            final_path: &final_path,
            target_codec: &target_codec,
            quality: &quality,
            allow_lower_quality: allow_lower,
            strict_quality: false,
            expected_duration: duration_expected,
            fast_conversion: jbool(&settings, "fast_conversion", false),
            ffmpeg: Some(&ffmpeg),
            ffprobe: Some(&ffprobe),
            runner: &runner,
            platform: platform_name,
            arch,
            cancel: Some(cancel.clone()),
            check_source: None,
            check_transcoded: None,
            on_quality_notice: Some(Box::new(|notice| {
                notice_slot
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push_str(notice);
            })),
            on_progress: None,
            reserve_transcoded: None,
        };
        let finalized = pipeline::finalize_media_file(&mut final_opts).map_err(|e| {
            let _ = std::fs::remove_file(&current_temp);
            let _ = std::fs::remove_file(&transcoded_temp);
            (e.code, e.message)
        })?;
        drop(final_opts);
        let notice = notice_slot.into_inner().unwrap_or_else(|p| p.into_inner());
        let _ = std::fs::remove_file(&current_temp);
        if let Some(decoded) = decoded_temp {
            let _ = std::fs::remove_file(decoded);
        }
        let _ = std::fs::remove_file(&transcoded_temp);
        // Offline extras (danmaku/comments sidecars) when available.
        if numeric {
            let dm = hg_sources::danmaku::fetch_danmaku(
                &json!({"seriesId": sid, "vid": vid, "limit": 3000, "fresh": false}),
            );
            if !jbool(&dm, "success", false) {
                if let Ok(details) = self.fetch_public_details_for_extras(&sid, &vid) {
                    let _ = hg_download::extras::save_download_extras(
                        &final_path,
                        None,
                        details.get("episode_reviews"),
                        None,
                        Some(task),
                    );
                }
            } else {
                let comments = self.fetch_public_details_for_extras(&sid, &vid).ok();
                let comments_value = comments
                    .as_ref()
                    .and_then(|d| d.get("episode_reviews").cloned());
                let _ = hg_download::extras::save_download_extras(
                    &final_path,
                    Some(&dm),
                    comments_value.as_ref(),
                    None,
                    Some(task),
                );
            }
        }
        let mut completion_task = task.clone();
        completion_task["qualityNotice"] = json!(notice);
        completion_task["actualQuality"] = json!(finalized.quality);
        completion_task["receivedBytes"] =
            json!(std::fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0));
        completion_task["totalBytes"] = completion_task["receivedBytes"].clone();
        let mut req = CompletionRequest {
            task: &mut completion_task,
            final_path: &final_path,
            mode: CompletionMode::Fresh,
            actual_quality: Some(finalized.quality.clone()),
            on_nas_export: None,
        };
        complete_download_task(&mut req).map_err(|e| ("FS_ERROR".into(), e))?;
        if let Some(dest) = nas_destination.as_ref() {
            match nas::copy_nas_episode_value(&completion_task, dest) {
                Ok(_) => {}
                Err(err) => completion_task["nasWarning"] = json!(err),
            }
        }
        if complete_after_late_cancel(cancel.load(Ordering::SeqCst)) {
            let events = complete_published_after_late_cancel(
                &mut completion_task,
                &final_path,
                Some(&finalized.quality),
            )
            .map_err(|e| ("FS_ERROR".into(), e))?;
            let _ = events;
        }
        *task = completion_task;
        update_task_fields(self, id, task.clone());
        Ok(())
    }

    fn fetch_public_details_for_extras(&self, sid: &str, vid: &str) -> Result<Value, String> {
        let value = hg_sources::public_details::fetch_public_details(sid, vid, 20, true);
        if jbool(&value, "success", false) {
            Ok(value)
        } else {
            Err(jstr(&value, "error"))
        }
    }

    pub fn submit_episodes(
        self: &Arc<Self>,
        episodes: &[Value],
        series_id: &str,
        series_title: &str,
        cover: &str,
        quality: &str,
    ) -> Result<usize, String> {
        let settings = {
            let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            state.settings.clone()
        };
        let normalized_quality = normalize_download_quality(Some(quality)).map_err(|e| e)?;
        let codec =
            normalize_download_codec(settings.get("download_codec").and_then(Value::as_str))
                .unwrap_or_else(|_| "h264".into());
        let root = {
            let r = jstr(&settings, "root");
            if r.trim().is_empty() {
                default_download_root(&self.data_dir)
            } else {
                r
            }
        };
        let clean_title = hg_core::naming::sanitize_folder_name(series_title);
        let clean_title = if clean_title.is_empty() {
            "红果短剧".to_string()
        } else {
            clean_title
        };
        let dir = cleanup::series_download_dir(&root, series_id, &clean_title);
        let _ = std::fs::create_dir_all(&dir);
        let dir_identity = cleanup::read_directory_identity(Path::new(&dir))
            .ok()
            .map(|i| i.to_json());
        let now = now_ms();
        let batch_id = format!("hongguobatch_{}", hg_core::download_temp::uuid_v4());
        let mut added = 0usize;
        let mut persisted_changes = false;
        for ep in episodes {
            let vid = jstr(ep, "vid");
            let vid_index = ji64(ep, "vid_index", 0);
            if vid.is_empty() || vid_index <= 0 {
                continue;
            }
            {
                let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                let dup = state.queue.tasks.iter().position(|t| {
                    jstr(t, "hongguoInfo.vid") == vid
                        || t.pointer("/hongguoInfo/vid").and_then(Value::as_str)
                            == Some(vid.as_str())
                });
                if let Some(index) = dup {
                    let mut requeue_id: Option<String> = None;
                    {
                        let task = &mut state.queue.tasks[index];
                        let status = jstr(task, "status");
                        if matches!(status.as_str(), "pending" | "downloading")
                            && jstr(task, "downloadQuality") != normalized_quality
                        {
                            return Err(
                                "同一集已有其他清晰度的下载任务，请先停止该任务再重新选择".into()
                            );
                        }
                        if matches!(status.as_str(), "stopped" | "failed")
                            || (status == "completed"
                                && !task
                                    .get("savePath")
                                    .and_then(Value::as_str)
                                    .map(|p| Path::new(p).exists())
                                    .unwrap_or(false))
                        {
                            let task_id = jstr(task, "id");
                            task["status"] = json!("pending");
                            task["cancelled"] = json!(false);
                            task["progress"] = json!(0);
                            task["receivedBytes"] = json!(0);
                            task["totalBytes"] = json!(0);
                            task["downloadQuality"] = json!(normalized_quality);
                            task["downloadCodec"] = json!(codec);
                            task["error"] = json!("");
                            task["retryAt"] = Value::Null;
                            requeue_id = Some(task_id);
                            sync_task_view(task);
                            added += 1;
                            persisted_changes = true;
                        }
                    }
                    if let Some(task_id) = requeue_id {
                        state.queue.queue.push(task_id);
                    }
                    continue;
                }
            }
            let ep_title = jstr(ep, "title");
            let filename =
                cleanup::unique_episode_filename(&settings, &clean_title, vid_index, &ep_title);
            let final_path = Path::new(&dir).join(&filename).display().to_string();
            let index_str = format!("{vid_index:03}");
            let display_title = format!(
                "《{clean_title}》第{index_str}集{}",
                if ep_title.is_empty() {
                    String::new()
                } else {
                    format!(" {ep_title}")
                }
            );
            let ep_cover = {
                let c = jstr(ep, "cover");
                if c.is_empty() {
                    cover.to_string()
                } else {
                    c
                }
            };
            let task = json!({
                "id": hg_core::download_temp::uuid_v4(),
                "batchId": batch_id,
                "batchInfo": {
                    "batchId": batch_id,
                    "platform": "hongguo",
                    "nickname": format!("《{clean_title}》"),
                    "avatar": cover,
                    "totalCount": episodes.len(),
                    "createTime": now,
                },
                "savePath": final_path,
                "customDir": dir,
                "directoryIdentity": dir_identity,
                "title": display_title,
                "filename": filename,
                "platform": "hongguo",
                "type": "hongguo",
                "downloadQuality": normalized_quality,
                "downloadCodec": codec,
                "status": "pending",
                "progress": 0,
                "receivedBytes": 0,
                "totalBytes": 0,
                "startTime": now,
                "series_id": series_id,
                "series_title": clean_title,
                "vid_index": vid_index,
                "quality": normalized_quality,
                "file": final_path,
                "created_at": now,
                "cover": ep_cover,
                "videoInfo": {
                    "author": clean_title,
                    "title": format!("《{clean_title}》第{index_str}集"),
                    "cover": ep_cover,
                    "aweme_id": vid,
                },
                "hongguoInfo": {
                    "vid": vid,
                    "series_id": series_id,
                    "series_title": clean_title,
                    "vid_index": vid_index,
                    "ep_title": ep_title,
                    "content_type": jstr(ep, "content_type"),
                    "web_available": ep.get("web_available").cloned().unwrap_or(Value::Null),
                    "web_accessible_episodes": ep.get("web_accessible_episodes").cloned().unwrap_or(Value::Null),
                },
            });
            {
                let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                state.queue.tasks.insert(0, task);
                if let Some(id) = state.queue.tasks.first().map(|t| jstr(t, "id")) {
                    state.queue.queue.push(id);
                }
            }
            added += 1;
            persisted_changes = true;
        }
        if persisted_changes {
            let tasks = {
                let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                state.queue.serializable_tasks()
            };
            self.persist_tasks(&tasks);
        }
        self.pump();
        Ok(added)
    }

    pub fn download_action(self: &Arc<Self>, op: &str, args: &Value) -> Value {
        self.tick();
        match op {
            "pause_all" => {
                let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                let result = state.queue.pause_all(now_ms(), |_| Ok(()));
                let tasks = state.queue.serializable_tasks();
                drop(state);
                match result {
                    Ok(count) => {
                        self.persist_tasks(&tasks);
                        json!({"success": true, "count": count})
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "resume_all" => {
                let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                let result = state.queue.resume_all(now_ms(), |_| Ok(()));
                let tasks = state.queue.serializable_tasks();
                drop(state);
                match result {
                    Ok(count) => {
                        self.persist_tasks(&tasks);
                        self.pump();
                        json!({"success": true, "count": count, "needsRefresh": true})
                    }
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            "retry" => {
                let ids = jstr_list(args, "ids");
                let mut count = 0;
                {
                    let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                    if ids.is_empty() {
                        let failed: Vec<String> = state
                            .queue
                            .tasks
                            .iter()
                            .filter(|t| matches!(jstr(t, "status").as_str(), "failed" | "stopped"))
                            .map(|t| jstr(t, "id"))
                            .collect();
                        for id in failed {
                            if state.queue.retry_task(&id, |_| Ok(())).unwrap_or(false) {
                                count += 1;
                            }
                        }
                    } else {
                        for id in ids {
                            if state.queue.retry_task(&id, |_| Ok(())).unwrap_or(false) {
                                count += 1;
                            }
                        }
                    }
                    state.queue.clear_source_backoff();
                    let tasks = state.queue.serializable_tasks();
                    drop(state);
                    if count > 0 {
                        self.persist_tasks(&tasks);
                    }
                }
                self.pump();
                json!({"success": true, "count": count})
            }
            "stop" => {
                let id = jstr(args, "id");
                let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                let ok = state.queue.stop_task(&id, now_ms());
                if let Some(task) = state.queue.tasks.iter_mut().find(|t| jstr(t, "id") == id) {
                    task["status"] = json!("stopped");
                    task["error"] = json!("");
                    task["endTime"] = json!(now_ms());
                    sync_task_view(task);
                }
                let tasks = state.queue.serializable_tasks();
                drop(state);
                if ok {
                    self.persist_tasks(&tasks);
                }
                json!({"success": ok, "error": if ok { String::new() } else { "任务不存在".into() }})
            }
            "delete" => {
                let ids = jstr_list(args, "ids");
                let delete_files = jbool(args, "deleteFiles", false);
                if ids.is_empty() {
                    return json!({"success": false, "error": "没有要删除的任务"});
                }
                let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                for id in &ids {
                    state.queue.stop_task(id, now_ms());
                }
                let merge_tasks = state.merge_tasks.clone();
                let mut tasks = state.queue.tasks.clone();
                let mut stop_task = |_task: &Value| -> Result<(), String> { Ok(()) };
                let mut save = |_tasks: &[Value]| -> Result<(), String> { Ok(()) };
                let result = cleanup::delete_task_records(
                    &mut tasks,
                    &merge_tasks,
                    &ids.iter().map(|id| json!(id)).collect::<Vec<_>>(),
                    delete_files,
                    &mut save,
                    &mut stop_task,
                    |_| Ok(()),
                );
                state.queue.tasks = tasks;
                let snapshot = state.queue.serializable_tasks();
                drop(state);
                if result.count > 0 {
                    self.persist_tasks(&snapshot);
                }
                let mut out = result.to_json();
                out["deletedFiles"] = json!(if delete_files { result.file_count } else { 0 });
                out["needsRefresh"] = json!(true);
                out
            }
            "clear_completed" => {
                let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                let merge_tasks = state.merge_tasks.clone();
                let mut tasks = state.queue.tasks.clone();
                let result = cleanup::clear_completed_records(&mut tasks, &merge_tasks, |_| Ok(()));
                let count = match result {
                    Ok(count) => {
                        let remaining_ids: HashSet<String> =
                            tasks.iter().map(|t| jstr(t, "id")).collect();
                        state.queue.tasks = tasks;
                        state.queue.queue.retain(|id| remaining_ids.contains(id));
                        count
                    }
                    Err(err) => return json!({"success": false, "error": err}),
                };
                let snapshot = state.queue.serializable_tasks();
                drop(state);
                self.persist_tasks(&snapshot);
                json!({"success": true, "count": count})
            }
            "delete_all_downloaded" => {
                let root = {
                    let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                    jstr(&state.settings, "root")
                };
                let (series_ids, settings, merge_tasks) = {
                    let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                    let mut ids: Vec<String> = state
                        .registry
                        .iter()
                        .map(|s| jstr(s, "series_id"))
                        .filter(|s| !s.is_empty())
                        .collect();
                    for t in &state.queue.tasks {
                        let sid2 = t
                            .get("hongguoInfo")
                            .and_then(|i| i.get("series_id"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if !sid2.is_empty() && !ids.contains(&sid2) {
                            ids.push(sid2);
                        }
                    }
                    (ids, state.settings.clone(), state.merge_tasks.clone())
                };
                let mut total_count = 0usize;
                let mut total_freed = 0u64;
                let mut failed = 0usize;
                let mut skipped = 0usize;
                let mut errors: Vec<String> = Vec::new();
                for sid in series_ids {
                    if merge_tasks
                        .iter()
                        .any(|m| jstr(m, "seriesId") == sid && jstr(m, "status") == "running")
                    {
                        skipped += 1;
                        continue;
                    }
                    match self.delete_series_files_inner(&sid, true, &root, &settings) {
                        Ok(result) => {
                            total_count += ji64(&result, "count", 0) as usize;
                            total_freed += result.get("freed").and_then(Value::as_u64).unwrap_or(0);
                            if !jbool(&result, "success", false) {
                                failed += 1;
                                if let Some(e) = result.get("error").and_then(Value::as_str) {
                                    errors.push(e.to_string());
                                }
                            }
                        }
                        Err(err) => {
                            failed += 1;
                            errors.push(err);
                        }
                    }
                }
                let mut out = json!({"success": failed == 0 && errors.is_empty(), "count": total_count, "freed": total_freed, "failed": failed, "skipped": skipped});
                if skipped > 0 {
                    out["warning"] = json!(format!("{skipped} 部剧正在合并，已跳过"));
                }
                if failed > 0 || !errors.is_empty() {
                    out["error"] = json!(errors.join("；"));
                }
                out
            }
            "scan" => {
                let (root, settings, merge_tasks) = {
                    let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                    (
                        jstr(&state.settings, "root"),
                        state.settings.clone(),
                        state.merge_tasks.clone(),
                    )
                };
                let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                let registry = state.registry.clone();
                let mut tasks = state.queue.tasks.clone();
                let added = cleanup::rescan_downloads_from_disk(
                    &mut tasks,
                    &registry,
                    &merge_tasks,
                    &root,
                    &settings,
                );
                let dirs = cleanup::scan_download_directories(&root, &tasks, &settings, &registry);
                let scan_dirs: Vec<PathBuf> = dirs.into_iter().map(PathBuf::from).collect();
                let relinked = cleanup::relink_downloads(&mut tasks, &scan_dirs);
                for t in tasks.iter_mut() {
                    sync_task_view(t);
                }
                let scanned = scan_dirs.len();
                state.queue.tasks = tasks;
                let snapshot = state.queue.serializable_tasks();
                drop(state);
                self.persist_tasks(&snapshot);
                json!({"success": true, "scanned": scanned, "added": added, "updated": relinked.relinked})
            }
            "queue_status" => {
                let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                let tasks = &state.queue.tasks;
                let active = tasks
                    .iter()
                    .filter(|t| jstr(t, "status") == "downloading")
                    .count();
                let queued = tasks
                    .iter()
                    .filter(|t| jstr(t, "status") == "pending")
                    .count();
                let completed = tasks
                    .iter()
                    .filter(|t| jstr(t, "status") == "completed")
                    .count();
                let failed = tasks
                    .iter()
                    .filter(|t| matches!(jstr(t, "status").as_str(), "failed" | "stopped"))
                    .count();
                let max_concurrent_transcode = normalize_max_concurrent_transcodes(
                    state.settings.get("max_concurrent_transcode"),
                );
                json!({
                    "success": true,
                    "active": state.queue.active,
                    "queued": queued,
                    "completed": completed,
                    "failed": failed,
                    "maxConcurrent": state.queue.max_concurrent,
                    "maxConcurrentTranscode": max_concurrent_transcode,
                    "pendingCount": active + queued,
                    "postProcessing": state.queue.active_post,
                    "cooldownUntil": if state.queue.cooldown_until > now_ms() { state.queue.cooldown_until } else { 0 },
                })
            }
            "select_all_failed" => {
                let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                let ids: Vec<String> = state
                    .queue
                    .tasks
                    .iter()
                    .filter(|t| matches!(jstr(t, "status").as_str(), "failed" | "stopped"))
                    .map(|t| jstr(t, "id"))
                    .collect();
                json!({"success": true, "ids": ids})
            }
            "open_folder" => {
                let id = jstr(args, "id");
                let tasks = self.snapshot_tasks();
                let Some(task) = tasks.iter().find(|t| jstr(t, "id") == id).cloned() else {
                    return json!({"success": false, "error": "任务不存在"});
                };
                let file = jstr(&task, "savePath");
                let root = {
                    let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                    jstr(&state.settings, "root")
                };
                let shell = hg_desktop::shell::ShellService::new(Arc::new(
                    hg_desktop::shell::CommandShellBackend::current_platform(),
                ));
                let dir = if let Some(custom) = task
                    .get("customDir")
                    .and_then(Value::as_str)
                    .filter(|s| Path::new(s).exists())
                {
                    custom.to_string()
                } else if !file.is_empty() {
                    Path::new(&file)
                        .parent()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                if dir.is_empty() {
                    return json!({"success": false, "error": "文件夹不存在"});
                }
                let media_root = Some(Path::new(&root));
                let recorded =
                    |p: &str| tasks_owned_contains(&tasks, p) || Path::new(p).starts_with(&dir);
                shell.open_folder(&dir, media_root, &recorded)
            }
            "submit" => {
                let sid = jstr(args, "series_id");
                let title = jstr(args, "series_title");
                let cover = jstr(args, "cover");
                let quality = jstr(args, "quality");
                let raw_eps = jarr(args, "episodes");
                let mut episodes: Vec<Value> = Vec::new();
                if raw_eps.iter().all(|v| v.is_number() || v.is_string()) {
                    let detail = self.pending_detail_for(&sid);
                    let list = detail
                        .as_ref()
                        .map(|d| jarr(d, "episodes"))
                        .unwrap_or_default();
                    for v in raw_eps {
                        let idx = crate::util::as_i64_value(&v);
                        if let Some(ep) = list
                            .iter()
                            .find(|e| ji64(e, "vid_index", 0) == idx)
                            .cloned()
                        {
                            episodes.push(ep);
                        } else {
                            return json!({"success": false, "error": format!("未找到第 {idx} 集分集信息，请重新打开剧集")});
                        }
                    }
                } else {
                    episodes = raw_eps;
                }
                match self.submit_episodes(&episodes, &sid, &title, &cover, &quality) {
                    Ok(count) => json!({"success": true, "count": count}),
                    Err(err) => json!({"success": false, "error": err}),
                }
            }
            _ => json!({"success": false, "error": format!("未知下载操作：{op}")}),
        }
    }

    fn pending_detail_for(&self, sid: &str) -> Option<Value> {
        let state = self.inner.lock().ok()?;
        state
            .registry
            .iter()
            .find(|s| jstr(s, "series_id") == sid)
            .cloned()
    }

    pub fn upsert_registry(&self, detail: Value) -> Value {
        let sid = jstr(&detail, "series_id");
        let mut entry = detail.clone();
        if entry.get("series_id").is_none() {
            entry["series_id"] = json!(sid);
        }
        if let Some(obj) = entry.as_object_mut() {
            obj.entry("updatedAt".to_string())
                .or_insert(json!(now_ms()));
        }
        let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(pos) = state
            .registry
            .iter()
            .position(|s| jstr(s, "series_id") == sid)
        {
            state.registry[pos] = entry;
        } else {
            state.registry.push(entry);
        }
        let registry = state.registry.clone();
        drop(state);
        self.persist_series(&registry);
        detail
    }

    pub fn series_list(&self) -> Vec<Value> {
        let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        state
            .registry
            .iter()
            .filter(|s| !jbool(s, "forgotten", false) && !jbool(s, "dismissed", false))
            .cloned()
            .collect()
    }

    pub fn storage_usage(&self) -> Value {
        let (root, settings, merge_tasks, registry, tasks) = {
            let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            (
                jstr(&state.settings, "root"),
                state.settings.clone(),
                state.merge_tasks.clone(),
                state.registry.clone(),
                state.queue.tasks.clone(),
            )
        };
        let mut series_ids: Vec<String> = registry
            .iter()
            .map(|s| jstr(s, "series_id"))
            .filter(|s| !s.is_empty())
            .collect();
        for t in &tasks {
            let sid = t
                .get("hongguoInfo")
                .and_then(|i| i.get("series_id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if !sid.is_empty() && !series_ids.contains(&sid) {
                series_ids.push(sid);
            }
        }
        let mut series_rows: Vec<Value> = Vec::new();
        let mut total_bytes = 0u64;
        let mut total_files = 0usize;
        for sid in series_ids {
            let title = registry
                .iter()
                .find(|s| jstr(s, "series_id") == sid)
                .map(|s| jstr(s, "series_title"))
                .unwrap_or_default();
            let merging = merge_tasks
                .iter()
                .any(|m| jstr(m, "seriesId") == sid && jstr(m, "status") == "running");
            if merging {
                continue;
            }
            let (dir, ordered) = cleanup::collect_series_episode_files(
                &sid,
                &title,
                &tasks,
                &merge_tasks,
                &root,
                &settings,
            );
            let mut bytes = 0u64;
            let mut files = 0usize;
            let mut merged = 0usize;
            let mut seen = HashSet::new();
            for ep in ordered {
                if seen.insert(ep.path.clone()) {
                    if let Ok(meta) = std::fs::metadata(&ep.path) {
                        if meta.is_file() {
                            bytes += meta.len();
                            files += 1;
                        }
                    }
                }
            }
            if let Some(dir_path) = dir.as_deref() {
                if let Ok(entries) = std::fs::read_dir(dir_path) {
                    for entry in entries.flatten() {
                        let name = entry.file_name().to_string_lossy().to_string();
                        if name.contains("_合集") && name.to_lowercase().ends_with(".mp4") {
                            let full = entry.path().display().to_string();
                            if seen.insert(full) {
                                if let Ok(meta) = entry.metadata() {
                                    if meta.is_file() {
                                        bytes += meta.len();
                                        files += 1;
                                        merged += 1;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if files > 0 {
                total_bytes += bytes;
                total_files += files;
                series_rows.push(json!({"series_id": sid, "series_title": title, "files": files, "bytes": bytes, "merged": merged}));
            }
        }
        series_rows.sort_by(|a, b| {
            b.get("bytes")
                .and_then(Value::as_u64)
                .cmp(&a.get("bytes").and_then(Value::as_u64))
        });
        json!({"success": true, "totalBytes": total_bytes, "totalFiles": total_files, "files": total_files, "bytes": total_bytes, "series": series_rows, "unverifiedItems": 0, "unverifiedBytes": 0})
    }

    pub fn delete_series_files_inner(
        &self,
        sid: &str,
        include_merged: bool,
        root: &str,
        settings: &Value,
    ) -> Result<Value, String> {
        let (merge_tasks, tasks, registry) = {
            let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            (
                state.merge_tasks.clone(),
                state.queue.tasks.clone(),
                state.registry.clone(),
            )
        };
        if merge_tasks
            .iter()
            .any(|m| jstr(m, "seriesId") == sid && jstr(m, "status") == "running")
        {
            return Ok(
                json!({"success": false, "error": "该剧正在合并，请完成或取消合并后再清理"}),
            );
        }
        let title = registry
            .iter()
            .find(|s| jstr(s, "series_id") == sid)
            .map(|s| jstr(s, "series_title"))
            .unwrap_or_default();
        let (dir, ordered) = cleanup::collect_series_episode_files(
            sid,
            &title,
            &tasks,
            &merge_tasks,
            root,
            settings,
        );
        let mut paths: Vec<String> = ordered.iter().map(|e| e.path.clone()).collect();
        if include_merged {
            if let Some(dir_path) = dir.as_deref() {
                if let Ok(entries) = std::fs::read_dir(dir_path) {
                    for entry in entries.flatten() {
                        let name = entry.file_name().to_string_lossy().to_string();
                        if name.contains("_合集") && name.to_lowercase().ends_with(".mp4") {
                            paths.push(entry.path().display().to_string());
                        } else if name.ends_with(".concat.tmp")
                            || name.contains(".part.tmp")
                            || name.contains(".hls-")
                        {
                            paths.push(entry.path().display().to_string());
                        }
                    }
                }
            }
        }
        let owners: Vec<Value> = tasks
            .iter()
            .filter(|t| {
                t.get("hongguoInfo")
                    .and_then(|i| i.get("series_id"))
                    .and_then(Value::as_str)
                    == Some(sid)
            })
            .cloned()
            .collect();
        let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut all_tasks = state.queue.tasks.clone();
        let merge_for_call = state.merge_tasks.clone();
        let mut save = |_tasks: &[Value]| -> Result<(), String> { Ok(()) };
        let summary = cleanup::remove_episode_files(
            &paths,
            &owners,
            &mut all_tasks,
            &merge_for_call,
            None,
            dir.as_deref(),
            &mut save,
        );
        // remove finished records for this series
        let removable: Vec<String> = all_tasks
            .iter()
            .filter(|t| {
                t.get("hongguoInfo")
                    .and_then(|i| i.get("series_id"))
                    .and_then(Value::as_str)
                    == Some(sid)
                    && !matches!(jstr(t, "status").as_str(), "pending" | "downloading")
                    && t.get("savePath")
                        .and_then(Value::as_str)
                        .map(|p| {
                            cleanup::episode_file_paths(p)
                                .iter()
                                .all(|f| !Path::new(f).exists())
                        })
                        .unwrap_or(true)
            })
            .map(|t| jstr(t, "id"))
            .collect();
        let remaining: HashSet<String> = all_tasks
            .iter()
            .filter(|t| !removable.contains(&jstr(t, "id")))
            .map(|t| jstr(t, "id"))
            .collect();
        state
            .queue
            .tasks
            .retain(|t| remaining.contains(&jstr(t, "id")));
        state.queue.queue.retain(|id| remaining.contains(id));
        let snapshot = state.queue.serializable_tasks();
        drop(state);
        self.persist_tasks(&snapshot);
        if let Some(dir_path) = dir.as_deref() {
            if let Ok(entries) = std::fs::read_dir(dir_path) {
                if entries.flatten().next().is_none() {
                    let _ = std::fs::remove_dir(dir_path);
                }
            }
        }
        let mut out = json!({
            "success": summary.success,
            "count": removable.len(),
            "freed": summary.freed,
            "failed": summary.failed,
        });
        if let Some(w) = summary.warning {
            out["warning"] = json!(w);
        }
        if let Some(e) = summary.error {
            out["error"] = json!(e);
        }
        Ok(out)
    }

    pub fn merge_action(self: &Arc<Self>, op: &str, args: &Value) -> Value {
        match op {
            "start" => {
                let sid = jstr(args, "series_id");
                let title_arg = jstr(args, "series_title");
                let options = args.get("options").cloned().unwrap_or_else(|| json!({}));
                let delete_sources = jbool(&options, "deleteSources", false);
                let compatible = jbool(&options, "compatible", false);
                let require_1080 = jbool(&options, "require1080", false);
                let output_name = jstr(args, "outputName");
                let (root, settings, merge_tasks, tasks, registry) = {
                    let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                    (
                        jstr(&state.settings, "root"),
                        state.settings.clone(),
                        state.merge_tasks.clone(),
                        state.queue.tasks.clone(),
                        state.registry.clone(),
                    )
                };
                if merge_tasks.iter().any(|m| jstr(m, "status") == "running") {
                    return json!({"success": false, "error": "已有合并任务正在运行，请等待完成或先取消"});
                }
                let series_title = {
                    let from_registry = registry
                        .iter()
                        .find(|s| jstr(s, "series_id") == sid)
                        .map(|s| jstr(s, "series_title"))
                        .unwrap_or_default();
                    if from_registry.is_empty() {
                        tasks
                            .iter()
                            .find(|t| {
                                t.get("hongguoInfo")
                                    .and_then(|i| i.get("series_id"))
                                    .and_then(Value::as_str)
                                    == Some(sid.as_str())
                            })
                            .map(|t| {
                                t.get("hongguoInfo")
                                    .and_then(|i| i.get("series_title"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string()
                            })
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| {
                                if title_arg.is_empty() {
                                    "未命名短剧".into()
                                } else {
                                    title_arg.clone()
                                }
                            })
                    } else {
                        from_registry
                    }
                };
                let (dir, ordered) = cleanup::collect_series_episode_files(
                    &sid,
                    &series_title,
                    &tasks,
                    &merge_tasks,
                    &root,
                    &settings,
                );
                if ordered.is_empty() {
                    return json!({"success": false, "error": "该剧还没有已下载完成的分集"});
                }
                let ffmpeg_path = ffmpeg_tool("ffmpeg");
                let ffprobe_path = ffmpeg_tool("ffprobe");
                let runner = StdProcessRunner;
                if require_1080 {
                    let mut below = Vec::new();
                    for ep in &ordered {
                        let info =
                            merge_runner::probe_merge_info(&runner, &ffprobe_path, &ep.path, None);
                        let Some(info) = info else {
                            return json!({"success": false, "code": "MERGE_1080_UNAVAILABLE", "error": format!("第 {} 集视频信息读取失败，无法确认是否达到 1080P；请选择快速合并或兼容合并。", ep.vid_index)});
                        };
                        let w = info.get("w").and_then(Value::as_f64).unwrap_or(0.0);
                        let h = info.get("h").and_then(Value::as_f64).unwrap_or(0.0);
                        let quality = w.min(h) as i64;
                        if quality < 1080 {
                            below.push((ep.vid_index, quality));
                        }
                    }
                    if !below.is_empty() {
                        let shown = below
                            .iter()
                            .take(3)
                            .map(|(idx, q)| format!("第 {idx} 集实际为 {q}P"))
                            .collect::<Vec<_>>()
                            .join("、");
                        return json!({"success": false, "code": "MERGE_1080_UNAVAILABLE", "error": format!("{shown}；共 {} 集未达到 1080P；请选择快速合并或兼容合并。", below.len())});
                    }
                }
                let out_dir = dir.clone().map(PathBuf::from).unwrap_or_else(|| {
                    Path::new(&ordered[0].path)
                        .parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| PathBuf::from("."))
                });
                let base_name = if !output_name.trim().is_empty() {
                    hg_core::naming::sanitize_folder_name(output_name.trim())
                } else {
                    format!(
                        "{}_合集",
                        hg_core::naming::sanitize_folder_name(&series_title)
                    )
                };
                if base_name.is_empty() || base_name == "." || base_name == ".." {
                    return json!({"success": false, "error": "请输入有效输出名称"});
                }
                let mut output = out_dir.join(format!("{base_name}.mp4"));
                let mut suffix = 2;
                while output.exists() {
                    output = out_dir.join(format!("{base_name} ({suffix}).mp4"));
                    suffix += 1;
                }
                let total_bytes: u64 = ordered
                    .iter()
                    .filter_map(|e| std::fs::metadata(&e.path).ok().map(|m| m.len()))
                    .sum();
                let id = format!("merge_{}", hg_core::download_temp::uuid_v4());
                let task = json!({
                    "id": id,
                    "seriesId": sid,
                    "seriesTitle": series_title,
                    "series_id": sid,
                    "series_title": series_title,
                    "output": output.display().to_string(),
                    "outputName": output.file_name().and_then(|s| s.to_str()).unwrap_or("").to_string(),
                    "total": ordered.len(),
                    "deleteSourcesAfterMerge": delete_sources,
                    "compatible": compatible,
                    "done": 0,
                    "checked": 0,
                    "progress": 0,
                    "status": "running",
                    "stage": "checking",
                    "stageText": "检查分集",
                    "totalBytes": total_bytes,
                    "totalDuration": 0,
                    "codecWarning": "",
                    "error": "",
                    "startTime": now_ms(),
                    "elapsedSeconds": 0,
                    "speed": 0,
                    "etaSeconds": null,
                });
                let cancel = Arc::new(AtomicBool::new(false));
                let source_ids: Vec<String> = if delete_sources {
                    let paths: HashSet<String> = ordered.iter().map(|e| e.path.clone()).collect();
                    tasks
                        .iter()
                        .filter(|t| {
                            jstr(t, "status") == "completed" && paths.contains(&jstr(t, "savePath"))
                        })
                        .map(|t| jstr(t, "id"))
                        .collect()
                } else {
                    Vec::new()
                };
                {
                    let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                    state.merge_tasks.insert(0, task.clone());
                    state.merge_cancels.insert(id.clone(), cancel.clone());
                }
                {
                    let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                    self.persist_merge_tasks(&state.merge_tasks);
                }
                let rt = Arc::clone(self);
                let id_thread = id.clone();
                let task_thread = task.clone();
                let ordered_thread: Vec<MergeEpisode> = ordered
                    .iter()
                    .map(|e| MergeEpisode {
                        path: e.path.clone(),
                        vid_index: e.vid_index,
                    })
                    .collect();
                let out_dir_thread = out_dir.clone();
                let spawned = std::thread::Builder::new()
                    .name(format!("hg-merge-{id}"))
                    .spawn(move || {
                        let mut task = task_thread;
                        let cancel_threshold = cancel.clone();
                        let update_rt = Arc::clone(&rt);
                        let update_id = id_thread.clone();
                        let lookup_id = id_thread.clone();
                        let mut update = move |value: &Value| {
                            update_rt.update_merge_task(&update_id, value.clone());
                        };
                        let mut probe = |ffprobe: &str, file: &str| {
                            merge_runner::probe_merge_info(
                                &runner,
                                ffprobe,
                                file,
                                Some(cancel_threshold.clone()),
                            )
                        };
                        let mut pick = |ffmpeg: &str| {
                            merge_runner::pick_merge_encoder(
                                &runner,
                                ffmpeg,
                                platform(),
                                Some(cancel_threshold.clone()),
                            )
                        };
                        let result = merge_runner::run_merge(
                            &mut task,
                            &ordered_thread,
                            &out_dir_thread,
                            &ffmpeg_path,
                            &ffprobe_path,
                            &mut probe,
                            None,
                            &mut pick,
                            compatible,
                            &runner,
                            cancel.clone(),
                            &mut update,
                            None,
                        );
                        match result {
                            Ok(()) => {
                                let mut tasks_snapshot = {
                                    rt.inner
                                        .lock()
                                        .unwrap_or_else(|p| p.into_inner())
                                        .queue
                                        .tasks
                                        .clone()
                                };
                                let merge_snapshot = {
                                    rt.inner
                                        .lock()
                                        .unwrap_or_else(|p| p.into_inner())
                                        .merge_tasks
                                        .clone()
                                };
                                let mut save_tasks = |tasks: &[Value]| -> Result<(), String> {
                                    rt.persist_tasks(tasks);
                                    Ok(())
                                };
                                let mut stop_task =
                                    |_task: &Value| -> Result<(), String> { Ok(()) };
                                let mut probe_finish = |ffprobe: &str, file: &str| {
                                    merge_runner::probe_merge_info(&runner, ffprobe, file, None)
                                };
                                let finish = merge_runner::finish_merged_task(
                                    &mut task,
                                    &mut probe_finish,
                                    &ffprobe_path,
                                    delete_sources,
                                    &source_ids,
                                    &mut tasks_snapshot,
                                    &merge_snapshot,
                                    &mut save_tasks,
                                    &mut stop_task,
                                );
                                match finish {
                                    Ok(()) => {
                                        task["status"] = json!("completed");
                                        task["stage"] = json!("done");
                                        task["stageText"] = json!("合并完成");
                                        task["progress"] = json!(100);
                                        task["done"] =
                                            task.get("total").cloned().unwrap_or(json!(0));
                                        {
                                            let snapshot = {
                                                let mut state = rt
                                                    .inner
                                                    .lock()
                                                    .unwrap_or_else(|p| p.into_inner());
                                                if let Some(index) = state
                                                    .merge_tasks
                                                    .iter()
                                                    .position(|t| jstr(t, "id") == lookup_id)
                                                {
                                                    task["endTime"] = json!(now_ms());
                                                    state.merge_tasks[index] = task.clone();
                                                    Some(state.merge_tasks.clone())
                                                } else {
                                                    None
                                                }
                                            };
                                            if let Some(snapshot) = snapshot {
                                                rt.persist_merge_tasks(&snapshot);
                                            }
                                        }
                                        if delete_sources {
                                            let snapshot = {
                                                let mut state = rt
                                                    .inner
                                                    .lock()
                                                    .unwrap_or_else(|p| p.into_inner());
                                                let remaining: HashSet<String> = tasks_snapshot
                                                    .iter()
                                                    .map(|t| jstr(t, "id"))
                                                    .collect();
                                                state.queue.tasks = tasks_snapshot;
                                                state
                                                    .queue
                                                    .queue
                                                    .retain(|id| remaining.contains(id));
                                                state.queue.serializable_tasks()
                                            };
                                            rt.persist_tasks(&snapshot);
                                        }
                                    }
                                    Err(err) => {
                                        task["status"] = json!("failed");
                                        task["stage"] = json!("failed");
                                        task["stageText"] = json!("合并失败");
                                        task["error"] = json!(err);
                                        task["endTime"] = json!(now_ms());
                                        rt.update_merge_task(&lookup_id, task.clone());
                                    }
                                }
                            }
                            Err(err) => {
                                let cancelled_now = cancel.load(Ordering::SeqCst);
                                task["status"] =
                                    json!(if cancelled_now { "stopped" } else { "failed" });
                                task["stage"] =
                                    json!(if cancelled_now { "stopped" } else { "failed" });
                                task["stageText"] = json!(if cancelled_now {
                                    "已取消"
                                } else {
                                    "合并失败"
                                });
                                task["error"] = json!(if cancelled_now {
                                    "已取消".to_string()
                                } else {
                                    err
                                });
                                task["endTime"] = json!(now_ms());
                                rt.update_merge_task(&lookup_id, task.clone());
                            }
                        }
                        if let Ok(mut state) = rt.inner.lock() {
                            state.merge_cancels.remove(&lookup_id);
                        }
                    });
                if spawned.is_err() {
                    let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                    state.merge_tasks.retain(|t| jstr(t, "id") != id);
                    state.merge_cancels.remove(&id);
                    return json!({"success": false, "error": "无法创建合并线程"});
                }
                json!({"success": true, "id": id, "output": output.display().to_string(), "outputName": output.file_name().and_then(|s| s.to_str()).unwrap_or(""), "count": ordered.len(), "totalBytes": total_bytes, "totalDuration": 0, "codecWarning": ""})
            }
            "cancel" => {
                let id = jstr(args, "id");
                let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                let Some(task) = state.merge_tasks.iter().find(|t| jstr(t, "id") == id) else {
                    return json!({"success": false, "error": "任务不存在"});
                };
                if jstr(task, "status") != "running" {
                    return json!({"success": false, "error": "任务已结束"});
                }
                if let Some(flag) = state.merge_cancels.get(&id) {
                    flag.store(true, Ordering::SeqCst);
                    json!({"success": true})
                } else {
                    json!({"success": false, "error": "合并任务已结束"})
                }
            }
            "delete" => {
                let id = jstr(args, "id");
                let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(task) = state.merge_tasks.iter().find(|t| jstr(t, "id") == id) {
                    if jstr(task, "status") == "running" {
                        return json!({"success": false, "error": "请先取消合并，再移除记录"});
                    }
                }
                state.merge_tasks.retain(|t| jstr(t, "id") != id);
                let snapshot = state.merge_tasks.clone();
                drop(state);
                self.persist_merge_tasks(&snapshot);
                json!({"success": true})
            }
            _ => json!({"success": false, "error": format!("未知合并操作：{op}")}),
        }
    }

    fn update_merge_task(&self, id: &str, mut task: Value) {
        sync_merge_view(&mut task);
        if let Ok(mut state) = self.inner.lock() {
            if let Some(index) = state.merge_tasks.iter().position(|t| jstr(t, "id") == id) {
                state.merge_tasks[index] = task;
                let snapshot = state.merge_tasks.clone();
                drop(state);
                self.persist_merge_tasks(&snapshot);
            }
        }
    }

    pub fn nas_export(
        self: &Arc<Self>,
        series_id: &str,
        quality: &str,
        create_folder: bool,
        root_dir: &str,
    ) -> Result<Value, String> {
        {
            let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if state.nas_busy.contains(series_id) {
                return Err("本剧正在整理到 NAS，请等待本次提交完成".into());
            }
            state.nas_busy.insert(series_id.to_string());
        }
        let result = (|| -> Result<Value, String> {
            let registry = {
                let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                state.registry.clone()
            };
            let entry = registry
                .iter()
                .find(|s| jstr(s, "series_id") == series_id)
                .cloned()
                .ok_or_else(|| "未找到该剧档案，请先打开剧集".to_string())?;
            let episodes = jarr(&entry, "episodes");
            if episodes.is_empty() {
                return Err("未找到该剧档案，请先打开剧集".into());
            }
            let folder_name = format!(
                "{}-{}",
                {
                    let s = hg_core::naming::sanitize_folder_name(&jstr(&entry, "series_title"));
                    if s.is_empty() {
                        "未命名短剧".to_string()
                    } else {
                        s
                    }
                },
                {
                    use sha2::{Digest, Sha256};
                    Sha256::digest(series_id.as_bytes())
                        .iter()
                        .take(6)
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>()
                }
            );
            let mut metadata_fetcher = |_sid: &str| -> Result<Value, String> {
                let details =
                    hg_sources::public_details::fetch_public_details(series_id, "", 0, true);
                if jbool(&details, "success", false) {
                    Ok(details)
                } else {
                    Err(jstr(&details, "error"))
                }
            };
            let mut poster_fetcher =
                |cover: &str| -> Result<Vec<u8>, String> { nas::fetch_poster(cover) };
            let (destination, mut warnings) = nas::prepare_nas_export(
                root_dir,
                &folder_name,
                &entry,
                create_folder,
                &mut metadata_fetcher,
                &mut poster_fetcher,
            )?;
            let wanted: Vec<Value> = episodes
                .iter()
                .filter(|ep| !jbool(ep, "locked", false))
                .cloned()
                .collect();
            let locked = episodes.len() - wanted.len();
            if locked > 0 {
                warnings.push(format!("{locked} 集已锁定，需在来源平台解锁后再下载"));
            }
            // Enqueue episodes whose destination target is missing/conflict checked.
            let mut to_download: Vec<Value> = Vec::new();
            let mut nas_ready: HashSet<String> = HashSet::new();
            let tasks = self.snapshot_tasks();
            let settings = {
                self.inner
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .settings
                    .clone()
            };
            for ep in &wanted {
                let vid = jstr(ep, "vid");
                match nas::inspect_nas_episode_value(&destination, ep) {
                    Ok(target) => {
                        let status = jstr(&target, "status");
                        if status == "existing" {
                            let (_, ordered) = cleanup::collect_series_episode_files(
                                series_id,
                                &jstr(&entry, "series_title"),
                                &tasks,
                                &[],
                                &jstr(&settings, "root"),
                                &settings,
                            );
                            let vid_index = ji64(ep, "vid_index", 0);
                            if ordered.iter().any(|f| f.vid_index == vid_index) {
                                nas_ready.insert(vid);
                            }
                        } else if status == "conflict" {
                            warnings.push(format!(
                                "第 {} 集目标目录已有无法确认的同名视频，已跳过",
                                ji64(ep, "vid_index", 0)
                            ));
                            continue;
                        }
                    }
                    Err(err) => return Err(err),
                }
                to_download.push(ep.clone());
            }
            let mut count = 0usize;
            if !to_download.is_empty() {
                count = self.submit_episodes(
                    &to_download,
                    series_id,
                    &jstr(&entry, "series_title"),
                    &jstr(&entry, "cover"),
                    quality,
                )?;
                // Attach nasDestination to tasks
                let filenames: HashMap<String, String> = to_download
                    .iter()
                    .filter_map(|ep| {
                        let vid_index = ji64(ep, "vid_index", 0);
                        let title = jstr(ep, "title");
                        nas::nas_episode_filename(
                            &jstr(&destination, "title"),
                            ji64(&destination, "season", 1),
                            vid_index,
                        )
                        .ok()
                        .map(|name| (jstr(ep, "vid"), name))
                    })
                    .collect();
                let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                let mut changed = false;
                for task in state.queue.tasks.iter_mut() {
                    let vid = task
                        .get("hongguoInfo")
                        .and_then(|i| i.get("vid"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if task
                        .get("hongguoInfo")
                        .and_then(|i| i.get("series_id"))
                        .and_then(Value::as_str)
                        == Some(series_id)
                        && to_download.iter().any(|e| jstr(e, "vid") == vid)
                    {
                        task["nasDestination"] = destination.clone();
                        task["savePath"] = json!(Path::new(&jstr(&destination, "directory"))
                            .join(
                                filenames
                                    .get(&vid)
                                    .cloned()
                                    .unwrap_or_else(|| format!("{vid}.mp4"))
                            )
                            .display()
                            .to_string());
                        task["customDir"] =
                            destination.get("directory").cloned().unwrap_or(json!(""));
                        task["directoryIdentity"] = Value::Null;
                        task["nasWarning"] = json!("");
                        task["pathConflict"] = json!(false);
                        sync_task_view(task);
                        changed = true;
                    }
                }
                if changed {
                    let snapshot = state.queue.serializable_tasks();
                    drop(state);
                    self.persist_tasks(&snapshot);
                    self.pump();
                }
            }
            // Copy already completed local episodes to NAS immediately.
            let tasks_now = self.snapshot_tasks();
            for ep in &wanted {
                let vid = jstr(ep, "vid");
                if let Some(task) = tasks_now.iter().find(|t| {
                    t.get("hongguoInfo")
                        .and_then(|i| i.get("vid"))
                        .and_then(Value::as_str)
                        == Some(vid.as_str())
                        && jstr(t, "status") == "completed"
                }) {
                    if nas_ready.contains(&vid) {
                        continue;
                    }
                    if let Ok(copy) = nas::copy_nas_episode_value(task, &destination) {
                        if jbool(&copy, "copied", false) {
                            nas_ready.insert(vid.clone());
                        }
                    }
                }
            }
            let copied = nas_ready.len();
            Ok(json!({
                "success": true,
                "count": count,
                "copied": copied,
                "directory": jstr(&destination, "directory"),
                "quality": quality,
                "warnings": warnings,
            }))
        })();
        if let Ok(mut state) = self.inner.lock() {
            state.nas_busy.remove(series_id);
        }
        result
    }

    pub fn record_playback(
        &self,
        series_id: &str,
        vid_index: i64,
        seconds: f64,
        duration: f64,
        ended: bool,
    ) -> Result<(), String> {
        let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let clean = series_id.split(':').last().unwrap_or(series_id);
        let series = state
            .registry
            .iter()
            .find(|s| jstr(s, "series_id") == clean)
            .cloned()
            .ok_or_else(|| "未找到短剧档案".to_string())?;
        let previous = state.playback.get(clean).cloned();
        let record = hg_core::watch_history::record_playback(
            previous.as_ref(),
            &series,
            vid_index,
            seconds,
            now_ms() as f64,
            Some(duration),
            ended,
        )?;
        if let Some(map) = state.playback.as_object_mut() {
            map.insert(clean.to_string(), record.clone());
        }
        let snapshot = state.playback.clone();
        drop(state);
        self.persist_playback(snapshot);
        if let Ok(guard) = self.sqlite.lock() {
            if let Some(sqlite) = guard.as_ref() {
                let _ = sqlite.save_progress(clean, &record, false);
            }
        }
        Ok(())
    }
}

fn complete_after_late_cancel(cancelled: bool) -> bool {
    cancelled
}

fn tasks_owned_contains(tasks: &[Value], path: &str) -> bool {
    tasks
        .iter()
        .any(|t| jstr(t, "savePath") == path || jstr(t, "customDir") == path)
}

// Keep imports used by downstream references from being flagged unused.
#[allow(dead_code)]
fn _type_checks(_: &Map<String, Value>, _: &CompletionMode) {}
