//! Playback/display preference pure logic compatible with `src/playerDisplay.mjs`
//! and `src/components/playerHelpers.mjs`.

use chrono::{Local, TimeZone};
use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;

pub const PICTURE_MODES: [&str; 5] = ["fit", "cover", "stretch", "ambient", "width"];
pub const SERIES_SKIP_SECONDS_MAX: f64 = 600.0;
pub const LOCAL_SAVE_INTERVAL_MS: f64 = 5000.0;
pub const FAST_RATE_SAVE_INTERVAL_MS: f64 = 2500.0;
pub const LOCAL_SAVE_MIN_DELTA_SECONDS: f64 = 3.0;
pub const FAST_RATE_SAVE_DELTA_SECONDS: f64 = 5.0;
pub const CLOUD_SYNC_INTERVAL_MS: f64 = 15000.0;
pub const SEEK_SAVE_DEBOUNCE_MS: f64 = 400.0;
pub const PREFETCH_RETRY_MS: f64 = 15000.0;
pub const PREFETCH_AHEAD: usize = 2;
pub const AUTO_ONLINE_QUALITIES: [&str; 3] = ["1080p", "720p", "auto"];

pub const THEME_PREFERENCES: [&str; 3] = ["system", "light", "dark"];
pub const POSTER_SIZES: [&str; 4] = ["small", "standard", "large", "extra-large"];

pub fn format_clock(timestamp_ms: i64) -> String {
    let Some(date) = Local.timestamp_millis_opt(timestamp_ms).single() else {
        return String::new();
    };
    format!(
        "{:02}:{:02}",
        chrono::Timelike::hour(&date),
        chrono::Timelike::minute(&date)
    )
}

pub fn format_quality_meta(width: Option<f64>, height: Option<f64>) -> String {
    let w = width.filter(|v| v.is_finite()).unwrap_or(0.0);
    let h = height.filter(|v| v.is_finite()).unwrap_or(0.0);
    if w <= 0.0 || h <= 0.0 {
        return "当前画面 等待视频信息".to_string();
    }
    let short = w.min(h) as i64;
    let w_num = if w.fract() == 0.0 {
        format!("{}", w as i64)
    } else {
        format!("{w}")
    };
    let h_num = if h.fract() == 0.0 {
        format!("{}", h as i64)
    } else {
        format!("{h}")
    };
    format!("当前画面 {short}P（{w_num} × {h_num}）")
}

pub fn seeks_to_video_end(position: f64, duration: f64, threshold: f64) -> bool {
    if !duration.is_finite() || duration <= 0.0 || !position.is_finite() {
        return false;
    }
    let right_edge_window = threshold.max((duration * 0.05).min(10.0));
    position >= duration - right_edge_window
}

pub fn normalize_picture_mode(value: Option<&str>) -> &'static str {
    match value {
        Some(v) if PICTURE_MODES.contains(&v) => {
            PICTURE_MODES.iter().copied().find(|m| *m == v).unwrap()
        }
        _ => "fit",
    }
}

pub fn next_picture_mode(current: Option<&str>) -> &'static str {
    let normalized = normalize_picture_mode(current);
    let idx = PICTURE_MODES
        .iter()
        .position(|m| *m == normalized)
        .unwrap_or(0);
    PICTURE_MODES[(idx + 1) % PICTURE_MODES.len()]
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SeriesSkipSettings {
    pub intro: f64,
    pub outro: f64,
}

fn normalize_skip_seconds(value: Option<f64>) -> f64 {
    match value {
        Some(number) if number.is_finite() => {
            let rounded = (number + if number >= 0.0 { 0.5 } else { -0.5 }).trunc();
            rounded.clamp(0.0, SERIES_SKIP_SECONDS_MAX)
        }
        _ => 0.0,
    }
}

pub fn normalize_series_skip_settings(value: Option<&Value>) -> SeriesSkipSettings {
    SeriesSkipSettings {
        intro: normalize_skip_seconds(value.and_then(|v| v.get("intro")).and_then(Value::as_f64)),
        outro: normalize_skip_seconds(value.and_then(|v| v.get("outro")).and_then(Value::as_f64)),
    }
}

pub fn series_intro_seek_time(requested: f64, duration: f64, intro: f64) -> f64 {
    let start = if requested.is_finite() {
        requested.max(0.0)
    } else {
        0.0
    };
    let limit = if duration.is_finite() && duration > 0.0 {
        (duration - 5.0).max(0.0)
    } else {
        f64::INFINITY
    };
    start.max(normalize_skip_seconds(Some(intro)).min(limit))
}

pub fn reaches_series_outro(current_time: f64, duration: f64, outro: f64) -> bool {
    let seconds = normalize_skip_seconds(Some(outro));
    seconds > 0.0
        && duration.is_finite()
        && duration > 0.0
        && current_time >= duration - seconds.min((duration - 5.0).max(0.0))
}

pub fn should_trigger_series_outro(
    outro_triggered: bool,
    completion_handled: Option<&str>,
    media_series_id: &str,
    media_vid_index: i64,
    current_time: f64,
    duration: f64,
    outro: f64,
) -> bool {
    let token = format!("{media_series_id}:{media_vid_index}");
    !outro_triggered
        && completion_handled != Some(token.as_str())
        && reaches_series_outro(current_time, duration, outro)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlaybackPreferences {
    pub rate: f64,
    pub volume: f64,
    pub muted: bool,
}

impl Default for PlaybackPreferences {
    fn default() -> Self {
        Self {
            rate: 1.0,
            volume: 0.5,
            muted: false,
        }
    }
}

pub fn read_playback_preferences(saved: Option<&Value>) -> PlaybackPreferences {
    let saved = saved.and_then(Value::as_object);
    let rate = saved
        .and_then(|obj| obj.get("rate"))
        .and_then(Value::as_f64)
        .filter(|value| (0.25..=4.0).contains(value))
        .unwrap_or(1.0);
    let volume = saved
        .and_then(|obj| obj.get("volume"))
        .and_then(Value::as_f64)
        .filter(|value| (0.0..=1.0).contains(value))
        .unwrap_or(0.5);
    let muted = saved
        .and_then(|obj| obj.get("muted"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    PlaybackPreferences {
        rate,
        volume,
        muted,
    }
}

pub fn prefetch_key(series_id: &str, vid: &str, quality: Option<&str>) -> String {
    serde_json::to_string(&[
        Value::String(series_id.to_string()),
        Value::String(vid.to_string()),
        Value::String(quality.unwrap_or("auto").to_string()),
    ])
    .unwrap_or_default()
}

pub fn compat_prefetch_key(
    series_id: &str,
    vid: &str,
    vid_index: i64,
    quality: Option<&str>,
) -> String {
    serde_json::to_string(&[
        Value::String(series_id.to_string()),
        Value::String(vid.to_string()),
        Value::from(vid_index),
        Value::String(quality.unwrap_or("auto").to_string()),
    ])
    .unwrap_or_default()
}

#[derive(Debug, Clone, Copy)]
pub struct PersistPositionInput {
    pub force: bool,
    pub from_timer: bool,
    pub seconds: f64,
    pub last_saved_seconds: f64,
    pub now: f64,
    pub last_saved_at: f64,
}

pub fn should_persist_playback_position(input: PersistPositionInput) -> bool {
    if !input.seconds.is_finite() || input.seconds < 0.0 {
        return false;
    }
    if input.force {
        return true;
    }
    let delta = (input.seconds - input.last_saved_seconds).abs();
    if input.from_timer {
        return delta >= LOCAL_SAVE_MIN_DELTA_SECONDS;
    }
    let elapsed = input.now - input.last_saved_at;
    (elapsed >= LOCAL_SAVE_INTERVAL_MS && delta >= LOCAL_SAVE_MIN_DELTA_SECONDS)
        || (elapsed >= FAST_RATE_SAVE_INTERVAL_MS && delta >= FAST_RATE_SAVE_DELTA_SECONDS)
}

pub fn should_sync_cloud_progress(
    force: bool,
    seconds: f64,
    last_reported: Option<f64>,
    now: f64,
    last_sync_at: f64,
) -> bool {
    if last_reported == Some(seconds) {
        return false;
    }
    if force {
        return true;
    }
    last_sync_at == 0.0 || (now - last_sync_at >= CLOUD_SYNC_INTERVAL_MS)
}

pub fn playback_qualities(quality: &str, series_id: &str) -> Vec<String> {
    static OTHER_SOURCE_RE: OnceLock<Regex> = OnceLock::new();
    let re = OTHER_SOURCE_RE
        .get_or_init(|| Regex::new(r"^(xifan|hema|reelshort|dramabox|custom):").unwrap());
    if quality == "auto" && !re.is_match(series_id) {
        AUTO_ONLINE_QUALITIES
            .iter()
            .map(|q| q.to_string())
            .collect()
    } else {
        vec![if quality == "compat" {
            "auto".to_string()
        } else {
            quality.to_string()
        }]
    }
}

fn rejects_source_code(code: &str) -> bool {
    matches!(
        code,
        "DEVICE_REGISTRATION_FAILED" | "BUSINESS_REJECTED" | "SECURITY_BLOCKED"
    )
}

fn app_rejects_code(code: &str) -> bool {
    matches!(
        code,
        "DEVICE_REGISTRATION_FAILED"
            | "HTTP_403"
            | "HTTP_429"
            | "BUSINESS_REJECTED"
            | "SECURITY_BLOCKED"
    )
}

pub fn rejects_playback_source(result: &Value) -> bool {
    let code = result.get("code").and_then(Value::as_str).unwrap_or("");
    if rejects_source_code(code) {
        return true;
    }
    result
        .get("sources")
        .and_then(Value::as_array)
        .map(|sources| {
            sources.iter().any(|item| {
                item.get("source").and_then(Value::as_str) == Some("app")
                    && app_rejects_code(item.get("code").and_then(Value::as_str).unwrap_or(""))
            })
        })
        .unwrap_or(false)
}

pub fn stops_quality_fallback(result: &Value) -> bool {
    let code = result.get("code").and_then(Value::as_str).unwrap_or("");
    result.get("cancelled").and_then(Value::as_bool) == Some(true)
        || code == "ERR_CANCELED"
        || rejects_playback_source(result)
        || code == "EMPTY_RESPONSE"
        || result
            .get("sources")
            .and_then(Value::as_array)
            .map(|sources| {
                sources.iter().any(|item| {
                    item.get("source").and_then(Value::as_str) == Some("app")
                        && item.get("code").and_then(Value::as_str) == Some("EMPTY_RESPONSE")
                })
            })
            .unwrap_or(false)
}

pub fn is_hevc(codec: Option<&str>) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^(hevc|h265|h265_hvc1|hvc1|hev1|bytevc1)$").unwrap())
        .is_match(codec.unwrap_or(""))
}

pub fn is_h264(codec: Option<&str>) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^(h264|avc|avc1)$").unwrap())
        .is_match(codec.unwrap_or(""))
}

pub fn active_software_stream_extension(
    stream_extension: Option<&str>,
    compat_url: Option<&str>,
) -> String {
    if compat_url.map(|v| !v.is_empty()).unwrap_or(false) {
        String::new()
    } else {
        stream_extension.unwrap_or("").to_string()
    }
}

pub fn normalize_theme_preference(value: Option<&str>) -> &'static str {
    match value {
        Some(v) if THEME_PREFERENCES.contains(&v) => {
            THEME_PREFERENCES.iter().copied().find(|p| *p == v).unwrap()
        }
        _ => "system",
    }
}

pub fn normalize_poster_size(value: Option<&str>) -> &'static str {
    match value {
        Some(v) if POSTER_SIZES.contains(&v) => {
            POSTER_SIZES.iter().copied().find(|p| *p == v).unwrap()
        }
        _ => "standard",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn clock_and_quality_meta_format_like_original() {
        let date = Local.with_ymd_and_hms(2026, 10, 25, 9, 5, 0).unwrap();
        let ts = date.timestamp_millis();
        assert_eq!(format_clock(ts), "09:05");
        assert_eq!(
            format_quality_meta(Some(1920.0), Some(1080.0)),
            "当前画面 1080P（1920 × 1080）"
        );
        assert_eq!(
            format_quality_meta(Some(1280.0), Some(720.0)),
            "当前画面 720P（1280 × 720）"
        );
        assert_eq!(
            format_quality_meta(Some(0.0), Some(0.0)),
            "当前画面 等待视频信息"
        );
        assert_eq!(
            format_quality_meta(None, Some(1080.0)),
            "当前画面 等待视频信息"
        );
    }

    #[test]
    fn seek_end_detection_uses_visible_right_edge() {
        assert!(seeks_to_video_end(99.0, 100.0, 1.0));
        assert!(seeks_to_video_end(95.0, 100.0, 1.0));
        assert!(!seeks_to_video_end(94.9, 100.0, 1.0));
        assert!(seeks_to_video_end(190.0, 200.0, 1.0));
        assert!(!seeks_to_video_end(189.9, 200.0, 1.0));
        assert!(!seeks_to_video_end(0.0, 0.0, 1.0));
    }

    #[test]
    fn picture_modes_cycle_and_skip_settings_clamp() {
        assert_eq!(normalize_picture_mode(Some("cover")), "cover");
        assert_eq!(normalize_picture_mode(Some("bad")), "fit");
        assert_eq!(next_picture_mode(Some("fit")), "cover");
        assert_eq!(next_picture_mode(Some("width")), "fit");
        let skip = normalize_series_skip_settings(Some(&json!({"intro": 90.4, "outro": 9999})));
        assert_eq!(skip.intro, 90.0);
        assert_eq!(skip.outro, 600.0);
        assert_eq!(series_intro_seek_time(0.0, 100.0, 10.0), 10.0);
        assert_eq!(series_intro_seek_time(50.0, 100.0, 10.0), 50.0);
        assert_eq!(series_intro_seek_time(0.0, 8.0, 30.0), 3.0);
        assert!(!reaches_series_outro(90.0, 100.0, 0.0));
        assert!(reaches_series_outro(95.0, 100.0, 10.0));
        assert!(!should_trigger_series_outro(
            true, None, "s1", 1, 99.0, 100.0, 10.0
        ));
        assert!(!should_trigger_series_outro(
            false,
            Some("s1:1"),
            "s1",
            1,
            99.0,
            100.0,
            10.0
        ));
    }

    #[test]
    fn playback_preferences_validate_and_throttle_progress() {
        let prefs =
            read_playback_preferences(Some(&json!({"rate": 9, "volume": -1, "muted": true})));
        assert_eq!(
            prefs,
            PlaybackPreferences {
                rate: 1.0,
                volume: 0.5,
                muted: true
            }
        );
        let prefs = read_playback_preferences(Some(&json!({"rate": 2, "volume": 0.25})));
        assert_eq!(
            prefs,
            PlaybackPreferences {
                rate: 2.0,
                volume: 0.25,
                muted: false
            }
        );
        assert!(!should_persist_playback_position(PersistPositionInput {
            force: false,
            from_timer: true,
            seconds: 10.0,
            last_saved_seconds: 8.5,
            now: 0.0,
            last_saved_at: 0.0,
        }));
        assert!(should_persist_playback_position(PersistPositionInput {
            force: false,
            from_timer: true,
            seconds: 13.0,
            last_saved_seconds: 10.0,
            now: 0.0,
            last_saved_at: 0.0,
        }));
        assert!(should_persist_playback_position(PersistPositionInput {
            force: true,
            from_timer: false,
            seconds: 1.0,
            last_saved_seconds: 0.0,
            now: 0.0,
            last_saved_at: 0.0,
        }));
        assert!(!should_sync_cloud_progress(
            false,
            10.0,
            Some(10.0),
            100000.0,
            0.0
        ));
        assert!(should_sync_cloud_progress(
            false,
            11.0,
            Some(10.0),
            15000.0,
            0.0
        ));
        assert!(!should_sync_cloud_progress(
            false,
            11.0,
            Some(10.0),
            14999.0,
            1.0
        ));
        assert!(should_sync_cloud_progress(true, 11.0, Some(10.0), 2.0, 1.0));
    }

    #[test]
    fn quality_and_source_fallback_helpers() {
        assert_eq!(
            playback_qualities("auto", "123456"),
            vec!["1080p", "720p", "auto"]
        );
        assert_eq!(playback_qualities("compat", "123456"), vec!["auto"]);
        assert_eq!(playback_qualities("auto", "xifan:a:b"), vec!["auto"]);
        assert!(is_hevc(Some("bytevc1")));
        assert!(is_h264(Some("AVC")));
        assert!(!is_hevc(Some("h264")));
        assert!(rejects_playback_source(
            &json!({"code": "BUSINESS_REJECTED"})
        ));
        assert!(rejects_playback_source(
            &json!({"sources": [{"source": "app", "code": "HTTP_429"}]})
        ));
        assert!(!rejects_playback_source(
            &json!({"sources": [{"source": "web", "code": "HTTP_403"}]})
        ));
        assert!(stops_quality_fallback(&json!({"code": "EMPTY_RESPONSE"})));
        assert!(stops_quality_fallback(&json!({"cancelled": true})));
        assert!(!stops_quality_fallback(&json!({"code": "HTTP_500"})));
        assert_eq!(active_software_stream_extension(Some("m3u8"), None), "m3u8");
        assert_eq!(
            active_software_stream_extension(Some("m3u8"), Some("http://x")),
            ""
        );
    }
}
