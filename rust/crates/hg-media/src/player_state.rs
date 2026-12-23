//! Player interaction state models compatible with `src/components/Player.jsx`,
//! `src/components/touchHoldSpeed.mjs`, `src/components/playerHelpers.mjs`,
//! `src/playerDisplay.mjs` and `src/components/PlayerControls.jsx`.

use hg_core::preferences::{
    next_picture_mode, normalize_picture_mode, reaches_series_outro, read_playback_preferences,
    seeks_to_video_end, series_intro_seek_time, should_trigger_series_outro, PlaybackPreferences,
    SeriesSkipSettings, PICTURE_MODES,
};
use serde_json::{json, Number, Value};
use std::collections::HashMap;

pub const PLAYBACK_PREFERENCES_KEY: &str = "hongguo:playback-preferences";
pub const SERIES_SKIP_KEY_PREFIX: &str = "hongguo:series-skip:";
pub const RATE_PRESETS: [f64; 8] = [4.0, 3.0, 2.0, 1.5, 1.25, 1.0, 0.75, 0.5];
pub const RATE_MIN: f64 = 0.25;
pub const RATE_MAX: f64 = 4.0;
pub const RATE_NOTICE_MS: f64 = 1800.0;
pub const PREFETCH_RETRY_MS: f64 = 15_000.0;
pub const PREFETCH_AHEAD: usize = 2;
pub const HOLD_SPEED_MS: f64 = 300.0;
pub const HOLD_MOVE_THRESHOLD: f64 = 12.0;
pub const HOLD_CLICK_IGNORE_MS: f64 = 500.0;
pub const SINGLE_CLICK_DELAY_MS: f64 = 300.0;
pub const SEEK_SAVE_DEBOUNCE_MS: f64 = 400.0;
pub const SEEK_SAVE_MIN_DELTA_SECONDS: f64 = 0.5;
pub const LOCAL_SAVE_INTERVAL_MS: f64 = 5000.0;
pub const FAST_RATE_SAVE_INTERVAL_MS: f64 = 2500.0;
pub const CLOUD_SYNC_INTERVAL_MS: f64 = 15000.0;
pub const SERIES_SKIP_SECONDS_MAX: f64 = 600.0;

pub trait PreferenceStore {
    fn get_item(&mut self, key: &str) -> Option<String>;
    fn set_item(&mut self, key: &str, value: &str) -> bool;
    fn remove_item(&mut self, key: &str) -> bool;
}

#[derive(Default, Debug)]
pub struct MemoryStore {
    values: HashMap<String, String>,
    fail_writes: bool,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_values(values: &[(&str, &str)]) -> Self {
        Self {
            values: values
                .iter()
                .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
                .collect(),
            fail_writes: false,
        }
    }

    pub fn failing() -> Self {
        Self {
            values: HashMap::new(),
            fail_writes: true,
        }
    }

    pub fn set_fail_writes(&mut self, fail: bool) {
        self.fail_writes = fail;
    }

    pub fn raw(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }
}

impl PreferenceStore for MemoryStore {
    fn get_item(&mut self, key: &str) -> Option<String> {
        self.values.get(key).cloned()
    }

    fn set_item(&mut self, key: &str, value: &str) -> bool {
        if self.fail_writes {
            return false;
        }
        self.values.insert(key.to_string(), value.to_string());
        true
    }

    fn remove_item(&mut self, key: &str) -> bool {
        if self.fail_writes {
            return false;
        }
        self.values.remove(key);
        true
    }
}

fn json_number(value: f64) -> Value {
    if value.is_finite()
        && value.fract() == 0.0
        && value >= i64::MIN as f64
        && value <= i64::MAX as f64
    {
        Value::Number(Number::from(value as i64))
    } else {
        Number::from_f64(value)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

pub fn read_playback_preferences_from(store: &mut dyn PreferenceStore) -> PlaybackPreferences {
    let parsed = store
        .get_item(PLAYBACK_PREFERENCES_KEY)
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
    read_playback_preferences(parsed.as_ref())
}

pub fn save_playback_preferences(
    store: &mut dyn PreferenceStore,
    prefs: PlaybackPreferences,
) -> bool {
    let payload = json!({
        "rate": json_number(prefs.rate),
        "volume": json_number(prefs.volume),
        "muted": prefs.muted,
    });
    store.set_item(PLAYBACK_PREFERENCES_KEY, &payload.to_string())
}

fn normalize_series_skip_value(value: Option<&Value>) -> SeriesSkipSettings {
    let normalized = crate::player_helpers::normalize_series_skip_settings(value);
    SeriesSkipSettings {
        intro: normalized
            .get("intro")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        outro: normalized
            .get("outro")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
    }
}

pub fn series_skip_key(series_id: &str) -> String {
    format!("{SERIES_SKIP_KEY_PREFIX}{series_id}")
}

pub fn read_series_skip_settings(
    store: &mut dyn PreferenceStore,
    series_id: &str,
) -> SeriesSkipSettings {
    if series_id.is_empty() {
        return SeriesSkipSettings::default();
    }
    let parsed = store
        .get_item(&series_skip_key(series_id))
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
    normalize_series_skip_value(parsed.as_ref())
}

pub fn save_series_skip_settings(
    store: &mut dyn PreferenceStore,
    series_id: &str,
    settings: &Value,
) -> bool {
    if series_id.is_empty() {
        return false;
    }
    let normalized = normalize_series_skip_value(Some(settings));
    let key = series_skip_key(series_id);
    if normalized.intro == 0.0 && normalized.outro == 0.0 {
        store.remove_item(&key)
    } else {
        let payload = json!({
            "intro": normalized.intro as i64,
            "outro": normalized.outro as i64,
        });
        store.set_item(&key, &payload.to_string())
    }
}

pub fn clamp_playback_rate(value: f64) -> Option<f64> {
    if !value.is_finite() {
        return None;
    }
    Some(value.max(RATE_MIN).min(RATE_MAX))
}

pub fn step_playback_rate(rate: f64, delta: f64) -> f64 {
    let base = if rate.is_finite() { rate } else { 1.0 };
    let next = ((base + delta) * 100.0).round() / 100.0;
    next.max(RATE_MIN).min(RATE_MAX)
}

pub fn is_rate_selected(rate: f64, preset: f64) -> bool {
    (rate - preset).abs() < 0.001
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HoldEffect {
    HoldChange(bool),
    RateChange {
        rate: f64,
        notify: bool,
        persist: bool,
    },
}

#[derive(Clone, Debug)]
struct HoldPress {
    id: i64,
    x: f64,
    y: f64,
    active: bool,
    deadline: f64,
}

/// Pure port of `bindTouchHoldSpeed`: touch/pen press for 300ms temporarily
/// switches to 2x, releasing restores the preferred rate without persisting it.
#[derive(Clone, Debug)]
pub struct TouchHoldSpeed {
    press: Option<HoldPress>,
    ignore_click_until: f64,
    preferred_rate: f64,
    holds_tracked: bool,
}

impl TouchHoldSpeed {
    pub fn new(preferred_rate: f64, holds_tracked: bool) -> Self {
        Self {
            press: None,
            ignore_click_until: 0.0,
            preferred_rate,
            holds_tracked,
        }
    }

    pub fn set_preferred_rate(&mut self, rate: f64) {
        self.preferred_rate = rate;
    }

    pub fn preferred_rate(&self) -> f64 {
        self.preferred_rate
    }

    pub fn press_active(&self) -> bool {
        self.press.as_ref().map(|p| p.active).unwrap_or(false)
    }

    pub fn pointer_down(
        &mut self,
        pointer_type: &str,
        is_primary: bool,
        button: i32,
        pointer_id: i64,
        x: f64,
        y: f64,
        paused: bool,
        ended: bool,
        now_ms: f64,
    ) -> Vec<HoldEffect> {
        if pointer_type != "touch" && pointer_type != "pen" {
            return Vec::new();
        }
        if !is_primary {
            return self.finish(None, now_ms);
        }
        if self.press.is_some() || button != 0 || paused || ended {
            return Vec::new();
        }
        self.press = Some(HoldPress {
            id: pointer_id,
            x,
            y,
            active: false,
            deadline: now_ms + HOLD_SPEED_MS,
        });
        Vec::new()
    }

    pub fn advance_time(&mut self, now_ms: f64, paused: bool, ended: bool) -> Vec<HoldEffect> {
        let should_activate = self
            .press
            .as_ref()
            .map(|press| !press.active && now_ms >= press.deadline && !paused && !ended)
            .unwrap_or(false);
        if !should_activate {
            return Vec::new();
        }
        if let Some(press) = self.press.as_mut() {
            press.active = true;
        }
        vec![
            HoldEffect::HoldChange(true),
            HoldEffect::RateChange {
                rate: 2.0,
                notify: !self.holds_tracked,
                persist: false,
            },
        ]
    }

    pub fn pointer_move(
        &mut self,
        pointer_id: i64,
        x: f64,
        y: f64,
        now_ms: f64,
    ) -> Vec<HoldEffect> {
        let exceeded = self
            .press
            .as_ref()
            .map(|press| {
                press.id == pointer_id
                    && ((x - press.x).abs() > HOLD_MOVE_THRESHOLD
                        || (y - press.y).abs() > HOLD_MOVE_THRESHOLD)
            })
            .unwrap_or(false);
        if exceeded {
            self.finish(Some(pointer_id), now_ms)
        } else {
            Vec::new()
        }
    }

    pub fn pointer_up(&mut self, pointer_id: i64, now_ms: f64) -> Vec<HoldEffect> {
        self.finish(Some(pointer_id), now_ms)
    }

    pub fn pointer_cancel(&mut self, pointer_id: Option<i64>, now_ms: f64) -> Vec<HoldEffect> {
        self.finish(pointer_id, now_ms)
    }

    pub fn on_pause(&mut self, ended: bool, keep_on_pause: bool, now_ms: f64) -> Vec<HoldEffect> {
        if ended || keep_on_pause {
            Vec::new()
        } else {
            self.finish(None, now_ms)
        }
    }

    pub fn on_blur(&mut self, now_ms: f64) -> Vec<HoldEffect> {
        self.finish(None, now_ms)
    }

    pub fn on_visibility_change(&mut self, hidden: bool, now_ms: f64) -> Vec<HoldEffect> {
        if hidden {
            self.finish(None, now_ms)
        } else {
            Vec::new()
        }
    }

    pub fn cleanup(&mut self, now_ms: f64) -> Vec<HoldEffect> {
        self.finish(None, now_ms)
    }

    pub fn suppress_click(&self, now_ms: f64) -> bool {
        now_ms < self.ignore_click_until
    }

    fn finish(&mut self, pointer_id: Option<i64>, now_ms: f64) -> Vec<HoldEffect> {
        let Some(press) = self.press.as_ref() else {
            return Vec::new();
        };
        if let Some(id) = pointer_id {
            if id != press.id {
                return Vec::new();
            }
        }
        let previous = self.press.take().unwrap();
        if !previous.active {
            return Vec::new();
        }
        self.ignore_click_until = now_ms + HOLD_CLICK_IGNORE_MS;
        vec![
            HoldEffect::HoldChange(false),
            HoldEffect::RateChange {
                rate: self.preferred_rate,
                notify: !self.holds_tracked,
                persist: false,
            },
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RateChangeOutcome {
    pub rate: f64,
    pub notice_ms: Option<f64>,
    pub persisted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FullscreenAction {
    Toast(&'static str),
    ToggleWindowFill(bool),
    ToggleFullscreen(bool),
}

#[derive(Clone, Debug)]
pub struct PlayerUiState {
    pub rate: f64,
    pub preferred_rate: f64,
    pub volume: f64,
    pub muted: bool,
    pub auto_next: bool,
    pub fullscreen: bool,
    pub window_fill: bool,
    pub floating: bool,
    pub native_pip: bool,
    pub stealth_mode: bool,
    pub portrait: bool,
    pub platform: String,
}

impl PlayerUiState {
    pub fn new(platform: &str, prefs: PlaybackPreferences) -> Self {
        Self {
            rate: prefs.rate,
            preferred_rate: prefs.rate,
            volume: prefs.volume,
            muted: prefs.muted,
            auto_next: true,
            fullscreen: false,
            window_fill: false,
            floating: false,
            native_pip: false,
            stealth_mode: false,
            portrait: false,
            platform: platform.to_string(),
        }
    }

    pub fn change_rate(
        &mut self,
        value: f64,
        notify: bool,
        persist: bool,
        store: &mut dyn PreferenceStore,
    ) -> Option<RateChangeOutcome> {
        let rate = clamp_playback_rate(value)?;
        self.rate = rate;
        let persisted = if persist {
            self.preferred_rate = rate;
            save_playback_preferences(
                store,
                PlaybackPreferences {
                    rate: self.preferred_rate,
                    volume: self.volume,
                    muted: self.muted,
                },
            )
        } else {
            false
        };
        Some(RateChangeOutcome {
            rate,
            notice_ms: if notify { Some(RATE_NOTICE_MS) } else { None },
            persisted,
        })
    }

    pub fn change_volume(
        &mut self,
        volume: f64,
        muted: bool,
        store: &mut dyn PreferenceStore,
    ) -> bool {
        if !volume.is_finite() || volume < 0.0 || volume > 1.0 {
            return false;
        }
        if volume == self.volume && muted == self.muted {
            return false;
        }
        self.volume = volume;
        self.muted = muted;
        save_playback_preferences(
            store,
            PlaybackPreferences {
                rate: self.preferred_rate,
                volume: self.volume,
                muted: self.muted,
            },
        );
        true
    }

    pub fn toggle_muted(&mut self, store: &mut dyn PreferenceStore) {
        self.muted = !self.muted;
        save_playback_preferences(
            store,
            PlaybackPreferences {
                rate: self.preferred_rate,
                volume: self.volume,
                muted: self.muted,
            },
        );
    }

    pub fn toggle_fullscreen(&mut self) -> FullscreenAction {
        if self.stealth_mode {
            return FullscreenAction::Toast("请先退出小窗模式");
        }
        if self.window_fill || (self.portrait && !self.floating && self.platform != "android") {
            self.window_fill = !self.window_fill;
            return FullscreenAction::ToggleWindowFill(self.window_fill);
        }
        self.fullscreen = !self.fullscreen;
        FullscreenAction::ToggleFullscreen(self.fullscreen)
    }

    pub fn double_click_stage(&mut self, can_play: bool) -> Option<FullscreenAction> {
        if can_play {
            Some(self.toggle_fullscreen())
        } else {
            None
        }
    }

    pub fn enter_picture_in_picture(&mut self) {
        self.native_pip = true;
    }

    pub fn leave_picture_in_picture(&mut self) {
        self.native_pip = false;
    }

    pub fn is_playback_active(&self, active: bool) -> bool {
        active || self.floating || self.native_pip
    }

    pub fn toggle_auto_next(&mut self) -> bool {
        self.auto_next = !self.auto_next;
        self.auto_next
    }
}

pub fn find_next_episode(episodes: &[Value], current_index: i64) -> Option<i64> {
    episodes.iter().find_map(|episode| {
        let index = episode.get("vid_index").and_then(Value::as_i64)?;
        (index > current_index && episode.get("locked").and_then(Value::as_bool) != Some(true))
            .then_some(index)
    })
}

pub fn find_previous_episode(episodes: &[Value], current_index: i64) -> Option<i64> {
    episodes.iter().rev().find_map(|episode| {
        let index = episode.get("vid_index").and_then(Value::as_i64)?;
        (index < current_index && episode.get("locked").and_then(Value::as_bool) != Some(true))
            .then_some(index)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndedAction {
    AlreadyHandled,
    Advance(i64),
    ShowLastEpisode,
    Nothing,
}

pub fn handle_ended(
    already_handled: bool,
    auto_next: bool,
    current_index: i64,
    episodes: &[Value],
) -> EndedAction {
    if already_handled {
        return EndedAction::AlreadyHandled;
    }
    if auto_next {
        if let Some(next) = find_next_episode(episodes, current_index) {
            return EndedAction::Advance(next);
        }
        return EndedAction::ShowLastEpisode;
    }
    EndedAction::Nothing
}

pub fn prefetch_candidates(
    episodes: &[Value],
    from_index: i64,
    series_id: &str,
    usable_local: &dyn Fn(&Value, &str) -> bool,
    count: usize,
) -> Vec<Value> {
    let Some(start) = episodes
        .iter()
        .position(|episode| episode.get("vid_index").and_then(Value::as_i64) == Some(from_index))
    else {
        return Vec::new();
    };
    let mut result = Vec::new();
    for episode in episodes.iter().skip(start + 1) {
        if result.len() >= count {
            break;
        }
        let locked = episode.get("locked").and_then(Value::as_bool) == Some(true);
        let vid = episode.get("vid").and_then(Value::as_str).unwrap_or("");
        if locked || vid.is_empty() || usable_local(episode, series_id) {
            continue;
        }
        result.push(episode.clone());
    }
    result
}

#[derive(Default, Debug)]
pub struct PrefetchTracker {
    failures: HashMap<String, f64>,
}

impl PrefetchTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn can_schedule(&self, key: &str, now_ms: f64) -> bool {
        match self.failures.get(key) {
            Some(failed_at) => now_ms - *failed_at >= PREFETCH_RETRY_MS,
            None => true,
        }
    }

    pub fn mark_failed(&mut self, key: &str, now_ms: f64, cancelled: bool) {
        if cancelled {
            self.failures.remove(key);
        } else {
            self.failures.insert(key.to_string(), now_ms);
        }
    }

    pub fn mark_succeeded(&mut self, key: &str) {
        self.failures.remove(key);
    }

    pub fn clear(&mut self) {
        self.failures.clear();
    }

    /// Returns requests that must be released because they belong to another
    /// series/quality or are not ahead of the new position. `consumed` is also released.
    pub fn prune_requests(
        requests: &mut Vec<PrefetchRequest>,
        series_id: &str,
        vid_index: i64,
        quality: &str,
        consumed_request_id: Option<&str>,
    ) -> Vec<PrefetchRequest> {
        let mut released = Vec::new();
        requests.retain(|request| {
            let release = Some(request.request_id.as_str()) == consumed_request_id
                || request.series_id != series_id
                || request.quality != quality
                || request.vid_index <= vid_index;
            if release {
                released.push(request.clone());
            }
            !release
        });
        released
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrefetchRequest {
    pub request_id: String,
    pub vid: String,
    pub series_id: String,
    pub vid_index: i64,
    pub quality: String,
    pub ready: bool,
}

pub fn prefetch_request_key(request: &PrefetchRequest) -> String {
    json!([request.series_id, request.vid, request.quality]).to_string()
}

pub fn should_prefetch_on_timeupdate(
    can_play: bool,
    paused: bool,
    version_matches: bool,
    element_matches: bool,
    cache_next: bool,
    prefetch_rejected: bool,
) -> bool {
    can_play && !paused && version_matches && element_matches && cache_next && !prefetch_rejected
}

pub fn should_persist_on_seek(current_time: f64, last_saved_seconds: f64, seeking: bool) -> bool {
    !seeking
        && current_time.is_finite()
        && current_time >= 0.0
        && (current_time - last_saved_seconds).abs() >= SEEK_SAVE_MIN_DELTA_SECONDS
}

pub fn video_timeupdate_prefetch_should_skip(
    paused: bool,
    can_play: bool,
    version_matches: bool,
    element_matches: bool,
) -> bool {
    !should_prefetch_on_timeupdate(
        can_play,
        paused,
        version_matches,
        element_matches,
        true,
        false,
    )
}

pub fn player_display_helpers() -> (&'static [&'static str], fn(Option<&str>) -> &'static str) {
    (&PICTURE_MODES, normalize_picture_mode)
}

pub fn series_skip_intro_seek(requested: f64, duration: f64, skip: SeriesSkipSettings) -> f64 {
    series_intro_seek_time(requested, duration, skip.intro)
}

pub fn should_skip_outro(skip: SeriesSkipSettings, current_time: f64, duration: f64) -> bool {
    reaches_series_outro(current_time, duration, skip.outro)
}

pub fn should_trigger_outro(
    media: &Value,
    current_time: f64,
    duration: f64,
    handled: Option<&str>,
) -> bool {
    let already = media.get("outroTriggered").and_then(Value::as_bool) == Some(true);
    let series_id = media
        .get("seriesId")
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .unwrap_or_else(|| "undefined".into());
    let vid_index = media.get("vidIndex").and_then(Value::as_i64).unwrap_or(0);
    let skip = media
        .get("skip")
        .and_then(|s| s.get("outro"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    should_trigger_series_outro(
        already,
        handled,
        &series_id,
        vid_index,
        current_time,
        duration,
        skip,
    )
}

pub fn next_picture(current: Option<&str>) -> &'static str {
    next_picture_mode(current)
}

pub fn seek_end(position: f64, duration: f64) -> bool {
    seeks_to_video_end(position, duration, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_preferences_and_series_skip_round_trip_through_storage() {
        let mut store = MemoryStore::with_values(&[(
            PLAYBACK_PREFERENCES_KEY,
            r#"{"rate":2,"volume":0.25,"muted":true}"#,
        )]);
        let prefs = read_playback_preferences_from(&mut store);
        assert_eq!(
            prefs,
            PlaybackPreferences {
                rate: 2.0,
                volume: 0.25,
                muted: true
            }
        );
        assert!(save_playback_preferences(
            &mut store,
            PlaybackPreferences {
                rate: 1.0,
                volume: 0.5,
                muted: false
            }
        ));
        assert_eq!(
            store.raw(PLAYBACK_PREFERENCES_KEY),
            Some(r#"{"muted":false,"rate":1,"volume":0.5}"#)
        );
        let mut bad =
            MemoryStore::with_values(&[(PLAYBACK_PREFERENCES_KEY, r#"{"rate":"2","volume":9}"#)]);
        assert_eq!(
            read_playback_preferences_from(&mut bad),
            PlaybackPreferences {
                rate: 1.0,
                volume: 0.5,
                muted: false
            }
        );

        let mut skip_store = MemoryStore::new();
        assert!(!save_series_skip_settings(
            &mut skip_store,
            "",
            &json!({"intro": 10})
        ));
        assert_eq!(
            read_series_skip_settings(&mut skip_store, "s1"),
            SeriesSkipSettings::default()
        );
        assert!(save_series_skip_settings(
            &mut skip_store,
            "s1",
            &json!({"intro": "90.4", "outro": 9999})
        ));
        assert_eq!(
            skip_store.raw("hongguo:series-skip:s1"),
            Some(r#"{"intro":90,"outro":600}"#)
        );
        assert_eq!(
            read_series_skip_settings(&mut skip_store, "s1"),
            SeriesSkipSettings {
                intro: 90.0,
                outro: 600.0
            }
        );
        assert!(save_series_skip_settings(
            &mut skip_store,
            "s1",
            &json!({"intro": 0, "outro": 0})
        ));
        assert_eq!(skip_store.raw("hongguo:series-skip:s1"), None);
        let mut broken = MemoryStore::with_values(&[("hongguo:series-skip:s2", "not json")]);
        assert_eq!(
            read_series_skip_settings(&mut broken, "s2"),
            SeriesSkipSettings::default()
        );
        let mut failing = MemoryStore::failing();
        assert!(!save_series_skip_settings(
            &mut failing,
            "s1",
            &json!({"intro": 5})
        ));
    }

    #[test]
    fn touch_hold_300ms_two_x_restores_preferred_and_ignores_clicks() {
        let mut hold = TouchHoldSpeed::new(1.5, true);
        assert!(hold
            .pointer_down("touch", true, 0, 1, 20.0, 20.0, false, false, 0.0)
            .is_empty());
        assert!(hold.advance_time(299.0, false, false).is_empty());
        assert_eq!(
            hold.advance_time(300.0, false, false),
            vec![
                HoldEffect::HoldChange(true),
                HoldEffect::RateChange {
                    rate: 2.0,
                    notify: false,
                    persist: false
                },
            ]
        );
        assert!(hold.press_active());
        let effects = hold.pointer_up(1, 350.0);
        assert_eq!(
            effects,
            vec![
                HoldEffect::HoldChange(false),
                HoldEffect::RateChange {
                    rate: 1.5,
                    notify: false,
                    persist: false
                },
            ]
        );
        assert!(hold.suppress_click(849.0));
        assert!(!hold.suppress_click(850.0));
        assert!(!hold.press_active());
    }

    #[test]
    fn touch_hold_short_press_scroll_and_paused_do_not_activate() {
        let mut hold = TouchHoldSpeed::new(1.5, true);
        hold.pointer_down("touch", true, 0, 1, 20.0, 20.0, false, false, 0.0);
        assert!(hold.pointer_up(1, 50.0).is_empty());
        assert!(hold.advance_time(400.0, false, false).is_empty());
        hold.pointer_down("touch", true, 0, 1, 20.0, 20.0, false, false, 500.0);
        assert!(hold.pointer_move(1, 20.0, 40.0, 510.0).is_empty());
        assert!(hold.advance_time(800.0, false, false).is_empty());
        assert!(hold
            .pointer_down("touch", true, 0, 1, 20.0, 20.0, true, false, 900.0)
            .is_empty());
        assert!(hold.advance_time(1300.0, true, false).is_empty());
        assert!(hold
            .pointer_down("mouse", true, 0, 1, 20.0, 20.0, false, false, 1400.0)
            .is_empty());
        assert!(hold.advance_time(1800.0, false, false).is_empty());
    }

    #[test]
    fn touch_hold_cancel_blur_cleanup_and_non_primary_release() {
        let mut hold = TouchHoldSpeed::new(1.5, true);
        hold.pointer_down("touch", true, 0, 1, 20.0, 20.0, false, false, 0.0);
        hold.advance_time(300.0, false, false);
        assert_eq!(hold.pointer_cancel(Some(1), 310.0).len(), 2);
        assert!(!hold.press_active());
        hold.pointer_down("touch", true, 0, 1, 20.0, 20.0, false, false, 400.0);
        hold.advance_time(700.0, false, false);
        assert_eq!(hold.on_blur(710.0).len(), 2);
        hold.pointer_down("touch", true, 0, 1, 20.0, 20.0, false, false, 800.0);
        hold.advance_time(1100.0, false, false);
        assert_eq!(hold.cleanup(1110.0).len(), 2);
        assert!(hold.advance_time(2000.0, false, false).is_empty());
        assert!(hold.pointer_up(99, 1200.0).is_empty());
        hold.pointer_down("touch", true, 0, 2, 20.0, 20.0, false, false, 1300.0);
        hold.advance_time(1600.0, false, false);
        let effects = hold.pointer_down("touch", false, 0, 3, 20.0, 20.0, false, false, 1610.0);
        assert_eq!(effects.len(), 2);
    }

    #[test]
    fn touch_hold_keeps_on_ended_or_transitioning_pause_until_release() {
        let mut hold = TouchHoldSpeed::new(1.25, true);
        hold.pointer_down("touch", true, 0, 1, 20.0, 20.0, false, false, 0.0);
        hold.advance_time(300.0, false, false);
        assert!(hold.press_active());
        assert!(hold.on_pause(true, false, 320.0).is_empty());
        assert!(hold.press_active());
        assert!(hold.on_pause(false, true, 330.0).is_empty());
        assert!(hold.press_active());
        let effects = hold.pointer_up(1, 340.0);
        assert_eq!(
            effects,
            vec![
                HoldEffect::HoldChange(false),
                HoldEffect::RateChange {
                    rate: 1.25,
                    notify: false,
                    persist: false
                },
            ]
        );
        assert!(hold.on_pause(false, false, 350.0).is_empty());
    }

    #[test]
    fn touch_hold_without_listener_notifies_rate_restore_and_hidden_finishes() {
        let mut hold = TouchHoldSpeed::new(1.0, false);
        hold.pointer_down("touch", true, 0, 1, 20.0, 20.0, false, false, 0.0);
        assert_eq!(
            hold.advance_time(300.0, false, false),
            vec![
                HoldEffect::HoldChange(true),
                HoldEffect::RateChange {
                    rate: 2.0,
                    notify: true,
                    persist: false
                },
            ]
        );
        assert!(hold.on_visibility_change(false, 310.0).is_empty());
        let effects = hold.on_visibility_change(true, 320.0);
        assert_eq!(
            effects[1],
            HoldEffect::RateChange {
                rate: 1.0,
                notify: true,
                persist: false
            }
        );
    }

    #[test]
    fn rate_presets_stepping_and_preference_saving() {
        assert_eq!(RATE_PRESETS, [4.0, 3.0, 2.0, 1.5, 1.25, 1.0, 0.75, 0.5]);
        assert_eq!(step_playback_rate(1.0, 0.25), 1.25);
        assert_eq!(step_playback_rate(1.0, -0.25), 0.75);
        assert_eq!(step_playback_rate(0.25, -0.25), 0.25);
        assert_eq!(step_playback_rate(4.0, 0.25), 4.0);
        assert!(is_rate_selected(1.5, 1.5));
        assert_eq!(clamp_playback_rate(f64::NAN), None);
        assert_eq!(clamp_playback_rate(9.0), Some(4.0));
        let mut store = MemoryStore::new();
        let mut ui = PlayerUiState::new("darwin", PlaybackPreferences::default());
        let outcome = ui.change_rate(2.0, true, true, &mut store).unwrap();
        assert_eq!(
            outcome,
            RateChangeOutcome {
                rate: 2.0,
                notice_ms: Some(1800.0),
                persisted: true
            }
        );
        assert_eq!(ui.preferred_rate, 2.0);
        assert_eq!(
            store.raw(PLAYBACK_PREFERENCES_KEY),
            Some(r#"{"muted":false,"rate":2,"volume":0.5}"#)
        );
        let hold_outcome = ui.change_rate(2.0, false, false, &mut store).unwrap();
        assert_eq!(hold_outcome.notice_ms, None);
        assert!(!hold_outcome.persisted);
        assert_eq!(ui.preferred_rate, 2.0);
        assert!(ui.change_volume(0.8, true, &mut store));
        assert_eq!(
            store.raw(PLAYBACK_PREFERENCES_KEY),
            Some(r#"{"muted":true,"rate":2,"volume":0.8}"#)
        );
        assert!(!ui.change_volume(1.2, false, &mut store));
        assert!(!ui.change_volume(0.8, true, &mut store));
        ui.toggle_muted(&mut store);
        assert!(!ui.muted);
        let mut failing = MemoryStore::failing();
        let outcome = ui.change_rate(3.0, false, true, &mut failing).unwrap();
        assert_eq!(outcome.rate, 3.0);
        assert!(!outcome.persisted);
        assert_eq!(ui.rate, 3.0);
        assert_eq!(ui.preferred_rate, 3.0);
    }

    #[test]
    fn fullscreen_window_fill_portrait_floating_and_pip() {
        let mut ui = PlayerUiState::new("darwin", PlaybackPreferences::default());
        assert_eq!(
            ui.toggle_fullscreen(),
            FullscreenAction::ToggleFullscreen(true)
        );
        assert!(ui.fullscreen);
        assert_eq!(
            ui.toggle_fullscreen(),
            FullscreenAction::ToggleFullscreen(false)
        );
        ui.window_fill = true;
        assert_eq!(
            ui.toggle_fullscreen(),
            FullscreenAction::ToggleWindowFill(false)
        );
        assert!(!ui.fullscreen);
        ui.window_fill = false;
        ui.portrait = true;
        assert_eq!(
            ui.toggle_fullscreen(),
            FullscreenAction::ToggleWindowFill(true)
        );
        let mut android = PlayerUiState::new("android", PlaybackPreferences::default());
        assert_eq!(
            android.toggle_fullscreen(),
            FullscreenAction::ToggleFullscreen(true)
        );
        let mut floating = PlayerUiState::new("darwin", PlaybackPreferences::default());
        floating.floating = true;
        assert_eq!(
            floating.toggle_fullscreen(),
            FullscreenAction::ToggleFullscreen(true)
        );
        ui.stealth_mode = true;
        assert_eq!(
            ui.toggle_fullscreen(),
            FullscreenAction::Toast("请先退出小窗模式")
        );
        assert_eq!(ui.double_click_stage(false), None);
        ui.stealth_mode = false;
        assert!(ui.double_click_stage(true).is_some());
        assert!(!ui.is_playback_active(false));
        ui.enter_picture_in_picture();
        assert!(ui.is_playback_active(false));
        ui.leave_picture_in_picture();
        assert!(!ui.is_playback_active(false));
        assert!(ui.is_playback_active(true));
        assert!(!ui.toggle_auto_next());
        assert!(ui.toggle_auto_next());
    }

    #[test]
    fn episode_navigation_and_ended_auto_next() {
        let episodes = vec![
            json!({"vid_index": 1, "vid": "v1", "locked": false}),
            json!({"vid_index": 2, "vid": "v2", "locked": true}),
            json!({"vid_index": 3, "vid": "v3", "locked": false}),
            json!({"vid_index": 4, "vid": "v4", "locked": false}),
        ];
        assert_eq!(find_next_episode(&episodes, 1), Some(3));
        assert_eq!(find_next_episode(&episodes, 3), Some(4));
        assert_eq!(find_next_episode(&episodes, 4), None);
        assert_eq!(find_previous_episode(&episodes, 4), Some(3));
        assert_eq!(find_previous_episode(&episodes, 3), Some(1));
        assert_eq!(find_previous_episode(&episodes, 1), None);
        assert_eq!(
            handle_ended(true, true, 1, &episodes),
            EndedAction::AlreadyHandled
        );
        assert_eq!(
            handle_ended(false, true, 1, &episodes),
            EndedAction::Advance(3)
        );
        assert_eq!(
            handle_ended(false, true, 4, &episodes),
            EndedAction::ShowLastEpisode
        );
        assert_eq!(
            handle_ended(false, false, 1, &episodes),
            EndedAction::Nothing
        );
    }

    #[test]
    fn prefetch_candidates_limit_two_and_skip_locked_vid_empty_or_local() {
        let episodes = vec![
            json!({"vid_index": 1, "vid": "v1", "locked": false}),
            json!({"vid_index": 2, "vid": "v2", "locked": true}),
            json!({"vid_index": 3, "vid": "", "locked": false}),
            json!({"vid_index": 4, "vid": "v4", "locked": false, "local": true}),
            json!({"vid_index": 5, "vid": "v5", "locked": false}),
            json!({"vid_index": 6, "vid": "v6", "locked": false}),
            json!({"vid_index": 7, "vid": "v7", "locked": false}),
        ];
        let usable =
            |ep: &Value, _series: &str| ep.get("local").and_then(Value::as_bool) == Some(true);
        let candidates = prefetch_candidates(&episodes, 1, "s1", &usable, PREFETCH_AHEAD);
        assert_eq!(
            candidates
                .iter()
                .map(|e| e["vid_index"].as_i64().unwrap())
                .collect::<Vec<_>>(),
            vec![5, 6]
        );
        assert!(prefetch_candidates(&episodes, 99, "s1", &usable, PREFETCH_AHEAD).is_empty());
        let pre = prefetch_candidates(&episodes, 1, "s1", &usable, 10);
        assert_eq!(pre.len(), 3);

        let mut tracker = PrefetchTracker::new();
        let key = "k";
        assert!(tracker.can_schedule(key, 0.0));
        tracker.mark_failed(key, 1000.0, true);
        assert!(tracker.can_schedule(key, 1001.0));
        tracker.mark_failed(key, 1000.0, false);
        assert!(!tracker.can_schedule(key, 15999.0));
        assert!(tracker.can_schedule(key, 16000.0));
        tracker.mark_succeeded(key);
        assert!(tracker.can_schedule(key, 0.0));
        tracker.mark_failed(key, 0.0, false);
        tracker.clear();
        assert!(tracker.can_schedule(key, 0.0));
    }

    #[test]
    fn prefetch_pruning_releases_other_series_quality_past_and_consumed() {
        let mut requests = vec![
            PrefetchRequest {
                request_id: "a".into(),
                vid: "v2".into(),
                series_id: "s1".into(),
                vid_index: 2,
                quality: "auto".into(),
                ready: false,
            },
            PrefetchRequest {
                request_id: "b".into(),
                vid: "v3".into(),
                series_id: "s1".into(),
                vid_index: 3,
                quality: "auto".into(),
                ready: false,
            },
            PrefetchRequest {
                request_id: "c".into(),
                vid: "v4".into(),
                series_id: "s1".into(),
                vid_index: 4,
                quality: "1080p".into(),
                ready: false,
            },
            PrefetchRequest {
                request_id: "d".into(),
                vid: "v3".into(),
                series_id: "s2".into(),
                vid_index: 3,
                quality: "auto".into(),
                ready: false,
            },
            PrefetchRequest {
                request_id: "e".into(),
                vid: "v5".into(),
                series_id: "s1".into(),
                vid_index: 5,
                quality: "auto".into(),
                ready: false,
            },
        ];
        let released = PrefetchTracker::prune_requests(&mut requests, "s1", 3, "auto", Some("b"));
        let mut released_ids: Vec<_> = released.iter().map(|r| r.request_id.as_str()).collect();
        released_ids.sort();
        assert_eq!(released_ids, vec!["a", "b", "c", "d"]);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].request_id, "e");
    }

    #[test]
    fn timeupdate_seek_and_display_helpers() {
        assert!(should_prefetch_on_timeupdate(
            true, false, true, true, true, false
        ));
        assert!(!should_prefetch_on_timeupdate(
            false, false, true, true, true, false
        ));
        assert!(!should_prefetch_on_timeupdate(
            true, true, true, true, true, false
        ));
        assert!(!should_prefetch_on_timeupdate(
            true, false, false, true, true, false
        ));
        assert!(!should_prefetch_on_timeupdate(
            true, false, true, false, true, false
        ));
        assert!(!should_prefetch_on_timeupdate(
            true, false, true, true, false, false
        ));
        assert!(!should_prefetch_on_timeupdate(
            true, false, true, true, true, true
        ));
        assert!(video_timeupdate_prefetch_should_skip(
            true, true, true, true
        ));
        assert!(should_persist_on_seek(10.0, 9.5, false));
        assert!(!should_persist_on_seek(10.0, 9.6, false));
        assert!(!should_persist_on_seek(-1.0, 0.0, false));
        assert!(!should_persist_on_seek(10.0, 0.0, true));
        assert_eq!(next_picture(Some("fit")), "cover");
        assert_eq!(next_picture(Some("width")), "fit");
        assert!(seek_end(99.0, 100.0));
        assert!(!seek_end(94.9, 100.0));
        let skip = SeriesSkipSettings {
            intro: 10.0,
            outro: 10.0,
        };
        assert_eq!(series_skip_intro_seek(2.0, 100.0, skip), 10.0);
        assert!(should_skip_outro(skip, 95.0, 100.0));
        let media = json!({"seriesId": "s1", "vidIndex": 1, "skip": {"outro": 10}});
        assert!(should_trigger_outro(&media, 95.0, 100.0, None));
        assert!(!should_trigger_outro(&media, 95.0, 100.0, Some("s1:1")));
        let (_modes, normalize) = player_display_helpers();
        assert_eq!(normalize(Some("ambient")), "ambient");
        assert_eq!(normalize(Some("bad")), "fit");
    }
}
