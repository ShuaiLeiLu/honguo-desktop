//! My Library / Player page: frame texture canvas, picture modes, transport,
//! danmaku/comments, cast, screenshot, enhancement, PiP/window states, merge
//! dialog, series picker, season prompt and confirm dialogs.

use crate::app::{Cmd, HgGuiApp, Page};
use crate::media::{AudioControl, Frame, VideoStream};
use crate::models::{online_quality_label, ONLINE_QUALITY_OPTIONS};
use crate::pages::translate;
use crate::pages::{
    badge, caption, card_frame, chip, muted, primary_button, progress_bar, section_title,
    text_field,
};
use crate::player::{
    picture_mode_hint, picture_mode_label, same_media_url, CleanupReport, ClockSyncAction,
    GroupMovieClipInfo, PlaybackStatus, PlayerState,
};
use crate::theme::Palette;
use crate::util::{
    as_i64_value, format_bytes, format_time, jarr, jbool, ji64, jstr, jstr_at, now_ms,
    truncate_chars,
};
use egui::{Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, TextureOptions, Vec2};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static REQUEST_COUNTER: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_request_id(prefix: &str) -> String {
    let tick = REQUEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{}-{tick}", now_ms())
}

pub(crate) fn is_hongguo_numeric_series(series_id: &str) -> bool {
    let trimmed = series_id.trim();
    (6..=30).contains(&trimmed.len()) && trimmed.bytes().all(|byte| byte.is_ascii_digit())
}

/// Compare cached active media against the next URL, treating empty cache as a
/// miss and delegating non-empty URLs to `same_media_url`.
fn same_cached_media_url(cached: &str, next: &str) -> bool {
    !cached.is_empty() && same_media_url(cached, next)
}

/// Options sent to `merge_action` from the player merge dialog.
pub(crate) fn player_merge_options(delete_sources: bool, merge_danmaku: bool) -> Value {
    json!({
        "deleteSources": delete_sources,
        "mergeDanmaku": merge_danmaku,
    })
}

pub(crate) fn parse_group_size(text: &str) -> Option<usize> {
    let trimmed = text.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let value = trimmed.parse::<usize>().ok()?;
    (value >= 2).then_some(value)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TextExportUiState {
    pub request_id: String,
    pub label: String,
    pub status: String,
    pub done: i64,
    pub total: i64,
    pub percent: i64,
    pub vid_index: Option<i64>,
    pub items: i64,
    pub directory: String,
    pub message: String,
    pub last_poll_ms: i64,
}

impl TextExportUiState {
    pub fn new(request_id: impl Into<String>, label: impl Into<String>, total: i64) -> Self {
        Self {
            request_id: request_id.into(),
            label: label.into(),
            status: "running".into(),
            done: 0,
            total: total.max(0),
            percent: 0,
            vid_index: None,
            items: 0,
            directory: String::new(),
            message: String::new(),
            last_poll_ms: 0,
        }
    }

    pub fn is_active(&self) -> bool {
        matches!(self.status.as_str(), "running" | "paused")
    }

    pub fn apply_status(&mut self, status: &Value) {
        let success = status
            .get("success")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if !success {
            self.status = "error".into();
            let err = jstr(status, "error");
            if !err.is_empty() {
                self.message = err;
            } else if self.message.is_empty() {
                self.message = "导出失败".into();
            }
            return;
        }
        let raw = jstr(status, "status");
        let active = jbool(
            status,
            "active",
            matches!(raw.as_str(), "running" | "paused"),
        );
        let paused = jbool(status, "paused", false) || raw == "paused";
        let cancelled = jbool(status, "cancelled", false) || raw == "cancelled";
        let failed = jbool(status, "failed", false) || raw == "error";
        let next_status = if failed {
            "error"
        } else if cancelled {
            "cancelled"
        } else if paused && active {
            "paused"
        } else if active {
            "running"
        } else {
            "done"
        };
        self.status = next_status.into();
        self.done = ji64(status, "done", self.done);
        self.total = ji64(status, "total", self.total);
        let percent = ji64(
            status,
            "percent",
            if self.total > 0 {
                self.done.saturating_mul(100) / self.total
            } else {
                0
            },
        );
        self.percent = percent.clamp(0, 100);
        self.vid_index = status.get("vidIndex").and_then(|value| {
            let index = as_i64_value(value);
            (index > 0).then_some(index)
        });
        self.items = ji64(status, "items", self.items);
        let directory = jstr(status, "directory");
        if !directory.is_empty() {
            self.directory = directory;
        }
        let error = jstr(status, "error");
        if !error.is_empty() {
            self.message = error;
        }
        if self.status == "done" {
            if self.percent < 100 && self.total > 0 {
                self.percent = 100;
            }
            if self.message.is_empty() {
                self.message = "导出完成".into();
            }
        } else if self.status == "cancelled" {
            if self.message.is_empty() {
                self.message = "已取消弹幕下载".into();
            }
        } else if self.status == "error" && self.message.is_empty() {
            self.message = "导出失败".into();
        }
    }

    pub fn status_label(&self) -> String {
        export_status_label(&self.status)
    }
}

pub(crate) fn export_status_label(status: &str) -> String {
    match status {
        "running" => translate("下载中"),
        "paused" => translate("已暂停"),
        "done" => translate("已完成"),
        "cancelled" => translate("已取消"),
        _ => translate("失败"),
    }
}

pub(crate) fn export_status_default_message(status: &str) -> String {
    match status {
        "cancelled" => translate("已取消弹幕下载"),
        "error" => translate("导出失败"),
        _ => translate("导出完成"),
    }
}

pub struct PlayerUiState {
    pub texture: Option<egui::TextureHandle>,
    pub ambient_texture: Option<egui::TextureHandle>,
    pub texture_aspect: Option<f32>,
    pub texture_frame_ms: i64,
    pub video_stream: Option<Box<dyn VideoStream>>,
    pub video_key: String,
    pub video_media_url: String,
    pub video_rate: f32,
    pub stream_fallback: bool,
    pub last_tick: Instant,
    pub intro_input: String,
    pub outro_input: String,
    pub skip_notice: String,
    pub local_path_input: String,
    pub local_error: String,
    pub audio: Option<Box<dyn AudioControl>>,
    pub audio_key: String,
    pub audio_paused: bool,
    pub merge_message: String,
    pub merge_error: String,
    pub cast_note: String,
    pub last_episode: i64,
    pub last_series: String,
    pub last_saved_ms: i64,
    pub seasons: Vec<Value>,
    pub season_error: String,
    pub controls_alpha: f32,
    pub screenshot_dir_base: Option<String>,
    pub danmaku_panel_wire: bool,
    pub notice: String,
    pub prepare_handle: Option<crate::media::MediaPrepareHandle>,
    pub prepare_key: String,
    pub prepared_local_path: Option<String>,
    pub prepared_keep_key: bool,
    pub last_enhance_mode: String,
    pub last_enhance_strength: f32,
    pub last_ambient_enabled: bool,
    pub player_text_export: Option<TextExportUiState>,
    pub group_movie_pending_id: Option<String>,
    pub group_movie_next_check_ms: i64,
    pub group_series_id: String,
    pub group_drag_value: Option<f32>,
    pub pending_group_seek: Option<(i64, f32)>,
    pub suppress_chapter_record: bool,
}

impl Default for PlayerUiState {
    fn default() -> Self {
        Self {
            texture: None,
            ambient_texture: None,
            texture_aspect: None,
            texture_frame_ms: 0,
            video_stream: None,
            video_key: String::new(),
            video_media_url: String::new(),
            video_rate: 0.0,
            stream_fallback: false,
            last_tick: Instant::now(),
            intro_input: String::new(),
            outro_input: String::new(),
            skip_notice: String::new(),
            local_path_input: String::new(),
            local_error: String::new(),
            audio: None,
            audio_key: String::new(),
            audio_paused: false,
            merge_message: String::new(),
            merge_error: String::new(),
            cast_note: String::new(),
            last_episode: 0,
            last_series: String::new(),
            last_saved_ms: 0,
            seasons: Vec::new(),
            season_error: String::new(),
            controls_alpha: 1.0,
            screenshot_dir_base: None,
            danmaku_panel_wire: false,
            notice: String::new(),
            prepare_handle: None,
            prepare_key: String::new(),
            prepared_local_path: None,
            prepared_keep_key: false,
            last_enhance_mode: String::new(),
            last_enhance_strength: 0.0,
            last_ambient_enabled: false,
            player_text_export: None,
            group_movie_pending_id: None,
            group_movie_next_check_ms: 0,
            group_series_id: String::new(),
            group_drag_value: None,
            pending_group_seek: None,
            suppress_chapter_record: false,
        }
    }
}

impl PlayerUiState {
    pub fn on_new_series(&mut self, player: &PlayerState) {
        self.intro_input = format!("{}", player.skip_intro.max(0.0));
        self.outro_input = format!("{}", player.skip_outro.max(0.0));
        self.skip_notice.clear();
        self.merge_message.clear();
        self.merge_error.clear();
        self.notice.clear();
        self.last_episode = player.current_index;
        self.last_series = player.series_id.clone();
        self.player_text_export = None;
        self.group_movie_pending_id = None;
        self.group_movie_next_check_ms = 0;
        self.group_series_id.clear();
        self.group_drag_value = None;
        self.pending_group_seek = None;
        self.suppress_chapter_record = false;
        self.last_saved_ms = 0;
        self.texture = None;
        self.ambient_texture = None;
        self.texture_aspect = None;
        self.texture_frame_ms = 0;
        self.stop_video_stream();
        self.stop_audio();
        self.cancel_prepare();
    }
    fn cancel_prepare(&mut self) {
        if let Some(handle) = self.prepare_handle.take() {
            handle.cancel();
        }
        self.prepare_key.clear();
        self.prepared_local_path = None;
        self.prepared_keep_key = false;
    }
    fn reset_stream_tracking(&mut self) {
        self.last_enhance_mode.clear();
        self.last_enhance_strength = 0.0;
        self.last_ambient_enabled = false;
    }
    fn stop_video_decoder(&mut self) {
        if let Some(mut stream) = self.video_stream.take() {
            stream.stop();
        }
        self.video_key.clear();
        self.video_media_url.clear();
        self.video_rate = 0.0;
        self.stream_fallback = false;
        self.reset_stream_tracking();
    }
    fn stop_video_stream(&mut self) {
        self.stop_video_decoder();
        self.cancel_prepare();
    }
    fn stop_audio(&mut self) {
        if let Some(mut audio) = self.audio.take() {
            audio.stop();
        }
        self.audio_key.clear();
        self.audio_paused = false;
    }
}

fn parse_skip(text: &str) -> Option<f64> {
    let t = text.trim();
    if t.is_empty() {
        return Some(0.0);
    }
    t.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0 && *v <= 600.0)
}

fn render_player_text_export_card(
    ui: &mut egui::Ui,
    p: &Palette,
    progress: &TextExportUiState,
    pause_toggle: &mut bool,
    cancel: &mut bool,
    close: &mut bool,
    open_folder: &mut Option<String>,
) {
    let (fg, bg) = match progress.status.as_str() {
        "running" => (p.accent_text, p.accent_soft),
        "paused" => (p.warning, p.warning_bg()),
        "done" => (p.success, p.success_bg),
        "error" => (p.danger, p.danger_bg),
        _ => (p.text_secondary, p.inset),
    };
    crate::pages::inset_frame(p).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            badge(ui, p, &progress.status_label(), fg, bg);
            let summary = if progress.is_active() {
                let mut text = format!(
                    "{}{}",
                    translate("弹幕"),
                    translate(&format!("（{}）", progress.label))
                );
                if progress.total > 0 {
                    text.push_str(&format!(
                        " · {} / {} {}",
                        progress.done,
                        progress.total,
                        translate("集")
                    ));
                }
                if let Some(vid_index) = progress.vid_index.filter(|value| *value > 0) {
                    text.push_str(&format!(" · {}", translate(&format!("第 {vid_index} 集"))));
                }
                if progress.items > 0 {
                    text.push_str(&format!(
                        " · {} {} {}",
                        translate("已获取"),
                        progress.items,
                        translate("条")
                    ));
                }
                text
            } else if !progress.message.is_empty() {
                translate(&progress.message)
            } else {
                export_status_default_message(&progress.status)
            };
            caption(ui, p, summary);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if progress.is_active() {
                    if chip(ui, p, &translate("取消"), false).clicked() {
                        *cancel = true;
                    }
                    if chip(
                        ui,
                        p,
                        &translate(if progress.status == "paused" {
                            "继续"
                        } else {
                            "暂停"
                        }),
                        progress.status == "paused",
                    )
                    .clicked()
                    {
                        *pause_toggle = true;
                    }
                } else if chip(ui, p, &translate("关闭"), false).clicked() {
                    *close = true;
                }
            });
        });
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 52.0).max(100.0);
            progress_bar(ui, p, progress.percent as f32 / 100.0, width);
            ui.label(
                egui::RichText::new(format!("{}%", progress.percent.clamp(0, 100)))
                    .size(11.0)
                    .color(p.text_secondary),
            );
        });
        if !progress.directory.is_empty() {
            ui.horizontal_wrapped(|ui| {
                if chip(
                    ui,
                    p,
                    &translate(&format!("保存到：{}", progress.directory)),
                    false,
                )
                .on_hover_text(translate("点击打开保存文件夹"))
                .clicked()
                {
                    *open_folder = Some(progress.directory.clone());
                }
                if chip(ui, p, &translate("打开文件夹"), false).clicked() {
                    *open_folder = Some(progress.directory.clone());
                }
            });
        }
    });
}

impl HgGuiApp {
    fn upload_player_frame(&mut self, ctx: &egui::Context, frame: Frame) {
        let aspect = frame.width as f32 / frame.height.max(1) as f32;
        let image = frame.color_image();
        if let Some(tex) = self.player_ui.texture.as_mut() {
            tex.set(image, TextureOptions::LINEAR);
        } else {
            self.player_ui.texture =
                Some(ctx.load_texture("hg-video-frame", image, TextureOptions::LINEAR));
        }
        self.player_ui.texture_aspect = Some(aspect);
        self.player.frame = Some(frame);
        self.player.last_frame_time_ms = now_ms();
    }

    fn upload_player_ambient(&mut self, ctx: &egui::Context, ambient: Frame) {
        let image = ambient.color_image();
        if let Some(tex) = self.player_ui.ambient_texture.as_mut() {
            tex.set(image, TextureOptions::LINEAR);
        } else {
            self.player_ui.ambient_texture =
                Some(ctx.load_texture("hg-video-ambient", image, TextureOptions::LINEAR));
        }
    }

    /// Poll the non-blocking media preparation handle for the current source.
    fn player_sync_prepare(&mut self, ctx: &egui::Context) {
        let Some(path) = self.player.current_media_path() else {
            if self.player_ui.prepare_handle.is_some() || !self.player_ui.prepare_key.is_empty() {
                self.player_ui.cancel_prepare();
            }
            return;
        };
        let lower = path.to_ascii_lowercase();
        let remote = lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("hongguo-stream://");
        if !remote {
            if !same_cached_media_url(&self.player_ui.prepare_key, &path)
                || self.player_ui.prepare_handle.is_some()
            {
                // Cancel any pending remote preparation left from a previous episode.
                self.player_ui.cancel_prepare();
                self.player_ui.prepare_key = path.clone();
                self.player_ui.prepared_local_path = Some(path);
                self.player_ui.prepared_keep_key = false;
            }
            if self.player.preparing
                || matches!(
                    self.player.status,
                    PlaybackStatus::Loading | PlaybackStatus::Buffering
                )
            {
                self.player.finish_prepare();
            }
            return;
        }
        if !same_cached_media_url(&self.player_ui.prepare_key, &path) {
            self.player_ui.cancel_prepare();
            self.player_ui.prepare_key = path.clone();
            self.player.begin_prepare();
            self.engine.set_network_context(
                &self.player.online_headers,
                self.player.online_decryption_key.as_deref(),
            );
            match self.engine.prepare_media_async(&path) {
                Ok(handle) => {
                    self.player_ui.prepare_handle = Some(handle);
                }
                Err(err) => {
                    self.player.fail_prepare(&err);
                    self.player.notice = translate(&err);
                    ctx.request_repaint();
                    return;
                }
            }
        }
        if let Some(handle) = self.player_ui.prepare_handle.clone() {
            if let Some(result) = handle.try_take() {
                self.player_ui.prepare_handle = None;
                match result {
                    Ok(prepared) => {
                        self.player_ui.prepared_local_path = Some(prepared.local_path);
                        self.player_ui.prepared_keep_key = prepared.keep_key;
                        self.player.finish_prepare();
                        self.player.notice.clear();
                        ctx.request_repaint();
                    }
                    Err(err) => {
                        self.player.fail_prepare(&err);
                        self.player.notice = translate(&err);
                        ctx.request_repaint();
                    }
                }
            } else {
                let progress = handle.progress();
                let label = handle.status_label();
                self.player.update_prepare_progress(progress, &label);
                ctx.request_repaint_after(Duration::from_millis(60));
            }
        }
    }

    fn player_sync_video_stream(&mut self, ctx: &egui::Context, force_restart: bool) {
        let should_stream = self.player.status.is_ready()
            && !self.player.paused
            && self.player.current_media_path().is_some();
        if !should_stream {
            if self.player_ui.video_stream.is_some() {
                self.player_ui.stop_video_decoder();
            }
            return;
        }
        let path = self.player.current_media_path().unwrap_or_default();
        let rate = self.player.rate;
        let key = format!("{path}:{rate:.3}");
        let same_url = same_cached_media_url(&self.player_ui.video_media_url, &path);
        let same_rate = same_url && (self.player_ui.video_rate - rate).abs() < 0.0005;
        let mut restart = force_restart || self.player_ui.video_stream.is_none() || !same_rate;
        if self.player_ui.stream_fallback && same_rate && !force_restart {
            restart = false;
        }
        if restart {
            self.player_ui.stop_video_decoder();
            self.engine.set_network_context(
                &self.player.online_headers,
                self.player.online_decryption_key.as_deref(),
            );
            match self
                .engine
                .start_video_stream(&path, self.player.position, 960, rate)
            {
                Ok(stream) => {
                    self.player_ui.video_stream = Some(stream);
                    self.player_ui.video_key = key;
                    self.player_ui.video_media_url = path;
                    self.player_ui.video_rate = rate;
                    self.player_ui.stream_fallback = false;
                    self.player_ui.reset_stream_tracking();
                }
                Err(_) => {
                    // Engines without continuous decoding (headless tests) fall
                    // back to periodic frame extraction.
                    self.player_ui.video_key = key;
                    self.player_ui.video_media_url = path;
                    self.player_ui.video_rate = rate;
                    self.player_ui.stream_fallback = true;
                    self.player_ui.reset_stream_tracking();
                }
            }
        }
        if self.player_ui.video_stream.is_some() {
            let mode = self.player.enhancement_mode.clone();
            let strength = self.player.enhancement_strength;
            let ambient_enabled = self.player.picture_mode == "ambient";
            let last_mode = self.player_ui.last_enhance_mode.clone();
            let last_strength = self.player_ui.last_enhance_strength;
            let last_ambient = self.player_ui.last_ambient_enabled;
            let fresh_stream = last_mode.is_empty();
            if let Some(stream) = self.player_ui.video_stream.as_ref() {
                if fresh_stream || last_mode != mode || (last_strength - strength).abs() > 0.01 {
                    stream.set_enhancement(&mode, strength);
                }
                if fresh_stream || last_ambient != ambient_enabled {
                    stream.set_ambient_enabled(ambient_enabled);
                }
            }
            self.player_ui.last_enhance_mode = mode;
            self.player_ui.last_enhance_strength = strength;
            self.player_ui.last_ambient_enabled = ambient_enabled;

            let mut newest: Option<(Frame, Option<Frame>, f32)> = None;
            if let Some(stream) = self.player_ui.video_stream.as_mut() {
                while let Some((_seq, frame, ambient, timestamp)) = stream.latest_with_ambient() {
                    newest = Some((frame, ambient, timestamp));
                }
            }
            if let Some((frame, ambient, timestamp)) = newest {
                let action = self.player.apply_frame_clock(timestamp);
                if action == ClockSyncAction::HardResync
                    && self
                        .player
                        .should_restart_audio_for_drift(self.player.clock_drift)
                {
                    self.player_ui.stop_audio();
                }
                self.upload_player_frame(ctx, frame);
                if let Some(ambient) = ambient {
                    self.upload_player_ambient(ctx, ambient);
                }
                ctx.request_repaint();
            }
            ctx.request_repaint_after(Duration::from_millis(30));
        }
    }

    fn player_load_danmaku_and_comments(&mut self) {
        let Some(ep) = self.player.episode().cloned() else {
            return;
        };
        let sid = self.player.series_id.clone();
        let vid = ep.vid.clone();
        if !self.player.danmaku_loaded {
            if self.player.danmaku.source == "comments" {
                if !self.player.comments_loaded {
                    if let Ok(details) = self.backend.public_details(&sid, Some(&vid)) {
                        self.player.update_comments_from_backend(&details);
                    }
                }
                let result = self.backend.danmaku(&sid, &vid, "comments");
                self.player.update_danmaku_from_backend(&result);
                self.player.comment_to_danmaku();
            } else {
                let result = self.backend.danmaku(&sid, &vid, "official");
                self.player.update_danmaku_from_backend(&result);
            }
        }
        if !self.player.comments_loaded {
            if let Ok(details) = self.backend.public_details(&sid, Some(&vid)) {
                self.player.update_comments_from_backend(&details);
            } else {
                self.player.comments_loaded = true;
            }
        }
    }

    fn player_sync_audio(&mut self) {
        if std::env::var("HG_GUI_NO_AUDIO").as_deref() == Ok("1") {
            self.player_ui.stop_audio();
            return;
        }
        let should_play = self.player.status.is_ready()
            && !self.player.paused
            && !self.player.muted
            && self.player.volume > 0.0
            && self.player.current_media_path().is_some();
        if !should_play {
            if self.player_ui.audio.is_some() {
                self.player_ui.stop_audio();
                self.player_ui.audio_paused = true;
            }
            return;
        }
        let path = self.player.current_media_path().unwrap_or_default();
        self.engine.set_network_context(
            &self.player.online_headers,
            self.player.online_decryption_key.as_deref(),
        );
        // Keep one continuous ffplay process per media/rate/volume; restart only
        // after explicit pause/seek/episode transitions (which clear audio_key).
        let key = format!("{}:{:.3}:{:.2}", path, self.player.rate, self.player.volume);
        if self.player_ui.audio.is_none() || self.player_ui.audio_key != key {
            self.player_ui.stop_audio();
            match self.engine.start_audio_at_rate(
                &path,
                self.player.position,
                self.player.volume,
                self.player.muted,
                self.player.rate,
            ) {
                Ok(audio) => {
                    self.player_ui.audio = Some(audio);
                    self.player_ui.audio_key = key;
                    self.player_ui.audio_paused = false;
                }
                Err(err) => {
                    self.player_ui.audio_key.clear();
                    self.player_ui.cast_note = translate(&format!("音频启动失败：{err}"));
                }
            }
        }
    }

    fn player_save_progress(&mut self, force: bool) {
        let now = now_ms();
        if !force && now - self.player_ui.last_saved_ms < 4000 {
            return;
        }
        if self.player.series_id.is_empty() || self.player.current_index <= 0 {
            return;
        }
        let position = self.player.persisted_position();
        let duration = self.player.displayed_duration();
        let ended = duration > 0.0 && position >= duration - 0.5;
        let _ = self.backend.record_playback(
            &self.player.series_id,
            self.player.current_index,
            position as f64,
            duration as f64,
            ended,
        );
        self.player_ui.last_saved_ms = now;
    }

    fn player_export_text_prefs(&self) -> Value {
        let current = self
            .settings_value
            .get("export_text")
            .cloned()
            .unwrap_or_else(|| json!({}));
        json!({
            "danmaku": current.get("danmaku").and_then(Value::as_bool).unwrap_or(false),
            "comments": current.get("comments").and_then(Value::as_bool).unwrap_or(false),
            "reviews": current.get("reviews").and_then(Value::as_bool).unwrap_or(false),
        })
    }

    pub(crate) fn player_export_danmaku_enabled(&self) -> bool {
        self.settings_value
            .get("export_text")
            .and_then(|value| value.get("danmaku"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub(crate) fn set_player_export_danmaku(&mut self, enabled: bool) {
        let mut prefs = self.player_export_text_prefs();
        prefs["danmaku"] = json!(enabled);
        match self
            .backend
            .save_settings(&json!({"export_text": prefs.clone()}))
        {
            Ok(_) => {
                if let Some(obj) = self.settings_value.as_object_mut() {
                    obj.insert("export_text".into(), prefs);
                } else {
                    self.settings_value = json!({"export_text": prefs});
                }
                let message = if enabled {
                    translate("已开启：播放页下载视频时同步下载弹幕")
                } else {
                    translate("已关闭：播放页仅下载视频")
                };
                self.toast(message);
            }
            Err(err) => {
                let message = translate(&format!("弹幕下载设置保存失败：{err}"));
                self.toast(message);
            }
        }
    }

    pub(crate) fn poll_player_text_export(&mut self, ctx: &egui::Context) {
        self.poll_player_text_export_inner(ctx, false);
    }

    pub(crate) fn poll_player_text_export_inner(&mut self, ctx: &egui::Context, force: bool) {
        let Some(progress) = self.player_ui.player_text_export.as_ref() else {
            return;
        };
        if !progress.is_active() {
            return;
        }
        let now = now_ms();
        if !force && progress.last_poll_ms != 0 && now - progress.last_poll_ms < 300 {
            ctx.request_repaint_after(Duration::from_millis(300));
            return;
        }
        let request_id = progress.request_id.clone();
        let was_active = progress.is_active();
        let res = self
            .backend
            .download_action("text_export_status", &json!({"requestId": request_id}));
        let mut final_toast: Option<String> = None;
        if let Some(progress) = self.player_ui.player_text_export.as_mut() {
            if progress.request_id != request_id {
                return;
            }
            progress.apply_status(&res);
            progress.last_poll_ms = now;
            if was_active && !progress.is_active() {
                let message = if progress.message.is_empty() {
                    export_status_default_message(&progress.status)
                } else {
                    translate(&progress.message)
                };
                final_toast = Some(message);
            }
        }
        if let Some(message) = final_toast {
            self.toast(message);
        }
        if self
            .player_ui
            .player_text_export
            .as_ref()
            .map(|progress| progress.is_active())
            .unwrap_or(false)
        {
            ctx.request_repaint_after(Duration::from_millis(300));
        } else {
            ctx.request_repaint();
        }
    }

    pub(crate) fn toggle_player_text_export_pause(&mut self) {
        let Some(progress) = self.player_ui.player_text_export.as_ref() else {
            return;
        };
        if !progress.is_active() {
            return;
        }
        let paused = progress.status == "paused";
        let request_id = progress.request_id.clone();
        let op = if paused {
            "resume_text_export"
        } else {
            "pause_text_export"
        };
        let res = self
            .backend
            .download_action(op, &json!({"requestId": request_id}));
        if res.get("success") == Some(&Value::Bool(true)) {
            if let Some(progress) = self.player_ui.player_text_export.as_mut() {
                if progress.request_id == request_id {
                    progress.status = if paused { "running" } else { "paused" }.into();
                }
            }
        } else {
            let err = jstr(&res, "error");
            let message = if err.is_empty() {
                translate("操作失败")
            } else {
                translate(&err)
            };
            self.toast(message);
        }
    }

    pub(crate) fn cancel_player_text_export(&mut self) {
        let Some(progress) = self.player_ui.player_text_export.as_ref() else {
            return;
        };
        if !progress.is_active() {
            return;
        }
        let request_id = progress.request_id.clone();
        let res = self
            .backend
            .download_action("cancel_text_export", &json!({"requestId": request_id}));
        if res.get("success") == Some(&Value::Bool(true)) {
            if let Some(progress) = self.player_ui.player_text_export.as_mut() {
                if progress.request_id == request_id {
                    progress.status = "cancelled".into();
                    progress.message = "已取消弹幕下载".into();
                    progress.last_poll_ms = 0;
                }
            }
        } else {
            let err = jstr(&res, "error");
            let message = if err.is_empty() {
                translate("取消失败")
            } else {
                translate(&err)
            };
            self.toast(message);
        }
    }

    pub(crate) fn open_player_export_folder(&mut self, dir: impl Into<String>) {
        let dir = dir.into();
        if dir.trim().is_empty() {
            return;
        }
        let res = self
            .backend
            .download_action("open_export_folder", &json!({"dirPath": dir}));
        if res.get("success") != Some(&Value::Bool(true)) {
            let err = jstr(&res, "error");
            let message = if err.is_empty() {
                translate("无法打开文件夹")
            } else {
                translate(&err)
            };
            self.toast(message);
        }
    }

    fn start_player_video_download(&mut self, following: bool) {
        let sid = self.player.series_id.clone();
        let title = self.player.series_title.clone();
        let vid_index = self.player.current_index;
        let quality = self.player.quality.clone();
        let want_danmaku = is_hongguo_numeric_series(&sid) && self.player_export_danmaku_enabled();
        let request_id = want_danmaku.then(|| next_request_id("dm"));
        if let Some(request_id) = request_id.clone() {
            let label = if following {
                translate(&format!("第 {vid_index} 集起"))
            } else {
                translate(&format!("第 {vid_index} 集"))
            };
            let total = if following {
                self.player
                    .episodes
                    .iter()
                    .filter(|ep| ep.vid_index >= vid_index && !ep.locked)
                    .count() as i64
            } else {
                1
            };
            let mut progress = TextExportUiState::new(request_id, label, total);
            if !following {
                progress.vid_index = Some(vid_index);
            }
            self.player_ui.player_text_export = Some(progress);
        }
        let mut args = json!({
            "seriesId": sid,
            "seriesTitle": title,
            "vidIndex": vid_index,
            "quality": quality,
        });
        if let (Some(request_id), true) = (request_id.as_ref(), want_danmaku) {
            args["requestId"] = json!(request_id);
            args["export"] = json!({"danmaku": true});
        }
        let op = if following {
            "download_following"
        } else {
            "download_single"
        };
        let res = self.backend.download_action(op, &args);
        let success = res.get("success") == Some(&Value::Bool(true));
        if !success {
            if let Some(request_id) = request_id.as_ref() {
                if self
                    .player_ui
                    .player_text_export
                    .as_ref()
                    .map(|progress| progress.request_id == *request_id)
                    .unwrap_or(false)
                {
                    self.player_ui.player_text_export = None;
                }
            }
            let err = jstr(&res, "error");
            let message = if err.is_empty() {
                translate(if following {
                    "提交后续剧集失败"
                } else {
                    "加入下载失败"
                })
            } else {
                translate(&err)
            };
            self.toast(message);
            return;
        }
        let export_requested = jbool(&res, "exportRequested", false);
        let returned_id = jstr(&res, "requestId");
        if let Some(request_id) = request_id.as_ref() {
            if export_requested {
                if let Some(progress) = self.player_ui.player_text_export.as_mut() {
                    if progress.request_id == *request_id && !returned_id.is_empty() {
                        progress.request_id = returned_id;
                    }
                }
            } else if self
                .player_ui
                .player_text_export
                .as_ref()
                .map(|progress| progress.request_id == *request_id)
                .unwrap_or(false)
            {
                self.player_ui.player_text_export = None;
            }
        }
        let count = ji64(&res, "count", 0);
        let suffix = if want_danmaku && export_requested {
            "（同步下载弹幕）"
        } else {
            ""
        };
        let message = if following {
            if count > 0 {
                translate(&format!("已将 {count} 集加入下载队列{suffix}"))
            } else if export_requested {
                translate("视频已齐备，正在后台补齐弹幕…")
            } else {
                translate("本集及后续可下载集数已完成或已在队列中")
            }
        } else if count > 0 {
            translate(&format!("第 {vid_index} 集已加入下载队列{suffix}"))
        } else {
            translate(&format!("第 {vid_index} 集已在队列中{suffix}"))
        };
        self.toast(message);
    }

    pub(crate) fn start_player_danmaku_only(
        &mut self,
        targets: Option<Vec<i64>>,
        label: &str,
    ) -> bool {
        let sid = self.player.series_id.clone();
        if !is_hongguo_numeric_series(&sid) {
            return false;
        }
        if self
            .player_ui
            .player_text_export
            .as_ref()
            .map(|progress| progress.is_active())
            .unwrap_or(false)
        {
            return false;
        }
        let targets = targets.unwrap_or_else(|| {
            self.player
                .episodes
                .iter()
                .filter(|ep| !ep.locked)
                .map(|ep| ep.vid_index)
                .collect()
        });
        if targets.is_empty() {
            let message = translate("没有可下载弹幕的分集");
            self.player.toast = message.clone();
            self.player.toast_at_ms = now_ms();
            self.toast(message);
            return false;
        }
        let request_id = next_request_id("dm");
        let total = targets.len() as i64;
        self.player_ui.player_text_export = Some(TextExportUiState::new(
            request_id.clone(),
            translate(label),
            total,
        ));
        let series_title = self.player.series_title.clone();
        let res = self.backend.download_action(
            "export_danmaku_only",
            &json!({
                "seriesId": sid,
                "seriesTitle": series_title,
                "vidIndexes": targets,
                "requestId": request_id,
            }),
        );
        if res.get("success") == Some(&Value::Bool(true)) {
            let count = ji64(&res, "count", total);
            let returned_id = jstr(&res, "requestId");
            if let Some(progress) = self.player_ui.player_text_export.as_mut() {
                if progress.request_id == request_id {
                    progress.total = count;
                    if !returned_id.is_empty() {
                        progress.request_id = returned_id;
                    }
                }
            }
            let message = translate(&format!("正在后台下载{label}弹幕…"));
            self.player.toast = message.clone();
            self.player.toast_at_ms = now_ms();
            self.toast(message);
            true
        } else {
            self.player_ui.player_text_export = None;
            let err = jstr(&res, "error");
            let message = if err.is_empty() {
                translate("弹幕下载提交失败")
            } else {
                translate(&err)
            };
            self.player.toast = message.clone();
            self.player.toast_at_ms = now_ms();
            self.toast(message);
            false
        }
    }

    fn apply_player_group_size(&mut self, size: usize, sid: &str) {
        if self.player.group_movie_url.is_some() || self.player.group_movie_id.is_some() {
            let restore = self.player.group_movie_active();
            self.release_player_group_movie(restore, !self.player.paused);
        }
        self.player.group_size = size;
        self.player.group_draft = if size >= 2 {
            size.to_string()
        } else {
            "10".into()
        };
        let key = format!("hongguo:episode-group:{sid}");
        self.backend.kv_set(&key, Some(&size.to_string()));
        self.player.watched_in_group.clear();
        self.player.group_end_pending = None;
        self.player.group_movie_notice.clear();
        self.player_ui.group_movie_next_check_ms = 0;
        self.player_ui.group_drag_value = None;
        self.player_ui.pending_group_seek = None;
        self.player.drag_position = None;
        self.player_ui.suppress_chapter_record = false;
        self.player_ui.group_series_id = sid.to_string();
    }

    fn load_player_group_size(&mut self) {
        if self.player.series_id.is_empty()
            || self.player_ui.group_series_id == self.player.series_id
        {
            return;
        }
        let sid = self.player.series_id.clone();
        self.player_ui.group_series_id = sid.clone();
        let key = format!("hongguo:episode-group:{sid}");
        let stored = self.backend.kv_get(&key);
        let size = match stored.as_deref() {
            Some(raw) => raw
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|value| *value >= 2)
                .unwrap_or(0),
            None => {
                if self.player.group_size >= 2 {
                    self.player.group_size
                } else {
                    0
                }
            }
        };
        self.player.group_size = size;
        if stored.is_some() {
            self.player.group_draft = if size >= 2 {
                size.to_string()
            } else {
                "10".into()
            };
        } else if self.player.group_draft.trim().is_empty() {
            self.player.group_draft = "10".into();
        }
        self.player_ui.group_drag_value = None;
        self.player_ui.pending_group_seek = None;
        self.player_ui.group_movie_pending_id = None;
        self.player.watched_in_group.clear();
        self.player.group_end_pending = None;
        self.player.drag_position = None;
    }

    fn release_player_group_movie(&mut self, restore_episode: bool, autoplay: bool) -> f64 {
        let was_movie = self.player.group_movie_active();
        let (id, local) = self.player.release_group_movie_state();
        self.player_ui.group_movie_pending_id = None;
        let mut freed = 0.0;
        if let Some(id) = id.filter(|id| !id.is_empty()) {
            let res = self
                .backend
                .desktop_action("release_group_movie", &json!({"id": id}));
            freed = res.get("freed").and_then(Value::as_f64).unwrap_or(0.0);
        }
        if restore_episode && was_movie {
            self.player.position = local;
            self.player.duration = self.player.episode().map(|ep| ep.duration).unwrap_or(0.0);
            self.player.status = PlaybackStatus::Idle;
            self.player.error.clear();
            self.player.notice.clear();
            self.player.intro_seek_applied = true;
            self.player_ui.stop_video_stream();
            self.player_ui.stop_audio();
            self.player_ui.last_episode = self.player.current_index;
            self.ensure_current_media_resolved(autoplay && !self.player.paused);
            self.player_sync_audio();
        } else if was_movie {
            self.player.duration = self.player.episode().map(|ep| ep.duration).unwrap_or(0.0);
        }
        freed
    }

    fn player_change_episode_explicit(&mut self, target: i64) -> bool {
        if self.player.group_movie_active() {
            if let Some(clip) = self
                .player
                .group_movie_clips
                .iter()
                .find(|clip| clip.index == target)
                .cloned()
            {
                if self.player.current_index == target {
                    self.player.seek_displayed(0.0);
                } else {
                    self.player.current_index = target;
                    self.player.target_vid_index = target;
                    self.player.position = clip.start;
                    self.player.duration = self.player.group_movie_total_duration();
                    self.player.intro_seek_applied = true;
                    self.player.outro_triggered = false;
                    self.player.last_frame_at = -1.0;
                    self.player.danmaku_loaded = false;
                    self.player.comments_loaded = false;
                    self.player.danmaku_items.clear();
                    self.player.comment_items.clear();
                    self.player_ui.last_episode = target;
                    self.player_ui.stop_video_stream();
                    self.player_ui.stop_audio();
                }
                self.player_ui.pending_group_seek = None;
                return true;
            }
            self.release_player_group_movie(false, false);
        }
        let ok = self.player.change_episode(target);
        if ok {
            self.player_ui.last_episode = 0;
            self.player_ui.stop_video_stream();
            self.player_ui.stop_audio();
        }
        ok
    }

    fn apply_player_group_seek(&mut self, raw_value: f32) {
        let Some((target, part)) = self.player.resolve_group_seek_value(raw_value) else {
            return;
        };
        self.player_ui.group_drag_value = None;
        self.player_ui.suppress_chapter_record = true;
        if let Some(clip) = self
            .player
            .group_movie_clips
            .iter()
            .find(|clip| clip.index == target.vid_index)
            .cloned()
        {
            let local =
                (clip.duration * part.clamp(0.0, 1.0)).clamp(0.0, (clip.duration - 0.01).max(0.0));
            if self.player.current_index != target.vid_index {
                let old_vid = self
                    .player
                    .episode()
                    .map(|ep| ep.vid.clone())
                    .unwrap_or_default();
                if self.player.auto_delete && !old_vid.is_empty() {
                    self.player
                        .record_watched_in_group(self.player.current_index, &old_vid);
                }
                self.player.current_index = target.vid_index;
                self.player.target_vid_index = target.vid_index;
                self.player.danmaku_loaded = false;
                self.player.comments_loaded = false;
                self.player.danmaku_items.clear();
                self.player.comment_items.clear();
                self.player_ui.last_episode = target.vid_index;
            }
            self.player.seek(clip.start + local);
            self.player_ui.stop_video_stream();
            self.player_ui.stop_audio();
            self.player_sync_audio();
            return;
        }
        if target.vid_index == self.player.current_index {
            let duration = self.player.duration;
            self.player.seek(duration * part.clamp(0.0, 1.0));
            self.player_ui.stop_video_stream();
            self.player_ui.stop_audio();
            self.player_sync_audio();
            return;
        }
        if self.player.group_movie_active() {
            self.release_player_group_movie(false, false);
        }
        if self.player_change_episode_explicit(target.vid_index) {
            self.player_ui.pending_group_seek = Some((target.vid_index, part.clamp(0.0, 1.0)));
        }
    }

    fn player_apply_pending_group_seek(&mut self) {
        let Some((index, part)) = self.player_ui.pending_group_seek else {
            return;
        };
        if self.player.current_index != index {
            self.player_ui.pending_group_seek = None;
            return;
        }
        if self.player.status.is_ready() || self.player.duration > 0.0 {
            let duration = self.player.displayed_duration();
            if duration > 0.0 {
                let local =
                    (duration * part.clamp(0.0, 1.0)).clamp(0.0, (duration - 0.01).max(0.0));
                self.player.seek_displayed(local);
                self.player.intro_seek_applied = true;
                self.player_ui.pending_group_seek = None;
                self.player_ui.stop_video_stream();
                self.player_ui.stop_audio();
                self.player_sync_audio();
            }
        }
    }

    fn handle_player_group_end(&mut self, group_number: usize, sid: &str) {
        self.player_ui.group_movie_pending_id = None;
        if !self.player.auto_delete {
            return;
        }
        let still_in_movie = self.player.group_movie_active();
        let freed_movie = self.release_player_group_movie(still_in_movie, false);
        let watched: Vec<(i64, String)> = self
            .player
            .watched_in_group
            .iter()
            .map(|(index, vid)| (*index, vid.clone()))
            .collect();
        let mut completed: Vec<i64> = Vec::new();
        for episode in &self.player.episodes {
            if watched
                .iter()
                .any(|(index, vid)| *index == episode.vid_index && *vid == episode.vid)
            {
                completed.push(episode.vid_index);
            }
        }
        let mut task_ids: Vec<String> = Vec::new();
        if !completed.is_empty() {
            for task in self.backend.download_tasks() {
                if jstr(&task, "status") != "completed" {
                    continue;
                }
                let info = task.get("hongguoInfo").cloned().unwrap_or(Value::Null);
                let task_sid = jstr_at(&info, "series_id").unwrap_or_default();
                let task_sid = if task_sid.is_empty() {
                    jstr(&task, "series_id")
                } else {
                    task_sid
                };
                let task_vid = jstr_at(&info, "vid").unwrap_or_default();
                let task_vid = if task_vid.is_empty() {
                    jstr(&task, "vid")
                } else {
                    task_vid
                };
                let task_index = info
                    .get("vid_index")
                    .map(as_i64_value)
                    .unwrap_or_else(|| ji64(&task, "vid_index", 0));
                if task_sid == sid && completed.contains(&task_index) {
                    let vid_ok = task_vid.is_empty()
                        || watched.iter().any(|(index, vid)| {
                            *index == task_index && (*vid == task_vid || vid.is_empty())
                        });
                    if vid_ok {
                        let id = jstr(&task, "id");
                        if !id.is_empty() {
                            task_ids.push(id);
                        }
                    }
                }
            }
        }
        let mut freed_tasks = 0.0;
        let mut removed_count = 0i64;
        let mut failure = String::new();
        if !task_ids.is_empty() {
            let res = self
                .backend
                .download_action("delete", &json!({"ids": task_ids, "deleteFiles": true}));
            if res.get("success") == Some(&Value::Bool(true)) {
                removed_count = ji64(&res, "count", 0);
                freed_tasks = res.get("freed").and_then(Value::as_f64).unwrap_or(0.0);
            } else {
                failure = jstr(&res, "error");
                if failure.is_empty() {
                    failure = translate("清理失败，请在剧库中重试");
                }
            }
        }
        let total_freed = freed_movie.max(0.0) + freed_tasks.max(0.0);
        let size_text = if removed_count > 0 || total_freed > 0.0 {
            translate(&format!("已释放 {}", format_bytes(total_freed)))
        } else {
            translate("没有可释放的原集缓存")
        };
        let label = translate(&format!("第 {} 大集 · {}", group_number, size_text));
        let mut notes: Vec<String> = Vec::new();
        if freed_movie > 0.0 {
            notes.push(translate(&format!(
                "另释放拼接临时文件 {}",
                format_bytes(freed_movie)
            )));
        }
        if !failure.is_empty() {
            notes.push(translate(&failure));
        }
        self.player.cleanup_report = Some(CleanupReport {
            sid: sid.to_string(),
            label,
            note: notes.join(" · "),
            failed: !failure.is_empty(),
        });
        self.player.watched_in_group.clear();
        self.player.group_end_pending = None;
    }

    fn player_handle_movie_error(&mut self) {
        if self.player.group_movie_url.is_none() {
            return;
        }
        if !matches!(self.player.status, PlaybackStatus::Error(_)) {
            return;
        }
        self.release_player_group_movie(true, !self.player.paused);
        self.player_ui.group_movie_next_check_ms = now_ms() + 15_000;
        let message = translate("连续音画读取失败，已切回原集");
        self.player.toast = message.clone();
        self.player.toast_at_ms = now_ms();
        self.toast(message);
    }

    fn player_maybe_prepare_group_movie(&mut self, ctx: &egui::Context) {
        if self.player.group_size < 2
            || !self.player.cache_next
            || self.player.group_movie_url.is_some()
            || self.player.group_movie_id.is_some()
            || self.player_ui.group_movie_pending_id.is_some()
            || !self.player.status.is_ready()
        {
            return;
        }
        if !is_hongguo_numeric_series(&self.player.series_id) {
            return;
        }
        let Some(grouping) = self.player.grouping() else {
            return;
        };
        let Some(group) = grouping.groups.get(grouping.active_index).cloned() else {
            return;
        };
        if group.playable.len() < 2 {
            return;
        }
        let now = now_ms();
        if now < self.player_ui.group_movie_next_check_ms {
            return;
        }
        let parts_eps: Vec<(i64, String)> = group
            .playable
            .iter()
            .take(24)
            .map(|episode| (episode.vid_index, episode.vid.clone()))
            .collect();
        if parts_eps.len() < 2 {
            return;
        }
        let valid_parts = parts_eps.iter().all(|(index, vid)| {
            !vid.is_empty()
                && vid.len() <= 30
                && vid
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
                && self
                    .player
                    .episodes
                    .iter()
                    .any(|episode| episode.vid_index == *index)
        });
        if !valid_parts {
            return;
        }
        let tasks = self.backend.download_tasks();
        let sid_now = self.player.series_id.clone();
        let tasks_ready = parts_eps.iter().all(|(index, vid)| {
            tasks.iter().any(|task| {
                if jstr(task, "status") != "completed" {
                    return false;
                }
                let info = task.get("hongguoInfo").cloned().unwrap_or(Value::Null);
                let task_sid = jstr_at(&info, "series_id").unwrap_or_default();
                let task_sid = if task_sid.is_empty() {
                    jstr(task, "series_id")
                } else {
                    task_sid
                };
                let task_vid = jstr_at(&info, "vid").unwrap_or_default();
                let task_vid = if task_vid.is_empty() {
                    jstr(task, "vid")
                } else {
                    task_vid
                };
                let task_index = info
                    .get("vid_index")
                    .map(as_i64_value)
                    .unwrap_or_else(|| ji64(task, "vid_index", 0));
                task_sid == sid_now
                    && task_index == *index
                    && (task_vid.is_empty() || task_vid == *vid)
            })
        });
        let episodes_ready = parts_eps.iter().all(|(index, _)| {
            self.player
                .episodes
                .iter()
                .find(|episode| episode.vid_index == *index)
                .map(|episode| episode.downloaded || episode.local_path.is_some())
                .unwrap_or(false)
        });
        if !tasks_ready && !episodes_ready {
            return;
        }
        let request_id = format!(
            "group-{}-{}-{}",
            self.player.series_id,
            group.number,
            next_request_id("g")
        );
        let request_id: String = request_id
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-')
            .take(80)
            .collect();
        self.player_ui.group_movie_pending_id = Some(request_id.clone());
        self.player.group_movie_notice = translate("正在拼接音画");
        let parts: Vec<Value> = parts_eps
            .iter()
            .map(|(index, vid)| json!({"index": index, "vid": vid}))
            .collect();
        let series_id = self.player.series_id.clone();
        let res = self.backend.desktop_action(
            "prepare_group_movie",
            &json!({
                "requestId": request_id,
                "seriesId": series_id,
                "parts": parts,
            }),
        );
        if self.player_ui.group_movie_pending_id.as_deref() != Some(request_id.as_str()) {
            return;
        }
        self.player_ui.group_movie_pending_id = None;
        let success = res.get("success") == Some(&Value::Bool(true));
        let waiting = jbool(&res, "waiting", false);
        if success && !jstr(&res, "url").is_empty() {
            let clips: Vec<GroupMovieClipInfo> = jarr(&res, "clips")
                .into_iter()
                .map(|clip| GroupMovieClipInfo {
                    index: ji64(&clip, "index", 0),
                    vid: jstr(&clip, "vid"),
                    start: clip.get("start").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                    duration: clip.get("duration").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                })
                .collect();
            if clips.len() == parts_eps.len() && clips.iter().all(|clip| clip.index > 0) {
                let url = jstr(&res, "url");
                self.player.apply_group_movie(&request_id, &url, clips);
                self.player_ui.stop_video_stream();
                self.player_ui.stop_audio();
                self.player_ui.prepare_key.clear();
                self.player_ui.prepared_local_path = None;
                self.player_ui.last_episode = self.player.current_index;
                if self
                    .player
                    .apply_probe_result(&mut *self.engine, &url)
                    .is_ok()
                {
                    self.player.notice.clear();
                    self.player_sync_audio();
                }
                self.player.group_movie_notice = translate("连续音画已就绪");
                ctx.request_repaint();
            } else {
                let _ = self
                    .backend
                    .desktop_action("release_group_movie", &json!({"id": request_id}));
                self.player.group_movie_notice = translate("已回退到分集播放");
                self.player_ui.group_movie_next_check_ms = now + 15_000;
            }
        } else if waiting {
            self.player.group_movie_notice.clear();
            self.player_ui.group_movie_next_check_ms = now + 1_500;
        } else if jbool(&res, "cancelled", false) {
            self.player.group_movie_notice.clear();
            self.player_ui.group_movie_next_check_ms = now + 15_000;
        } else {
            let _ = self
                .backend
                .desktop_action("release_group_movie", &json!({"id": request_id}));
            self.player.group_movie_notice = translate("已回退到分集播放");
            self.player_ui.group_movie_next_check_ms = now + 15_000;
        }
    }

    /// Draw the independent OS-level picture-in-picture window using egui's
    /// immediate viewport API. Returns true when the user requested to close
    /// the floating window (restoring main-window playback).
    fn draw_player_floating_viewport(&mut self, ctx: &egui::Context, p: &Palette) -> bool {
        let mut exited = false;
        let builder = egui::ViewportBuilder::default()
            .with_title(translate("画中画小窗"))
            .with_inner_size([360.0, 600.0])
            .with_min_inner_size([240.0, 200.0])
            .with_always_on_top()
            .with_resizable(true);
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("hg-pip-floating-window"),
            builder,
            |viewport_ctx, _class| {
                let close_requested = viewport_ctx.input(|i| i.viewport().close_requested());
                let escape = viewport_ctx.input(|i| i.key_pressed(egui::Key::Escape));
                if close_requested || escape {
                    self.player.floating = false;
                    self.player.native_pip = false;
                    exited = true;
                    return;
                }
                let wants_exit = egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(Color32::from_rgb(16, 15, 14)))
                    .show(viewport_ctx, |ui| self.draw_pip_window_contents(ui, p))
                    .inner;
                if wants_exit {
                    self.player.floating = false;
                    self.player.native_pip = false;
                    exited = true;
                }
            },
        );
        exited
    }

    fn draw_pip_window_contents(&mut self, ui: &mut egui::Ui, p: &Palette) -> bool {
        let mut exit = false;
        let avail_w = ui.available_width();
        let avail_h = ui.available_height();
        let controls_h = 92.0;
        let video_h = (avail_h - controls_h).max(80.0);
        let (video_rect, video_resp) =
            ui.allocate_exact_size(Vec2::new(avail_w.max(40.0), video_h), Sense::click());
        let painter = ui.painter_at(video_rect);
        painter.rect_filled(
            video_rect,
            CornerRadius::same(10),
            Color32::from_rgb(6, 6, 6),
        );
        if let Some(texture) = self.player_ui.texture.clone() {
            let aspect = self
                .player_ui
                .texture_aspect
                .unwrap_or_else(|| {
                    let iw = self.player.media_info.width.max(1) as f32;
                    let ih = self.player.media_info.height.max(1) as f32;
                    (iw / ih).max(0.1)
                })
                .max(0.1);
            let canvas = video_rect.shrink(2.0);
            let canvas_aspect = canvas.width() / canvas.height().max(1.0);
            let (w, h) = if aspect > canvas_aspect {
                (canvas.width(), canvas.width() / aspect)
            } else {
                (canvas.height() * aspect, canvas.height())
            };
            let target = Rect::from_center_size(canvas.center(), Vec2::new(w, h));
            painter.image(
                texture.id(),
                target,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            let title = if self.player.series_title.is_empty() {
                translate("我的剧库")
            } else {
                translate(&format!(
                    "{} · 第 {} 集",
                    self.player.series_title, self.player.current_index
                ))
            };
            painter.text(
                video_rect.center() - Vec2::new(0.0, 14.0),
                egui::Align2::CENTER_CENTER,
                truncate_chars(&title, 22),
                FontId::proportional(16.0),
                Color32::from_rgb(230, 226, 220),
            );
            painter.text(
                video_rect.center() + Vec2::new(0.0, 14.0),
                egui::Align2::CENTER_CENTER,
                translate(&self.player.prepare_status_label()),
                FontId::proportional(12.0),
                Color32::from_rgb(170, 165, 158),
            );
        }
        if video_resp.clicked() && self.player.status.is_ready() {
            self.player.toggle_play();
            if self.player.paused {
                self.player_ui.stop_audio();
            }
            ui.ctx().request_repaint();
        }
        ui.add_space(4.0);
        let duration = self.player.displayed_duration().max(0.0);
        let max = duration.max(0.01);
        let mut seek_val = self
            .player
            .drag_position
            .unwrap_or(self.player.displayed_position())
            .clamp(0.0, max);
        let resp = ui.add_sized(
            [ui.available_width().max(40.0), 16.0],
            egui::Slider::new(&mut seek_val, 0.0..=max)
                .show_value(false)
                .trailing_fill(true),
        );
        if resp.dragged() {
            self.player.drag_position = Some(seek_val);
        }
        if resp.drag_stopped() || resp.changed() && self.player.drag_position.is_none() {
            self.player.seek_displayed(seek_val);
            self.player_ui.stop_audio();
            self.player_ui.stop_video_stream();
        }
        if resp.drag_stopped() {
            self.player.drag_position = None;
        }
        ui.horizontal_wrapped(|ui| {
            if chip(ui, p, "⏮", false)
                .on_hover_text(translate("上一集"))
                .clicked()
                && self.player.prev_episode()
            {
                self.player_ui.last_episode = 0;
                self.player_ui.stop_audio();
                self.player_ui.stop_video_stream();
            }
            let play_label = if self.player.paused { "▶" } else { "❚❚" };
            if primary_button(ui, p, play_label).clicked() {
                self.player.toggle_play();
                if self.player.paused {
                    self.player_ui.stop_audio();
                }
            }
            if chip(ui, p, "⏭", false)
                .on_hover_text(translate("下一集"))
                .clicked()
                && self.player.next_episode()
            {
                self.player_ui.last_episode = 0;
                self.player_ui.stop_audio();
                self.player_ui.stop_video_stream();
            }
            caption(
                ui,
                p,
                format!(
                    "{} / {}",
                    format_time(self.player.displayed_position()),
                    format_time(duration)
                ),
            );
            if chip(ui, p, "收回主窗口", false).clicked() {
                exit = true;
            }
        });
        exit
    }

    fn draw_player_canvas(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        ctx: &egui::Context,
        cmds: &mut Vec<Cmd>,
    ) {
        if self.player.floating {
            let stage_h = 240.0;
            let wanted = Vec2::new(ui.available_width(), stage_h);
            let (rect, _response) = ui.allocate_exact_size(wanted, Sense::hover());
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, CornerRadius::same(12), Color32::from_rgb(18, 17, 16));
            painter.text(
                rect.center() - Vec2::new(0.0, 22.0),
                egui::Align2::CENTER_CENTER,
                translate("画中画悬浮窗播放中"),
                FontId::proportional(18.0),
                Color32::from_rgb(232, 228, 222),
            );
            let sub = if self.player.series_title.is_empty() {
                translate("我的剧库")
            } else {
                translate(&format!(
                    "{} · 第 {} 集",
                    self.player.series_title, self.player.current_index
                ))
            };
            painter.text(
                rect.center() + Vec2::new(0.0, 4.0),
                egui::Align2::CENTER_CENTER,
                truncate_chars(&sub, 32),
                FontId::proportional(12.5),
                Color32::from_rgb(170, 165, 158),
            );
            let button_rect = Rect::from_center_size(
                rect.center() + Vec2::new(0.0, 38.0),
                Vec2::new(150.0, 32.0),
            );
            let response = ui.put(
                button_rect,
                egui::Button::new(
                    egui::RichText::new(translate("收回主窗口")).color(p.accent_text),
                )
                .fill(p.accent_soft)
                .stroke(Stroke::new(1.0_f32, p.accent_border)),
            );
            if response.clicked() {
                self.player.floating = false;
                self.player.native_pip = false;
                self.apply_floating_viewport(ctx);
            }
            return;
        }
        let fullscreen_like = self.player.fullscreen || self.player.window_fill;
        let stage_h = if fullscreen_like {
            (ui.available_height() - 110.0).clamp(360.0, 760.0)
        } else {
            (ui.available_width() * 9.0 / 16.0).clamp(260.0, 540.0)
        };
        let wanted = Vec2::new(ui.available_width(), stage_h);
        let (rect, response) = ui.allocate_exact_size(wanted, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(12), Color32::from_rgb(12, 12, 12));

        // Frame texture or deterministic fallback stage.
        let mut image_rect = rect;
        let has_texture = self.player_ui.texture.is_some();
        if let Some(texture) = self.player_ui.texture.clone() {
            let iw = self.player.media_info.width.max(1) as f32;
            let ih = self.player.media_info.height.max(1) as f32;
            let aspect = self
                .player_ui
                .texture_aspect
                .unwrap_or((iw / ih).max(0.1))
                .max(0.1);
            let canvas = rect.shrink(4.0);
            let mode = self.player.picture_mode.as_str();
            let (target, uv) = match mode {
                "cover" => {
                    let canvas_aspect = canvas.width() / canvas.height().max(1.0);
                    if aspect > canvas_aspect {
                        let frac = canvas_aspect / aspect;
                        (
                            canvas,
                            Rect::from_min_max(
                                Pos2::new((1.0 - frac) / 2.0, 0.0),
                                Pos2::new(1.0 - (1.0 - frac) / 2.0, 1.0),
                            ),
                        )
                    } else {
                        let frac = aspect / canvas_aspect;
                        (
                            canvas,
                            Rect::from_min_max(
                                Pos2::new(0.0, (1.0 - frac) / 2.0),
                                Pos2::new(1.0, 1.0 - (1.0 - frac) / 2.0),
                            ),
                        )
                    }
                }
                "stretch" => (canvas, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0))),
                "width" => {
                    let w = canvas.width();
                    let h = (w / aspect).max(canvas.height());
                    let crop_top = ((h - canvas.height()) / 2.0).max(0.0) / h;
                    let hfrac = (canvas.height() / h).min(1.0);
                    let r = Rect::from_center_size(rect.center(), Vec2::new(w, h));
                    (
                        r,
                        Rect::from_min_max(
                            Pos2::new(0.0, crop_top),
                            Pos2::new(1.0, crop_top + hfrac),
                        ),
                    )
                }
                "ambient" => {
                    // Real blurred backdrop from the same decoded frame.
                    let full_uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
                    let backdrop_id = self
                        .player_ui
                        .ambient_texture
                        .as_ref()
                        .map(|t| t.id())
                        .unwrap_or(texture.id());
                    painter.image(
                        backdrop_id,
                        canvas,
                        full_uv,
                        Color32::from_rgba_unmultiplied(230, 220, 220, 190),
                    );
                    let canvas_aspect = canvas.width() / canvas.height().max(1.0);
                    let (w, h) = if aspect > canvas_aspect {
                        (canvas.width(), canvas.width() / aspect)
                    } else {
                        (canvas.height() * aspect, canvas.height())
                    };
                    (
                        Rect::from_center_size(canvas.center(), Vec2::new(w, h)),
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    )
                }
                _ => {
                    let canvas_aspect = canvas.width() / canvas.height().max(1.0);
                    let (w, h) = if aspect > canvas_aspect {
                        (canvas.width(), canvas.width() / aspect)
                    } else {
                        (canvas.height() * aspect, canvas.height())
                    };
                    (
                        Rect::from_center_size(canvas.center(), Vec2::new(w, h)),
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    )
                }
            };
            image_rect = target;
            painter.image(texture.id(), target, uv, Color32::WHITE);
        } else {
            // Idle/loading stage shown until real decoded frames arrive.
            let base = Color32::from_rgb(24, 22, 21);
            painter.rect_filled(rect, CornerRadius::same(12), base);
            let title = if self.player.series_title.is_empty() {
                translate("我的剧库")
            } else {
                translate(&format!(
                    "{} · 第 {} 集",
                    self.player.series_title, self.player.current_index
                ))
            };
            painter.text(
                rect.center() - Vec2::new(0.0, 18.0),
                egui::Align2::CENTER_CENTER,
                truncate_chars(&title, 28),
                FontId::proportional(20.0),
                Color32::from_rgb(230, 226, 220),
            );
            let sub = match &self.player.status {
                PlaybackStatus::Ready => translate(&format!(
                    "{} · {}",
                    translate(&self.player.quality_label(false)),
                    translate(&self.player.video_size())
                )),
                PlaybackStatus::Loading => translate("正在加载媒体…"),
                PlaybackStatus::Buffering => translate("缓冲中…"),
                PlaybackStatus::Error(e) => translate(&format!("播放失败：{e}")),
                PlaybackStatus::Idle => translate("等待播放：加载视频后显示解码画面"),
            };
            painter.text(
                rect.center() + Vec2::new(0.0, 10.0),
                egui::Align2::CENTER_CENTER,
                sub,
                FontId::proportional(12.5),
                Color32::from_rgb(170, 165, 158),
            );
            if self.player.local_path.is_none() {
                painter.text(
                    rect.center() + Vec2::new(0.0, 34.0),
                    egui::Align2::CENTER_CENTER,
                    translate(picture_mode_hint(&self.player.picture_mode)),
                    FontId::proportional(11.0),
                    Color32::from_rgb(130, 125, 118),
                );
            }
        }

        // Live non-blocking buffering/preparation progress overlay on stage.
        if self.player.preparing
            || matches!(
                self.player.status,
                PlaybackStatus::Loading | PlaybackStatus::Buffering
            )
        {
            let pct = self.player.buffering_progress.clamp(0.0, 1.0);
            let label = translate(&self.player.prepare_status_label());
            painter.text(
                rect.center() + Vec2::new(0.0, 42.0),
                egui::Align2::CENTER_CENTER,
                label,
                FontId::proportional(12.5),
                Color32::from_rgb(200, 195, 188),
            );
            let bar = Rect::from_min_size(
                Pos2::new(rect.left() + 32.0, rect.bottom() - 22.0),
                Vec2::new((rect.width() - 64.0).max(40.0), 5.0),
            );
            painter.rect_filled(bar, CornerRadius::same(3), Color32::from_white_alpha(45));
            if pct > 0.0 {
                let fill = Rect::from_min_size(bar.min, Vec2::new(bar.width() * pct, bar.height()));
                painter.rect_filled(fill, CornerRadius::same(3), p.accent);
            }
        }

        // Danmaku overlay inside the stage.
        if self.player.danmaku.enabled && self.player.status.is_ready() {
            let active: Vec<(String, String, f32)> = self
                .player
                .active_danmaku()
                .into_iter()
                .map(|d| (d.content.clone(), d.color.clone(), d.time))
                .collect();
            let area_h = rect.height() * self.player.danmaku.area_fraction();
            let alpha = (self.player.danmaku.opacity.clamp(0.0, 100.0) * 2.55) as u8;
            for (i, (content, color, time)) in active.iter().enumerate() {
                let lane = i % 6;
                let y = rect.min.y + 30.0 + lane as f32 * (self.player.danmaku.font_size + 8.0);
                if y > rect.min.y + area_h.max(40.0) {
                    continue;
                }
                let progress = ((self.player.position - *time)
                    * self.player.danmaku.speed.max(0.3))
                .clamp(0.0, 4.0)
                    / 4.0;
                let is_static = self.player.danmaku.motion_mode == "static";
                let x = if is_static {
                    rect.min.x + (rect.width() * (0.08 + 0.13 * (i % 6) as f32))
                } else {
                    rect.max.x - progress * (rect.width() + 160.0) + 20.0
                };
                let col = parse_hex_color(color).unwrap_or(Color32::WHITE);
                let col = Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), alpha);
                painter.text(
                    Pos2::new(x, y),
                    egui::Align2::LEFT_CENTER,
                    content,
                    FontId::proportional(self.player.danmaku.font_size.clamp(12.0, 40.0)),
                    col,
                );
            }
        }
        if self.player.lights_dimmed {
            painter.rect_filled(rect, CornerRadius::same(12), Color32::from_black_alpha(225));
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                translate("关灯模式 · 1 秒后自动隐藏控制，点击左上角开关灯返回"),
                FontId::proportional(13.0),
                Color32::from_rgba_unmultiplied(255, 255, 255, 160),
            );
        }
        if self.player.window_fill {
            badge(ui, p, &translate("铺满窗口"), p.accent_text, p.accent_soft);
        }
        if self.player.fullscreen {
            badge(ui, p, &translate("全屏"), p.accent_text, p.accent_soft);
        }
        // Click canvas: pause/play (when ready); double click toggles fullscreen.
        if response.clicked() && self.player.status.is_ready() && !self.player.lights_dimmed {
            self.player.toggle_play();
        }
        if response.double_clicked() {
            self.player.toggle_fullscreen();
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.player.fullscreen));
        }
        if self.player.episode().is_none()
            || self.player.toast_at_ms > 0 && now_ms() - self.player.toast_at_ms < 2200
        {
            let _ = cmds;
        }
        let _ = image_rect;
        let _ = has_texture;
    }

    /// Toggle autoplay from the player keyboard shortcut. Returns `false`
    /// without changing state when invoked from immersive mode.
    pub(crate) fn toggle_player_auto_next_shortcut(&mut self, immersive: bool) -> bool {
        if immersive {
            return false;
        }
        self.player.auto_next = !self.player.auto_next;
        let message = translate(if self.player.auto_next {
            "已开启自动连播"
        } else {
            "已关闭自动连播"
        });
        self.player.toast = message;
        self.player.toast_at_ms = now_ms();
        true
    }

    pub(crate) fn player_page(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        p: &Palette,
        cmds: &mut Vec<Cmd>,
    ) {
        if self.player.series_id.is_empty() {
            self.player_empty_library(ui, ctx, p, cmds);
            return;
        }
        if self.page == Page::Player
            && !ctx.wants_keyboard_input()
            && ctx.input(|i| i.key_pressed(egui::Key::A))
        {
            // `handle_player_shortcuts` already toggled `auto_next` earlier this
            // frame; undo and re-apply through the shared helper so the toast
            // wording matches v10.2.6.
            self.player.auto_next = !self.player.auto_next;
            self.toggle_player_auto_next_shortcut(false);
        }
        if let Some(id) = self.player.pending_release_movie_id.take() {
            if !id.is_empty() {
                let _ = self
                    .backend
                    .desktop_action("release_group_movie", &json!({"id": id}));
            }
        }
        self.load_player_group_size();
        self.poll_player_text_export(ctx);
        // Tick playback/frame pipeline.
        let dt = self
            .player_ui
            .last_tick
            .elapsed()
            .as_secs_f32()
            .clamp(0.0, 0.1);
        self.player_ui.last_tick = Instant::now();
        let was_playing = self.player.status.is_ready() && !self.player.paused;
        let was_group_movie = self.player.group_movie_active();
        let prev_pos = self.player.position;
        let prev_index = self.player.current_index;
        let expected_pos = if was_playing {
            prev_pos + dt * self.player.rate
        } else {
            prev_pos
        };
        let advanced = self.player.tick(dt);
        let jumped = prev_index != self.player.current_index
            || (self.player.position - expected_pos).abs() > 0.85;
        if advanced {
            ctx.request_repaint();
        }
        // Follow natural chapter boundaries inside a continuous group movie.
        let mut chapter_change: Option<(i64, i64)> = None;
        if was_group_movie
            && prev_index == self.player.current_index
            && self.player.group_movie_active()
        {
            let natural = was_playing && !jumped && !self.player_ui.suppress_chapter_record;
            self.player_ui.suppress_chapter_record = false;
            chapter_change = self.player.sync_group_movie_chapter(natural);
            if let Some((old_index, _new_index)) = chapter_change {
                if let Some(clip) = self
                    .player
                    .group_movie_clips
                    .iter()
                    .find(|clip| clip.index == old_index)
                    .cloned()
                {
                    let _ = self.backend.record_playback(
                        &self.player.series_id,
                        old_index,
                        clip.duration as f64,
                        clip.duration as f64,
                        true,
                    );
                }
                self.player.danmaku_items.clear();
                self.player.comment_items.clear();
                self.player.danmaku_loaded = false;
                self.player.comments_loaded = false;
                self.player.intro_seek_applied = true;
            }
        } else {
            self.player_ui.suppress_chapter_record = false;
        }
        // Detect episode / series change for danmaku/comments reload and audio reset.
        if self.player_ui.last_episode != self.player.current_index
            || self.player_ui.last_series != self.player.series_id
        {
            let chapter_continuation = chapter_change.is_some();
            self.player_ui.last_episode = self.player.current_index;
            self.player_ui.last_series = self.player.series_id.clone();
            self.player.danmaku_loaded = false;
            self.player.comments_loaded = false;
            if !chapter_continuation {
                self.player_ui.texture = None;
                self.player_ui.ambient_texture = None;
                self.player_ui.texture_aspect = None;
                self.player_ui.texture_frame_ms = 0;
                self.player_ui.stop_video_stream();
                self.player_ui.stop_audio();
                self.ensure_current_media_resolved(false);
                self.player_save_progress(true);
            }
        }
        if let Some(group_number) = self.player.group_end_pending.take() {
            let current_sid = self.player.series_id.clone();
            self.handle_player_group_end(group_number, &current_sid);
        }
        if self.player.group_movie_url.is_some() && !self.player.group_movie_active() {
            self.release_player_group_movie(false, false);
        }
        self.player_handle_movie_error();
        self.player_apply_pending_group_seek();
        self.player_maybe_prepare_group_movie(ctx);
        self.player_sync_prepare(ctx);
        self.player_sync_video_stream(ctx, jumped);
        if self.player_ui.stream_fallback && self.player.needs_frame() {
            if let Err(err) = self.player.extract_current_frame(&mut *self.engine) {
                self.player_ui.notice = translate(&format!("画面抽取失败：{err}"));
            }
        }
        if self.player_ui.video_stream.is_none()
            && self.player.last_frame_time_ms > self.player_ui.texture_frame_ms
        {
            if let Some(frame) = self.player.frame.clone() {
                self.upload_player_frame(ctx, frame);
                self.player_ui.texture_frame_ms = self.player.last_frame_time_ms;
            }
        }
        self.player_load_danmaku_and_comments();
        self.player_sync_audio();
        self.player_save_progress(false);
        if self.player.floating {
            let exited = self.draw_player_floating_viewport(ctx, p);
            if exited {
                self.apply_floating_viewport(ctx);
                ctx.request_repaint();
            }
        }

        let sid = self.player.series_id.clone();
        let title = self.player.series_title.clone();
        let ep_label = self
            .player
            .episode()
            .map(|e| translate(&e.label()))
            .unwrap_or_else(|| translate("未选择剧集"));
        let mut action_toggle = false;
        let mut action_prev = false;
        let mut action_next = false;
        let mut action_rate_step: Option<bool> = None;
        let action_quality: Option<String> = None;
        let mut action_panel: Option<String> = None;
        let mut action_picture_cycle = false;
        let mut action_picture_set: Option<String> = None;
        let mut action_fullscreen = false;
        let mut action_floating = false;
        let mut action_window_fill = false;
        let mut action_lights = false;
        let mut action_screenshot = false;
        let mut action_merge_open = false;
        let mut action_picker_open = false;
        let mut action_send_danmaku = false;
        let mut action_send_comment = false;
        let mut action_danmaku_source: Option<String> = None;
        let mut action_reset_danmaku = false;
        let mut action_apply_skip = false;
        let mut action_seek: Option<f32> = None;
        let mut action_cmd: Option<Cmd> = None;
        let mut action_next_season: Option<Value> = None;
        let mut action_clear_player = false;
        let mut action_load_local: Option<String> = None;
        let mut action_record_pause = false;
        let mut action_group_size: Option<usize> = None;
        let mut action_group_jump: Option<i64> = None;
        let mut action_group_seek: Option<f32> = None;
        let mut action_group_switch_clear_watched = false;
        let mut action_download_single = false;
        let mut action_download_following = false;
        let mut action_toggle_download_danmaku = false;
        let mut action_danmaku_current = false;
        let mut action_danmaku_all = false;
        let mut action_export_pause_toggle = false;
        let mut action_export_cancel = false;
        let mut action_export_close = false;
        let mut action_export_open_folder: Option<String> = None;

        // Header
        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new(if title.is_empty() {
                        translate("我的剧库")
                    } else {
                        title.clone()
                    })
                    .size(24.0)
                    .strong()
                    .color(p.text),
                );
                caption(
                    ui,
                    p,
                    translate(&format!(
                        "{} · {} · {} · {}",
                        ep_label,
                        translate(&self.player.quality_label(false)),
                        translate(&self.player.video_size()),
                        translate(&self.player.status.label())
                    )),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                if chip(ui, p, "系列选择", false).clicked() {
                    action_picker_open = true;
                }
                if chip(ui, p, "合并下载", false).clicked() {
                    action_merge_open = true;
                }
                if chip(ui, p, "返回剧库", false).clicked() {
                    action_clear_player = true;
                }
            });
        });
        ui.add_space(4.0);

        let grouping_view = self.player.grouping();
        let active_group_view = grouping_view
            .as_ref()
            .and_then(|grouping| grouping.groups.get(grouping.active_index).cloned());
        let group_size_now = self.player.group_size;
        let group_draft_valid = parse_group_size(&self.player.group_draft);
        let group_notice_view = self.player.group_movie_notice.clone();
        let group_movie_active_now = self.player.group_movie_active();
        let group_movie_first = self.player.group_movie_clips.first().map(|clip| clip.index);
        let group_movie_last = self.player.group_movie_clips.last().map(|clip| clip.index);
        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let toggle_label = format!(
                    "{} {}",
                    translate("多集合一"),
                    translate(if group_size_now > 0 { "开" } else { "关" })
                );
                let can_toggle = group_size_now > 0 || group_draft_valid.is_some();
                let toggle_resp = ui
                    .add_enabled_ui(can_toggle, |ui| {
                        chip(ui, p, &toggle_label, group_size_now > 0)
                    })
                    .inner;
                if toggle_resp
                    .on_hover_text(translate(
                        "每部剧单独设置。组内连续播放，进度条按可播放的原集等分",
                    ))
                    .clicked()
                {
                    let next = if group_size_now > 0 {
                        0
                    } else {
                        group_draft_valid.unwrap_or(10)
                    };
                    action_group_size = Some(next);
                }
                ui.label(
                    egui::RichText::new(translate("每"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.player.group_draft).desired_width(56.0),
                );
                ui.label(
                    egui::RichText::new(translate("集"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                if let Some(draft_size) = group_draft_valid {
                    if group_size_now > 0
                        && draft_size != group_size_now
                        && chip(ui, p, &translate("应用"), false).clicked()
                    {
                        action_group_size = Some(draft_size);
                    }
                } else {
                    ui.label(
                        egui::RichText::new(translate("请填 2 以上的整数"))
                            .size(12.0)
                            .color(p.danger),
                    );
                }
                if let (Some(group), Some(grouping)) =
                    (active_group_view.as_ref(), grouping_view.as_ref())
                {
                    let selected_text =
                        translate(&format!("第 {} 大集 · {} 集", group.number, group.range));
                    egui::ComboBox::from_id_salt("player-group-switch")
                        .selected_text(selected_text)
                        .show_ui(ui, |ui| {
                            for item in &grouping.groups {
                                let label = translate(&format!(
                                    "第 {} 大集 · {} 集",
                                    item.number, item.range
                                ));
                                let enabled = !item.playable.is_empty();
                                let selected = item.number == group.number;
                                let resp = ui.add_enabled(
                                    enabled,
                                    egui::SelectableLabel::new(selected, label),
                                );
                                if resp.clicked() {
                                    if let Some(first) = item.playable.first() {
                                        action_group_jump = Some(first.vid_index);
                                    }
                                }
                            }
                        });
                }
                if group_movie_active_now {
                    if let (Some(first), Some(last)) = (group_movie_first, group_movie_last) {
                        caption(
                            ui,
                            p,
                            translate(&format!("连续音画 · {}–{} 集", first, last)),
                        );
                    }
                } else if !group_notice_view.is_empty() {
                    caption(ui, p, translate(&group_notice_view));
                }
            });
        });
        if let Some(report) = self.player.cleanup_report.clone() {
            if report.sid == sid {
                card_frame(p).show(ui, |ui| {
                    let mut text = format!("{} · {}", translate("上次清理"), report.label);
                    if !report.note.is_empty() {
                        text.push_str(&format!(" · {}", report.note));
                    }
                    ui.label(
                        egui::RichText::new(text)
                            .size(12.0)
                            .color(if report.failed { p.danger } else { p.success }),
                    );
                });
            }
        }

        // Canvas + ambient state banners
        self.draw_player_canvas(ui, p, ctx, cmds);
        if !self.player.notice.is_empty() {
            ui.add_space(2.0);
            caption(ui, p, translate(&format!("提示：{}", self.player.notice)));
        }
        if self.player.next_season_prompt.is_some() {
            card_frame(p).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let prompt = self
                        .player
                        .next_season_prompt
                        .clone()
                        .unwrap_or(Value::Null);
                    let rows = jarr(&prompt, "results");
                    let found = rows.first().cloned().unwrap_or(Value::Null);
                    section_title(
                        ui,
                        p,
                        &translate(&format!("发现下一季：{}", jstr(&found, "series_title"))),
                    );
                    if primary_button(ui, p, "立即切换下一季").clicked() {
                        if !jstr(&found, "series_id").is_empty() {
                            cmds.push(Cmd::PlaySeries {
                                series_id: jstr(&found, "series_id"),
                                title: jstr(&found, "series_title"),
                                vid_index: 1,
                                resume: false,
                            });
                        }
                        self.player.next_season_prompt = None;
                    }
                    if chip(ui, p, "稍后再说", false).clicked() {
                        self.player.next_season_prompt = None;
                    }
                });
            });
        }

        // Progress bar and transport
        card_frame(p).show(ui, |ui| {
            let displayed_pos = self.player.displayed_position();
            let displayed_duration = self.player.displayed_duration().max(0.0);
            let grouped_seek = active_group_view
                .as_ref()
                .map(|group| !group.playable.is_empty())
                .unwrap_or(false);
            if grouped_seek {
                let group = active_group_view.as_ref().unwrap();
                let max_raw = group.playable.len() as f32;
                let mut group_seek_val = self
                    .player_ui
                    .group_drag_value
                    .unwrap_or_else(|| self.player.group_seek_value().unwrap_or(0.0));
                let group_label = self.player.group_seek_label(group_seek_val);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(format_time(displayed_pos))
                            .size(11.5)
                            .color(p.text_secondary),
                    );
                    let slider_w = (ui.available_width() - 140.0).max(120.0);
                    let resp = ui
                        .add_sized(
                            [slider_w, 18.0],
                            egui::Slider::new(&mut group_seek_val, 0.0..=max_raw)
                                .show_value(false)
                                .trailing_fill(true),
                        )
                        .on_hover_text(translate(&group_label));
                    if resp.dragged() {
                        self.player_ui.group_drag_value = Some(group_seek_val);
                    }
                    if resp.drag_stopped()
                        || (resp.changed() && self.player_ui.group_drag_value.is_none())
                    {
                        action_group_seek = Some(group_seek_val);
                    }
                    if resp.drag_stopped() {
                        self.player_ui.group_drag_value = None;
                    }
                    let end_label = if displayed_duration > 0.0 {
                        displayed_duration
                    } else {
                        displayed_pos
                    };
                    ui.label(
                        egui::RichText::new(format_time(end_label))
                            .size(11.5)
                            .color(p.text_secondary),
                    );
                });
                let current_label = self.player.group_seek_label(
                    self.player_ui
                        .group_drag_value
                        .unwrap_or_else(|| self.player.group_seek_value().unwrap_or(0.0)),
                );
                caption(ui, p, translate(&current_label));
            } else {
                let duration = displayed_duration.max(0.0);
                let mut seek_val = self
                    .player
                    .drag_position
                    .unwrap_or(displayed_pos)
                    .clamp(0.0, duration.max(0.01));
                let max = duration.max(0.01);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(format_time(displayed_pos))
                            .size(11.5)
                            .color(p.text_secondary),
                    );
                    let slider_w = (ui.available_width() - 140.0).max(120.0);
                    let resp = ui.add_sized(
                        [slider_w, 18.0],
                        egui::Slider::new(&mut seek_val, 0.0..=max)
                            .show_value(false)
                            .trailing_fill(true),
                    );
                    if resp.dragged() {
                        self.player.drag_position = Some(seek_val);
                    }
                    if resp.drag_stopped() || resp.changed() && self.player.drag_position.is_none()
                    {
                        action_seek = Some(seek_val);
                    }
                    if resp.drag_stopped() {
                        self.player.drag_position = None;
                    }
                    ui.label(
                        egui::RichText::new(format_time(if duration > 0.0 {
                            duration
                        } else {
                            displayed_pos
                        }))
                        .size(11.5)
                        .color(p.text_secondary),
                    );
                });
            }
            ui.horizontal_wrapped(|ui| {
                if primary_button(
                    ui,
                    p,
                    if self.player.paused {
                        "▶ 播放"
                    } else {
                        "❚❚ 暂停"
                    },
                )
                .clicked()
                {
                    action_toggle = true;
                }
                let prev_label = if grouping_view.is_some() {
                    translate("⏮ 上一大集")
                } else {
                    translate("⏮ 上一集")
                };
                if chip(ui, p, &prev_label, false).clicked() {
                    action_prev = true;
                }
                let next_label = if grouping_view.is_some() {
                    translate("下一大集 ⏭")
                } else {
                    translate("下一集 ⏭")
                };
                if chip(ui, p, &next_label, false).clicked() {
                    action_next = true;
                }
                if chip(ui, p, "⟲ 快退5s", false).clicked() {
                    action_seek = Some((displayed_pos - 5.0).max(0.0));
                }
                if chip(ui, p, "快进5s ⟳", false).clicked() {
                    action_seek = Some(
                        (displayed_pos + 5.0).min(displayed_duration.max(displayed_pos + 5.0)),
                    );
                }
                ui.separator();
                ui.label(
                    egui::RichText::new(translate("倍速"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                egui::ComboBox::from_id_salt("player-rate")
                    .selected_text(format!("{:.2}×", self.player.rate))
                    .show_ui(ui, |ui| {
                        for rate in [0.5_f32, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0] {
                            if ui
                                .selectable_label(
                                    (self.player.rate - rate).abs() < 0.01,
                                    format!("{rate:.2}×"),
                                )
                                .clicked()
                            {
                                self.player.set_rate(rate);
                            }
                        }
                    });
                if chip(ui, p, "−", false)
                    .on_hover_text(translate("减速"))
                    .clicked()
                {
                    action_rate_step = Some(false);
                }
                if chip(ui, p, "+", false)
                    .on_hover_text(translate("加速"))
                    .clicked()
                {
                    action_rate_step = Some(true);
                }
                ui.separator();
                if chip(
                    ui,
                    p,
                    if self.player.muted {
                        "静音"
                    } else {
                        "音量"
                    },
                    self.player.muted,
                )
                .clicked()
                {
                    self.player.muted = !self.player.muted;
                }
                ui.add_sized(
                    [80.0, 18.0],
                    egui::Slider::new(&mut self.player.volume, 0.0..=1.0).show_value(false),
                );
                ui.separator();
                let qlabel = translate(&self.player.quality_label(true));
                if chip(
                    ui,
                    p,
                    &translate(&format!("画质 {qlabel}")),
                    self.player.selection_panel.as_deref() == Some("quality"),
                )
                .clicked()
                {
                    action_panel = Some("quality".into());
                }
                if chip(
                    ui,
                    p,
                    &translate(picture_mode_label(&self.player.picture_mode)),
                    false,
                )
                .on_hover_text(translate(picture_mode_hint(&self.player.picture_mode)))
                .clicked()
                {
                    action_picture_cycle = true;
                }
            });
            ui.horizontal_wrapped(|ui| {
                if chip(
                    ui,
                    p,
                    if self.player.danmaku.enabled {
                        "弹幕 开"
                    } else {
                        "弹幕 关"
                    },
                    self.player.danmaku.enabled,
                )
                .clicked()
                {
                    self.player.toggle_danmaku();
                }
                if chip(
                    ui,
                    p,
                    "弹幕设置",
                    self.player.selection_panel.as_deref() == Some("danmaku"),
                )
                .clicked()
                {
                    action_panel = Some("danmaku".into());
                }
                if chip(
                    ui,
                    p,
                    &translate(&format!("评论 {}", self.player.comment_items.len())),
                    self.player.selection_panel.as_deref() == Some("comments"),
                )
                .clicked()
                {
                    action_panel = Some("comments".into());
                }
                if chip(
                    ui,
                    p,
                    "选集",
                    self.player.selection_panel.as_deref() == Some("episodes"),
                )
                .clicked()
                {
                    action_panel = Some("episodes".into());
                }
                if chip(ui, p, "投屏", self.player.cast_open).clicked() {
                    self.player.toggle_cast();
                    action_panel = Some("cast".into());
                }
                if chip(
                    ui,
                    p,
                    "更多",
                    self.player.selection_panel.as_deref() == Some("more"),
                )
                .clicked()
                {
                    action_panel = Some("more".into());
                }
                if chip(ui, p, "📷 截图", false).clicked() {
                    action_screenshot = true;
                }
                if self.player.lights_off_available
                    && chip(
                        ui,
                        p,
                        if self.player.lights_dimmed {
                            "☀ 开灯"
                        } else {
                            "☾ 关灯"
                        },
                        self.player.lights_dimmed,
                    )
                    .clicked()
                {
                    action_lights = true;
                }
                if chip(
                    ui,
                    p,
                    if self.player.floating {
                        "退出小窗"
                    } else {
                        "画中画小窗"
                    },
                    self.player.floating,
                )
                .clicked()
                {
                    action_floating = true;
                }
                if chip(
                    ui,
                    p,
                    if self.player.window_fill {
                        "还原窗口"
                    } else {
                        "铺满窗口"
                    },
                    self.player.window_fill,
                )
                .clicked()
                {
                    action_window_fill = true;
                }
                if chip(
                    ui,
                    p,
                    if self.player.fullscreen {
                        "退出全屏"
                    } else {
                        "全屏"
                    },
                    self.player.fullscreen,
                )
                .clicked()
                {
                    action_fullscreen = true;
                }
            });
            if !self.player.toast.is_empty() && now_ms() - self.player.toast_at_ms < 2600 {
                caption(ui, p, translate(&self.player.toast));
            }
        });

        // Picture mode quick strip (all 5 modes).
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            caption(ui, p, translate("画面模式："));
            for (mode, label) in [
                ("fit", translate("适应窗口")),
                ("cover", translate("铺满画面")),
                ("stretch", translate("拉伸铺满")),
                ("ambient", translate("氛围铺满")),
                ("width", translate("保持宽度")),
            ] {
                if chip(ui, p, &label, self.player.picture_mode == mode).clicked()
                    && self.player.picture_mode != mode
                {
                    action_picture_set = Some(mode.into());
                }
            }
            caption(
                ui,
                p,
                translate(picture_mode_hint(&self.player.picture_mode)),
            );
        });

        // Download & danmaku export controls (Hongguo numeric series support standalone export).
        let sid_is_hongguo = is_hongguo_numeric_series(&sid);
        let export_danmaku_enabled = self.player_export_danmaku_enabled();
        let danmaku_export_active = self
            .player_ui
            .player_text_export
            .as_ref()
            .map(|progress| progress.is_active())
            .unwrap_or(false);
        let export_progress_view = self.player_ui.player_text_export.clone();
        let can_download_episode = self
            .player
            .episode()
            .map(|episode| !episode.locked)
            .unwrap_or(false);
        let has_playable_episodes = self.player.episodes.iter().any(|episode| !episode.locked);
        ui.add_space(4.0);
        card_frame(p).show(ui, |ui| {
            section_title(ui, p, &translate("下载"));
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(can_download_episode, |ui| {
                    if primary_button(ui, p, &translate("下载本集")).clicked() {
                        action_download_single = true;
                    }
                    if chip(ui, p, &translate("从本集下载至末集"), false).clicked() {
                        action_download_following = true;
                    }
                });
                if sid_is_hongguo {
                    let toggle_hint = if export_danmaku_enabled {
                        translate(
                            "已开启：在播放页下载本集或批量下载时同步保存 .danmaku.json 弹幕文件",
                        )
                    } else {
                        translate("已关闭：播放页仅下载视频；点击可开启同步下载弹幕")
                    };
                    if chip(ui, p, &translate("同步下弹幕"), export_danmaku_enabled)
                        .on_hover_text(toggle_hint)
                        .clicked()
                    {
                        action_toggle_download_danmaku = true;
                    }
                    if ui
                        .add_enabled_ui(!danmaku_export_active && can_download_episode, |ui| {
                            chip(ui, p, &translate("仅下本集弹幕"), false)
                        })
                        .inner
                        .clicked()
                    {
                        action_danmaku_current = true;
                    }
                    if ui
                        .add_enabled_ui(!danmaku_export_active && has_playable_episodes, |ui| {
                            chip(ui, p, &translate("仅下全剧弹幕"), false)
                        })
                        .inner
                        .clicked()
                    {
                        action_danmaku_all = true;
                    }
                }
            });
            if let Some(progress) = export_progress_view.as_ref() {
                render_player_text_export_card(
                    ui,
                    p,
                    progress,
                    &mut action_export_pause_toggle,
                    &mut action_export_cancel,
                    &mut action_export_close,
                    &mut action_export_open_folder,
                );
            }
        });

        // Inline panels
        self.player_inline_panels(
            ui,
            ctx,
            p,
            cmds,
            &mut action_send_danmaku,
            &mut action_send_comment,
            &mut action_danmaku_source,
            &mut action_reset_danmaku,
            &mut action_apply_skip,
            &mut action_record_pause,
            &mut action_cmd,
            &mut action_screenshot,
        );

        // Episodes storage line
        ui.add_space(4.0);
        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                section_title(
                    ui,
                    p,
                    &translate(&format!(
                        "分集 · 已下载 {}/{} · 可播 {}",
                        self.player.downloaded_count(),
                        self.player.episodes.len(),
                        self.player.playable_count()
                    )),
                );
                caption(
                    ui,
                    p,
                    translate(&format!(
                        "缓存 {} 集 · {} · 本地文件 {}",
                        ji64(&self.player.cache_info, "count", 0),
                        format_bytes(
                            self.player
                                .cache_info
                                .get("bytes")
                                .and_then(Value::as_f64)
                                .unwrap_or(0.0)
                        ),
                        if self.player.local_file_available() {
                            translate("可用")
                        } else {
                            translate("未加载")
                        }
                    )),
                );
                if chip(ui, p, "从剧库重新选择", false).clicked() {
                    action_picker_open = true;
                }
                if chip(ui, p, "清理当前", false).clicked() {
                    action_clear_player = true;
                }
                if chip(ui, p, "查找下一季", false).clicked() {
                    if let Ok(result) = self.backend.find_seasons(&sid, "next") {
                        if !jarr(&result, "results").is_empty() {
                            action_next_season = Some(result);
                        } else {
                            self.player.toast = translate("未发现下一季");
                            self.player.toast_at_ms = now_ms();
                        }
                    }
                }
            });
            if !self.player.screenshot_path.is_empty() {
                caption(
                    ui,
                    p,
                    translate(&format!("最近截图：{}", self.player.screenshot_path)),
                );
            }
            if !self.player.error.is_empty() {
                ui.label(
                    egui::RichText::new(translate(&self.player.error))
                        .size(12.0)
                        .color(p.danger),
                );
            }
        });

        // Execute collected actions.
        if action_load_local.is_none() {
            action_load_local = None;
        }
        if let Some(cmd) = action_cmd.take() {
            cmds.push(cmd);
        }
        if action_toggle {
            self.player.toggle_play();
            if self.player.paused {
                self.player_ui.stop_audio();
                self.player_sync_audio();
            } else {
                self.player_sync_audio();
            }
        }
        if let Some(size) = action_group_size {
            self.apply_player_group_size(size, &sid);
        }
        if let Some(target) = action_group_jump {
            action_group_switch_clear_watched = true;
            self.player_change_episode_explicit(target);
        }
        if action_group_switch_clear_watched {
            self.player.watched_in_group.clear();
            self.player.group_end_pending = None;
            self.player.group_movie_notice.clear();
            self.player_ui.group_movie_next_check_ms = 0;
        }
        if let Some(pos) = action_seek {
            if self.player.group_movie_active() {
                self.player_ui.suppress_chapter_record = true;
            }
            self.player.seek_displayed(pos);
            self.player_ui.stop_audio();
            self.player_ui.stop_video_stream();
            self.player_sync_audio();
        }
        if let Some(raw_value) = action_group_seek {
            self.apply_player_group_seek(raw_value);
        }
        if action_prev {
            let target = if self.player.grouping().is_some() {
                self.player.grouping_prev_index()
            } else {
                None
            };
            let moved = if self.player.grouping().is_some() {
                target
                    .map(|index| self.player_change_episode_explicit(index))
                    .unwrap_or(false)
            } else if self.player.prev_episode() {
                self.player_ui.last_episode = 0;
                true
            } else {
                false
            };
            if !moved {
                self.player.toast = translate("已经是第一集");
                self.player.toast_at_ms = now_ms();
            }
        }
        if action_next {
            let target = if self.player.grouping().is_some() {
                self.player.grouping_next_index()
            } else {
                None
            };
            let moved = if self.player.grouping().is_some() {
                target
                    .map(|index| self.player_change_episode_explicit(index))
                    .unwrap_or(false)
            } else if self.player.next_episode() {
                self.player_ui.last_episode = 0;
                true
            } else {
                false
            };
            if !moved {
                self.player.toast = translate("已经是最后一集");
                self.player.toast_at_ms = now_ms();
            }
        }
        if action_download_single {
            self.start_player_video_download(false);
        }
        if action_download_following {
            self.start_player_video_download(true);
        }
        if action_toggle_download_danmaku {
            let next = !self.player_export_danmaku_enabled();
            self.set_player_export_danmaku(next);
        }
        if action_danmaku_current {
            let label = translate(&format!("第 {} 集", self.player.current_index));
            let targets = if self
                .player
                .episode()
                .map(|episode| episode.locked)
                .unwrap_or(true)
            {
                Vec::new()
            } else {
                vec![self.player.current_index]
            };
            self.start_player_danmaku_only(Some(targets), &label);
        }
        if action_danmaku_all {
            let label = translate("全剧");
            self.start_player_danmaku_only(None, &label);
        }
        if action_export_pause_toggle {
            self.toggle_player_text_export_pause();
        }
        if action_export_cancel {
            self.cancel_player_text_export();
        }
        if action_export_close {
            self.player_ui.player_text_export = None;
        }
        if let Some(dir) = action_export_open_folder.take() {
            self.open_player_export_folder(dir);
        }
        if let Some(faster) = action_rate_step {
            self.player.step_rate(faster, self.settings.speed_step);
            self.player.toast = translate(&format!("倍速 {:.2}×", self.player.rate));
            self.player.toast_at_ms = now_ms();
        }
        if let Some(q) = action_quality {
            self.backend
                .kv_set(crate::backend::ONLINE_QUALITY_KEY, Some(&q));
            self.requalify_current_media(&q, !self.player.paused);
        }
        if let Some(mode) = action_picture_set {
            self.player.set_picture_mode(&mode);
            self.backend
                .kv_set(&format!("hongguo:picture-mode:{sid}"), Some(&mode));
        }
        if action_picture_cycle {
            self.player.cycle_picture_mode();
            let mode = self.player.picture_mode.clone();
            self.backend
                .kv_set(&format!("hongguo:picture-mode:{sid}"), Some(&mode));
            self.player.toast = translate(&format!(
                "画面模式：{}",
                translate(picture_mode_label(&mode))
            ));
            self.player.toast_at_ms = now_ms();
        }
        if action_fullscreen {
            self.player.toggle_fullscreen();
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.player.fullscreen));
        }
        if action_floating {
            self.player.toggle_floating();
            if !self.player.floating {
                self.apply_floating_viewport(ctx);
            }
            ctx.request_repaint();
        }
        if action_window_fill {
            let next = !self.player.window_fill;
            self.player.set_window_fill(next);
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        }
        if action_lights {
            self.player.toggle_lights();
        }
        if action_screenshot {
            let base = self
                .player_ui
                .screenshot_dir_base
                .clone()
                .map(std::path::PathBuf::from)
                .unwrap_or_else(crate::util::data_dir);
            match self.player.take_screenshot(&mut *self.engine, &base) {
                Ok(path) => self.toast(translate(&format!("已保存截图：{path}"))),
                Err(err) => {
                    self.player_ui.notice = translate(&err);
                    self.toast(translate(&err));
                }
            }
        }
        if action_merge_open {
            let completed = self
                .backend
                .download_tasks()
                .into_iter()
                .filter(|t| jstr(t, "series_id") == sid && jstr(t, "status") == "completed")
                .count();
            if completed == 0 {
                self.player.toast = translate("当前剧集没有已完成的本地分集可合并");
                self.player.toast_at_ms = now_ms();
            } else {
                self.player.open_merge_dialog();
            }
        }
        if action_picker_open {
            let list = self.backend.series_list();
            self.player.open_picker(list);
        }
        if action_send_danmaku {
            let text = self.player.danmaku_draft.trim().to_string();
            if text.is_empty() {
                self.player.toast = translate("请输入弹幕内容");
                self.player.toast_at_ms = now_ms();
            } else {
                let vid = self
                    .player
                    .episode()
                    .map(|e| e.vid.clone())
                    .unwrap_or_default();
                let offset_ms = (self.player.displayed_position().max(0.0) * 1000.0).round() as u64;
                let duration_ms =
                    (self.player.displayed_duration().max(0.0) * 1000.0).round() as u64;
                match self
                    .backend
                    .send_danmaku_at(&sid, &vid, &text, offset_ms, duration_ms)
                {
                    Ok(_) => {
                        let _ = self.player.add_local_danmaku(&text);
                        if self.player.danmaku.source == "official" {
                            let result = self.backend.danmaku(&sid, &vid, "official");
                            self.player.update_danmaku_from_backend(&result);
                        }
                        self.player.toast = translate("弹幕已发送");
                        self.player.toast_at_ms = now_ms();
                    }
                    Err(err) => {
                        self.player.toast = translate(&err);
                        self.player.toast_at_ms = now_ms();
                    }
                }
            }
        }
        if action_send_comment {
            let text = self.player.comment_draft.trim().to_string();
            if text.is_empty() {
                self.player.toast = translate("请输入评论内容");
                self.player.toast_at_ms = now_ms();
            } else {
                let vid = self
                    .player
                    .episode()
                    .map(|e| e.vid.clone())
                    .unwrap_or_default();
                let res = self.backend.account_action(
                    "publish_interaction",
                    &json!({"series_id": sid, "episode_id": vid, "content": text}),
                );
                if res.get("success") == Some(&Value::Bool(true)) {
                    if let Ok(details) = self.backend.public_details(&sid, Some(&vid)) {
                        self.player.comments_loaded = false;
                        self.player.update_comments_from_backend(&details);
                    }
                    self.player.comment_draft.clear();
                    self.player.toast = translate("本集评论已发布");
                    self.player.toast_at_ms = now_ms();
                } else {
                    self.player.toast = translate(
                        res.get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("发布失败"),
                    );
                    self.player.toast_at_ms = now_ms();
                }
            }
        }
        if let Some(source) = action_danmaku_source {
            self.player.set_danmaku_source(&source);
            self.backend
                .kv_set(crate::backend::DANMAKU_SOURCE_KEY, Some(&source));
            self.settings.danmaku_source = source;
            self.player.danmaku_loaded = false;
            self.player_load_danmaku_and_comments();
        }
        if action_reset_danmaku {
            self.player.reset_danmaku_settings();
            self.player.danmaku_loaded = false;
            self.player_load_danmaku_and_comments();
        }
        if action_apply_skip {
            match (
                parse_skip(&self.player_ui.intro_input),
                parse_skip(&self.player_ui.outro_input),
            ) {
                (Some(intro), Some(outro)) => {
                    self.player.set_skip_settings(intro, outro);
                    self.backend
                        .kv_set(crate::app::SKIP_INTRO_KEY, Some(&format!("{intro}")));
                    self.backend
                        .kv_set(crate::app::SKIP_OUTRO_KEY, Some(&format!("{outro}")));
                    self.player_ui.skip_notice = translate("已保存跳过片头/片尾设置");
                }
                _ => {
                    self.player_ui.skip_notice = translate("请输入 0-600 之间的秒数");
                }
            }
        }
        if action_record_pause {
            self.player_save_progress(true);
        }
        if let Some(prompt) = action_next_season {
            self.player.next_season_prompt = Some(prompt);
        }
        if let Some(path) = action_load_local {
            self.player.load_local_media(&path);
            match self.player.apply_probe_result(&mut *self.engine, &path) {
                Ok(_) => {
                    self.player_ui.notice.clear();
                    self.player_ui.texture = None;
                    self.player_ui.last_episode = self.player.current_index;
                    self.player.reset_completion_handled();
                    self.player.paused = false;
                    self.player_sync_audio();
                }
                Err(err) => self.player_ui.local_error = translate(&err),
            }
        }
        if action_clear_player {
            if self.player.group_movie_id.is_some() || self.player.group_movie_url.is_some() {
                self.release_player_group_movie(false, false);
            }
            self.player_ui.stop_audio();
            self.player_save_progress(true);
            self.player = PlayerState::new();
            self.player_ui.on_new_series(&self.player);
        }
        if let Some(panel) = action_panel {
            if self.player.selection_panel.as_deref() == Some(panel.as_str()) {
                self.player.selection_panel = None;
            } else {
                self.player.selection_panel = Some(panel);
            }
        }
        // Picker modal
        if self.player.picker_open {
            let mut query = std::mem::take(&mut self.player.picker_query);
            let mut open = true;
            let chosen = crate::pages::search::series_picker_modal(
                ctx,
                p,
                &mut query,
                &self.player.series_list.clone(),
                &mut open,
            );
            self.player.picker_query = query;
            self.player.picker_open = open;
            if let Some((sid, title)) = chosen {
                cmds.push(Cmd::PlaySeries {
                    series_id: sid,
                    title,
                    vid_index: 1,
                    resume: true,
                });
            }
        }
        // Merge dialog
        if self.player.merge_dialog_open {
            let open = self.player.merge_dialog_open;
            let mut delete_sources = self.player.merge_delete_sources;
            let mut merge_danmaku = self.player.merge_danmaku;
            let mut start = false;
            let mut close = false;
            egui::Window::new(translate("合并已下载分集"))
                .id(egui::Id::new("player-merge-dialog"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    muted(ui, p, "将把本剧已下载完成的本地分集合并为一个 MP4。");
                    ui.checkbox(&mut delete_sources, translate("合并成功后删除源分集文件"));
                    ui.checkbox(
                        &mut merge_danmaku,
                        translate("同时合并弹幕文件（.danmaku.json）"),
                    );
                    if !self.player.merge_error.is_empty() {
                        ui.label(
                            egui::RichText::new(translate(&self.player.merge_error))
                                .color(p.danger),
                        );
                    }
                    if !self.player_ui.merge_message.is_empty() {
                        ui.label(
                            egui::RichText::new(translate(&self.player_ui.merge_message))
                                .color(p.success),
                        );
                    }
                    ui.horizontal(|ui| {
                        if primary_button(ui, p, "开始合并").clicked() {
                            start = true;
                        }
                        if chip(ui, p, "取消", false).clicked() {
                            close = true;
                        }
                    });
                });
            self.player.merge_delete_sources = delete_sources;
            self.player.merge_danmaku = merge_danmaku;
            if start {
                let result = self.backend.merge_action(
                    "start",
                    &json!({
                        "series_id": sid,
                        "series_title": title,
                        "options": player_merge_options(delete_sources, merge_danmaku)
                    }),
                );
                if result.get("success") == Some(&Value::Bool(true)) {
                    self.player_ui.merge_message = translate("已开始合并，可在下载管理中查看进度");
                    self.player.merge_error.clear();
                    self.player.close_merge_dialog();
                    self.toast(translate("已开始合并，可在下载管理中查看进度"));
                } else {
                    self.player.merge_error = translate(
                        result
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("合并启动失败"),
                    );
                }
            }
            if close {
                self.player.close_merge_dialog();
            }
            if !open {
                self.player.close_merge_dialog();
            }
        }
        // Confirm dialog (if set by player state)
        if let Some(confirm) = self.player.confirm.clone() {
            let mut ok = false;
            let mut cancel = false;
            egui::Window::new(translate(&confirm.title))
                .id(egui::Id::new("player-confirm-dialog"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(egui::RichText::new(translate(&confirm.message)).size(12.5));
                    ui.horizontal(|ui| {
                        if crate::pages::primary_button(ui, p, &translate(&confirm.ok_text))
                            .clicked()
                        {
                            ok = true;
                        }
                        if chip(ui, p, "取消", false).clicked() {
                            cancel = true;
                        }
                    });
                });
            if ok {
                self.player.confirm = None;
            }
            if cancel {
                self.player.confirm = None;
            }
        }
        // Cast panel is rendered inline below when open.
        if self.player.cast_open {
            ui.add_space(4.0);
            card_frame(p).show(ui, |ui| {
                section_title(ui, p, "投屏设备（DLNA）");
                let mut cast_action: Option<Value> = None;
                if let Some(target_name) = self.player.cast_target.clone() {
                    muted(ui, p, translate(&format!("当前投屏目标：{target_name}")));
                    ui.horizontal(|ui| {
                        if chip(ui, p, "投屏播放", false).clicked() {
                            cast_action = Some(json!({"action": "Play"}));
                        }
                        if chip(ui, p, "投屏暂停", false).clicked() {
                            cast_action = Some(json!({"action": "Pause"}));
                        }
                        if chip(ui, p, "停止投屏", false).clicked() {
                            cast_action = Some(json!({"action": "Stop"}));
                        }
                    });
                } else {
                    muted(ui, p, "点击刷新设备搜索局域网内支持 DLNA 的电视或投影。");
                }
                for device in self.player.cast_devices.clone() {
                    ui.horizontal(|ui| {
                        if chip(
                            ui,
                            p,
                            &device.name,
                            self.player.cast_target.as_deref() == Some(device.name.as_str()),
                        )
                        .clicked()
                        {
                            let url = self.player.online_url.clone().unwrap_or_default();
                            let path = self.player.local_path.clone().unwrap_or_default();
                            let title = translate(&format!(
                                "{} 第{}集",
                                self.player.series_title, self.player.current_index
                            ));
                            let res = self.backend.desktop_action(
                                "cast_start",
                                &json!({
                                    "device_id": device.id,
                                    "url": url,
                                    "path": path,
                                    "title": title,
                                }),
                            );
                            if res.get("success") == Some(&Value::Bool(true)) {
                                self.player.cast_target = Some(device.name.clone());
                                let note = translate(&format!("正在投屏到 {}", device.name));
                                self.player_ui.cast_note = note.clone();
                                self.player.toast = note;
                                self.player.toast_at_ms = now_ms();
                            } else {
                                self.player_ui.cast_note = translate(
                                    res.get("error")
                                        .and_then(Value::as_str)
                                        .unwrap_or("投屏启动失败"),
                                );
                            }
                        }
                        caption(ui, p, &device.id);
                    });
                }
                if let Some(act) = cast_action {
                    let action_name = jstr(&act, "action");
                    let res = self.backend.desktop_action("cast_control", &act);
                    if res.get("success") == Some(&Value::Bool(true)) {
                        match action_name.as_str() {
                            "Play" => {
                                self.player.paused = false;
                                self.player.toast = translate("已发送播放指令");
                            }
                            "Pause" => {
                                self.player.paused = true;
                                self.player.toast = translate("已发送暂停指令");
                            }
                            "Stop" => {
                                self.backend.desktop_action("cast_close", &json!({}));
                                self.player.cast_target = None;
                                self.player.paused = true;
                                self.player.toast = translate("已停止投屏");
                            }
                            _ => {}
                        }
                        self.player.toast_at_ms = now_ms();
                    } else {
                        self.player_ui.cast_note = translate(&jstr(&res, "error"));
                    }
                }
                if !self.player_ui.cast_note.is_empty() {
                    caption(ui, p, translate(&self.player_ui.cast_note));
                }
                if chip(ui, p, "刷新设备", false).clicked() {
                    let res = self.backend.desktop_action("cast_discover", &json!({}));
                    if res.get("success") == Some(&Value::Bool(true)) {
                        let devices = jarr(&res, "devices")
                            .into_iter()
                            .filter_map(|d| {
                                let id = jstr(&d, "id");
                                if id.is_empty() {
                                    return None;
                                }
                                let name = jstr(&d, "name");
                                Some(crate::player::CastDevice {
                                    id,
                                    name: if name.is_empty() {
                                        translate("DLNA 设备")
                                    } else {
                                        translate(&name)
                                    },
                                })
                            })
                            .collect::<Vec<_>>();
                        self.player_ui.cast_note = if devices.is_empty() {
                            translate("未发现可用的 DLNA 设备")
                        } else {
                            translate(&format!("发现 {} 台 DLNA 设备", devices.len()))
                        };
                        self.player.set_cast_devices(devices);
                    } else {
                        self.player_ui.cast_note = translate(&jstr(&res, "error"));
                    }
                }
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn player_inline_panels(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        p: &Palette,
        _cmds: &mut Vec<Cmd>,
        send_danmaku: &mut bool,
        send_comment: &mut bool,
        danmaku_source: &mut Option<String>,
        reset_danmaku: &mut bool,
        apply_skip: &mut bool,
        record_pause: &mut bool,
        cmd_out: &mut Option<Cmd>,
        screenshot: &mut bool,
    ) {
        let panel = self.player.selection_panel.clone().unwrap_or_default();
        if panel.is_empty() {
            return;
        }
        ui.add_space(4.0);
        match panel.as_str() {
            "episodes" => {
                let grouping = self.player.grouping();
                let active_group = grouping
                    .as_ref()
                    .and_then(|grouping| grouping.groups.get(grouping.active_index).cloned());
                let grouped = active_group.is_some();
                let eps = self.player.episodes.clone();
                let mut pick_group: Option<i64> = None;
                card_frame(p).show(ui, |ui| {
                    section_title(ui, p, &translate("选集栏"));
                    if let (Some(grouping), Some(group)) = (&grouping, &active_group) {
                        caption(
                            ui,
                            p,
                            translate(&format!(
                                "第 {} / {} 大集 · 原第 {} 集",
                                group.number,
                                grouping.groups.len(),
                                group.range
                            )),
                        );
                        egui::ScrollArea::horizontal()
                            .id_salt("player-group-chips")
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    for item in &grouping.groups {
                                        let label = translate(&format!(
                                            "大集 {} · {}",
                                            item.number, item.range
                                        ));
                                        let resp = ui
                                            .add_enabled_ui(!item.playable.is_empty(), |ui| {
                                                chip(
                                                    ui,
                                                    p,
                                                    &label,
                                                    item.number == group.number,
                                                )
                                            })
                                            .inner;
                                        if resp.clicked() {
                                            if let Some(first) = item.playable.first() {
                                                pick_group = Some(first.vid_index);
                                            }
                                        }
                                    }
                                });
                            });
                    }
                    let mut pick: Option<i64> = None;
                    let members: Vec<(i64, bool, bool)> = if let Some(group) = &active_group {
                        group
                            .members
                            .iter()
                            .map(|member| {
                                let ep = eps
                                    .iter()
                                    .find(|episode| episode.vid_index == member.vid_index);
                                (
                                    member.vid_index,
                                    ep.map(|episode| episode.locked)
                                        .unwrap_or(member.locked),
                                    ep.map(|episode| episode.downloaded).unwrap_or(false),
                                )
                            })
                            .collect()
                    } else {
                        eps.iter()
                            .map(|episode| {
                                (episode.vid_index, episode.locked, episode.downloaded)
                            })
                            .collect()
                    };
                    egui::ScrollArea::vertical()
                        .id_salt("player-episodes")
                        .max_height(200.0)
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                for (vid_index, locked, downloaded) in members {
                                    let active = vid_index == self.player.current_index;
                                    let label = if downloaded {
                                        format!("{vid_index} ↓")
                                    } else {
                                        format!("{vid_index}")
                                    };
                                    let btn = egui::Button::new(
                                        egui::RichText::new(label).size(12.0).color(
                                            if locked {
                                                p.text_tertiary
                                            } else if active {
                                                p.accent_text
                                            } else {
                                                p.text
                                            },
                                        ),
                                    )
                                    .fill(if active { p.accent_soft } else { p.inset })
                                    .stroke(Stroke::new(
                                        1.0_f32,
                                        if active {
                                            p.accent_border
                                        } else {
                                            p.border_muted
                                        },
                                    ));
                                    let resp = ui
                                        .add_enabled_ui(!locked, |ui| {
                                            ui.add_sized([40.0, 28.0], btn)
                                        })
                                        .inner;
                                    if resp
                                        .on_hover_text(translate(if locked {
                                            "来源未开放本集"
                                        } else if downloaded {
                                            "已下载到本地"
                                        } else {
                                            "在线分集"
                                        }))
                                        .clicked()
                                    {
                                        pick = Some(vid_index);
                                    }
                                }
                            });
                        });
                    if let Some(idx) = pick {
                        if self.player_change_episode_explicit(idx) {
                            self.player_save_progress(true);
                        }
                    }
                    if let Some(idx) = pick_group {
                        if self.player_change_episode_explicit(idx) {
                            self.player.watched_in_group.clear();
                            self.player.group_end_pending = None;
                            self.player.group_movie_notice.clear();
                            self.player_ui.group_movie_next_check_ms = 0;
                            self.player_save_progress(true);
                        }
                    }
                    ui.horizontal_wrapped(|ui| {
                        let auto_next_label = format!(
                            "{} {}",
                            translate(if grouped { "跨组连播" } else { "连播" }),
                            translate(if self.player.auto_next { "开" } else { "关" })
                        );
                        if chip(ui, p, &auto_next_label, self.player.auto_next).clicked() {
                            self.player.auto_next = !self.player.auto_next;
                        }
                        let cache_label = format!(
                            "{} {}",
                            translate(if grouped {
                                "缓存后续 2 大集"
                            } else {
                                "缓存下集"
                            }),
                            translate(if self.player.cache_next { "开" } else { "关" })
                        );
                        if chip(ui, p, &cache_label, self.player.cache_next).clicked() {
                            self.player.cache_next = !self.player.cache_next;
                        }
                        let delete_label = format!(
                            "{} {}",
                            translate(if grouped { "组末清已看" } else { "播完删除" }),
                            translate(if self.player.auto_delete { "开" } else { "关" })
                        );
                        if chip(ui, p, &delete_label, self.player.auto_delete).clicked() {
                            self.player.auto_delete = !self.player.auto_delete;
                            self.player.watched_in_group.clear();
                        }
                        let compat_label = format!(
                            "{} {}",
                            translate("兼容播放"),
                            translate(if self.player.compat_mode { "开" } else { "关" })
                        );
                        if chip(ui, p, &compat_label, self.player.compat_mode).clicked() {
                            self.player.compat_mode = !self.player.compat_mode;
                        }
                        if chip(ui, p, "打开合并对话框", false).clicked() {
                            self.player.open_merge_dialog();
                        }
                        if chip(ui, p, "收起", false).clicked() {
                            self.player.selection_panel = None;
                        }
                    });
                    caption(ui, p, translate("在线分集需要流媒体解码接入；下载完成后可直接播放本地文件并自动提取画面帧。"));
                });
            }
            "quality" => {
                card_frame(p).show(ui, |ui| {
                    section_title(ui, p, "清晰度选择");
                    let mut chosen: Option<String> = None;
                    ui.horizontal_wrapped(|ui| {
                        for q in ONLINE_QUALITY_OPTIONS {
                            let label = online_quality_label(
                                q,
                                false,
                                false,
                                !self.player.series_id.contains(':'),
                            );
                            if chip(ui, p, &label, self.player.quality == q).clicked()
                                && self.player.quality != q
                            {
                                chosen = Some(q.to_string());
                            }
                        }
                    });
                    caption(
                        ui,
                        p,
                        translate(&format!(
                            "当前：{} · {}",
                            translate(&self.player.quality_label(false)),
                            translate(&self.player.video_size())
                        )),
                    );
                    if let Some(q) = chosen {
                        self.player.set_quality(&q);
                        self.backend
                            .kv_set(crate::backend::ONLINE_QUALITY_KEY, Some(&q));
                        self.player.toast = translate(&format!(
                            "画质已切换：{}",
                            translate(&self.player.quality_label(false))
                        ));
                        self.player.toast_at_ms = now_ms();
                    }
                    if chip(ui, p, "收起", false).clicked() {
                        self.player.selection_panel = None;
                    }
                });
            }
            "danmaku" => {
                let mut close = false;
                let mut toggle_enabled = false;
                let mut src_choice: Option<String> = None;
                let mut reset = false;
                let mut send = false;
                let mut close_comments = false;
                let mut convert = false;
                card_frame(p).show(ui, |ui| {
                    section_title(ui, p, "弹幕与评论设置");
                    ui.horizontal_wrapped(|ui| {
                        if chip(
                            ui,
                            p,
                            if self.player.danmaku.enabled {
                                "弹幕开启"
                            } else {
                                "弹幕关闭"
                            },
                            self.player.danmaku.enabled,
                        )
                        .clicked()
                        {
                            toggle_enabled = true;
                        }
                        let source = self.player.danmaku.source.clone();
                        for (id, label) in [("official", "官方时间轴"), ("comments", "本集评论")]
                        {
                            if chip(ui, p, label, source == id).clicked() && source != id {
                                src_choice = Some(id.into());
                            }
                        }
                        if chip(ui, p, "恢复默认", false).clicked() {
                            reset = true;
                        }
                        if chip(ui, p, "收起", false).clicked() {
                            close = true;
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(translate("不透明度"))
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                        ui.add_sized(
                            [100.0, 18.0],
                            egui::Slider::new(&mut self.player.danmaku.opacity, 0.0..=100.0)
                                .suffix("%"),
                        );
                        ui.label(
                            egui::RichText::new(translate("字号"))
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                        ui.add_sized(
                            [90.0, 18.0],
                            egui::Slider::new(&mut self.player.danmaku.font_size, 12.0..=40.0),
                        );
                        ui.label(
                            egui::RichText::new(translate("速度"))
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                        ui.add_sized(
                            [90.0, 18.0],
                            egui::Slider::new(&mut self.player.danmaku.speed, 0.5..=3.0),
                        );
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(translate("显示区域"))
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                        for (id, label) in
                            [("quarter", "1/4 屏"), ("half", "半屏"), ("full", "全屏")]
                        {
                            if chip(ui, p, label, self.player.danmaku.area == id).clicked() {
                                self.player.danmaku.area = id.into();
                            }
                        }
                        ui.label(
                            egui::RichText::new(translate("密度"))
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                        for (id, label) in
                            [("sparse", "稀疏"), ("normal", "适中"), ("dense", "密集")]
                        {
                            if chip(ui, p, label, self.player.danmaku.density == id).clicked() {
                                self.player.danmaku.density = id.into();
                            }
                        }
                        ui.label(
                            egui::RichText::new(translate("运动"))
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                        for (id, label) in [("scroll", "滚动"), ("static", "静止")] {
                            if chip(ui, p, label, self.player.danmaku.motion_mode == id).clicked() {
                                self.player.danmaku.motion_mode = id.into();
                            }
                        }
                        ui.checkbox(
                            &mut self.player.danmaku.sensitive_filter,
                            translate("敏感词过滤"),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(translate("屏蔽词"))
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                        ui.add(
                            egui::TextEdit::multiline(&mut self.player.danmaku.blocked_words)
                                .hint_text(translate("用逗号或换行分隔"))
                                .desired_width(400.0)
                                .desired_rows(1),
                        );
                        if chip(ui, p, "应用屏蔽词", false).clicked() {
                            let source = self.player.danmaku.source.clone();
                            let result = self.backend.danmaku(
                                &self.player.series_id,
                                &self
                                    .player
                                    .episode()
                                    .map(|e| e.vid.clone())
                                    .unwrap_or_default(),
                                &source,
                            );
                            self.player.update_danmaku_from_backend(&result);
                            if source == "comments" {
                                self.player.comment_to_danmaku();
                            }
                        }
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        let resp = text_field(
                            ui,
                            &mut self.player.danmaku_draft,
                            &translate("发送弹幕（最多 200 字）"),
                            320.0,
                        );
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            send = true;
                        }
                        if primary_button(ui, p, "发送弹幕").clicked() {
                            send = true;
                        }
                        if chip(
                            ui,
                            p,
                            if self.player.selection_panel.as_deref() == Some("comments") {
                                "收起评论"
                            } else {
                                "查看评论"
                            },
                            self.player.selection_panel.as_deref() == Some("comments"),
                        )
                        .clicked()
                        {
                            close_comments =
                                self.player.selection_panel.as_deref() == Some("comments");
                        }
                        if chip(ui, p, "评论转弹幕", false).clicked() {
                            convert = true;
                        }
                    });
                    if self.player.selection_panel.as_deref() == Some("comments") {
                        ui.separator();
                        section_title(
                            ui,
                            p,
                            &translate(&format!("本集评论 · {}", self.player.comment_items.len())),
                        );
                        egui::ScrollArea::vertical()
                            .id_salt("player-comments-list")
                            .max_height(160.0)
                            .show(ui, |ui| {
                                for c in self.player.comment_items.iter().take(12) {
                                    ui.horizontal(|ui| {
                                        let author = if c.author.is_empty() {
                                            translate("观众")
                                        } else {
                                            c.author.clone()
                                        };
                                        badge(ui, p, &author, p.text_secondary, p.inset);
                                        ui.label(
                                            egui::RichText::new(&c.content)
                                                .size(12.0)
                                                .color(p.text),
                                        );
                                        caption(
                                            ui,
                                            p,
                                            translate(&format!("♥ {} {:.0}分", c.likes, c.rating)),
                                        );
                                    });
                                }
                            });
                        ui.horizontal(|ui| {
                            let resp = text_field(
                                ui,
                                &mut self.player.comment_draft,
                                &translate("发表本集评论（需登录）"),
                                360.0,
                            );
                            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                *send_comment = true;
                            }
                            if primary_button(ui, p, "发送评论").clicked() {
                                *send_comment = true;
                            }
                        });
                    }
                });
                if toggle_enabled {
                    self.player.toggle_danmaku();
                }
                if let Some(src) = src_choice {
                    *danmaku_source = Some(src);
                }
                if reset {
                    *reset_danmaku = true;
                }
                if send {
                    *send_danmaku = true;
                }
                if convert {
                    self.player.set_danmaku_source("comments");
                    self.player.comment_to_danmaku();
                }
                if close_comments {
                    self.player.selection_panel = Some("danmaku".into());
                }
                if close {
                    self.player.selection_panel = None;
                }
            }
            "comments" => {
                let mut close = false;
                let mut convert = false;
                card_frame(p).show(ui, |ui| {
                    section_title(
                        ui,
                        p,
                        &translate(&format!(
                            "本集评论 · {} 条",
                            self.player.comment_items.len()
                        )),
                    );
                    ui.horizontal_wrapped(|ui| {
                        if chip(ui, p, "评论转弹幕", false).clicked() {
                            convert = true;
                        }
                        if chip(ui, p, "打开弹幕设置", false).clicked() {
                            self.player.selection_panel = Some("danmaku".into());
                        }
                        if chip(ui, p, "收起", false).clicked() {
                            close = true;
                        }
                    });
                    egui::ScrollArea::vertical()
                        .id_salt("player-comments-panel")
                        .max_height(200.0)
                        .show(ui, |ui| {
                            for c in self.player.comment_items.iter().take(15) {
                                ui.horizontal_wrapped(|ui| {
                                    let author = if c.author.is_empty() {
                                        translate("观众")
                                    } else {
                                        c.author.clone()
                                    };
                                    badge(ui, p, &author, p.text_secondary, p.inset);
                                    ui.label(
                                        egui::RichText::new(&c.content).size(12.0).color(p.text),
                                    );
                                    caption(
                                        ui,
                                        p,
                                        translate(&format!("♥ {} · {:.1}分", c.likes, c.rating)),
                                    );
                                });
                            }
                        });
                    ui.horizontal(|ui| {
                        let resp = text_field(
                            ui,
                            &mut self.player.comment_draft,
                            &translate("发表本集评论（需登录）"),
                            360.0,
                        );
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            *send_comment = true;
                        }
                        if primary_button(ui, p, "发送评论").clicked() {
                            *send_comment = true;
                        }
                    });
                });
                if convert {
                    self.player.set_danmaku_source("comments");
                    self.player.danmaku_loaded = false;
                    self.player.comment_to_danmaku();
                    self.player.toast = translate("已使用评论作为弹幕源");
                    self.player.toast_at_ms = now_ms();
                }
                if close {
                    self.player.selection_panel = None;
                }
            }
            "cast" => {
                card_frame(p).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        section_title(ui, p, "投屏");
                        if chip(ui, p, "收起", false).clicked() {
                            self.player.cast_open = false;
                            self.player.selection_panel = None;
                        }
                    });
                    muted(
                        ui,
                        p,
                        "展开播放器下方投屏面板，搜索并控制局域网 DLNA 投屏设备。",
                    );
                });
            }
            "more" => {
                let mut close = false;
                card_frame(p).show(ui, |ui| {
                    section_title(ui, p, "播放设置与更多操作");
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(translate("跳过片头(秒)"))
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut self.player_ui.intro_input)
                                .desired_width(60.0),
                        );
                        ui.label(
                            egui::RichText::new(translate("跳过片尾(秒)"))
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut self.player_ui.outro_input)
                                .desired_width(60.0),
                        );
                        if primary_button(ui, p, "保存跳过设置").clicked() {
                            *apply_skip = true;
                        }
                        if !self.player_ui.skip_notice.is_empty() {
                            caption(ui, p, &self.player_ui.skip_notice);
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(translate("画质增强"))
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                        for (mode, label) in [
                            ("original", "原画"),
                            ("sharpen", "锐化"),
                            ("anime4k", "Anime4K 2×"),
                        ] {
                            if chip(ui, p, label, self.player.enhancement_mode == mode).clicked()
                                && self.player.enhancement_mode != mode
                            {
                                self.player.set_enhancement(mode);
                                self.player.enhancement_status = if mode == "anime4k" {
                                    translate("Anime4K 2× CPU 超分与锐化已启用")
                                } else if mode == "sharpen" {
                                    translate("实时像素锐化已启用")
                                } else {
                                    String::new()
                                };
                            }
                        }
                        ui.add_sized(
                            [100.0, 18.0],
                            egui::Slider::new(&mut self.player.enhancement_strength, 0.0..=100.0),
                        );
                        caption(ui, p, translate(self.player.enhancement_label()));
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(translate("解码器"))
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                        for (id, label) in [
                            ("auto", "自动"),
                            ("compat", "兼容软件解"),
                            ("native", "原生硬解"),
                        ] {
                            if chip(ui, p, label, self.player.decoder_mode == id).clicked() {
                                self.player.decoder_mode = id.into();
                            }
                        }
                        ui.label(
                            egui::RichText::new(translate("音量"))
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                        ui.add_sized(
                            [80.0, 18.0],
                            egui::Slider::new(&mut self.player.volume, 0.0..=1.0).show_value(false),
                        );
                        ui.checkbox(&mut self.player.muted, translate("静音"));
                    });
                    ui.horizontal_wrapped(|ui| {
                        if chip(ui, p, "📷 截图", false).clicked() {
                            *screenshot = true;
                        }
                        if chip(ui, p, "画中画小窗", false).clicked() {
                            self.player.toggle_floating();
                            if !self.player.floating {
                                self.apply_floating_viewport(ctx);
                            }
                            ctx.request_repaint();
                        }
                        if chip(ui, p, "铺满窗口", false).clicked() {
                            let v = !self.player.window_fill;
                            self.player.set_window_fill(v);
                        }
                        if chip(ui, p, "全屏", false).clicked() {
                            self.player.toggle_fullscreen();
                            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(
                                self.player.fullscreen,
                            ));
                        }
                        if chip(ui, p, "合并下载", false).clicked() {
                            self.player.open_merge_dialog();
                        }
                        if chip(ui, p, "暂停并记录进度", false).clicked() {
                            *record_pause = true;
                            if !self.player.paused {
                                self.player.toggle_play();
                            }
                        }
                        if chip(ui, p, "清理当前播放", false).clicked() {
                            *cmd_out =
                                Some(Cmd::Toast(translate("已重置播放器，可在剧库重新选择")));
                            self.player = PlayerState::new();
                        }
                        if chip(ui, p, "收起", false).clicked() {
                            close = true;
                        }
                    });
                    if !self.player.enhancement_status.is_empty() {
                        caption(ui, p, translate(&self.player.enhancement_status));
                    }
                    if !self.player_ui.notice.is_empty() {
                        caption(ui, p, translate(&self.player_ui.notice));
                    }
                });
                if close {
                    self.player.selection_panel = None;
                }
            }
            _ => {}
        }
    }

    fn player_empty_library(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        p: &Palette,
        cmds: &mut Vec<Cmd>,
    ) {
        crate::pages::page_header(
            ui,
            p,
            "我的剧库",
            "从剧库选择短剧，或加载本地视频文件后用 ffmpeg 适配器真实解码画面。",
        );
        let mut play: Option<(String, String)> = None;
        let mut load_local: Option<String> = None;
        card_frame(p).show(ui, |ui| {
            section_title(ui, p, "加载本地视频（ffmpeg 子进程）");
            muted(ui, p, "支持本地 MP4/MKV/WebM 等文件；提取画面帧、音频播放与截图均由 hg-gui 的 MediaEngine 适配器完成。");
            ui.horizontal_wrapped(|ui| {
                let resp = text_field(
                    ui,
                    &mut self.player_ui.local_path_input,
                    &translate("本地视频文件绝对路径"),
                    360.0,
                );
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    load_local = Some(self.player_ui.local_path_input.trim().to_string());
                }
                if primary_button(ui, p, "加载并播放").clicked() {
                    load_local = Some(self.player_ui.local_path_input.trim().to_string());
                }
                if let Ok(env_path) = std::env::var("HG_GUI_LOCAL_VIDEO") {
                    if !env_path.is_empty() && chip(ui, p, "使用 HG_GUI_LOCAL_VIDEO", false).clicked() {
                        load_local = Some(env_path);
                    }
                }
            });
            if !self.player_ui.local_error.is_empty() {
                ui.label(
                    egui::RichText::new(translate(&self.player_ui.local_error))
                        .size(12.0)
                        .color(p.danger),
                );
            }
            caption(
                ui,
                p,
                translate(&format!(
                    "ffmpeg/ffprobe 可用性：{}",
                    if self.engine.is_available() {
                        translate("可用")
                    } else {
                        translate("未检测到（需安装 ffmpeg）")
                    }
                )),
            );
        });
        ui.add_space(6.0);
        let series = self.backend.series_list();
        card_frame(p).show(ui, |ui| {
            ui.horizontal(|ui| {
                section_title(ui, p, "最近剧集（观看/下载过的系列）");
                if chip(ui, p, "从剧库选择系列", false).clicked() {
                    let list = self.backend.series_list();
                    self.player.open_picker(list);
                }
                if chip(ui, p, "去发现短剧", false).clicked() {
                    cmds.push(Cmd::Navigate(Page::Browse));
                }
                if chip(ui, p, "去搜索短剧", false).clicked() {
                    cmds.push(Cmd::Navigate(Page::Search));
                }
            });
            if series.is_empty() {
                muted(ui, p, "剧库为空。先在发现或搜索中播放/下载一部短剧。");
            }
            for s in series {
                let sid = jstr(&s, "series_id");
                let title = jstr(&s, "series_title");
                let total = ji64(&s, "total", 0);
                ui.horizontal_wrapped(|ui| {
                    let resp = chip(
                        ui,
                        p,
                        &translate(&format!("▶ {}", truncate_chars(&title, 26))),
                        false,
                    );
                    if resp.clicked() {
                        play = Some((sid.clone(), title.clone()));
                    }
                    caption(ui, p, translate(&format!("{total} 集")));
                });
            }
        });
        if let Some(item) = jarr(&self.backend.local_library(), "items")
            .first()
            .cloned()
        {
            ui.add_space(6.0);
            card_frame(p).show(ui, |ui| {
                section_title(ui, p, "本机收藏");
                muted(
                    ui,
                    p,
                    format!("{} · {}", jstr(&item, "id"), jstr(&item, "title")),
                );
            });
        }
        if let Some(path) = load_local {
            if path.is_empty() {
                self.player_ui.local_error = translate("请输入本地视频路径");
            } else if !Path::new(&path).exists() {
                self.player_ui.local_error = translate(&format!("文件不存在：{path}"));
            } else {
                self.player_ui.local_error.clear();
                // Create a single-episode local series so the player UI can render it.
                let fallback_title = translate("本地视频");
                let detail = json!({
                    "series_id": "local-file",
                    "series_title": Path::new(&path).file_name().and_then(|s| s.to_str()).unwrap_or(fallback_title.as_str()),
                    "description": translate("本地视频文件（ffmpeg 适配器）"),
                    "total": 1,
                    "episodes": [{"vid": "local-1", "vid_index": 1, "title": translate("本地文件"), "local_path": path, "downloaded": true}]
                });
                self.open_player_detail(detail, 1, false, true);
            }
        }
        if let Some((sid, title)) = play {
            cmds.push(Cmd::PlaySeries {
                series_id: sid,
                title,
                vid_index: 0,
                resume: true,
            });
        }
        // Series picker modal for empty library.
        if self.player.picker_open {
            let mut query = std::mem::take(&mut self.player.picker_query);
            let mut open = true;
            let chosen = crate::pages::search::series_picker_modal(
                ctx,
                p,
                &mut query,
                &self.player.series_list.clone(),
                &mut open,
            );
            self.player.picker_query = query;
            self.player.picker_open = open;
            if let Some((sid, title)) = chosen {
                cmds.push(Cmd::PlaySeries {
                    series_id: sid,
                    title,
                    vid_index: 0,
                    resume: true,
                });
            }
        }
    }
}

fn parse_hex_color(text: &str) -> Option<Color32> {
    let t = text.trim().trim_start_matches('#');
    if t.len() == 6 {
        let r = u8::from_str_radix(&t[0..2], 16).ok()?;
        let g = u8::from_str_radix(&t[2..4], 16).ok()?;
        let b = u8::from_str_radix(&t[4..6], 16).ok()?;
        Some(Color32::from_rgb(r, g, b))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::DemoBackend;
    use crate::media::MockEngine;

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

    fn render(app: &mut HgGuiApp, ctx: &egui::Context) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.render_ui(ctx));
    }

    #[test]
    fn floating_pip_window_renders_headlessly_without_panic() {
        let mut app = demo_app();
        let ctx = egui::Context::default();
        app.open_player_detail(
            json!({
                "series_id": "local-test",
                "series_title": "本地测试视频",
                "description": "MockEngine",
                "total": 1,
                "episodes": [
                    {"vid": "local-1", "vid_index": 1, "local_path": "/tmp/mock-video.mp4", "downloaded": true}
                ]
            }),
            1,
            false,
            true,
        );
        app.player.floating = true;
        render(&mut app, &ctx);
        assert!(app.error_boundary.is_none());
        render(&mut app, &ctx);
        assert!(app.error_boundary.is_none());
        assert!(app.player.floating);
        // Returning to the main window resumes normal player rendering.
        app.player.floating = false;
        render(&mut app, &ctx);
        assert!(app.error_boundary.is_none());
    }

    #[test]
    fn standalone_danmaku_export_transitions_against_demo_backend() {
        let mut app = demo_app();
        let dir = std::env::temp_dir().join(format!(
            "hg-gui-player-export-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        app.backend
            .save_settings(&json!({"root": dir.display().to_string()}))
            .unwrap();
        let sid = "7400000000000000004";
        app.player.series_id = sid.into();
        app.player.series_title = "长夜微光".into();
        app.player.current_index = 1;
        app.player.episodes = (1..=5)
            .map(|index| crate::player::Episode {
                vid: format!("{sid}-{index}"),
                vid_index: index,
                ..Default::default()
            })
            .collect();
        app.player_ui.group_series_id = sid.into();

        assert!(app.start_player_danmaku_only(Some(vec![1, 2, 3]), "全剧"));
        let progress = app.player_ui.player_text_export.as_ref().unwrap();
        assert_eq!(progress.status, "running");
        assert_eq!(progress.total, 3);
        let ctx = egui::Context::default();
        app.poll_player_text_export_inner(&ctx, true);
        let progress = app.player_ui.player_text_export.as_ref().unwrap();
        assert_eq!(progress.status, "running");
        assert_eq!(progress.done, 1);
        assert_eq!(progress.percent, 33);
        app.toggle_player_text_export_pause();
        assert_eq!(
            app.player_ui.player_text_export.as_ref().unwrap().status,
            "paused"
        );
        app.poll_player_text_export_inner(&ctx, true);
        let progress = app.player_ui.player_text_export.as_ref().unwrap();
        assert_eq!(progress.status, "paused");
        assert_eq!(progress.done, 1);
        app.toggle_player_text_export_pause();
        assert_eq!(
            app.player_ui.player_text_export.as_ref().unwrap().status,
            "running"
        );
        app.cancel_player_text_export();
        let progress = app.player_ui.player_text_export.as_ref().unwrap();
        assert_eq!(progress.status, "cancelled");
        assert!(!progress.is_active());
        app.poll_player_text_export_inner(&ctx, true);
        assert_eq!(
            app.player_ui.player_text_export.as_ref().unwrap().status,
            "cancelled"
        );

        assert!(app.start_player_danmaku_only(Some(vec![1, 2]), "第 1 集起"));
        app.poll_player_text_export_inner(&ctx, true);
        assert_eq!(
            app.player_ui.player_text_export.as_ref().unwrap().status,
            "running"
        );
        app.poll_player_text_export_inner(&ctx, true);
        let progress = app.player_ui.player_text_export.as_ref().unwrap();
        assert_eq!(progress.status, "done");
        assert_eq!(progress.done, 2);
        assert_eq!(progress.percent, 100);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn player_danmaku_toggle_persists_export_text_settings() {
        let mut app = demo_app();
        assert!(!app.player_export_danmaku_enabled());
        app.set_player_export_danmaku(true);
        assert!(app.player_export_danmaku_enabled());
        assert_eq!(app.settings_value["export_text"]["danmaku"], true);
        assert_eq!(app.backend.settings()["export_text"]["danmaku"], true);
        app.set_player_export_danmaku(false);
        assert!(!app.player_export_danmaku_enabled());
        assert_eq!(app.backend.settings()["export_text"]["danmaku"], false);
    }

    #[test]
    fn group_size_persists_and_group_movie_offsets_render_headlessly() {
        let mut app = demo_app();
        let ctx = egui::Context::default();
        let sid = "7400000000000000001";
        app.player.series_id = sid.into();
        app.player.series_title = "春日来信".into();
        app.player.episodes = (1..=10)
            .map(|index| crate::player::Episode {
                vid: format!("{sid}-{index}"),
                vid_index: index,
                ..Default::default()
            })
            .collect();
        app.apply_player_group_size(3, sid);
        assert_eq!(app.player.group_size, 3);
        assert_eq!(
            app.backend
                .kv_get(&format!("hongguo:episode-group:{sid}"))
                .as_deref(),
            Some("3")
        );
        app.player_ui.group_series_id.clear();
        app.player.group_size = 0;
        app.player.group_draft = "10".into();
        app.load_player_group_size();
        assert_eq!(app.player.group_size, 3);
        assert_eq!(app.player.group_draft, "3");

        let clips = vec![
            GroupMovieClipInfo {
                index: 1,
                vid: format!("{sid}-1"),
                start: 0.0,
                duration: 60.0,
            },
            GroupMovieClipInfo {
                index: 2,
                vid: format!("{sid}-2"),
                start: 60.0,
                duration: 60.0,
            },
            GroupMovieClipInfo {
                index: 3,
                vid: format!("{sid}-3"),
                start: 120.0,
                duration: 60.0,
            },
        ];
        app.player.current_index = 2;
        app.player.target_vid_index = 2;
        app.player
            .apply_group_movie("g1", "/tmp/mock-group.mp4", clips);
        app.player.position = 90.0;
        app.player.status = PlaybackStatus::Ready;
        app.player.paused = true;
        app.player_ui.group_series_id = sid.into();
        app.player_ui.last_series = sid.into();
        app.player_ui.last_episode = 2;
        app.page = Page::Player;
        render(&mut app, &ctx);
        assert!(app.error_boundary.is_none());
        assert!((app.player.displayed_position() - 30.0).abs() < 0.001);
        app.release_player_group_movie(false, false);
        assert!(app.player.group_movie_url.is_none());
        assert!(app.player.group_movie_id.is_none());
    }

    #[test]
    fn group_movie_prepares_and_falls_back_on_error() {
        let mut app = demo_app();
        let ctx = egui::Context::default();
        let sid = "7400000000000000004";
        app.player.series_id = sid.into();
        app.player.series_title = "长夜微光".into();
        app.player.episodes = (1..=2)
            .map(|index| crate::player::Episode {
                vid: format!("{sid}-{index}"),
                vid_index: index,
                online_url: Some(format!("https://example.com/{index}.mp4")),
                ..Default::default()
            })
            .collect();
        app.player.current_index = 1;
        app.player.target_vid_index = 1;
        app.player.status = PlaybackStatus::Ready;
        app.player.paused = true;
        app.player.duration = 60.0;
        app.player.group_size = 2;
        app.player.group_draft = "2".into();
        app.player_ui.group_series_id = sid.into();
        app.player_ui.last_series = sid.into();
        app.player_ui.last_episode = 1;
        app.page = Page::Player;
        render(&mut app, &ctx);
        assert!(app.error_boundary.is_none());
        assert!(app.player.group_movie_url.is_some());
        assert_eq!(app.player.group_movie_clips.len(), 2);

        app.player.status = PlaybackStatus::Error("broken".into());
        render(&mut app, &ctx);
        assert!(app.error_boundary.is_none());
        assert!(app.player.group_movie_url.is_none());
        assert!(app.player.group_movie_id.is_none());
        assert!(!app.player.toast.is_empty());
    }

    #[test]
    fn group_end_with_auto_delete_records_cleanup_report() {
        let mut app = demo_app();
        let ctx = egui::Context::default();
        let sid = "7400000000000000004";
        app.player.series_id = sid.into();
        app.player.series_title = "长夜微光".into();
        app.player.episodes = (1..=3)
            .map(|index| crate::player::Episode {
                vid: format!("{sid}-{index}"),
                vid_index: index,
                online_url: Some(format!("https://example.com/{index}.mp4")),
                ..Default::default()
            })
            .collect();
        app.player.current_index = 2;
        app.player.target_vid_index = 2;
        app.player.group_size = 2;
        app.player.group_draft = "2".into();
        app.player.auto_delete = true;
        app.player.auto_next = false;
        app.player.status = PlaybackStatus::Ready;
        app.player.paused = true;
        app.player.duration = 10.0;
        app.player.position = 9.99;
        app.player.group_movie_id = Some("g-cleanup".into());
        app.player.group_movie_url = Some("/tmp/mock-group-cleanup.mp4".into());
        app.player.group_movie_clips = vec![
            GroupMovieClipInfo {
                index: 1,
                vid: format!("{sid}-1"),
                start: 0.0,
                duration: 60.0,
            },
            GroupMovieClipInfo {
                index: 2,
                vid: format!("{sid}-2"),
                start: 60.0,
                duration: 60.0,
            },
        ];
        app.player_ui.group_series_id = sid.into();
        app.player_ui.last_series = sid.into();
        app.player_ui.last_episode = 2;
        app.player.paused = false;
        app.player.duration = 120.0;
        app.player.position = 119.99;
        app.page = Page::Player;
        render(&mut app, &ctx);
        assert!(app.error_boundary.is_none());
        let report = app.player.cleanup_report.as_ref().expect("cleanup report");
        assert!(!report.label.is_empty());
        assert_eq!(report.sid, sid);
        assert!(app.player.watched_in_group.is_empty());
    }

    #[test]
    fn modified_files_have_no_direct_untranslated_chinese_widget_strings() {
        let files = [
            ("player.rs", include_str!("../player.rs")),
            ("pages/player.rs", include_str!("player.rs")),
            ("pages/search.rs", include_str!("search.rs")),
            ("pages/browse.rs", include_str!("browse.rs")),
        ];
        let helpers = [
            "translate(",
            "chip(",
            "caption(",
            "muted(",
            "badge(",
            "section_title(",
            "primary_button(",
            "danger_button(",
            "page_header(",
            "text_field(",
            "poster_card(",
            "toast(",
            "kv_row(",
        ];
        let direct_calls = [
            "RichText::new(",
            "egui::Button::new(",
            "Button::new(",
            "ui.label(",
            "ui.button(",
            "on_hover_text(",
            "selected_text(",
            "selectable_label(",
            "ui.checkbox(",
            "hint_text(",
        ];
        for (name, source) in files {
            let source = source.split("#[cfg(test)]").next().unwrap_or(source);
            let chars: Vec<char> = source.chars().collect();
            let mut index = 0;
            while index < chars.len() {
                if chars[index] != '"' {
                    index += 1;
                    continue;
                }
                let start = index;
                index += 1;
                let mut literal = String::new();
                while index < chars.len() {
                    let ch = chars[index];
                    if ch == '\\' {
                        literal.push(ch);
                        if index + 1 < chars.len() {
                            literal.push(chars[index + 1]);
                        }
                        index += 2;
                        continue;
                    }
                    if ch == '"' {
                        break;
                    }
                    literal.push(ch);
                    index += 1;
                }
                let end = (index + 1).min(chars.len());
                let has_cjk = literal
                    .chars()
                    .any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch));
                if has_cjk {
                    let window_start = start.saturating_sub(240);
                    let window: String = chars[window_start..start].iter().collect();
                    let translated = helpers.iter().any(|helper| window.contains(helper));
                    let direct = direct_calls.iter().any(|call| window.contains(call));
                    if direct && !translated {
                        let line = chars[..start].iter().filter(|ch| **ch == '\n').count() + 1;
                        panic!(
                            "{name}:{line}: direct untranslated Chinese widget string {:?}",
                            literal
                        );
                    }
                }
                index = end;
            }
        }
    }

    #[test]
    fn remote_media_preparation_populates_prepared_path() {
        let mut app = demo_app();
        let ctx = egui::Context::default();
        app.player.series_id = "remote-test".into();
        app.player.series_title = "Remote test".into();
        app.player.episodes.push(crate::player::Episode {
            vid: "v1".into(),
            vid_index: 1,
            title: String::new(),
            ..Default::default()
        });
        app.player.current_index = 1;
        app.player.status = PlaybackStatus::Ready;
        app.player.paused = false;
        app.player.duration = 60.0;
        app.player.online_url = Some("https://example.com/video.mp4".into());
        app.player_ui.last_series = app.player.series_id.clone();
        app.player_ui.last_episode = 1;
        app.page = Page::Player;
        render(&mut app, &ctx);
        assert!(app.error_boundary.is_none());
        assert_eq!(app.player_ui.prepare_key, "https://example.com/video.mp4");
        assert_eq!(
            app.player_ui.prepared_local_path.as_deref(),
            Some("https://example.com/video.mp4")
        );
        assert!(app.player.status.is_ready());
    }

    #[test]
    fn player_auto_next_shortcut_shows_toast_and_ignores_immersive() {
        let mut app = demo_app();
        let before = app.player.auto_next;
        assert!(app.toggle_player_auto_next_shortcut(false));
        assert_ne!(app.player.auto_next, before);
        let expected = translate(if app.player.auto_next {
            "已开启自动连播"
        } else {
            "已关闭自动连播"
        });
        assert_eq!(app.player.toast, expected);

        let toggled = app.player.auto_next;
        assert!(!app.toggle_player_auto_next_shortcut(true));
        assert_eq!(
            app.player.auto_next, toggled,
            "immersive mode must ignore the autoNext shortcut"
        );

        // The real page shortcut toggles once and replaces the legacy toast.
        app.open_player_detail(
            json!({
                "series_id": "local-test",
                "series_title": "本地测试视频",
                "description": "MockEngine",
                "total": 1,
                "episodes": [
                    {"vid": "local-1", "vid_index": 1, "local_path": "/tmp/mock-video.mp4", "downloaded": true}
                ]
            }),
            1,
            false,
            true,
        );
        let ctx = egui::Context::default();
        render(&mut app, &ctx);
        let before_key = app.player.auto_next;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            events: vec![egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.render_ui(ctx));
        assert_eq!(app.player.auto_next, !before_key);
        let expected = translate(if app.player.auto_next {
            "已开启自动连播"
        } else {
            "已关闭自动连播"
        });
        assert_eq!(app.player.toast, expected);
    }

    #[test]
    fn player_merge_modal_supports_merge_danmaku_option() {
        assert_eq!(
            player_merge_options(true, true),
            json!({"deleteSources": true, "mergeDanmaku": true})
        );
        assert_eq!(
            player_merge_options(false, false),
            json!({"deleteSources": false, "mergeDanmaku": false})
        );
        let mut app = demo_app();
        let ctx = egui::Context::default();
        app.open_player_detail(
            json!({
                "series_id": "local-test",
                "series_title": "本地测试视频",
                "description": "MockEngine",
                "total": 1,
                "episodes": [
                    {"vid": "local-1", "vid_index": 1, "local_path": "/tmp/mock-video.mp4", "downloaded": true}
                ]
            }),
            1,
            false,
            true,
        );
        app.player.merge_danmaku = true;
        app.player.merge_dialog_open = true;
        render(&mut app, &ctx);
        assert!(app.error_boundary.is_none());
        assert!(app.player.merge_dialog_open);
        assert!(app.player.merge_danmaku);
    }

    #[test]
    fn player_natural_end_dedupes_and_resets_on_seek_or_resume() {
        let mut app = demo_app();
        let ctx = egui::Context::default();
        app.open_player_detail(
            json!({
                "series_id": "local-test",
                "series_title": "本地测试视频",
                "description": "MockEngine",
                "total": 2,
                "episodes": [
                    {"vid": "local-1", "vid_index": 1, "local_path": "/tmp/mock-video.mp4", "downloaded": true},
                    {"vid": "local-2", "vid_index": 2, "local_path": "/tmp/mock-video.mp4", "downloaded": true}
                ]
            }),
            1,
            false,
            true,
        );
        app.player.auto_next = false;
        app.player.duration = 30.0;
        app.player.position = 30.0;
        app.player.status = PlaybackStatus::Ready;
        app.player.paused = false;
        render(&mut app, &ctx);
        let key = app.player.ended_identity();
        assert_eq!(app.player.completion_handled_key, key);
        assert_eq!(app.player.current_index, 1);
        assert!(app.player.paused);

        // Repeated natural-end ticks for the same episode stay deduplicated.
        render(&mut app, &ctx);
        assert_eq!(app.player.completion_handled_key, key);
        assert_eq!(app.player.current_index, 1);

        // Seeking back clears the guard so a genuine replay can finish again.
        app.player.seek(5.0);
        assert!(app.player.completion_handled_key.is_empty());
        app.player.mark_current_completion_handled();
        assert_eq!(app.player.completion_handled_key, key);
        app.player.toggle_play();
        assert!(app.player.completion_handled_key.is_empty());
    }

    #[test]
    fn player_prepare_compares_normalized_media_urls() {
        let mut app = demo_app();
        let ctx = egui::Context::default();
        app.player.series_id = "remote-test".into();
        app.player.series_title = "Remote test".into();
        app.player.episodes.push(crate::player::Episode {
            vid: "v1".into(),
            vid_index: 1,
            ..Default::default()
        });
        app.player.current_index = 1;
        app.player.status = PlaybackStatus::Ready;
        app.player.paused = true;
        app.player.duration = 60.0;
        app.player.online_url = Some("https://example.com/video.mp4".into());
        app.player_ui.last_series = app.player.series_id.clone();
        app.player_ui.last_episode = 1;
        app.player_ui.prepare_key = "https://example.com".into();
        app.player_ui.prepared_local_path = Some("https://example.com/video.mp4".into());
        app.page = Page::Player;
        render(&mut app, &ctx);
        assert!(app.error_boundary.is_none());
        assert!(same_cached_media_url(
            "https://example.com",
            "https://example.com/"
        ));
        assert!(!same_cached_media_url("", "https://example.com"));
    }
}
