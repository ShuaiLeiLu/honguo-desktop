//! Player state machine: episodes, transport, picture modes, skip intro/outro,
//! danmaku/comments, cast, screenshot, enhancement and PiP-like window states.

use crate::media::{Frame, MediaEngine, MediaInfo};
use crate::util::{jarr, jbool, ji64, jstr, jstr_at, now_ms};
use hg_media::player_helpers::{episode_groups, EpisodeGroup, EpisodeGrouping, GroupEpisodeRef};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub enum PlaybackStatus {
    Idle,
    Loading,
    Ready,
    Buffering,
    Error(String),
}

/// Result of aligning the playback clock to a decoded video frame timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockSyncAction {
    /// Within the jitter deadband; position is left untouched.
    InSync,
    /// Moderate drift absorbed by a smooth bias correction; do not restart audio.
    SoftCorrect,
    /// Large drift requiring a hard seek/resync (audio restart justified).
    HardResync,
}

/// Compare two media URLs the same way `Player.jsx` `sameMediaUrl` does.
/// Empty sides are treated as matching so unset media never blocks playback,
/// and parsed URLs are compared by their normalized `href`.
pub fn same_media_url(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() || a == b {
        return true;
    }
    match (url::Url::parse(a), url::Url::parse(b)) {
        (Ok(ua), Ok(ub)) => ua.as_str() == ub.as_str(),
        _ => false,
    }
}

impl PlaybackStatus {
    pub fn label(&self) -> String {
        match self {
            Self::Idle => "等待播放".into(),
            Self::Loading => "正在加载…".into(),
            Self::Ready => "就绪".into(),
            Self::Buffering => "缓冲中…".into(),
            Self::Error(e) => format!("播放失败：{e}"),
        }
    }
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Episode {
    pub vid: String,
    pub vid_index: i64,
    pub title: String,
    pub locked: bool,
    pub downloaded: bool,
    pub local_path: Option<String>,
    pub online_url: Option<String>,
    pub online_headers: Vec<(String, String)>,
    pub online_decryption_key: Option<String>,
    pub duration: f32,
}

fn parse_online_headers(value: Option<&Value>) -> Vec<(String, String)> {
    let Some(value) = value else {
        return Vec::new();
    };
    let mut out = Vec::new();
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                if let Some(text) = v.as_str() {
                    if !k.trim().is_empty() && !text.is_empty() {
                        out.push((k.clone(), text.to_string()));
                    }
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                if let (Some(name), Some(text)) = (
                    item.get("name").and_then(Value::as_str),
                    item.get("value").and_then(Value::as_str),
                ) {
                    out.push((name.to_string(), text.to_string()));
                } else if let Some(pair) = item.as_array() {
                    if pair.len() >= 2 {
                        if let (Some(name), Some(text)) = (pair[0].as_str(), pair[1].as_str()) {
                            out.push((name.to_string(), text.to_string()));
                        }
                    }
                }
            }
        }
        _ => {}
    }
    out
}

fn parse_online_key(episode: &Value) -> Option<String> {
    [
        "online_decryption_key",
        "contentKey",
        "decryptionKey",
        "key",
    ]
    .iter()
    .find_map(|key| jstr_at(episode, key))
    .filter(|key| !key.is_empty())
}

impl Episode {
    pub fn label(&self) -> String {
        if !self.title.trim().is_empty() {
            format!("第 {} 集 · {}", self.vid_index, self.title)
        } else {
            format!("第 {} 集", self.vid_index)
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DanmakuItem {
    pub id: String,
    pub content: String,
    pub time: f32,
    pub color: String,
    pub mode: String,
    pub likes: i64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CommentItem {
    pub id: String,
    pub author: String,
    pub author_id: String,
    pub content: String,
    pub likes: i64,
    pub rating: f64,
    pub mine: bool,
    pub time: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DanmakuSettings {
    pub enabled: bool,
    pub source: String,
    pub opacity: f32,
    pub font_size: f32,
    pub speed: f32,
    pub area: String,
    pub density: String,
    pub motion_mode: String,
    pub sensitive_filter: bool,
    pub blocked_words: String,
}

impl Default for DanmakuSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            source: "official".into(),
            opacity: 85.0,
            font_size: 22.0,
            speed: 1.0,
            area: "half".into(),
            density: "normal".into(),
            motion_mode: "scroll".into(),
            sensitive_filter: true,
            blocked_words: String::new(),
        }
    }
}

impl DanmakuSettings {
    pub fn area_fraction(&self) -> f32 {
        match self.area.as_str() {
            "quarter" => 0.25,
            "full" => 1.0,
            _ => 0.5,
        }
    }
    pub fn density_limit(&self) -> usize {
        match self.density.as_str() {
            "sparse" => 8,
            "dense" => 60,
            _ => 24,
        }
    }
    pub fn blocked_list(&self) -> Vec<String> {
        self.blocked_words
            .split(['\n', ',', '，'])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    }
    pub fn allows(&self, content: &str) -> bool {
        let lower = content.to_lowercase();
        if self.sensitive_filter {
            const SENSITIVE: [&str; 8] = [
                "法轮",
                "台独",
                "藏独",
                "傻逼",
                "操你",
                "去死",
                "垃圾人",
                "滚蛋",
            ];
            if SENSITIVE.iter().any(|w| lower.contains(w)) {
                return false;
            }
        }
        !self
            .blocked_list()
            .iter()
            .any(|word| lower.contains(&word.to_lowercase()))
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CastDevice {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConfirmDialog {
    pub title: String,
    pub message: String,
    pub ok_text: String,
    pub danger: bool,
    pub action: ConfirmAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmAction {
    None,
    Merge,
    DeleteSelected,
    ClearLibrary,
    DeleteFiles,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GroupMovieClipInfo {
    pub index: i64,
    pub vid: String,
    pub start: f32,
    pub duration: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CleanupReport {
    pub sid: String,
    pub label: String,
    pub note: String,
    pub failed: bool,
}

/// Map an absolute position inside a joined group movie to the local offset of
/// the active clip, clamped to that clip's duration.
pub fn clip_local_position(media_position: f32, clip: &GroupMovieClipInfo) -> f32 {
    (media_position - clip.start).clamp(0.0, clip.duration.max(0.0))
}

/// Timed danmaku are stored relative to the original episode, so subtract the
/// active clip's start offset and never go negative.
pub fn clip_danmaku_position(media_position: f32, clip_offset: f32) -> f32 {
    (media_position - clip_offset).max(0.0)
}

#[derive(Debug, Clone)]
pub struct PlayerState {
    pub series_id: String,
    pub series_title: String,
    pub cover: String,
    pub description: String,
    pub episodes: Vec<Episode>,
    pub current_index: i64,
    pub target_vid_index: i64,
    pub status: PlaybackStatus,
    pub paused: bool,
    pub position: f32,
    pub duration: f32,
    pub rate: f32,
    pub volume: f32,
    pub muted: bool,
    pub quality: String,
    pub compat_mode: bool,
    pub auto_next: bool,
    pub cache_next: bool,
    pub auto_delete: bool,
    pub picture_mode: String,
    pub skip_intro: f64,
    pub skip_outro: f64,
    pub intro_seek_applied: bool,
    pub outro_triggered: bool,
    pub danmaku: DanmakuSettings,
    pub danmaku_items: Vec<DanmakuItem>,
    pub comment_items: Vec<CommentItem>,
    pub danmaku_loaded: bool,
    pub comments_loaded: bool,
    pub danmaku_draft: String,
    pub comment_draft: String,
    pub danmaku_sending: bool,
    pub cast_open: bool,
    pub cast_devices: Vec<CastDevice>,
    pub cast_target: Option<String>,
    pub cast_busy: bool,
    pub screenshot_path: String,
    pub floating: bool,
    pub native_pip: bool,
    pub window_fill: bool,
    pub fullscreen: bool,
    pub lights_off_available: bool,
    pub lights_dimmed: bool,
    pub controls_hidden: bool,
    pub enhancement_mode: String,
    pub enhancement_strength: f32,
    pub enhancement_available: bool,
    pub anime4k_suspended: bool,
    pub enhancement_status: String,
    pub decoder_mode: String,
    pub hold_speed_active: bool,
    pub selection_panel: Option<String>,
    pub rate_menu_open: bool,
    pub more_menu_open: bool,
    pub danmaku_panel_open: bool,
    pub merge_dialog_open: bool,
    pub merge_busy: bool,
    pub merge_error: String,
    pub merge_delete_sources: bool,
    pub confirm: Option<ConfirmDialog>,
    pub picker_open: bool,
    pub picker_query: String,
    pub series_list: Vec<Value>,
    pub storage_info: Value,
    pub cache_info: Value,
    pub local_path: Option<String>,
    pub online_url: Option<String>,
    pub online_headers: Vec<(String, String)>,
    pub online_decryption_key: Option<String>,
    pub media_info: MediaInfo,
    pub frame: Option<Frame>,
    pub last_frame_at: f32,
    pub last_frame_time_ms: i64,
    pub notice: String,
    pub toast: String,
    pub toast_at_ms: i64,
    pub error: String,
    pub series_locked: bool,
    pub next_season_prompt: Option<Value>,
    pub last_saved_position: f32,
    pub last_saved_at_ms: i64,
    pub seasons: Vec<Value>,
    pub current_season_id: String,
    pub resume_pending: bool,
    pub drag_position: Option<f32>,
    pub auto_advancing: bool,
    /// True while media preparation (progressive download / remux) is running.
    pub preparing: bool,
    /// Non-blocking preparation progress in 0.0..=1.0.
    pub buffering_progress: f32,
    /// Optional human-readable buffering stage from the prepare handle.
    pub buffering_label: String,
    /// Last measured video/audio clock drift in seconds.
    pub clock_drift: f32,
    /// Timestamp of the most recent clock calibration.
    pub last_clock_sync_ms: i64,
    /// Grouping size for the current series; 0 disables grouping.
    pub group_size: usize,
    /// User draft for the grouping size input (defaults to "10").
    pub group_draft: String,
    pub group_movie_id: Option<String>,
    pub group_movie_url: Option<String>,
    pub group_movie_clips: Vec<GroupMovieClipInfo>,
    pub group_movie_notice: String,
    pub watched_in_group: HashMap<i64, String>,
    pub cleanup_report: Option<CleanupReport>,
    /// Movie id left behind by a series switch, released once by the page.
    pub pending_release_movie_id: Option<String>,
    /// Set when playback reaches the end of a group; consumed by the page.
    pub group_end_pending: Option<usize>,
    /// Identity (`series_id:current_index`) of the last natural episode end
    /// handled by the player, matching `completionHandledRef` in `Player.jsx`.
    pub completion_handled_key: String,
    /// Whether the merge dialog should also merge local danmaku sidecars.
    pub merge_danmaku: bool,
}

impl Default for PlayerState {
    fn default() -> Self {
        Self {
            series_id: String::new(),
            series_title: String::new(),
            cover: String::new(),
            description: String::new(),
            episodes: Vec::new(),
            current_index: 1,
            target_vid_index: 1,
            status: PlaybackStatus::Idle,
            paused: true,
            position: 0.0,
            duration: 0.0,
            rate: 1.0,
            volume: 0.5,
            muted: false,
            quality: "auto".into(),
            compat_mode: true,
            auto_next: true,
            cache_next: true,
            auto_delete: false,
            picture_mode: "fit".into(),
            skip_intro: 0.0,
            skip_outro: 0.0,
            intro_seek_applied: false,
            outro_triggered: false,
            danmaku: DanmakuSettings::default(),
            danmaku_items: Vec::new(),
            comment_items: Vec::new(),
            danmaku_loaded: false,
            comments_loaded: false,
            danmaku_draft: String::new(),
            comment_draft: String::new(),
            danmaku_sending: false,
            cast_open: false,
            cast_devices: Vec::new(),
            cast_target: None,
            cast_busy: false,
            screenshot_path: String::new(),
            floating: false,
            native_pip: false,
            window_fill: false,
            fullscreen: false,
            lights_off_available: false,
            lights_dimmed: false,
            controls_hidden: false,
            enhancement_mode: "original".into(),
            enhancement_strength: 50.0,
            enhancement_available: true,
            anime4k_suspended: false,
            enhancement_status: String::new(),
            decoder_mode: "auto".into(),
            hold_speed_active: false,
            selection_panel: None,
            rate_menu_open: false,
            more_menu_open: false,
            danmaku_panel_open: false,
            merge_dialog_open: false,
            merge_busy: false,
            merge_error: String::new(),
            merge_delete_sources: false,
            confirm: None,
            picker_open: false,
            picker_query: String::new(),
            series_list: Vec::new(),
            storage_info: json!({}),
            cache_info: json!({"count": 0, "bytes": 0}),
            local_path: None,
            online_url: None,
            online_headers: Vec::new(),
            online_decryption_key: None,
            media_info: MediaInfo::default(),
            frame: None,
            last_frame_at: -1.0,
            last_frame_time_ms: 0,
            notice: String::new(),
            toast: String::new(),
            toast_at_ms: 0,
            error: String::new(),
            series_locked: false,
            next_season_prompt: None,
            last_saved_position: 0.0,
            last_saved_at_ms: 0,
            seasons: Vec::new(),
            current_season_id: String::new(),
            resume_pending: false,
            drag_position: None,
            auto_advancing: false,
            preparing: false,
            buffering_progress: 0.0,
            buffering_label: String::new(),
            clock_drift: 0.0,
            last_clock_sync_ms: 0,
            group_size: 0,
            group_draft: "10".into(),
            group_movie_id: None,
            group_movie_url: None,
            group_movie_clips: Vec::new(),
            group_movie_notice: String::new(),
            watched_in_group: HashMap::new(),
            cleanup_report: None,
            pending_release_movie_id: None,
            group_end_pending: None,
            completion_handled_key: String::new(),
            merge_danmaku: false,
        }
    }
}

pub fn picture_mode_label(mode: &str) -> &'static str {
    match mode {
        "cover" => "铺满画面",
        "stretch" => "拉伸铺满",
        "ambient" => "氛围铺满",
        "width" => "保持宽度",
        _ => "适应窗口",
    }
}

pub fn picture_mode_hint(mode: &str) -> &'static str {
    match mode {
        "cover" => "等比放大铺满播放器，消除黑边，边缘可能少量裁剪。按剧单独记忆。",
        "stretch" => "不裁切，直接拉满整个播放区域，适合微黑边横屏剧。按剧单独记忆。",
        "ambient" => "主画面完整清晰，周围用实时模糊同源画面铺满，适合大窗看竖屏剧。按剧单独记忆。",
        "width" => "按宽度显示，上下可能裁剪。按剧单独记忆。",
        _ => "完整显示，随窗口缩放。按剧单独记忆。",
    }
}

pub const ONLINE_QUALITIES: [&str; 6] = ["auto", "1080p", "720p", "540p", "360p", "compat"];

impl PlayerState {
    /// Drift below this threshold is treated as harmless jitter.
    pub const CLOCK_SOFT_TOLERANCE: f32 = 0.15;
    /// Drift at or above this threshold requires a hard resync/audio restart.
    pub const AUDIO_RESYNC_THRESHOLD: f32 = 1.25;

    pub fn new() -> Self {
        Self::default()
    }

    /// Status text that includes non-blocking preparation/buffering progress.
    pub fn prepare_status_label(&self) -> String {
        let progress_pct = (self.buffering_progress.clamp(0.0, 1.0) * 100.0).round() as i32;
        match &self.status {
            PlaybackStatus::Idle => "等待播放".into(),
            PlaybackStatus::Ready => "就绪".into(),
            PlaybackStatus::Error(err) => format!("播放失败：{err}"),
            PlaybackStatus::Loading => {
                let has_progress = self.preparing
                    || !self.buffering_label.is_empty()
                    || self.buffering_progress > 0.0;
                if !has_progress {
                    return "正在加载…".into();
                }
                let base = if self.buffering_label.is_empty() {
                    "正在缓冲".to_string()
                } else {
                    self.buffering_label.clone()
                };
                if progress_pct > 0 && progress_pct < 100 {
                    format!("{base} {progress_pct}%")
                } else {
                    base
                }
            }
            PlaybackStatus::Buffering => {
                let base = if self.buffering_label.is_empty() {
                    "缓冲中…".to_string()
                } else {
                    self.buffering_label.clone()
                };
                if progress_pct > 0 && progress_pct < 100 {
                    format!("{base} {progress_pct}%")
                } else {
                    base
                }
            }
        }
    }

    /// Enter non-blocking media preparation state.
    pub fn begin_prepare(&mut self) {
        self.preparing = true;
        self.buffering_progress = 0.0;
        self.buffering_label = "正在准备媒体".into();
        self.status = PlaybackStatus::Loading;
        self.error.clear();
    }

    /// Update non-blocking preparation/buffering progress from a prepare handle.
    pub fn update_prepare_progress(&mut self, progress: f32, label: &str) {
        if progress.is_finite() {
            self.buffering_progress = progress.clamp(0.0, 1.0);
        }
        self.buffering_label = label.to_string();
        self.preparing = true;
        if matches!(
            self.status,
            PlaybackStatus::Loading | PlaybackStatus::Buffering
        ) {
            self.status = PlaybackStatus::Buffering;
        }
    }

    /// Mark preparation complete; transitions Loading/Buffering to Ready.
    pub fn finish_prepare(&mut self) {
        self.preparing = false;
        self.buffering_progress = 1.0;
        self.buffering_label.clear();
        if matches!(
            self.status,
            PlaybackStatus::Loading | PlaybackStatus::Buffering
        ) {
            self.status = PlaybackStatus::Ready;
            self.error.clear();
        }
    }

    /// Record a preparation failure.
    pub fn fail_prepare(&mut self, error: &str) {
        self.preparing = false;
        self.buffering_progress = 0.0;
        self.buffering_label.clear();
        self.status = PlaybackStatus::Error(error.to_string());
        self.error = error.to_string();
    }

    /// Smoothly align playback position to a decoded frame timestamp. Small
    /// jitter is ignored, moderate drift is blended in without restarting
    /// audio, and only large drift requests a hard resync.
    pub fn apply_frame_clock(&mut self, frame_time: f32) -> ClockSyncAction {
        if !frame_time.is_finite() {
            return ClockSyncAction::InSync;
        }
        let target = if self.duration > 0.0 {
            frame_time.clamp(0.0, self.duration)
        } else {
            frame_time.max(0.0)
        };
        let drift = target - self.position;
        self.clock_drift = drift;
        self.last_clock_sync_ms = now_ms();
        let abs = drift.abs();
        if abs <= Self::CLOCK_SOFT_TOLERANCE {
            return ClockSyncAction::InSync;
        }
        if abs >= Self::AUDIO_RESYNC_THRESHOLD {
            self.position = target;
            return ClockSyncAction::HardResync;
        }
        self.position += drift * 0.25;
        if self.duration > 0.0 {
            self.position = self.position.clamp(0.0, self.duration);
        }
        ClockSyncAction::SoftCorrect
    }

    /// Returns true only when the frame clock differs enough to require a hard
    /// seek/audio restart.
    pub fn sync_position_from_stream(&mut self, frame_time: f32) -> bool {
        matches!(
            self.apply_frame_clock(frame_time),
            ClockSyncAction::HardResync
        )
    }

    /// Hysteresis helper for audio restart decisions.
    pub fn should_restart_audio_for_drift(&self, drift_secs: f32) -> bool {
        drift_secs.is_finite() && drift_secs.abs() >= Self::AUDIO_RESYNC_THRESHOLD
    }

    pub fn load_series(
        &mut self,
        detail: &Value,
        vid_index: i64,
        resume: bool,
        local_paths: &std::collections::HashMap<i64, String>,
    ) {
        let next_sid = jstr(detail, "series_id");
        if !self.series_id.is_empty() && self.series_id != next_sid {
            if let Some(id) = self.group_movie_id.take() {
                self.pending_release_movie_id = Some(id);
            }
            self.group_movie_url = None;
            self.group_movie_clips.clear();
            self.group_movie_notice.clear();
            self.group_size = 0;
            self.group_draft = "10".into();
            self.watched_in_group.clear();
            self.cleanup_report = None;
            self.group_end_pending = None;
        }
        self.series_id = next_sid;
        self.series_title = jstr(detail, "series_title");
        self.cover = jstr(detail, "cover");
        self.description = jstr(detail, "description");
        if self.description.is_empty() {
            self.description = jstr(detail, "intro");
        }
        let mut episodes: Vec<Episode> = jarr(detail, "episodes")
            .into_iter()
            .map(|e| {
                let idx = ji64(&e, "vid_index", 0);
                Episode {
                    vid: jstr(&e, "vid"),
                    vid_index: idx,
                    title: jstr(&e, "title"),
                    locked: jbool(&e, "locked", false),
                    downloaded: jbool(&e, "downloaded", false) || jbool(&e, "completed", false),
                    local_path: jstr_at(&e, "local_path")
                        .or_else(|| local_paths.get(&idx).cloned()),
                    online_url: jstr_at(&e, "online_url").or_else(|| jstr_at(&e, "url")),
                    online_headers: parse_online_headers(
                        e.get("online_headers").or_else(|| e.get("headers")),
                    ),
                    online_decryption_key: parse_online_key(&e),
                    duration: crate::util::jf64(&e, "duration", 0.0) as f32,
                }
            })
            .collect();
        if episodes.is_empty() {
            let total = ji64(detail, "total", ji64(detail, "episode_count", 0)).max(0);
            for idx in 1..=total {
                episodes.push(Episode {
                    vid: format!("{}-{}", self.series_id, idx),
                    vid_index: idx,
                    title: String::new(),
                    locked: false,
                    downloaded: local_paths.contains_key(&idx),
                    local_path: local_paths.get(&idx).cloned(),
                    online_url: None,
                    online_headers: Vec::new(),
                    online_decryption_key: None,
                    duration: 0.0,
                });
            }
        }
        self.episodes = episodes;
        let resume_idx = ji64(detail, "resume_index", 0);
        let mut want = if resume && resume_idx > 0 {
            resume_idx
        } else {
            vid_index
        };
        if want <= 0 {
            want = self
                .episodes
                .iter()
                .find(|ep| !ep.locked)
                .map(|ep| ep.vid_index)
                .unwrap_or(1);
        }
        self.current_index = want;
        self.target_vid_index = want;
        self.current_season_id = self.series_id.clone();
        self.completion_handled_key.clear();
        self.position = if resume {
            crate::util::jf64(detail, "resume_time", 0.0) as f32
        } else {
            0.0
        };
        self.intro_seek_applied = false;
        self.outro_triggered = false;
        self.danmaku_items.clear();
        self.comment_items.clear();
        self.danmaku_loaded = false;
        self.comments_loaded = false;
        self.error.clear();
        self.status = PlaybackStatus::Idle;
        self.refresh_media_source();
    }

    pub fn episode(&self) -> Option<&Episode> {
        self.episodes
            .iter()
            .find(|ep| ep.vid_index == self.current_index)
    }

    pub fn episode_index(&self) -> Option<usize> {
        self.episodes
            .iter()
            .position(|ep| ep.vid_index == self.current_index)
    }

    pub fn refresh_media_source(&mut self) {
        let Some(ep) = self.episode().cloned() else {
            self.local_path = None;
            self.online_url = None;
            self.online_headers.clear();
            self.online_decryption_key = None;
            self.status = PlaybackStatus::Idle;
            self.duration = 0.0;
            return;
        };
        self.local_path = ep.local_path.clone();
        self.online_url = ep.online_url.clone();
        self.online_headers = ep.online_headers.clone();
        self.online_decryption_key = ep.online_decryption_key.clone();
        if self
            .group_movie_url
            .as_deref()
            .map(|u| !u.is_empty())
            .unwrap_or(false)
            && self
                .group_movie_clips
                .iter()
                .any(|c| c.index == self.current_index)
        {
            self.duration = self.group_movie_total_duration();
            self.media_info = MediaInfo::default();
            self.status = PlaybackStatus::Loading;
            self.error.clear();
            self.preparing = false;
            self.buffering_progress = 0.0;
            self.buffering_label.clear();
            return;
        }
        if let Some(path) = self.local_path.clone() {
            self.load_local_media(&path);
        } else if self.online_url.is_some() {
            self.duration = if ep.duration > 0.0 { ep.duration } else { 0.0 };
            self.media_info = MediaInfo::default();
            self.status = PlaybackStatus::Loading;
            self.error.clear();
        } else {
            self.status = PlaybackStatus::Idle;
            self.duration = 0.0;
        }
    }

    /// Attach a resolved online play result to the current episode and make
    /// it the active media source.
    pub fn apply_online_play(&mut self, result: &Value) -> bool {
        let url = jstr(result, "url");
        if url.is_empty() {
            return false;
        }
        let mut headers = parse_online_headers(
            result
                .get("headers")
                .or_else(|| result.get("online_headers")),
        );
        let has_header = |headers: &[(String, String)], name: &str| {
            headers
                .iter()
                .any(|(key, _)| key.eq_ignore_ascii_case(name))
        };
        if !has_header(&headers, "User-Agent") {
            if let Some(ua) = jstr_at(result, "userAgent").filter(|ua| !ua.is_empty()) {
                headers.push(("User-Agent".to_string(), ua));
            }
        }
        if !has_header(&headers, "Referer") {
            if let Some(referer) = jstr_at(result, "referer").filter(|value| !value.is_empty()) {
                headers.push(("Referer".to_string(), referer));
            }
        }
        let key = parse_online_key(result);
        if let Some(ep) = self
            .episodes
            .iter_mut()
            .find(|ep| ep.vid_index == self.current_index)
        {
            ep.online_url = Some(url);
            ep.online_headers = headers.clone();
            ep.online_decryption_key = key.clone();
        }
        self.online_url = self.episode().and_then(|ep| ep.online_url.clone());
        self.online_headers = headers;
        self.online_decryption_key = key;
        self.media_info = MediaInfo::default();
        self.status = PlaybackStatus::Loading;
        self.error.clear();
        self.preparing = false;
        self.buffering_progress = 0.0;
        self.buffering_label.clear();
        self.last_frame_at = -1.0;
        true
    }

    pub fn current_media_path(&self) -> Option<String> {
        if self
            .group_movie_url
            .as_deref()
            .map(|url| !url.is_empty())
            .unwrap_or(false)
            && self
                .group_movie_clips
                .iter()
                .any(|c| c.index == self.current_index)
        {
            return self.group_movie_url.clone();
        }
        self.local_path.clone().or_else(|| self.online_url.clone())
    }

    pub fn load_local_media(&mut self, path: &str) {
        self.local_path = Some(path.to_string());
        self.status = PlaybackStatus::Loading;
        self.error.clear();
    }

    pub fn apply_probe_result(
        &mut self,
        engine: &mut dyn MediaEngine,
        path: &str,
    ) -> Result<MediaInfo, String> {
        engine.set_network_context(&self.online_headers, self.online_decryption_key.as_deref());
        match engine.probe(path) {
            Ok(info) => {
                self.media_info = info.clone();
                if info.duration > 0.0 {
                    self.duration = info.duration;
                    if let Some(ep) = self
                        .episodes
                        .iter_mut()
                        .find(|e| e.vid_index == self.current_index)
                    {
                        ep.duration = info.duration;
                    }
                }
                self.preparing = false;
                self.buffering_progress = 1.0;
                self.buffering_label.clear();
                self.status = PlaybackStatus::Ready;
                self.error.clear();
                if !self.group_movie_active() {
                    self.apply_intro_skip();
                }
                self.last_frame_at = -1.0;
                Ok(info)
            }
            Err(err) => {
                self.preparing = false;
                self.buffering_progress = 0.0;
                self.buffering_label.clear();
                self.status = PlaybackStatus::Error(err.clone());
                self.error = err.clone();
                Err(err)
            }
        }
    }

    pub fn apply_intro_skip(&mut self) {
        if self.group_movie_active() {
            return;
        }
        if !self.intro_seek_applied && self.skip_intro > 0.0 {
            let intro = self.skip_intro as f32;
            if self.duration > 0.0 && intro < self.duration - 1.0 && self.position < intro {
                self.position = intro;
            }
            self.intro_seek_applied = true;
        }
    }

    pub fn toggle_play(&mut self) {
        if self.episode().is_none() {
            return;
        }
        if let PlaybackStatus::Error(_) = self.status {
            self.status = if self.local_path.is_some() || self.online_url.is_some() {
                PlaybackStatus::Loading
            } else {
                PlaybackStatus::Idle
            };
        }
        self.paused = !self.paused;
        if !self.paused && !self.is_ended() {
            self.reset_completion_handled();
        }
        self.toast = if self.paused {
            "已暂停".into()
        } else {
            format!("正在播放 · {}×", self.rate)
        };
        self.toast_at_ms = now_ms();
    }

    /// Start/resume playback. Matches `onPlay` resetting the completion guard
    /// when the media is not currently ended.
    pub fn play(&mut self) {
        if !self.is_ended() {
            self.reset_completion_handled();
        }
        if self.episode().is_none() {
            return;
        }
        if let PlaybackStatus::Error(_) = self.status {
            self.status = if self.local_path.is_some() || self.online_url.is_some() {
                PlaybackStatus::Loading
            } else {
                PlaybackStatus::Idle
            };
        }
        self.paused = false;
        self.toast = format!("正在播放 · {}×", self.rate);
        self.toast_at_ms = now_ms();
    }

    pub fn is_ended(&self) -> bool {
        self.duration > 0.0 && self.position >= self.duration - 0.5
    }

    /// Current natural-completion identity, mirroring `endedIdentity` in
    /// `Player.jsx` (`${activeSeriesId}:${currentIndex}`).
    pub fn ended_identity(&self) -> String {
        format!("{}:{}", self.series_id, self.current_index)
    }

    /// Mark the current episode completion as handled.
    pub fn mark_current_completion_handled(&mut self) -> bool {
        let key = self.ended_identity();
        self.mark_completion_handled(key)
    }

    /// Mark a natural completion as handled. Returns `true` only for the first
    /// caller with this key, matching `completionHandledRef` de-duplication.
    pub fn mark_completion_handled(&mut self, key: String) -> bool {
        if self.completion_handled_key == key {
            return false;
        }
        self.completion_handled_key = key;
        true
    }

    pub fn reset_completion_handled(&mut self) {
        self.completion_handled_key.clear();
    }

    pub fn seek(&mut self, seconds: f32) {
        let max = if self.duration > 0.0 {
            self.duration
        } else {
            seconds.max(0.0)
        };
        self.position = seconds.clamp(0.0, max);
        self.outro_triggered = false;
        self.last_frame_at = -1.0;
        if !self.is_ended() {
            self.reset_completion_handled();
        }
    }

    pub fn seek_relative(&mut self, delta: f32) {
        self.seek(self.position + delta);
    }

    pub fn set_rate(&mut self, rate: f32) {
        self.rate = rate.clamp(0.25, 4.0);
    }

    pub fn step_rate(&mut self, faster: bool, step: f64) {
        let step = step.clamp(0.25, 1.0) as f32;
        let next = if faster {
            self.rate + step
        } else {
            self.rate - step
        };
        self.set_rate(next);
    }

    pub fn set_quality(&mut self, quality: &str) {
        let normalized = crate::models::normalize_online_quality(Some(quality));
        self.quality = normalized.to_string();
        self.last_frame_at = -1.0;
    }

    pub fn quality_label(&self, compact: bool) -> String {
        if self.media_info.width > 0 && self.media_info.height > 0 && self.quality == "auto" {
            return format!("{}P", self.media_info.width.min(self.media_info.height));
        }
        crate::models::online_quality_label(
            &self.quality,
            false,
            compact,
            !self.series_id.contains(':'),
        )
    }

    pub fn cycle_picture_mode(&mut self) {
        self.picture_mode =
            hg_core::preferences::next_picture_mode(Some(&self.picture_mode)).to_string();
    }

    pub fn set_picture_mode(&mut self, mode: &str) {
        self.picture_mode = hg_core::preferences::normalize_picture_mode(Some(mode)).to_string();
    }

    pub fn set_skip_settings(&mut self, intro: f64, outro: f64) {
        self.skip_intro = intro.clamp(0.0, 600.0);
        self.skip_outro = outro.clamp(0.0, 600.0);
        self.intro_seek_applied = false;
        self.outro_triggered = false;
        if self.status.is_ready() {
            self.apply_intro_skip();
        }
    }

    pub fn next_episode_index(&self) -> Option<i64> {
        let idx = self.episode_index()?;
        self.episodes
            .iter()
            .skip(idx + 1)
            .find(|ep| !ep.locked)
            .map(|ep| ep.vid_index)
    }

    pub fn prev_episode_index(&self) -> Option<i64> {
        let idx = self.episode_index()?;
        self.episodes
            .iter()
            .take(idx)
            .rev()
            .find(|ep| !ep.locked)
            .map(|ep| ep.vid_index)
    }

    /// Next episode that should play automatically after the current one.
    /// Mirrors `nextForPlayback` in `Player.jsx`: immersive playback ignores
    /// the autoplay toggle, while regular playback also honours `auto_next`
    /// and automatic advancement inside the active episode group.
    pub fn next_episode_for_playback(&self, immersive: bool) -> Option<i64> {
        let next = self.next_episode_index()?;
        let within_group = self
            .active_group()
            .map(|group| group.playable.iter().any(|ep| ep.vid_index == next))
            .unwrap_or(false);
        if immersive || self.auto_next || within_group {
            Some(next)
        } else {
            None
        }
    }

    /// Original episode references used for multi-episode grouping.
    pub fn group_refs(&self) -> Vec<GroupEpisodeRef> {
        self.episodes
            .iter()
            .map(|ep| GroupEpisodeRef {
                vid_index: ep.vid_index,
                vid: ep.vid.clone(),
                locked: ep.locked,
            })
            .collect()
    }

    /// Active grouping for the current episode, or `None` when grouping is off.
    pub fn grouping(&self) -> Option<EpisodeGrouping> {
        episode_groups(&self.group_refs(), self.group_size, self.current_index)
    }

    pub fn active_group(&self) -> Option<EpisodeGroup> {
        let grouping = self.grouping()?;
        grouping.groups.get(grouping.active_index).cloned()
    }

    pub fn grouping_next_index(&self) -> Option<i64> {
        self.grouping()?.next.map(|ep| ep.vid_index)
    }

    pub fn grouping_prev_index(&self) -> Option<i64> {
        self.grouping()?.previous.map(|ep| ep.vid_index)
    }

    pub fn next_in_group_index(&self) -> Option<i64> {
        let group = self.active_group()?;
        if let Some(pos) = group
            .playable
            .iter()
            .position(|ep| ep.vid_index == self.current_index)
        {
            return group.playable.get(pos + 1).map(|ep| ep.vid_index);
        }
        group
            .playable
            .iter()
            .find(|ep| ep.vid_index > self.current_index)
            .map(|ep| ep.vid_index)
    }

    pub fn active_group_clip(&self) -> Option<&GroupMovieClipInfo> {
        self.group_movie_clips
            .iter()
            .find(|clip| clip.index == self.current_index)
    }

    pub fn group_movie_active(&self) -> bool {
        self.group_movie_url
            .as_deref()
            .map(|url| !url.is_empty())
            .unwrap_or(false)
            && self.active_group_clip().is_some()
    }

    pub fn group_movie_total_duration(&self) -> f32 {
        self.group_movie_clips
            .iter()
            .map(|clip| clip.duration.max(0.0))
            .sum()
    }

    pub fn clip_offset(&self) -> f32 {
        self.active_group_clip()
            .map(|clip| clip.start)
            .unwrap_or(0.0)
    }

    pub fn displayed_position(&self) -> f32 {
        self.active_group_clip()
            .map(|clip| clip_local_position(self.position, clip))
            .unwrap_or(self.position)
    }

    pub fn displayed_duration(&self) -> f32 {
        self.active_group_clip()
            .map(|clip| clip.duration.max(0.0))
            .unwrap_or(self.duration)
    }

    /// Playback position to persist for the current original episode.
    pub fn persisted_position(&self) -> f32 {
        self.active_group_clip()
            .map(|clip| clip_local_position(self.position, clip))
            .unwrap_or(self.position)
    }

    /// Timed danmaku lookup position relative to the current original episode.
    pub fn danmaku_position(&self) -> f32 {
        clip_danmaku_position(self.position, self.clip_offset())
    }

    /// Current equal-segment group seek value in `0..=playable.len()`.
    pub fn group_seek_value(&self) -> Option<f32> {
        let group = self.active_group()?;
        let items = &group.playable;
        if items.is_empty() {
            return None;
        }
        let index = items
            .iter()
            .position(|ep| ep.vid_index == self.current_index)
            .unwrap_or(0) as f32;
        let duration = self.displayed_duration();
        let progress = if duration > 0.0 {
            (self.displayed_position() / duration).clamp(0.0, 1.0)
        } else {
            0.0
        };
        Some(index + progress)
    }

    pub fn group_seek_label(&self, raw_value: f32) -> String {
        let Some(group) = self.active_group() else {
            return String::new();
        };
        let items = &group.playable;
        if items.is_empty() {
            return String::new();
        }
        let value = raw_value.clamp(0.0, items.len() as f32);
        let index = (value.floor() as usize).min(items.len() - 1);
        let pct = ((value - index as f32) * 100.0).round().clamp(0.0, 100.0) as i64;
        format!(
            "第 {} 大集 · 原第 {} 集 · {}%",
            group.number, items[index].vid_index, pct
        )
    }

    pub fn resolve_group_seek_value(&self, raw_value: f32) -> Option<(GroupEpisodeRef, f32)> {
        let group = self.active_group()?;
        let items = &group.playable;
        if items.is_empty() {
            return None;
        }
        let count = items.len() as f32;
        let value = raw_value.clamp(0.0, count);
        let index = (value.floor() as usize).min(items.len() - 1);
        let part = (value - index as f32).clamp(0.0, 1.0);
        Some((items[index].clone(), part))
    }

    pub fn resolve_group_seek_fraction(&self, fraction: f32) -> Option<(GroupEpisodeRef, f32)> {
        let group = self.active_group()?;
        let count = group.playable.len() as f32;
        self.resolve_group_seek_value(fraction.clamp(0.0, 1.0) * count)
    }

    /// Seek within the active clip's displayed timeline, preserving the clip
    /// offset when a continuous group movie is playing.
    pub fn seek_displayed(&mut self, seconds: f32) {
        if let Some(clip) = self.active_group_clip().cloned() {
            let local = seconds.clamp(0.0, clip.duration.max(0.0));
            self.seek(clip.start + local);
        } else {
            self.seek(seconds);
        }
    }

    pub fn apply_group_movie(&mut self, id: &str, url: &str, clips: Vec<GroupMovieClipInfo>) {
        let old_index = self.current_index;
        let local = if self.group_movie_clips.is_empty() {
            self.position
        } else {
            self.displayed_position()
        };
        self.group_movie_id = Some(id.to_string());
        self.group_movie_url = Some(url.to_string());
        self.group_movie_clips = clips;
        self.group_movie_notice = "连续音画已就绪".into();
        if let Some(clip) = self
            .group_movie_clips
            .iter()
            .find(|clip| clip.index == old_index)
            .cloned()
        {
            self.position = clip.start + local.clamp(0.0, clip.duration.max(0.0));
        } else if let Some(first) = self.group_movie_clips.first() {
            self.position = first.start;
        }
        self.duration = self.group_movie_total_duration();
        self.status = PlaybackStatus::Loading;
        self.error.clear();
        self.preparing = false;
        self.buffering_progress = 0.0;
        self.buffering_label.clear();
        self.intro_seek_applied = true;
        self.outro_triggered = false;
        self.last_frame_at = -1.0;
    }

    /// Clear continuous-movie state, returning its id and the displayed
    /// position (relative to the current clip) for a clean episode fallback.
    pub fn release_group_movie_state(&mut self) -> (Option<String>, f32) {
        let local = self.displayed_position();
        let id = self.group_movie_id.take();
        self.group_movie_url = None;
        self.group_movie_clips.clear();
        self.group_movie_notice.clear();
        self.position = local;
        (id, local)
    }

    pub fn record_watched_in_group(&mut self, vid_index: i64, vid: &str) {
        if vid_index > 0 && !vid.is_empty() {
            self.watched_in_group.insert(vid_index, vid.to_string());
        }
    }

    /// Follow the playing clip inside a continuous group movie. Returns the
    /// old and new episode indexes when the active chapter changes.
    pub fn sync_group_movie_chapter(&mut self, natural: bool) -> Option<(i64, i64)> {
        if self.group_movie_clips.is_empty() {
            return None;
        }
        let clip = self
            .group_movie_clips
            .iter()
            .rev()
            .find(|clip| self.position + 0.00001 >= clip.start)
            .or_else(|| self.group_movie_clips.first())?
            .clone();
        if clip.index == self.current_index {
            return None;
        }
        let old = self.current_index;
        let old_vid = self
            .episodes
            .iter()
            .find(|ep| ep.vid_index == old)
            .map(|ep| ep.vid.clone())
            .or_else(|| {
                self.group_movie_clips
                    .iter()
                    .find(|clip| clip.index == old)
                    .map(|clip| clip.vid.clone())
            })
            .unwrap_or_default();
        self.current_index = clip.index;
        self.target_vid_index = clip.index;
        self.intro_seek_applied = true;
        self.outro_triggered = false;
        self.completion_handled_key.clear();
        if natural {
            self.record_watched_in_group(old, &old_vid);
        }
        Some((old, clip.index))
    }

    fn advance_after_episode_end(&mut self, skipped_outro: bool) -> bool {
        let next_in_group = self.next_in_group_index();
        if next_in_group.is_some() || self.active_group().is_some() {
            if let Some(next) = next_in_group {
                self.auto_advancing = true;
                self.change_episode(next);
                self.auto_advancing = false;
                self.toast = if skipped_outro {
                    "已跳过片尾，自动连播下一集".into()
                } else {
                    "自动连播下一集".into()
                };
                self.toast_at_ms = now_ms();
                return true;
            }
            let old_vid = self.episode().map(|ep| ep.vid.clone()).unwrap_or_default();
            self.record_watched_in_group(self.current_index, &old_vid);
            if let Some(group) = self.active_group() {
                self.group_end_pending = Some(group.number);
            }
            if self.auto_next {
                if let Some(next_group) = self.grouping_next_index() {
                    self.auto_advancing = true;
                    self.change_episode(next_group);
                    self.auto_advancing = false;
                    self.toast = if skipped_outro {
                        "已跳过片尾，自动连播下一集".into()
                    } else {
                        "自动连播下一集".into()
                    };
                    self.toast_at_ms = now_ms();
                    return true;
                }
            }
            return false;
        }
        if let Some(next) = self.next_episode_for_playback(false) {
            self.auto_advancing = true;
            self.change_episode(next);
            self.auto_advancing = false;
            self.toast = if skipped_outro {
                "已跳过片尾，自动连播下一集".into()
            } else {
                "自动连播下一集".into()
            };
            self.toast_at_ms = now_ms();
            return true;
        }
        false
    }

    pub fn change_episode(&mut self, vid_index: i64) -> bool {
        let Some(ep) = self.episodes.iter().find(|e| e.vid_index == vid_index) else {
            return false;
        };
        if ep.locked {
            self.toast = "来源未开放本集".into();
            self.toast_at_ms = now_ms();
            return false;
        }
        let movie_start = self
            .group_movie_clips
            .iter()
            .find(|clip| clip.index == vid_index)
            .map(|clip| clip.start);
        self.current_index = vid_index;
        self.position = movie_start.unwrap_or(0.0);
        self.paused = false;
        self.intro_seek_applied = false;
        self.outro_triggered = false;
        self.completion_handled_key.clear();
        self.last_frame_at = -1.0;
        self.danmaku_items.clear();
        self.comment_items.clear();
        self.danmaku_loaded = false;
        self.comments_loaded = false;
        self.refresh_media_source();
        true
    }

    pub fn next_episode(&mut self) -> bool {
        match self.next_episode_index() {
            Some(idx) => self.change_episode(idx),
            None => false,
        }
    }

    pub fn prev_episode(&mut self) -> bool {
        match self.prev_episode_index() {
            Some(idx) => self.change_episode(idx),
            None => false,
        }
    }

    /// Advance playback; returns true when the UI should request another frame.
    pub fn tick(&mut self, dt: f32) -> bool {
        if self.paused || !self.status.is_ready() {
            return false;
        }
        let delta = dt.max(0.0) * self.rate;
        self.position += delta;
        if self.duration > 0.0 {
            let outro = self.skip_outro as f32;
            let reaches_outro = outro > 0.0 && self.position >= (self.duration - outro).max(0.0);
            if reaches_outro && !self.outro_triggered {
                self.outro_triggered = true;
                let within_group = self.next_in_group_index().is_some();
                if (self.auto_next || within_group)
                    && self.mark_current_completion_handled()
                    && self.advance_after_episode_end(true)
                {
                    return true;
                }
                if self.active_group().is_some() && !within_group {
                    let old_vid = self.episode().map(|ep| ep.vid.clone()).unwrap_or_default();
                    self.record_watched_in_group(self.current_index, &old_vid);
                    if let Some(group) = self.active_group() {
                        self.group_end_pending = Some(group.number);
                    }
                    self.position = self.duration;
                    self.paused = true;
                    return false;
                }
            }
            if self.position >= self.duration {
                if self.mark_current_completion_handled() && self.advance_after_episode_end(false) {
                    return true;
                }
                self.position = self.duration;
                self.paused = true;
            }
        }
        true
    }

    pub fn needs_frame(&self) -> bool {
        self.status.is_ready()
            && self.current_media_path().is_some()
            && !self.paused
            && (self.frame.is_none() || (self.position - self.last_frame_at).abs() >= 0.4)
    }

    pub fn extract_current_frame(&mut self, engine: &mut dyn MediaEngine) -> Result<bool, String> {
        let Some(path) = self.current_media_path() else {
            return Ok(false);
        };
        if !self.needs_frame() {
            return Ok(false);
        }
        engine.set_network_context(&self.online_headers, self.online_decryption_key.as_deref());
        let frame = engine.extract_frame(&path, self.position, 480)?;
        self.frame = Some(frame);
        self.last_frame_at = self.position;
        self.last_frame_time_ms = now_ms();
        Ok(true)
    }

    pub fn update_danmaku_from_backend(&mut self, result: &Value) {
        self.danmaku_items = jarr(result, "items")
            .into_iter()
            .map(|item| DanmakuItem {
                id: crate::util::value_id(item.get("id").unwrap_or(&Value::Null)),
                content: jstr(&item, "content"),
                time: crate::util::jf64(&item, "time", 0.0) as f32,
                color: jstr(&item, "color"),
                mode: jstr(&item, "mode"),
                likes: ji64(&item, "likes", 0),
            })
            .filter(|item| !item.content.is_empty() && self.danmaku.allows(&item.content))
            .collect();
        self.danmaku_loaded = true;
        if self.danmaku_items.is_empty() {
            // Fall back to comment items for the "comments" source when timeline data is absent.
            self.comment_to_danmaku();
        }
    }

    pub fn comment_to_danmaku(&mut self) {
        if self.danmaku.source != "comments" && !self.danmaku_items.is_empty() {
            return;
        }
        if self.danmaku_items.is_empty() {
            let base = self.comment_items.clone();
            let mut items = Vec::new();
            for (idx, comment) in base.iter().enumerate() {
                if !self.danmaku.allows(&comment.content) {
                    continue;
                }
                items.push(DanmakuItem {
                    id: comment.id.clone(),
                    content: comment.content.clone(),
                    time: idx as f32 * 3.0,
                    color: "#ffffff".into(),
                    mode: "scroll".into(),
                    likes: comment.likes,
                });
            }
            self.danmaku_items = items;
        }
    }

    pub fn update_comments_from_backend(&mut self, result: &Value) {
        let mut items: Vec<CommentItem> = Vec::new();
        for key in ["reviews", "episode_reviews"] {
            let section = result.get(key).cloned().unwrap_or(Value::Null);
            for row in jarr(&section, "items") {
                items.push(CommentItem {
                    id: jstr_at(&row, "comment_id")
                        .or_else(|| jstr_at(&row, "id"))
                        .unwrap_or_default(),
                    author: jstr(&row, "author"),
                    author_id: jstr_at(&row, "author_id")
                        .or_else(|| jstr_at(&row, "userId"))
                        .unwrap_or_default(),
                    content: jstr(&row, "content"),
                    likes: ji64(&row, "likes", 0),
                    rating: crate::util::jf64(&row, "rating", 0.0),
                    mine: jbool(&row, "mine", false),
                    time: ji64(&row, "created_at", 0),
                });
            }
        }
        self.comment_items = items;
        self.comments_loaded = true;
        if self.danmaku.source == "comments" {
            self.danmaku_items.clear();
            self.comment_to_danmaku();
        }
    }

    pub fn set_danmaku_source(&mut self, source: &str) {
        self.danmaku.source = crate::models::normalize_danmaku_source(Some(source)).to_string();
        if self.danmaku.source == "comments" {
            self.danmaku_items.clear();
            self.comment_to_danmaku();
        }
    }

    pub fn add_local_danmaku(&mut self, content: &str) -> bool {
        let text = content.trim();
        if text.is_empty() {
            return false;
        }
        if !self.danmaku.allows(text) {
            self.toast = "弹幕已被屏蔽词过滤".into();
            self.toast_at_ms = now_ms();
            return false;
        }
        let time = self.danmaku_position();
        self.danmaku_items.push(DanmakuItem {
            id: format!("local-{}", now_ms()),
            content: text.chars().take(200).collect(),
            time,
            color: "#ffffff".into(),
            mode: "scroll".into(),
            likes: 0,
        });
        self.danmaku_draft.clear();
        true
    }

    pub fn add_local_comment(&mut self, content: &str) -> bool {
        let text = content.trim();
        if text.is_empty() {
            return false;
        }
        self.comment_items.insert(
            0,
            CommentItem {
                id: format!("local-{}", now_ms()),
                author: "我".into(),
                author_id: "local".into(),
                content: text.chars().take(500).collect(),
                likes: 0,
                rating: 0.0,
                mine: true,
                time: now_ms(),
            },
        );
        self.comment_draft.clear();
        true
    }

    pub fn active_danmaku(&self) -> Vec<&DanmakuItem> {
        if !self.danmaku.enabled {
            return Vec::new();
        }
        let window = if self.danmaku.motion_mode == "static" {
            6.0
        } else {
            4.5 / self.danmaku.speed.max(0.5)
        };
        let position = self.danmaku_position();
        self.danmaku_items
            .iter()
            .filter(|item| item.time <= position + 0.5 && position - item.time <= window)
            .take(self.danmaku.density_limit())
            .collect()
    }

    pub fn toggle_cast(&mut self) {
        self.cast_open = !self.cast_open;
    }

    pub fn set_cast_target(&mut self, id: Option<String>) {
        self.cast_target = id;
    }

    pub fn set_cast_devices(&mut self, devices: Vec<CastDevice>) {
        self.cast_devices = devices;
    }

    pub fn cast_to(&mut self, device_id: &str) -> bool {
        if let Some(device) = self.cast_devices.iter().find(|d| d.id == device_id) {
            self.cast_target = Some(device.name.clone());
            self.toast = format!("正在投屏到 {}", device.name);
            self.toast_at_ms = now_ms();
            true
        } else {
            false
        }
    }

    pub fn cast_control(&mut self, action: &str) {
        match action {
            "Play" => {
                self.paused = false;
                self.toast = "已发送播放指令".into();
            }
            "Pause" => {
                self.paused = true;
                self.toast = "已发送暂停指令".into();
            }
            "Stop" => {
                self.paused = true;
                self.cast_target = None;
                self.toast = "已停止投屏".into();
            }
            _ => {}
        }
        self.toast_at_ms = now_ms();
    }

    pub fn take_screenshot(
        &mut self,
        engine: &mut dyn MediaEngine,
        base_dir: &Path,
    ) -> Result<String, String> {
        let Some(path) = self.current_media_path() else {
            let msg = "当前未加载视频，无法截图".to_string();
            self.error = msg.clone();
            return Err(msg);
        };
        let dir = base_dir.join("红果短剧截图");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let safe_title: String = crate::util::truncate_chars(
            &self
                .series_title
                .chars()
                .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
                .collect::<String>(),
            60,
        )
        .replace(' ', "_");
        let filename = format!(
            "{}-第{}集-{}.png",
            if safe_title.is_empty() {
                "红果短剧".to_string()
            } else {
                safe_title
            },
            self.current_index,
            now_ms()
        );
        let destination = dir.join(&filename);
        engine.set_network_context(&self.online_headers, self.online_decryption_key.as_deref());
        engine.save_screenshot(&path, self.position, &destination)?;
        self.screenshot_path = destination.display().to_string();
        self.toast = format!("已保存截图：{}", destination.display());
        self.toast_at_ms = now_ms();
        Ok(self.screenshot_path.clone())
    }

    pub fn set_enhancement(&mut self, mode: &str) {
        match mode {
            "sharpen" => self.enhancement_mode = "sharpen".into(),
            "anime4k" if !self.anime4k_suspended => self.enhancement_mode = "anime4k".into(),
            _ => self.enhancement_mode = "original".into(),
        }
    }

    pub fn enhancement_label(&self) -> &'static str {
        match self.enhancement_mode.as_str() {
            "sharpen" => "锐化",
            "anime4k" => "Anime4K 2×",
            _ => "原画",
        }
    }

    pub fn toggle_floating(&mut self) {
        self.floating = !self.floating;
        if self.floating {
            self.native_pip = self.decoder_mode == "native";
            self.toast = format!("已进入画中画小窗 · {}", self.series_title);
        } else {
            self.native_pip = false;
            self.toast = "已返回主窗口".into();
        }
        self.toast_at_ms = now_ms();
    }

    pub fn set_window_fill(&mut self, enabled: bool) {
        self.window_fill = enabled;
    }

    pub fn toggle_fullscreen(&mut self) {
        self.fullscreen = !self.fullscreen;
    }

    pub fn toggle_lights(&mut self) {
        if self.lights_off_available {
            self.lights_dimmed = !self.lights_dimmed;
        }
    }

    pub fn toggle_danmaku(&mut self) {
        self.danmaku.enabled = !self.danmaku.enabled;
    }

    pub fn reset_danmaku_settings(&mut self) {
        let enabled = self.danmaku.enabled;
        self.danmaku = DanmakuSettings::default();
        self.danmaku.enabled = enabled;
    }

    pub fn open_merge_dialog(&mut self) {
        self.merge_dialog_open = true;
        self.merge_error.clear();
    }

    pub fn close_merge_dialog(&mut self) {
        self.merge_dialog_open = false;
    }

    pub fn open_picker(&mut self, series_list: Vec<Value>) {
        self.picker_open = true;
        self.picker_query.clear();
        self.series_list = series_list;
    }

    pub fn filtered_series_list(&self) -> Vec<Value> {
        let needle = self.picker_query.trim().to_lowercase();
        self.series_list
            .iter()
            .filter(|s| {
                needle.is_empty() || jstr(s, "series_title").to_lowercase().contains(&needle)
            })
            .cloned()
            .collect()
    }

    pub fn downloaded_count(&self) -> usize {
        self.episodes
            .iter()
            .filter(|e| e.downloaded || e.local_path.is_some())
            .count()
    }

    pub fn playable_count(&self) -> usize {
        self.episodes.iter().filter(|e| !e.locked).count()
    }

    pub fn progress_ratio(&self) -> f32 {
        if self.duration > 0.0 {
            (self.position / self.duration).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    pub fn video_size(&self) -> String {
        if self.media_info.width > 0 {
            format!(
                "当前画面 {}P（{} × {}）",
                self.media_info.width.min(self.media_info.height),
                self.media_info.width,
                self.media_info.height
            )
        } else {
            "当前画面 等待视频信息".into()
        }
    }

    pub fn series_json(&self) -> Value {
        json!({
            "series_id": self.series_id,
            "series_title": self.series_title,
            "cover": self.cover,
            "description": self.description,
            "total": self.episodes.len(),
            "episodes": self.episodes.iter().map(|e| json!({
                "vid": e.vid, "vid_index": e.vid_index, "title": e.title,
                "locked": e.locked, "downloaded": e.downloaded,
                "local_path": e.local_path, "online_url": e.online_url,
                "duration": e.duration
            })).collect::<Vec<_>>(),
        })
    }

    pub fn episode_target(&self) -> i64 {
        self.current_index
    }

    pub fn is_playing(&self) -> bool {
        !self.paused && self.status.is_ready()
    }

    pub fn local_file_available(&self) -> bool {
        self.local_path
            .as_ref()
            .map(|p| Path::new(p).exists())
            .unwrap_or(false)
    }
}

pub fn ffmpeg_media_path_from_env() -> Option<String> {
    std::env::var("HG_GUI_LOCAL_VIDEO")
        .ok()
        .filter(|p| !p.trim().is_empty())
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .map(|p| p.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::MockEngine;
    use serde_json::json;

    fn detail() -> Value {
        json!({
            "series_id": "7000000000000000001",
            "series_title": "测试短剧",
            "total": 3,
            "episodes": [
                {"vid": "v1", "vid_index": 1, "title": "开局"},
                {"vid": "v2", "vid_index": 2, "locked": true, "title": "锁定"},
                {"vid": "v3", "vid_index": 3, "title": "重逢"}
            ]
        })
    }

    #[test]
    fn loads_series_and_skips_locked_episode() {
        let mut state = PlayerState::new();
        let paths = std::collections::HashMap::from([(1, "/tmp/ep1.mp4".to_string())]);
        state.load_series(&detail(), 1, false, &paths);
        assert_eq!(state.series_title, "测试短剧");
        assert_eq!(state.episodes.len(), 3);
        assert_eq!(state.local_path.as_deref(), Some("/tmp/ep1.mp4"));
        assert_eq!(state.next_episode_index(), Some(3));
        assert!(!state.change_episode(2));
        assert!(state.change_episode(3));
        assert_eq!(state.current_index, 3);
    }

    #[test]
    fn tick_advances_with_rate_and_triggers_skip_and_autonext() {
        let mut state = PlayerState::new();
        state.load_series(&detail(), 1, false, &std::collections::HashMap::new());
        state.episodes[0].online_url = Some("https://example.com/1.mp4".into());
        state.duration = 100.0;
        state.status = PlaybackStatus::Ready;
        state.paused = false;
        state.rate = 2.0;
        state.set_skip_settings(10.0, 5.0);
        assert_eq!(state.position, 10.0, "intro skip applied at start");
        state.paused = true;
        state.apply_intro_skip();
        state.paused = false;
        state.tick(1.0);
        assert!((state.position - 12.0).abs() < 0.01);
        state.position = 94.0;
        state.tick(1.0); // 96 >= 95 -> auto-next (skips locked ep2 to ep3)
        assert_eq!(state.current_index, 3);
        assert!(!state.outro_triggered || state.current_index == 3);
    }

    #[test]
    fn picture_quality_danmaku_cast_and_enhancement() {
        let mut state = PlayerState::new();
        state.set_picture_mode("fit");
        state.cycle_picture_mode();
        assert_eq!(state.picture_mode, "cover");
        state.set_quality("1080p");
        assert_eq!(state.quality, "1080p");
        state.quality = "auto".into();
        assert_eq!(state.quality_label(false), "自动（1080P优先）");
        state.danmaku.blocked_words = "剧透".into();
        state.add_local_danmaku("这是剧透内容");
        assert!(state.danmaku_items.is_empty());
        assert!(state.add_local_danmaku("好看"));
        assert_eq!(state.danmaku_items.len(), 1);
        state.comment_items.push(CommentItem {
            id: "c1".into(),
            content: "评论弹幕".into(),
            ..Default::default()
        });
        state.set_danmaku_source("comments");
        assert_eq!(state.danmaku.source, "comments");
        assert!(state.danmaku_items.iter().any(|d| d.content == "评论弹幕"));
        state.toggle_cast();
        state.set_cast_devices(vec![CastDevice {
            id: "living-room".into(),
            name: "客厅电视".into(),
        }]);
        assert!(state.cast_to("living-room"));
        assert_eq!(state.cast_target.as_deref(), Some("客厅电视"));
        state.cast_control("Stop");
        assert!(state.cast_target.is_none());
        state.set_enhancement("sharpen");
        assert_eq!(state.enhancement_label(), "锐化");
        state.set_enhancement("anime4k");
        assert_eq!(state.enhancement_label(), "Anime4K 2×");
        state.toggle_floating();
        assert!(state.floating);
        state.toggle_floating();
        assert!(!state.floating);
        state.lights_off_available = true;
        state.toggle_lights();
        assert!(state.lights_dimmed);
    }

    #[test]
    fn screenshot_uses_media_engine_adapter() {
        let mut state = PlayerState::new();
        state.load_series(&detail(), 1, false, &std::collections::HashMap::new());
        state.local_path = Some("/tmp/ep1.mp4".into());
        state.series_title = "测试短剧".into();
        let dir = std::env::temp_dir().join(format!("hg-gui-player-test-{}", std::process::id()));
        let mut engine = MockEngine::default();
        let saved = state.take_screenshot(&mut engine, &dir).unwrap();
        assert!(saved.ends_with(".png"));
        assert!(Path::new(&saved).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mock_frame_extraction_is_throttled() {
        let mut state = PlayerState::new();
        state.load_series(&detail(), 1, false, &std::collections::HashMap::new());
        state.status = PlaybackStatus::Ready;
        state.local_path = Some("mock.mp4".into());
        state.paused = false;
        state.position = 1.0;
        let mut engine = MockEngine::default();
        assert!(state.extract_current_frame(&mut engine).unwrap());
        assert_eq!(engine.frames_extracted, 1);
        assert!(!state.extract_current_frame(&mut engine).unwrap());
        state.position = 2.0;
        assert!(state.extract_current_frame(&mut engine).unwrap());
        assert_eq!(engine.frames_extracted, 2);
    }

    #[test]
    fn online_play_attaches_url_headers_key_and_probes_through_engine() {
        let mut state = PlayerState::new();
        state.load_series(&detail(), 1, false, &std::collections::HashMap::new());
        let attached = state.apply_online_play(&json!({
            "url": "https://qznovelvod.com/ep1.mp4",
            "userAgent": "com.phoenix.read/74332",
            "contentKey": "0123456789abcdef0123456789abcdef",
        }));
        assert!(attached);
        assert_eq!(
            state.current_media_path().as_deref(),
            Some("https://qznovelvod.com/ep1.mp4")
        );
        assert_eq!(
            state.online_headers,
            vec![(
                "User-Agent".to_string(),
                "com.phoenix.read/74332".to_string()
            )]
        );
        assert_eq!(
            state.online_decryption_key.as_deref(),
            Some("0123456789abcdef0123456789abcdef")
        );
        let mut engine = MockEngine::default();
        state
            .apply_probe_result(&mut engine, "https://qznovelvod.com/ep1.mp4")
            .unwrap();
        assert!(state.status.is_ready());
        state.paused = false;
        state.position = 1.0;
        assert!(state.extract_current_frame(&mut engine).unwrap());
        assert_eq!(engine.frames_extracted, 1);
    }

    #[test]
    fn prepare_status_label_tracks_non_blocking_progress() {
        let mut state = PlayerState::new();
        assert_eq!(state.prepare_status_label(), "等待播放");
        state.status = PlaybackStatus::Loading;
        assert_eq!(state.prepare_status_label(), "正在加载…");
        state.begin_prepare();
        assert!(state.preparing);
        assert_eq!(state.status, PlaybackStatus::Loading);
        state.update_prepare_progress(0.42, "正在缓冲");
        assert_eq!(state.status, PlaybackStatus::Buffering);
        assert_eq!(state.prepare_status_label(), "正在缓冲 42%");
        state.finish_prepare();
        assert!(!state.preparing);
        assert_eq!(state.status, PlaybackStatus::Ready);
        assert_eq!(state.prepare_status_label(), "就绪");
        state.fail_prepare("网络中断");
        assert_eq!(state.status, PlaybackStatus::Error("网络中断".into()));
        assert_eq!(state.prepare_status_label(), "播放失败：网络中断");
        assert_eq!(state.error, "网络中断");
    }

    #[test]
    fn episode_grouping_seek_and_clip_offsets_are_consistent() {
        let mut state = PlayerState::new();
        state.series_id = "7000000000000000001".into();
        state.series_title = "分组测试".into();
        state.episodes = (1..=10)
            .map(|index| Episode {
                vid: format!("v{index}"),
                vid_index: index,
                title: String::new(),
                ..Default::default()
            })
            .collect();
        state.group_size = 3;
        state.group_draft = "3".into();
        state.current_index = 2;
        state.target_vid_index = 2;
        state.duration = 60.0;
        state.position = 30.0;
        state.status = PlaybackStatus::Ready;
        state.paused = true;

        let grouping = state.grouping().expect("grouping should be active");
        assert_eq!(grouping.groups.len(), 4);
        let active = &grouping.groups[grouping.active_index];
        assert_eq!(active.number, 1);
        assert_eq!(active.range, "1–3");
        let value = state.group_seek_value().unwrap();
        assert!((value - 1.5).abs() < 0.001);
        assert_eq!(state.group_seek_label(value), "第 1 大集 · 原第 2 集 · 50%");
        let (target, part) = state.resolve_group_seek_value(1.5).unwrap();
        assert_eq!(target.vid_index, 2);
        assert!((part - 0.5).abs() < 0.001);
        let (target, part) = state.resolve_group_seek_fraction(0.5).unwrap();
        assert_eq!(target.vid_index, 2);
        assert!((part - 0.5).abs() < 0.001);
        let (target, part) = state.resolve_group_seek_value(2.0).unwrap();
        assert_eq!(target.vid_index, 3);
        assert!(part.abs() < 0.001);
        assert_eq!(state.next_in_group_index(), Some(3));
        assert_eq!(state.grouping_next_index(), Some(4));

        let clips = vec![
            GroupMovieClipInfo {
                index: 1,
                vid: "v1".into(),
                start: 0.0,
                duration: 60.0,
            },
            GroupMovieClipInfo {
                index: 2,
                vid: "v2".into(),
                start: 60.0,
                duration: 60.0,
            },
            GroupMovieClipInfo {
                index: 3,
                vid: "v3".into(),
                start: 120.0,
                duration: 60.0,
            },
        ];
        state.apply_group_movie("g1", "/tmp/group.mp4", clips);
        assert!(state.group_movie_active());
        assert_eq!(state.clip_offset(), 60.0);
        state.position = 90.0;
        assert!((state.displayed_position() - 30.0).abs() < 0.001);
        assert!((state.persisted_position() - 30.0).abs() < 0.001);
        assert!((state.danmaku_position() - 30.0).abs() < 0.001);
        assert!((clip_local_position(75.0, &state.group_movie_clips[1]) - 15.0).abs() < 0.001);
        assert_eq!(clip_local_position(10.0, &state.group_movie_clips[1]), 0.0);
        assert_eq!(clip_danmaku_position(90.0, 60.0), 30.0);
        assert_eq!(clip_danmaku_position(50.0, 60.0), 0.0);

        state.position = 125.0;
        let changed = state.sync_group_movie_chapter(true).unwrap();
        assert_eq!(changed, (2, 3));
        assert_eq!(state.current_index, 3);
        assert_eq!(
            state.watched_in_group.get(&2).map(String::as_str),
            Some("v2")
        );

        state.position = 155.0;
        let (id, local) = state.release_group_movie_state();
        assert_eq!(id.as_deref(), Some("g1"));
        assert!((local - 35.0).abs() < 0.001);
        assert!(!state.group_movie_active());
        assert!((state.position - 35.0).abs() < 0.001);
    }

    #[test]
    fn grouped_playback_advances_within_group_and_tracks_group_end() {
        let mut state = PlayerState::new();
        state.episodes = (1..=6)
            .map(|index| Episode {
                vid: format!("v{index}"),
                vid_index: index,
                ..Default::default()
            })
            .collect();
        state.group_size = 3;
        state.duration = 10.0;
        state.status = PlaybackStatus::Ready;
        state.paused = false;
        state.auto_next = false;
        state.current_index = 1;
        state.position = 9.9;
        assert!(state.tick(0.2));
        assert_eq!(
            state.current_index, 2,
            "within-group end advances even with auto_next off"
        );
        assert!(state.group_end_pending.is_none());

        state.current_index = 3;
        state.position = 9.9;
        state.duration = 10.0;
        state.paused = false;
        state.status = PlaybackStatus::Ready;
        state.tick(0.2);
        assert_eq!(state.current_index, 3);
        assert_eq!(state.group_end_pending, Some(1));
        assert!(state.paused);
        assert_eq!(
            state.watched_in_group.get(&3).map(String::as_str),
            Some("v3")
        );
    }

    #[test]
    fn clock_calibration_smooths_small_drift_without_audio_restart() {
        let mut state = PlayerState::new();
        state.duration = 100.0;
        state.status = PlaybackStatus::Ready;
        state.paused = false;
        state.position = 10.0;

        // Tiny jitter within deadband: no adjustment, no restart.
        assert_eq!(state.apply_frame_clock(10.05), ClockSyncAction::InSync);
        assert!((state.position - 10.0).abs() < 1e-6);
        assert!(!state.should_restart_audio_for_drift(state.clock_drift));

        // Moderate drift: smooth blend, still no restart.
        assert_eq!(state.apply_frame_clock(10.5), ClockSyncAction::SoftCorrect);
        assert!(state.position > 10.0 && state.position < 10.5);
        assert!(!state.should_restart_audio_for_drift(state.clock_drift));
        assert!(!state.sync_position_from_stream(10.6));

        // Large drift: hard resync and restart justified.
        assert!(state.sync_position_from_stream(20.0));
        assert!((state.position - 20.0).abs() < 1e-6);
        assert!(state.should_restart_audio_for_drift(state.clock_drift));
        assert!(state.last_clock_sync_ms > 0);
    }

    #[test]
    fn same_media_url_matches_player_js_semantics() {
        assert!(same_media_url("", ""));
        assert!(same_media_url("", "https://example.com/a.mp4"));
        assert!(same_media_url("https://example.com/a.mp4", ""));
        assert!(same_media_url(
            "https://example.com/a.mp4",
            "https://example.com/a.mp4"
        ));
        assert!(same_media_url(
            "https://example.com",
            "https://example.com/"
        ));
        assert!(same_media_url(
            "HTTPS://EXAMPLE.COM/video.mp4",
            "https://example.com/video.mp4"
        ));
        assert!(!same_media_url(
            "https://example.com/a.mp4",
            "https://example.com/b.mp4"
        ));
        assert!(!same_media_url("https://example.com/a.mp4", "not a url"));
        assert!(!same_media_url("not a url", "also not a url"));
    }

    #[test]
    fn completion_handled_key_dedupes_and_resets_on_seek_or_play() {
        let mut state = PlayerState::new();
        state.load_series(&detail(), 1, false, &std::collections::HashMap::new());
        state.duration = 100.0;
        state.position = 100.0;
        state.status = PlaybackStatus::Ready;
        let key = state.ended_identity();
        assert_eq!(key, "7000000000000000001:1");
        assert!(state.mark_completion_handled(key.clone()));
        assert!(!state.mark_completion_handled(key.clone()));

        state.seek(10.0);
        assert!(state.completion_handled_key.is_empty());
        assert!(state.mark_completion_handled(key.clone()));

        state.seek(20.0);
        assert!(state.mark_completion_handled(key.clone()));
        state.play();
        assert!(
            state.completion_handled_key.is_empty(),
            "resume-play before the end clears the completion guard"
        );
        assert!(!state.paused);

        state.position = 100.0;
        assert!(state.mark_completion_handled(key.clone()));
        state.play();
        assert_eq!(
            state.completion_handled_key, key,
            "play at the ended position keeps de-duplication intact"
        );
    }

    #[test]
    fn tick_dedupes_natural_end_and_next_episode_for_playback_respects_modes() {
        let mut state = PlayerState::new();
        state.load_series(&detail(), 1, false, &std::collections::HashMap::new());
        state.episodes[0].online_url = Some("https://example.com/1.mp4".into());
        state.duration = 10.0;
        state.status = PlaybackStatus::Ready;
        state.paused = false;
        state.auto_next = false;
        state.position = 9.9;
        assert!(state.tick(1.0));
        let key = format!("{}:1", state.series_id);
        assert_eq!(state.completion_handled_key, key);
        assert!(state.paused);
        assert_eq!(state.current_index, 1);

        state.paused = false;
        state.position = 9.9;
        state.tick(1.0);
        assert_eq!(state.current_index, 1);
        assert_eq!(state.completion_handled_key, key);

        assert_eq!(state.next_episode_for_playback(false), None);
        assert_eq!(state.next_episode_for_playback(true), Some(3));
        state.auto_next = true;
        assert_eq!(state.next_episode_for_playback(false), Some(3));

        let mut grouped = PlayerState::new();
        grouped.episodes = (1..=4)
            .map(|index| Episode {
                vid: format!("v{index}"),
                vid_index: index,
                ..Default::default()
            })
            .collect();
        grouped.current_index = 1;
        grouped.group_size = 2;
        grouped.auto_next = false;
        assert_eq!(
            grouped.next_episode_for_playback(false),
            Some(2),
            "grouped playable episodes advance even when auto_next is off"
        );
    }
}
