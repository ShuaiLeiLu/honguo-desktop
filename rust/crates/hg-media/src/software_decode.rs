//! Software HEVC playback backend selection, WebCodecs/WASM fallback cache,
//! GPU decode state and zero-frame detection compatible with
//! `src/softwareVideo.mjs`, `src/native/playback-gpu.cjs` and `Player.jsx`.

use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashMap;

pub const SOFT_BACKENDS: [&str; 3] = ["auto", "webcodecs", "wasm"];
pub const SOFT_BACKEND_KEY: &str = "hongguo.softBackend";
pub const WEBCODECS_CACHE_KEY: &str = "hongguo.hevc.webcodecs";
pub const SOFTWARE_DECODE_KEY: &str = "hongguo:software-decode";

pub fn normalize_soft_backend(value: Option<&str>) -> String {
    match value {
        Some(v) if SOFT_BACKENDS.contains(&v) => v.to_string(),
        _ => "auto".to_string(),
    }
}

pub trait SoftStorage {
    fn get_item(&self, key: &str) -> Option<String>;
    fn set_item(&mut self, key: &str, value: &str);
    fn remove_item(&mut self, key: &str);
}

#[derive(Default, Clone)]
pub struct MemorySoftStorage {
    values: HashMap<String, String>,
}

impl MemorySoftStorage {
    pub fn new() -> Self {
        Self::default()
    }
}

impl SoftStorage for MemorySoftStorage {
    fn get_item(&self, key: &str) -> Option<String> {
        self.values.get(key).cloned()
    }

    fn set_item(&mut self, key: &str, value: &str) {
        self.values.insert(key.to_string(), value.to_string());
    }

    fn remove_item(&mut self, key: &str) {
        self.values.remove(key);
    }
}

pub fn read_hevc_webcodecs_cache(storage: &dyn SoftStorage) -> Option<Value> {
    let raw = storage.get_item(WEBCODECS_CACHE_KEY)?;
    if raw.is_empty() {
        return None;
    }
    let parsed: Value = serde_json::from_str(&raw).ok()?;
    let status = parsed.get("status").and_then(Value::as_str)?;
    if status == "ok" || status == "bad" {
        Some(parsed)
    } else {
        None
    }
}

pub fn write_hevc_webcodecs_cache(
    status: Option<&str>,
    reason: &str,
    storage: &mut dyn SoftStorage,
    now_ms: u64,
) -> Option<Value> {
    match status {
        None | Some("") => {
            storage.remove_item(WEBCODECS_CACHE_KEY);
            None
        }
        Some(status) => {
            let entry = json!({
                "status": status,
                "reason": reason.to_string(),
                "updatedAt": now_ms,
            });
            storage.set_item(WEBCODECS_CACHE_KEY, &entry.to_string());
            Some(entry)
        }
    }
}

pub fn resolve_soft_backend(
    preference: Option<&str>,
    has_web_codecs: bool,
    storage: &dyn SoftStorage,
) -> String {
    let pref = match preference {
        Some(value) => normalize_soft_backend(Some(value)),
        None => normalize_soft_backend(storage.get_item(SOFT_BACKEND_KEY).as_deref()),
    };
    if pref == "wasm" {
        return "wasm".into();
    }
    if !has_web_codecs {
        return "wasm".into();
    }
    if pref == "webcodecs" {
        return "webcodecs".into();
    }
    match read_hevc_webcodecs_cache(storage) {
        Some(cached) if cached.get("status").and_then(Value::as_str) == Some("bad") => {
            "wasm".into()
        }
        _ => "webcodecs".into(),
    }
}

/// Linux defaults to bundled WASM software decoding unless the user saved an
/// explicit preference.
pub fn default_software_decode(saved: Option<&str>, platform: &str) -> bool {
    match saved {
        Some("true") => true,
        Some("false") => false,
        _ => platform == "linux",
    }
}

pub fn software_decode_mode(software_decode: bool, fast_conversion: bool) -> &'static str {
    if fast_conversion {
        "hardware"
    } else if software_decode {
        "software"
    } else {
        "auto"
    }
}

/// Result-level fallback model for a WebCodecs load attempt followed by WASM.
#[derive(Clone, Debug)]
pub struct SoftwareFallbackOutcome {
    pub backend: String,
    pub attempts: Vec<(String, bool, String)>,
    pub cached_bad_reason: Option<String>,
    pub backend_changed_reason: Option<String>,
}

pub fn load_with_webcodecs_fallback<F>(
    initial_backend: &str,
    storage: &mut dyn SoftStorage,
    now_ms: u64,
    mut load_attempt: F,
) -> Result<SoftwareFallbackOutcome, String>
where
    F: FnMut(&str) -> Result<(), String>,
{
    let mut attempts = Vec::new();
    match load_attempt(initial_backend) {
        Ok(()) => {
            attempts.push((initial_backend.to_string(), true, String::new()));
            if initial_backend == "webcodecs" {
                write_hevc_webcodecs_cache(Some("ok"), "webcodecs verified", storage, now_ms);
            }
            Ok(SoftwareFallbackOutcome {
                backend: initial_backend.to_string(),
                attempts,
                cached_bad_reason: None,
                backend_changed_reason: None,
            })
        }
        Err(error) if initial_backend == "webcodecs" => {
            attempts.push((initial_backend.to_string(), false, error.clone()));
            write_hevc_webcodecs_cache(Some("bad"), &error, storage, now_ms);
            match load_attempt("wasm") {
                Ok(()) => {
                    attempts.push(("wasm".into(), true, String::new()));
                    Ok(SoftwareFallbackOutcome {
                        backend: "wasm".into(),
                        attempts,
                        cached_bad_reason: Some(error.clone()),
                        backend_changed_reason: Some(error),
                    })
                }
                Err(wasm_error) => {
                    attempts.push(("wasm".into(), false, wasm_error.clone()));
                    Err(wasm_error)
                }
            }
        }
        Err(error) => {
            attempts.push((initial_backend.to_string(), false, error.clone()));
            Err(error)
        }
    }
}

#[derive(Clone, Debug)]
pub struct PlaybackGpuState {
    pub platform: String,
    pub anime4k_requires_opt_in: bool,
    pub gpu_exit: Option<String>,
    pub gpu_interrupted: bool,
    pub video_decode: String,
}

impl PlaybackGpuState {
    pub fn new(platform: &str, chromium: &str) -> Self {
        Self {
            platform: platform.to_string(),
            anime4k_requires_opt_in: needs_anime4k_opt_in(platform, chromium),
            gpu_exit: None,
            gpu_interrupted: false,
            video_decode: "unknown".into(),
        }
    }

    pub fn snapshot(&self) -> Value {
        json!({
            "anime4kRequiresOptIn": self.anime4k_requires_opt_in,
            "gpuExit": self.gpu_exit,
            "gpuInterrupted": self.gpu_interrupted,
            "videoDecode": self.video_decode,
        })
    }

    /// Returns Some(snapshot) when the state changed and should notify the UI.
    pub fn child_gone(&mut self, process_type: &str, reason: Option<&str>) -> Option<Value> {
        if self.platform != "darwin"
            || process_type != "GPU"
            || reason
                .filter(|r| !r.is_empty() && *r != "clean-exit")
                .is_none()
        {
            return None;
        }
        self.gpu_exit = reason.map(|r| r.to_string());
        self.gpu_interrupted = true;
        self.video_decode = "unknown".into();
        Some(self.snapshot())
    }

    pub fn info_updated(&mut self, feature_status: Option<&str>) -> Option<Value> {
        if self.platform != "darwin" {
            return None;
        }
        let previous_decode = self.video_decode.clone();
        let previous_exit = self.gpu_exit.clone();
        let feature = feature_status.unwrap_or("");
        self.video_decode = if feature == "enabled" {
            "enabled".into()
        } else if Regex::new(r"^(?:disabled|unavailable|software)(?:_|$)")
            .unwrap()
            .is_match(feature)
        {
            "unavailable".into()
        } else {
            "unknown".into()
        };
        if self.video_decode == "enabled" {
            self.gpu_exit = None;
        }
        if previous_decode != self.video_decode || previous_exit != self.gpu_exit {
            Some(self.snapshot())
        } else {
            None
        }
    }
}

pub fn needs_anime4k_opt_in(platform: &str, chromium: &str) -> bool {
    platform == "darwin"
        && chromium
            .split('.')
            .next()
            .and_then(|major| major.parse::<u32>().ok())
            == Some(152)
}

/// Mirrors Player.jsx's 2.6 second decode watchdog.
pub fn should_flag_decode_failure(
    video_width: f64,
    current_time: f64,
    ready_state: i64,
    total_video_frames: Option<f64>,
    software_decode: bool,
    software_stream: bool,
) -> bool {
    let no_dimensions = video_width == 0.0 && current_time > 0.3;
    let no_rendered_frames = !software_decode
        && !software_stream
        && ready_state >= 2
        && current_time > 1.5
        && total_video_frames
            .map(|frames| frames == 0.0)
            .unwrap_or(false);
    no_dimensions || no_rendered_frames
}

#[derive(Clone, Debug)]
pub struct SoftwareAdapterState {
    pub source: String,
    pub extension: String,
    pub backend: String,
    pub loaded: bool,
    pub position: Option<f64>,
    pub duration: f64,
    pub ended: bool,
    pub error: Option<String>,
    pub destroyed: bool,
    pub destroyed_flag_set: bool,
    pub playback_rate: f64,
}

impl SoftwareAdapterState {
    pub fn new(backend: &str) -> Self {
        Self {
            source: String::new(),
            extension: "mp4".into(),
            backend: backend.to_string(),
            loaded: false,
            position: None,
            duration: 0.0,
            ended: false,
            error: None,
            destroyed: false,
            destroyed_flag_set: false,
            playback_rate: 1.0,
        }
    }

    pub fn attach(&mut self) {
        self.destroyed_flag_set = false;
    }

    pub fn set_source(&mut self, source: &str, extension: Option<&str>) {
        self.source = source.to_string();
        self.extension = extension
            .filter(|e| !e.is_empty())
            .unwrap_or("mp4")
            .to_string();
        self.loaded = false;
        self.position = None;
        self.duration = 0.0;
        self.ended = false;
        self.error = None;
    }

    pub fn complete_load(&mut self, duration_seconds: f64) {
        if self.destroyed {
            return;
        }
        self.loaded = true;
        self.duration = duration_seconds;
    }

    pub fn fail_import(&mut self, message: &str) {
        if self.destroyed {
            return;
        }
        if self.backend == "webcodecs" {
            // Caller performs WASM reload; model records the failure reason.
            self.error = Some(message.to_string());
        } else {
            self.error = Some(message.to_string());
            self.ended = false;
        }
    }

    pub fn current_time(&self, native_current_time: f64) -> f64 {
        self.position.unwrap_or(if self.loaded {
            native_current_time
        } else {
            0.0
        })
    }

    pub fn seek(&mut self, seconds: f64) {
        if seconds.is_finite() && seconds >= 0.0 {
            self.position = Some(seconds);
            self.ended = false;
        }
    }

    pub fn set_rate(&mut self, rate: f64) {
        if rate.is_finite() && (0.25..=4.0).contains(&rate) {
            self.playback_rate = rate;
        }
    }

    pub fn destroy(&mut self) {
        self.destroyed = true;
        self.destroyed_flag_set = true;
        self.position = None;
        self.duration = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_backend_preference_and_bad_cache() {
        let mut storage = MemorySoftStorage::new();
        assert_eq!(
            resolve_soft_backend(Some("auto"), true, &storage),
            "webcodecs"
        );
        assert_eq!(resolve_soft_backend(Some("wasm"), true, &storage), "wasm");
        assert_eq!(resolve_soft_backend(Some("auto"), false, &storage), "wasm");
        let entry =
            write_hevc_webcodecs_cache(Some("bad"), "decoder error", &mut storage, 123).unwrap();
        assert_eq!(entry["status"], "bad");
        assert_eq!(
            read_hevc_webcodecs_cache(&storage).unwrap()["reason"],
            "decoder error"
        );
        assert_eq!(resolve_soft_backend(Some("auto"), true, &storage), "wasm");
        assert_eq!(
            resolve_soft_backend(Some("webcodecs"), true, &storage),
            "webcodecs"
        );
        assert!(write_hevc_webcodecs_cache(None, "", &mut storage, 0).is_none());
        assert!(read_hevc_webcodecs_cache(&storage).is_none());
        storage.set_item(WEBCODECS_CACHE_KEY, "{\"status\":\"weird\"}");
        assert!(read_hevc_webcodecs_cache(&storage).is_none());
    }

    #[test]
    fn webcodecs_error_falls_back_to_wasm_and_caches_bad_state() {
        let mut storage = MemorySoftStorage::new();
        let mut attempts = Vec::new();
        let outcome = load_with_webcodecs_fallback("webcodecs", &mut storage, 99, |backend| {
            attempts.push(backend.to_string());
            if backend == "webcodecs" {
                Err("webcodecs hevc unsupported".into())
            } else {
                Ok(())
            }
        })
        .unwrap();
        assert_eq!(attempts, vec!["webcodecs", "wasm"]);
        assert_eq!(outcome.backend, "wasm");
        assert_eq!(
            read_hevc_webcodecs_cache(&storage).unwrap()["status"],
            "bad"
        );
        assert_eq!(
            outcome.backend_changed_reason.as_deref(),
            Some("webcodecs hevc unsupported")
        );
        // Explicit webcodecs success writes ok only after a time event; model writes ok on success.
        let mut storage2 = MemorySoftStorage::new();
        let ok = load_with_webcodecs_fallback("wasm", &mut storage2, 10, |_| Ok(())).unwrap();
        assert_eq!(ok.backend, "wasm");
        assert!(read_hevc_webcodecs_cache(&storage2).is_none());
    }

    #[test]
    fn linux_defaults_to_software_decode_and_mode_labels_match() {
        assert!(default_software_decode(None, "linux"));
        assert!(!default_software_decode(Some("false"), "linux"));
        assert!(default_software_decode(Some("true"), "win32"));
        assert!(!default_software_decode(None, "darwin"));
        assert_eq!(software_decode_mode(true, false), "software");
        assert_eq!(software_decode_mode(false, false), "auto");
        assert_eq!(software_decode_mode(true, true), "hardware");
    }

    #[test]
    fn gpu_state_tracks_darwin_gpu_loss_and_recovery() {
        assert!(needs_anime4k_opt_in("darwin", "152.0.7977.169"));
        assert!(!needs_anime4k_opt_in("win32", "152.0.7977.169"));
        assert!(!needs_anime4k_opt_in("darwin", "151.0.0.0"));
        let mut state = PlaybackGpuState::new("darwin", "152.0.7977.169");
        let mut updates = Vec::new();
        if let Some(u) = state.info_updated(Some("enabled")) {
            updates.push(u);
        }
        assert!(state.child_gone("GPU", Some("clean-exit")).is_none());
        assert!(state.child_gone("Utility", Some("crashed")).is_none());
        assert_eq!(updates.len(), 1);
        assert!(!state.gpu_interrupted);
        let u = state.child_gone("GPU", Some("crashed")).unwrap();
        assert_eq!(
            u,
            json!({"anime4kRequiresOptIn": true, "gpuExit": "crashed", "gpuInterrupted": true, "videoDecode": "unknown"})
        );
        let u = state.info_updated(Some("unavailable_off")).unwrap();
        assert_eq!(u["videoDecode"], "unavailable");
        assert_eq!(u["gpuInterrupted"], true);
        let u = state.info_updated(Some("enabled")).unwrap();
        assert_eq!(u["gpuExit"], Value::Null);
        assert_eq!(u["videoDecode"], "enabled");
        assert_eq!(updates.len() + 3, 4);
    }

    #[test]
    fn zero_frame_watchdog_and_adapter_state_controls() {
        assert!(should_flag_decode_failure(0.0, 0.31, 0, None, false, false));
        assert!(!should_flag_decode_failure(0.0, 0.3, 0, None, false, false));
        assert!(should_flag_decode_failure(
            1080.0,
            1.6,
            2,
            Some(0.0),
            false,
            false
        ));
        assert!(!should_flag_decode_failure(
            1080.0,
            1.6,
            2,
            Some(0.0),
            true,
            false
        ));
        assert!(!should_flag_decode_failure(
            1080.0,
            1.6,
            2,
            Some(1.0),
            false,
            false
        ));
        let mut adapter = SoftwareAdapterState::new("wasm");
        adapter.attach();
        adapter.set_source("hongguo-stream://source/token", Some("m3u8"));
        assert_eq!(adapter.extension, "m3u8");
        assert_eq!(adapter.current_time(99.0), 0.0);
        adapter.seek(25.0);
        adapter.complete_load(120.0);
        assert_eq!(adapter.current_time(99.0), 25.0);
        adapter.set_rate(2.0);
        assert_eq!(adapter.playback_rate, 2.0);
        adapter.destroy();
        assert!(adapter.destroyed_flag_set);
        assert_eq!(adapter.duration, 0.0);
    }
}
