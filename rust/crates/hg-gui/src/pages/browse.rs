//! Browse (发现短剧), DramaFeed (热播推荐) and ImmersiveFeed (沉浸刷剧) pages.

use crate::app::{Cmd, HgGuiApp, Page};
use crate::media::Frame;
use crate::models::{
    filter_hidden_items, parse_episode_range, pick_random_drama, random_feed_index,
    select_feed_batch, step_feed_index, wheel_feed_action, DOWNLOAD_QUALITY_OPTIONS,
    IMMERSIVE_TABS,
};
use crate::pages::translate;
use crate::pages::{
    badge, caption, card_frame, chip, danger_button, muted, poster_card, primary_button,
    section_title, text_field,
};
use crate::theme::Palette;
use crate::util::{format_date_ms, jarr, jbool, ji64, jstr, jstr_list, now_ms, truncate_chars};
use serde_json::{json, Value};
use std::time::Instant;

fn format_immersive_count(value: i64) -> String {
    if value < 0 {
        return String::new();
    }
    if crate::pages::current_language() == "en" {
        if value >= 1_000_000_000 {
            return format!("{:.1}B", value as f64 / 1_000_000_000.0);
        }
        if value >= 1_000_000 {
            return format!("{:.1}M", value as f64 / 1_000_000.0);
        }
        if value >= 1_000 {
            return format!("{:.1}K", value as f64 / 1_000.0);
        }
        return value.to_string();
    }
    if value >= 100_000_000 {
        let scaled = value as f64 / 100_000_000.0;
        let text = if value >= 1_000_000_000 {
            format!("{scaled:.0}")
        } else {
            format!("{scaled:.1}").trim_end_matches(".0").to_string()
        };
        return translate(&format!("{text}亿"));
    }
    if value >= 10_000 {
        let scaled = value as f64 / 10_000.0;
        let text = if value >= 100_000 {
            format!("{scaled:.0}")
        } else {
            format!("{scaled:.1}").trim_end_matches(".0").to_string()
        };
        return translate(&format!("{text}万"));
    }
    let digits = value.to_string();
    let mut out = String::new();
    for (index, ch) in digits.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn format_immersive_number(value: f64) -> String {
    format!("{value}")
}

#[derive(Debug, Clone)]
pub struct BrowseState {
    pub loaded: bool,
    pub categories: Vec<Value>,
    pub source: String,
    pub channel: String,
    pub category: String,
    pub genre: String,
    pub page: i64,
    pub completion: String,
    pub sort: String,
    pub result: Value,
    pub detail_open: bool,
    pub detail: Value,
    pub detail_series_title: String,
    pub detail_total: i64,
    pub selected_episodes: Vec<i64>,
    pub range_input: String,
    pub quality: String,
    pub export: Value,
    pub range_error: String,
    pub detail_notice: String,
    pub detail_favorited: bool,
    pub loading: bool,
    pub rating: f64,
    pub short_intro: String,
}

impl Default for BrowseState {
    fn default() -> Self {
        Self {
            loaded: false,
            categories: Vec::new(),
            source: "hongguo".into(),
            channel: "app".into(),
            category: "real-drama".into(),
            genre: String::new(),
            page: 1,
            completion: "all".into(),
            sort: "default".into(),
            result: json!({}),
            detail_open: false,
            detail: json!({}),
            detail_series_title: String::new(),
            detail_total: 0,
            selected_episodes: Vec::new(),
            range_input: String::new(),
            quality: "auto".into(),
            export: json!({"danmaku": false, "comments": false, "reviews": false}),
            range_error: String::new(),
            detail_notice: String::new(),
            detail_favorited: false,
            loading: false,
            rating: 8.7,
            short_intro: String::new(),
        }
    }
}

impl BrowseState {
    pub fn reset_detail_selection(&mut self, focus_episode: i64) {
        self.detail_total =
            ji64(&self.detail, "total", 0).max(jarr(&self.detail, "episodes").len() as i64);
        self.selected_episodes = if focus_episode > 0 && focus_episode <= self.detail_total {
            vec![focus_episode]
        } else {
            Vec::new()
        };
        self.range_input = if focus_episode > 0 {
            focus_episode.to_string()
        } else {
            String::new()
        };
        self.range_error.clear();
        self.detail_notice.clear();
        self.detail_favorited = false;
    }
    fn export_value(&self) -> Value {
        self.export.clone()
    }
}

#[derive(Debug, Clone)]
pub struct FeedState {
    pub loaded: bool,
    pub tab: String,
    pub source: String,
    pub channel: String,
    pub category: String,
    pub page: i64,
    pub result: Value,
    pub next_up: Vec<Value>,
    pub random_item: Option<Value>,
    pub notice: String,
}

impl Default for FeedState {
    fn default() -> Self {
        Self {
            loaded: false,
            tab: "ranking".into(),
            source: "hongguo".into(),
            channel: "app".into(),
            category: "hot-drama".into(),
            page: 1,
            result: json!({}),
            next_up: Vec::new(),
            random_item: None,
            notice: String::new(),
        }
    }
}

#[derive(Clone)]
pub struct ImmersiveState {
    pub loaded: bool,
    pub tab: String,
    pub source: String,
    pub channel: String,
    pub items: Vec<Value>,
    pub all_items: Vec<Value>,
    pub index: i64,
    pub hidden: Vec<String>,
    /// Legacy persisted field loaded by `app.rs` from `IMMERSIVE_LOCK_KEY`.
    pub locked: bool,
    /// Lock the current drama so wheel/keyboard and episode-end advance within
    /// its episodes instead of switching dramas (`lockSeries` in ImmersiveFeed.jsx).
    pub lock_series: bool,
    /// Episode list resolved for the current drama.
    pub episodes: Vec<Value>,
    /// `sid:tab:channel` key the cached `episodes` belong to.
    pub detail_key: String,
    /// Current `vid_index` playing in the immersive feed (0 when unresolved).
    pub episode_index: i64,
    /// Identity (`series_id:episode_index`) whose natural end was handled.
    pub completion_handled_key: String,
    pub show_comments: bool,
    pub drawer_tab: String,
    pub details_loading: bool,
    pub details_error: String,
    pub details_sid: String,
    pub public_details: Value,
    pub comment_draft: String,
    pub comments: Vec<Value>,
    pub comments_total: i64,
    pub comments_notice: String,
    pub stage: bool,
    pub query: String,
    pub search_open: bool,
    pub liked: bool,
    pub favorited: bool,
    pub notice: String,
    pub gesture_notice: String,
    pub last_wheel_at: i64,
    pub last_nav_at: i64,
    pub wheel_lock: bool,
    pub pointer_origin: Option<f32>,
    pub stealth: bool,
    pub download_quality: String,
    pub paused: bool,
    pub position: f32,
    pub duration: f32,
    pub episode_label: String,
    pub media_error: String,
    pub prepare_handle: Option<crate::media::MediaPrepareHandle>,
    pub prepare_key: String,
    pub prepare_label: String,
    pub prepare_progress: f32,
}

impl std::fmt::Debug for ImmersiveState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImmersiveState")
            .field("loaded", &self.loaded)
            .field("tab", &self.tab)
            .field("source", &self.source)
            .field("channel", &self.channel)
            .field("index", &self.index)
            .field("locked", &self.locked)
            .field("lock_series", &self.lock_series)
            .field("episode_index", &self.episode_index)
            .field("detail_key", &self.detail_key)
            .field("stage", &self.stage)
            .field("drawer_tab", &self.drawer_tab)
            .field("show_comments", &self.show_comments)
            .field("details_loading", &self.details_loading)
            .field("details_error", &self.details_error)
            .field("paused", &self.paused)
            .field("position", &self.position)
            .field("duration", &self.duration)
            .field("prepare_key", &self.prepare_key)
            .field("prepare_label", &self.prepare_label)
            .field("prepare_progress", &self.prepare_progress)
            .field("media_error", &self.media_error)
            .field("stealth", &self.stealth)
            .finish_non_exhaustive()
    }
}

impl Default for ImmersiveState {
    fn default() -> Self {
        Self {
            loaded: false,
            tab: "hot-drama".into(),
            source: "hongguo".into(),
            channel: "app".into(),
            items: Vec::new(),
            all_items: Vec::new(),
            index: 0,
            hidden: Vec::new(),
            locked: false,
            lock_series: false,
            episodes: Vec::new(),
            detail_key: String::new(),
            episode_index: 0,
            completion_handled_key: String::new(),
            show_comments: false,
            drawer_tab: "comments".into(),
            details_loading: false,
            details_error: String::new(),
            details_sid: String::new(),
            public_details: json!({}),
            comment_draft: String::new(),
            comments: Vec::new(),
            comments_total: 0,
            comments_notice: String::new(),
            stage: false,
            query: String::new(),
            search_open: false,
            liked: false,
            favorited: false,
            notice: String::new(),
            gesture_notice: String::new(),
            last_wheel_at: 0,
            last_nav_at: 0,
            wheel_lock: false,
            pointer_origin: None,
            stealth: false,
            download_quality: "auto".into(),
            paused: false,
            position: 0.0,
            duration: 0.0,
            episode_label: String::new(),
            media_error: String::new(),
            prepare_handle: None,
            prepare_key: String::new(),
            prepare_label: String::new(),
            prepare_progress: 0.0,
        }
    }
}

impl HgGuiApp {
    fn cancel_immersive_prepare(&mut self) {
        if let Some(handle) = self.immersive.prepare_handle.take() {
            handle.cancel();
        }
        self.immersive.prepare_key.clear();
        self.immersive.prepare_label.clear();
        self.immersive.prepare_progress = 0.0;
    }

    fn start_immersive_prepare(&mut self, url: &str) {
        self.cancel_immersive_prepare();
        self.immersive.prepare_key = url.to_string();
        self.immersive.prepare_label = translate("正在准备媒体");
        self.immersive.prepare_progress = 0.0;
        self.engine
            .set_network_context(&self.immersive_headers, self.immersive_decrypt.as_deref());
        match self.engine.prepare_media_async(url) {
            Ok(handle) => {
                self.immersive.prepare_handle = Some(handle);
            }
            Err(err) => {
                self.immersive.prepare_key.clear();
                self.immersive.prepare_label.clear();
                self.immersive.media_error = translate(&err);
            }
        }
    }

    pub(crate) fn stop_immersive_playback(&mut self) {
        if let Some(mut s) = self.immersive_stream.take() {
            s.stop();
        }
        if let Some(mut a) = self.immersive_audio.take() {
            a.stop();
        }
        self.cancel_immersive_prepare();
        self.immersive_texture = None;
        self.immersive_aspect = None;
        self.immersive_key.clear();
        self.immersive_url.clear();
        self.immersive_headers.clear();
        self.immersive_decrypt = None;
        self.immersive_fallback = false;
        self.immersive.paused = false;
        self.immersive.position = 0.0;
        self.immersive.duration = 0.0;
        self.immersive.episode_label.clear();
        self.immersive.media_error.clear();
    }

    fn reset_immersive_episode_state(&mut self) {
        self.immersive.episodes.clear();
        self.immersive.detail_key.clear();
        self.immersive.episode_index = 0;
        self.immersive.completion_handled_key.clear();
    }

    fn immersive_lock_series_enabled(&self) -> bool {
        self.immersive.lock_series || self.immersive.locked
    }

    fn toggle_immersive_series_lock(&mut self) {
        let next = !self.immersive_lock_series_enabled();
        self.immersive.lock_series = next;
        self.immersive.locked = next;
        self.backend.kv_set(
            crate::backend::IMMERSIVE_LOCK_KEY,
            if next { Some("1") } else { None },
        );
        let message = translate(if next {
            "已锁定本剧：滚轮和方向键切换上下集"
        } else {
            "已解锁：滚轮和方向键恢复切换短剧"
        });
        self.immersive.gesture_notice = message.clone();
        self.toast(message);
    }

    fn immersive_episode_index_of(ep: &Value) -> i64 {
        let idx = ji64(ep, "vid_index", 0);
        if idx > 0 {
            idx
        } else {
            ji64(ep, "index", 0)
        }
    }

    fn immersive_playback_active(&self) -> bool {
        self.immersive_stream.is_some()
            || !self.immersive_url.is_empty()
            || self.immersive.prepare_handle.is_some()
            || self.immersive.episode_index > 0
    }

    fn immersive_current_sid(&self) -> String {
        let idx = self.immersive.index.max(0) as usize;
        let sid = self
            .immersive
            .items
            .get(idx)
            .map(|item| jstr(item, "series_id"))
            .unwrap_or_default();
        if !sid.is_empty() {
            return sid;
        }
        let suffix = format!(":{}:{}", self.immersive.tab, self.immersive.channel);
        self.immersive
            .detail_key
            .strip_suffix(&suffix)
            .unwrap_or("")
            .to_string()
    }

    fn immersive_select_initial_episode(&self, detail: &Value) -> i64 {
        let resume = ji64(detail, "resume_index", 0);
        if resume > 0 {
            if let Some(ep) = self.immersive.episodes.iter().find(|ep| {
                Self::immersive_episode_index_of(ep) == resume
                    && !jbool(ep, "locked", false)
                    && !jstr(ep, "vid").is_empty()
            }) {
                return Self::immersive_episode_index_of(ep);
            }
        }
        self.immersive
            .episodes
            .iter()
            .filter(|ep| !jbool(ep, "locked", false) && !jstr(ep, "vid").is_empty())
            .map(Self::immersive_episode_index_of)
            .find(|idx| *idx > 0)
            .unwrap_or(0)
    }

    fn immersive_next_playable_episode(&self, current: i64) -> Option<i64> {
        if let Some(pos) = self
            .immersive
            .episodes
            .iter()
            .position(|ep| Self::immersive_episode_index_of(ep) == current)
        {
            return self
                .immersive
                .episodes
                .iter()
                .skip(pos + 1)
                .filter(|ep| !jbool(ep, "locked", false))
                .map(Self::immersive_episode_index_of)
                .find(|idx| *idx > 0);
        }
        if current <= 0 {
            return self
                .immersive
                .episodes
                .iter()
                .filter(|ep| !jbool(ep, "locked", false))
                .map(Self::immersive_episode_index_of)
                .find(|idx| *idx > 0);
        }
        self.immersive
            .episodes
            .iter()
            .filter(|ep| !jbool(ep, "locked", false))
            .map(Self::immersive_episode_index_of)
            .find(|idx| *idx > current)
    }

    fn immersive_prev_playable_episode(&self, current: i64) -> Option<i64> {
        let pos = self
            .immersive
            .episodes
            .iter()
            .position(|ep| Self::immersive_episode_index_of(ep) == current)?;
        self.immersive
            .episodes
            .iter()
            .take(pos)
            .rev()
            .filter(|ep| !jbool(ep, "locked", false))
            .map(Self::immersive_episode_index_of)
            .find(|idx| *idx > 0)
    }

    fn immersive_switch_episode(&mut self, vid_index: i64) -> bool {
        let Some(episode) = self
            .immersive
            .episodes
            .iter()
            .find(|ep| Self::immersive_episode_index_of(ep) == vid_index)
            .cloned()
        else {
            return false;
        };
        if jbool(&episode, "locked", false) || jstr(&episode, "vid").is_empty() {
            return false;
        }
        self.stop_immersive_playback();
        self.immersive.episode_index = vid_index;
        self.immersive.episode_label = translate(&format!("第 {vid_index} 集"));
        self.immersive.completion_handled_key.clear();
        self.immersive.paused = false;
        self.immersive.media_error.clear();
        true
    }

    fn immersive_step_episode(&mut self, delta: i64) -> bool {
        let current = self.immersive.episode_index;
        if current <= 0 {
            return false;
        }
        let target = if delta < 0 {
            self.immersive_prev_playable_episode(current)
        } else {
            self.immersive_next_playable_episode(current)
        };
        let Some(target) = target else {
            return false;
        };
        self.immersive_switch_episode(target)
    }

    /// Handle a natural episode end in the immersive feed, mirroring
    /// `handleImmersiveEpisodeEnded` in `ImmersiveFeed.jsx` +
    /// `handleEnded` in `Player.jsx` v10.2.6.
    pub(crate) fn handle_immersive_episode_ended(&mut self) {
        let sid = self.immersive_current_sid();
        let episode_index = if self.immersive.episode_index > 0 {
            self.immersive.episode_index
        } else {
            self.immersive
                .episodes
                .iter()
                .filter(|ep| !jbool(ep, "locked", false))
                .map(Self::immersive_episode_index_of)
                .find(|idx| *idx > 0)
                .unwrap_or(1)
        };
        let completion_key = format!("{sid}:{episode_index}");
        if self.immersive.completion_handled_key == completion_key {
            return;
        }
        self.immersive.completion_handled_key = completion_key;
        let duration = self
            .immersive
            .duration
            .max(self.immersive.position)
            .max(0.0);
        let _ = self.backend.record_playback(
            &sid,
            episode_index,
            duration as f64,
            duration as f64,
            true,
        );
        if !self.immersive_lock_series_enabled() {
            let len = self.immersive.items.len() as i64;
            if len > 0 {
                let next = step_feed_index(self.immersive.index, len, 1);
                if next != self.immersive.index {
                    self.immersive_step(1);
                }
            }
            return;
        }
        if let Some(next) = self.immersive_next_playable_episode(episode_index) {
            if self.immersive_switch_episode(next) {
                return;
            }
        }
        let has_locked = self
            .immersive
            .episodes
            .iter()
            .any(|ep| jbool(ep, "locked", false));
        let message = translate(if has_locked {
            "已播完可播放集数，其余集数需在来源平台解锁"
        } else {
            "已经是最后一集"
        });
        self.immersive.gesture_notice = message.clone();
        self.toast(message);
    }

    fn parse_play_headers(value: &Value) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let items = value
            .get("online_headers")
            .or_else(|| value.get("headers"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for item in items {
            if let Some(arr) = item.as_array() {
                if arr.len() >= 2 {
                    out.push((
                        arr[0].as_str().unwrap_or("").to_string(),
                        arr[1].as_str().unwrap_or("").to_string(),
                    ));
                }
            } else if let Some(obj) = item.as_object() {
                if let (Some(k), Some(v)) =
                    (obj.get("name").or_else(|| obj.get("key")), obj.get("value"))
                {
                    out.push((
                        k.as_str().unwrap_or("").to_string(),
                        v.as_str().unwrap_or("").to_string(),
                    ));
                }
            }
        }
        out
    }

    fn start_immersive_media(&mut self) {
        let url = self.immersive_url.clone();
        if url.is_empty() {
            return;
        }
        let pos = self.immersive.position.max(0.0);
        self.engine
            .set_network_context(&self.immersive_headers, self.immersive_decrypt.as_deref());
        match self.engine.start_video_stream(&url, pos, 720, 1.0) {
            Ok(stream) => {
                self.immersive_stream = Some(stream);
                self.immersive_fallback = false;
            }
            Err(_) => {
                self.immersive_fallback = true;
            }
        }
        if std::env::var("HG_GUI_NO_AUDIO").as_deref() != Ok("1") && self.immersive_audio.is_none()
        {
            if let Ok(audio) = self.engine.start_audio_at_rate(&url, pos, 1.0, false, 1.0) {
                self.immersive_audio = Some(audio);
            }
        }
        self.immersive_last_extract = Instant::now();
    }

    fn immersive_sync_playback(&mut self, ctx: &egui::Context, sid: &str) -> bool {
        let drama_key = format!("{sid}:{}:{}", self.immersive.tab, self.immersive.channel);
        if self.immersive.detail_key != drama_key {
            self.stop_immersive_playback();
            self.reset_immersive_episode_state();
            self.immersive.detail_key = drama_key;
            let detail = match self.backend.resolve_series(sid) {
                Ok(v) => v,
                Err(err) => {
                    self.immersive.media_error = translate(&err);
                    return false;
                }
            };
            let episodes = jarr(&detail, "episodes");
            if episodes.is_empty() {
                self.immersive.media_error = translate("该剧暂无分集信息");
                return false;
            }
            self.immersive.episodes = episodes;
            let chosen = self.immersive_select_initial_episode(&detail);
            if chosen <= 0 {
                self.immersive.media_error = translate("这部剧暂时没有可免费播放的分集，请换一部");
                return false;
            }
            self.immersive.episode_index = chosen;
        }
        if self.immersive.episode_index <= 0 {
            return false;
        }
        let play_key = format!(
            "{sid}:{}:{}:{}",
            self.immersive.tab, self.immersive.channel, self.immersive.episode_index
        );
        if self.immersive_key != play_key {
            self.stop_immersive_playback();
            self.immersive_key = play_key;
            let episode_index = self.immersive.episode_index;
            let vid = self
                .immersive
                .episodes
                .iter()
                .find(|ep| Self::immersive_episode_index_of(ep) == episode_index)
                .map(|ep| jstr(ep, "vid"))
                .unwrap_or_default();
            if vid.is_empty() {
                self.immersive.media_error = translate("该剧分集缺少播放标识");
                return false;
            }
            self.immersive.episode_label = translate(&format!("第 {episode_index} 集"));
            let quality = jstr(&self.settings_value, "online_quality");
            let quality = if quality.is_empty() {
                "auto".to_string()
            } else {
                quality
            };
            let play = self.backend.resolve_episode_play(sid, &vid, &quality);
            if !jbool(&play, "success", false) {
                self.immersive.media_error =
                    translate(&jstr(&play, "error").chars().take(90).collect::<String>());
                return false;
            }
            let url = jstr(&play, "url");
            if url.is_empty() {
                self.immersive.media_error = translate("未取得可播放的片源");
                return false;
            }
            self.immersive_headers = Self::parse_play_headers(&play);
            self.immersive_decrypt = play
                .get("online_decryption_key")
                .or_else(|| play.get("decryption_key"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            self.immersive_url = url.clone();
            self.immersive.completion_handled_key.clear();
            self.start_immersive_prepare(&url);
        }
        if self.immersive.paused {
            if let Some(mut s) = self.immersive_stream.take() {
                s.stop();
            }
            if let Some(mut a) = self.immersive_audio.take() {
                a.stop();
            }
            return false;
        }
        // Poll the non-blocking preparation handle so downloading/remuxing never
        // blocks UI gestures or stage rendering.
        if let Some(handle) = self.immersive.prepare_handle.clone() {
            if let Some(result) = handle.try_take() {
                self.immersive.prepare_handle = None;
                match result {
                    Ok(prepared) => {
                        self.immersive.prepare_progress = 1.0;
                        self.immersive.prepare_label.clear();
                        self.immersive.media_error.clear();
                        if prepared.is_complete() {
                            self.engine.set_network_context(
                                &self.immersive_headers,
                                self.immersive_decrypt.as_deref(),
                            );
                            if let Ok(info) = self.engine.probe(&self.immersive_url) {
                                self.immersive.duration = info.duration;
                            }
                        }
                        ctx.request_repaint();
                    }
                    Err(err) => {
                        self.immersive.prepare_progress = 0.0;
                        self.immersive.prepare_label.clear();
                        self.immersive.prepare_key.clear();
                        self.immersive.media_error = translate(&err);
                        ctx.request_repaint();
                        return false;
                    }
                }
            } else {
                self.immersive.prepare_progress = handle.progress();
                self.immersive.prepare_label = handle.status_label();
                ctx.request_repaint_after(std::time::Duration::from_millis(60));
                return false;
            }
        }
        let prepared_ready = self.immersive.prepare_handle.is_none()
            && !self.immersive.prepare_key.is_empty()
            && self.immersive.prepare_progress >= 1.0;
        if self.immersive_stream.is_none()
            && !self.immersive_fallback
            && !self.immersive_url.is_empty()
            && prepared_ready
        {
            self.start_immersive_media();
        }
        let mut ended = false;
        if let Some(stream) = self.immersive_stream.as_mut() {
            let mode = jstr(&self.settings_value, "enhancement_mode");
            let mode = if mode.is_empty() {
                "original".to_string()
            } else {
                mode
            };
            let strength =
                crate::util::jf64(&self.settings_value, "enhancement_strength", 50.0) as f32;
            let ambient_needed = jstr(&self.settings_value, "picture_mode") == "ambient";
            stream.set_enhancement(&mode, strength);
            stream.set_ambient_enabled(ambient_needed);
            let mut newest: Option<(Frame, f32)> = None;
            while let Some((_seq, frame, _ambient, ts)) = stream.latest_with_ambient() {
                newest = Some((frame, ts));
            }
            if let Some((frame, ts)) = newest {
                self.immersive.position = if self.immersive.duration > 0.0 {
                    ts.min(self.immersive.duration)
                } else {
                    ts
                };
                let aspect = frame.width as f32 / frame.height.max(1) as f32;
                let image = frame.color_image();
                if let Some(tex) = self.immersive_texture.as_mut() {
                    tex.set(image, egui::TextureOptions::LINEAR);
                } else {
                    self.immersive_texture = Some(ctx.load_texture(
                        "hg-immersive-video",
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                }
                self.immersive_aspect = Some(aspect);
                if self.immersive.duration > 0.0 && ts >= self.immersive.duration - 0.25 {
                    ended = true;
                }
                ctx.request_repaint();
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(30));
        } else if self.immersive_fallback && !self.immersive_url.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
            let elapsed = self.immersive_last_extract.elapsed().as_secs_f32();
            if self.immersive.duration > 0.0 {
                self.immersive.position =
                    (self.immersive.position + elapsed).min(self.immersive.duration);
                if self.immersive.position >= self.immersive.duration - 0.05 {
                    ended = true;
                }
            } else {
                self.immersive.position += elapsed;
            }
            if self.immersive_last_extract.elapsed() >= std::time::Duration::from_millis(350) {
                self.immersive_last_extract = Instant::now();
                self.engine.set_network_context(
                    &self.immersive_headers,
                    self.immersive_decrypt.as_deref(),
                );
                if let Ok(frame) =
                    self.engine
                        .extract_frame(&self.immersive_url, self.immersive.position, 720)
                {
                    let aspect = frame.width as f32 / frame.height.max(1) as f32;
                    let image = frame.color_image();
                    if let Some(tex) = self.immersive_texture.as_mut() {
                        tex.set(image, egui::TextureOptions::LINEAR);
                    } else {
                        self.immersive_texture = Some(ctx.load_texture(
                            "hg-immersive-video",
                            image,
                            egui::TextureOptions::LINEAR,
                        ));
                    }
                    self.immersive_aspect = Some(aspect);
                }
            }
        }
        ended
    }

    fn reload_browse(&mut self) {
        if self.browse.categories.is_empty() {
            self.browse.categories = jarr(&self.backend.browse_categories(), "categories");
            if self.browse.categories.is_empty() {
                // Some backends may return the category list as a bare array.
                let direct = self.backend.browse_categories();
                if direct.is_array() {
                    self.browse.categories = direct.as_array().cloned().unwrap_or_default();
                }
            }
        }
        let result = self.backend.browse_list(
            &self.browse.source,
            &self.browse.channel,
            &self.browse.category,
            &self.browse.genre,
            self.browse.page,
            false,
        );
        self.browse.result = result;
        self.browse.loaded = true;
        self.browse.loading = false;
        self.backend
            .kv_set("hongguo.catalog.channel.v1", Some(&self.browse.channel));
    }

    fn browse_display_items(&self) -> Vec<Value> {
        let items = jarr(&self.browse.result, "results");
        let filtered = hg_sources::models::filter_by_taste(
            &items,
            self.settings_value.get("taste_prefer_tags"),
            self.settings_value.get("taste_block_tags"),
            self.settings_value.get("disliked_series_ids"),
        );
        let mut out: Vec<Value> = filtered
            .into_iter()
            .filter(|item| {
                let completion = jstr(item, "completion_status");
                self.browse.completion == "all" || completion == self.browse.completion
            })
            .collect();
        match self.browse.sort.as_str() {
            "latest" => out.sort_by_key(|i| -ji64(i, "published_at", 0)),
            "rating" => out.sort_by(|a, b| {
                let ar = a.get("rating").and_then(Value::as_f64).unwrap_or(0.0);
                let br = b.get("rating").and_then(Value::as_f64).unwrap_or(0.0);
                br.partial_cmp(&ar).unwrap_or(std::cmp::Ordering::Equal)
            }),
            "heat" => out.sort_by_key(|i| ji64(i, "rank", 999)),
            _ => {}
        }
        out
    }

    pub(crate) fn browse_page(&mut self, ui: &mut egui::Ui, p: &Palette, cmds: &mut Vec<Cmd>) {
        if !self.browse.loaded {
            self.reload_browse();
        }
        let mut reload = false;
        let mut open_detail: Option<(String, String)> = None;
        let mut play_detail: Option<(String, String)> = None;
        let mut open_community: Option<String> = None;
        let mut download_current: Option<(Vec<i64>, String)> = None;
        let mut close_detail = false;
        let mut copy_link = false;
        let mut save_local_fav = false;

        // Header and quick links
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                crate::pages::page_header(
                    ui,
                    p,
                    "发现短剧",
                    "分类浏览、热播榜单、题材筛选与按剧详情；数据来自可注入后端。",
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                if chip(ui, p, "✦ 随机观剧", false).clicked() {
                    cmds.push(Cmd::Navigate(Page::Random));
                }
                if chip(ui, p, "▦ 上新日历", false).clicked() {
                    cmds.push(Cmd::Navigate(Page::Calendar));
                }
                if chip(ui, p, "⇢ 续作查找", false).clicked() {
                    cmds.push(Cmd::Navigate(Page::Sequels));
                }
            });
        });

        // Category / source controls
        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(translate("来源"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                let sources = hg_sources::models::get_media_sources(&self.settings_value);
                let mut source_list: Vec<(String, String)> = sources
                    .iter()
                    .map(|s| (jstr(s, "id"), jstr(s, "label")))
                    .collect();
                if source_list.is_empty() {
                    source_list.push(("hongguo".into(), "红果".into()));
                }
                for (id, label) in source_list {
                    let selected = self.browse.source == id;
                    if chip(ui, p, &label, selected).clicked() && !selected {
                        self.browse.source = id.clone();
                        self.browse.page = 1;
                        self.browse.genre.clear();
                        reload = true;
                    }
                }
                if self.browse.source == "hongguo" {
                    ui.separator();
                    ui.label(
                        egui::RichText::new(translate("通道"))
                            .size(12.0)
                            .color(p.text_secondary),
                    );
                    for (id, label) in [("app", "App 通道"), ("web", "官网通道")] {
                        let selected = self.browse.channel == id;
                        if chip(ui, p, label, selected).clicked() && !selected {
                            self.browse.channel = id.into();
                            self.browse.page = 1;
                            reload = true;
                        }
                    }
                }
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let cats = self.browse.categories.clone();
                for cat in cats {
                    let slug = jstr(&cat, "slug");
                    let label = jstr(&cat, "label");
                    let ranking = jbool(&cat, "ranking", false);
                    let selected = self.browse.category == slug;
                    if chip(
                        ui,
                        p,
                        &translate(&format!(
                            "{}{}",
                            if ranking {
                                translate("榜 · ")
                            } else {
                                String::new()
                            },
                            label
                        )),
                        selected,
                    )
                    .clicked()
                        && !selected
                    {
                        self.browse.category = slug;
                        self.browse.genre.clear();
                        self.browse.page = 1;
                        reload = true;
                    }
                }
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let mut genres: Vec<Value> = jarr(&self.browse.result, "genres");
                if genres.is_empty() {
                    genres = jarr(&self.browse.result, "genresList");
                }
                if chip(ui, p, "全部题材", self.browse.genre.is_empty()).clicked()
                    && !self.browse.genre.is_empty()
                {
                    self.browse.genre.clear();
                    self.browse.page = 1;
                    reload = true;
                }
                for g in genres {
                    let slug = jstr(&g, "slug");
                    let label = jstr(&g, "label");
                    let selected = self.browse.genre == slug;
                    if chip(ui, p, &label, selected).clicked() && !selected {
                        self.browse.genre = slug;
                        self.browse.page = 1;
                        reload = true;
                    }
                }
                if chip(ui, p, "换一批", false).clicked() {
                    reload = true;
                }
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(translate("状态"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                for (id, label) in [
                    ("all", "全部"),
                    ("completed", "已完结"),
                    ("ongoing", "连载中"),
                ] {
                    let selected = self.browse.completion == id;
                    if chip(ui, p, label, selected).clicked() && !selected {
                        self.browse.completion = id.into();
                    }
                }
                ui.separator();
                ui.label(
                    egui::RichText::new(translate("排序"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                for (id, label) in [
                    ("default", "综合"),
                    ("heat", "热度"),
                    ("latest", "最新"),
                    ("rating", "评分"),
                ] {
                    let selected = self.browse.sort == id;
                    if chip(ui, p, label, selected).clicked() && !selected {
                        self.browse.sort = id.into();
                    }
                }
                ui.separator();
                ui.label(
                    egui::RichText::new(translate("海报"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                for tier in crate::theme::PosterSize::ALL {
                    let selected = self.poster_size == tier;
                    if chip(ui, p, tier.label(), selected).clicked() && !selected {
                        self.poster_size = tier;
                        self.backend
                            .kv_set(crate::backend::POSTER_SIZE_KEY, Some(tier.as_str()));
                    }
                }
            });
        });

        ui.add_space(6.0);
        let items = self.browse_display_items();
        let total = ji64(&self.browse.result, "total", items.len() as i64);
        let total_pages = ji64(&self.browse.result, "totalPages", 1).max(1);
        let page_no = ji64(&self.browse.result, "page", self.browse.page);
        if jbool(&self.browse.result, "unsupported", false) {
            card_frame(p).show(ui, |ui| {
                ui.label(
                    egui::RichText::new(translate(&jstr(&self.browse.result, "emptyMessage")))
                        .color(p.warning),
                );
            });
        } else if items.is_empty() {
            card_frame(p).show(ui, |ui| {
                muted(
                    ui,
                    p,
                    "当前筛选条件下暂无短剧。可以切换分类、题材或完成状态。",
                );
            });
        } else {
            ui.horizontal(|ui| {
                let title = jstr(&self.browse.result, "pageTitle");
                section_title(
                    ui,
                    p,
                    if title.is_empty() {
                        "短剧列表"
                    } else {
                        &title
                    },
                );
                caption(
                    ui,
                    p,
                    translate(&format!(
                        "共 {total} 部 · 第 {page_no}/{total_pages} 页 · 已应用口味过滤"
                    )),
                );
                if self.browse.source != "hongguo" {
                    badge(ui, p, "外部来源", p.accent_text, p.accent_soft);
                }
                if self.browse.channel == "web" && self.browse.source == "hongguo" {
                    badge(ui, p, "官网通道", p.text_secondary, p.inset);
                }
            });
            ui.add_space(4.0);
            let available = ui.available_width();
            let card_w = self.poster_size.card_min_width().max(132.0);
            let cols = ((available + 8.0) / (card_w + 8.0)).floor().max(1.0) as usize;
            let cell_w = ((available - 8.0 * (cols as f32 - 1.0)) / cols as f32).max(100.0);
            let mut row_items: Vec<Value> = Vec::new();
            let mut flush_row = |ui: &mut egui::Ui, row: &mut Vec<Value>| {
                if row.is_empty() {
                    return;
                }
                ui.horizontal_top(|ui| {
                    for item in row.iter() {
                        let sid = jstr(item, "series_id");
                        let title = jstr(item, "series_title");
                        let total = ji64(item, "total", ji64(item, "episode_count", 0));
                        let status = jstr(item, "completion_status");
                        let badge_text = if jstr(&self.browse.result, "pageTitle").is_empty() {
                            translate(&format!("{} 集", total))
                        } else {
                            format!("#{}", ji64(item, "rank", 0))
                        };
                        ui.allocate_ui_with_layout(
                            egui::vec2(cell_w, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                let resp = poster_card(
                                    ui,
                                    p,
                                    &title,
                                    &jstr(item, "cover"),
                                    cell_w
                                        .min(self.poster_size.poster_width(available).max(cell_w)),
                                    &translate(&format!(
                                        "{} · {}",
                                        jstr(item, "heat"),
                                        if status == "completed" {
                                            translate("完结")
                                        } else {
                                            translate("连载")
                                        }
                                    )),
                                    &badge_text,
                                );
                                if resp.clicked() {
                                    open_detail = Some((sid.clone(), title.clone()));
                                }
                                ui.add_space(2.0);
                                if ui
                                    .add(
                                        egui::Label::new(
                                            egui::RichText::new(truncate_chars(&title, 18))
                                                .size(13.0)
                                                .strong()
                                                .color(p.text),
                                        )
                                        .sense(egui::Sense::click()),
                                    )
                                    .clicked()
                                {
                                    open_detail = Some((sid.clone(), title.clone()));
                                }
                                ui.horizontal(|ui| {
                                    caption(
                                        ui,
                                        p,
                                        translate(&format!(
                                            "{} · {:.1}分",
                                            jstr_list(item, "tags")
                                                .first()
                                                .cloned()
                                                .unwrap_or_default(),
                                            item.get("rating")
                                                .and_then(Value::as_f64)
                                                .unwrap_or(0.0)
                                        )),
                                    );
                                });
                                ui.horizontal(|ui| {
                                    if chip(ui, p, "详情", false).clicked() {
                                        open_detail = Some((sid.clone(), title.clone()));
                                    }
                                    if chip(ui, p, "播放", false).clicked() {
                                        play_detail = Some((sid.clone(), title.clone()));
                                    }
                                });
                            },
                        );
                    }
                });
                ui.add_space(6.0);
                row.clear();
            };
            for item in items {
                row_items.push(item);
                if row_items.len() >= cols {
                    flush_row(ui, &mut row_items);
                }
            }
            flush_row(ui, &mut row_items);
            ui.horizontal(|ui| {
                if chip(ui, p, "‹ 上一页", false).clicked() && self.browse.page > 1 {
                    self.browse.page -= 1;
                    reload = true;
                }
                ui.label(
                    egui::RichText::new(format!("{page_no} / {total_pages}"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                if chip(ui, p, "下一页 ›", false).clicked() && self.browse.page < total_pages {
                    self.browse.page += 1;
                    reload = true;
                }
                if chip(ui, p, "刷新", false).clicked() {
                    reload = true;
                }
            });
        }

        if reload {
            self.reload_browse();
        }
        if let Some((sid, title)) = open_detail {
            cmds.push(Cmd::OpenSeriesDetail {
                series_id: sid,
                title,
                episode: None,
            });
        }
        if let Some((sid, title)) = play_detail {
            cmds.push(Cmd::PlaySeries {
                series_id: sid,
                title,
                vid_index: 0,
                resume: true,
            });
        }

        // Detail modal / drawer
        if self.browse.detail_open && !self.browse.detail.is_null() {
            let detail = self.browse.detail.clone();
            let title = jstr(&detail, "series_title");
            let intro = jstr(&detail, "intro");
            let desc = jstr(&detail, "description");
            let tags = jstr_list(&detail, "tags");
            let total = self.browse.detail_total;
            let category = jstr(&detail, "category");
            let resume_idx = ji64(&detail, "resume_index", 0);
            let resume_time = detail
                .get("currentTime")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let mut sel = self.browse.selected_episodes.clone();
            let mut range_text = self.browse.range_input.clone();
            let mut quality = self.browse.quality.clone();
            let mut export = self.browse.export.clone();
            let mut range_error = self.browse.range_error.clone();
            let mut selected_for_close = false;
            egui::Window::new(translate("剧集详情"))
                .id(egui::Id::new("browse-detail"))
                .collapsible(false)
                .resizable(true)
                .default_width(760.0)
                .max_height(640.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ui.ctx(), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(&title)
                                .size(20.0)
                                .strong()
                                .color(p.text),
                        );
                        badge(
                            ui,
                            p,
                            &translate(&format!("共 {total} 集")),
                            p.text_secondary,
                            p.inset,
                        );
                        if !category.is_empty() {
                            badge(ui, p, &category, p.accent_text, p.accent_soft);
                        }
                    });
                    if !tags.is_empty() {
                        muted(ui, p, translate(&format!("题材：{}", tags.join(" / "))));
                    }
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(if desc.is_empty() { &intro } else { &desc })
                            .size(12.5)
                            .color(p.text_secondary),
                    );
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .max_height(320.0)
                        .show(ui, |ui| {
                            section_title(ui, p, "选集范围与清晰度");
                            ui.horizontal_wrapped(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut range_text)
                                        .hint_text(translate("如 1-30、1,5,10"))
                                        .desired_width(180.0),
                                );
                                if chip(ui, p, "解析范围", false).clicked() {
                                    match parse_episode_range(&range_text, total) {
                                        Ok(list) => {
                                            sel = list;
                                            range_error.clear();
                                        }
                                        Err(err) => range_error = translate(&err),
                                    }
                                }
                                if chip(ui, p, "全选", false).clicked() {
                                    sel = (1..=total).collect();
                                    range_text = format!("1-{total}");
                                    range_error.clear();
                                }
                                if chip(ui, p, "清空", false).clicked() {
                                    sel.clear();
                                    range_text.clear();
                                    range_error.clear();
                                }
                                if chip(ui, p, "1-10", false).clicked() {
                                    match parse_episode_range("1-10", total) {
                                        Ok(v) => {
                                            sel = v;
                                            range_text = "1-10".into();
                                            range_error.clear();
                                        }
                                        Err(e) => range_error = translate(&e),
                                    }
                                }
                                if chip(ui, p, "11-20", false).clicked() {
                                    match parse_episode_range("11-20", total) {
                                        Ok(v) => {
                                            sel = v;
                                            range_text = "11-20".into();
                                            range_error.clear();
                                        }
                                        Err(e) => range_error = translate(&e),
                                    }
                                }
                            });
                            if !range_error.is_empty() {
                                ui.label(
                                    egui::RichText::new(translate(&range_error))
                                        .size(11.5)
                                        .color(p.danger),
                                );
                            }
                            if resume_idx > 0 {
                                caption(
                                    ui,
                                    p,
                                    translate(&format!(
                                        "上次观看：第 {resume_idx} 集（{} 秒）",
                                        resume_time as i64
                                    )),
                                );
                            }
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(translate("下载清晰度"))
                                        .size(12.0)
                                        .color(p.text_secondary),
                                );
                                egui::ComboBox::from_id_salt("browse-detail-quality")
                                    .selected_text(translate(
                                        &crate::models::download_quality_label(&quality),
                                    ))
                                    .show_ui(ui, |ui| {
                                        for q in DOWNLOAD_QUALITY_OPTIONS {
                                            if ui
                                                .selectable_label(
                                                    quality == q,
                                                    translate(
                                                        &crate::models::download_quality_label(q),
                                                    ),
                                                )
                                                .clicked()
                                            {
                                                quality = q.to_string();
                                            }
                                        }
                                    });
                                ui.separator();
                                let mut dm = export
                                    .get("danmaku")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                let mut cm = export
                                    .get("comments")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                let mut rv = export
                                    .get("reviews")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                if ui.checkbox(&mut dm, translate("导出弹幕")).changed() {
                                    export["danmaku"] = json!(dm);
                                }
                                if ui.checkbox(&mut cm, translate("导出评论")).changed() {
                                    export["comments"] = json!(cm);
                                }
                                if ui.checkbox(&mut rv, translate("导出剧评")).changed() {
                                    export["reviews"] = json!(rv);
                                }
                            });
                            ui.add_space(4.0);
                            ui.label(
                                egui::RichText::new(translate(&format!("已选 {} 集", sel.len())))
                                    .size(12.0)
                                    .color(p.text_secondary),
                            );
                            let mut toggle_ep: Option<i64> = None;
                            egui::ScrollArea::vertical()
                                .id_salt("browse-ep-list")
                                .max_height(150.0)
                                .show(ui, |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        for n in 1..=total.max(0) {
                                            let chosen = sel.contains(&n);
                                            let text = egui::RichText::new(format!("{n}"))
                                                .size(11.5)
                                                .color(if chosen {
                                                    p.accent_text
                                                } else {
                                                    p.text_secondary
                                                });
                                            let btn = egui::Button::new(text)
                                                .fill(if chosen { p.accent_soft } else { p.inset })
                                                .stroke(egui::Stroke::new(
                                                    1.0_f32,
                                                    if chosen {
                                                        p.accent_border
                                                    } else {
                                                        p.border_muted
                                                    },
                                                ));
                                            if ui.add_sized([34.0, 24.0], btn).clicked() {
                                                toggle_ep = Some(n);
                                            }
                                        }
                                    });
                                });
                            if let Some(n) = toggle_ep {
                                if let Some(pos) = sel.iter().position(|x| *x == n) {
                                    sel.remove(pos);
                                } else {
                                    sel.push(n);
                                    sel.sort_unstable();
                                }
                            }
                        });
                    if !self.browse.range_error.is_empty() {
                        ui.label(
                            egui::RichText::new(translate(&self.browse.range_error))
                                .color(p.danger),
                        );
                    }
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        let target = if resume_idx > 0 { resume_idx } else { 1 };
                        if primary_button(ui, p, &translate(&format!("继续播放 · 第{target}集")))
                            .clicked()
                        {
                            cmds.push(Cmd::OpenPlayerDetail {
                                detail: detail.clone(),
                                vid_index: target,
                                resume: true,
                                auto_play: true,
                            });
                        }
                        if chip(ui, p, "从头播放第1集", false).clicked() {
                            cmds.push(Cmd::OpenPlayerDetail {
                                detail: detail.clone(),
                                vid_index: 1,
                                resume: false,
                                auto_play: true,
                            });
                        }
                        if chip(
                            ui,
                            p,
                            &translate(&format!("下载所选（{}）", sel.len())),
                            false,
                        )
                        .clicked()
                        {
                            if sel.is_empty() {
                                range_error = translate("请先选择至少一集");
                            } else {
                                download_current = Some((sel.clone(), quality.clone()));
                            }
                        }
                        if chip(ui, p, "加入本机收藏", self.browse.detail_favorited).clicked()
                        {
                            save_local_fav = true;
                        }
                        if chip(ui, p, "社区与评论", false).clicked() {
                            open_community = Some(jstr(&detail, "series_id"));
                        }
                        if chip(ui, p, "复制分享链接", false).clicked() {
                            copy_link = true;
                        }
                        if chip(ui, p, "关闭", false).clicked() {
                            selected_for_close = true;
                        }
                    });
                    if !self.browse.detail_notice.is_empty() {
                        ui.label(
                            egui::RichText::new(translate(&self.browse.detail_notice))
                                .size(11.5)
                                .color(p.success),
                        );
                    }
                    caption(
                        ui,
                        p,
                        translate(&format!(
                            "剧集 ID · {} · {}",
                            jstr(&detail, "series_id"),
                            jstr(&detail, "source")
                        )),
                    );
                });
            self.browse.selected_episodes = sel;
            self.browse.range_input = range_text;
            self.browse.quality = quality;
            self.browse.export = export;
            self.browse.range_error = range_error;
            if selected_for_close {
                close_detail = true;
            }
        }
        if close_detail {
            self.browse.detail_open = false;
        }
        if copy_link {
            let sid = jstr(&self.browse.detail, "series_id");
            let link = crate::models::official_share_url(&sid);
            ui.ctx().copy_text(link.clone());
            self.toast(translate(&format!("已复制分享链接：{link}")));
        }
        if save_local_fav {
            let sid = jstr(&self.browse.detail, "series_id");
            let title = jstr(&self.browse.detail, "series_title");
            let result = self.backend.local_action(
                "toggle_favorite",
                &json!({"series_id": sid, "title": title}),
            );
            if result.get("success") == Some(&Value::Bool(true)) {
                let fav = result
                    .get("favorite")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                self.browse.detail_favorited = fav;
                self.browse.detail_notice = if fav {
                    translate("已收藏到本机剧库")
                } else {
                    translate("已取消本机收藏")
                };
                self.toast(self.browse.detail_notice.clone());
            }
        }
        if let Some((episodes, quality)) = download_current {
            let detail = self.browse.detail.clone();
            cmds.push(Cmd::QueueEpisodes {
                series_id: jstr(&detail, "series_id"),
                series_title: jstr(&detail, "series_title"),
                cover: jstr(&detail, "cover"),
                episodes,
                quality,
                export: self.browse.export_value(),
            });
        }
        if let Some(sid) = open_community {
            self.account.community_series_id = sid.clone();
            self.account.community_loaded = false;
            self.account.tab = "community".into();
            self.browse.detail_open = false;
            cmds.push(Cmd::Navigate(Page::Account));
        }
    }

    fn reload_feed(&mut self) {
        let category = match self.feed.tab.as_str() {
            "random" => "real-drama",
            _ => "hot-drama",
        };
        let result = self.backend.browse_list(
            &self.feed.source,
            &self.feed.channel,
            category,
            "",
            self.feed.page,
            false,
        );
        let items = jarr(&result, "results");
        self.feed.next_up = items.iter().take(4).cloned().collect();
        self.feed.result = result;
        self.feed.loaded = true;
        self.backend
            .kv_set(crate::backend::FEED_CHANNEL_KEY, Some(&self.feed.channel));
    }

    pub(crate) fn feed_page(
        &mut self,
        ui: &mut egui::Ui,
        _ctx: &egui::Context,
        p: &Palette,
        cmds: &mut Vec<Cmd>,
    ) {
        if !self.feed.loaded {
            self.reload_feed();
        }
        let mut reload = false;
        let mut open_detail: Option<(String, String)> = None;
        let mut play: Option<(String, String)> = None;
        crate::pages::page_header(
            ui,
            p,
            "热播推荐",
            "排行榜与随机推荐双视图，支持来源、通道切换与刷新。",
        );
        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (id, label) in [("ranking", "热播排行"), ("random", "随机推荐")] {
                    let selected = self.feed.tab == id;
                    if chip(ui, p, label, selected).clicked() && !selected {
                        self.feed.tab = id.into();
                        self.feed.page = 1;
                        self.feed.random_item = None;
                        reload = true;
                    }
                }
                ui.separator();
                let sources = hg_sources::models::get_media_sources(&self.settings_value);
                let mut list: Vec<(String, String)> = sources
                    .iter()
                    .map(|s| (jstr(s, "id"), jstr(s, "label")))
                    .collect();
                if list.is_empty() {
                    list.push(("hongguo".into(), "红果".into()));
                }
                for (id, label) in list {
                    let selected = self.feed.source == id;
                    if chip(ui, p, &label, selected).clicked() && !selected {
                        self.feed.source = id;
                        self.feed.page = 1;
                        reload = true;
                    }
                }
                if self.feed.source == "hongguo" {
                    for (id, label) in [("app", "App"), ("web", "官网")] {
                        let selected = self.feed.channel == id;
                        if chip(ui, p, label, selected).clicked() && !selected {
                            self.feed.channel = id.into();
                            reload = true;
                        }
                    }
                }
                if chip(ui, p, "↻ 刷新", false).clicked() {
                    reload = true;
                }
            });
        });
        ui.add_space(8.0);
        if reload {
            self.reload_feed();
        }
        let items = jarr(&self.feed.result, "results");
        if self.feed.tab == "random" {
            card_frame(p).show(ui, |ui| {
                section_title(ui, p, "随机推荐");
                muted(
                    ui,
                    p,
                    "按可复现随机数从当前候选池抽取，不会连续重复同一部剧。",
                );
                ui.add_space(6.0);
                let current = self
                    .feed
                    .random_item
                    .clone()
                    .or_else(|| items.first().cloned());
                if let Some(item) = current {
                    let sid = jstr(&item, "series_id");
                    let title = jstr(&item, "series_title");
                    ui.horizontal(|ui| {
                        poster_card(
                            ui,
                            p,
                            &title,
                            &jstr(&item, "cover"),
                            150.0,
                            &jstr(&item, "heat"),
                            "",
                        );
                        ui.vertical(|ui| {
                            ui.label(
                                egui::RichText::new(&title)
                                    .size(20.0)
                                    .strong()
                                    .color(p.text),
                            );
                            muted(
                                ui,
                                p,
                                translate(&format!(
                                    "{} · {} 集 · {} 分",
                                    jstr_list(&item, "tags").join(" / "),
                                    ji64(&item, "total", 0),
                                    item.get("rating").and_then(Value::as_f64).unwrap_or(0.0)
                                )),
                            );
                            ui.label(
                                egui::RichText::new(jstr(&item, "intro"))
                                    .size(12.0)
                                    .color(p.text_secondary),
                            );
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                if primary_button(ui, p, "抽取另一部").clicked() {
                                    let seed = (now_ms() as f64 / 997.0).fract().abs();
                                    let prev_id = jstr(&item, "series_id");
                                    let prev_title = jstr(&item, "series_title");
                                    if let Some(next) = pick_random_drama(
                                        &items,
                                        Some(&prev_id),
                                        Some(&prev_title),
                                        seed,
                                    ) {
                                        self.feed.random_item = Some(next);
                                    } else if let Some(next) =
                                        pick_random_drama(&items, Some(&prev_id), None, seed)
                                    {
                                        self.feed.random_item = Some(next);
                                    }
                                }
                                if chip(ui, p, "详情", false).clicked() {
                                    open_detail = Some((sid.clone(), title.clone()));
                                }
                                if chip(ui, p, "播放", false).clicked() {
                                    play = Some((sid.clone(), title.clone()));
                                }
                            });
                        });
                    });
                } else {
                    muted(ui, p, "暂无候选短剧。");
                }
            });
        } else {
            ui.horizontal(|ui| {
                section_title(ui, p, "热播排行榜");
                caption(
                    ui,
                    p,
                    translate(&format!(
                        "第 {} 页 · 共 {} 部",
                        ji64(&self.feed.result, "page", 1),
                        ji64(&self.feed.result, "total", 0)
                    )),
                );
            });
            if items.is_empty() {
                card_frame(p).show(ui, |ui| {
                    muted(ui, p, "当前来源暂无排行数据。");
                });
            } else {
                let available = ui.available_width();
                let card_w = self.poster_size.card_min_width().max(138.0);
                let cols = ((available + 8.0) / (card_w + 8.0)).floor().max(1.0) as usize;
                let cell_w = ((available - 8.0 * (cols as f32 - 1.0)) / cols as f32).max(100.0);
                let mut row: Vec<Value> = Vec::new();
                let mut flush = |ui: &mut egui::Ui, row: &mut Vec<Value>| {
                    ui.horizontal_top(|ui| {
                        for item in row.iter() {
                            let sid = jstr(item, "series_id");
                            let title = jstr(item, "series_title");
                            ui.allocate_ui_with_layout(
                                egui::vec2(cell_w, 0.0),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    let resp = poster_card(
                                        ui,
                                        p,
                                        &title,
                                        &jstr(item, "cover"),
                                        cell_w,
                                        &format!(
                                            "{} · {}",
                                            jstr(item, "heat"),
                                            jstr(item, "completion_status")
                                        ),
                                        &format!("#{}", ji64(item, "rank", 0)),
                                    );
                                    if resp.clicked() {
                                        open_detail = Some((sid.clone(), title.clone()));
                                    }
                                    ui.label(
                                        egui::RichText::new(truncate_chars(&title, 18))
                                            .size(12.5)
                                            .strong(),
                                    );
                                    ui.horizontal(|ui| {
                                        if chip(ui, p, "详情", false).clicked() {
                                            open_detail = Some((sid.clone(), title.clone()));
                                        }
                                        if chip(ui, p, "播放", false).clicked() {
                                            play = Some((sid.clone(), title.clone()));
                                        }
                                    });
                                },
                            );
                        }
                    });
                    row.clear();
                };
                for item in items.iter() {
                    row.push(item.clone());
                    if row.len() >= cols {
                        flush(ui, &mut row);
                    }
                }
                flush(ui, &mut row);
                ui.horizontal(|ui| {
                    let page_no = ji64(&self.feed.result, "page", 1);
                    let pages = ji64(&self.feed.result, "totalPages", 1).max(1);
                    if chip(ui, p, "‹ 上一页", false).clicked() && page_no > 1 {
                        self.feed.page = page_no - 1;
                        reload = true;
                    }
                    muted(ui, p, format!("{page_no} / {pages}"));
                    if chip(ui, p, "下一页 ›", false).clicked() && page_no < pages {
                        self.feed.page = page_no + 1;
                        reload = true;
                    }
                });
            }
        }
        if reload {
            self.reload_feed();
        }
        if let Some((sid, title)) = open_detail {
            cmds.push(Cmd::OpenSeriesDetail {
                series_id: sid,
                title,
                episode: None,
            });
        }
        if let Some((sid, title)) = play {
            cmds.push(Cmd::PlaySeries {
                series_id: sid,
                title,
                vid_index: 0,
                resume: true,
            });
        }
    }

    fn reload_immersive(&mut self) {
        self.stop_immersive_playback();
        self.reset_immersive_episode_state();
        self.reset_immersive_details();
        self.immersive.source = "hongguo".into();
        let category = match self.immersive.tab.as_str() {
            "comic-drama" => "comic-drama",
            "real-drama" => "real-drama",
            _ => "hot-drama",
        };
        let mut result = self.backend.browse_list(
            &self.immersive.source,
            &self.immersive.channel,
            category,
            "",
            1,
            false,
        );
        let mut items = jarr(&result, "results");
        if items.is_empty() {
            result = self.backend.browse_list(
                &self.immersive.source,
                &self.immersive.channel,
                "hot-drama",
                "",
                1,
                false,
            );
            items = jarr(&result, "results");
        }
        let normalized = crate::models::normalize_immersive_items(&items);
        self.immersive.all_items = normalized.clone();
        let hidden = self.immersive.hidden.clone();
        let mut visible = filter_hidden_items(&normalized, &hidden);
        let q = self.immersive.query.trim().to_lowercase();
        if !q.is_empty() {
            visible.retain(|i| {
                jstr(i, "series_title").to_lowercase().contains(&q)
                    || jstr_list(i, "tags").join(" ").to_lowercase().contains(&q)
            });
        }
        if !visible.is_empty() && self.immersive.query.trim().is_empty() {
            // Keep a deterministic short batch for gesture navigation.
            let randoms: Vec<f64> = (0..visible.len())
                .map(|i| ((i * 37 + 11) % 101) as f64 / 101.0)
                .collect();
            let batch = select_feed_batch(&visible, 8, &[], &randoms);
            if !batch.is_empty() {
                visible = batch;
            }
        }
        self.immersive.items = visible;
        if self.immersive.index >= self.immersive.items.len() as i64 {
            self.immersive.index = 0;
        }
        self.immersive.loaded = true;
        self.immersive.wheel_lock = false;
        self.immersive.last_wheel_at = 0;
        self.immersive.last_nav_at = 0;
        self.backend.kv_set(
            crate::backend::FEED_CHANNEL_KEY,
            Some(&self.immersive.channel),
        );
    }

    fn immersive_step(&mut self, delta: i64) {
        self.stop_immersive_playback();
        self.reset_immersive_episode_state();
        let len = self.immersive.items.len() as i64;
        if len <= 0 {
            return;
        }
        self.immersive.index = step_feed_index(self.immersive.index, len, delta);
        self.immersive.last_nav_at = now_ms();
        self.immersive.wheel_lock = true;
        self.immersive.liked = false;
        self.immersive.favorited = false;
        self.reset_immersive_details();
        self.immersive.gesture_notice =
            translate(&format!("第 {}/{} 部", self.immersive.index + 1, len));
    }

    fn reset_immersive_details(&mut self) {
        self.immersive.public_details = json!({});
        self.immersive.details_sid.clear();
        self.immersive.details_error.clear();
        self.immersive.details_loading = false;
        self.immersive.comments.clear();
        self.immersive.comments_total = 0;
        self.immersive.comments_notice.clear();
    }

    pub(crate) fn open_immersive_drawer(&mut self, sid: &str, tab: &str) {
        if self.immersive.show_comments && self.immersive.drawer_tab == tab {
            self.immersive.show_comments = false;
            return;
        }
        self.immersive.search_open = false;
        self.immersive.drawer_tab = tab.to_string();
        self.immersive.show_comments = true;
        let details_empty = self
            .immersive
            .public_details
            .as_object()
            .map(|o| o.is_empty())
            .unwrap_or(true);
        if self.immersive.details_sid != sid
            || details_empty
            || !self.immersive.details_error.is_empty()
        {
            self.immersive.public_details = json!({});
            self.immersive.details_sid.clear();
            self.immersive.details_error.clear();
            self.immersive.comments.clear();
            self.immersive.comments_total = 0;
            self.immersive.comments_notice.clear();
            self.immersive.details_loading = true;
        }
    }

    fn load_immersive_details(&mut self, sid: &str) {
        if sid.is_empty() {
            return;
        }
        self.immersive.details_loading = true;
        match self.backend.public_details(sid, None) {
            Ok(details) => {
                let reviews = details.get("reviews").cloned().unwrap_or(json!({}));
                self.immersive.comments = jarr(&reviews, "items");
                self.immersive.comments_total =
                    ji64(&reviews, "total", self.immersive.comments.len() as i64);
                self.immersive.comments_notice.clear();
                self.immersive.details_error.clear();
                self.immersive.public_details = details;
                self.immersive.details_sid = sid.to_string();
            }
            Err(err) => {
                let message = translate(&format!("评论加载失败：{err}"));
                self.immersive.public_details = json!({});
                self.immersive.comments.clear();
                self.immersive.comments_total = 0;
                self.immersive.details_error = message.clone();
                self.immersive.comments_notice = message;
                self.immersive.details_sid = sid.to_string();
            }
        }
        self.immersive.details_loading = false;
    }

    fn render_immersive_drawer(
        &mut self,
        ctx: &egui::Context,
        p: &Palette,
        item: &Value,
        sid: &str,
        title: &str,
        total: i64,
    ) -> bool {
        let details = self.immersive.public_details.clone();
        let comments = self.immersive.comments.clone();
        let comments_total = self.immersive.comments_total;
        let comments_notice = self.immersive.comments_notice.clone();
        let details_loading = self.immersive.details_loading;
        let details_error = self.immersive.details_error.clone();
        let drawer_tab = self.immersive.drawer_tab.clone();
        let mut draft = std::mem::take(&mut self.immersive.comment_draft);
        let mut close_drawer = false;
        let mut next_tab: Option<String> = None;
        let mut retry_details = false;
        let mut reload_details = false;
        let mut send_comment = false;
        let mut draft_for_send = String::new();

        let screen = ctx.screen_rect();
        let panel_width = (screen.width() * 0.34).clamp(320.0, 420.0);
        let max_height = (screen.height() - 150.0).max(320.0);

        let public_rating = details
            .get("rating")
            .and_then(Value::as_f64)
            .filter(|value| *value > 0.0);
        let fallback_rating = item
            .get("score")
            .and_then(Value::as_f64)
            .or_else(|| item.get("rating").and_then(Value::as_f64))
            .filter(|value| *value > 0.0);
        let series_rating = public_rating.or(fallback_rating);
        let rating_count = details
            .get("rating_count")
            .and_then(Value::as_i64)
            .filter(|value| *value > 0);
        let favorite_count = details
            .get("favorite_count")
            .and_then(Value::as_i64)
            .filter(|value| *value > 0);
        let cover = jstr(item, "cover");
        let tags = jstr_list(item, "tags");
        let mut intro = jstr(&details, "description");
        if intro.is_empty() {
            intro = jstr(item, "intro");
        }
        if intro.is_empty() {
            intro = jstr(item, "series_intro");
        }
        if intro.is_empty() {
            intro = jstr(item, "description");
        }
        let review_items: Vec<Value> = jarr(&details, "reviews")
            .into_iter()
            .filter(|review| review.get("content").and_then(Value::as_str).is_some())
            .collect();
        let review_total = details
            .get("reviews")
            .and_then(|reviews| reviews.get("total"))
            .and_then(Value::as_i64)
            .unwrap_or(review_items.len() as i64);
        let comments_label = {
            let mut label = translate("评论");
            if comments_total > 0 {
                label.push_str(&format!(" · {}", format_immersive_count(comments_total)));
            }
            label
        };
        let review_heading = {
            let mut label = translate("剧评");
            if review_total > 0 {
                label.push_str(&format!(" · {}", format_immersive_count(review_total)));
            }
            label
        };
        let details_active = drawer_tab == "details";
        let comments_active = drawer_tab == "comments";

        egui::Area::new(egui::Id::new("hg-immersive-drawer"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::RIGHT_TOP, [-20.0, 74.0])
            .movable(false)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.surface)
                    .stroke(egui::Stroke::new(1.0_f32, p.border))
                    .corner_radius(egui::CornerRadius::same(14))
                    .inner_margin(egui::Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_width((panel_width - 28.0).max(260.0));
                        ui.horizontal(|ui| {
                            let details_tab = translate("剧集详情");
                            if chip(ui, p, &details_tab, details_active).clicked() {
                                if details_active {
                                    close_drawer = true;
                                } else {
                                    next_tab = Some("details".into());
                                }
                            }
                            if chip(ui, p, &comments_label, comments_active).clicked() {
                                if comments_active {
                                    close_drawer = true;
                                } else {
                                    next_tab = Some("comments".into());
                                }
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if chip(ui, p, "关闭", false).clicked() {
                                        close_drawer = true;
                                    }
                                },
                            );
                        });
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .id_salt("hg-immersive-drawer-scroll")
                            .max_height(max_height)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                if details_active {
                                    ui.horizontal_top(|ui| {
                                        if !cover.is_empty() {
                                            poster_card(ui, p, title, &cover, 78.0, "", "");
                                        }
                                        ui.vertical(|ui| {
                                            ui.label(
                                                egui::RichText::new(title)
                                                    .size(17.0)
                                                    .strong()
                                                    .color(p.text),
                                            );
                                            if let Some(rating) = series_rating {
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        egui::RichText::new(
                                                            format_immersive_number(rating),
                                                        )
                                                        .size(22.0)
                                                        .strong()
                                                        .color(p.accent_text),
                                                    );
                                                    let mut meta = translate("分");
                                                    if let Some(count) = rating_count {
                                                        meta.push_str(&format!(
                                                            " · {}{}",
                                                            format_immersive_count(count),
                                                            translate("人评")
                                                        ));
                                                    }
                                                    ui.label(
                                                        egui::RichText::new(meta)
                                                            .size(11.5)
                                                            .color(p.text_secondary),
                                                    );
                                                });
                                            }
                                            ui.horizontal_wrapped(|ui| {
                                                if total > 0 {
                                                    badge(
                                                        ui,
                                                        p,
                                                        &format!("{total} 集"),
                                                        p.text_secondary,
                                                        p.inset,
                                                    );
                                                }
                                                if let Some(fav) = favorite_count {
                                                    badge(
                                                        ui,
                                                        p,
                                                        &format!(
                                                            "收藏 {}",
                                                            format_immersive_count(fav)
                                                        ),
                                                        p.accent_text,
                                                        p.accent_soft,
                                                    );
                                                }
                                            });
                                            if !tags.is_empty() {
                                                ui.horizontal_wrapped(|ui| {
                                                    for tag in tags.iter().take(6) {
                                                        badge(
                                                            ui,
                                                            p,
                                                            tag,
                                                            p.text_secondary,
                                                            p.inset,
                                                        );
                                                    }
                                                });
                                            }
                                        });
                                    });
                                    if !intro.is_empty() {
                                        ui.add_space(4.0);
                                        ui.label(
                                            egui::RichText::new(&intro)
                                                .size(12.5)
                                                .color(p.text_secondary),
                                        );
                                    }
                                    ui.add_space(6.0);
                                    ui.label(
                                        egui::RichText::new(&review_heading)
                                            .size(14.0)
                                            .strong()
                                            .color(p.text),
                                    );
                                    if details_loading && review_items.is_empty() {
                                        ui.label(
                                            egui::RichText::new(translate("正在加载剧评…"))
                                                .size(12.0)
                                                .color(p.text_secondary),
                                        );
                                    }
                                    if !details_loading && !details_error.is_empty() {
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(
                                                egui::RichText::new(&details_error)
                                                    .size(12.0)
                                                    .color(p.danger),
                                            );
                                            if chip(ui, p, "重试", false).clicked() {
                                                retry_details = true;
                                            }
                                        });
                                    }
                                    if !details_loading
                                        && details_error.is_empty()
                                        && review_items.is_empty()
                                    {
                                        muted(ui, p, "暂无可显示的公开剧评");
                                    }
                                    for (review_index, review) in review_items.iter().enumerate() {
                                        let raw_author = jstr(review, "author");
                                        let author = if raw_author.trim().is_empty() {
                                            translate("公开用户")
                                        } else {
                                            raw_author.trim().to_string()
                                        };
                                        let likes =
                                            review.get("likes").and_then(Value::as_i64).or_else(
                                                || review.get("like_count").and_then(Value::as_i64),
                                            );
                                        let rating = review
                                            .get("rating")
                                            .and_then(Value::as_f64)
                                            .filter(|value| *value > 0.0);
                                        let content = jstr(review, "content");
                                        let created_at = ji64(review, "created_at", 0);
                                        let created_ms =
                                            if created_at > 0 && created_at < 1_000_000_000_000 {
                                                created_at * 1000
                                            } else {
                                                created_at
                                            };
                                        let reply_count = ji64(review, "reply_count", 0);
                                        let initial = author
                                            .chars()
                                            .next()
                                            .map(|c| c.to_string())
                                            .unwrap_or_default();
                                        egui::Frame::new()
                                            .fill(p.inset)
                                            .stroke(egui::Stroke::new(1.0_f32, p.border_muted))
                                            .corner_radius(egui::CornerRadius::same(9))
                                            .inner_margin(egui::Margin::same(9))
                                            .show(ui, |ui| {
                                                ui.horizontal_top(|ui| {
                                                    egui::Frame::new()
                                                        .fill(p.accent_soft)
                                                        .corner_radius(egui::CornerRadius::same(16))
                                                        .inner_margin(egui::Margin::symmetric(9, 5))
                                                        .show(ui, |ui| {
                                                            ui.label(
                                                                egui::RichText::new(&initial)
                                                                    .size(12.0)
                                                                    .strong()
                                                                    .color(p.accent_text),
                                                            );
                                                        });
                                                    ui.vertical(|ui| {
                                                        ui.horizontal_wrapped(|ui| {
                                                            let mut meta = author.clone();
                                                            if let Some(rating) = rating {
                                                                meta.push_str(&format!(
                                                                    " · {}{}",
                                                                    format_immersive_number(rating),
                                                                    translate("分")
                                                                ));
                                                            }
                                                            ui.label(
                                                                egui::RichText::new(meta)
                                                                    .size(12.5)
                                                                    .strong()
                                                                    .color(p.text),
                                                            );
                                                            if let Some(likes) = likes {
                                                                ui.label(
                                                                    egui::RichText::new(format!(
                                                                        "♥ {}",
                                                                        format_immersive_count(
                                                                            likes
                                                                        )
                                                                    ))
                                                                    .size(11.0)
                                                                    .color(p.text_tertiary),
                                                                );
                                                            }
                                                        });
                                                        if !content.is_empty() {
                                                            ui.label(
                                                                egui::RichText::new(content)
                                                                    .size(12.5)
                                                                    .color(p.text_secondary),
                                                            );
                                                        }
                                                        let mut footer =
                                                            format_date_ms(created_ms, false);
                                                        if reply_count > 0 {
                                                            if !footer.is_empty() {
                                                                footer.push_str(" · ");
                                                            }
                                                            footer.push_str(&translate(&format!(
                                                                "回复 {reply_count}"
                                                            )));
                                                        }
                                                        if !footer.is_empty() {
                                                            ui.label(
                                                                egui::RichText::new(footer)
                                                                    .size(11.0)
                                                                    .color(p.text_tertiary),
                                                            );
                                                        }
                                                    });
                                                });
                                            });
                                        if review_index + 1 < review_items.len() {
                                            ui.add_space(4.0);
                                        }
                                    }
                                } else {
                                    if details_loading && comments.is_empty() {
                                        ui.label(
                                            egui::RichText::new(translate("正在加载评论…"))
                                                .size(12.0)
                                                .color(p.text_secondary),
                                        );
                                    }
                                    if !details_loading && !details_error.is_empty() {
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(
                                                egui::RichText::new(&details_error)
                                                    .size(12.0)
                                                    .color(p.danger),
                                            );
                                            if chip(ui, p, "重试", false).clicked() {
                                                retry_details = true;
                                            }
                                        });
                                    }
                                    if !details_loading
                                        && details_error.is_empty()
                                        && comments.is_empty()
                                    {
                                        muted(ui, p, "暂无评论或尚未加载。");
                                    }
                                    for comment in comments.iter() {
                                        let raw_author = jstr(comment, "author");
                                        let author = if raw_author.trim().is_empty() {
                                            translate("公开用户")
                                        } else {
                                            raw_author.trim().to_string()
                                        };
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(
                                                egui::RichText::new(&author).size(12.0).strong(),
                                            );
                                            ui.label(
                                                egui::RichText::new(jstr(comment, "content"))
                                                    .size(12.0)
                                                    .color(p.text_secondary),
                                            );
                                            caption(
                                                ui,
                                                p,
                                                format!(
                                                    "♥ {}",
                                                    format_immersive_count(ji64(
                                                        comment, "likes", 0
                                                    ))
                                                ),
                                            );
                                        });
                                    }
                                    ui.add_space(6.0);
                                    ui.horizontal_wrapped(|ui| {
                                        let resp = text_field(
                                            ui,
                                            &mut draft,
                                            &translate("写下评论（需登录）"),
                                            (panel_width - 80.0).max(180.0),
                                        );
                                        if resp.lost_focus()
                                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                        {
                                            draft_for_send = draft.clone();
                                            send_comment = true;
                                        }
                                        if primary_button(ui, p, "发送评论").clicked() {
                                            draft_for_send = draft.clone();
                                            send_comment = true;
                                        }
                                    });
                                    if !comments_notice.is_empty() {
                                        ui.label(
                                            egui::RichText::new(&comments_notice)
                                                .size(11.5)
                                                .color(p.warning),
                                        );
                                    }
                                    if chip(ui, p, "刷新", false).clicked() {
                                        reload_details = true;
                                    }
                                }
                            });
                    });
            });

        self.immersive.comment_draft = draft;
        if send_comment && !draft_for_send.trim().is_empty() {
            self.immersive.comment_draft = draft_for_send;
        }
        if close_drawer {
            self.immersive.show_comments = false;
        } else if let Some(tab) = next_tab {
            self.open_immersive_drawer(sid, &tab);
        }
        if (reload_details || retry_details) && !sid.is_empty() {
            self.load_immersive_details(sid);
            ctx.request_repaint();
        }
        send_comment
    }

    pub(crate) fn immersive_page(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        p: &Palette,
        cmds: &mut Vec<Cmd>,
    ) {
        if !self.immersive.loaded {
            self.reload_immersive();
        }
        let mut reload = false;
        let mut open_detail: Option<(String, String)> = None;
        let mut toggle_lock = false;
        let mut hide_current = false;
        let mut random_jump = false;
        let mut step_delta: Option<i64> = None;
        let mut episode_delta: Option<i64> = None;
        let mut open_drawer_tab: Option<&'static str> = None;
        let mut send_comment = false;
        let mut like_current = false;
        let mut fav_current = false;
        let mut search_enter = false;
        let mut download_current = false;
        let mut toggle_pause = false;
        let mut toggle_stealth = false;

        crate::pages::page_header(
            ui,
            p,
            "沉浸刷剧",
            "上下滑动手势、滚轮翻剧、舞台模式、锁定与评论/点赞/收藏/屏蔽。",
        );
        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (id, label) in IMMERSIVE_TABS {
                    let selected = self.immersive.tab == id;
                    if chip(ui, p, label, selected).clicked() && !selected {
                        self.immersive.tab = id.into();
                        self.immersive.index = 0;
                        reload = true;
                    }
                }
                ui.separator();
                for (id, label) in [("app", "App"), ("web", "官网")] {
                    let selected = self.immersive.channel == id;
                    if chip(ui, p, label, selected).clicked() && !selected {
                        self.immersive.channel = id.into();
                        reload = true;
                    }
                }
                if chip(
                    ui,
                    p,
                    if self.immersive.stage {
                        "退出舞台"
                    } else {
                        "舞台模式"
                    },
                    self.immersive.stage,
                )
                .clicked()
                {
                    self.immersive.stage = !self.immersive.stage;
                }
                let lock_enabled = self.immersive_lock_series_enabled();
                if chip(
                    ui,
                    p,
                    if lock_enabled {
                        "已锁定本剧"
                    } else {
                        "锁定本剧"
                    },
                    lock_enabled,
                )
                .clicked()
                {
                    toggle_lock = true;
                }
                if chip(
                    ui,
                    p,
                    if self.immersive.search_open {
                        "收起筛选"
                    } else {
                        "⌕ 搜索"
                    },
                    self.immersive.search_open,
                )
                .clicked()
                {
                    self.immersive.search_open = !self.immersive.search_open;
                }
                if chip(ui, p, "↻ 刷新", false).clicked() {
                    reload = true;
                }
            });
            if self.immersive.search_open {
                ui.horizontal(|ui| {
                    let resp = text_field(
                        ui,
                        &mut self.immersive.query,
                        &translate("按剧名或题材筛选当前页"),
                        260.0,
                    );
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        search_enter = true;
                    }
                    if chip(ui, p, "应用筛选", false).clicked() {
                        search_enter = true;
                    }
                    if chip(ui, p, "清空", false).clicked() {
                        self.immersive.query.clear();
                        reload = true;
                    }
                });
            }
        });
        if toggle_lock {
            self.toggle_immersive_series_lock();
            toggle_lock = false;
        }
        if search_enter || reload {
            self.reload_immersive();
        }
        ui.add_space(6.0);
        if self.immersive.items.is_empty() {
            card_frame(p).show(ui, |ui| {
                muted(
                    ui,
                    p,
                    "没有可刷的短剧。可切换标签、放宽搜索词，或在设置中恢复被隐藏的模块。",
                );
                if chip(ui, p, "恢复当前标签", false).clicked() {
                    self.immersive.hidden.clear();
                    self.immersive.query.clear();
                    reload = true;
                }
            });
            if reload {
                self.reload_immersive();
            }
            return;
        }
        if self.immersive.index >= self.immersive.items.len() as i64 {
            self.immersive.index = 0;
        }
        let len = self.immersive.items.len() as i64;
        let idx = self.immersive.index;
        let item = self.immersive.items[idx as usize].clone();
        let sid = jstr(&item, "series_id");
        let title = jstr(&item, "series_title");
        let intro = jstr(&item, "intro");
        let tags = jstr_list(&item, "tags");
        let total = ji64(&item, "total", ji64(&item, "episode_count", 0));
        let heat = jstr(&item, "heat");
        let locked = self.immersive_lock_series_enabled();
        let episode_nav = locked && self.immersive_playback_active();
        let stage = self.immersive.stage;
        let mut stealth = self.immersive.stealth;
        if self.desktop_state_cache.is_object() {
            stealth = jbool(&self.desktop_state_cache, "stealthMode", stealth);
        }
        if self.immersive_sync_playback(ctx, &sid) {
            self.handle_immersive_episode_ended();
        }
        if self.immersive.show_comments && self.immersive.details_sid != sid {
            self.immersive.details_loading = true;
        }

        // Top bar series title trigger for the details / reviews drawer.
        ui.horizontal(|ui| {
            let trigger = ui
                .add(
                    egui::Button::new(
                        egui::RichText::new(&title)
                            .size(13.0)
                            .strong()
                            .color(p.text_secondary),
                    )
                    .frame(false),
                )
                .on_hover_text(translate("查看评分与剧评"));
            if trigger.clicked() {
                open_drawer_tab = Some("details");
            }
        });

        // Keyboard navigation while immersive page is focused (ignored during text editing
        // or while the search panel is open, but available when the drawer is open).
        if !ctx.wants_keyboard_input() && !self.immersive.search_open {
            if ctx.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
                if episode_nav {
                    episode_delta = Some(1);
                } else {
                    step_delta = Some(1);
                }
            }
            if ctx.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
                if episode_nav {
                    episode_delta = Some(-1);
                } else {
                    step_delta = Some(-1);
                }
            }
        }

        // Stage rendering with gesture input.
        let stage_h = if stage { 520.0 } else { 430.0 };
        let (rect, stage_resp) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), stage_h),
            egui::Sense::click_and_drag(),
        );
        let painter = ui.painter_at(rect);
        let seed = title
            .bytes()
            .fold(23u32, |a, b| a.wrapping_mul(33).wrapping_add(b as u32));
        let base = if p.dark {
            egui::Color32::from_rgb(
                32 + (seed % 24) as u8,
                28 + ((seed >> 3) % 18) as u8,
                28 + ((seed >> 6) % 18) as u8,
            )
        } else {
            egui::Color32::from_rgb(
                56 + (seed % 30) as u8,
                42 + ((seed >> 4) % 24) as u8,
                40 + ((seed >> 7) % 24) as u8,
            )
        };
        painter.rect_filled(rect, egui::CornerRadius::same(16), base);
        let glow = rect.split_left_right_at_fraction(0.5).1;
        painter.rect_filled(
            glow,
            egui::CornerRadius::same(16),
            egui::Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), 30),
        );
        let mut painted_video = false;
        if let Some(tex) = self.immersive_texture.as_ref() {
            let rect_aspect = rect.width() / rect.height().max(1.0);
            let video_aspect = self.immersive_aspect.unwrap_or(rect_aspect);
            let (u0, v0, u1, v1) = if video_aspect > rect_aspect {
                let w = rect_aspect / video_aspect;
                ((1.0 - w) * 0.5, 0.0, (1.0 + w) * 0.5, 1.0)
            } else {
                let h = video_aspect / rect_aspect;
                (0.0, (1.0 - h) * 0.5, 1.0, (1.0 + h) * 0.5)
            };
            painter.image(
                tex.id(),
                rect,
                egui::Rect::from_min_max(egui::pos2(u0, v0), egui::pos2(u1, v1)),
                egui::Color32::WHITE,
            );
            painted_video = true;
        }
        let preparing = self.immersive.prepare_handle.is_some()
            || (self.immersive.prepare_progress > 0.0 && self.immersive.prepare_progress < 1.0);
        if !painted_video {
            let center = egui::pos2(rect.center().x, rect.center().y - 30.0);
            painter.text(
                center,
                egui::Align2::CENTER_CENTER,
                title.chars().take(8).collect::<String>(),
                egui::FontId::proportional(34.0),
                egui::Color32::from_rgba_unmultiplied(255, 255, 255, 220),
            );
            let status = if !self.immersive.media_error.is_empty() {
                translate(&self.immersive.media_error)
            } else if preparing || !self.immersive.prepare_label.is_empty() {
                let pct = (self.immersive.prepare_progress.clamp(0.0, 1.0) * 100.0).round() as i32;
                let base = if self.immersive.prepare_label.is_empty() {
                    translate("正在缓冲…")
                } else {
                    translate(&self.immersive.prepare_label)
                };
                if base.contains('%') || pct <= 0 || pct >= 100 {
                    base
                } else {
                    format!("{base} {pct}%")
                }
            } else {
                translate(&format!("正在加载第 {} / {} 部…", idx + 1, len))
            };
            painter.text(
                egui::pos2(rect.center().x, rect.center().y + 18.0),
                egui::Align2::CENTER_CENTER,
                status,
                egui::FontId::proportional(13.0),
                egui::Color32::from_rgba_unmultiplied(255, 255, 255, 190),
            );
            if preparing && self.immersive.media_error.is_empty() {
                let pct = self.immersive.prepare_progress.clamp(0.0, 1.0);
                let bar_bg = egui::Rect::from_center_size(
                    egui::pos2(rect.center().x, rect.center().y + 52.0),
                    egui::vec2((rect.width() * 0.5).clamp(120.0, 260.0), 5.0),
                );
                painter.rect_filled(
                    bar_bg,
                    egui::CornerRadius::same(3),
                    egui::Color32::from_white_alpha(50),
                );
                if pct > 0.0 {
                    let mut bar_fg = bar_bg;
                    bar_fg.set_width((bar_bg.width() * pct).max(0.0));
                    painter.rect_filled(bar_fg, egui::CornerRadius::same(3), p.accent);
                }
            }
        }
        if self.immersive.duration > 0.0 || self.immersive.position > 0.0 {
            let label = if self.immersive.duration > 0.0 {
                translate(&format!(
                    "{} · {:02}:{:02} / {:02}:{:02} · 第 {} / {} 部",
                    self.immersive.episode_label,
                    (self.immersive.position / 60.0) as i64,
                    self.immersive.position as i64 % 60,
                    (self.immersive.duration / 60.0) as i64,
                    self.immersive.duration as i64 % 60,
                    idx + 1,
                    len
                ))
            } else {
                translate(&format!(
                    "{} · {:02}:{:02} · 第 {} / {} 部",
                    self.immersive.episode_label,
                    (self.immersive.position / 60.0) as i64,
                    self.immersive.position as i64 % 60,
                    idx + 1,
                    len
                ))
            };
            let bar_bg = egui::Rect::from_min_size(
                egui::pos2(rect.left() + 16.0, rect.bottom() - 24.0),
                egui::vec2((rect.width() - 32.0).max(1.0), 4.0),
            );
            painter.rect_filled(
                bar_bg,
                egui::CornerRadius::same(2),
                egui::Color32::from_white_alpha(70),
            );
            let frac = if self.immersive.duration > 0.0 {
                (self.immersive.position / self.immersive.duration).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let mut bar_fg = bar_bg;
            bar_fg.set_width((bar_bg.width() * frac).max(0.0));
            painter.rect_filled(bar_fg, egui::CornerRadius::same(2), p.accent);
            painter.text(
                egui::pos2(rect.left() + 16.0, rect.bottom() - 30.0),
                egui::Align2::LEFT_BOTTOM,
                label,
                egui::FontId::proportional(11.5),
                egui::Color32::from_rgba_unmultiplied(255, 255, 255, 210),
            );
        }
        painter.rect_stroke(
            rect,
            egui::CornerRadius::same(16),
            egui::Stroke::new(
                1.0_f32,
                if stage_resp.has_focus() {
                    p.accent
                } else {
                    p.border
                },
            ),
            egui::StrokeKind::Inside,
        );
        // Wheel gesture with cooldown / gap release from the shared model.
        if !self.immersive.search_open && (stage_resp.hovered() || stage_resp.has_focus()) {
            let delta_y = ctx.input(|i| i.raw_scroll_delta.y);
            if delta_y.abs() >= 12.0 {
                let now = now_ms();
                let action = wheel_feed_action(
                    now,
                    delta_y as f64,
                    self.immersive.last_wheel_at,
                    self.immersive.last_nav_at,
                    self.immersive.wheel_lock,
                );
                self.immersive.last_wheel_at = now;
                self.immersive.wheel_lock = action
                    .get("locked")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if action
                    .get("navigate")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    let d = if delta_y < 0.0 { 1 } else { -1 };
                    if episode_nav {
                        episode_delta = Some(d);
                    } else {
                        step_delta = Some(d);
                    }
                }
            }
        }
        // Drag / swipe gesture.
        if stage_resp.drag_started() {
            self.immersive.pointer_origin = ctx.pointer_interact_pos().map(|p| p.y);
        }
        if stage_resp.drag_stopped() {
            if let (Some(start), Some(pos)) =
                (self.immersive.pointer_origin, ctx.pointer_interact_pos())
            {
                let dy = pos.y - start;
                if dy <= -64.0 {
                    if episode_nav {
                        episode_delta = Some(1);
                    } else {
                        step_delta = Some(1);
                    }
                } else if dy >= 64.0 {
                    if episode_nav {
                        episode_delta = Some(-1);
                    } else {
                        step_delta = Some(-1);
                    }
                }
            }
            self.immersive.pointer_origin = None;
        }
        if stage_resp.clicked() && !self.immersive.stage {
            self.immersive.stage = true;
        } else if stage_resp.clicked() && self.immersive.stage {
            self.immersive.stage = false;
        }
        // Right-click context menu on stage.
        stage_resp.context_menu(|ui| {
            if ui.button(translate("下一部")).clicked() {
                step_delta = Some(1);
                ui.close_menu();
            }
            if ui.button(translate("上一部")).clicked() {
                step_delta = Some(-1);
                ui.close_menu();
            }
            if ui.button(translate("随机一部")).clicked() {
                random_jump = true;
                ui.close_menu();
            }
            if ui.button(translate("打开详情")).clicked() {
                open_detail = Some((sid.clone(), title.clone()));
                ui.close_menu();
            }
            if ui.button(translate("屏蔽此剧")).clicked() {
                hide_current = true;
                ui.close_menu();
            }
            if ui
                .button(translate(if locked {
                    "已锁定本剧"
                } else {
                    "锁定本剧"
                }))
                .clicked()
            {
                toggle_lock = true;
                ui.close_menu();
            }
        });

        // Info + actions under the stage.
        ui.add_space(6.0);
        card_frame(p).show(ui, |ui| {
            ui.horizontal(|ui| {
                let title_trigger = ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(&title)
                                .size(19.0)
                                .strong()
                                .color(p.text),
                        )
                        .frame(false),
                    )
                    .on_hover_text(translate("点击查看评分与剧评"));
                if title_trigger.clicked() {
                    open_drawer_tab = Some("details");
                }
                badge(
                    ui,
                    p,
                    &translate(&format!("{total} 集")),
                    p.text_secondary,
                    p.inset,
                );
                badge(ui, p, &heat, p.accent_text, p.accent_soft);
                if !tags.is_empty() {
                    muted(ui, p, tags.join(" / "));
                }
            });
            ui.label(
                egui::RichText::new(&intro)
                    .size(12.5)
                    .color(p.text_secondary),
            );
            if !self.immersive.gesture_notice.is_empty() {
                caption(ui, p, translate(&self.immersive.gesture_notice));
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if locked {
                    if chip(ui, p, "上一集", false).clicked() {
                        episode_delta = Some(-1);
                    }
                    if chip(ui, p, "下一集", false).clicked() {
                        episode_delta = Some(1);
                    }
                } else {
                    if chip(ui, p, "上一部", false).clicked() {
                        step_delta = Some(-1);
                    }
                    if chip(ui, p, "下一部", false).clicked() {
                        step_delta = Some(1);
                    }
                }
                if chip(
                    ui,
                    p,
                    if self.immersive.paused { "▶ 播放" } else { "❚❚ 暂停" },
                    self.immersive.paused,
                )
                .clicked()
                {
                    toggle_pause = true;
                }
                if chip(ui, p, "✦ 随机", false).clicked() {
                    random_jump = true;
                }
                if chip(
                    ui,
                    p,
                    if self.immersive.liked {
                        "♥ 已点赞"
                    } else {
                        "♡ 点赞"
                    },
                    self.immersive.liked,
                )
                .clicked()
                {
                    like_current = true;
                }
                if chip(
                    ui,
                    p,
                    if self.immersive.favorited {
                        "★ 已收藏"
                    } else {
                        "☆ 收藏"
                    },
                    self.immersive.favorited,
                )
                .clicked()
                {
                    fav_current = true;
                }
                let comments_tab_active = self.immersive.show_comments
                    && self.immersive.drawer_tab == "comments";
                if chip(
                    ui,
                    p,
                    if comments_tab_active {
                        "收起评论"
                    } else {
                        "评论"
                    },
                    comments_tab_active,
                )
                .clicked()
                {
                    open_drawer_tab = Some("comments");
                }
                if chip(ui, p, "⇩ 下载 / 选集", false).clicked() {
                    download_current = true;
                }
                if chip(ui, p, "▤ 详情", false).clicked() {
                    open_detail = Some((sid.clone(), title.clone()));
                }
                if chip(ui, p, &translate("小窗模式"), stealth)
                    .on_hover_text(translate(
                        "小窗置顶播放并在支持的系统上跨虚拟桌面可见；鼠标移开时暂停隐藏，移回继续；Esc 退出",
                    ))
                    .clicked()
                {
                    toggle_stealth = true;
                }
                if chip(
                    ui,
                    p,
                    if locked { "已锁定本剧" } else { "锁定本剧" },
                    locked,
                )
                .clicked()
                {
                    toggle_lock = true;
                }
                if danger_button(ui, p, "不感兴趣").clicked() {
                    hide_current = true;
                }
            });
            ui.add_space(2.0);
            caption(
                ui,
                p,
                if locked {
                    "本剧已锁定 · 滚轮或 ↑ ↓ 切换上下集"
                } else {
                    "滚轮或 ↑ ↓ 切换 · 空格播放 / 暂停"
                },
            );
        });

        if self.immersive.show_comments {
            send_comment = self.render_immersive_drawer(ctx, p, &item, &sid, &title, total);
        }

        if toggle_stealth {
            let next = !stealth;
            let res = self
                .backend
                .desktop_action("stealth_mode", &json!({"enabled": next}));
            if res.get("success") == Some(&Value::Bool(true)) {
                let enabled = jbool(&res, "stealthMode", next);
                self.immersive.stealth = enabled;
                if let Some(obj) = self.desktop_state_cache.as_object_mut() {
                    obj.insert("stealthMode".into(), json!(enabled));
                }
                let message = if enabled {
                    translate("已开启小窗模式")
                } else {
                    translate("已退出小窗模式")
                };
                self.immersive.gesture_notice = message.clone();
                self.toast(message);
            } else {
                let err = jstr(&res, "error");
                let message = if err.is_empty() {
                    translate("小窗模式切换失败")
                } else {
                    translate(&err)
                };
                self.immersive.gesture_notice = message.clone();
                self.toast(message);
            }
        }
        if toggle_pause {
            self.immersive.paused = !self.immersive.paused;
            if !self.immersive.paused
                && self.immersive_stream.is_none()
                && self.immersive_url.is_empty()
            {
                self.immersive_key.clear();
            }
        }
        if let Some(d) = episode_delta {
            self.immersive_step_episode(d);
        }
        if let Some(d) = step_delta {
            self.immersive_step(d);
        }
        if toggle_lock {
            self.toggle_immersive_series_lock();
        }
        if random_jump {
            let seed = (now_ms() as f64 / 731.0).fract().abs();
            let next = random_feed_index(len, idx, seed);
            if next >= 0 {
                self.stop_immersive_playback();
                self.reset_immersive_episode_state();
                self.immersive.index = next;
                self.immersive.last_nav_at = now_ms();
                self.reset_immersive_details();
                self.immersive.gesture_notice =
                    translate(&format!("随机跳到第 {}/{} 部", next + 1, len));
            }
        }
        if hide_current {
            self.immersive.hidden.push(sid.clone());
            self.backend.kv_set(
                crate::backend::IMMERSIVE_HIDDEN_KEY,
                crate::app::hidden_sidebar_json(&self.immersive.hidden).as_deref(),
            );
            self.reload_immersive();
            self.immersive.gesture_notice = translate(&format!("已屏蔽《{title}》"));
        }
        if let Some(tab) = open_drawer_tab {
            self.open_immersive_drawer(&sid, tab);
        }
        if send_comment {
            let text = self.immersive.comment_draft.trim().to_string();
            if text.is_empty() {
                self.immersive.comments_notice = translate("请输入评论内容");
            } else {
                let res = self.backend.account_action(
                    "publish_interaction",
                    &json!({"series_id": sid, "content": text}),
                );
                if res.get("success") == Some(&Value::Bool(true)) {
                    self.immersive.comment_draft.clear();
                    self.load_immersive_details(&sid);
                    self.immersive.comments_notice = translate("评论已发布");
                } else {
                    self.immersive.comments_notice = translate(
                        res.get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("发布失败"),
                    );
                }
            }
        }
        if like_current {
            self.immersive.liked = !self.immersive.liked;
            let res = self.backend.account_action(
                "set_series_like",
                &json!({"series_id": sid, "liked": self.immersive.liked}),
            );
            if res.get("success") != Some(&Value::Bool(true)) {
                self.immersive.notice = translate(
                    res.get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("操作失败"),
                );
                self.toast(self.immersive.notice.clone());
            } else {
                self.toast(translate(if self.immersive.liked {
                    "已点赞"
                } else {
                    "已取消点赞"
                }));
            }
        }
        if fav_current {
            let res = self.backend.local_action(
                "toggle_favorite",
                &json!({"series_id": sid, "title": title}),
            );
            if res.get("success") == Some(&Value::Bool(true)) {
                self.immersive.favorited = res
                    .get("favorite")
                    .and_then(Value::as_bool)
                    .unwrap_or(!self.immersive.favorited);
                self.toast(translate(if self.immersive.favorited {
                    "已收藏"
                } else {
                    "已取消收藏"
                }));
            } else {
                self.toast(translate(
                    res.get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("收藏失败"),
                ));
            }
        }
        if download_current {
            cmds.push(Cmd::OpenSeriesDetail {
                series_id: sid.clone(),
                title: title.clone(),
                episode: None,
            });
        }
        if let Some((sid, title)) = open_detail {
            self.browse.source = "hongguo".into();
            cmds.push(Cmd::OpenSeriesDetail {
                series_id: sid,
                title,
                episode: None,
            });
        }
        if reload {
            self.reload_immersive();
        }
        if self.immersive.show_comments {
            let current_sid = self
                .immersive
                .items
                .get(self.immersive.index as usize)
                .map(|i| jstr(i, "series_id"))
                .unwrap_or_default();
            if !current_sid.is_empty() && self.immersive.details_sid != current_sid {
                self.immersive.details_loading = true;
                self.load_immersive_details(&current_sid);
                ctx.request_repaint();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::DemoBackend;
    use crate::media::MockEngine;
    use crate::pages::translate;
    use crate::util::{ji64, jstr};

    fn demo_app() -> HgGuiApp {
        let mut app = HgGuiApp::new(
            Box::new(DemoBackend::new()),
            Box::new(MockEngine::default()),
        );
        app.announcement.visible = false;
        app.update.notice_visible = false;
        app.smoke_frames = None;
        app
    }

    fn feed_items() -> Vec<Value> {
        vec![
            json!({"series_id": "7400000000000000001", "series_title": "春日来信"}),
            json!({"series_id": "7400000000000000002", "series_title": "春日来信 第二季"}),
        ]
    }

    #[test]
    fn immersive_episode_end_unlocked_advances_to_next_drama_and_records_completion() {
        let mut app = demo_app();
        app.immersive.items = feed_items();
        app.immersive.index = 0;
        app.immersive.episodes = vec![
            json!({"vid": "v1", "vid_index": 1, "locked": false}),
            json!({"vid": "v2", "vid_index": 2, "locked": false}),
        ];
        app.immersive.episode_index = 1;
        app.immersive.duration = 60.0;
        app.immersive.position = 60.0;
        app.immersive.lock_series = false;
        app.immersive.locked = false;

        app.handle_immersive_episode_ended();

        assert_eq!(
            app.immersive.index, 1,
            "unlocked immersive playback advances to the next drama"
        );
        assert_eq!(app.immersive.episode_index, 0);
        let rows = app.backend.history_rows();
        let row = rows
            .iter()
            .find(|row| jstr(row, "series_id") == "7400000000000000001")
            .expect("completion should be persisted");
        assert_eq!(ji64(row, "vid_index", 0), 1);
    }

    #[test]
    fn immersive_episode_end_locked_advances_episodes_then_shows_last_episode_toast() {
        let mut app = demo_app();
        app.immersive.items = feed_items();
        app.immersive.index = 0;
        app.immersive.episodes = vec![
            json!({"vid": "v1", "vid_index": 1, "locked": false}),
            json!({"vid": "v2", "vid_index": 2, "locked": false}),
        ];
        app.immersive.episode_index = 1;
        app.immersive.duration = 60.0;
        app.immersive.position = 60.0;
        app.immersive.lock_series = true;
        app.immersive.locked = false;

        app.handle_immersive_episode_ended();

        assert_eq!(
            app.immersive.index, 0,
            "locked immersive playback must stay on the current drama"
        );
        assert_eq!(app.immersive.episode_index, 2);
        assert_eq!(app.immersive.episode_label, translate("第 2 集"));
        assert!(app.immersive.completion_handled_key.is_empty());

        app.immersive.duration = 60.0;
        app.immersive.position = 60.0;
        app.handle_immersive_episode_ended();

        assert_eq!(app.immersive.index, 0);
        assert_eq!(app.immersive.episode_index, 2);
        let expected = translate("已经是最后一集");
        assert_eq!(app.immersive.gesture_notice, expected);
        assert_eq!(app.toast, expected);

        let rows = app.backend.history_rows();
        let row = rows
            .iter()
            .find(|row| jstr(row, "series_id") == "7400000000000000001")
            .expect("completion should be persisted");
        assert_eq!(ji64(row, "vid_index", 0), 2);
    }

    #[test]
    fn immersive_locked_end_with_locked_episodes_shows_unlock_toast() {
        let mut app = demo_app();
        app.immersive.items = feed_items();
        app.immersive.index = 0;
        app.immersive.episodes = vec![
            json!({"vid": "v1", "vid_index": 1, "locked": false}),
            json!({"vid": "v2", "vid_index": 2, "locked": true}),
        ];
        app.immersive.episode_index = 1;
        app.immersive.duration = 30.0;
        app.immersive.position = 30.0;
        app.immersive.lock_series = true;

        app.handle_immersive_episode_ended();

        assert_eq!(app.immersive.index, 0);
        assert_eq!(app.immersive.episode_index, 1);
        let expected = translate("已播完可播放集数，其余集数需在来源平台解锁");
        assert_eq!(app.immersive.gesture_notice, expected);
        assert_eq!(app.toast, expected);
    }
}
