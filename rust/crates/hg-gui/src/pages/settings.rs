//! Settings page with all 15 subpages: basic, appearance, language,
//! shortcuts, sidebar modules/pure watch, boss key, stealth wake region, proxy,
//! diagnostics, announcements, source pack, builtin sources, custom sources,
//! video enhancement and updates.

use crate::app::{Cmd, HgGuiApp, Page, SIDEBAR_ITEMS};
use crate::backend::Backend;
use crate::models::{
    download_quality_label, wake_region_fields, wake_region_from_fields, DOWNLOAD_QUALITY_OPTIONS,
};
use crate::pages::translate;
use crate::pages::{
    badge, caption, card_frame, chip, danger_button, inset_frame, muted, page_header,
    primary_button, section_title, status_badge, text_field,
};
use crate::theme::Palette;
use crate::util::{
    format_bytes, format_date_ms, jarr, jbool, jf64, ji64, jstr, jstr_list, now_ms, truncate_chars,
};
use egui::{Context, RichText, Ui};
use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsSection {
    Basic,
    Appearance,
    Language,
    Shortcuts,
    Sidebar,
    BossKey,
    Stealth,
    Proxy,
    Diagnostics,
    Announcements,
    SourcePack,
    Sources,
    CustomSources,
    Enhancement,
    Update,
}

impl SettingsSection {
    pub const ALL: [Self; 15] = [
        Self::Basic,
        Self::Appearance,
        Self::Language,
        Self::Shortcuts,
        Self::Sidebar,
        Self::BossKey,
        Self::Stealth,
        Self::Proxy,
        Self::Diagnostics,
        Self::Announcements,
        Self::SourcePack,
        Self::Sources,
        Self::CustomSources,
        Self::Enhancement,
        Self::Update,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Basic => "基本设置",
            Self::Appearance => "外观与海报",
            Self::Language => "语言",
            Self::Shortcuts => "快捷键",
            Self::Sidebar => "侧边栏模块",
            Self::BossKey => "老板键",
            Self::Stealth => "隐身唤醒区",
            Self::Proxy => "网络代理",
            Self::Diagnostics => "播放诊断",
            Self::Announcements => "公告设置",
            Self::SourcePack => "动态来源包",
            Self::Sources => "内置来源",
            Self::CustomSources => "自定义源",
            Self::Enhancement => "画质增强",
            Self::Update => "应用更新",
        }
    }
}

pub const UI_ZOOM_KEY: &str = "hg-gui:ui-zoom";
pub const BUILTIN_SOURCES_KEY: &str = "hg-gui:builtin-sources";

#[derive(Debug, Clone)]
pub struct SettingsState {
    pub loaded: bool,
    pub section: SettingsSection,
    pub draft: Value,
    pub dirty: bool,
    pub notice: String,
    pub error: String,
    // Appearance (instant/persisted preferences)
    pub theme_draft: String,
    pub poster_draft: String,
    pub reduced_motion_draft: bool,
    pub zoom_draft: f32,
    pub danmaku_source: String,
    pub appearance_notice: String,
    pub language_draft: String,
    pub language_notice: String,
    // Proxy dialog
    pub proxy_open: bool,
    pub proxy_status: Value,
    pub draft_proxy: Value,
    pub proxy_draft: Value,
    pub proxy_test: Value,
    pub proxy_testing: bool,
    pub proxy_notice: String,
    // Shortcuts
    pub shortcuts: HashMap<String, String>,
    pub shortcut_capture: Option<String>,
    pub shortcut_error: String,
    pub shortcut_notice: String,
    pub speed_step: f64,
    // Sidebar
    pub hidden_sidebar: Vec<String>,
    pub pure_watch: bool,
    pub sidebar_notice: String,
    // Boss key
    pub boss_enabled: bool,
    pub boss_accelerator: String,
    pub boss_status: Value,
    pub boss_capture: bool,
    pub boss_notice: String,
    pub boss_error: String,
    // Stealth wake region
    pub stealth_x: String,
    pub stealth_y: String,
    pub stealth_w: String,
    pub stealth_h: String,
    pub stealth_error: String,
    pub stealth_notice: String,
    // Diagnostics
    pub diagnostics: Value,
    pub hevc_cache: Value,
    pub pending_list: Vec<Value>,
    pub backend_mode: String,
    pub last_report: Option<Value>,
    pub diag_notice: String,
    pub diag_error: String,
    pub stream_stats: Value,
    pub sqlite_status: Value,
    // Download GPU encoder acceleration
    pub hw_detecting: bool,
    pub hw_detect_result: Option<Value>,
    pub hw_detect_error: String,
    pub last_gpu_encoder: String,
    // Announcements prefs
    pub ann_prefs: Value,
    pub ann_notice: String,
    // Source pack
    pub source_status: Value,
    pub source_probes: Value,
    pub source_order: Vec<String>,
    pub source_disabled: Vec<String>,
    pub source_notice: String,
    pub source_error: String,
    // Builtin sources
    pub builtin_sources: Value,
    pub builtin_probes: Value,
    pub builtin_notice: String,
    // Custom sources
    pub custom_sources: Vec<Value>,
    pub custom_name: String,
    pub custom_url: String,
    pub custom_editing: String,
    pub custom_test: Value,
    pub custom_import_open: bool,
    pub custom_import_mode: String,
    pub custom_import_text: String,
    pub custom_import_url: String,
    pub custom_plan: Option<Value>,
    pub custom_plan_urls: Vec<String>,
    pub custom_export_text: String,
    pub custom_notice: String,
    pub custom_error: String,
    // Enhancement
    pub enhancement_mode: String,
    pub enhancement_strength: f32,
    pub decoder_mode: String,
    pub enhancement_status: String,
    pub enhancement_notice: String,
    // Update
    pub update_status: Value,
    pub update_notice: String,
    pub update_error: String,
}

impl SettingsState {
    pub fn new() -> Self {
        Self {
            loaded: false,
            section: SettingsSection::Basic,
            draft: json!({}),
            dirty: false,
            notice: String::new(),
            error: String::new(),
            theme_draft: "system".into(),
            poster_draft: "standard".into(),
            reduced_motion_draft: false,
            zoom_draft: 1.0,
            danmaku_source: "official".into(),
            appearance_notice: String::new(),
            language_draft: "zh-CN".into(),
            language_notice: String::new(),
            proxy_open: false,
            proxy_status: json!({}),
            draft_proxy: json!({}),
            proxy_draft: json!({}),
            proxy_test: json!({}),
            proxy_testing: false,
            proxy_notice: String::new(),
            shortcuts: HashMap::new(),
            shortcut_capture: None,
            shortcut_error: String::new(),
            shortcut_notice: String::new(),
            speed_step: 0.25,
            hidden_sidebar: Vec::new(),
            pure_watch: false,
            sidebar_notice: String::new(),
            boss_enabled: false,
            boss_accelerator: "CommandOrControl+Shift+H".into(),
            boss_status: json!({}),
            boss_capture: false,
            boss_notice: String::new(),
            boss_error: String::new(),
            stealth_x: "0".into(),
            stealth_y: "0".into(),
            stealth_w: "100".into(),
            stealth_h: "100".into(),
            stealth_error: String::new(),
            stealth_notice: String::new(),
            diagnostics: json!({}),
            hevc_cache: json!({}),
            pending_list: Vec::new(),
            backend_mode: "auto".into(),
            last_report: None,
            diag_notice: String::new(),
            diag_error: String::new(),
            stream_stats: json!({}),
            sqlite_status: json!({}),
            hw_detecting: false,
            hw_detect_result: None,
            hw_detect_error: String::new(),
            last_gpu_encoder: "auto".into(),
            ann_prefs: json!({"normalEnabled": true, "emergencyEnabled": true}),
            ann_notice: String::new(),
            source_status: json!({}),
            source_probes: json!({}),
            source_order: vec!["app_race".into(), "app".into(), "web".into()],
            source_disabled: Vec::new(),
            source_notice: String::new(),
            source_error: String::new(),
            builtin_sources: json!({}),
            builtin_probes: json!({}),
            builtin_notice: String::new(),
            custom_sources: Vec::new(),
            custom_name: String::new(),
            custom_url: String::new(),
            custom_editing: String::new(),
            custom_test: json!({}),
            custom_import_open: false,
            custom_import_mode: "paste".into(),
            custom_import_text: String::new(),
            custom_import_url: String::new(),
            custom_plan: None,
            custom_plan_urls: Vec::new(),
            custom_export_text: String::new(),
            custom_notice: String::new(),
            custom_error: String::new(),
            enhancement_mode: "original".into(),
            enhancement_strength: 50.0,
            decoder_mode: "auto".into(),
            enhancement_status: String::new(),
            enhancement_notice: String::new(),
            update_status: json!({}),
            update_notice: String::new(),
            update_error: String::new(),
        }
    }

    pub fn load_stealth(&mut self, region: &Value) {
        let fields = wake_region_fields(Some(region));
        self.stealth_x = jstr(&fields, "x");
        self.stealth_y = jstr(&fields, "y");
        self.stealth_w = jstr(&fields, "width");
        self.stealth_h = jstr(&fields, "height");
    }

    pub fn load_source_state(&mut self, backend: &mut dyn Backend) {
        let res = backend.source_pack_action("status", &json!({}));
        let status = res.get("status").cloned().unwrap_or(json!({}));
        self.source_status = status;
        self.source_probes = backend
            .source_pack_action("status", &json!({}))
            .get("status")
            .and_then(|s| s.get("probes"))
            .cloned()
            .unwrap_or(json!({}));
        self.source_order = jstr_list(&self.source_status, "sourceOrder");
        if self.source_order.is_empty() {
            self.source_order = jstr_list(&self.source_status, "defaultSourceOrder");
        }
        if self.source_order.is_empty() {
            self.source_order = vec!["app_race".into(), "app".into(), "web".into()];
        }
        self.source_disabled = jstr_list(&self.source_status, "disabledSources");
    }

    pub fn load_diagnostics(&mut self, backend: &mut dyn Backend) {
        let res = backend.diagnostics_action("status", &json!({}));
        self.diagnostics = res.get("report").cloned().unwrap_or(json!({}));
        self.hevc_cache = res.get("hevcCache").cloned().unwrap_or(json!({}));
        self.stream_stats = res.get("streamStats").cloned().unwrap_or(json!({}));
        self.sqlite_status = res.get("sqliteStatus").cloned().unwrap_or(json!({}));
        self.pending_list = res
            .get("pending")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        self.backend_mode = res
            .get("softwareBackend")
            .and_then(Value::as_str)
            .unwrap_or("auto")
            .to_string();
    }

    pub fn load_announcement_prefs(&mut self, backend: &mut dyn Backend) {
        let res = backend.announcement_action("preferences", &json!({}));
        self.ann_prefs = res
            .get("preferences")
            .cloned()
            .unwrap_or_else(|| json!({"normalEnabled": true, "emergencyEnabled": true}));
    }

    pub fn load_shortcuts(&mut self) {
        if let Some(step) = self
            .shortcuts
            .get("speedStep")
            .and_then(|s| s.parse::<f64>().ok())
        {
            self.speed_step = hg_core::shortcuts::normalize_speed_step(Some(step));
        } else {
            self.speed_step = 0.25;
            self.shortcuts.insert("speedStep".into(), "0.25".into());
        }
    }

    pub fn load_builtin_sources(&mut self) {
        let mut map = serde_json::Map::new();
        for (id, _) in hg_sources::models::BUILTIN_MEDIA_SOURCES {
            let enabled = if matches!(id, "reelshort" | "dramabox") {
                false
            } else {
                true
            };
            map.insert(id.to_string(), json!(enabled));
        }
        self.builtin_sources = Value::Object(map);
    }

    pub fn refresh(&mut self, backend: &mut dyn Backend, settings: &Value) {
        self.draft = settings.clone();
        self.dirty = false;
        self.notice.clear();
        self.error.clear();
        let encoder = crate::pages::library::normalize_download_encoder(
            settings
                .get("download_encoder")
                .and_then(Value::as_str)
                .unwrap_or("auto"),
        );
        if encoder != "cpu" {
            self.last_gpu_encoder = encoder;
        }
        self.proxy_status = backend.proxy_action("status", &json!({}));
        self.load_source_state(backend);
        self.load_diagnostics(backend);
        self.load_announcement_prefs(backend);
        self.load_shortcuts();
        let boss = backend.desktop_action("boss_key_get", &json!({}));
        self.boss_enabled = jbool(&boss, "enabled", false);
        let acc = jstr(&boss, "accelerator");
        if !acc.is_empty() {
            self.boss_accelerator = acc;
        }
        self.update_status = backend.update_action("status", &json!({}));
        let custom = backend.custom_action("list", &json!({}));
        self.custom_sources = jarr(&custom, "sources");
    }

    fn speed_step_value(&self) -> String {
        format!("{}", self.speed_step)
    }
}

fn bool_of(draft: &Value, key: &str, default: bool) -> bool {
    draft.get(key).and_then(Value::as_bool).unwrap_or(default)
}
fn str_of(draft: &Value, key: &str) -> String {
    draft
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}
fn int_of(draft: &Value, key: &str, default: i64) -> i64 {
    draft
        .get(key)
        .and_then(Value::as_i64)
        .or_else(|| draft.get(key).and_then(Value::as_f64).map(|f| f as i64))
        .unwrap_or(default)
}
fn set_bool(draft: &mut Value, key: &str, value: bool) {
    if let Some(obj) = draft.as_object_mut() {
        obj.insert(key.to_string(), json!(value));
    }
}
fn set_str(draft: &mut Value, key: &str, value: &str) {
    if let Some(obj) = draft.as_object_mut() {
        obj.insert(key.to_string(), json!(value));
    }
}
fn set_int(draft: &mut Value, key: &str, value: i64) {
    if let Some(obj) = draft.as_object_mut() {
        obj.insert(key.to_string(), json!(value));
    }
}

const SETTINGS_GPU_CHOICES: [(&str, &str); 7] = [
    ("auto", "自动（优先可用显卡，不可用时回退 CPU）"),
    ("nvenc", "NVIDIA 显卡（NVENC）"),
    ("amf", "AMD 显卡（AMF）"),
    ("qsv", "Intel 显卡（QSV）"),
    ("mf", "Windows 通用显卡（MediaFoundation）"),
    ("videotoolbox", "Apple 芯片 / 显卡（VideoToolbox）"),
    ("vaapi", "Linux 显卡（VAAPI）"),
];

fn settings_gpu_label(id: &str) -> &'static str {
    SETTINGS_GPU_CHOICES
        .iter()
        .find(|(value, _)| *value == id)
        .map(|(_, label)| *label)
        .unwrap_or("自动（优先可用显卡，不可用时回退 CPU）")
}

fn settings_gpu_choices(platform: &str, current: &str) -> Vec<(&'static str, &'static str)> {
    SETTINGS_GPU_CHOICES
        .iter()
        .filter(|(id, _)| crate::pages::library::gpu_encoder_visible(id, platform, current))
        .copied()
        .collect()
}

fn encoder_availability_suffix(detection: &Option<Value>, id: &str) -> String {
    let Some(result) = detection else {
        return String::new();
    };
    for encoder in jarr(result, "encoders") {
        if jstr(&encoder, "id") == id {
            let ok = jbool(&encoder, "h264", false) || jbool(&encoder, "hevc", false);
            return translate(if ok { " · 可用" } else { " · 不可用" });
        }
    }
    String::new()
}

fn capture_key_name(ctx: &Context) -> Option<String> {
    let mut result = None;
    ctx.input(|i| {
        for event in &i.events {
            if let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            {
                if *key == egui::Key::Escape {
                    result = Some("__cancel__".to_string());
                    break;
                }
                let name = match key {
                    egui::Key::Space => "space".to_string(),
                    egui::Key::ArrowLeft => "arrowleft".to_string(),
                    egui::Key::ArrowRight => "arrowright".to_string(),
                    egui::Key::ArrowUp => "arrowup".to_string(),
                    egui::Key::ArrowDown => "arrowdown".to_string(),
                    egui::Key::Enter => "enter".to_string(),
                    egui::Key::Tab => "tab".to_string(),
                    egui::Key::A => "a".to_string(),
                    egui::Key::B => "b".to_string(),
                    egui::Key::C => "c".to_string(),
                    egui::Key::D => "d".to_string(),
                    egui::Key::E => "e".to_string(),
                    egui::Key::F => "f".to_string(),
                    egui::Key::G => "g".to_string(),
                    egui::Key::H => "h".to_string(),
                    egui::Key::I => "i".to_string(),
                    egui::Key::J => "j".to_string(),
                    egui::Key::K => "k".to_string(),
                    egui::Key::L => "l".to_string(),
                    egui::Key::M => "m".to_string(),
                    egui::Key::N => "n".to_string(),
                    egui::Key::O => "o".to_string(),
                    egui::Key::P => "p".to_string(),
                    egui::Key::Q => "q".to_string(),
                    egui::Key::R => "r".to_string(),
                    egui::Key::S => "s".to_string(),
                    egui::Key::T => "t".to_string(),
                    egui::Key::U => "u".to_string(),
                    egui::Key::V => "v".to_string(),
                    egui::Key::W => "w".to_string(),
                    egui::Key::X => "x".to_string(),
                    egui::Key::Y => "y".to_string(),
                    egui::Key::Z => "z".to_string(),
                    egui::Key::Num0 => "0".to_string(),
                    egui::Key::Num1 => "1".to_string(),
                    egui::Key::Num2 => "2".to_string(),
                    egui::Key::Num3 => "3".to_string(),
                    egui::Key::Num4 => "4".to_string(),
                    egui::Key::Num5 => "5".to_string(),
                    egui::Key::Num6 => "6".to_string(),
                    egui::Key::Num7 => "7".to_string(),
                    egui::Key::Num8 => "8".to_string(),
                    egui::Key::Num9 => "9".to_string(),
                    _ => String::new(),
                };
                if name.is_empty() {
                    continue;
                }
                result = Some(if modifiers.shift {
                    format!("shift+{name}")
                } else {
                    name
                });
                break;
            }
        }
    });
    result
}

fn capture_boss_accelerator(ctx: &Context) -> Option<String> {
    let mut result = None;
    ctx.input(|i| {
        for event in &i.events {
            if let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            {
                if *key == egui::Key::Escape {
                    result = Some("__cancel__".to_string());
                    break;
                }
                let key_name = match key {
                    egui::Key::H => "H",
                    egui::Key::T => "T",
                    egui::Key::P => "P",
                    egui::Key::K => "K",
                    egui::Key::B => "B",
                    egui::Key::M => "M",
                    egui::Key::L => "L",
                    egui::Key::J => "J",
                    egui::Key::A => "A",
                    egui::Key::E => "E",
                    _ => "",
                };
                if key_name.is_empty() {
                    continue;
                }
                let mut parts: Vec<&str> = Vec::new();
                if modifiers.ctrl || modifiers.command {
                    parts.push("CommandOrControl");
                }
                if modifiers.shift {
                    parts.push("Shift");
                }
                if modifiers.alt {
                    parts.push("Alt");
                }
                parts.push(key_name);
                result = Some(parts.join("+"));
                break;
            }
        }
    });
    result
}

impl HgGuiApp {
    pub(crate) fn save_settings_draft(&mut self, cmds: &mut Vec<Cmd>) {
        let patch = self.settings.draft.clone();
        match self.backend.save_settings(&patch) {
            Ok(saved) => {
                self.settings.draft = saved.clone();
                self.settings.dirty = false;
                self.settings.error.clear();
                self.settings.notice = translate("设置已保存");
                cmds.push(Cmd::SettingsChanged(saved.clone()));
                // Keep zoom and builtin source extensions (not part of hg-core SETTINGS_KEYS).
                if let Some(zoom) = patch.get("ui_zoom").and_then(Value::as_f64) {
                    self.zoom = zoom as f32;
                    self.backend.kv_set(UI_ZOOM_KEY, Some(&format!("{zoom}")));
                }
                if let Some(builtin) = patch.get("builtin_sources").cloned() {
                    self.settings_value["builtin_sources"] = builtin.clone();
                    self.backend
                        .kv_set(BUILTIN_SOURCES_KEY, Some(&builtin.to_string()));
                }
                self.toast("设置已保存");
            }
            Err(err) => {
                self.settings.notice.clear();
                self.settings.error = translate(&err);
                self.toast(translate(&format!("保存失败：{err}")));
            }
        }
    }

    pub(crate) fn settings_page(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        p: &Palette,
        cmds: &mut Vec<Cmd>,
    ) {
        let mut section_click: Option<SettingsSection> = None;
        let compact = ctx.screen_rect().width() < 760.0;
        crate::pages::page_header(ui, p, "设置", "全部 15 个子页：基本、外观、语言、快捷键、侧边栏、老板键、隐身唤醒区、代理、诊断、公告、来源包、来源、自定义源、增强与更新。");
        card_frame(p).show(ui, |ui| {
            if compact {
                ui.horizontal_wrapped(|ui| {
                    for section in SettingsSection::ALL {
                        if chip(ui, p, section.label(), self.settings.section == section).clicked()
                            && self.settings.section != section
                        {
                            section_click = Some(section);
                        }
                    }
                });
            } else {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(170.0);
                        for section in SettingsSection::ALL {
                            let active = self.settings.section == section;
                            let text = RichText::new(translate(section.label()))
                                .size(12.5)
                                .color(if active { p.accent_text } else { p.text });
                            let resp = ui.add_sized(
                                [164.0, 30.0],
                                egui::Button::new(text)
                                    .fill(if active {
                                        p.accent_soft
                                    } else {
                                        egui::Color32::TRANSPARENT
                                    })
                                    .stroke(egui::Stroke::NONE)
                                    .corner_radius(egui::CornerRadius::same(7)),
                            );
                            if resp.clicked() && !active {
                                section_click = Some(section);
                            }
                        }
                    });
                    ui.separator();
                    ui.vertical(|ui| {
                        ui.set_width((ui.available_width() - 4.0).max(200.0));
                        self.render_settings_section(ui, ctx, p, cmds);
                    });
                });
            }
        });
        if compact {
            ui.add_space(6.0);
            self.render_settings_section(ui, ctx, p, cmds);
        }
        if let Some(section) = section_click {
            self.settings.section = section;
            self.settings.notice.clear();
            self.settings.error.clear();
            match section {
                SettingsSection::Diagnostics => self.settings.load_diagnostics(&mut *self.backend),
                SettingsSection::SourcePack | SettingsSection::Sources => {
                    self.settings.load_source_state(&mut *self.backend)
                }
                SettingsSection::CustomSources => {
                    let res = self.backend.custom_action("list", &json!({}));
                    self.settings.custom_sources = jarr(&res, "sources");
                }
                SettingsSection::Announcements => {
                    self.settings.load_announcement_prefs(&mut *self.backend)
                }
                SettingsSection::Update => {
                    self.settings.update_status = self.backend.update_action("status", &json!({}))
                }
                SettingsSection::BossKey => {
                    let boss = self.backend.desktop_action("boss_key_get", &json!({}));
                    self.settings.boss_status = boss.clone();
                    self.settings.boss_enabled = jbool(&boss, "enabled", false);
                }
                SettingsSection::Stealth => {
                    if let Some(region) = self.settings_value.get("stealth_wake_region") {
                        self.settings.load_stealth(region);
                    }
                }
                _ => {}
            }
        }
    }

    fn render_settings_section(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        p: &Palette,
        cmds: &mut Vec<Cmd>,
    ) {
        let section = self.settings.section;
        match section {
            SettingsSection::Basic => self.settings_basic(ui, p, cmds),
            SettingsSection::Appearance => self.settings_appearance(ui, p),
            SettingsSection::Language => self.settings_language(ui, p),
            SettingsSection::Shortcuts => self.settings_shortcuts(ui, ctx, p),
            SettingsSection::Sidebar => self.settings_sidebar(ui, p, cmds),
            SettingsSection::BossKey => self.settings_boss_key(ui, ctx, p),
            SettingsSection::Stealth => self.settings_stealth(ui, p),
            SettingsSection::Proxy => self.settings_proxy(ui, ctx, p, cmds),
            SettingsSection::Diagnostics => self.settings_diagnostics(ui, ctx, p),
            SettingsSection::Announcements => self.settings_announcements(ui, p),
            SettingsSection::SourcePack => self.settings_source_pack(ui, p),
            SettingsSection::Sources => self.settings_sources(ui, p),
            SettingsSection::CustomSources => self.settings_custom_sources(ui, ctx, p),
            SettingsSection::Enhancement => self.settings_enhancement(ui, p),
            SettingsSection::Update => self.settings_update(ui, ctx, p),
        }
    }

    fn settings_save_row(&mut self, ui: &mut Ui, p: &Palette, cmds: &mut Vec<Cmd>) {
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if primary_button(ui, p, "保存设置").clicked() {
                self.save_settings_draft(cmds);
            }
            if self.settings.dirty {
                badge(ui, p, "有未保存更改", p.warning, p.warning_bg());
            } else {
                caption(ui, p, "当前设置已保存");
            }
            if !self.settings.notice.is_empty() {
                ui.label(
                    RichText::new(&self.settings.notice)
                        .size(12.0)
                        .color(p.success),
                );
            }
            if !self.settings.error.is_empty() {
                ui.label(
                    RichText::new(&self.settings.error)
                        .size(12.0)
                        .color(p.danger),
                );
            }
        });
    }

    fn settings_basic(&mut self, ui: &mut Ui, p: &Palette, cmds: &mut Vec<Cmd>) {
        section_title(ui, p, "基本设置");
        let mut draft = self.settings.draft.clone();
        let mut select_folder = false;
        let mut transcode_change: Option<i64> = None;
        let info_platform = jstr(&self.app_info, "platform");
        let gui_platform = if info_platform.is_empty() {
            crate::util::platform().to_string()
        } else {
            info_platform
        };
        let saved_encoder = crate::pages::library::normalize_download_encoder(
            self.settings_value
                .get("download_encoder")
                .and_then(Value::as_str)
                .unwrap_or("auto"),
        );
        if saved_encoder != "cpu" {
            self.settings.last_gpu_encoder = saved_encoder.clone();
        }
        let last_gpu_encoder = self.settings.last_gpu_encoder.clone();
        let saved_fast_conversion = jbool(&self.settings_value, "fast_conversion", false);
        set_str(&mut draft, "download_encoder", &saved_encoder);
        set_bool(&mut draft, "fast_conversion", saved_fast_conversion);
        let hw_detecting = self.settings.hw_detecting;
        let hw_detect_result = self.settings.hw_detect_result.clone();
        let hw_detect_error = self.settings.hw_detect_error.clone();
        let mut instant_encoder: Option<String> = None;
        let mut instant_fast_conversion: Option<bool> = None;
        let mut detect_clicked = false;
        inset_frame(p).show(ui, |ui| {
            caption(ui, p, "下载目录、并发、编码、兼容、口味过滤与系统行为。");
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(translate("下载根目录"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                let mut root = str_of(&draft, "root");
                if ui
                    .add(egui::TextEdit::singleline(&mut root).desired_width(300.0))
                    .changed()
                {
                    set_str(&mut draft, "root", &root);
                }
                if chip(ui, p, "选择目录", false).clicked() {
                    select_folder = true;
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(translate("命名格式"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                let mut format = str_of(&draft, "name_format");
                egui::ComboBox::from_id_salt("basic-name-format")
                    .selected_text(translate(&format))
                    .show_ui(ui, |ui| {
                        for preset in ["剧名 集数", "剧名 集数 标题"] {
                            if ui
                                .selectable_label(format == preset, translate(preset))
                                .clicked()
                            {
                                format = preset.to_string();
                            }
                        }
                    });
                set_str(&mut draft, "name_format", &format);
                ui.label(
                    RichText::new(translate("最大并发下载数"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                let mut concurrent = int_of(&draft, "max_concurrent", 3);
                if ui
                    .add(egui::DragValue::new(&mut concurrent).range(1..=10))
                    .changed()
                {
                    set_int(&mut draft, "max_concurrent", concurrent);
                }
                ui.label(
                    RichText::new(translate("最大并发编码数"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                let mut transcode = int_of(&draft, "max_concurrent_transcode", 1).clamp(1, 8);
                let transcode_before = transcode;
                let transcode_label = |n: i64| {
                    format!("{n}{}", translate(" 个同时编码"))
                };
                egui::ComboBox::from_id_salt("basic-max-concurrent-transcode")
                    .selected_text(transcode_label(transcode))
                    .show_ui(ui, |ui| {
                        for n in 1..=8_i64 {
                            if ui
                                .selectable_label(transcode == n, transcode_label(n))
                                .clicked()
                            {
                                transcode = n;
                            }
                        }
                    });
                if transcode != transcode_before {
                    set_int(&mut draft, "max_concurrent_transcode", transcode);
                    transcode_change = Some(transcode);
                }
                ui.label(
                    RichText::new(translate("下载画质"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                let mut quality = str_of(&draft, "download_quality");
                if quality.is_empty() {
                    quality = "auto".into();
                }
                egui::ComboBox::from_id_salt("basic-download-quality")
                    .selected_text(translate(&download_quality_label(&quality)))
                    .show_ui(ui, |ui| {
                        for q in DOWNLOAD_QUALITY_OPTIONS {
                            if ui
                                .selectable_label(
                                    quality == q,
                                    translate(&download_quality_label(q)),
                                )
                                .clicked()
                            {
                                quality = q.to_string();
                            }
                        }
                    });
                set_str(&mut draft, "download_quality", &quality);
                ui.label(
                    RichText::new(translate("下载编码"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                let mut codec = str_of(&draft, "download_codec");
                if codec.is_empty() {
                    codec = "h264".into();
                }
                egui::ComboBox::from_id_salt("basic-download-codec")
                    .selected_text(translate(match codec.as_str() {
                        "hevc" => "统一 HEVC",
                        "auto" => "自动",
                        _ => "统一 H.264",
                    }))
                    .show_ui(ui, |ui| {
                        for (id, label) in [
                            ("h264", "统一 H.264"),
                            ("hevc", "统一 HEVC"),
                            ("auto", "自动"),
                        ] {
                            if ui.selectable_label(codec == id, translate(label)).clicked() {
                                codec = id.to_string();
                            }
                        }
                    });
                set_str(&mut draft, "download_codec", &codec);
            });
            caption(
                ui,
                p,
                "默认统一为 H.264：优先直下目标编码片源，仅当个别分集编码不一致时自动本地补转，避免同剧混杂 H.264 与 HEVC 导致无法无损合并。Windows/Linux 内置组件默认仅含 H.264 编码器，如选「统一 HEVC」遇非 HEVC 片源需切换为统一 H.264 或关闭编码统一。",
            );
            let transcode_now = int_of(&draft, "max_concurrent_transcode", 1).clamp(1, 8);
            ui.label(
                RichText::new(translate(&format!(
                    "同时编码 {transcode_now} 个视频（保存后立即生效）。多核 CPU 可适当调高以加快下载编码统一速度，建议 1~4。"
                )))
                .size(11.0)
                .color(p.text_tertiary),
            );
            if gui_platform != "android" {
                ui.separator();
                section_title(ui, p, "下载显卡加速（GPU 编码）");
                let mut gpu_enabled = saved_encoder != "cpu";
                if ui
                    .checkbox(&mut gpu_enabled, translate("开启下载显卡加速"))
                    .changed()
                {
                    let next = if gpu_enabled {
                        if last_gpu_encoder != "cpu" && !last_gpu_encoder.is_empty() {
                            last_gpu_encoder.clone()
                        } else {
                            "auto".to_string()
                        }
                    } else {
                        "cpu".to_string()
                    };
                    instant_encoder = Some(next);
                }
                caption(
                    ui,
                    p,
                    translate("勾选立即生效。开启后下载编码统一优先使用显卡硬件编码（支持 NVIDIA NVENC、AMD AMF、Apple VideoToolbox 等），不可用或出错时自动回退 CPU；关闭则仅使用 CPU 软件编码。"),
                );
                if saved_encoder != "cpu" {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(translate("下载显卡编码器"))
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                        let choices = settings_gpu_choices(&gui_platform, &saved_encoder);
                        let selected_label = format!(
                            "{}{}",
                            translate(settings_gpu_label(&saved_encoder)),
                            encoder_availability_suffix(&hw_detect_result, &saved_encoder)
                        );
                        egui::ComboBox::from_id_salt("settings-download-gpu-encoder")
                            .selected_text(selected_label)
                            .show_ui(ui, |ui| {
                                for (id, label) in choices {
                                    let option_text = format!(
                                        "{}{}",
                                        translate(label),
                                        encoder_availability_suffix(&hw_detect_result, id)
                                    );
                                    if ui
                                        .selectable_label(saved_encoder == id, option_text)
                                        .clicked()
                                        && saved_encoder != id
                                    {
                                        instant_encoder = Some(id.to_string());
                                    }
                                }
                            });
                        let detect_label = translate(if hw_detecting {
                            "检测中…"
                        } else {
                            "检测显卡编码器"
                        });
                        if chip(ui, p, &detect_label, false).clicked() && !hw_detecting {
                            detect_clicked = true;
                        }
                    });
                }
                caption(
                    ui,
                    p,
                    translate("切换立即生效并同步到下载管理顶部开关。如有多张显卡或驱动异常，可手动指定具体显卡编码器，或直接关闭开关退回 CPU 软编。"),
                );
                if let Some(result) = &hw_detect_result {
                    let available: Vec<String> = jarr(result, "encoders")
                        .iter()
                        .filter(|encoder| {
                            jbool(encoder, "h264", false) || jbool(encoder, "hevc", false)
                        })
                        .map(|encoder| {
                            let mut codecs: Vec<&str> = Vec::new();
                            if jbool(encoder, "h264", false) {
                                codecs.push("H.264");
                            }
                            if jbool(encoder, "hevc", false) {
                                codecs.push("HEVC");
                            }
                            format!(
                                "{}（{}）",
                                translate(&jstr(encoder, "label")),
                                codecs.join(" / ")
                            )
                        })
                        .collect();
                    if available.is_empty() {
                        caption(
                            ui,
                            p,
                            translate("未检测到可用显卡硬件编码器，下载转码将自动使用 CPU 软件编码。"),
                        );
                    } else {
                        caption(
                            ui,
                            p,
                            format!("{}{}", translate("本机可用显卡编码器："), available.join("、")),
                        );
                    }
                }
                if !hw_detect_error.is_empty() {
                    ui.label(
                        RichText::new(translate(&hw_detect_error))
                            .size(11.0)
                            .color(p.danger),
                    );
                }
                let mut fast = saved_fast_conversion;
                if ui
                    .checkbox(&mut fast, translate("播放兼容与 ByteVC2 转换使用显卡加速"))
                    .changed()
                {
                    instant_fast_conversion = Some(fast);
                }
                caption(
                    ui,
                    p,
                    translate("勾选立即生效。开启后在线兼容转码与 ByteVC2 解码后转换优先使用显卡加速，不支持时自动提示并回退 CPU（老电脑建议关闭）。"),
                );
            }
            ui.horizontal_wrapped(|ui| {
                let mut allow = bool_of(&draft, "download_allow_lower_quality", true);
                if ui
                    .checkbox(&mut allow, translate("允许自动降级画质"))
                    .changed()
                {
                    set_bool(&mut draft, "download_allow_lower_quality", allow);
                }
                let mut metadata = bool_of(&draft, "download_metadata", false);
                if ui
                    .checkbox(&mut metadata, translate("写入视频元数据"))
                    .changed()
                {
                    set_bool(&mut draft, "download_metadata", metadata);
                }
                let mut bg = bool_of(&draft, "background_compat_transcode", false);
                if ui
                    .checkbox(&mut bg, translate("缓存时后台预转码"))
                    .changed()
                {
                    set_bool(&mut draft, "background_compat_transcode", bg);
                }
                let mut auto_del = bool_of(&draft, "auto_delete_watched", false);
                if ui
                    .checkbox(&mut auto_del, translate("播完自动删除"))
                    .changed()
                {
                    set_bool(&mut draft, "auto_delete_watched", auto_del);
                }
            });
            ui.horizontal_wrapped(|ui| {
                let mut compat = bool_of(&draft, "compat_mode", true);
                if ui
                    .checkbox(&mut compat, translate("兼容播放模式"))
                    .changed()
                {
                    set_bool(&mut draft, "compat_mode", compat);
                }
                let mut lights = bool_of(&draft, "lights_off_mode", false);
                if ui
                    .checkbox(&mut lights, translate("启用关灯模式"))
                    .changed()
                {
                    set_bool(&mut draft, "lights_off_mode", lights);
                }
                let mut pure = bool_of(&draft, "pure_watch_mode", false);
                if ui.checkbox(&mut pure, translate("纯刷剧模式")).changed() {
                    set_bool(&mut draft, "pure_watch_mode", pure);
                }
                let mut tray = bool_of(&draft, "tray_enabled", false);
                if ui
                    .checkbox(&mut tray, translate("关闭时最小化到托盘"))
                    .changed()
                {
                    set_bool(&mut draft, "tray_enabled", tray);
                }
                let mut next_season = bool_of(&draft, "auto_next_season", true);
                if ui
                    .checkbox(&mut next_season, translate("播完自动检索下一季"))
                    .changed()
                {
                    set_bool(&mut draft, "auto_next_season", next_season);
                }
                let mut cache_next = bool_of(&draft, "cache_next_episode", true);
                if ui
                    .checkbox(&mut cache_next, translate("缓存下一集"))
                    .changed()
                {
                    set_bool(&mut draft, "cache_next_episode", cache_next);
                }
                let mut danmaku_controls = bool_of(&draft, "show_danmaku_controls", true);
                if ui
                    .checkbox(&mut danmaku_controls, translate("显示弹幕控制栏"))
                    .changed()
                {
                    set_bool(&mut draft, "show_danmaku_controls", danmaku_controls);
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(translate("画中画模式"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                let mut pip = str_of(&draft, "picture_in_picture_mode");
                if pip.is_empty() {
                    pip = "custom".into();
                }
                for (id, label) in [("custom", "自定义悬浮窗"), ("native", "系统原生 PiP")]
                {
                    if chip(ui, p, label, pip == id).clicked() {
                        pip = id.into();
                    }
                }
                set_str(&mut draft, "picture_in_picture_mode", &pip);
                ui.label(
                    RichText::new(translate("鼠标穿透键"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                let mut pass = str_of(&draft, "mouse_passthrough_key");
                if ui
                    .add(egui::TextEdit::singleline(&mut pass).desired_width(210.0))
                    .changed()
                {
                    set_str(&mut draft, "mouse_passthrough_key", &pass);
                }
                for preset in [
                    "CommandOrControl+Shift+T",
                    "CommandOrControl+Shift+P",
                    "Alt+Shift+T",
                ] {
                    if chip(
                        ui,
                        p,
                        preset.split('+').last().unwrap_or(preset),
                        pass == preset,
                    )
                    .clicked()
                    {
                        set_str(&mut draft, "mouse_passthrough_key", preset);
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                let mut search_app = bool_of(&draft, "search_app_enabled", false);
                if ui
                    .checkbox(&mut search_app, translate("搜索优先 App 源"))
                    .changed()
                {
                    set_bool(&mut draft, "search_app_enabled", search_app);
                }
                let mut updates = bool_of(&draft, "app_updates_enabled", true);
                if ui
                    .checkbox(&mut updates, translate("自动检测应用更新"))
                    .changed()
                {
                    set_bool(&mut draft, "app_updates_enabled", updates);
                }
                let mut watch_updates = bool_of(&draft, "watch_updates_enabled", true);
                if ui
                    .checkbox(&mut watch_updates, translate("观看记录检查更新"))
                    .changed()
                {
                    set_bool(&mut draft, "watch_updates_enabled", watch_updates);
                }
                let mut sequels = bool_of(&draft, "watch_sequels_enabled", true);
                if ui
                    .checkbox(&mut sequels, translate("观看记录检索续作"))
                    .changed()
                {
                    set_bool(&mut draft, "watch_sequels_enabled", sequels);
                }
                let mut notif = bool_of(&draft, "watch_notifications_enabled", false);
                if ui.checkbox(&mut notif, translate("更新通知")).changed() {
                    set_bool(&mut draft, "watch_notifications_enabled", notif);
                }
            });
            ui.separator();
            section_title(ui, p, "口味偏好与不感兴趣过滤");
            ui.horizontal_wrapped(|ui| {
                let mut prefer = jstr_list(&draft, "taste_prefer_tags").join("，");
                ui.label(
                    RichText::new(translate("偏好标签"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut prefer)
                            .hint_text(translate("甜宠，悬疑"))
                            .desired_width(220.0),
                    )
                    .changed()
                {
                    set_str(&mut draft, "taste_prefer_tags", &prefer);
                }
                let mut block = jstr_list(&draft, "taste_block_tags").join("，");
                ui.label(
                    RichText::new(translate("屏蔽标签"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut block)
                            .hint_text(translate("虐恋，恐怖"))
                            .desired_width(220.0),
                    )
                    .changed()
                {
                    set_str(&mut draft, "taste_block_tags", &block);
                }
            });
            ui.horizontal_wrapped(|ui| {
                let mut disliked = jstr_list(&draft, "disliked_series_ids").join("，");
                ui.label(
                    RichText::new(translate("不感兴趣剧集 ID"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut disliked)
                            .hint_text(translate("19 位 ID，逗号分隔"))
                            .desired_width(360.0),
                    )
                    .changed()
                {
                    set_str(&mut draft, "disliked_series_ids", &disliked);
                }
                caption(ui, p, "在发现、热播与沉浸刷剧中生效；输入后请保存设置。");
            });
        });
        if let Some(n) = transcode_change {
            match self
                .backend
                .save_settings(&json!({"max_concurrent_transcode": n}))
            {
                Ok(saved) => {
                    let normalized = ji64(&saved, "max_concurrent_transcode", n).clamp(1, 8);
                    if let Some(obj) = self.settings_value.as_object_mut() {
                        obj.insert("max_concurrent_transcode".into(), json!(normalized));
                    }
                    if let Some(obj) = self.settings.draft.as_object_mut() {
                        obj.insert("max_concurrent_transcode".into(), json!(normalized));
                    }
                    set_int(&mut draft, "max_concurrent_transcode", normalized);
                    self.settings.error.clear();
                    self.settings.notice = translate(&format!("最大并发编码数已设为 {normalized}"));
                    self.toast(format!("最大并发编码数已设为 {normalized}"));
                }
                Err(err) => {
                    set_int(
                        &mut draft,
                        "max_concurrent_transcode",
                        int_of(&self.settings.draft, "max_concurrent_transcode", 1),
                    );
                    self.settings.notice.clear();
                    self.settings.error = translate(&err);
                    self.toast(translate(&format!("保存失败：{err}")));
                }
            }
        }
        if select_folder {
            let res = self.backend.desktop_action("select_folder", &json!({}));
            if res.get("success") == Some(&Value::Bool(true)) {
                set_str(&mut draft, "root", &jstr(&res, "path"));
                self.settings.notice = translate("已选择下载目录");
            }
        }
        if let Some(next) = instant_encoder {
            let previous = crate::pages::library::normalize_download_encoder(
                self.settings_value
                    .get("download_encoder")
                    .and_then(Value::as_str)
                    .unwrap_or("auto"),
            );
            if next != "cpu" {
                self.settings.last_gpu_encoder = next.clone();
            }
            match self
                .backend
                .save_settings(&json!({"download_encoder": next}))
            {
                Ok(saved) => {
                    let saved_raw = jstr(&saved, "download_encoder");
                    let saved_encoder = if saved_raw.is_empty() {
                        next.clone()
                    } else {
                        crate::pages::library::normalize_download_encoder(&saved_raw)
                    };
                    if saved_encoder != "cpu" {
                        self.settings.last_gpu_encoder = saved_encoder.clone();
                    }
                    set_str(&mut self.settings_value, "download_encoder", &saved_encoder);
                    set_str(&mut self.settings.draft, "download_encoder", &saved_encoder);
                    set_str(&mut draft, "download_encoder", &saved_encoder);
                    self.settings.error.clear();
                    let label = translate(settings_gpu_label(&saved_encoder));
                    let toast_text = if next == "cpu" {
                        translate("已关闭显卡加速：下载编码改用 CPU 软件编码")
                    } else {
                        translate(&format!("已开启显卡加速（{label}）：不支持时自动回退 CPU"))
                    };
                    self.toast(toast_text);
                }
                Err(err) => {
                    set_str(&mut self.settings_value, "download_encoder", &previous);
                    set_str(&mut self.settings.draft, "download_encoder", &previous);
                    set_str(&mut draft, "download_encoder", &previous);
                    let message = if err.is_empty() {
                        translate("编码器设置保存失败")
                    } else {
                        translate(&err)
                    };
                    self.settings.error = message;
                    self.toast(translate("编码器设置保存失败"));
                }
            }
        }
        if let Some(next) = instant_fast_conversion {
            let previous = jbool(&self.settings_value, "fast_conversion", false);
            match self
                .backend
                .save_settings(&json!({"fast_conversion": next}))
            {
                Ok(saved) => {
                    let saved_fast = jbool(&saved, "fast_conversion", next);
                    set_bool(&mut self.settings_value, "fast_conversion", saved_fast);
                    set_bool(&mut self.settings.draft, "fast_conversion", saved_fast);
                    set_bool(&mut draft, "fast_conversion", saved_fast);
                    self.settings.error.clear();
                    self.toast(translate("已保存"));
                }
                Err(err) => {
                    set_bool(&mut self.settings_value, "fast_conversion", previous);
                    set_bool(&mut self.settings.draft, "fast_conversion", previous);
                    set_bool(&mut draft, "fast_conversion", previous);
                    let message = if err.is_empty() {
                        translate("设置保存失败")
                    } else {
                        translate(&format!("保存失败：{err}"))
                    };
                    self.settings.error = message;
                    self.toast(translate(&format!("保存失败：{err}")));
                }
            }
        }
        if detect_clicked && !self.settings.hw_detecting {
            self.settings.hw_detecting = true;
            self.settings.hw_detect_error.clear();
            let result = self
                .backend
                .diagnostics_action("detect_hardware_encoders", &json!({"force": true}));
            self.settings.hw_detecting = false;
            if result.get("success") == Some(&Value::Bool(true)) {
                self.settings.hw_detect_result = Some(result);
            } else {
                let raw = jstr(&result, "error");
                self.settings.hw_detect_error = if raw.trim().is_empty() {
                    translate("硬件编码器检测失败")
                } else {
                    translate(&raw)
                };
            }
        }
        if draft != self.settings.draft {
            self.settings.draft = draft;
            self.settings.dirty = true;
            self.settings.notice.clear();
        }
        self.settings_save_row(ui, p, cmds);
    }

    fn settings_appearance(&mut self, ui: &mut Ui, p: &Palette) {
        section_title(ui, p, "外观与海报");
        caption(
            ui,
            p,
            "主题、海报大小、界面缩放与减少动画立即生效并持久化。",
        );
        let mut theme_change: Option<crate::theme::ThemePreference> = None;
        let mut poster_change: Option<crate::theme::PosterSize> = None;
        let mut reduced_change = self.reduced_motion;
        let mut zoom = self.settings.zoom_draft;
        let mut danmaku_source_change: Option<String> = None;
        inset_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(translate("主题"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                for pref in [
                    crate::theme::ThemePreference::System,
                    crate::theme::ThemePreference::Light,
                    crate::theme::ThemePreference::Dark,
                ] {
                    let selected = self.theme_pref == pref;
                    if chip(ui, p, pref.label(), selected).clicked() && !selected {
                        theme_change = Some(pref);
                    }
                }
                caption(ui, p, format!("当前生效：{}", self.theme_pref.label()));
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(translate("海报大小"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                for tier in crate::theme::PosterSize::ALL {
                    let selected = self.poster_size == tier;
                    if chip(
                        ui,
                        p,
                        &format!("{}（{:.1}×）", tier.label(), tier.scale()),
                        selected,
                    )
                    .clicked()
                        && !selected
                    {
                        poster_change = Some(tier);
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(translate("界面缩放"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                if ui
                    .add_sized(
                        [200.0, 18.0],
                        egui::Slider::new(&mut zoom, 0.75..=1.5)
                            .step_by(0.05)
                            .suffix("×"),
                    )
                    .changed()
                {
                    self.settings.zoom_draft = zoom;
                }
                if chip(ui, p, "重置 100%", (zoom - 1.0).abs() < 0.01).clicked() {
                    self.settings.zoom_draft = 1.0;
                    zoom = 1.0;
                }
                caption(ui, p, "缩放随下帧生效，保存后持久化。");
            });
            ui.horizontal_wrapped(|ui| {
                let _ = ui.checkbox(&mut reduced_change, translate("减少动画（reduced motion）"));
                caption(ui, p, "关闭界面过渡动画，适合低功耗或晕动敏感环境。");
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(translate("弹幕默认来源"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                for (id, label) in [("official", "官方时间轴"), ("comments", "本集评论")] {
                    if chip(ui, p, label, self.settings.danmaku_source == id).clicked()
                        && self.settings.danmaku_source != id
                    {
                        danmaku_source_change = Some(id.into());
                    }
                }
            });
            ui.separator();
            section_title(ui, p, "窗口与桌面");
            let ds = self.backend.desktop_action("state", &json!({}));
            let mut always_on_top = jbool(&ds, "alwaysOnTop", false);
            let mut passthrough = jbool(&ds, "passthrough", false);
            let mut keep_awake = jbool(&ds, "keepAwake", false);
            let mut stealth_mode = jbool(&ds, "stealthMode", false);
            let mut opacity = jf64(&ds, "opacity", 1.0).clamp(0.2, 1.0) as f32;
            let layout = jstr(&ds, "windowLayout");
            ui.horizontal_wrapped(|ui| {
                if ui
                    .checkbox(&mut always_on_top, translate("窗口置顶"))
                    .changed()
                {
                    self.backend
                        .desktop_action("always_on_top", &json!({"enabled": always_on_top}));
                }
                if ui
                    .checkbox(&mut passthrough, translate("鼠标穿透"))
                    .changed()
                {
                    self.backend
                        .desktop_action("set_mouse_passthrough", &json!({"enabled": passthrough}));
                }
                caption(
                    ui,
                    p,
                    if keep_awake {
                        "播放中 · 防休眠已启用"
                    } else {
                        "播放时自动防休眠"
                    },
                );
                let _ = &mut keep_awake;
                if ui
                    .checkbox(&mut stealth_mode, translate("隐身模式"))
                    .changed()
                {
                    self.backend
                        .desktop_action("stealth_mode", &json!({"enabled": stealth_mode}));
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(translate("窗口透明度"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                let resp = ui.add(
                    egui::Slider::new(&mut opacity, 0.2..=1.0)
                        .step_by(0.01)
                        .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
                );
                if resp.changed() {
                    self.backend
                        .desktop_action("opacity", &json!({"value": opacity}));
                }
                let portrait = layout == "portrait";
                if chip(
                    ui,
                    p,
                    if portrait {
                        "恢复横屏窗口"
                    } else {
                        "竖屏贴合窗口"
                    },
                    portrait,
                )
                .clicked()
                {
                    self.backend
                        .desktop_action("window_layout", &json!({"layout": layout}));
                }
                caption(
                    ui,
                    p,
                    "透明度、置顶、穿透与隐身即时应用并持久化；播放时自动启用防休眠。",
                );
            });
            ui.separator();
            section_title(ui, p, "设计 token 预览");
            ui.horizontal_wrapped(|ui| {
                for (name, color) in [
                    ("画布", p.canvas),
                    ("侧边栏", p.sidebar),
                    ("表面", p.surface),
                    ("正文", p.text),
                    ("珊瑚红", p.accent),
                    ("边框", p.border),
                ] {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(72.0, 44.0), egui::Sense::hover());
                    ui.painter()
                        .rect_filled(rect, egui::CornerRadius::same(8), color);
                    ui.painter().rect_stroke(
                        rect,
                        egui::CornerRadius::same(8),
                        egui::Stroke::new(1.0_f32, p.border),
                        egui::StrokeKind::Inside,
                    );
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        translate(name),
                        egui::FontId::proportional(11.0),
                        if name == "正文" || name == "珊瑚红" {
                            p.surface
                        } else {
                            p.text
                        },
                    );
                }
            });
        });
        if let Some(pref) = theme_change {
            self.theme_pref = pref;
            self.backend
                .kv_set(crate::backend::THEME_KEY, Some(pref.as_str()));
            self.settings.theme_draft = pref.as_str().to_string();
            self.settings.appearance_notice = translate(&format!("主题已切换为 {}", pref.label()));
        }
        if let Some(tier) = poster_change {
            self.poster_size = tier;
            self.backend
                .kv_set(crate::backend::POSTER_SIZE_KEY, Some(tier.as_str()));
            self.settings.poster_draft = tier.as_str().to_string();
            self.settings.appearance_notice =
                translate(&format!("海报大小已切换为 {}", tier.label()));
        }
        if reduced_change != self.reduced_motion {
            self.reduced_motion = reduced_change;
            self.backend.kv_set(
                crate::backend::REDUCED_MOTION_KEY,
                if reduced_change { Some("1") } else { None },
            );
            self.settings.reduced_motion_draft = reduced_change;
            self.settings.appearance_notice = translate(if reduced_change {
                "已开启减少动画"
            } else {
                "已关闭减少动画"
            });
        }
        if (zoom - self.zoom).abs() > 0.001 {
            self.zoom = zoom;
            self.backend.kv_set(UI_ZOOM_KEY, Some(&format!("{zoom}")));
            self.settings.draft["ui_zoom"] = json!(zoom);
            self.settings.dirty = true;
            self.settings.appearance_notice = translate(&format!("界面缩放已调整为 {zoom:.2}×"));
        }
        if let Some(src) = danmaku_source_change {
            self.settings.danmaku_source = src.clone();
            self.backend
                .kv_set(crate::backend::DANMAKU_SOURCE_KEY, Some(&src));
            self.settings.appearance_notice = translate("弹幕默认来源已更新");
        }
        if !self.settings.appearance_notice.is_empty() {
            ui.label(
                RichText::new(&self.settings.appearance_notice)
                    .size(12.0)
                    .color(p.success),
            );
        }
    }

    fn settings_language(&mut self, ui: &mut Ui, p: &Palette) {
        section_title(ui, p, "语言");
        caption(
            ui,
            p,
            "简体中文 / 繁體中文（台灣）/ English；选择后立即持久化。",
        );
        let mut change: Option<String> = None;
        inset_frame(p).show(ui, |ui| {
            for (id, label, desc) in [
                (
                    "system",
                    "跟随系统",
                    "按系统区域自动选择简体中文、繁體中文或 English",
                ),
                ("zh-CN", "简体中文", "默认界面语言"),
                (
                    "zh-TW",
                    "繁體中文（台灣）",
                    "繁體中文語系與 macOS 多語系名稱",
                ),
                (
                    "en",
                    "English",
                    "English interface labels and release metadata",
                ),
            ] {
                let selected = self.language == id;
                if chip(ui, p, label, selected).clicked() && !selected {
                    change = Some(id.into());
                }
                caption(ui, p, desc);
            }
            let env: std::collections::HashMap<String, String> = std::env::vars().collect();
            let locale = hg_core::i18n::system_locale(&env, "", crate::util::platform());
            let resolved = hg_core::i18n::resolve_language(&self.language, &locale);
            muted(
                ui,
                p,
                format!("当前解析语言：{resolved} · 系统区域：{locale}"),
            );
            if resolved == "en" {
                ui.label(
                    RichText::new("Language preference applied.")
                        .size(12.0)
                        .color(p.text_secondary),
                );
            } else if resolved == "zh-TW" {
                ui.label(
                    RichText::new(translate("語言偏好已立即套用。"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
            }
            if !self.settings.language_notice.is_empty() {
                ui.label(
                    RichText::new(&self.settings.language_notice)
                        .size(12.0)
                        .color(p.success),
                );
            }
        });
        if let Some(lang) = change {
            self.language = lang.clone();
            self.settings.language_draft = lang.clone();
            crate::pages::set_language(&lang);
            self.backend.kv_set(crate::app::LANGUAGE_KEY, Some(&lang));
            self.settings.language_notice = translate(&match lang.as_str() {
                "en" => "Language set to English (preference saved immediately).".to_string(),
                "zh-TW" => "已切換為繁體中文（台灣），偏好立即儲存。".to_string(),
                "system" => "已切换为跟随系统语言，偏好立即保存。".to_string(),
                _ => "已切换为简体中文，偏好立即保存。".to_string(),
            });
            self.toast(self.settings.language_notice.clone());
        }
    }

    fn settings_shortcuts(&mut self, ui: &mut Ui, ctx: &Context, p: &Palette) {
        section_title(ui, p, "快捷键");
        caption(
            ui,
            p,
            "按键捕获、冲突提示、恢复默认与调速步长；修改后写入 hongguo:shortcuts。",
        );
        if let Some(action_id) = self.settings.shortcut_capture.clone() {
            if let Some(key) = capture_key_name(ctx) {
                if key == "__cancel__" {
                    self.settings.shortcut_notice = translate("已取消按键捕获");
                    self.settings.shortcut_capture = None;
                } else {
                    let mut next = self.settings.shortcuts.clone();
                    next.insert(action_id.clone(), key.clone());
                    match hg_core::shortcuts::validate_shortcuts(&next, None) {
                        Ok(()) => {
                            self.settings.shortcuts = next;
                            self.settings.shortcut_capture = None;
                            self.settings.shortcut_error.clear();
                            self.settings.shortcut_notice =
                                translate(&format!("快捷键已更新为 {key}"));
                            if let Ok(raw) = serde_json::to_string(&self.settings.shortcuts) {
                                self.backend.kv_set(crate::app::SHORTCUTS_KEY, Some(&raw));
                            }
                        }
                        Err(err) => {
                            self.settings.shortcut_error = translate(&err);
                            self.settings.shortcut_capture = None;
                        }
                    }
                }
            }
        }
        let mut capture: Option<String> = None;
        let mut reset = false;
        let mut speed_change: Option<f64> = None;
        inset_frame(p).show(ui, |ui| {
            for action in hg_core::shortcuts::SHORTCUT_ACTIONS {
                let current = self.settings.shortcuts.get(action.id).cloned().unwrap_or_else(|| action.key.to_string());
                let capturing = self.settings.shortcut_capture.as_deref() == Some(action.id);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(translate(action.label)).size(12.5).strong());
                    badge(ui, p, &hg_core::shortcuts::format_shortcut(&current, None), if capturing { p.accent_text } else { p.text_secondary }, if capturing { p.accent_soft } else { p.inset });
                    if capturing {
                        caption(ui, p, "请按下新按键（Esc 取消）…");
                    } else if chip(ui, p, "捕获按键", false).clicked() {
                        capture = Some(action.id.to_string());
                    }
                    caption(ui, p, if action.repeat { "支持长按重复" } else { "单次触发" });
                    if chip(ui, p, "恢复此项", current == action.key).clicked() && current != action.key {
                        speed_change = None;
                        self.settings.shortcuts.insert(action.id.to_string(), action.key.to_string());
                        if let Ok(raw) = serde_json::to_string(&self.settings.shortcuts) {
                            self.backend.kv_set(crate::app::SHORTCUTS_KEY, Some(&raw));
                        }
                    }
                });
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(translate("调速度步长")).size(12.0).color(p.text_secondary));
                for step in hg_core::shortcuts::SHORTCUT_SPEED_STEPS {
                    if chip(ui, p, &format!("{step:.2}×"), (self.settings.speed_step - step).abs() < 0.001).clicked() {
                        speed_change = Some(step);
                    }
                }
                if chip(ui, p, "恢复全部默认", false).clicked() { reset = true; }
            });
            if !self.settings.shortcut_error.is_empty() {
                ui.label(
                    RichText::new(translate(&format!(
                        "快捷键冲突：{}",
                        self.settings.shortcut_error
                    )))
                    .size(12.0)
                    .color(p.danger),
                );
            }
            if !self.settings.shortcut_notice.is_empty() {
                ui.label(RichText::new(&self.settings.shortcut_notice).size(12.0).color(p.success));
            }
            caption(ui, p, "默认按键：空格播放/暂停（长按 2×），←/→ 快退/快进，↑/↓ 上下集，A 连播，S/D 调速，F 全屏。");
        });
        if let Some(id) = capture {
            self.settings.shortcut_capture = Some(id);
            self.settings.shortcut_error.clear();
            self.settings.shortcut_notice.clear();
        }
        if let Some(step) = speed_change {
            self.settings.speed_step = hg_core::shortcuts::normalize_speed_step(Some(step));
            self.settings
                .shortcuts
                .insert("speedStep".into(), format!("{}", self.settings.speed_step));
            self.settings.shortcut_notice = translate(&format!(
                "调速步长已设为 {}×",
                self.settings.speed_step_value()
            ));
            self.settings.shortcut_error.clear();
            if let Ok(raw) = serde_json::to_string(&self.settings.shortcuts) {
                self.backend.kv_set(crate::app::SHORTCUTS_KEY, Some(&raw));
            }
        }
        if reset {
            self.settings.shortcuts = hg_core::shortcuts::default_shortcuts();
            self.settings.speed_step = 0.25;
            self.settings.shortcut_capture = None;
            self.settings.shortcut_error.clear();
            self.settings.shortcut_notice = translate("已恢复默认快捷键");
            if let Ok(raw) = serde_json::to_string(&self.settings.shortcuts) {
                self.backend.kv_set(crate::app::SHORTCUTS_KEY, Some(&raw));
            }
        }
    }

    fn settings_sidebar(&mut self, ui: &mut Ui, p: &Palette, cmds: &mut Vec<Cmd>) {
        section_title(ui, p, "侧边栏模块与纯刷剧模式");
        caption(
            ui,
            p,
            "控制侧边栏模块显示；纯刷剧模式额外隐藏热播推荐、沉浸刷剧与红果账号。",
        );
        let mut hidden = self.hidden_sidebar.clone();
        let mut pure = self.settings.pure_watch;
        let mut changed = false;
        inset_frame(p).show(ui, |ui| {
            for (id, label, group) in SIDEBAR_ITEMS {
                let visible = !hidden.iter().any(|h| h == id);
                let mut checked = visible;
                ui.horizontal_wrapped(|ui| {
                    if ui.checkbox(&mut checked, "").changed() {
                        if checked {
                            hidden.retain(|h| h != id);
                        } else {
                            hidden.push(id.to_string());
                        }
                        changed = true;
                    }
                    ui.label(RichText::new(translate(label)).size(12.5));
                    caption(
                        ui,
                        p,
                        if group == "tools" {
                            "工具"
                        } else {
                            "主页面"
                        },
                    );
                    if pure && matches!(id, "feed" | "immersive" | "account") {
                        badge(ui, p, "纯刷剧隐藏", p.accent_text, p.accent_soft);
                    }
                });
            }
            ui.separator();
            if ui
                .checkbox(&mut pure, translate("开启纯刷剧模式（隐藏推荐/沉浸/账号）"))
                .changed()
            {
                changed = true;
            }
            ui.horizontal(|ui| {
                if chip(ui, p, "恢复全部显示", hidden.is_empty()).clicked() {
                    hidden.clear();
                    changed = true;
                }
                if chip(ui, p, "查看侧边栏设置缓存键", false).clicked() {
                    self.settings.sidebar_notice = translate(&format!(
                        "已隐藏 {} 个模块 · 存储键 {}",
                        hidden.len(),
                        crate::app::SIDEBAR_HIDDEN_KEY
                    ));
                }
            });
            if !self.settings.sidebar_notice.is_empty() {
                caption(ui, p, &self.settings.sidebar_notice);
            }
        });
        if changed {
            self.hidden_sidebar = hidden.clone();
            self.settings.hidden_sidebar = hidden.clone();
            self.backend.kv_set(
                crate::app::SIDEBAR_HIDDEN_KEY,
                crate::app::hidden_sidebar_json(&hidden).as_deref(),
            );
            self.settings.sidebar_notice =
                translate(&format!("已更新侧边栏模块显示（隐藏 {} 项）", hidden.len()));
            if pure != self.pure_watch_mode {
                match self
                    .backend
                    .save_settings(&json!({"pure_watch_mode": pure}))
                {
                    Ok(saved) => {
                        self.pure_watch_mode = pure;
                        self.settings.pure_watch = pure;
                        cmds.push(Cmd::SettingsChanged(saved));
                        self.settings.sidebar_notice = translate(if pure {
                            "已开启纯刷剧模式"
                        } else {
                            "已关闭纯刷剧模式"
                        });
                    }
                    Err(err) => self.settings.error = translate(&err),
                }
            }
        }
        let sidebar_hint = if self.pure_watch_mode {
            "当前已开启“纯刷剧模式”，热播推荐、沉浸刷剧与红果账号入口已隐藏；关闭上方“纯刷剧模式”即可恢复显示。"
        } else {
            "自由开启或关闭侧边栏功能入口，立即生效并记住；“软件设置”始终保留。"
        };
        caption(ui, p, translate(sidebar_hint));
    }

    fn settings_boss_key(&mut self, ui: &mut Ui, ctx: &Context, p: &Palette) {
        section_title(ui, p, "老板键");
        caption(
            ui,
            p,
            "老板键可在需要时快速隐藏/恢复应用窗口；保存后向系统注册全局快捷键。",
        );
        if self.settings.boss_capture {
            if let Some(acc) = capture_boss_accelerator(ctx) {
                if acc == "__cancel__" {
                    self.settings.boss_capture = false;
                    self.settings.boss_notice = translate("已取消老板键按键捕获");
                } else {
                    self.settings.boss_accelerator = acc.clone();
                    self.settings.boss_capture = false;
                    self.settings.boss_notice = translate(&format!("已捕获组合键：{acc}"));
                }
            }
        }
        let mut capture_click = false;
        let mut save = false;
        let mut enabled = self.settings.boss_enabled;
        let mut acc = self.settings.boss_accelerator.clone();
        inset_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.checkbox(&mut enabled, translate("启用老板键")).changed() {}
                let mut acc_text = acc.clone();
                if ui
                    .add(egui::TextEdit::singleline(&mut acc_text).desired_width(230.0))
                    .changed()
                {
                    acc = acc_text;
                }
                if self.settings.boss_capture {
                    badge(
                        ui,
                        p,
                        "请按下组合键（Esc 取消）…",
                        p.accent_text,
                        p.accent_soft,
                    );
                } else if chip(ui, p, "捕获组合键", false).clicked() {
                    capture_click = true;
                }
                if primary_button(ui, p, "保存老板键").clicked() {
                    save = true;
                }
            });
            ui.horizontal_wrapped(|ui| {
                caption(ui, p, "预设：");
                for preset in [
                    "CommandOrControl+Shift+H",
                    "CommandOrControl+Shift+P",
                    "Alt+Shift+H",
                ] {
                    if chip(ui, p, preset, acc == preset).clicked() {
                        acc = preset.to_string();
                    }
                }
            });
            let status = self.settings.boss_status.clone();
            if jbool(&status, "success", false) {
                caption(
                    ui,
                    p,
                    format!(
                        "后端状态：{} · 已注册 {} · {}",
                        if jbool(&status, "enabled", false) {
                            "启用"
                        } else {
                            "停用"
                        },
                        if jbool(&status, "registered", false) {
                            "是"
                        } else {
                            "否"
                        },
                        jstr(&status, "accelerator")
                    ),
                );
            }
            if !self.settings.boss_notice.is_empty() {
                ui.label(
                    RichText::new(&self.settings.boss_notice)
                        .size(12.0)
                        .color(p.success),
                );
            }
            if !self.settings.boss_error.is_empty() {
                ui.label(
                    RichText::new(&self.settings.boss_error)
                        .size(12.0)
                        .color(p.danger),
                );
            }
            caption(
                ui,
                p,
                "提示：老板键与鼠标穿透键不可相同；由 hg-core::boss_key::normalize_boss_key 校验。",
            );
        });
        self.settings.boss_enabled = enabled;
        self.settings.boss_accelerator = acc.clone();
        if capture_click {
            self.settings.boss_capture = true;
            self.settings.boss_error.clear();
            self.settings.boss_notice.clear();
        }
        if save {
            let res = self.backend.desktop_action(
                "boss_key_set",
                &json!({"enabled": enabled, "accelerator": acc}),
            );
            if res.get("success") == Some(&Value::Bool(true)) {
                self.settings.boss_status = res.clone();
                self.settings.boss_enabled = jbool(&res, "enabled", enabled);
                self.settings.boss_accelerator = jstr(&res, "accelerator");
                self.settings.boss_notice = translate("老板键设置已保存");
                self.settings.boss_error.clear();
                self.toast("老板键设置已保存");
            } else {
                self.settings.boss_error = translate(
                    res.get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("老板键保存失败"),
                );
                self.settings.boss_notice.clear();
            }
        }
    }

    fn settings_stealth(&mut self, ui: &mut Ui, p: &Palette) {
        section_title(ui, p, "隐身唤醒区（小窗鼠标唤醒区域）");
        caption(
            ui,
            p,
            "用百分比 0-100 描述窗口内可唤醒小窗的区域；宽高至少 5%。",
        );
        let mut x = self.settings.stealth_x.clone();
        let mut y = self.settings.stealth_y.clone();
        let mut w = self.settings.stealth_w.clone();
        let mut h = self.settings.stealth_h.clone();
        let mut save = false;
        let mut reset = false;
        inset_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("X%").size(12.0));
                ui.add(egui::TextEdit::singleline(&mut x).desired_width(56.0));
                ui.label(RichText::new("Y%").size(12.0));
                ui.add(egui::TextEdit::singleline(&mut y).desired_width(56.0));
                ui.label(RichText::new(translate("宽%")).size(12.0));
                ui.add(egui::TextEdit::singleline(&mut w).desired_width(56.0));
                ui.label(RichText::new(translate("高%")).size(12.0));
                ui.add(egui::TextEdit::singleline(&mut h).desired_width(56.0));
                if primary_button(ui, p, "保存唤醒区").clicked() {
                    save = true;
                }
                if chip(ui, p, "重置全窗口", false).clicked() {
                    reset = true;
                }
            });
            let fields =
                json!({"x": x.clone(), "y": y.clone(), "width": w.clone(), "height": h.clone()});
            let region = wake_region_from_fields(&fields);
            let valid = region
                .as_ref()
                .map(|r| hg_core::stealth::validate_stealth_wake_region_value(r).is_ok())
                .unwrap_or(false);
            // Preview box with region overlay.
            let (rect, _) = ui.allocate_exact_size(egui::vec2(420.0, 180.0), egui::Sense::hover());
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::same(8), p.inset);
            ui.painter().rect_stroke(
                rect,
                egui::CornerRadius::same(8),
                egui::Stroke::new(1.0_f32, p.border),
                egui::StrokeKind::Inside,
            );
            if let Some(r) = region.as_ref() {
                let rx = r.get("x").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                let ry = r.get("y").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                let rw = r.get("width").and_then(Value::as_f64).unwrap_or(1.0) as f32;
                let rh = r.get("height").and_then(Value::as_f64).unwrap_or(1.0) as f32;
                let overlay = egui::Rect::from_min_size(
                    rect.min + egui::vec2(rect.width() * rx, rect.height() * ry),
                    egui::vec2(rect.width() * rw, rect.height() * rh),
                );
                ui.painter()
                    .rect_filled(overlay, egui::CornerRadius::same(4), p.accent_soft);
                ui.painter().rect_stroke(
                    overlay,
                    egui::CornerRadius::same(4),
                    egui::Stroke::new(1.5_f32, p.accent),
                    egui::StrokeKind::Inside,
                );
                ui.painter().text(
                    overlay.center(),
                    egui::Align2::CENTER_CENTER,
                    translate("唤醒区域"),
                    egui::FontId::proportional(12.0),
                    p.accent_text,
                );
            }
            if valid {
                ui.label(
                    RichText::new(translate("区域校验通过"))
                        .size(12.0)
                        .color(p.success),
                );
            } else if !self.settings.stealth_error.is_empty() {
                ui.label(
                    RichText::new(&self.settings.stealth_error)
                        .size(12.0)
                        .color(p.danger),
                );
            } else {
                ui.label(
                    RichText::new(translate(
                        "区域无效：需在窗口内且宽高至少 5%（x/y+宽/高不超过 100）",
                    ))
                    .size(12.0)
                    .color(p.warning),
                );
            }
            if !self.settings.stealth_notice.is_empty() {
                caption(ui, p, &self.settings.stealth_notice);
            }
        });
        if save {
            let fields =
                json!({"x": x.clone(), "y": y.clone(), "width": w.clone(), "height": h.clone()});
            match wake_region_from_fields(&fields).and_then(|r| {
                hg_core::stealth::validate_stealth_wake_region_value(&r)
                    .ok()
                    .map(|_| r)
            }) {
                Some(region) => {
                    self.settings.stealth_x = x.clone();
                    self.settings.stealth_y = y.clone();
                    self.settings.stealth_w = w.clone();
                    self.settings.stealth_h = h.clone();
                    self.settings.stealth_error.clear();
                    match self
                        .backend
                        .save_settings(&json!({"stealth_wake_region": region}))
                    {
                        Ok(saved) => {
                            self.settings_value = saved.clone();
                            self.settings.draft = saved;
                            self.settings.stealth_notice = translate("隐身唤醒区已保存");
                            self.toast("隐身唤醒区已保存");
                        }
                        Err(err) => {
                            self.settings.stealth_error = translate(&err);
                            self.toast(translate(&format!("保存失败：{err}")));
                        }
                    }
                }
                None => {
                    self.settings.stealth_error =
                        translate("小窗唤醒区域无效：区域须在窗口内，宽高至少为 5%");
                }
            }
        }
        if reset {
            self.settings.stealth_x = "0".into();
            self.settings.stealth_y = "0".into();
            self.settings.stealth_w = "100".into();
            self.settings.stealth_h = "100".into();
            self.settings.stealth_error.clear();
            self.settings.stealth_notice = translate("已重置为全窗口（点击保存生效）");
        }
        self.settings.stealth_x = x;
        self.settings.stealth_y = y;
        self.settings.stealth_w = w;
        self.settings.stealth_h = h;
    }

    fn settings_proxy(&mut self, ui: &mut Ui, ctx: &Context, p: &Palette, cmds: &mut Vec<Cmd>) {
        section_title(ui, p, "网络代理");
        caption(
            ui,
            p,
            "接口与下载可使用系统代理 / 手动 HTTP(S) 代理 / 强制直连；密码不回显。",
        );
        let status = self.settings.proxy_status.clone();
        inset_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                badge(
                    ui,
                    p,
                    if jbool(&status, "enabled", false) {
                        "代理已开启"
                    } else {
                        "未启用"
                    },
                    if jbool(&status, "enabled", false) {
                        p.success
                    } else {
                        p.text_secondary
                    },
                    if jbool(&status, "enabled", false) {
                        p.success_bg
                    } else {
                        p.inset
                    },
                );
                ui.label(RichText::new(translate(&jstr(&status, "text"))).strong());
                caption(
                    ui,
                    p,
                    format!(
                        "模式 {} · 解析地址 {}",
                        jstr(&status, "mode"),
                        jstr(&status, "url")
                    ),
                );
                if primary_button(ui, p, "打开代理设置").clicked() {
                    self.settings.proxy_open = true;
                    self.settings.draft_proxy = self.settings_value.clone();
                    self.settings.proxy_test = json!({});
                    self.settings.proxy_notice.clear();
                    self.settings.proxy_testing = false;
                }
                if chip(ui, p, "刷新状态", false).clicked() {
                    self.settings.proxy_status = self.backend.proxy_action("status", &json!({}));
                }
            });
            if !self.settings.proxy_notice.is_empty() {
                caption(ui, p, &self.settings.proxy_notice);
            }
        });
        if self.settings.proxy_open {
            let mut open = true;
            let mut draft = self.settings.draft_proxy.clone();
            let mut test_now = false;
            let mut save_now = false;
            egui::Window::new(translate("代理设置"))
                .id(egui::Id::new("settings-proxy-modal"))
                .collapsible(false)
                .resizable(true)
                .default_width(580.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    let mut enabled = bool_of(&draft, "proxy_enabled", false);
                    let mut mode = str_of(&draft, "proxy_mode");
                    if mode.is_empty() {
                        mode = "system".into();
                    }
                    ui.checkbox(&mut enabled, translate("启用代理"));
                    set_bool(&mut draft, "proxy_enabled", enabled);
                    ui.horizontal_wrapped(|ui| {
                        for (id, label) in [
                            ("system", "跟随系统"),
                            ("custom", "手动指定"),
                            ("direct", "强制直连"),
                        ] {
                            if chip(ui, p, label, mode == id).clicked() {
                                mode = id.into();
                            }
                        }
                    });
                    set_str(&mut draft, "proxy_mode", &mode);
                    muted(
                        ui,
                        p,
                        match mode.as_str() {
                            "custom" => "填写 HTTP/HTTPS 代理地址与端口，忽略 NO_PROXY 绕过规则。",
                            "direct" => "忽略一切代理，直接连接。",
                            _ => "接口与下载读取启动环境代理；浏览器使用系统代理。",
                        },
                    );
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(translate("主机")).size(12.0));
                        let mut host = str_of(&draft, "proxy_host");
                        if ui
                            .add(egui::TextEdit::singleline(&mut host).desired_width(180.0))
                            .changed()
                        {
                            set_str(&mut draft, "proxy_host", &host);
                        }
                        ui.label(RichText::new(translate("端口")).size(12.0));
                        let mut port = int_of(&draft, "proxy_port", 7890);
                        if ui
                            .add(egui::DragValue::new(&mut port).range(1..=65535))
                            .changed()
                        {
                            set_int(&mut draft, "proxy_port", port);
                        }
                        for (label, pnum) in [
                            ("Clash", 7890),
                            ("V2rayN", 10809),
                            ("SS", 1080),
                            ("Burp", 8080),
                        ] {
                            if chip(ui, p, &format!("{label} {pnum}"), port == pnum).clicked() {
                                set_int(&mut draft, "proxy_port", pnum);
                            }
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(translate("用户名")).size(12.0));
                        let mut user = str_of(&draft, "proxy_username");
                        if ui
                            .add(egui::TextEdit::singleline(&mut user).desired_width(160.0))
                            .changed()
                        {
                            set_str(&mut draft, "proxy_username", &user);
                        }
                        ui.label(RichText::new(translate("密码")).size(12.0));
                        let mut password = str_of(&draft, "proxy_password");
                        let password_set =
                            bool_of(&draft, "proxy_password_set", false) && password.is_empty();
                        let hint = translate(if password_set {
                            "已保存（留空保持不变）"
                        } else {
                            "代理密码"
                        });
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut password)
                                    .password(true)
                                    .hint_text(hint)
                                    .desired_width(160.0),
                            )
                            .changed()
                        {
                            set_str(&mut draft, "proxy_password", &password);
                        }
                    });
                    if !self.settings.proxy_test.is_null()
                        && !self
                            .settings
                            .proxy_test
                            .as_object()
                            .map(|o| o.is_empty())
                            .unwrap_or(true)
                    {
                        let test = self.settings.proxy_test.clone();
                        if test.get("success") == Some(&Value::Bool(true)) {
                            ui.label(
                                RichText::new(translate(&format!(
                                    "测试通过：via {} · {}ms · {}",
                                    jstr(&test, "via"),
                                    ji64(&test, "elapsedMs", 0),
                                    jstr(&test, "message")
                                )))
                                .size(12.0)
                                .color(p.success),
                            );
                        } else if !jstr(&test, "error").is_empty() {
                            ui.label(
                                RichText::new(translate(&format!(
                                    "测试失败：{}",
                                    jstr(&test, "error")
                                )))
                                .size(12.0)
                                .color(p.danger),
                            );
                        }
                    }
                    if !self.settings.proxy_notice.is_empty() {
                        caption(ui, p, &self.settings.proxy_notice);
                    }
                    ui.horizontal_wrapped(|ui| {
                        if primary_button(ui, p, "保存代理").clicked() {
                            save_now = true;
                        }
                        if chip(ui, p, "测试代理", false).clicked() {
                            test_now = true;
                        }
                        if chip(ui, p, "取消", false).clicked() {
                            open = false;
                        }
                    });
                    caption(
                        ui,
                        p,
                        "保存时由 hg-core ProxyConfig 校验；密码不会写入草稿回显。",
                    );
                });
            self.settings.draft_proxy = draft.clone();
            if test_now {
                let res = self
                    .backend
                    .proxy_action("test", &json!({"draft": draft.clone()}));
                self.settings.proxy_test = res;
                self.settings.proxy_testing = false;
                self.settings.proxy_notice = translate(
                    if self.settings.proxy_test.get("success") == Some(&Value::Bool(true)) {
                        "代理测试通过"
                    } else {
                        "代理测试未通过"
                    },
                );
            }
            if save_now {
                let res = self
                    .backend
                    .proxy_action("save", &json!({"draft": draft.clone()}));
                if res.get("success") == Some(&Value::Bool(true)) {
                    let saved = res
                        .get("settings")
                        .cloned()
                        .unwrap_or_else(|| draft.clone());
                    // settings_for_renderer is masked; refresh the full settings snapshot from backend.
                    let full = self.backend.settings();
                    self.settings_value = full.clone();
                    self.settings.draft = full.clone();
                    self.settings.proxy_status = self.backend.proxy_action("status", &json!({}));
                    self.settings.proxy_open = false;
                    self.settings.proxy_notice = translate("代理设置已保存并校验通过");
                    self.toast("代理设置已保存");
                    cmds.push(Cmd::SettingsChanged(full));
                    let _ = saved;
                } else {
                    self.settings.proxy_test = res.clone();
                    self.settings.proxy_notice = translate(&format!(
                        "保存失败：{}",
                        res.get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("未知错误")
                    ));
                }
            }
            if !open {
                self.settings.proxy_open = false;
            }
        }
    }

    fn settings_diagnostics(&mut self, ui: &mut Ui, ctx: &Context, p: &Palette) {
        section_title(ui, p, "播放诊断");
        caption(ui, p, "一键本地播放诊断、回环代理修复、防火墙直达、下载校验重连、HEVC 缓存、流代理统计与 SQLite/待同步状态。");
        let mut act: Option<(&'static str, Value)> = None;
        let report = self
            .settings
            .last_report
            .clone()
            .unwrap_or_else(|| self.settings.diagnostics.clone());
        inset_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                status_badge(
                    ui,
                    p,
                    match jstr(&report, "overall").as_str() {
                        "ok" | "pass" => "ok",
                        "warning" | "warn" => "warning",
                        "error" | "fail" => "failed",
                        _ => "",
                    },
                );
                ui.label(RichText::new(translate(&jstr(&report, "summary"))).strong());
                caption(
                    ui,
                    p,
                    format!(
                        "检查时间：{}",
                        format_date_ms(ji64(&report, "checkedAt", 0), true)
                    ),
                );
            });
            ui.horizontal_wrapped(|ui| {
                if primary_button(ui, p, "一键诊断").clicked() {
                    act = Some(("diagnose", json!({})));
                }
                if chip(ui, p, "修复回环代理", false).clicked() {
                    act = Some(("fix_proxy", json!({})));
                }
                if chip(ui, p, "打开防火墙设置", false).clicked() {
                    act = Some(("firewall", json!({})));
                }
                if chip(ui, p, "重链下载文件", false).clicked() {
                    act = Some(("relink", json!({})));
                }
                if chip(ui, p, "轮换设备指纹", false).clicked() {
                    act = Some(("rotate_fingerprint", json!({})));
                }
                if chip(ui, p, "刷新状态", false).clicked() {
                    act = Some(("refresh_status", json!({})));
                }
            });
            for check in jarr(&report, "checks") {
                ui.horizontal_wrapped(|ui| {
                    let st = jstr(&check, "status");
                    status_badge(
                        ui,
                        p,
                        if st == "pass" {
                            "ok"
                        } else if st == "fail" {
                            "failed"
                        } else if st == "warn" {
                            "warning"
                        } else {
                            ""
                        },
                    );
                    ui.label(RichText::new(jstr(&check, "name")).strong());
                    muted(ui, p, jstr(&check, "detail"));
                });
            }
            if !self.settings.diag_notice.is_empty() {
                ui.label(
                    RichText::new(&self.settings.diag_notice)
                        .size(12.0)
                        .color(p.success),
                );
            }
            if !self.settings.diag_error.is_empty() {
                ui.label(
                    RichText::new(&self.settings.diag_error)
                        .size(12.0)
                        .color(p.danger),
                );
            }
        });
        ui.add_space(6.0);
        inset_frame(p).show(ui, |ui| {
            section_title(ui, p, "HEVC 软解缓存与软件后端");
            ui.horizontal_wrapped(|ui| {
                caption(
                    ui,
                    p,
                    format!(
                        "缓存 {} 项 · {}",
                        ji64(&self.settings.hevc_cache, "count", 0),
                        format_bytes(
                            self.settings
                                .hevc_cache
                                .get("bytes")
                                .and_then(Value::as_f64)
                                .unwrap_or(0.0)
                        )
                    ),
                );
                if chip(ui, p, "重置 HEVC 缓存", false).clicked() {
                    act = Some(("reset_hevc", json!({})));
                }
                for (id, label) in [
                    ("auto", "自动"),
                    ("wasm", "WASM 软解"),
                    ("native", "原生硬解"),
                ] {
                    if chip(ui, p, label, self.settings.backend_mode == id).clicked()
                        && self.settings.backend_mode != id
                    {
                        act = Some(("backend_set", json!({"backend": id})));
                    }
                }
            });
            let stats = self.settings.stream_stats.clone();
            caption(
                ui,
                p,
                format!(
                    "流代理统计：活动 {} · 已发送 {} · Range 请求 {} · 缓存 {} 项/{}",
                    ji64(&stats, "activeStreams", 0),
                    format_bytes(
                        stats
                            .get("bytesSent")
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0)
                    ),
                    ji64(&stats, "rangeRequests", 0),
                    ji64(&stats, "cacheEntries", 0),
                    format_bytes(
                        stats
                            .get("cacheBytes")
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0)
                    )
                ),
            );
            let sqlite = self.settings.sqlite_status.clone();
            caption(
                ui,
                p,
                format!(
                    "SQLite：{} · 健康 {} · 路径 {} · 待同步 {}",
                    if jbool(&sqlite, "enabled", false) {
                        "启用"
                    } else {
                        "停用"
                    },
                    if jbool(&sqlite, "healthy", false) {
                        "是"
                    } else {
                        "否"
                    },
                    jstr(&sqlite, "path"),
                    ji64(&sqlite, "pendingCount", 0)
                ),
            );
            ui.horizontal_wrapped(|ui| {
                caption(
                    ui,
                    p,
                    format!("待同步队列 {} 条", self.settings.pending_list.len()),
                );
                if chip(ui, p, "立即刷新待同步", false).clicked() {
                    act = Some(("pending_flush", json!({})));
                }
            });
            for item in self.settings.pending_list.iter().take(4) {
                caption(
                    ui,
                    p,
                    format!(
                        "· {} {} · 尝试 {} 次",
                        jstr(item, "kind"),
                        jstr(item, "target_id"),
                        ji64(item, "attempts", 0)
                    ),
                );
            }
        });
        if let Some((op, args)) = act {
            match op {
                "refresh_status" => {
                    self.settings.load_diagnostics(&mut *self.backend);
                    self.settings.diag_notice = translate("诊断状态已刷新");
                }
                "diagnose" => {
                    let res = self.backend.diagnostics_action("diagnose", &args);
                    if res.get("success") == Some(&Value::Bool(true)) {
                        let report = res.get("report").cloned().unwrap_or(json!({}));
                        self.settings.last_report = Some(report.clone());
                        self.settings.diagnostics = report;
                        self.settings.diag_error.clear();
                        self.settings.diag_notice = translate("一键诊断完成");
                    } else {
                        let err = translate(
                            res.get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("诊断失败"),
                        );
                        self.settings.diag_error = err.clone();
                        self.settings.diag_notice.clear();
                        self.toast(translate(&format!("诊断未完成：{err}")));
                    }
                }
                "pending_flush" => {
                    let res = self.backend.diagnostics_action("pending_flush", &args);
                    self.settings.diag_notice = translate(&format!(
                        "待同步刷新：共同步 {}，失败 {}",
                        ji64(&res, "synced", 0),
                        ji64(&res, "failed", 0)
                    ));
                    self.settings.load_diagnostics(&mut *self.backend);
                }
                "backend_set" => {
                    self.backend.diagnostics_action("backend_set", &args);
                    self.settings.backend_mode = jstr(&args, "backend");
                    self.settings.diag_notice =
                        translate(&format!("软件后端已切换为 {}", self.settings.backend_mode));
                }
                _ => {
                    let res = self.backend.diagnostics_action(op, &args);
                    if res.get("success") == Some(&Value::Bool(true)) {
                        self.settings.diag_notice = translate(&match op {
                            "fix_proxy" => format!(
                                "回环代理修复：切换直连 {} · 操作 {} 项",
                                jbool(&res, "switchedToDirect", false),
                                jarr(&res, "actions").len()
                            ),
                            "relink" => format!(
                                "重链扫描 {}，完整 {}，重链 {}，缺失 {}",
                                ji64(&res, "scannedFiles", 0),
                                ji64(&res, "intact", 0),
                                ji64(&res, "relinked", 0),
                                ji64(&res, "missing", 0)
                            ),
                            "firewall" => jstr(&res, "message"),
                            "rotate_fingerprint" => format!(
                                "设备指纹已轮换：{}",
                                jstr(res.get("profile").unwrap_or(&Value::Null), "label")
                            ),
                            "reset_hevc" => "HEVC 缓存已重置".into(),
                            _ => "诊断操作完成".into(),
                        });
                        self.settings.diag_error.clear();
                        self.settings.load_diagnostics(&mut *self.backend);
                    } else {
                        self.settings.diag_error = translate(
                            res.get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("诊断操作失败"),
                        );
                    }
                }
            }
            ctx.request_repaint();
        }
    }

    fn settings_announcements(&mut self, ui: &mut Ui, p: &Palette) {
        section_title(ui, p, "公告设置");
        caption(
            ui,
            p,
            "控制普通公告与紧急公告提醒；支持免提醒（按版本 / 按天）与预览当前公告。",
        );
        let mut prefs = self.settings.ann_prefs.clone();
        let mut save = false;
        let mut preview = false;
        let mut dismiss_mode: Option<String> = None;
        inset_frame(p).show(ui, |ui| {
            let mut normal = bool_of(&prefs, "normalEnabled", true);
            let mut emergency = bool_of(&prefs, "emergencyEnabled", true);
            if ui
                .checkbox(&mut normal, translate("接收普通公告"))
                .changed()
            {
                set_bool(&mut prefs, "normalEnabled", normal);
            }
            if ui
                .checkbox(&mut emergency, translate("接收紧急公告（不可免提醒）"))
                .changed()
            {
                set_bool(&mut prefs, "emergencyEnabled", emergency);
            }
            ui.horizontal_wrapped(|ui| {
                if primary_button(ui, p, "保存公告偏好").clicked() {
                    save = true;
                }
                if chip(ui, p, "预览当前公告", false).clicked() {
                    preview = true;
                }
                if chip(ui, p, "免提醒（本版本）", false).clicked() {
                    dismiss_mode = Some("version".into());
                }
                if chip(ui, p, "免提醒（今天）", false).clicked() {
                    dismiss_mode = Some("day".into());
                }
            });
            if !self.settings.ann_notice.is_empty() {
                ui.label(
                    RichText::new(&self.settings.ann_notice)
                        .size(12.0)
                        .color(p.success),
                );
            }
            if let Some(current) = self.announcement.current.clone() {
                caption(
                    ui,
                    p,
                    format!(
                        "当前公告缓存：《{}》 {}",
                        jstr(&current, "title"),
                        if jbool(&current, "urgent", false) {
                            "紧急"
                        } else {
                            "普通"
                        }
                    ),
                );
            }
        });
        self.settings.ann_prefs = prefs.clone();
        if save {
            let res = self.backend.announcement_action("set_preferences", &prefs);
            if res.get("success") == Some(&Value::Bool(true)) {
                self.settings.ann_prefs = res.get("preferences").cloned().unwrap_or(prefs);
                self.announcement.prefs = self.settings.ann_prefs.clone();
                self.settings.ann_notice = translate("公告偏好已保存");
            }
        }
        if preview {
            let res = self.backend.announcement_action("current", &json!({}));
            if let Some(ann) = res.get("announcement").cloned().filter(|v| !v.is_null()) {
                self.announcement.current = Some(ann);
                self.announcement.visible = true;
                self.announcement.error.clear();
                self.settings.ann_notice = translate("已打开公告预览");
            } else {
                self.settings.ann_notice = translate(&jstr(&res, "message"));
            }
        }
        if let Some(mode) = dismiss_mode {
            let res = self
                .backend
                .announcement_action("dismiss", &json!({"mode": mode}));
            if res.get("success") == Some(&Value::Bool(true)) {
                self.settings.ann_notice = translate(&format!(
                    "已设置免提醒方式：{}",
                    translate(if mode == "version" {
                        "本版本"
                    } else {
                        "今天"
                    })
                ));
            } else {
                self.settings.ann_notice = translate(
                    res.get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("免提醒失败"),
                );
            }
        }
    }

    fn source_label(id: &str) -> String {
        match id {
            "app_race" => "App 多节点竞速".into(),
            "app" => "App 动态".into(),
            "web" => "官网公开".into(),
            other => other.to_string(),
        }
    }

    fn settings_source_pack(&mut self, ui: &mut Ui, p: &Palette) {
        section_title(ui, p, "动态来源包");
        caption(
            ui,
            p,
            "Ed25519 签名策略校验、来源顺序/禁用、单源探测与回滚。",
        );
        let mut action: Option<(&'static str, Value)> = None;
        let status = self.settings.source_status.clone();
        inset_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let enabled = jbool(&status, "enabled", true);
                if chip(
                    ui,
                    p,
                    if enabled {
                        "自动取源 开启"
                    } else {
                        "自动取源 关闭"
                    },
                    enabled,
                )
                .clicked()
                {
                    action = Some(("set_enabled", json!({"enabled": !enabled})));
                }
                badge(
                    ui,
                    p,
                    &format!("来源 {}", jstr(&status, "source")),
                    p.text_secondary,
                    p.inset,
                );
                badge(
                    ui,
                    p,
                    &format!("版本 {}", ji64(&status, "revision", 1)),
                    p.accent_text,
                    p.accent_soft,
                );
                caption(
                    ui,
                    p,
                    format!(
                        "签发 {} · 上次检查 {}",
                        format_date_ms(ji64(&status, "issuedAt", 0), true),
                        format_date_ms(ji64(&status, "lastCheckAt", 0), true)
                    ),
                );
                if primary_button(ui, p, "检查更新").clicked() {
                    action = Some(("check", json!({})));
                }
                if chip(ui, p, "回滚上一版", jbool(&status, "canRollback", false)).clicked() {
                    action = Some(("rollback", json!({})));
                }
            });
            if jbool(&status, "upToDate", false) {
                badge(ui, p, "已是最新", p.success, p.success_bg);
            }
            if !jstr(&status, "error").is_empty() {
                ui.label(
                    RichText::new(translate(&format!(
                        "来源包错误：{}",
                        jstr(&status, "error")
                    )))
                    .size(12.0)
                    .color(p.danger),
                );
            }
        });
        ui.add_space(6.0);
        inset_frame(p).show(ui, |ui| {
            section_title(ui, p, "取源顺序与禁用来源");
            let mut order = self.settings.source_order.clone();
            let mut changed_order = false;
            for (idx, id) in order.clone().iter().enumerate() {
                let probe = self.settings.source_probes.get(id).cloned().unwrap_or(Value::Null);
                ui.horizontal_wrapped(|ui| {
                    badge(ui, p, &format!("#{}", idx + 1), p.accent_text, p.accent_soft);
                    ui.label(RichText::new(translate(&Self::source_label(id))).strong());
                    if chip(ui, p, "上移", idx == 0).clicked() && idx > 0 { order.swap(idx, idx - 1); changed_order = true; }
                    if chip(ui, p, "下移", idx + 1 == order.len()).clicked() && idx + 1 < order.len() { order.swap(idx, idx + 1); changed_order = true; }
                    let disabled = self.settings.source_disabled.contains(id);
                    if chip(ui, p, if disabled { "已禁用" } else { "启用中" }, !disabled).clicked() {
                        action = Some(("set_disabled", json!({"disabled": if disabled { self.settings.source_disabled.iter().filter(|x| *x != id).cloned().collect::<Vec<_>>() } else { let mut d = self.settings.source_disabled.clone(); d.push(id.clone()); d }})));
                    }
                    if chip(ui, p, "探测", false).clicked() { action = Some(("test_source", json!({"id": id}))); }
                    if !probe.is_null() {
                        status_badge(ui, p, &jstr(&probe, "status"));
                        caption(
                    ui,
                    p,
                    format!(
                        "{} · {}ms",
                        translate(&jstr(&probe, "quality")),
                        ji64(&probe, "elapsedMs", 0)
                    ),
                );
                    }
                });
                if jstr(&probe, "status") == "fail" && !jstr(&probe, "error").is_empty() {
                    ui.label(
                        RichText::new(translate(&jstr(&probe, "error")))
                            .size(11.0)
                            .color(p.danger),
                    );
                }
            }
            if changed_order {
                self.settings.source_order = order.clone();
                action = Some(("set_order", json!({"order": order})));
            }
            let defaults = jstr_list(&status, "defaultSourceOrder");
            if !defaults.is_empty() {
                caption(ui, p, format!("默认顺序：{}", defaults.iter().map(|s| Self::source_label(s)).collect::<Vec<_>>().join(" → ")));
            }
            if !self.settings.source_notice.is_empty() {
                ui.label(RichText::new(&self.settings.source_notice).size(12.0).color(p.success));
            }
            if !self.settings.source_error.is_empty() {
                ui.label(RichText::new(&self.settings.source_error).size(12.0).color(p.danger));
            }
        });
        if let Some((op, args)) = action {
            let res = self.backend.source_pack_action(op, &args);
            if res.get("success") == Some(&Value::Bool(true)) {
                self.settings.source_error.clear();
                self.settings.source_notice = translate(&match op {
                    "set_enabled" => jstr(&res, "message"),
                    "check" => jstr(&res, "message"),
                    "rollback" => jstr(&res, "message"),
                    "set_order" => "取源顺序已保存".into(),
                    "set_disabled" => "禁用来源已保存".into(),
                    "test_source" => format!(
                        "{} 探测完成：{}",
                        jstr(&args, "id"),
                        jstr(res.get("probe").unwrap_or(&Value::Null), "quality")
                    ),
                    _ => "操作完成".into(),
                });
                if op == "set_order" || op == "set_disabled" || op == "set_enabled" {
                    self.settings.source_order = jstr_list(&res, "sourceOrder");
                    if self.settings.source_order.is_empty() {
                        self.settings.source_order =
                            jstr_list(&self.settings.source_status, "sourceOrder");
                    }
                    self.settings.source_disabled = jstr_list(&res, "disabledSources");
                    if op == "set_order" {
                        self.settings.source_order = jstr_list(&args, "order");
                    }
                    if op == "set_disabled" {
                        self.settings.source_disabled = jstr_list(&args, "disabled");
                    }
                    if let Some(probe) = res.get("probe").cloned() {
                        if let Some(map) = self.settings.source_probes.as_object_mut() {
                            map.insert(jstr(&probe, "id"), probe);
                        }
                    }
                    if let Ok(saved) = self.backend.save_settings(&json!({"playback_source_order": self.settings.source_order, "playback_disabled_sources": self.settings.source_disabled})) {
                        let _ = saved;
                    }
                    self.settings.load_source_state(&mut *self.backend);
                } else if let Some(probe) = res.get("probe").cloned() {
                    if let Some(map) = self.settings.source_probes.as_object_mut() {
                        map.insert(jstr(&probe, "id"), probe);
                    }
                } else {
                    self.settings.load_source_state(&mut *self.backend);
                }
            } else {
                self.settings.source_error = translate(
                    res.get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("来源包操作失败"),
                );
                self.settings.source_notice.clear();
            }
        }
    }

    fn settings_sources(&mut self, ui: &mut Ui, p: &Palette) {
        section_title(ui, p, "内置来源");
        caption(
            ui,
            p,
            "红果、西饭、河马、ReelShort、DramaBox 内置来源的启用与连通性探测。",
        );
        let mut toggles: Vec<(String, bool)> = Vec::new();
        let mut probe: Option<String> = None;
        inset_frame(p).show(ui, |ui| {
            for (id, name) in hg_sources::models::BUILTIN_MEDIA_SOURCES {
                let enabled = self
                    .settings
                    .builtin_sources
                    .get(id)
                    .and_then(Value::as_bool)
                    .unwrap_or_else(|| !matches!(id, "reelshort" | "dramabox"));
                let mut checked = enabled;
                ui.horizontal_wrapped(|ui| {
                    if ui.checkbox(&mut checked, "").changed() {
                        toggles.push((id.to_string(), checked));
                    }
                    ui.label(RichText::new(name).size(13.0).strong());
                    caption(
                        ui,
                        p,
                        format!(
                            "id: {id}{}",
                            if matches!(id, "reelshort" | "dramabox") {
                                translate(" · 默认关闭")
                            } else {
                                String::new()
                            }
                        ),
                    );
                    if chip(ui, p, "测试连通性", false).clicked() {
                        probe = Some(id.to_string());
                    }
                    let pr = self
                        .settings
                        .builtin_probes
                        .get(id)
                        .cloned()
                        .unwrap_or(Value::Null);
                    if !pr.is_null() {
                        status_badge(ui, p, &jstr(&pr, "status"));
                        caption(
                            ui,
                            p,
                            format!(
                                "{} · {}ms",
                                translate(&jstr(&pr, "quality")),
                                ji64(&pr, "elapsedMs", 0)
                            ),
                        );
                    }
                });
            }
            if !self.settings.builtin_notice.is_empty() {
                caption(ui, p, &self.settings.builtin_notice);
            }
        });
        for (id, enabled) in toggles {
            if let Some(obj) = self.settings.builtin_sources.as_object_mut() {
                obj.insert(id.clone(), json!(enabled));
            }
            if let Some(obj) = self.settings_value.as_object_mut() {
                obj.insert(
                    "builtin_sources".into(),
                    self.settings.builtin_sources.clone(),
                );
            }
            self.backend.kv_set(
                BUILTIN_SOURCES_KEY,
                Some(&self.settings.builtin_sources.to_string()),
            );
            self.settings.builtin_notice = translate(&format!(
                "{} 已{}（会话内立即生效）",
                id,
                translate(if enabled { "启用" } else { "停用" })
            ));
        }
        if let Some(id) = probe {
            let res = self
                .backend
                .source_pack_action("test_source", &json!({"id": id}));
            if let Some(pr) = res.get("probe").cloned() {
                if let Some(map) = self.settings.builtin_probes.as_object_mut() {
                    map.insert(id.clone(), pr);
                }
                self.settings.builtin_notice = translate(&format!("{id} 探测完成"));
            } else {
                self.settings.builtin_notice = translate(
                    res.get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("探测失败"),
                );
            }
        }
    }

    fn settings_custom_sources(&mut self, ui: &mut Ui, ctx: &Context, p: &Palette) {
        section_title(ui, p, "自定义源");
        caption(
            ui,
            p,
            "手动添加、批量粘贴/订阅导入、导出、测试与启停自定义 CMS 播放源。",
        );
        let mut save_new = false;
        let mut test_new = false;
        let mut delete_id: Option<String> = None;
        let mut toggle_id: Option<(String, bool)> = None;
        let mut edit_row: Option<Value> = None;
        let mut test_row: Option<(String, String)> = None;
        let mut open_import = false;
        let mut export_now = false;
        inset_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(translate("名称")).size(12.0));
                text_field(ui, &mut self.settings.custom_name, "片库名称", 160.0);
                ui.label(RichText::new(translate("接口地址")).size(12.0));
                text_field(
                    ui,
                    &mut self.settings.custom_url,
                    "https://example.com/api.php/provide/vod/",
                    300.0,
                );
                if primary_button(ui, p, "保存自定义源").clicked() {
                    save_new = true;
                }
                if chip(ui, p, "测试连接", false).clicked() {
                    test_new = true;
                }
                if chip(ui, p, "批量导入 / 订阅", self.settings.custom_import_open).clicked()
                {
                    open_import = true;
                }
                if chip(ui, p, "导出全部", false).clicked() {
                    export_now = true;
                }
            });
            if !self.settings.custom_test.is_null()
                && !self
                    .settings
                    .custom_test
                    .as_object()
                    .map(|o| o.is_empty())
                    .unwrap_or(true)
            {
                let t = self.settings.custom_test.clone();
                let ok = t.get("success") == Some(&Value::Bool(true));
                ui.label(
                    RichText::new(translate(&format!(
                        "{} {}",
                        translate(if ok {
                            "测试成功："
                        } else {
                            "测试失败："
                        }),
                        translate(&if ok {
                            jstr(&t, "message")
                        } else {
                            jstr(&t, "error")
                        })
                    )))
                    .size(12.0)
                    .color(if ok { p.success } else { p.danger }),
                );
            }
        });
        ui.add_space(4.0);
        if self.settings.custom_sources.is_empty() {
            inset_frame(p).show(ui, |ui| {
                muted(ui, p, "暂无自定义源。粘贴接口地址或使用批量导入。");
            });
        }
        for src in self.settings.custom_sources.clone() {
            let id = jstr(&src, "id");
            let name = jstr(&src, "name");
            let url = jstr(&src, "url");
            let enabled = jbool(&src, "enabled", true);
            inset_frame(p).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let mut checked = enabled;
                    if ui.checkbox(&mut checked, "").changed() {
                        toggle_id = Some((id.clone(), checked));
                    }
                    ui.label(RichText::new(&name).size(13.0).strong());
                    badge(ui, p, &id, p.text_secondary, p.inset);
                    caption(ui, p, truncate_chars(&url, 60));
                    if chip(ui, p, "测试", false).clicked() {
                        test_row = Some((name.clone(), url.clone()));
                    }
                    if chip(ui, p, "编辑", self.settings.custom_editing == id).clicked() {
                        edit_row = Some(src.clone());
                    }
                    if danger_button(ui, p, "删除").clicked() {
                        delete_id = Some(id.clone());
                    }
                });
            });
        }
        if !self.settings.custom_notice.is_empty() {
            ui.label(
                RichText::new(&self.settings.custom_notice)
                    .size(12.0)
                    .color(p.success),
            );
        }
        if !self.settings.custom_error.is_empty() {
            ui.label(
                RichText::new(&self.settings.custom_error)
                    .size(12.0)
                    .color(p.danger),
            );
        }
        if let Some(row) = edit_row {
            self.settings.custom_editing = jstr(&row, "id");
            self.settings.custom_name = jstr(&row, "name");
            self.settings.custom_url = jstr(&row, "url");
            self.settings.custom_notice = translate("正在编辑已有自定义源，保存后将更新");
            self.settings.custom_test = json!({});
        }
        if test_new {
            let res = self.backend.custom_action(
                "test",
                &json!({"name": self.settings.custom_name, "url": self.settings.custom_url}),
            );
            self.settings.custom_test = res;
        }
        if save_new {
            let res = self.backend.custom_action("save", &json!({
                "id": if self.settings.custom_editing.is_empty() { Value::Null } else { json!(self.settings.custom_editing) },
                "name": self.settings.custom_name,
                "url": self.settings.custom_url,
                "enabled": true,
            }));
            if res.get("success") == Some(&Value::Bool(true)) {
                self.settings.custom_sources = jarr(&res, "sources");
                self.settings.custom_name.clear();
                self.settings.custom_url.clear();
                self.settings.custom_editing.clear();
                self.settings.custom_notice = translate("自定义源已保存并同步到设置");
                self.settings.custom_error.clear();
                let list = self.backend.settings();
                self.settings_value = list.clone();
                self.settings.draft = list;
            } else {
                self.settings.custom_error = translate(
                    res.get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("保存自定义源失败"),
                );
                self.settings.custom_notice.clear();
            }
        }
        if let Some((id, enabled)) = toggle_id {
            let res = self
                .backend
                .custom_action("toggle", &json!({"id": id, "enabled": enabled}));
            if res.get("success") == Some(&Value::Bool(true)) {
                self.settings.custom_sources = jarr(&res, "sources");
                self.settings.custom_notice = translate("已更新自定义源启用状态");
                let list = self.backend.settings();
                self.settings_value = list.clone();
                self.settings.draft = list;
            }
        }
        if let Some(id) = delete_id {
            let res = self.backend.custom_action("delete", &json!({"id": id}));
            if res.get("success") == Some(&Value::Bool(true)) {
                self.settings.custom_sources = jarr(&res, "sources");
                self.settings.custom_notice = translate("自定义源已删除");
                let list = self.backend.settings();
                self.settings_value = list.clone();
                self.settings.draft = list;
            }
        }
        if let Some((name, url)) = test_row {
            let res = self
                .backend
                .custom_action("test", &json!({"name": name, "url": url}));
            self.settings.custom_test = res;
        }
        if export_now {
            let res = self.backend.custom_action("export", &json!({}));
            if res.get("success") == Some(&Value::Bool(true)) {
                self.settings.custom_export_text = jstr(&res, "text");
                self.settings.custom_notice = translate(&format!(
                    "已导出 {} 个自定义源（文本见下方）",
                    ji64(&res, "count", 0)
                ));
            } else {
                self.settings.custom_error = translate(
                    res.get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("导出失败"),
                );
            }
        }
        if !self.settings.custom_export_text.is_empty() {
            inset_frame(p).show(ui, |ui| {
                section_title(ui, p, "导出文本");
                ui.add(
                    egui::TextEdit::multiline(&mut self.settings.custom_export_text)
                        .desired_width(520.0)
                        .desired_rows(4),
                );
                if chip(ui, p, "复制到剪贴板", false).clicked() {
                    ctx.copy_text(self.settings.custom_export_text.clone());
                    self.settings.custom_notice = translate("导出文本已复制");
                }
            });
        }
        if open_import {
            self.settings.custom_import_open = !self.settings.custom_import_open;
            self.settings.custom_error.clear();
        }
        if self.settings.custom_import_open {
            self.render_custom_import_modal(ctx, p);
        }
    }

    fn render_custom_import_modal(&mut self, ctx: &Context, p: &Palette) {
        let mut open = true;
        let mut mode_change: Option<String> = None;
        let mut plan_now = false;
        let mut commit_now = false;
        let mut close_plan = false;
        egui::Window::new(translate("自定义源批量导入 / 订阅"))
            .id(egui::Id::new("custom-import-modal"))
            .collapsible(false)
            .resizable(true)
            .default_width(600.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (id, label) in [("paste", "粘贴列表"), ("url", "订阅链接")] {
                        if chip(ui, p, label, self.settings.custom_import_mode == id).clicked()
                            && self.settings.custom_import_mode != id
                        {
                            mode_change = Some(id.into());
                        }
                    }
                    caption(
                        ui,
                        p,
                        "格式：每行 `名称,接口地址`，也支持 JSON 导出格式；单次最多 50 条。",
                    );
                });
                if self.settings.custom_import_mode == "url" {
                    ui.horizontal_wrapped(|ui| {
                        text_field(
                            ui,
                            &mut self.settings.custom_import_url,
                            "https://… 订阅链接（防 SSRF/流式 1MB 限流）",
                            430.0,
                        );
                        if chip(ui, p, "获取订阅预览", false).clicked() {
                            plan_now = true;
                        }
                    });
                } else {
                    ui.add(
                        egui::TextEdit::multiline(&mut self.settings.custom_import_text)
                            .hint_text(translate(
                                "我的片库,https://example.com/api.php/provide/vod/",
                            ))
                            .desired_width(560.0)
                            .desired_rows(5),
                    );
                    if chip(ui, p, "解析粘贴列表", false).clicked() {
                        plan_now = true;
                    }
                }
                if let Some(plan) = self.settings.custom_plan.clone() {
                    ui.separator();
                    let items = jarr(&plan, "items");
                    ui.horizontal_wrapped(|ui| {
                        section_title(
                            ui,
                            p,
                            &format!(
                                "导入预览 · 解析 {} 条 · 可导入 {}",
                                ji64(&plan, "totalParsed", items.len() as i64),
                                items.len()
                            ),
                        );
                        caption(
                            ui,
                            p,
                            format!(
                                "重复 {} · 已存在 {} · 无效 {} · 溢出 {}",
                                ji64(&plan, "duplicateCount", 0),
                                ji64(&plan, "existingDuplicateCount", 0),
                                ji64(&plan, "invalidCount", 0),
                                ji64(&plan, "overflowCount", 0)
                            ),
                        );
                    });
                    egui::ScrollArea::vertical()
                        .max_height(180.0)
                        .show(ui, |ui| {
                            for item in items {
                                let url = jstr(&item, "url");
                                let mut checked = self.settings.custom_plan_urls.contains(&url)
                                    || self.settings.custom_plan_urls.is_empty();
                                ui.horizontal_wrapped(|ui| {
                                    if ui.checkbox(&mut checked, "").changed() {
                                        if checked {
                                            self.settings.custom_plan_urls.push(url.clone());
                                        } else {
                                            self.settings.custom_plan_urls.retain(|u| u != &url);
                                        }
                                    }
                                    ui.label(RichText::new(jstr(&item, "name")).strong());
                                    caption(ui, p, truncate_chars(&url, 54));
                                });
                            }
                        });
                    for sample in jarr(&plan, "invalidSamples") {
                        caption(
                            ui,
                            p,
                            format!(
                                "{}: {}",
                                translate("无效样例"),
                                truncate_chars(&sample.to_string(), 70)
                            ),
                        );
                    }
                    ui.horizontal_wrapped(|ui| {
                        if primary_button(ui, p, "确认导入所选").clicked() {
                            commit_now = true;
                        }
                        if chip(ui, p, "清空预览", false).clicked() {
                            close_plan = true;
                        }
                        if chip(ui, p, "清除已有重复判断", false).clicked() {
                            self.settings.custom_plan_urls = jarr(&plan, "items")
                                .iter()
                                .map(|i| jstr(i, "url"))
                                .collect();
                        }
                    });
                }
                if !self.settings.custom_notice.is_empty() {
                    ui.label(
                        RichText::new(&self.settings.custom_notice)
                            .size(12.0)
                            .color(p.success),
                    );
                }
                if !self.settings.custom_error.is_empty() {
                    ui.label(
                        RichText::new(&self.settings.custom_error)
                            .size(12.0)
                            .color(p.danger),
                    );
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if chip(ui, p, "关闭", false).clicked() {
                        open = false;
                    }
                });
            });
        if let Some(mode) = mode_change {
            self.settings.custom_import_mode = mode;
            self.settings.custom_plan = None;
            self.settings.custom_plan_urls.clear();
            self.settings.custom_error.clear();
        }
        if plan_now {
            let res = if self.settings.custom_import_mode == "url" {
                self.backend.custom_action(
                    "import_fetch",
                    &json!({"url": self.settings.custom_import_url}),
                )
            } else {
                self.backend.custom_action(
                    "import_plan",
                    &json!({"text": self.settings.custom_import_text}),
                )
            };
            if res.get("success") == Some(&Value::Bool(true)) {
                let plan = res.get("plan").cloned().unwrap_or(json!({}));
                self.settings.custom_plan_urls = jarr(&plan, "items")
                    .iter()
                    .map(|i| jstr(i, "url"))
                    .collect();
                self.settings.custom_plan = Some(plan);
                self.settings.custom_error.clear();
                self.settings.custom_notice = translate("已生成导入预览");
            } else {
                self.settings.custom_error = translate(
                    res.get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("解析失败"),
                );
                self.settings.custom_plan = None;
            }
        }
        if close_plan {
            self.settings.custom_plan = None;
            self.settings.custom_plan_urls.clear();
        }
        if commit_now {
            let Some(plan) = self.settings.custom_plan.clone() else {
                self.settings.custom_error = translate("请先生成导入预览");
                return;
            };
            let urls: Vec<String> = if self.settings.custom_plan_urls.is_empty() {
                jarr(&plan, "items")
                    .iter()
                    .map(|i| jstr(i, "url"))
                    .collect()
            } else {
                self.settings.custom_plan_urls.clone()
            };
            let res = self.backend.custom_action(
                "import_commit",
                &json!({"plan": plan, "urls": urls, "enabled": true}),
            );
            if res.get("success") == Some(&Value::Bool(true)) {
                self.settings.custom_sources = jarr(&res, "sources");
                self.settings.custom_notice = translate(&format!(
                    "已导入 {} 个新源（重复 {}，无效 {}，溢出 {}）",
                    ji64(&res, "addedCount", 0),
                    ji64(&res, "duplicateCount", 0),
                    ji64(&res, "invalidCount", 0),
                    ji64(&res, "overflowCount", 0)
                ));
                self.settings.custom_error.clear();
                self.settings.custom_plan = None;
                self.settings.custom_plan_urls.clear();
                self.settings.custom_import_text.clear();
                self.settings.custom_import_url.clear();
                let list = self.backend.settings();
                self.settings_value = list.clone();
                self.settings.draft = list;
            } else {
                self.settings.custom_error = translate(
                    res.get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("导入提交失败"),
                );
            }
        }
        if !open {
            self.settings.custom_import_open = false;
        }
    }

    fn settings_enhancement(&mut self, ui: &mut Ui, p: &Palette) {
        section_title(ui, p, "画质增强");
        caption(
            ui,
            p,
            "原画 / 锐化 / Anime4K 2× 与解码器选择；增强在实时解码帧上执行像素处理。",
        );
        let mut mode = self.settings.enhancement_mode.clone();
        let mut strength = self.settings.enhancement_strength;
        let mut decoder = self.settings.decoder_mode.clone();
        let mut save = false;
        let mut apply_player = false;
        let mut reset_cache = false;
        inset_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (id, label) in [
                    ("original", "原画"),
                    ("sharpen", "锐化"),
                    ("anime4k", "Anime4K 2×"),
                ] {
                    if chip(ui, p, label, mode == id).clicked() && mode != id {
                        mode = id.into();
                        self.settings.enhancement_notice = translate(match mode.as_str() {
                            "anime4k" => "Anime4K 2× CPU 超分与锐化已选择",
                            "sharpen" => "已选择锐化增强",
                            _ => "已选择原画输出",
                        });
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(translate("增强强度")).size(12.0));
                ui.add_sized(
                    [200.0, 18.0],
                    egui::Slider::new(&mut strength, 0.0..=100.0).suffix("%"),
                );
                ui.label(RichText::new(translate("解码器")).size(12.0));
                for (id, label) in [
                    ("auto", "自动"),
                    ("compat", "兼容软件解"),
                    ("native", "原生硬解"),
                ] {
                    if chip(ui, p, label, decoder == id).clicked() && decoder != id {
                        decoder = id.into();
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                if primary_button(ui, p, "保存增强设置").clicked() {
                    save = true;
                }
                if chip(ui, p, "应用到当前播放器", false).clicked() {
                    apply_player = true;
                }
                if chip(ui, p, "清理 HEVC 软解缓存", false).clicked() {
                    reset_cache = true;
                }
                caption(
                    ui,
                    p,
                    format!(
                        "HEVC 缓存 {} 项 · {}",
                        ji64(&self.settings.hevc_cache, "count", 0),
                        format_bytes(
                            self.settings
                                .hevc_cache
                                .get("bytes")
                                .and_then(Value::as_f64)
                                .unwrap_or(0.0)
                        )
                    ),
                );
            });
            if !self.settings.enhancement_notice.is_empty() {
                ui.label(
                    RichText::new(&self.settings.enhancement_notice)
                        .size(12.0)
                        .color(p.success),
                );
            }
            caption(
                ui,
                p,
                "说明：锐化卷积与 Anime4K 2× 超分在解码帧上实时执行，切换后立即生效。",
            );
        });
        self.settings.enhancement_mode = mode.clone();
        self.settings.enhancement_strength = strength;
        self.settings.decoder_mode = decoder.clone();
        if save {
            let payload = json!({"mode": self.settings.enhancement_mode, "strength": self.settings.enhancement_strength, "decoder": self.settings.decoder_mode});
            self.backend
                .kv_set("hg-gui:enhancement", Some(&payload.to_string()));
            self.settings.enhancement_notice = translate("画质增强设置已保存");
            self.toast("画质增强设置已保存");
        }
        if apply_player {
            self.player.set_enhancement(&self.settings.enhancement_mode);
            self.player.enhancement_strength = self.settings.enhancement_strength;
            self.player.decoder_mode = self.settings.decoder_mode.clone();
            self.player.enhancement_status = self.settings.enhancement_notice.clone();
            self.settings.enhancement_notice = translate("已应用到当前播放器");
        }
        if reset_cache {
            let res = self.backend.diagnostics_action("reset_hevc", &json!({}));
            if res.get("success") == Some(&Value::Bool(true)) {
                self.settings.hevc_cache = res.get("cache").cloned().unwrap_or(json!({}));
                self.settings.enhancement_notice = translate("HEVC 缓存已清理");
            }
        }
    }

    fn settings_update(&mut self, ui: &mut Ui, ctx: &Context, p: &Palette) {
        section_title(ui, p, "应用更新");
        caption(
            ui,
            p,
            "检查新版本、下载进度、取消与安装；更新包会校验摘要并调用系统自替换安装器。",
        );
        let mut action: Option<(&'static str, Value)> = None;
        let status = self.settings.update_status.clone();
        let downloading = jbool(&status, "downloading", false);
        let downloaded = jbool(&status, "downloaded", false);
        let percent = ji64(&status, "percent", 0);
        if downloading {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
        inset_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                badge(
                    ui,
                    p,
                    &format!("当前版本 v{}", jstr(&status, "currentVersion")),
                    p.text_secondary,
                    p.inset,
                );
                if jbool(&status, "hasUpdate", false) {
                    badge(
                        ui,
                        p,
                        &format!("发现 v{}", jstr(&status, "version")),
                        p.accent_text,
                        p.accent_soft,
                    );
                } else if jbool(&status, "checked", false) && jstr(&status, "error").is_empty() {
                    badge(ui, p, "已是最新", p.success, p.success_bg);
                }
                if jbool(&status, "checking", false) {
                    badge(ui, p, "检查中…", p.accent_text, p.accent_soft);
                }
            });
            if !jstr(&status, "message").is_empty() {
                ui.label(
                    RichText::new(translate(&jstr(&status, "message")))
                        .size(12.5)
                        .color(p.text),
                );
            }
            if !jstr(&status, "error").is_empty() {
                ui.label(
                    RichText::new(translate(&format!("更新错误：{}", jstr(&status, "error"))))
                        .size(12.0)
                        .color(p.danger),
                );
            }
            if downloading || percent > 0 {
                crate::pages::progress_bar(
                    ui,
                    p,
                    percent as f32 / 100.0,
                    ui.available_width().min(480.0),
                );
                caption(ui, p, format!("下载进度 {percent}%"));
            }
            if !jstr(&status, "url").is_empty() {
                caption(ui, p, format!("发布页：{}", jstr(&status, "url")));
            }
            ui.horizontal_wrapped(|ui| {
                if primary_button(ui, p, "检查更新").clicked() {
                    action = Some(("check", json!({})));
                }
                if chip(ui, p, "官网下载 · 镜像加速", false).clicked() {
                    action = Some(("open_download_page", json!({})));
                }
                if jbool(&status, "hasUpdate", false) && !downloading && !downloaded {
                    if chip(ui, p, "下载更新", false).clicked() {
                        action = Some(("download", json!({})));
                    }
                }
                if downloading && chip(ui, p, "取消下载", false).clicked() {
                    action = Some(("cancel", json!({})));
                }
                if downloaded && primary_button(ui, p, "重启安装").clicked() {
                    action = Some(("install", json!({})));
                }
                if !jstr(&status, "url").is_empty() && chip(ui, p, "打开发布页", false).clicked()
                {
                    action = Some(("open", json!({})));
                }
            });
            if !self.settings.update_notice.is_empty() {
                ui.label(
                    RichText::new(&self.settings.update_notice)
                        .size(12.0)
                        .color(p.success),
                );
            }
            if !self.settings.update_error.is_empty() {
                ui.label(
                    RichText::new(&self.settings.update_error)
                        .size(12.0)
                        .color(p.danger),
                );
            }
        });
        ui.separator();
        inset_frame(p).show(ui, |ui| {
            section_title(ui, p, "应用信息");
            ui.horizontal_wrapped(|ui| {
                caption(ui, p, format!("版本 {} · 平台 {} · 后端 {}", jstr(&self.app_info, "version"), jstr(&self.app_info, "platform"), jstr(&self.app_info, "backend")));
                caption(ui, p, format!("数据目录：{}", jstr(&self.app_info, "dataDir")));
            });
            caption(ui, p, format!("发布页：{}", hg_core::update::RELEASES_URL));
            caption(ui, p, "说明：应用内更新支持 macOS 未签名版与 Windows 便携版自替换安装；Linux 请从发布页下载新版 AppImage。");
        });
        if let Some((op, args)) = action {
            let res = if op == "open" {
                let url = jstr(&status, "url");
                if url.is_empty() {
                    json!({"success": false, "error": translate("请先检查更新获取发布页")})
                } else {
                    self.backend
                        .desktop_action("open_external", &json!({"url": url}))
                }
            } else {
                self.backend.update_action(op, &args)
            };
            if res.get("success") == Some(&Value::Bool(false)) && op != "check" {
                self.settings.update_error = translate(
                    res.get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("更新操作失败"),
                );
            } else {
                self.settings.update_error.clear();
                if op == "check" {
                    self.settings.update_notice = translate(&if jbool(&res, "hasUpdate", false) {
                        format!("发现新版本 v{}", jstr(&res, "version"))
                    } else if !jstr(&res, "error").is_empty() {
                        String::new()
                    } else {
                        "当前已是最新版本".into()
                    });
                    self.settings.update_error = translate(&jstr(&res, "error"));
                } else {
                    self.settings.update_notice = translate(&jstr(&res, "message"));
                }
            }
            let next = if let Some(st) = res.get("status") {
                st.clone()
            } else {
                self.backend.update_action("status", &json!({}))
            };
            if op == "tick" && downloading {
                let res2 = self.backend.update_action("tick", &json!({}));
                self.settings.update_status = if let Some(st) = res2.get("status") {
                    st.clone()
                } else {
                    res2
                };
            } else {
                self.settings.update_status = next;
            }
            self.update.status = self.settings.update_status.clone();
            if self
                .settings
                .update_status
                .get("hasUpdate")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                self.update.notice_visible = false;
            }
        }
        if downloading {
            let res = self.backend.update_action("tick", &json!({}));
            self.settings.update_status = if let Some(st) = res.get("status") {
                st.clone()
            } else {
                res.clone()
            };
            self.update.status = self.settings.update_status.clone();
        }
    }
}
