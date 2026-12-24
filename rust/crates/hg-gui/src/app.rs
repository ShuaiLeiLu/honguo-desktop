//! Application shell, navigation, commands and injectable backend orchestration.

use crate::backend::{
    Backend, DANMAKU_SOURCE_KEY, FEED_CHANNEL_KEY, HISTORY_DECISIONS_KEY, HISTORY_PREFS_KEY,
    IMMERSIVE_HIDDEN_KEY, IMMERSIVE_LOCK_KEY, ONLINE_QUALITY_KEY, POSTER_SIZE_KEY,
    REDUCED_MOTION_KEY, SIDEBAR_COLLAPSED_KEY, THEME_KEY,
};
use crate::media::{AudioControl, MediaEngine, VideoStream};
use crate::pages::account::AccountState;
use crate::pages::browse::{BrowseState, FeedState, ImmersiveState};
use crate::pages::extras::{
    AnnouncementUiState, CalendarState, RandomState, SequelState, UpdateUiState,
};
use crate::pages::library::{DownloadState, HistoryState};
use crate::pages::player::PlayerUiState;
use crate::pages::search::SearchState;
use crate::pages::settings::{SettingsSection, SettingsState};
use crate::player::PlayerState;
use crate::theme::{
    apply_style, install_fonts, Palette, PosterSize, ThemePreference, CONTENT_MAX_WIDTH,
    SETTINGS_MAX_WIDTH, SIDEBAR_COLLAPSED_WIDTH, SIDEBAR_WIDTH, TOOLBAR_HEIGHT,
};
use crate::util::{jarr, jbool, jf64, jstr, jstr_list, now_ms, truncate_chars};
use egui::{
    Color32, Context, Frame, Id, Key, Margin, RichText, ScrollArea, Stroke, TextEdit,
    TopBottomPanel, Ui,
};
use hg_desktop::tray::{
    build_tray_menu, create_native_tray, current_app_title, NativeTrayHandle, TrayBackend,
    TrayEvent,
};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

pub const SIDEBAR_HIDDEN_KEY: &str = "hongguo:hidden-sidebar-items:v1";
pub const SHORTCUTS_KEY: &str = "hongguo:shortcuts";
pub const PURE_WATCH_STATE_KEY: &str = "hongguo:pure-watch-mode:v1";
pub const LANGUAGE_KEY: &str = "hongguo:language";
pub const LAST_PAGE_KEY: &str = "hongguo:last-page";
pub const SKIP_INTRO_KEY: &str = "hongguo:skip-intro";
pub const SKIP_OUTRO_KEY: &str = "hongguo:skip-outro";
pub const FALLBACK_VERSION: &str = "10.2.7";

fn viewport_min_size(stealth: bool, layout: &str) -> egui::Vec2 {
    if stealth {
        egui::vec2(260.0, 320.0)
    } else if layout == "portrait" {
        egui::vec2(340.0, 480.0)
    } else {
        egui::vec2(640.0, 440.0)
    }
}

fn viewport_window_size(stealth: bool, layout: &str) -> egui::Vec2 {
    if stealth {
        egui::vec2(400.0, 600.0)
    } else if layout == "portrait" {
        egui::vec2(480.0, 860.0)
    } else {
        egui::vec2(1480.0, 760.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Page {
    Browse,
    Feed,
    Immersive,
    Search,
    Player,
    History,
    Downloads,
    Account,
    Settings,
    Calendar,
    Random,
    Sequels,
}

impl Page {
    pub fn id(self) -> &'static str {
        match self {
            Self::Browse => "browse",
            Self::Feed => "feed",
            Self::Immersive => "immersive",
            Self::Search => "download",
            Self::Player => "player",
            Self::History => "history",
            Self::Downloads => "manager",
            Self::Account => "account",
            Self::Settings => "settings",
            Self::Calendar => "calendar",
            Self::Random => "random",
            Self::Sequels => "sequels",
        }
    }
    pub fn title_text(self) -> String {
        crate::pages::translate(self.title())
    }
    pub fn title(self) -> &'static str {
        match self {
            Self::Browse => "发现短剧",
            Self::Feed => "热播推荐",
            Self::Immersive => "沉浸刷剧",
            Self::Search => "搜索短剧",
            Self::Player => "我的剧库",
            Self::History => "观看记录",
            Self::Downloads => "下载管理",
            Self::Account => "红果账号",
            Self::Settings => "设置",
            Self::Calendar => "上新日历",
            Self::Random => "随机观剧",
            Self::Sequels => "续作查找",
        }
    }
    pub fn parse(id: &str) -> Self {
        match id {
            "browse" => Self::Browse,
            "feed" => Self::Feed,
            "immersive" => Self::Immersive,
            "download" | "search" => Self::Search,
            "player" => Self::Player,
            "history" => Self::History,
            "manager" | "downloads" => Self::Downloads,
            "account" => Self::Account,
            "calendar" => Self::Calendar,
            "random" => Self::Random,
            "sequels" => Self::Sequels,
            _ => Self::Settings,
        }
    }
    pub fn icon(self) -> &'static str {
        match self {
            Self::Browse => "◈",
            Self::Feed => "▲",
            Self::Immersive => "▶",
            Self::Search => "⌕",
            Self::Player => "▤",
            Self::History => "◷",
            Self::Downloads => "⇩",
            Self::Account => "◉",
            Self::Settings => "⚙",
            Self::Calendar => "▦",
            Self::Random => "✦",
            Self::Sequels => "⇢",
        }
    }
    pub fn is_main_nav(self) -> bool {
        matches!(
            self,
            Self::Browse
                | Self::Feed
                | Self::Immersive
                | Self::Search
                | Self::Player
                | Self::History
                | Self::Downloads
                | Self::Account
        )
    }
}

#[derive(Debug, Clone)]
pub enum Cmd {
    Navigate(Page),
    OpenSettings(SettingsSection),
    Back,
    SearchFor {
        keyword: String,
        source: String,
    },
    OpenSeriesDetail {
        series_id: String,
        title: String,
        episode: Option<i64>,
    },
    PlaySeries {
        series_id: String,
        title: String,
        vid_index: i64,
        resume: bool,
    },
    OpenPlayerDetail {
        detail: Value,
        vid_index: i64,
        resume: bool,
        auto_play: bool,
    },
    QueueEpisodes {
        series_id: String,
        series_title: String,
        cover: String,
        episodes: Vec<i64>,
        quality: String,
        export: Value,
    },
    SettingsChanged(Value),
    ReloadSettings,
    Toast(String),
}

pub struct HgGuiApp {
    pub backend: Box<dyn Backend>,
    pub engine: Box<dyn MediaEngine>,
    pub app_info: Value,
    pub page: Page,
    pub page_history: Vec<Page>,
    pub sidebar_collapsed: bool,
    pub hidden_sidebar: Vec<String>,
    pub pure_watch_mode: bool,
    pub theme_pref: ThemePreference,
    pub system_dark: bool,
    pub poster_size: PosterSize,
    pub reduced_motion: bool,
    pub zoom: f32,
    pub language: String,
    pub settings_value: Value,
    pub global_search: String,
    pub toast: String,
    pub toast_at: i64,
    pub error_boundary: Option<String>,
    pub simulated_panic_once: bool,
    pub frame_count: u64,
    pub smoke_frames: Option<u64>,
    pub last_frame_time: Instant,
    pub browse: BrowseState,
    pub feed: FeedState,
    pub immersive: ImmersiveState,
    pub search: SearchState,
    pub player: PlayerState,
    pub player_ui: PlayerUiState,
    pub history: HistoryState,
    pub downloads: DownloadState,
    pub account: AccountState,
    pub settings: SettingsState,
    pub calendar: CalendarState,
    pub random: RandomState,
    pub sequel: SequelState,
    pub announcement: AnnouncementUiState,
    pub update: UpdateUiState,
    pub desktop_state_cache: Value,
    pub desktop_poll_at: Instant,
    pub viewport_ready: bool,
    pub last_native_opacity: f32,
    pub native_opacity_applied: bool,
    pub immersive_stream: Option<Box<dyn VideoStream>>,
    pub immersive_audio: Option<Box<dyn AudioControl>>,
    pub immersive_texture: Option<egui::TextureHandle>,
    pub immersive_aspect: Option<f32>,
    pub immersive_key: String,
    pub immersive_url: String,
    pub immersive_headers: Vec<(String, String)>,
    pub immersive_decrypt: Option<String>,
    pub immersive_fallback: bool,
    pub immersive_last_extract: Instant,
    pub keep_awake_active: bool,
    pub native_tray: Option<NativeTrayHandle>,
    pub allow_close: bool,
    pub single_instance_activate: Option<Arc<AtomicBool>>,
    pub boss_was_hidden: bool,
    tray_menu_signature: Option<(String, bool, bool)>,
    native_tray_failed: bool,
}

impl HgGuiApp {
    pub fn new(backend: Box<dyn Backend>, engine: Box<dyn MediaEngine>) -> Self {
        let mut backend = backend;
        let app_info = backend.app_info();
        let mut settings_value = backend.settings();
        if let Some(z) = backend
            .kv_get("hg-gui:ui-zoom")
            .and_then(|v| v.parse::<f64>().ok())
        {
            if let Some(obj) = settings_value.as_object_mut() {
                obj.insert("ui_zoom".into(), json!(z));
            }
        }
        if let Some(b) = backend
            .kv_get("hg-gui:builtin-sources")
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        {
            if let Some(obj) = settings_value.as_object_mut() {
                obj.insert("builtin_sources".into(), b);
            }
        }
        let theme_pref =
            ThemePreference::parse(&backend.kv_get(THEME_KEY).unwrap_or_else(|| "system".into()));
        let poster_size = PosterSize::parse(
            &backend
                .kv_get(POSTER_SIZE_KEY)
                .unwrap_or_else(|| "standard".into()),
        );
        let reduced_motion = backend.kv_get(REDUCED_MOTION_KEY).as_deref() == Some("1");
        let sidebar_collapsed = backend.kv_get(SIDEBAR_COLLAPSED_KEY).as_deref() == Some("1");
        let hidden_sidebar: Vec<String> = backend
            .kv_get(SIDEBAR_HIDDEN_KEY)
            .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
            .unwrap_or_default();
        let pure_watch_mode = settings_value
            .get("pure_watch_mode")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || backend.kv_get(PURE_WATCH_STATE_KEY).as_deref() == Some("1");
        let language = backend
            .kv_get(LANGUAGE_KEY)
            .unwrap_or_else(|| "system".to_string());
        let zoom = settings_value
            .get("ui_zoom")
            .and_then(Value::as_f64)
            .unwrap_or(1.0) as f32;

        crate::pages::set_language(&language);
        let hidden_set: HashSet<&str> = hidden_sidebar.iter().map(|s| s.as_str()).collect();
        let mut page = Page::Browse;
        for candidate in [
            Page::Browse,
            Page::Feed,
            Page::Immersive,
            Page::Search,
            Page::Player,
            Page::History,
            Page::Downloads,
            Page::Account,
        ] {
            if hidden_set.contains(candidate.id()) {
                continue;
            }
            if pure_watch_mode && matches!(candidate, Page::Feed | Page::Immersive | Page::Account)
            {
                continue;
            }
            page = candidate;
            break;
        }
        if let Ok(start) = std::env::var("HG_GUI_START_PAGE") {
            page = Page::parse(start.trim());
        }
        if let Some(saved) = backend.kv_get(LAST_PAGE_KEY) {
            if std::env::var("HG_GUI_START_PAGE").is_err() && !saved.is_empty() {
                let candidate = Page::parse(&saved);
                if candidate != Page::Settings {
                    page = candidate;
                }
            }
        }
        let smoke_frames = std::env::var("HG_GUI_SMOKE_FRAMES")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok());

        let announcement_prefs = backend
            .announcement_action("preferences", &json!({}))
            .get("preferences")
            .cloned()
            .unwrap_or_else(|| json!({"normalEnabled": true, "emergencyEnabled": true}));
        let current = backend.announcement_action("current", &json!({}));
        let current_announcement = current
            .get("announcement")
            .cloned()
            .filter(|v| !v.is_null());
        let info_version = {
            let version = jstr(&app_info, "version");
            if version.trim().is_empty() {
                FALLBACK_VERSION.to_string()
            } else {
                version.trim().to_string()
            }
        };
        let mut update_status = backend.update_action("status", &json!({}));
        if jstr(&update_status, "currentVersion").trim().is_empty() {
            if let Some(obj) = update_status.as_object_mut() {
                obj.insert("currentVersion".into(), json!(info_version));
            }
        }

        let mut settings = SettingsState::new();
        settings.draft = settings_value.clone();
        settings.pure_watch = pure_watch_mode;
        settings.hidden_sidebar = hidden_sidebar.clone();
        settings.zoom_draft = zoom;
        settings.theme_draft = theme_pref.as_str().to_string();
        settings.poster_draft = poster_size.as_str().to_string();
        settings.reduced_motion_draft = reduced_motion;
        settings.danmaku_source = backend
            .kv_get(DANMAKU_SOURCE_KEY)
            .unwrap_or_else(|| "official".into());

        let mut history = HistoryState::new();
        history.decisions = backend
            .kv_get(HISTORY_DECISIONS_KEY)
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .unwrap_or_else(|| json!({}));
        history.prefs = backend
            .kv_get(HISTORY_PREFS_KEY)
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .unwrap_or_else(|| json!({"hideLowSeasons": false, "grouping": true}));

        let mut immersive = ImmersiveState::default();
        immersive.hidden = backend
            .kv_get(IMMERSIVE_HIDDEN_KEY)
            .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
            .unwrap_or_default();
        immersive.locked = backend.kv_get(IMMERSIVE_LOCK_KEY).as_deref() == Some("1");
        immersive.source = "hongguo".into();
        immersive.tab = "hot-drama".into();

        let mut search = SearchState::default();
        search.quality = "auto".into();
        search.source = "hongguo".into();
        search.tab = "search".into();

        let mut browse = BrowseState::default();
        browse.source = "hongguo".into();
        browse.channel = backend
            .kv_get("hongguo.catalog.channel.v1")
            .unwrap_or_else(|| "app".into());
        browse.category = "real-drama".into();
        browse.completion = "all".into();
        browse.sort = "default".into();
        browse.quality = "auto".into();
        browse.export = json!({"danmaku": false, "comments": false, "reviews": false});
        browse.rating = 8.7;
        browse.short_intro = String::new();

        let mut feed = FeedState::default();
        feed.source = "hongguo".into();
        feed.channel = backend
            .kv_get(FEED_CHANNEL_KEY)
            .unwrap_or_else(|| "app".into());
        feed.tab = "ranking".into();
        feed.category = "hot-drama".into();

        let mut downloads = DownloadState::default();
        downloads.page = 1;
        downloads.per_page = 8;
        downloads.nas_quality = "auto".into();
        downloads.nas_folder = true;

        let mut account = AccountState::new();
        account.region = "86".into();
        account.tab = "history".into();
        account.message_group = 10;
        account.fav_sort = "collected".into();

        let mut calendar = CalendarState::default();
        calendar.month_offset = 0;
        let mut random = RandomState::default();
        random.category = "real-drama".into();
        random.source = "hongguo".into();
        let mut sequel = SequelState::default();
        sequel.direction = "next".into();
        let mut announcement = AnnouncementUiState::default();
        announcement.prefs = announcement_prefs;
        announcement.loaded = true;
        announcement.visible = current_announcement.is_some()
            && std::env::var("HG_GUI_SKIP_ANNOUNCEMENT").ok().as_deref() != Some("1");
        announcement.current = current_announcement;
        let mut update = UpdateUiState::default();
        update.status = update_status.clone();
        update.notice_visible = update_status
            .get("hasUpdate")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            && backend.kv_get("hongguo:update-dismissed:v1").as_deref()
                != Some(
                    update_status
                        .get("version")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                );
        settings.update_status = update_status;
        settings.proxy_status = backend.proxy_action("status", &json!({}));
        settings.draft_proxy = settings_value.clone();

        let mut app = Self {
            backend,
            engine,
            app_info,
            page,
            page_history: Vec::new(),
            sidebar_collapsed,
            hidden_sidebar,
            pure_watch_mode,
            theme_pref,
            system_dark: false,
            poster_size,
            reduced_motion,
            zoom,
            language,
            settings_value,
            global_search: String::new(),
            toast: String::new(),
            toast_at: 0,
            error_boundary: None,
            simulated_panic_once: false,
            frame_count: 0,
            smoke_frames,
            last_frame_time: Instant::now(),
            browse,
            feed,
            immersive,
            search,
            player: PlayerState::new(),
            player_ui: PlayerUiState::default(),
            history,
            downloads,
            account,
            settings,
            calendar,
            random,
            sequel,
            announcement,
            update,
            desktop_state_cache: Value::Null,
            desktop_poll_at: Instant::now() - std::time::Duration::from_secs(1),
            viewport_ready: false,
            last_native_opacity: 1.0,
            native_opacity_applied: false,
            immersive_stream: None,
            immersive_audio: None,
            immersive_texture: None,
            immersive_aspect: None,
            immersive_key: String::new(),
            immersive_url: String::new(),
            immersive_headers: Vec::new(),
            immersive_decrypt: None,
            immersive_fallback: false,
            immersive_last_extract: Instant::now(),
            keep_awake_active: false,
            native_tray: None,
            allow_close: false,
            single_instance_activate: None,
            boss_was_hidden: false,
            tray_menu_signature: None,
            native_tray_failed: false,
        };
        // Restore persisted shortcuts and player options.
        let shortcuts = app
            .backend
            .kv_get(SHORTCUTS_KEY)
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .unwrap_or(Value::Null);
        app.settings.shortcuts = hg_core::shortcuts::default_shortcuts();
        if let Some(obj) = shortcuts.as_object() {
            for (k, v) in obj {
                if let Some(s) = v.as_str() {
                    app.settings.shortcuts.insert(k.clone(), s.to_string());
                }
            }
        }
        app.settings.speed_step = hg_core::shortcuts::normalize_speed_step(
            app.settings
                .shortcuts
                .get("speedStep")
                .and_then(|s| s.parse::<f64>().ok()),
        );
        app.sync_engine_proxy();
        app.settings.loaded = true;
        app.settings.section = SettingsSection::Basic;
        app.settings.boss_accelerator = "CommandOrControl+Shift+H".to_string();
        let boss = app.backend.desktop_action("boss_key_get", &json!({}));
        app.settings.boss_enabled = boss
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if let Some(acc) = boss.get("accelerator").and_then(Value::as_str) {
            if !acc.is_empty() {
                app.settings.boss_accelerator = acc.to_string();
            }
        }
        if let Some(region) = app.settings_value.get("stealth_wake_region") {
            app.settings.load_stealth(region);
        }
        if let Some(sources) = app
            .settings_value
            .get("custom_sources")
            .and_then(Value::as_array)
        {
            app.settings.custom_sources = sources.clone();
        }
        app.settings.load_source_state(&mut *app.backend);
        app.settings.load_diagnostics(&mut *app.backend);
        app.settings.load_announcement_prefs(&mut *app.backend);
        app.settings.load_shortcuts();
        app.settings.load_builtin_sources();
        app
    }

    pub fn toast(&mut self, text: impl Into<String>) {
        let text = text.into();
        let text = crate::pages::translate(&text);
        self.toast = text;
        self.toast_at = now_ms();
    }

    /// Register the single-instance activation flag polled from the event loop.
    pub fn set_single_instance_signal(&mut self, flag: Arc<AtomicBool>) {
        self.single_instance_activate = Some(flag);
    }

    fn can_create_native_tray() -> bool {
        if cfg!(test) || std::env::var("HG_GUI_SMOKE_FRAMES").is_ok() {
            return false;
        }
        if std::env::var("HG_GUI_NO_TRAY").ok().as_deref() == Some("1") {
            return false;
        }
        #[cfg(target_os = "linux")]
        {
            if std::env::var_os("DISPLAY").is_none()
                && std::env::var_os("WAYLAND_DISPLAY").is_none()
            {
                return false;
            }
        }
        true
    }

    fn sync_native_tray(&mut self) {
        let tray_enabled = self
            .settings_value
            .get("tray_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let state = if self.desktop_state_cache.is_object() {
            self.desktop_state_cache.clone()
        } else {
            self.backend.desktop_action("state", &json!({}))
        };
        let passthrough =
            jbool(&state, "passthrough", false) || jbool(&state, "mousePassthrough", false);
        let hidden_to_tray = jbool(&state, "hiddenToTray", false);
        let stealth = jbool(&state, "stealthMode", false);
        let want_tray = tray_enabled || hidden_to_tray || passthrough;
        if want_tray
            && self.native_tray.is_none()
            && !self.native_tray_failed
            && Self::can_create_native_tray()
        {
            let language = crate::pages::current_language();
            let raw_title = jstr(&self.app_info, "appName");
            let title = current_app_title(language, &raw_title, false, None);
            match create_native_tray(&title) {
                Ok(handle) => {
                    self.native_tray = Some(handle);
                    self.tray_menu_signature = None;
                    self.native_tray_failed = false;
                }
                Err(_) => {
                    self.native_tray_failed = true;
                }
            }
        }
        if !want_tray {
            if self.native_tray.is_some() {
                self.native_tray = None;
                self.tray_menu_signature = None;
            }
            self.native_tray_failed = false;
            return;
        }
        if let Some(tray) = self.native_tray.as_ref() {
            let language = crate::pages::current_language().to_string();
            let raw_title = jstr(&self.app_info, "appName");
            let title = current_app_title(&language, &raw_title, false, None);
            let signature = (language.clone(), passthrough, stealth);
            if self.tray_menu_signature.as_ref() != Some(&signature) {
                let _ = tray.set_tooltip(&title);
                let items = build_tray_menu(&language, &title, passthrough, stealth);
                let _ = tray.set_menu(&items);
                self.tray_menu_signature = Some(signature);
            }
        }
    }

    fn poll_native_tray_events(&mut self, ctx: &Context) {
        let mut events = Vec::new();
        if let Some(tray) = self.native_tray.as_ref() {
            while let Some(event) = tray.try_recv_event() {
                events.push(event);
            }
        }
        for event in events {
            match event {
                TrayEvent::ShowWindow => {
                    self.backend.desktop_action("show_main_window", &json!({}));
                    self.boss_was_hidden = false;
                    if let Some(obj) = self.desktop_state_cache.as_object_mut() {
                        obj.insert("bossHidden".into(), json!(false));
                        obj.insert("hiddenToTray".into(), json!(false));
                        obj.insert("passthrough".into(), json!(false));
                        obj.insert("mousePassthrough".into(), json!(false));
                    }
                    self.focus_main_window(ctx);
                }
                TrayEvent::DisablePassthrough => {
                    self.backend
                        .desktop_action("set_mouse_passthrough", &json!({"enabled": false}));
                    if let Some(obj) = self.desktop_state_cache.as_object_mut() {
                        obj.insert("passthrough".into(), json!(false));
                        obj.insert("mousePassthrough".into(), json!(false));
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::MousePassthrough(false));
                }
                TrayEvent::Quit => {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    fn poll_single_instance(&mut self, ctx: &Context) {
        let activated = self
            .single_instance_activate
            .as_ref()
            .map(|flag| flag.swap(false, Ordering::SeqCst))
            .unwrap_or(false);
        if !activated {
            return;
        }
        self.backend.desktop_action("show_main_window", &json!({}));
        self.boss_was_hidden = false;
        if let Some(obj) = self.desktop_state_cache.as_object_mut() {
            obj.insert("bossHidden".into(), json!(false));
            obj.insert("hiddenToTray".into(), json!(false));
            obj.insert("passthrough".into(), json!(false));
            obj.insert("mousePassthrough".into(), json!(false));
        }
        self.focus_main_window(ctx);
    }

    fn focus_main_window(&self, ctx: &Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn handle_close_requested(&mut self, ctx: &Context, tray_enabled: bool) {
        if self.allow_close || !tray_enabled || !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        if self.native_tray.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.backend.desktop_action("hide_to_tray", &json!({}));
            if let Some(obj) = self.desktop_state_cache.as_object_mut() {
                obj.insert("hiddenToTray".into(), json!(true));
            }
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
    }

    fn pause_playback_for_boss_hide(&mut self) {
        if self.player.status.is_ready() && !self.player.paused {
            self.player.paused = true;
            self.player.toast = crate::pages::translate("已暂停");
            self.player.toast_at_ms = now_ms();
        }
        let immersive_active = !self.immersive.paused
            && (!self.immersive_url.is_empty()
                || self.immersive_stream.is_some()
                || self.immersive_audio.is_some());
        if immersive_active {
            self.immersive.paused = true;
            if let Some(mut stream) = self.immersive_stream.take() {
                stream.stop();
            }
            if let Some(mut audio) = self.immersive_audio.take() {
                audio.stop();
            }
        }
    }

    fn sync_engine_proxy(&mut self) {
        let env: std::collections::HashMap<String, String> = std::env::vars().collect();
        let config = hg_core::proxy::ProxyConfig::new(&env, None);
        if self
            .settings_value
            .get("proxy_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            let resolved = config.resolve(Some(&self.settings_value));
            match resolved.mode.as_str() {
                "direct" => {
                    self.engine.set_media_proxy("direct", None);
                    crate::pages::set_ui_proxy(hg_net::http::ProxyMode::Direct);
                }
                "custom" | "system"
                    if resolved
                        .url
                        .as_deref()
                        .map(|u| !u.is_empty())
                        .unwrap_or(false) =>
                {
                    self.engine
                        .set_media_proxy("fixed", resolved.url.as_deref());
                    crate::pages::set_ui_proxy(hg_net::http::ProxyMode::Fixed(
                        resolved.url.clone().unwrap_or_default(),
                    ));
                }
                _ => {
                    self.engine.set_media_proxy("direct", None);
                    crate::pages::set_ui_proxy(hg_net::http::ProxyMode::Direct);
                }
            }
        } else {
            self.engine.set_media_proxy("system", None);
            crate::pages::set_ui_proxy(hg_net::http::ProxyMode::System);
        }
    }

    fn apply_settings_snapshot(&mut self, mut value: Value) {
        // Preserve GUI-only extensions that are not part of hg-core SETTINGS_KEYS.
        if let Some(z) = self
            .backend
            .kv_get("hg-gui:ui-zoom")
            .and_then(|v| v.parse::<f64>().ok())
        {
            if let Some(obj) = value.as_object_mut() {
                obj.insert("ui_zoom".into(), json!(z));
            }
        } else if value.get("ui_zoom").is_none() {
            if let Some(obj) = value.as_object_mut() {
                obj.insert("ui_zoom".into(), json!(self.zoom));
            }
        }
        if let Some(b) = self
            .backend
            .kv_get("hg-gui:builtin-sources")
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        {
            if let Some(obj) = value.as_object_mut() {
                obj.insert("builtin_sources".into(), b);
            }
        }
        self.settings_value = value.clone();
        self.settings.draft = value.clone();
        self.sync_engine_proxy();
        self.pure_watch_mode = value
            .get("pure_watch_mode")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || self.backend.kv_get(PURE_WATCH_STATE_KEY).as_deref() == Some("1");
        self.settings.pure_watch = self.pure_watch_mode;
        self.zoom = value
            .get("ui_zoom")
            .and_then(Value::as_f64)
            .unwrap_or(self.zoom as f64) as f32;
        if let Some(language) = value.get("language").and_then(Value::as_str) {
            crate::pages::set_language(language);
        }
        self.backend.kv_set(
            PURE_WATCH_STATE_KEY,
            if self.pure_watch_mode {
                Some("1")
            } else {
                None
            },
        );
    }

    fn navigate(&mut self, page: Page) {
        if page != self.page {
            self.page_history.push(self.page);
            if self.page_history.len() > 30 {
                self.page_history.remove(0);
            }
            self.page = page;
            self.backend.kv_set(LAST_PAGE_KEY, Some(page.id()));
            self.error_boundary = None;
        }
    }

    fn go_back(&mut self) {
        if let Some(prev) = self.page_history.pop() {
            self.page = prev;
            self.error_boundary = None;
        }
    }

    pub fn open_series_detail(&mut self, series_id: &str, title: &str, episode: Option<i64>) {
        if let Ok(detail) = self.backend.resolve_series(series_id) {
            let sid = jstr(&detail, "series_id");
            if self.page == Page::Browse {
                self.browse.detail_open = true;
                self.browse.detail_series_title = jstr(&detail, "series_title");
                self.browse.detail = detail;
                self.browse.detail_total = 0;
                let _ = title;
                self.browse.reset_detail_selection(episode.unwrap_or(1));
            } else {
                self.search.detail = Some(detail);
                self.search.detail_title = title.to_string();
                self.search.reset_selection(episode.unwrap_or(1));
                let _ = sid;
                self.navigate(Page::Search);
            }
        } else {
            self.toast(format!("无法打开剧集详情：{series_id}"));
        }
    }

    pub fn start_player(&mut self, series_id: &str, vid_index: i64, resume: bool) {
        match self.backend.play_series(series_id, vid_index, resume) {
            Ok(detail) => self.open_player_detail(detail, vid_index, resume, true),
            Err(err) => self.toast(format!("播放失败：{err}")),
        }
    }

    /// Resolve the current episode's online URL when needed, apply HTTP
    /// headers/HLS key and probe the media source through the active engine.
    pub(crate) fn ensure_current_media_resolved(&mut self, auto_play: bool) {
        let Some(episode) = self.player.episode().cloned() else {
            return;
        };
        if episode.local_path.is_some() {
            self.player.local_path = episode.local_path.clone();
            self.player.online_url = episode.online_url.clone();
            self.player.online_headers = episode.online_headers.clone();
            self.player.online_decryption_key = episode.online_decryption_key.clone();
        } else if self.player.online_url.is_none() && !episode.vid.is_empty() {
            let sid = self.player.series_id.clone();
            let quality = self.player.quality.clone();
            let result = self
                .backend
                .resolve_episode_play(&sid, &episode.vid, &quality);
            if result.get("success") == Some(&Value::Bool(true)) && !jstr(&result, "url").is_empty()
            {
                self.player.apply_online_play(&result);
                self.player.notice.clear();
            } else {
                let message = {
                    let err = jstr(&result, "error");
                    if err.is_empty() {
                        "未取得可播放的在线片源".to_string()
                    } else {
                        err
                    }
                };
                self.player.status = crate::player::PlaybackStatus::Error(message.clone());
                self.player.error = message.clone();
                self.player.notice = message;
                return;
            }
        }
        if let Some(path) = self.player.current_media_path() {
            match self.player.apply_probe_result(&mut *self.engine, &path) {
                Ok(_) => {
                    self.player.notice.clear();
                    if auto_play && self.player.paused {
                        self.player.toggle_play();
                    }
                }
                Err(err) => {
                    self.player.error = err.clone();
                    self.player.notice = err;
                }
            }
        } else if auto_play && self.player.status.is_ready() && self.player.paused {
            self.player.toggle_play();
        }
    }

    pub fn open_player_detail(
        &mut self,
        detail: Value,
        vid_index: i64,
        resume: bool,
        auto_play: bool,
    ) {
        let sid = jstr(&detail, "series_id");
        let quality = self
            .backend
            .kv_get(ONLINE_QUALITY_KEY)
            .unwrap_or_else(|| "auto".into());
        let picture_mode = self
            .backend
            .kv_get(&format!("hongguo:picture-mode:{sid}"))
            .unwrap_or_else(|| "fit".into());
        let skip_intro = self
            .backend
            .kv_get(SKIP_INTRO_KEY)
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0);
        let skip_outro = self
            .backend
            .kv_get(SKIP_OUTRO_KEY)
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0);
        self.player
            .load_series(&detail, vid_index, resume, &Default::default());
        self.player.set_quality(&quality);
        self.player.set_picture_mode(&picture_mode);
        self.player.set_skip_settings(skip_intro, skip_outro);
        self.player.compat_mode = self
            .settings_value
            .get("compat_mode")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        self.player.cache_next = self
            .settings_value
            .get("cache_next_episode")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        self.player.auto_delete = self
            .settings_value
            .get("auto_delete_watched")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.player.lights_off_available = self
            .settings_value
            .get("lights_off_mode")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.player.auto_next = self
            .settings_value
            .get("auto_next_season")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        self.player.danmaku.source = self.settings.danmaku_source.clone();
        self.player.danmaku.enabled = self
            .settings_value
            .get("show_danmaku_controls")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        self.player_ui.on_new_series(&self.player);
        self.ensure_current_media_resolved(auto_play);
        self.navigate(Page::Player);
    }

    /// Re-resolve the active episode after a quality change when it has no
    /// local file (quality/compat affects only online source selection).
    pub(crate) fn requalify_current_media(&mut self, quality: &str, auto_play: bool) {
        if self
            .player
            .episode()
            .map(|ep| ep.local_path.is_none())
            .unwrap_or(false)
        {
            if let Some(ep) = self
                .player
                .episodes
                .iter_mut()
                .find(|ep| ep.vid_index == self.player.current_index)
            {
                ep.online_url = None;
                ep.online_headers.clear();
                ep.online_decryption_key = None;
            }
            self.player.online_url = None;
            self.player.online_headers.clear();
            self.player.online_decryption_key = None;
            self.player.set_quality(quality);
            self.ensure_current_media_resolved(auto_play);
        } else {
            self.player.set_quality(quality);
        }
    }

    fn queue_episodes(
        &mut self,
        series_id: &str,
        series_title: &str,
        cover: &str,
        episodes: &[i64],
        quality: &str,
        export: &Value,
    ) {
        let result = self.backend.download_action(
            "submit",
            &json!({
                "series_id": series_id,
                "series_title": series_title,
                "cover": cover,
                "episodes": episodes,
                "quality": quality,
                "export": export,
            }),
        );
        if result.get("success") == Some(&Value::Bool(true)) {
            let count = result.get("count").and_then(Value::as_i64).unwrap_or(0);
            self.toast(format!("已提交 {count} 集下载任务"));
            self.downloads.loaded = false;
        } else {
            self.toast(format!(
                "提交下载失败：{}",
                result
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("未知错误")
            ));
        }
    }

    fn apply_cmd(&mut self, cmd: Cmd, ctx: &Context) {
        match cmd {
            Cmd::Navigate(page) => self.navigate(page),
            Cmd::OpenSettings(section) => {
                self.settings.section = section;
                self.settings
                    .refresh(&mut *self.backend, &self.settings_value);
                self.navigate(Page::Settings);
            }
            Cmd::Back => self.go_back(),
            Cmd::SearchFor { keyword, source } => {
                self.search.tab = "search".into();
                self.search.keyword = keyword;
                self.search.source = source;
                self.search.page = 1;
                self.search.loaded = false;
                self.navigate(Page::Search);
            }
            Cmd::OpenSeriesDetail {
                series_id,
                title,
                episode,
            } => self.open_series_detail(&series_id, &title, episode),
            Cmd::PlaySeries {
                series_id,
                title,
                vid_index,
                resume,
            } => {
                let _ = title;
                self.start_player(&series_id, vid_index, resume);
            }
            Cmd::OpenPlayerDetail {
                detail,
                vid_index,
                resume,
                auto_play,
            } => self.open_player_detail(detail, vid_index, resume, auto_play),
            Cmd::QueueEpisodes {
                series_id,
                series_title,
                cover,
                episodes,
                quality,
                export,
            } => self.queue_episodes(
                &series_id,
                &series_title,
                &cover,
                &episodes,
                &quality,
                &export,
            ),
            Cmd::SettingsChanged(value) => {
                self.apply_settings_snapshot(value);
                if self.settings.section == SettingsSection::Sidebar
                    || self.settings.section == SettingsSection::Appearance
                {
                    self.settings.hidden_sidebar = self.hidden_sidebar.clone();
                }
            }
            Cmd::ReloadSettings => {
                let value = self.backend.settings();
                self.apply_settings_snapshot(value);
            }
            Cmd::Toast(msg) => self.toast(msg),
        }
        ctx.request_repaint();
    }

    fn apply_theme(&mut self, ctx: &Context) {
        if let Some(theme) = ctx.input(|i| i.raw.system_theme) {
            self.system_dark = theme == egui::Theme::Dark;
        }
        apply_style(
            ctx,
            self.theme_pref,
            self.system_dark,
            self.zoom,
            self.reduced_motion,
        );
    }

    fn toggle_theme(&mut self) {
        self.theme_pref = self.theme_pref.toggled();
        self.backend
            .kv_set(THEME_KEY, Some(self.theme_pref.as_str()));
        self.settings.theme_draft = self.theme_pref.as_str().to_string();
        self.toast(format!("主题：{}", self.theme_pref.label()));
    }

    fn cycle_theme(&mut self) {
        self.theme_pref = match self.theme_pref {
            ThemePreference::System => ThemePreference::Light,
            ThemePreference::Light => ThemePreference::Dark,
            ThemePreference::Dark => ThemePreference::System,
        };
        self.backend
            .kv_set(THEME_KEY, Some(self.theme_pref.as_str()));
        self.settings.theme_draft = self.theme_pref.as_str().to_string();
        self.toast(format!("主题：{}", self.theme_pref.label()));
    }

    fn effective_hidden(&self) -> HashSet<String> {
        let mut set: HashSet<String> = self.hidden_sidebar.iter().cloned().collect();
        if self.pure_watch_mode {
            for id in ["feed", "immersive", "account"] {
                set.insert(id.to_string());
            }
        }
        set
    }

    fn render_sidebar(&mut self, ctx: &Context, p: &Palette, cmds: &mut Vec<Cmd>) {
        let width = if self.sidebar_collapsed {
            SIDEBAR_COLLAPSED_WIDTH
        } else {
            SIDEBAR_WIDTH
        };
        let hidden = self.effective_hidden();
        let collapsed = self.sidebar_collapsed;
        let mut toggle_theme = false;
        let mut check_update = false;
        let mut toggle_collapse = false;
        egui::SidePanel::left("hg-sidebar")
            .exact_width(width)
            .resizable(false)
            .frame(Frame::new().fill(p.sidebar).inner_margin(Margin::same(10)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if collapsed {
                        ui.label(
                            RichText::new(crate::pages::translate("红"))
                                .size(20.0)
                                .strong()
                                .color(p.accent),
                        );
                    } else {
                        ui.label(
                            RichText::new(crate::pages::translate("红果短剧"))
                                .size(19.0)
                                .strong()
                                .color(p.text),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new("RUST").size(9.0).color(p.text_tertiary));
                        });
                    }
                });
                ui.add_space(8.0);
                let main_pages = [
                    Page::Browse,
                    Page::Feed,
                    Page::Immersive,
                    Page::Search,
                    Page::Player,
                    Page::History,
                    Page::Downloads,
                    Page::Account,
                ];
                ScrollArea::vertical()
                    .id_salt("sidebar-nav")
                    .show(ui, |ui| {
                        for page in main_pages {
                            if hidden.contains(page.id()) {
                                continue;
                            }
                            let active = self.page == page;
                            let label = if collapsed {
                                page.icon().to_string()
                            } else {
                                format!("{}  {}", page.icon(), page.title_text())
                            };
                            let text = RichText::new(label).size(13.0).color(if active {
                                p.accent_text
                            } else {
                                p.text
                            });
                            let fill = if active {
                                p.sidebar_active
                            } else {
                                Color32::TRANSPARENT
                            };
                            let response = ui.add_sized(
                                [width - 20.0, 34.0],
                                egui::Button::new(text)
                                    .fill(fill)
                                    .stroke(Stroke::NONE)
                                    .corner_radius(egui::CornerRadius::same(8)),
                            );
                            let response = response.on_hover_text(page.title_text());
                            if response.clicked() {
                                cmds.push(Cmd::Navigate(page));
                            }
                        }
                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(4.0);
                        let diag_active = self.page == Page::Settings
                            && self.settings.section == SettingsSection::Diagnostics;
                        let diag_label = if collapsed {
                            "⚙".to_string()
                        } else {
                            format!("⚙  {}", crate::pages::translate("播放诊断"))
                        };
                        let diag_btn = ui.add_sized(
                            [width - 20.0, 32.0],
                            egui::Button::new(
                                RichText::new(diag_label).size(12.5).color(if diag_active {
                                    p.accent_text
                                } else {
                                    p.text
                                }),
                            )
                            .fill(if diag_active {
                                p.sidebar_active
                            } else {
                                Color32::TRANSPARENT
                            })
                            .stroke(Stroke::NONE),
                        );
                        if diag_btn
                            .on_hover_text(crate::pages::translate("一键播放诊断"))
                            .clicked()
                        {
                            cmds.push(Cmd::OpenSettings(SettingsSection::Diagnostics));
                        }
                        let settings_label = if collapsed {
                            "⚙".to_string()
                        } else {
                            format!("⚙  {}", crate::pages::translate("设置"))
                        };
                        let settings_active = self.page == Page::Settings
                            && self.settings.section != SettingsSection::Diagnostics;
                        let settings_btn = ui.add_sized(
                            [width - 20.0, 32.0],
                            egui::Button::new(RichText::new(settings_label).size(12.5).color(
                                if settings_active {
                                    p.accent_text
                                } else {
                                    p.text
                                },
                            ))
                            .fill(if settings_active {
                                p.sidebar_active
                            } else {
                                Color32::TRANSPARENT
                            })
                            .stroke(Stroke::NONE),
                        );
                        if settings_btn
                            .on_hover_text(crate::pages::translate("设置"))
                            .clicked()
                        {
                            cmds.push(Cmd::OpenSettings(SettingsSection::Basic));
                        }
                        ui.add_space(4.0);
                        ui.separator();
                        let collapse_label = if collapsed {
                            "»".to_string()
                        } else {
                            format!("‹  {}", crate::pages::translate("收起菜单"))
                        };
                        let collapse_btn = ui.add_sized(
                            [width - 20.0, 30.0],
                            egui::Button::new(
                                RichText::new(collapse_label)
                                    .size(12.0)
                                    .color(p.text_secondary),
                            )
                            .stroke(Stroke::NONE)
                            .fill(Color32::TRANSPARENT),
                        );
                        if collapse_btn.clicked() {
                            toggle_collapse = true;
                        }
                        let theme_label = if collapsed {
                            "◐".to_string()
                        } else {
                            format!("◐  {}", crate::pages::translate("视觉风格"))
                        };
                        let theme_btn = ui.add_sized(
                            [width - 20.0, 30.0],
                            egui::Button::new(
                                RichText::new(theme_label)
                                    .size(12.0)
                                    .color(p.text_secondary),
                            )
                            .stroke(Stroke::NONE)
                            .fill(Color32::TRANSPARENT),
                        );
                        if theme_btn
                            .on_hover_text(crate::pages::translate("切换浅色 / 深色主题"))
                            .clicked()
                        {
                            toggle_theme = true;
                        }
                        let update_label = if collapsed {
                            "↻".to_string()
                        } else {
                            format!("↻  {}", crate::pages::translate("检查更新"))
                        };
                        let update_btn = ui.add_sized(
                            [width - 20.0, 30.0],
                            egui::Button::new(
                                RichText::new(update_label)
                                    .size(12.0)
                                    .color(p.text_secondary),
                            )
                            .stroke(Stroke::NONE)
                            .fill(Color32::TRANSPARENT),
                        );
                        if update_btn.clicked() {
                            check_update = true;
                        }
                    });
                if !collapsed {
                    ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                        ui.label(
                            RichText::new(format!(
                                "v{} · {}",
                                self.current_version(),
                                jstr(&self.app_info, "backend")
                            ))
                            .size(10.0)
                            .color(p.text_tertiary),
                        );
                    });
                }
            });
        if toggle_collapse {
            self.sidebar_collapsed = !self.sidebar_collapsed;
            self.backend.kv_set(
                SIDEBAR_COLLAPSED_KEY,
                if self.sidebar_collapsed {
                    Some("1")
                } else {
                    None
                },
            );
        }
        if toggle_theme {
            self.cycle_theme();
        }
        if check_update {
            cmds.push(Cmd::OpenSettings(SettingsSection::Update));
        }
    }

    fn render_mobile_nav(&mut self, ctx: &Context, p: &Palette, cmds: &mut Vec<Cmd>) {
        let hidden = self.effective_hidden();
        let pages = [
            Page::Browse,
            Page::Feed,
            Page::Immersive,
            Page::Search,
            Page::Player,
            Page::History,
            Page::Downloads,
            Page::Account,
        ];
        let current = self.page;
        TopBottomPanel::bottom("hg-mobile-nav")
            .frame(
                Frame::new()
                    .fill(p.sidebar)
                    .inner_margin(Margin::symmetric(8, 6)),
            )
            .show(ctx, |ui| {
                ScrollArea::horizontal()
                    .id_salt("mobile-nav")
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            for page in pages {
                                if hidden.contains(page.id()) {
                                    continue;
                                }
                                let selected = current == page;
                                let label = format!("{} {}", page.icon(), page.title_text());
                                if crate::pages::chip(ui, p, &label, selected).clicked() {
                                    cmds.push(Cmd::Navigate(page));
                                }
                            }
                            if crate::pages::chip(
                                ui,
                                p,
                                &crate::pages::translate("⚙ 设置"),
                                current == Page::Settings,
                            )
                            .clicked()
                            {
                                cmds.push(Cmd::OpenSettings(SettingsSection::Basic));
                            }
                            if crate::pages::chip(
                                ui,
                                p,
                                &crate::pages::translate("▦ 日历"),
                                current == Page::Calendar,
                            )
                            .clicked()
                            {
                                cmds.push(Cmd::Navigate(Page::Calendar));
                            }
                            if crate::pages::chip(
                                ui,
                                p,
                                &crate::pages::translate("✦ 随机"),
                                current == Page::Random,
                            )
                            .clicked()
                            {
                                cmds.push(Cmd::Navigate(Page::Random));
                            }
                            if crate::pages::chip(
                                ui,
                                p,
                                &crate::pages::translate("⇢ 续作"),
                                current == Page::Sequels,
                            )
                            .clicked()
                            {
                                cmds.push(Cmd::Navigate(Page::Sequels));
                            }
                        });
                    });
            });
    }

    fn render_toolbar(&mut self, ctx: &Context, p: &Palette, cmds: &mut Vec<Cmd>) {
        let compact = ctx.screen_rect().width() < 640.0;
        let page_title = if self.page == Page::Settings {
            crate::pages::translate(&format!(
                "设置 · {}",
                crate::pages::translate(self.settings.section.label())
            ))
        } else {
            self.page.title_text()
        };
        let has_history = !self.page_history.is_empty();
        let update_badge = self
            .update
            .status
            .get("hasUpdate")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let theme_label = crate::pages::translate(self.theme_pref.label());
        let mut submit_search = false;
        let mut focus_search = false;
        let mut theme_clicked = false;
        let mut open_settings = false;
        let mut back_clicked = false;
        let mut open_update = false;
        let mut stealth_clicked = false;
        let show_mini_window = matches!(self.page, Page::Player | Page::Immersive);
        let mini_window_label = crate::pages::translate("小窗模式");
        let mini_window_hover = crate::pages::translate(
            "小窗置顶播放并在支持的系统上跨虚拟桌面可见；鼠标移开时暂停隐藏，移回继续；Esc 退出",
        );
        egui::TopBottomPanel::top("hg-toolbar")
            .exact_height(TOOLBAR_HEIGHT)
            .frame(
                Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .inner_margin(Margin::symmetric(12, 6)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    if has_history {
                        if ui
                            .add(egui::Button::new(RichText::new("‹").size(16.0)).frame(false))
                            .on_hover_text(crate::pages::translate("返回上一页"))
                            .clicked()
                        {
                            back_clicked = true;
                        }
                    }
                    if !compact {
                        ui.label(RichText::new(page_title).size(14.0).strong().color(p.text));
                    }
                    ui.add_space(8.0);
                    let search_width = (ui.available_width() - if compact { 80.0 } else { 260.0 })
                        .clamp(80.0, 360.0);
                    let search_id = Id::new("hg-global-search");
                    let search_resp = ui.add(
                        TextEdit::singleline(&mut self.global_search)
                            .id(search_id)
                            .hint_text(crate::pages::translate("搜索短剧、链接或 ID…"))
                            .desired_width(search_width),
                    );
                    if search_resp.has_focus()
                        && ui.input(|i| i.key_pressed(Key::Enter))
                        && !self.global_search.trim().is_empty()
                    {
                        submit_search = true;
                    }
                    if ctx.input(|i| i.modifiers.command && i.key_pressed(Key::K)) {
                        focus_search = true;
                    }
                    if compact {
                        if ui
                            .add(egui::Button::new("⌕").frame(false))
                            .on_hover_text(crate::pages::translate("搜索"))
                            .clicked()
                        {
                            submit_search = true;
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(egui::Button::new(RichText::new("⚙").size(15.0)).frame(false))
                            .on_hover_text(crate::pages::translate("设置"))
                            .clicked()
                        {
                            open_settings = true;
                        }
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(if update_badge {
                                        crate::pages::translate("↻ 有新版本")
                                    } else {
                                        crate::pages::translate("↻ 更新")
                                    })
                                    .size(11.0),
                                )
                                .frame(false),
                            )
                            .on_hover_text(crate::pages::translate("检查更新"))
                            .clicked()
                        {
                            open_update = true;
                        }
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(format!("◐ {theme_label}")).size(11.0),
                                )
                                .frame(false),
                            )
                            .on_hover_text(crate::pages::translate("切换主题"))
                            .clicked()
                        {
                            theme_clicked = true;
                        }
                        if show_mini_window
                            && ui
                                .add(
                                    egui::Button::new(RichText::new(&mini_window_label).size(11.0))
                                        .frame(false),
                                )
                                .on_hover_text(&mini_window_hover)
                                .clicked()
                        {
                            stealth_clicked = true;
                        }
                    });
                });
            });
        if back_clicked {
            cmds.push(Cmd::Back);
        }
        if submit_search && !self.global_search.trim().is_empty() {
            let keyword = self.global_search.trim().to_string();
            let source = if self
                .settings_value
                .get("search_app_enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                "hongguo".to_string()
            } else {
                "hongguo".to_string()
            };
            cmds.push(Cmd::SearchFor { keyword, source });
        }
        if focus_search {
            ctx.memory_mut(|m| m.request_focus(Id::new("hg-global-search")));
            cmds.push(Cmd::Toast("已聚焦搜索框，输入关键词后回车".into()));
        }
        if theme_clicked {
            self.cycle_theme();
        }
        if open_settings {
            cmds.push(Cmd::OpenSettings(SettingsSection::Basic));
        }
        if open_update {
            cmds.push(Cmd::OpenSettings(SettingsSection::Update));
        }
        if stealth_clicked {
            let mut state = if self.desktop_state_cache.is_object() {
                self.desktop_state_cache.clone()
            } else {
                self.backend.desktop_action("state", &json!({}))
            };
            let current = jbool(&state, "stealthMode", false);
            let next = !current;
            let result = self
                .backend
                .desktop_action("stealth_mode", &json!({"enabled": next}));
            if result.get("success") == Some(&Value::Bool(true)) {
                let applied = jbool(&result, "stealthMode", next);
                if !state.is_object() {
                    state = json!({"success": true});
                }
                if let Some(obj) = state.as_object_mut() {
                    obj.insert("stealthMode".into(), json!(applied));
                    obj.insert("success".into(), json!(true));
                }
                self.desktop_state_cache = state;
                if !self.player.floating {
                    let layout = jstr(&self.desktop_state_cache, "windowLayout");
                    let on_top = applied || jbool(&self.desktop_state_cache, "alwaysOnTop", false);
                    ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(viewport_min_size(
                        applied, &layout,
                    )));
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(viewport_window_size(
                        applied, &layout,
                    )));
                    ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(if on_top {
                        egui::WindowLevel::AlwaysOnTop
                    } else {
                        egui::WindowLevel::Normal
                    }));
                }
            } else {
                let raw = jstr(&result, "error");
                let message = if raw.trim().is_empty() {
                    crate::pages::translate("小窗切换失败，请重试")
                } else {
                    crate::pages::translate(&raw)
                };
                self.toast(message);
            }
        }
    }

    fn sync_desktop_viewport(&mut self, ctx: &Context) {
        let now = Instant::now();
        if self.viewport_ready
            && now.duration_since(self.desktop_poll_at) < std::time::Duration::from_millis(150)
        {
            return;
        }
        self.desktop_poll_at = now;
        let state = self.backend.desktop_action("state", &json!({}));
        if !state.is_object() {
            return;
        }
        let prev = self.desktop_state_cache.clone();
        let boss_hidden = jbool(&state, "bossHidden", false);
        if boss_hidden && !self.boss_was_hidden {
            self.boss_was_hidden = true;
            self.pause_playback_for_boss_hide();
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        } else if !boss_hidden && self.boss_was_hidden {
            self.boss_was_hidden = false;
            self.focus_main_window(ctx);
        }
        let visible = !boss_hidden && !jbool(&state, "hiddenToTray", false);
        let prev_visible =
            !jbool(&prev, "bossHidden", false) && !jbool(&prev, "hiddenToTray", false);
        if !self.viewport_ready || visible != prev_visible {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(visible));
        }
        let on_top = jbool(&state, "alwaysOnTop", false) || jbool(&state, "stealthMode", false);
        let prev_on_top = jbool(&prev, "alwaysOnTop", false) || jbool(&prev, "stealthMode", false);
        if !self.viewport_ready || on_top != prev_on_top {
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(if on_top {
                egui::WindowLevel::AlwaysOnTop
            } else {
                egui::WindowLevel::Normal
            }));
        }
        let stealth = jbool(&state, "stealthMode", false);
        let prev_stealth = jbool(&prev, "stealthMode", false);
        let layout = jstr(&state, "windowLayout");
        let prev_layout = jstr(&prev, "windowLayout");
        if !self.viewport_ready && !self.player.floating {
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(viewport_min_size(
                stealth, &layout,
            )));
        }
        let viewport_resize = stealth != prev_stealth || (layout != prev_layout && !stealth);
        if self.viewport_ready && viewport_resize && !self.player.floating {
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(viewport_min_size(
                stealth, &layout,
            )));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(viewport_window_size(
                stealth, &layout,
            )));
        }
        if stealth && !self.player.floating {
            // Wake region: interaction is allowed only inside the configured
            // normalized rectangle; everywhere else the window is click-through.
            let region = self
                .settings_value
                .get("stealth_wake_region")
                .and_then(|v| hg_core::stealth::validate_stealth_wake_region_value(v).ok());
            let wakes = if let Some(region) = region {
                let pointer = ctx.input(|i| i.pointer.hover_pos().or(i.pointer.interact_pos()));
                let rect = ctx.screen_rect();
                if let Some(pos) = pointer {
                    let x = ((pos.x - rect.left()) / rect.width().max(1.0)) as f64;
                    let y = ((pos.y - rect.top()) / rect.height().max(1.0)) as f64;
                    x >= region.x
                        && x <= region.x + region.width
                        && y >= region.y
                        && y <= region.y + region.height
                } else {
                    false
                }
            } else {
                true
            };
            ctx.send_viewport_cmd(egui::ViewportCommand::MousePassthrough(!wakes));
        } else {
            let passthrough =
                jbool(&state, "passthrough", false) || jbool(&state, "mousePassthrough", false);
            let prev_passthrough =
                jbool(&prev, "passthrough", false) || jbool(&prev, "mousePassthrough", false);
            if !self.viewport_ready || passthrough != prev_passthrough {
                ctx.send_viewport_cmd(egui::ViewportCommand::MousePassthrough(passthrough));
            }
        }
        self.desktop_state_cache = state;
        self.viewport_ready = true;
    }

    fn handle_global_shortcuts(&mut self, ctx: &Context, cmds: &mut Vec<Cmd>) {
        if ctx.wants_keyboard_input() {
            return;
        }
        let pressed = |key: Key| ctx.input(|i| i.key_pressed(key));
        if pressed(Key::Escape) {
            if self.page == Page::Player && self.player.floating {
                self.player.toggle_floating();
                self.apply_floating_viewport(ctx);
            } else if self.announcement.visible {
                self.announcement.visible = false;
            } else if self.update.notice_visible {
                self.update.notice_visible = false;
            } else if self.browse.detail_open {
                self.browse.detail_open = false;
            } else if self.error_boundary.is_some() {
                self.error_boundary = None;
            } else if !self.page_history.is_empty() {
                cmds.push(Cmd::Back);
            }
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(Key::K)) {
            ctx.memory_mut(|m| m.request_focus(Id::new("hg-global-search")));
        }
        if self.page == Page::Player {
            self.handle_player_shortcuts(ctx, cmds);
        }
    }

    fn handle_player_shortcuts(&mut self, ctx: &Context, _cmds: &mut Vec<Cmd>) {
        if self.player.episode().is_none() {
            return;
        }
        let pressed = |key: Key| ctx.input(|i| i.key_pressed(key));
        let step = self.settings.speed_step;
        if pressed(Key::Space) {
            self.player.toggle_play();
        }
        if ctx.input(|i| i.modifiers.shift && i.key_down(Key::Space)) {
            self.player.hold_speed_active = true;
            self.player.rate = 2.0;
        } else if self.player.hold_speed_active {
            self.player.hold_speed_active = false;
            self.player.rate = 1.0;
        }
        if pressed(Key::ArrowLeft) {
            self.player.seek_relative(-5.0);
        }
        if pressed(Key::ArrowRight) {
            self.player.seek_relative(5.0);
        }
        if pressed(Key::ArrowUp) {
            self.player.prev_episode();
        }
        if pressed(Key::ArrowDown) {
            self.player.next_episode();
        }
        if pressed(Key::A) {
            self.player.auto_next = !self.player.auto_next;
            let state = crate::pages::translate(if self.player.auto_next {
                "开启"
            } else {
                "关闭"
            });
            self.player.toast = crate::pages::translate(&format!("自动连播已{state}"));
            self.player.toast_at_ms = now_ms();
        }
        if pressed(Key::S) {
            self.player.step_rate(false, step);
        }
        if pressed(Key::D) {
            self.player.step_rate(true, step);
        }
        if pressed(Key::F) {
            self.player.toggle_fullscreen();
        }
        if pressed(Key::M) {
            self.player.muted = !self.player.muted;
        }
    }

    fn render_current_page(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        p: &Palette,
        cmds: &mut Vec<Cmd>,
    ) {
        if self.simulated_panic_once {
            self.simulated_panic_once = false;
            panic!("模拟页面渲染异常（错误边界测试）");
        }
        match self.page {
            Page::Browse => self.browse_page(ui, p, cmds),
            Page::Feed => self.feed_page(ui, ctx, p, cmds),
            Page::Immersive => self.immersive_page(ui, ctx, p, cmds),
            Page::Search => self.search_page(ui, ctx, p, cmds),
            Page::Player => self.player_page(ui, ctx, p, cmds),
            Page::History => self.history_page(ui, ctx, p, cmds),
            Page::Downloads => self.downloads_page(ui, ctx, p, cmds),
            Page::Account => self.account_page(ui, ctx, p, cmds),
            Page::Settings => self.settings_page(ui, ctx, p, cmds),
            Page::Calendar => self.calendar_page(ui, p, cmds),
            Page::Random => self.random_page(ui, p, cmds),
            Page::Sequels => self.sequel_page(ui, ctx, p, cmds),
        }
        self.render_global_modals(ctx, p, cmds);
    }

    fn render_error_boundary(&mut self, ui: &mut Ui, p: &Palette, cmds: &mut Vec<Cmd>) {
        let message = self.error_boundary.clone().unwrap_or_default();
        crate::pages::page_header(
            ui,
            p,
            "页面出现异常",
            "错误边界已拦截本次渲染失败，其余导航仍可使用。",
        );
        crate::pages::card_frame(p).show(ui, |ui| {
            ui.label(RichText::new(crate::pages::translate(&message)).color(p.danger));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if crate::pages::primary_button(ui, p, "重新加载当前页").clicked() {
                    cmds.push(Cmd::Toast("已重新加载当前页".into()));
                }
                if crate::pages::chip(ui, p, "返回发现页", false).clicked() {
                    cmds.push(Cmd::Navigate(Page::Browse));
                }
                if crate::pages::chip(ui, p, "查看播放诊断", false).clicked() {
                    cmds.push(Cmd::OpenSettings(SettingsSection::Diagnostics));
                }
            });
        });
    }

    fn render_toast(&mut self, ctx: &Context, p: &Palette) {
        if self.toast.is_empty() || now_ms() - self.toast_at > 4200 {
            return;
        }
        egui::Area::new(Id::new("hg-toast"))
            .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -48.0])
            .show(ctx, |ui| {
                Frame::new()
                    .fill(if p.dark {
                        Color32::from_rgb(0x3a, 0x38, 0x33)
                    } else {
                        Color32::from_rgb(0x2c, 0x2a, 0x26)
                    })
                    .corner_radius(egui::CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(14, 8))
                    .show(ui, |ui| {
                        ui.label(RichText::new(&self.toast).size(12.5).color(Color32::WHITE));
                    });
            });
    }

    fn sync_keep_awake(&mut self) {
        let player_playing =
            self.page == Page::Player && self.player.status.is_ready() && !self.player.paused;
        let immersive_playing = self.page == Page::Immersive
            && !self.immersive.paused
            && (!self.immersive_url.is_empty() || self.immersive_stream.is_some());
        let playing = player_playing || immersive_playing;
        if playing != self.keep_awake_active {
            self.keep_awake_active = playing;
            self.backend
                .desktop_action("keep_awake", &json!({"enabled": playing}));
        }
    }

    pub fn apply_floating_viewport(&self, ctx: &Context) {
        if self.player.floating {
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                egui::WindowLevel::AlwaysOnTop,
            ));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(420.0, 260.0)));
        } else {
            let state = &self.desktop_state_cache;
            let size = if jstr(state, "windowLayout") == "portrait" {
                egui::vec2(480.0, 860.0)
            } else {
                egui::vec2(1480.0, 760.0)
            };
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                if jbool(state, "alwaysOnTop", false) {
                    egui::WindowLevel::AlwaysOnTop
                } else {
                    egui::WindowLevel::Normal
                },
            ));
        }
    }

    /// Render one full frame. Used both by eframe and by headless UI tests.
    pub fn render_ui(&mut self, ctx: &Context) {
        self.frame_count += 1;
        if self.page != Page::Immersive {
            self.stop_immersive_playback();
        }
        self.sync_keep_awake();
        self.sync_desktop_viewport(ctx);
        self.apply_theme(ctx);
        let p = crate::theme::palette_for(self.theme_pref, self.system_dark);
        let mut cmds: Vec<Cmd> = Vec::new();
        self.handle_global_shortcuts(ctx, &mut cmds);
        let width = ctx.screen_rect().width();
        let compact = width < 640.0;
        if compact {
            self.render_mobile_nav(ctx, &p, &mut cmds);
        } else {
            self.render_sidebar(ctx, &p, &mut cmds);
        }
        self.render_toolbar(ctx, &p, &mut cmds);
        let page = self.page;
        let settings_page = page == Page::Settings;
        let max_width = if settings_page {
            SETTINGS_MAX_WIDTH
        } else {
            CONTENT_MAX_WIDTH
        };
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(p.canvas)
                    .inner_margin(Margin::symmetric(16, 12)),
            )
            .show(ctx, |ui| {
                let available = ui.available_width();
                let content_width = available.min(max_width);
                let pad = ((available - content_width) / 2.0).max(0.0);
                ScrollArea::vertical()
                    .id_salt(("hg-page-scroll", page.id()))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            if pad > 1.0 {
                                ui.add_space(pad);
                            }
                            ui.vertical(|ui| {
                                ui.set_width(content_width);
                                let result =
                                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                        self.render_current_page(ui, ctx, &p, &mut cmds);
                                    }));
                                if let Err(err) = result {
                                    let detail = err
                                        .downcast_ref::<String>()
                                        .cloned()
                                        .or_else(|| {
                                            err.downcast_ref::<&str>().map(|s| s.to_string())
                                        })
                                        .unwrap_or_else(|| crate::pages::translate("未知渲染错误"));
                                    self.error_boundary = Some(detail);
                                    self.render_error_boundary(ui, &p, &mut cmds);
                                }
                            });
                        });
                    });
            });
        for cmd in cmds.drain(..) {
            self.apply_cmd(cmd, ctx);
        }
        self.render_toast(ctx, &p);
        if let Some(limit) = self.smoke_frames {
            if self.frame_count >= limit {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(60));
            }
        }
    }

    pub fn backend_mut(&mut self) -> &mut dyn Backend {
        &mut *self.backend
    }

    pub fn engine_mut(&mut self) -> &mut dyn MediaEngine {
        &mut *self.engine
    }

    pub(crate) fn current_version(&self) -> String {
        let version = jstr(&self.app_info, "version");
        if version.trim().is_empty() {
            FALLBACK_VERSION.to_string()
        } else {
            version.trim().to_string()
        }
    }

    pub fn summary_text(&self) -> String {
        let tasks = self.downloads.tasks.len();
        let history = self.history.rows.len();
        crate::pages::translate(&format!(
            "{} · 页面 {} · 下载任务 {} · 观看记录 {} · 主题 {} · 海报 {}",
            truncate_chars(&jstr(&self.app_info, "appName"), 12),
            self.page.id(),
            tasks,
            history,
            crate::pages::translate(self.theme_pref.label()),
            crate::pages::translate(self.poster_size.label())
        ))
    }
}

/// Small helper used by several page modules when parsing fields.
pub(crate) fn cmd_play_from_detail(
    detail: &Value,
    vid_index: i64,
    resume: bool,
    auto_play: bool,
) -> Cmd {
    Cmd::OpenPlayerDetail {
        detail: detail.clone(),
        vid_index,
        resume,
        auto_play,
    }
}

pub(crate) fn first_unwatched_index(detail: &Value) -> i64 {
    let resume = detail
        .get("resume_index")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if resume > 0 {
        resume
    } else {
        1
    }
}

pub(crate) fn episode_numbers(detail: &Value) -> Vec<i64> {
    let mut nums: Vec<i64> = jarr(detail, "episodes")
        .iter()
        .map(|e| e.get("vid_index").and_then(Value::as_i64).unwrap_or(0))
        .filter(|n| *n > 0)
        .collect();
    if nums.is_empty() {
        let total = detail.get("total").and_then(Value::as_i64).unwrap_or(0);
        nums = (1..=total).collect();
    }
    nums
}

/// Used by settings/sidebar modules to resolve hidden sidebar items.
pub(crate) fn hidden_sidebar_json(items: &[String]) -> Option<String> {
    if items.is_empty() {
        None
    } else {
        serde_json::to_string(items).ok()
    }
}

/// Record playback helper for the player page.
pub(crate) fn playback_summary(row: &Value) -> String {
    let title = jstr(row, "series_title");
    let ep = row.get("vid_index").and_then(Value::as_i64).unwrap_or(0);
    let total = row.get("total").and_then(Value::as_i64).unwrap_or(0);
    let unread = row
        .get("unreadEpisodes")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    crate::pages::translate(&format!("{title} · 第{ep}/{total}集 · 未看 {unread}"))
}

/// Sidebar item list mirrored from `src/sidebarModules.mjs`.
pub const SIDEBAR_ITEMS: [(&str, &str, &str); 12] = [
    ("browse", "发现短剧", "main"),
    ("feed", "热播推荐", "main"),
    ("immersive", "沉浸刷剧", "main"),
    ("download", "搜索短剧", "main"),
    ("player", "我的剧库", "main"),
    ("history", "观看记录", "main"),
    ("manager", "下载管理", "main"),
    ("account", "红果账号", "main"),
    ("diagnostics", "播放诊断", "main"),
    ("collapse", "收起菜单", "tools"),
    ("theme", "视觉风格", "tools"),
    ("update", "检查更新", "tools"),
];

/// Keep `jstr_list` and `jarr` referenced for JSON helpers inside pages.
pub(crate) fn _unused_helpers(v: &Value) -> Vec<String> {
    let _ = jarr(v, "items");
    jstr_list(v, "items")
}

/// Persist theme helper for tests.
pub fn set_theme_for_test(ctx: &Context, pref: ThemePreference, system_dark: bool) {
    let _ = apply_style(ctx, pref, system_dark, 1.0, false);
}

/// Install fonts for native usage (called from main and tests that need CJK).
pub fn prepare_context(ctx: &Context) {
    install_fonts(ctx);
}

impl eframe::App for HgGuiApp {
    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        self.poll_single_instance(ctx);
        self.sync_native_tray();
        self.poll_native_tray_events(ctx);
        let tray_enabled = self
            .settings_value
            .get("tray_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.handle_close_requested(ctx, tray_enabled);
        self.render_ui(ctx);
        self.sync_native_tray();
        let state = if self.desktop_state_cache.is_object() {
            self.desktop_state_cache.clone()
        } else {
            self.backend.desktop_action("state", &json!({}))
        };
        let opacity = jf64(&state, "opacity", 1.0).clamp(0.2, 1.0) as f32;
        if !self.native_opacity_applied || (opacity - self.last_native_opacity).abs() > 0.004 {
            if crate::window_effects::apply_window_opacity(frame, opacity).is_ok() {
                self.native_opacity_applied = true;
                self.last_native_opacity = opacity;
            }
        }
        if self.smoke_frames.is_none() {
            ctx.request_repaint_after(std::time::Duration::from_millis(160));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::DemoBackend;
    use crate::media::MockEngine;
    use crate::pages::settings::SettingsSection;
    use crate::util::ji64;
    use egui::{Event, FullOutput, Modifiers, RawInput, Rect};
    use serde_json::json;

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

    fn raw_input(width: f32, height: f32) -> RawInput {
        RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, height),
            )),
            ..Default::default()
        }
    }

    fn render(app: &mut HgGuiApp, ctx: &Context, width: f32, height: f32) -> FullOutput {
        ctx.run(raw_input(width, height), |ctx| app.render_ui(ctx))
    }

    #[test]
    fn all_pages_and_settings_sections_render_headless() {
        let mut app = demo_app();
        let ctx = Context::default();
        for page in [
            Page::Browse,
            Page::Feed,
            Page::Immersive,
            Page::Search,
            Page::Player,
            Page::History,
            Page::Downloads,
            Page::Account,
            Page::Settings,
            Page::Calendar,
            Page::Random,
            Page::Sequels,
        ] {
            app.page = page;
            let out = render(&mut app, &ctx, 1280.0, 800.0);
            assert!(!out.shapes.is_empty(), "page {:?} produced no shapes", page);
            assert!(
                app.error_boundary.is_none(),
                "page {:?} hit error boundary: {:?}",
                page,
                app.error_boundary
            );
        }
        app.page = Page::Settings;
        for section in SettingsSection::ALL {
            app.settings.section = section;
            let out = render(&mut app, &ctx, 1280.0, 800.0);
            assert!(
                !out.shapes.is_empty(),
                "settings {:?} produced no shapes",
                section
            );
            assert!(
                app.error_boundary.is_none(),
                "settings {:?} hit error boundary: {:?}",
                section,
                app.error_boundary
            );
        }
        // Signed-out account login (QR + SMS + web) and signed-in tabs render.
        app.page = Page::Account;
        app.backend.account_action("logout", &json!({}));
        app.account.loaded = false;
        for method in ["qr", "sms", "web"] {
            app.account.login_method = method.into();
            let out = render(&mut app, &ctx, 1280.0, 800.0);
            assert!(!out.shapes.is_empty());
            assert!(app.error_boundary.is_none());
        }
        let qr = app.backend.account_action("qr_start", &json!({}));
        assert_eq!(qr["success"], true);
        app.account.qr = qr;
        let _ = render(&mut app, &ctx, 1280.0, 800.0);
        let _ = app
            .backend
            .account_action("qr_poll", &json!({"loginId": "demo-login-1"}));
        let _ = app
            .backend
            .account_action("qr_poll", &json!({"loginId": "demo-login-1"}));
        app.account.loaded = false;
        app.account.qr = Value::Null;
        app.account.status = app.backend.account_status();
        for tab in [
            "history",
            "favorites",
            "likes",
            "reservations",
            "messages",
            "community",
        ] {
            app.account.tab = tab.into();
            app.account.favorites_loaded = false;
            app.account.likes_loaded = false;
            app.account.reservations_loaded = false;
            app.account.messages_loaded = false;
            app.account.community_loaded = false;
            app.account.history_loaded = false;
            let out = render(&mut app, &ctx, 1280.0, 800.0);
            assert!(!out.shapes.is_empty(), "account tab {tab} empty");
            assert!(
                app.error_boundary.is_none(),
                "account tab {tab}: {:?}",
                app.error_boundary
            );
        }
    }

    #[test]
    fn navigation_commands_search_detail_download_and_play() {
        let mut app = demo_app();
        let ctx = Context::default();
        app.apply_cmd(Cmd::Navigate(Page::History), &ctx);
        assert_eq!(app.page, Page::History);
        app.apply_cmd(Cmd::Back, &ctx);
        assert_eq!(app.page, Page::Browse);

        app.apply_cmd(
            Cmd::SearchFor {
                keyword: "春日".into(),
                source: "hongguo".into(),
            },
            &ctx,
        );
        assert_eq!(app.page, Page::Search);
        assert_eq!(app.search.keyword, "春日");
        assert!(!app.search.loaded);
        let _ = render(&mut app, &ctx, 1280.0, 800.0);
        assert!(jarr(&app.search.result, "results")
            .iter()
            .any(|r| jstr(r, "series_title").contains("春日来信")));
        assert!(!app.search.suggestions.is_empty());
        assert!(app.search.history.iter().any(|h| h == "春日"));
        assert!(app.error_boundary.is_none());

        app.open_series_detail("7400000000000000001", "春日来信", Some(3));
        assert_eq!(app.page, Page::Search);
        let detail = app.search.detail.clone().expect("detail loaded");
        assert_eq!(jstr(&detail, "series_title"), "春日来信");
        assert_eq!(app.search.selected_episodes, vec![3]);
        let _ = render(&mut app, &ctx, 1280.0, 800.0);
        assert!(app.error_boundary.is_none());

        app.apply_cmd(Cmd::Navigate(Page::Downloads), &ctx);
        let _ = render(&mut app, &ctx, 1280.0, 800.0);
        let before = app.downloads.tasks.len();
        app.apply_cmd(
            Cmd::QueueEpisodes {
                series_id: "7400000000000000001".into(),
                series_title: "春日来信".into(),
                cover: String::new(),
                episodes: vec![11, 12],
                quality: "1080p".into(),
                export: json!({"danmaku": true}),
            },
            &ctx,
        );
        assert_eq!(app.downloads.tasks.len(), before);
        app.apply_cmd(Cmd::Navigate(Page::Search), &ctx);
        app.apply_cmd(Cmd::Navigate(Page::Downloads), &ctx);
        let _ = render(&mut app, &ctx, 1280.0, 800.0);
        assert_eq!(app.downloads.tasks.len(), before + 2);
        assert!(app
            .downloads
            .tasks
            .iter()
            .any(|t| jstr(t, "series_title") == "春日来信" && ji64(t, "vid_index", 0) == 12));

        app.apply_cmd(
            Cmd::PlaySeries {
                series_id: "7400000000000000001".into(),
                title: "春日来信".into(),
                vid_index: 2,
                resume: true,
            },
            &ctx,
        );
        assert_eq!(app.page, Page::Player);
        assert_eq!(app.player.series_title, "春日来信");
        assert!(app.player.episodes.len() >= 40);
        let _ = render(&mut app, &ctx, 1280.0, 800.0);
        assert!(app.error_boundary.is_none());
    }

    #[test]
    fn theme_poster_reduced_motion_compact_and_error_boundary() {
        let mut app = demo_app();
        let ctx = Context::default();
        // System dark follows RawInput.system_theme.
        app.theme_pref = ThemePreference::System;
        let mut input = raw_input(1280.0, 800.0);
        input.system_theme = Some(egui::Theme::Dark);
        let _ = ctx.run(input, |ctx| app.render_ui(ctx));
        assert!(ctx.style().visuals.dark_mode);
        app.cycle_theme();
        assert_eq!(app.theme_pref, ThemePreference::Light);
        assert_eq!(app.backend.kv_get(THEME_KEY).as_deref(), Some("light"));
        let _ = render(&mut app, &ctx, 1280.0, 800.0);
        assert!(!ctx.style().visuals.dark_mode);

        app.reduced_motion = true;
        let _ = render(&mut app, &ctx, 1280.0, 800.0);
        assert_eq!(ctx.style().animation_time, 0.0);
        app.reduced_motion = false;
        let _ = render(&mut app, &ctx, 1280.0, 800.0);
        assert!(ctx.style().animation_time > 0.0);

        app.poster_size = PosterSize::ExtraLarge;
        app.backend.kv_set(POSTER_SIZE_KEY, Some("extra-large"));
        assert_eq!(
            PosterSize::parse(&app.backend.kv_get(POSTER_SIZE_KEY).unwrap()).scale(),
            1.6
        );

        // Compact/mobile width renders bottom navigation instead of side panel.
        app.sidebar_collapsed = true;
        app.page = Page::Browse;
        let out = render(&mut app, &ctx, 480.0, 820.0);
        assert!(!out.shapes.is_empty());
        assert!(app.error_boundary.is_none());

        // Error boundary catches a simulated render panic and shows fallback.
        app.page = Page::Settings;
        app.simulated_panic_once = true;
        let _ = render(&mut app, &ctx, 1280.0, 800.0);
        assert!(app
            .error_boundary
            .as_deref()
            .unwrap_or("")
            .contains("模拟页面渲染异常"));
        // Navigating away clears the error boundary.
        app.apply_cmd(Cmd::Navigate(Page::Browse), &ctx);
        assert!(app.error_boundary.is_none());
    }

    #[test]
    fn keyboard_shortcuts_and_local_player_frame_pipeline() {
        let mut app = demo_app();
        let ctx = Context::default();
        app.open_player_detail(
            json!({
                "series_id": "local-test",
                "series_title": "本地测试视频",
                "description": "MockEngine 本地帧管线",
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
        assert_eq!(app.page, Page::Player);
        assert!(app.player.status.is_ready());
        assert!(!app.player.paused);
        let _ = render(&mut app, &ctx, 1280.0, 800.0);
        assert!(app.error_boundary.is_none());
        assert!(
            app.player.frame.is_some(),
            "MockEngine should extract a frame"
        );
        assert!(
            app.player_ui.texture.is_some(),
            "egui texture should be uploaded"
        );
        assert!(app.player.position > 0.0);

        // Space toggles play/pause through the real global shortcut handler.
        let mut input = raw_input(1280.0, 800.0);
        input.events.push(Event::Key {
            key: Key::Space,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        let _ = ctx.run(input, |ctx| app.render_ui(ctx));
        assert!(app.player.paused);
        let before_seek = app.player.position;
        let mut input = raw_input(1280.0, 800.0);
        input.events.push(Event::Key {
            key: Key::ArrowRight,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        let _ = ctx.run(input, |ctx| app.render_ui(ctx));
        assert!(app.player.position >= before_seek + 4.9);

        // Episode navigation and picture modes.
        app.player.next_episode();
        assert_eq!(app.player.current_index, 2);
        for mode in ["fit", "cover", "stretch", "ambient", "width"] {
            app.player.set_picture_mode(mode);
            assert_eq!(app.player.picture_mode, mode);
            let _ = render(&mut app, &ctx, 1280.0, 800.0);
            assert!(app.error_boundary.is_none());
        }
        // Danmaku/comments and cast states render.
        app.player.danmaku.enabled = true;
        app.player.selection_panel = Some("danmaku".into());
        let _ = render(&mut app, &ctx, 1280.0, 800.0);
        app.player.selection_panel = Some("comments".into());
        let _ = render(&mut app, &ctx, 1280.0, 800.0);
        app.player.toggle_cast();
        let _ = render(&mut app, &ctx, 1280.0, 800.0);
        assert!(app.error_boundary.is_none());
    }

    #[test]
    fn settings_interactions_persist_through_backend() {
        let mut app = demo_app();
        let ctx = Context::default();
        app.settings.section = SettingsSection::Sidebar;
        app.hidden_sidebar = vec!["feed".into()];
        app.backend.kv_set(SIDEBAR_HIDDEN_KEY, Some("[\"feed\"]"));
        app.settings.draft["pure_watch_mode"] = json!(true);
        let mut cmds = Vec::new();
        app.save_settings_draft(&mut cmds);
        assert!(
            app.settings.error.is_empty(),
            "save error: {}",
            app.settings.error
        );
        app.apply_cmd(cmds.remove(0), &ctx);
        assert!(app.pure_watch_mode);
        assert!(app.effective_hidden().contains("feed"));
        assert!(app.effective_hidden().contains("immersive"));

        // Boss key save via desktop action.
        let saved = app.backend.desktop_action(
            "boss_key_set",
            &json!({"enabled": true, "accelerator": "Control+Shift+H"}),
        );
        assert_eq!(saved["success"], true);
        let loaded = app.backend.desktop_action("boss_key_get", &json!({}));
        assert_eq!(loaded["enabled"], true);

        // Shortcuts validation detects conflicts.
        let mut shortcuts = hg_core::shortcuts::default_shortcuts();
        shortcuts.insert("forward".into(), "space".into());
        assert!(hg_core::shortcuts::validate_shortcuts(&shortcuts, None).is_err());

        // Settings page renders each control state without panic.
        app.page = Page::Settings;
        app.settings.section = SettingsSection::Appearance;
        app.settings.draft["ui_zoom"] = json!(1.25);
        app.settings.zoom_draft = 1.25;
        let _ = render(&mut app, &ctx, 1280.0, 800.0);
        let _ = render(&mut app, &ctx, 1280.0, 800.0);
        let _ = render(&mut app, &ctx, 1280.0, 800.0);
        assert!((app.zoom - 1.25).abs() < 0.01);
        assert!(
            (ctx.zoom_factor() - 1.25).abs() < 0.01
                || (ctx.options(|o| o.zoom_factor) - 1.25).abs() < 0.01
        );
    }

    fn collect_shape_texts(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.galley.job.text.clone()),
            egui::Shape::Vec(items) => {
                for item in items {
                    collect_shape_texts(item, out);
                }
            }
            _ => {}
        }
    }

    fn rendered_texts(out: &FullOutput) -> Vec<String> {
        let mut texts = Vec::new();
        for clipped in &out.shapes {
            collect_shape_texts(&clipped.shape, &mut texts);
        }
        texts
    }

    fn find_shape_text_pos(shape: &egui::Shape, needle: &str) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(text) => {
                let value = &text.galley.job.text;
                if value.contains(needle) {
                    let size = text.galley.rect.size();
                    Some(text.pos + egui::vec2(size.x * 0.5, size.y * 0.5))
                } else {
                    None
                }
            }
            egui::Shape::Vec(items) => items
                .iter()
                .find_map(|item| find_shape_text_pos(item, needle)),
            _ => None,
        }
    }

    fn find_rendered_text_pos(out: &FullOutput, needle: &str) -> Option<egui::Pos2> {
        out.shapes
            .iter()
            .find_map(|clipped| find_shape_text_pos(&clipped.shape, needle))
    }

    fn click_rendered_text(app: &mut HgGuiApp, ctx: &Context, needle: &str) {
        click_rendered_text_sized(app, ctx, needle, 1280.0, 800.0);
    }

    fn click_rendered_text_sized(
        app: &mut HgGuiApp,
        ctx: &Context,
        needle: &str,
        width: f32,
        height: f32,
    ) {
        let _ = render(app, ctx, width, height);
        let out = render(app, ctx, width, height);
        let pos = find_rendered_text_pos(&out, needle)
            .unwrap_or_else(|| panic!("text {needle:?} not found in rendered UI"));
        let mut input = raw_input(width, height);
        input.events.push(Event::PointerMoved(pos));
        let _ = ctx.run(input, |ctx| app.render_ui(ctx));
        let mut input = raw_input(width, height);
        input.events.push(Event::PointerMoved(pos));
        input.events.push(Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        let _ = ctx.run(input, |ctx| app.render_ui(ctx));
        let mut input = raw_input(width, height);
        input.events.push(Event::PointerMoved(pos));
        input.events.push(Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        let _ = ctx.run(input, |ctx| app.render_ui(ctx));
    }

    #[test]
    fn immersive_details_and_comments_drawers_render_headless() {
        let mut app = demo_app();
        let ctx = Context::default();
        app.page = Page::Immersive;
        app.immersive.tab = "real-drama".into();
        let out = render(&mut app, &ctx, 1280.0, 800.0);
        assert!(!out.shapes.is_empty());
        assert!(app.error_boundary.is_none());
        assert_eq!(app.immersive.drawer_tab, "comments");
        assert!(!app.immersive.items.is_empty());
        let sid = jstr(
            &app.immersive.items[app.immersive.index as usize],
            "series_id",
        );

        // Title/comments trigger openDrawer("details") behaviour.
        app.open_immersive_drawer(&sid, "details");
        assert!(app.immersive.show_comments);
        assert_eq!(app.immersive.drawer_tab, "details");
        let _ = render(&mut app, &ctx, 1280.0, 800.0);
        assert!(app.error_boundary.is_none());
        let out = render(&mut app, &ctx, 1280.0, 800.0);
        assert!(app.error_boundary.is_none());
        let texts = rendered_texts(&out);
        assert!(texts
            .iter()
            .any(|t| t.contains(&crate::pages::translate("剧集详情"))));
        assert!(texts
            .iter()
            .any(|t| t.contains(&crate::pages::translate("剧评"))));
        assert!(!app
            .immersive
            .public_details
            .as_object()
            .is_some_and(|o| o.is_empty()));
        assert!(app.immersive.details_error.is_empty());

        // Switching to comments and clicking the active tab again collapses the drawer.
        app.open_immersive_drawer(&sid, "comments");
        assert!(app.immersive.show_comments);
        assert_eq!(app.immersive.drawer_tab, "comments");
        let out = render(&mut app, &ctx, 1280.0, 800.0);
        assert!(app.error_boundary.is_none());
        let texts = rendered_texts(&out);
        assert!(texts
            .iter()
            .any(|t| t.contains(&crate::pages::translate("评论"))));
        app.open_immersive_drawer(&sid, "comments");
        assert!(!app.immersive.show_comments);

        // Loading, error/retry and empty review states render without panic.
        app.immersive.show_comments = true;
        app.immersive.drawer_tab = "details".into();
        app.immersive.details_sid = sid.clone();
        app.immersive.public_details = json!({});
        app.immersive.comments.clear();
        app.immersive.details_loading = true;
        app.immersive.details_error.clear();
        let out = render(&mut app, &ctx, 1280.0, 800.0);
        assert!(rendered_texts(&out)
            .iter()
            .any(|t| t.contains(&crate::pages::translate("正在加载剧评…"))));
        app.immersive.details_loading = false;
        app.immersive.details_error = "模拟公开详情错误".into();
        let out = render(&mut app, &ctx, 1280.0, 800.0);
        let texts = rendered_texts(&out);
        assert!(texts.iter().any(|t| t.contains("模拟公开详情错误")));
        assert!(texts
            .iter()
            .any(|t| t.contains(&crate::pages::translate("重试"))));

        // Arrow keys still switch dramas while the drawer is open.
        app.immersive.details_error.clear();
        app.immersive.details_sid = sid;
        let before_index = app.immersive.index;
        let mut input = raw_input(1280.0, 800.0);
        input.events.push(Event::Key {
            key: Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        let _ = ctx.run(input, |ctx| app.render_ui(ctx));
        assert_ne!(app.immersive.index, before_index);
        assert!(app.immersive.show_comments);
    }

    #[test]
    fn update_modal_shows_version_and_official_download_mirror_action() {
        let mut app = demo_app();
        let ctx = Context::default();
        app.update.status = json!({
            "currentVersion": app.current_version(),
            "hasUpdate": false,
            "version": "",
            "url": "",
            "checking": false,
            "downloading": false,
            "downloaded": false,
            "installing": false,
            "percent": 0,
            "checked": true,
            "error": "",
            "supported": false,
            "message": ""
        });
        app.update.notice_visible = true;
        app.update.error.clear();
        app.update.notice.clear();
        app.update.last_action.clear();
        let _ = render(&mut app, &ctx, 1280.0, 800.0);
        let out = render(&mut app, &ctx, 1280.0, 800.0);
        assert!(app.error_boundary.is_none());
        let texts = rendered_texts(&out);
        let version = app.current_version();
        assert!(
            texts.iter().any(|t| t.contains(&format!("v{version}"))),
            "current version missing from update modal: {texts:?}"
        );
        let latest_desc = crate::pages::translate(&format!("当前 v{version}，已是最新版本"));
        assert!(
            texts.iter().any(|t| t.contains(&latest_desc)),
            "missing {latest_desc:?} in {texts:?}"
        );
        let mirror_label = crate::pages::translate("官网下载 · 镜像加速");
        assert!(texts.iter().any(|t| t.contains(&mirror_label)));

        // The mirror-accelerated official download button works even when up to date.
        click_rendered_text(&mut app, &ctx, &mirror_label);
        assert_eq!(app.update.last_action, "open_download_page");
        assert!(app.update.notice_visible);

        // The manual fallback button now reads "GitHub 下载" and calls update open.
        app.update.error.clear();
        app.update.last_action.clear();
        let _ = render(&mut app, &ctx, 1280.0, 800.0);
        let out = render(&mut app, &ctx, 1280.0, 800.0);
        let github_label = crate::pages::translate("GitHub 下载");
        assert!(rendered_texts(&out)
            .iter()
            .any(|t| t.contains(&github_label)));
        click_rendered_text(&mut app, &ctx, &github_label);
        assert_eq!(app.update.last_action, "open");
        let out = render(&mut app, &ctx, 1280.0, 800.0);
        assert!(app.error_boundary.is_none());
        let _ = out;
    }

    #[test]
    fn version_fallback_uses_v10_2_7() {
        assert_eq!(FALLBACK_VERSION, "10.2.7");
        let mut app = demo_app();
        app.app_info["version"] = json!("");
        assert_eq!(app.current_version(), "10.2.7");
        app.app_info["version"] = json!("10.2.7");
        assert_eq!(app.current_version(), "10.2.7");
    }

    #[test]
    fn download_manager_gpu_acceleration_toggle_and_encoder_selector() {
        let mut app = demo_app();
        let ctx = Context::default();
        app.page = Page::Downloads;
        let out = render(&mut app, &ctx, 1280.0, 800.0);
        assert!(app.error_boundary.is_none());
        let texts = rendered_texts(&out);
        let switch_label = crate::pages::translate("显卡加速");
        assert!(
            texts.iter().any(|t| t.contains(&switch_label)),
            "GPU switch missing: {texts:?}"
        );
        let auto_label = crate::pages::translate("自动显卡");
        assert!(
            texts.iter().any(|t| t.contains(&auto_label)),
            "default GPU encoder selector missing: {texts:?}"
        );

        // Turning the switch off persists "cpu" and keeps the last GPU encoder.
        click_rendered_text(&mut app, &ctx, &switch_label);
        assert_eq!(app.backend.settings()["download_encoder"], "cpu");
        assert_eq!(app.settings_value["download_encoder"], "cpu");
        assert_eq!(app.settings.draft["download_encoder"], "cpu");
        assert_eq!(app.downloads.last_gpu_encoder, "auto");
        let expected_off = crate::pages::translate("已关闭显卡加速：下载编码改用 CPU 软件编码");
        assert_eq!(app.downloads.notice, expected_off);
        let out = render(&mut app, &ctx, 1280.0, 800.0);
        let texts = rendered_texts(&out);
        assert!(
            !texts.iter().any(|t| t.contains(&auto_label)),
            "GPU encoder selector should hide while disabled"
        );

        // Turning it back on restores the remembered GPU encoder ("auto").
        click_rendered_text(&mut app, &ctx, &switch_label);
        assert_eq!(app.backend.settings()["download_encoder"], "auto");
        assert_eq!(app.settings_value["download_encoder"], "auto");
        assert_eq!(app.downloads.last_gpu_encoder, "auto");

        // The platform-filtered ComboBox renders on Linux and persists a specific encoder.
        let nvenc_label = crate::pages::translate("NVIDIA NVENC");
        if crate::util::platform() == "linux" || crate::util::platform() == "win32" {
            click_rendered_text(&mut app, &ctx, &auto_label);
            let out = render(&mut app, &ctx, 1280.0, 800.0);
            let texts = rendered_texts(&out);
            assert!(
                texts.iter().any(|t| t.contains(&nvenc_label)),
                "NVENC option missing from GPU encoder selector: {texts:?}"
            );
            click_rendered_text(&mut app, &ctx, &nvenc_label);
            assert_eq!(app.backend.settings()["download_encoder"], "nvenc");
            assert_eq!(app.settings_value["download_encoder"], "nvenc");
            assert_eq!(app.settings.draft["download_encoder"], "nvenc");
            assert_eq!(app.downloads.last_gpu_encoder, "nvenc");
            let expected_on = crate::pages::translate(&format!(
                "已开启显卡加速（{nvenc_label}）：不支持时自动回退 CPU"
            ));
            assert_eq!(app.downloads.notice, expected_on);

            // Disabling and re-enabling restores the remembered "nvenc".
            click_rendered_text(&mut app, &ctx, &switch_label);
            assert_eq!(app.backend.settings()["download_encoder"], "cpu");
            click_rendered_text(&mut app, &ctx, &switch_label);
            assert_eq!(app.backend.settings()["download_encoder"], "nvenc");
            assert_eq!(app.downloads.last_gpu_encoder, "nvenc");
        }
        assert!(app.error_boundary.is_none());
    }

    #[test]
    fn settings_download_gpu_controls_detection_and_instant_fast_conversion() {
        let mut app = demo_app();
        let ctx = Context::default();
        app.page = Page::Settings;
        app.settings.section = SettingsSection::Basic;
        let width = 1280.0;
        let height = 1600.0;
        let out = render(&mut app, &ctx, width, height);
        assert!(app.error_boundary.is_none());
        let texts = rendered_texts(&out);
        for needle in [
            "下载显卡加速（GPU 编码）",
            "开启下载显卡加速",
            "下载显卡编码器",
            "检测显卡编码器",
            "播放兼容与 ByteVC2 转换使用显卡加速",
        ] {
            let translated = crate::pages::translate(needle);
            assert!(
                texts.iter().any(|t| t.contains(&translated)),
                "missing settings GPU text {needle:?}: {texts:?}"
            );
        }
        let auto_label = crate::pages::translate("自动（优先可用显卡，不可用时回退 CPU）");
        assert!(texts.iter().any(|t| t.contains(&auto_label)));

        // Hardware encoder detection action populates the available encoder summary.
        let detect_label = crate::pages::translate("检测显卡编码器");
        click_rendered_text_sized(&mut app, &ctx, &detect_label, width, height);
        assert!(app.settings.hw_detect_error.is_empty());
        let detection = app
            .settings
            .hw_detect_result
            .clone()
            .expect("detection result populated");
        assert_eq!(detection["success"], true);
        assert_eq!(detection["cached"], false);
        let out = render(&mut app, &ctx, width, height);
        let texts = rendered_texts(&out);
        let summary_prefix = crate::pages::translate("本机可用显卡编码器：");
        assert!(
            texts
                .iter()
                .any(|t| t.contains(&summary_prefix) && t.contains("NVIDIA NVENC")),
            "detection summary missing: {texts:?}"
        );

        // Instant fast_conversion switch saves immediately and rolls back toggles.
        let fast_label = crate::pages::translate("播放兼容与 ByteVC2 转换使用显卡加速");
        click_rendered_text_sized(&mut app, &ctx, &fast_label, width, height);
        assert_eq!(app.backend.settings()["fast_conversion"], true);
        assert_eq!(app.settings_value["fast_conversion"], true);
        assert_eq!(app.settings.draft["fast_conversion"], true);
        click_rendered_text_sized(&mut app, &ctx, &fast_label, width, height);
        assert_eq!(app.backend.settings()["fast_conversion"], false);
        assert_eq!(app.settings_value["fast_conversion"], false);
        assert_eq!(app.settings.draft["fast_conversion"], false);

        // Instant download_encoder switch persists immediately.
        let gpu_label = crate::pages::translate("开启下载显卡加速");
        click_rendered_text_sized(&mut app, &ctx, &gpu_label, width, height);
        assert_eq!(app.backend.settings()["download_encoder"], "cpu");
        assert_eq!(app.settings_value["download_encoder"], "cpu");
        assert_eq!(app.settings.draft["download_encoder"], "cpu");
        click_rendered_text_sized(&mut app, &ctx, &gpu_label, width, height);
        assert_eq!(app.backend.settings()["download_encoder"], "auto");
        assert_eq!(app.settings_value["download_encoder"], "auto");

        // Picking a platform encoder persists and regular Save preserves it.
        if crate::util::platform() == "linux" || crate::util::platform() == "win32" {
            let nvenc_label = crate::pages::translate("NVIDIA 显卡（NVENC）");
            click_rendered_text_sized(&mut app, &ctx, &auto_label, width, height);
            click_rendered_text_sized(&mut app, &ctx, &nvenc_label, width, height);
            assert_eq!(app.backend.settings()["download_encoder"], "nvenc");
            assert_eq!(app.settings_value["download_encoder"], "nvenc");
            assert_eq!(app.settings.draft["download_encoder"], "nvenc");
            let mut cmds = Vec::new();
            app.save_settings_draft(&mut cmds);
            assert!(
                app.settings.error.is_empty(),
                "save error: {}",
                app.settings.error
            );
            assert_eq!(app.backend.settings()["download_encoder"], "nvenc");
        }
        assert!(app.error_boundary.is_none());
    }

    #[test]
    fn toolbar_shows_mini_window_on_player_and_immersive() {
        let mut app = demo_app();
        let ctx = Context::default();
        let label = crate::pages::translate("小窗模式");
        for page in [Page::Player, Page::Immersive] {
            app.page = page;
            let out = render(&mut app, &ctx, 1280.0, 800.0);
            assert!(!out.shapes.is_empty(), "page {page:?} rendered no shapes");
            assert!(
                app.error_boundary.is_none(),
                "page {page:?} hit error boundary: {:?}",
                app.error_boundary
            );
            let texts = rendered_texts(&out);
            assert!(
                texts.iter().any(|t| t.contains(&label)),
                "mini window button missing on {page:?}: {texts:?}"
            );
        }

        // Browse does not show the mini window button.
        app.page = Page::Browse;
        let out = render(&mut app, &ctx, 1280.0, 800.0);
        let texts = rendered_texts(&out);
        assert!(!texts.iter().any(|t| t.contains(&label)));

        // Clicking the button toggles stealth mode and syncs the desktop state cache.
        app.page = Page::Player;
        click_rendered_text(&mut app, &ctx, &label);
        assert_eq!(app.desktop_state_cache["stealthMode"], true);
        assert!(app.error_boundary.is_none());
    }

    #[test]
    fn download_manager_merge_dialog_renders_coverage_warning_summary_and_danmaku() {
        let mut app = demo_app();
        let ctx = Context::default();
        app.page = Page::Downloads;
        let _ = render(&mut app, &ctx, 1280.0, 900.0);
        let series = app
            .downloads
            .tasks
            .iter()
            .find(|t| jstr(t, "status") == "completed")
            .map(|t| jstr(t, "series_id"))
            .unwrap_or_else(|| "7400000000000000001".into());
        app.downloads.merge_dialog = true;
        app.downloads.merge_series = series.clone();
        app.downloads.merge_preview_for = series.clone();
        app.downloads.merge_preview = Some(json!({
            "success": true,
            "downloadedCount": 3,
            "expectedTotal": 5,
            "missingEpisodes": [4, 5],
            "missingSummary": "第 4–5 集",
            "pendingCount": 0,
            "danmakuCount": 2
        }));
        app.downloads.merge_danmaku = true;
        let _ = render(&mut app, &ctx, 1280.0, 900.0);
        let out = render(&mut app, &ctx, 1280.0, 900.0);
        assert!(app.error_boundary.is_none());
        let texts = rendered_texts(&out);
        let warning = crate::pages::translate("提醒：当前仅已下载 3/5 集");
        assert!(
            texts.iter().any(|t| t.contains(&warning)),
            "coverage warning missing: {texts:?}"
        );
        let missing = crate::pages::translate("，缺少 第 4–5 集");
        assert!(
            texts.iter().any(|t| t.contains(&missing)),
            "missing summary missing: {texts:?}"
        );
        assert!(texts.iter().any(|t| {
            t.contains(&crate::pages::translate("合并成功后删除已合并分集"))
        }));
        let danmaku_label = format!(
            "{}{}",
            crate::pages::translate("同时合并弹幕文件（.danmaku.json）"),
            crate::pages::translate("（2/3 集含弹幕，无弹幕集数按时长自动隔开）")
        );
        assert!(
            texts.iter().any(|t| t.contains(&danmaku_label)),
            "danmaku merge label missing: {texts:?}"
        );

        // Contiguous series shows the completeness hint and disables danmaku by default.
        app.downloads.merge_preview = Some(json!({
            "success": true,
            "downloadedCount": 5,
            "expectedTotal": 5,
            "missingEpisodes": [],
            "missingSummary": "",
            "pendingCount": 0,
            "danmakuCount": 0
        }));
        app.downloads.merge_danmaku = true;
        let _ = render(&mut app, &ctx, 1280.0, 900.0);
        let out = render(&mut app, &ctx, 1280.0, 900.0);
        assert!(app.error_boundary.is_none());
        let texts = rendered_texts(&out);
        let hint = crate::pages::translate("已检查：共 5/5 集，当前分集连续完整。");
        assert!(
            texts.iter().any(|t| t.contains(&hint)),
            "coverage hint missing: {texts:?}"
        );
        assert!(texts
            .iter()
            .any(|t| t.contains(&crate::pages::translate("（当前分集暂无已下载弹幕）"))));
        assert!(!app.downloads.merge_danmaku);

        // Starting the merge forwards the mergeDanmaku option to the backend.
        app.downloads.merge_preview = Some(json!({
            "success": true,
            "downloadedCount": 5,
            "expectedTotal": 5,
            "missingEpisodes": [],
            "missingSummary": "",
            "pendingCount": 0,
            "danmakuCount": 3
        }));
        app.downloads.merge_danmaku = true;
        let _ = render(&mut app, &ctx, 1280.0, 900.0);
        let start_label = crate::pages::translate("开始合并");
        click_rendered_text_sized(&mut app, &ctx, &start_label, 1280.0, 900.0);
        assert!(!app.downloads.merge_dialog);
        assert!(app.downloads.merge_preview.is_none());
        assert!(app.downloads.merge_preview_for.is_empty());
        let started = app
            .downloads
            .merge_tasks
            .iter()
            .find(|m| jstr(m, "seriesId") == series && jstr(m, "status") == "running")
            .cloned()
            .or_else(|| app.downloads.merge_tasks.last().cloned())
            .expect("merge task created");
        assert_eq!(started.pointer("/options/mergeDanmaku"), Some(&json!(true)));
        assert!(app.error_boundary.is_none());
    }

    #[test]
    fn watch_history_cloud_delete_confirmation_modal_renders_and_deletes() {
        let mut app = demo_app();
        let ctx = Context::default();
        app.page = Page::History;
        let _ = render(&mut app, &ctx, 1280.0, 900.0);
        app.history.remove_cloud_confirm = Some(("7400000000000000001".into(), "春日来信".into()));
        let _ = render(&mut app, &ctx, 1280.0, 900.0);
        let out = render(&mut app, &ctx, 1280.0, 900.0);
        assert!(app.error_boundary.is_none());
        let texts = rendered_texts(&out);
        assert!(
            texts
                .iter()
                .any(|t| t.contains(&crate::pages::translate("云端观看记录确认"))),
            "confirm modal title missing: {texts:?}"
        );
        let prompt = crate::pages::translate(
            "《{0}》在红果账号云端也有观看记录，是否同时删除云端记录？（点“取消”仅移除本机记录）",
        )
        .replace("{0}", "春日来信");
        assert!(
            texts.iter().any(|t| t.contains(&prompt)),
            "confirm modal prompt missing: {texts:?}"
        );
        let delete_both = crate::pages::translate("同时删除云端记录");
        let local_only = crate::pages::translate("仅移除本机记录");
        assert!(texts.iter().any(|t| t.contains(&delete_both)));
        assert!(texts.iter().any(|t| t.contains(&local_only)));

        click_rendered_text_sized(&mut app, &ctx, &delete_both, 1280.0, 900.0);
        assert!(app.history.remove_cloud_confirm.is_none());
        let expected =
            crate::pages::translate("已移除《{0}》的本机与红果云端观看记录，视频文件不受影响。")
                .replace("{0}", "春日来信");
        assert_eq!(app.history.notice, expected);
        assert!(app
            .history
            .rows
            .iter()
            .all(|row| jstr(row, "series_id") != "7400000000000000001"));
        assert!(app.error_boundary.is_none());
    }

    #[test]
    fn settings_shows_pure_watch_hint_and_inline_source_probe_error() {
        let mut app = demo_app();
        let ctx = Context::default();
        app.page = Page::Settings;
        app.settings.section = SettingsSection::Sidebar;
        app.pure_watch_mode = true;
        app.settings.pure_watch = true;
        let out = render(&mut app, &ctx, 1280.0, 1000.0);
        assert!(app.error_boundary.is_none());
        let texts = rendered_texts(&out);
        let pure_hint = crate::pages::translate(
            "当前已开启“纯刷剧模式”，热播推荐、沉浸刷剧与红果账号入口已隐藏；关闭上方“纯刷剧模式”即可恢复显示。",
        );
        assert!(
            texts.iter().any(|t| t.contains(&pure_hint)),
            "pure watch hint missing: {texts:?}"
        );

        app.pure_watch_mode = false;
        app.settings.pure_watch = false;
        let out = render(&mut app, &ctx, 1280.0, 1000.0);
        let texts = rendered_texts(&out);
        let default_hint = crate::pages::translate(
            "自由开启或关闭侧边栏功能入口，立即生效并记住；“软件设置”始终保留。",
        );
        assert!(
            texts.iter().any(|t| t.contains(&default_hint)),
            "default sidebar hint missing: {texts:?}"
        );

        app.settings.section = SettingsSection::SourcePack;
        app.settings.source_order = vec!["app_race".into(), "app".into(), "web".into()];
        app.settings.source_probes = json!({
            "app_race": {
                "id": "app_race",
                "status": "ok",
                "quality": "1080P",
                "elapsedMs": 120
            },
            "app": {
                "id": "app",
                "status": "fail",
                "quality": "",
                "elapsedMs": 300,
                "error": "模拟探测失败：连接超时"
            }
        });
        let out = render(&mut app, &ctx, 1280.0, 1200.0);
        assert!(app.error_boundary.is_none());
        let texts = rendered_texts(&out);
        let probe_error = crate::pages::translate("模拟探测失败：连接超时");
        assert!(
            texts.iter().any(|t| t.contains(&probe_error)),
            "inline probe error missing: {texts:?}"
        );
    }
}
