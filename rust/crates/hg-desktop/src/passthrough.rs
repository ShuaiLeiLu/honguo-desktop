//! Desktop UX controller compatible with `src/native/desktop-ux.js`:
//! opacity, mouse passthrough with global shortcut/tray recovery, tray menu,
//! keep-awake, portrait-fit window sizing, PNG screenshots and close-to-tray.

pub use hg_core::desktop::*;

use crate::boss_key::{accelerators_conflict, GlobalShortcutBackend};
use crate::power::{PowerController, PowerSaveBlockerBackend};
use crate::tray::{TrayBackend, TrayController, TrayMenuAction, APP_TITLE};
use crate::window::{Bounds, ScreenBackend, WindowBackend};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub fn current_app_title_for(
    language: &str,
    app_title: &str,
    preview: bool,
    custom_title: Option<&str>,
) -> Option<String> {
    if let Some(custom) = custom_title {
        if !custom.is_empty() {
            return Some(custom.to_string());
        }
    }
    if app_title == APP_TITLE {
        let title = match language {
            "en" => {
                if preview {
                    "Hongguo Drama Preview"
                } else {
                    "Hongguo Drama"
                }
            }
            "zh-TW" => {
                if preview {
                    "紅果短劇預覽版"
                } else {
                    "紅果短劇"
                }
            }
            _ => APP_TITLE,
        };
        return Some(title.to_string());
    }
    Some(app_title.to_string())
}

pub struct DesktopUxDeps {
    pub platform: String,
    pub global_shortcut: Arc<dyn GlobalShortcutBackend>,
    pub get_main_window: Box<dyn Fn() -> Option<Arc<dyn WindowBackend>> + Send + Sync>,
    pub screen: Arc<dyn ScreenBackend>,
    pub tray_backend: Option<Arc<dyn TrayBackend>>,
    pub power_backend: Option<Arc<dyn PowerSaveBlockerBackend>>,
    pub icon_path: String,
    pub tray_has_visible_icon: bool,
    pub app_title: String,
    pub preview: bool,
    pub get_settings: Box<dyn Fn() -> Result<Value, String> + Send + Sync>,
    pub save_settings_patch: Option<Box<dyn Fn(&Value) -> Result<(), String> + Send + Sync>>,
    pub send_to_renderer: Option<Box<dyn Fn(&str, Value) + Send + Sync>>,
    pub is_quitting: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    pub on_quit: Option<Box<dyn Fn() + Send + Sync>>,
    pub is_stealth_enabled: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    pub on_exit_stealth: Option<Box<dyn Fn() + Send + Sync>>,
    pub on_before_show: Option<Box<dyn Fn() + Send + Sync>>,
    pub get_conflicting_shortcut: Option<Box<dyn Fn() -> Option<String> + Send + Sync>>,
    pub get_window_layout: Option<Box<dyn Fn() -> String + Send + Sync>>,
    pub on_portrait_fit_apply: Option<Box<dyn Fn(&Value) + Send + Sync>>,
    pub on_portrait_fit_restore: Option<Box<dyn Fn(&Value) + Send + Sync>>,
    pub on_activate: Option<Box<dyn Fn() + Send + Sync>>,
    pub get_app_title: Option<Box<dyn Fn(&str) -> Option<String> + Send + Sync>>,
    pub get_path: Option<Box<dyn Fn(&str) -> Option<PathBuf> + Send + Sync>>,
    pub interface_language: String,
}

impl DesktopUxDeps {
    pub fn new(
        platform: &str,
        global_shortcut: Arc<dyn GlobalShortcutBackend>,
        get_main_window: Box<dyn Fn() -> Option<Arc<dyn WindowBackend>> + Send + Sync>,
        screen: Arc<dyn ScreenBackend>,
        get_settings: Box<dyn Fn() -> Result<Value, String> + Send + Sync>,
    ) -> Self {
        Self {
            platform: platform.to_string(),
            global_shortcut,
            get_main_window,
            screen,
            tray_backend: None,
            power_backend: None,
            icon_path: String::new(),
            tray_has_visible_icon: false,
            app_title: APP_TITLE.to_string(),
            preview: false,
            get_settings,
            save_settings_patch: None,
            send_to_renderer: None,
            is_quitting: None,
            on_quit: None,
            is_stealth_enabled: None,
            on_exit_stealth: None,
            on_before_show: None,
            get_conflicting_shortcut: None,
            get_window_layout: None,
            on_portrait_fit_apply: None,
            on_portrait_fit_restore: None,
            on_activate: None,
            get_app_title: None,
            get_path: None,
            interface_language: "zh-CN".to_string(),
        }
    }
}

struct UxInner {
    opacity: f64,
    passthrough: bool,
    previous_always_on_top: Option<bool>,
    passthrough_key: String,
    passthrough_key_initialized: bool,
    passthrough_shortcut_registered: bool,
    portrait_fitted: bool,
    pre_fit_bounds: Option<Bounds>,
    pre_fit_layout: String,
    screenshot_seq: u32,
    interface_language: String,
}

struct UxShared {
    deps: DesktopUxDeps,
    inner: Mutex<UxInner>,
    tray: Mutex<TrayController>,
    power: Option<PowerController>,
}

#[derive(Clone)]
pub struct DesktopUxController {
    shared: Arc<UxShared>,
}

fn bounds_value(bounds: &Bounds) -> Value {
    json!({
        "x": bounds.x,
        "y": bounds.y,
        "width": bounds.width,
        "height": bounds.height,
    })
}

fn value_number(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
}

impl DesktopUxController {
    pub fn new(mut deps: DesktopUxDeps) -> Self {
        let language = if matches!(deps.interface_language.as_str(), "zh-CN" | "zh-TW" | "en") {
            deps.interface_language.clone()
        } else {
            "zh-CN".to_string()
        };
        let power = deps.power_backend.clone().map(PowerController::new);
        let tray_backend = deps.tray_backend.clone();
        let icon_path = deps.icon_path.clone();
        let tray_has_visible_icon = deps.tray_has_visible_icon;
        let app_title = deps.app_title.clone();
        let preview = deps.preview;
        let app_title_provider = deps.get_app_title.take();
        let placeholder = TrayController::new(None, "", false, APP_TITLE, false, &language);
        let shared = Arc::new(UxShared {
            deps,
            inner: Mutex::new(UxInner {
                opacity: MAX_OPACITY,
                passthrough: false,
                previous_always_on_top: None,
                passthrough_key: String::new(),
                passthrough_key_initialized: false,
                passthrough_shortcut_registered: false,
                portrait_fitted: false,
                pre_fit_bounds: None,
                pre_fit_layout: "landscape".to_string(),
                screenshot_seq: 0,
                interface_language: language.clone(),
            }),
            tray: Mutex::new(placeholder),
            power,
        });
        let controller = Self {
            shared: shared.clone(),
        };
        let mut tray = TrayController::new(
            tray_backend,
            &icon_path,
            tray_has_visible_icon,
            &app_title,
            preview,
            &language,
        );
        if let Some(provider) = app_title_provider {
            tray = tray.with_app_title_provider(provider);
        }
        let controller_for_tray = controller.clone();
        tray = tray.with_action_handler(Box::new(move |action| {
            controller_for_tray.dispatch_tray_action(action);
        }));
        *shared.tray.lock().unwrap() = tray;
        controller
    }

    fn settings(&self) -> Value {
        (self.shared.deps.get_settings)().unwrap_or_else(|_| json!({}))
    }

    fn send(&self, channel: &str, payload: Value) {
        if let Some(send) = &self.shared.deps.send_to_renderer {
            send(channel, payload);
        }
    }

    fn main_window(&self) -> Option<Arc<dyn WindowBackend>> {
        (self.shared.deps.get_main_window)().filter(|window| !window.is_destroyed())
    }

    fn is_stealth_enabled(&self) -> bool {
        self.shared
            .deps
            .is_stealth_enabled
            .as_ref()
            .map(|check| check())
            .unwrap_or(false)
    }

    fn has_conflicting_shortcut(&self, normalized: &str) -> bool {
        if normalized.is_empty() {
            return false;
        }
        let Some(provider) = &self.shared.deps.get_conflicting_shortcut else {
            return false;
        };
        let Some(other) = provider() else {
            return false;
        };
        let trimmed = other.trim();
        if trimmed.is_empty() {
            return false;
        }
        accelerators_conflict(normalized, trimmed, &self.shared.deps.platform)
    }

    fn shortcut_callback(&self) -> Arc<dyn Fn() + Send + Sync> {
        let controller = self.clone();
        Arc::new(move || {
            let enabled = controller.shared.inner.lock().unwrap().passthrough;
            let _ = controller.set_mouse_passthrough(!enabled);
        })
    }

    fn register_passthrough_shortcut(&self, accelerator: &str) -> bool {
        let next = match normalize_passthrough_key(Some(accelerator), &self.shared.deps.platform) {
            Ok(next) => next,
            Err(_) => return false,
        };
        if !next.is_empty() && self.has_conflicting_shortcut(&next) {
            return false;
        }
        let (prev_key, prev_registered) = {
            let inner = self.shared.inner.lock().unwrap();
            (
                inner.passthrough_key.clone(),
                inner.passthrough_shortcut_registered,
            )
        };
        if !prev_key.is_empty() && prev_registered {
            self.shared.deps.global_shortcut.unregister(&prev_key);
        }
        self.shared
            .inner
            .lock()
            .unwrap()
            .passthrough_shortcut_registered = false;
        if next.is_empty() {
            let mut inner = self.shared.inner.lock().unwrap();
            inner.passthrough_key = next;
            inner.passthrough_key_initialized = true;
            return false;
        }
        let registered = self
            .shared
            .deps
            .global_shortcut
            .register(&next, self.shortcut_callback())
            .is_ok();
        if !registered {
            if !prev_key.is_empty() && prev_registered && prev_key != next {
                let restored = self
                    .shared
                    .deps
                    .global_shortcut
                    .register(&prev_key, self.shortcut_callback())
                    .is_ok();
                let mut inner = self.shared.inner.lock().unwrap();
                inner.passthrough_key = prev_key;
                inner.passthrough_shortcut_registered = restored;
            }
            return false;
        }
        let mut inner = self.shared.inner.lock().unwrap();
        inner.passthrough_key = next;
        inner.passthrough_key_initialized = true;
        inner.passthrough_shortcut_registered = true;
        true
    }

    fn get_configured_passthrough_key(&self) -> String {
        let inner = self.shared.inner.lock().unwrap();
        if inner.passthrough_key_initialized {
            return inner.passthrough_key.clone();
        }
        drop(inner);
        let settings = self.settings();
        let Some(settings) = settings.as_object() else {
            return DEFAULT_PASSTHROUGH_KEY.to_string();
        };
        match settings.get("mouse_passthrough_key") {
            None => DEFAULT_PASSTHROUGH_KEY.to_string(),
            Some(Value::String(text)) => text.trim().to_string(),
            Some(Value::Null) => String::new(),
            Some(Value::Bool(flag)) => flag.to_string(),
            Some(Value::Number(number)) => number.to_string(),
            Some(_) => String::new(),
        }
    }

    fn notify_passthrough(&self) {
        let (enabled, key, registered) = {
            let inner = self.shared.inner.lock().unwrap();
            (
                inner.passthrough,
                inner.passthrough_key.clone(),
                inner.passthrough_shortcut_registered,
            )
        };
        self.send(
            "mouse-passthrough-state",
            json!({
                "enabled": enabled,
                "key": key,
                "shortcutRegistered": registered,
            }),
        );
        self.update_tray_menu();
    }

    fn notify_portrait_fit(&self) {
        let fitted = self.shared.inner.lock().unwrap().portrait_fitted;
        self.send("portrait-fit-state", json!({"fitted": fitted}));
    }

    fn ensure_tray(&self) -> bool {
        let mut tray = self.shared.tray.lock().unwrap();
        let passthrough = self.shared.inner.lock().unwrap().passthrough;
        tray.set_passthrough(passthrough);
        tray.set_stealth_enabled(self.is_stealth_enabled());
        if tray.is_active() {
            tray.update_menu();
            return true;
        }
        tray.ensure();
        tray.update_menu();
        tray.is_active()
    }

    fn destroy_tray_if_unused(&self) {
        let tray_enabled =
            self.settings().get("tray_enabled").and_then(Value::as_bool) == Some(true);
        let passthrough = self.shared.inner.lock().unwrap().passthrough;
        let mut tray = self.shared.tray.lock().unwrap();
        tray.set_passthrough(passthrough);
        tray.destroy_if_unused(tray_enabled);
    }

    pub fn update_tray_menu(&self) {
        let passthrough = self.shared.inner.lock().unwrap().passthrough;
        let stealth = self.is_stealth_enabled();
        let mut tray = self.shared.tray.lock().unwrap();
        tray.set_passthrough(passthrough);
        tray.set_stealth_enabled(stealth);
        tray.update_menu();
    }

    pub fn set_interface_language(&self, language: &str) {
        let next = if matches!(language, "zh-CN" | "zh-TW" | "en") {
            language
        } else {
            "zh-CN"
        };
        self.shared.inner.lock().unwrap().interface_language = next.to_string();
        self.shared
            .tray
            .lock()
            .unwrap()
            .set_interface_language(next);
    }

    pub fn current_title(&self) -> String {
        let tray = self.shared.tray.lock().unwrap();
        tray.title()
    }

    pub fn start(&self) {
        let settings = self.settings();
        if settings.get("tray_enabled").and_then(Value::as_bool) == Some(true) {
            self.ensure_tray();
        }
        let key = match settings.get("mouse_passthrough_key") {
            None => DEFAULT_PASSTHROUGH_KEY.to_string(),
            Some(Value::String(text)) => text.trim().to_string(),
            Some(Value::Null) => String::new(),
            Some(Value::Bool(flag)) => flag.to_string(),
            Some(Value::Number(number)) => number.to_string(),
            Some(_) => String::new(),
        };
        {
            let mut inner = self.shared.inner.lock().unwrap();
            inner.passthrough_key = String::new();
            inner.passthrough_key_initialized = true;
        }
        if !key.is_empty() {
            self.register_passthrough_shortcut(&key);
        }
    }

    pub fn dispose(&self) {
        let _ = self.set_keep_awake(false);
        let previous = {
            let mut inner = self.shared.inner.lock().unwrap();
            let was_passthrough = inner.passthrough;
            if let Some(window) = self.main_window() {
                if was_passthrough {
                    window.set_ignore_mouse_events(false, false);
                    if let Some(previous) = inner.previous_always_on_top {
                        window.set_always_on_top(previous);
                    }
                }
            }
            inner.passthrough = false;
            inner.previous_always_on_top = None;
            inner.portrait_fitted = false;
            inner.pre_fit_bounds = None;
            let registered = inner.passthrough_shortcut_registered;
            let key = inner.passthrough_key.clone();
            inner.passthrough_shortcut_registered = false;
            if registered && !key.is_empty() {
                self.shared.deps.global_shortcut.unregister(&key);
            }
            was_passthrough
        };
        let _ = previous;
        self.shared.tray.lock().unwrap().destroy();
    }

    pub fn on_window_closed(&self) {
        let _ = self.set_keep_awake(false);
        {
            let mut inner = self.shared.inner.lock().unwrap();
            inner.opacity = MAX_OPACITY;
            inner.passthrough = false;
            inner.previous_always_on_top = None;
            inner.portrait_fitted = false;
            inner.pre_fit_bounds = None;
        }
        self.destroy_tray_if_unused();
    }

    pub fn set_opacity(&self, value: f64) -> Value {
        let next = clamp_opacity(value);
        self.shared.inner.lock().unwrap().opacity = next;
        if let Some(window) = self.main_window() {
            window.set_opacity(next);
        }
        self.send("window-opacity-changed", json!({"opacity": next}));
        json!({"success": true, "opacity": next})
    }

    pub fn get_opacity(&self) -> Value {
        json!({"success": true, "opacity": self.shared.inner.lock().unwrap().opacity})
    }

    pub fn set_mouse_passthrough(&self, enabled: bool) -> Value {
        let Some(window) = self.main_window() else {
            return json!({"success": false, "error": "主窗口尚未就绪"});
        };
        let next = enabled;
        if next {
            self.ensure_tray();
            let configured_key = self.get_configured_passthrough_key();
            let registered = self
                .shared
                .inner
                .lock()
                .unwrap()
                .passthrough_shortcut_registered;
            if !registered && !configured_key.is_empty() {
                self.register_passthrough_shortcut(&configured_key);
            }
            let shortcut_registered = self
                .shared
                .inner
                .lock()
                .unwrap()
                .passthrough_shortcut_registered;
            let has_recovery_tray = self.shared.tray.lock().unwrap().has_usable_tray();
            if !shortcut_registered && !has_recovery_tray {
                self.destroy_tray_if_unused();
                return json!({
                    "success": false,
                    "error": "无法开启鼠标穿透：全局快捷键不可用且系统托盘图标未就绪，已取消以防窗口无法恢复",
                });
            }
            let was_passthrough = self.shared.inner.lock().unwrap().passthrough;
            if !was_passthrough {
                self.shared.inner.lock().unwrap().previous_always_on_top =
                    Some(window.is_always_on_top());
            }
            window.set_always_on_top(true);
        } else {
            let restore = {
                let inner = self.shared.inner.lock().unwrap();
                if inner.passthrough {
                    inner.previous_always_on_top
                } else {
                    None
                }
            };
            if let Some(previous) = restore {
                window.set_always_on_top(previous);
                self.shared.inner.lock().unwrap().previous_always_on_top = None;
            }
        }
        window.set_ignore_mouse_events(next, next);
        {
            let mut inner = self.shared.inner.lock().unwrap();
            inner.passthrough = next;
        }
        if !next {
            self.destroy_tray_if_unused();
        }
        self.notify_passthrough();
        let inner = self.shared.inner.lock().unwrap();
        json!({
            "success": true,
            "enabled": inner.passthrough,
            "key": inner.passthrough_key,
            "shortcutRegistered": inner.passthrough_shortcut_registered,
        })
    }

    pub fn toggle_mouse_passthrough(&self) -> Value {
        let enabled = self.shared.inner.lock().unwrap().passthrough;
        self.set_mouse_passthrough(!enabled)
    }

    pub fn get_mouse_passthrough(&self) -> Value {
        let (enabled, registered) = {
            let inner = self.shared.inner.lock().unwrap();
            (inner.passthrough, inner.passthrough_shortcut_registered)
        };
        json!({
            "success": true,
            "enabled": enabled,
            "key": self.get_configured_passthrough_key(),
            "shortcutRegistered": registered,
        })
    }

    pub fn set_mouse_passthrough_key(&self, accelerator: Option<&str>, persist: bool) -> Value {
        let normalized = match normalize_passthrough_key(accelerator, &self.shared.deps.platform) {
            Ok(value) => value,
            Err(error) => {
                let message = if error.is_empty() {
                    "快捷键格式无效".to_string()
                } else {
                    error
                };
                return json!({
                    "success": false,
                    "error": message,
                });
            }
        };
        if !normalized.is_empty() && self.has_conflicting_shortcut(&normalized) {
            return json!({"success": false, "error": "该快捷键与老板键冲突，请换一组按键"});
        }
        let registered = self.register_passthrough_shortcut(&normalized);
        if !normalized.is_empty() && !registered {
            return json!({"success": false, "error": "该全局快捷键已被其他程序占用，请换一个组合键"});
        }
        if persist {
            if let Some(save) = &self.shared.deps.save_settings_patch {
                let _ = save(&json!({"mouse_passthrough_key": normalized}));
            }
        }
        self.notify_passthrough();
        let inner = self.shared.inner.lock().unwrap();
        json!({
            "success": true,
            "key": inner.passthrough_key,
            "shortcutRegistered": inner.passthrough_shortcut_registered,
        })
    }

    pub fn sync_passthrough_key(&self, accelerator: &str) -> Value {
        self.set_mouse_passthrough_key(Some(accelerator), false)
    }

    pub fn set_keep_awake(&self, enabled: bool) -> Value {
        match &self.shared.power {
            Some(power) => power.set_keep_awake(enabled),
            None => json!({"success": true, "active": false}),
        }
    }

    pub fn get_portrait_fit(&self) -> Value {
        json!({
            "success": true,
            "fitted": self.shared.inner.lock().unwrap().portrait_fitted,
        })
    }

    pub fn clear_portrait_fit(&self) {
        let mut inner = self.shared.inner.lock().unwrap();
        if !inner.portrait_fitted && inner.pre_fit_bounds.is_none() {
            return;
        }
        inner.portrait_fitted = false;
        inner.pre_fit_bounds = None;
        drop(inner);
        self.notify_portrait_fit();
    }

    pub fn restore_portrait_window(&self) -> Value {
        let Some(window) = self.main_window() else {
            self.clear_portrait_fit();
            return json!({"success": false, "error": "主窗口尚未就绪"});
        };
        let (target_layout, target_bounds) = {
            let mut inner = self.shared.inner.lock().unwrap();
            let layout = if inner.pre_fit_layout.is_empty() {
                "landscape".to_string()
            } else {
                inner.pre_fit_layout.clone()
            };
            let bounds = inner.pre_fit_bounds.take();
            inner.portrait_fitted = false;
            inner.pre_fit_bounds = None;
            (layout, bounds)
        };
        if let Some(restore) = &self.shared.deps.on_portrait_fit_restore {
            restore(&json!({
                "layout": target_layout,
                "bounds": target_bounds.as_ref().map(bounds_value),
            }));
        } else if let Some(bounds) = target_bounds {
            let min_width = if target_layout == "portrait" {
                340
            } else {
                640
            };
            let min_height = if target_layout == "portrait" {
                480
            } else {
                440
            };
            window.set_minimum_size(min_width.min(bounds.width), min_height.min(bounds.height));
            window.set_bounds(bounds);
        }
        self.notify_portrait_fit();
        let result_bounds = target_bounds.unwrap_or_else(|| window.get_bounds());
        json!({
            "success": true,
            "fitted": false,
            "bounds": bounds_value(&result_bounds),
            "layout": target_layout,
        })
    }

    pub fn fit_portrait_window(&self, payload: &Value) -> Value {
        let restore = payload
            .get("restore")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let video_width = value_number(payload.get("videoWidth"));
        let video_height = value_number(payload.get("videoHeight"));
        let already_fitted = self.shared.inner.lock().unwrap().portrait_fitted;
        if restore || (already_fitted && video_width.is_none() && video_height.is_none()) {
            return self.restore_portrait_window();
        }
        if already_fitted {
            return self.restore_portrait_window();
        }
        let Some(window) = self.main_window() else {
            return json!({"success": false, "error": "主窗口尚未就绪"});
        };
        if self.is_stealth_enabled() {
            return json!({"success": false, "error": "请先退出隐身小窗"});
        }
        if window.is_fullscreen() {
            return json!({"success": false, "error": "全屏状态下无法贴合窗口，请先退出全屏"});
        }
        let (Some(vw), Some(vh)) = (video_width, video_height) else {
            return json!({"success": false, "error": "视频画面尺寸尚未就绪，请开始播放后再试"});
        };
        if !vw.is_finite() || !vh.is_finite() || vw <= 0.0 || vh <= 0.0 {
            return json!({"success": false, "error": "视频画面尺寸尚未就绪，请开始播放后再试"});
        }
        let before_normal = window.get_normal_bounds();
        let before_layout = self
            .shared
            .deps
            .get_window_layout
            .as_ref()
            .map(|get| get())
            .unwrap_or_else(|| "landscape".to_string());
        if window.is_maximized() {
            window.unmaximize();
        }
        let current = window.get_bounds();
        let display_area = self.shared.deps.screen.display_matching_work_area(current);
        let bounds = match compute_portrait_fit_bounds(Some(current), Some(display_area), vw, vh) {
            Ok(bounds) => bounds,
            Err(error) => return json!({"success": false, "error": error}),
        };
        {
            let mut inner = self.shared.inner.lock().unwrap();
            inner.pre_fit_bounds = Some(before_normal);
            inner.pre_fit_layout = if before_layout.is_empty() {
                "landscape".to_string()
            } else {
                before_layout
            };
        }
        let (previous_bounds, previous_layout) = {
            let inner = self.shared.inner.lock().unwrap();
            (inner.pre_fit_bounds, inner.pre_fit_layout.clone())
        };
        if let Some(apply) = &self.shared.deps.on_portrait_fit_apply {
            apply(&json!({
                "previousBounds": previous_bounds.as_ref().map(bounds_value),
                "previousLayout": previous_layout,
                "bounds": bounds_value(&bounds),
            }));
        } else {
            window.set_minimum_size(340.min(bounds.width), 480.min(bounds.height));
            window.set_bounds(bounds);
        }
        self.shared.inner.lock().unwrap().portrait_fitted = true;
        self.notify_portrait_fit();
        json!({"success": true, "fitted": true, "bounds": bounds_value(&bounds), "layout": "portrait"})
    }

    pub fn save_video_screenshot(&self, payload: &Value) -> Value {
        let Some(data_url) = payload.get("dataUrl").and_then(Value::as_str) else {
            return json!({"success": false, "error": "截图数据无效"});
        };
        let series_title = payload
            .get("seriesTitle")
            .and_then(Value::as_str)
            .unwrap_or("");
        let vid_index = value_number(payload.get("vidIndex")).unwrap_or(0.0);
        let mut base_dir: Option<PathBuf> = None;
        if let Some(get_path) = &self.shared.deps.get_path {
            for kind in ["pictures", "downloads", "userData"] {
                if let Some(path) = get_path(kind) {
                    if !path.as_os_str().is_empty() {
                        base_dir = Some(path);
                    }
                    if base_dir.is_some() {
                        break;
                    }
                }
            }
        }
        let Some(base_dir) = base_dir else {
            return json!({"success": false, "error": "无法定位本机图片保存目录"});
        };
        let sequence = {
            let mut inner = self.shared.inner.lock().unwrap();
            inner.screenshot_seq = (inner.screenshot_seq + 1) % 1000;
            inner.screenshot_seq
        };
        match save_video_screenshot(&base_dir, data_url, series_title, vid_index, sequence) {
            Ok(saved) => json!({
                "success": true,
                "filePath": saved.file_path.to_string_lossy(),
                "fileName": saved.file_name,
            }),
            Err(error) => json!({"success": false, "error": error}),
        }
    }

    pub fn hide_to_tray(&self) -> Value {
        let Some(window) = self.main_window() else {
            return json!({"success": false, "error": "主窗口尚未就绪"});
        };
        self.ensure_tray();
        let usable = self.shared.tray.lock().unwrap().has_usable_tray();
        if !usable {
            return json!({"success": false, "error": "系统托盘不可用，无法隐藏到托盘"});
        }
        if self.shared.inner.lock().unwrap().passthrough {
            let _ = self.set_mouse_passthrough(false);
        }
        window.hide();
        json!({"success": true})
    }

    pub fn show_main_window(&self) {
        if let Some(before_show) = &self.shared.deps.on_before_show {
            before_show();
        }
        let Some(window) = self.main_window() else {
            if let Some(activate) = &self.shared.deps.on_activate {
                activate();
            }
            return;
        };
        if self.shared.inner.lock().unwrap().passthrough {
            let _ = self.set_mouse_passthrough(false);
        }
        if window.is_minimized() {
            window.restore();
        }
        window.show();
        window.focus();
    }

    pub fn sync_tray_setting(&self, enabled: bool) -> Value {
        if enabled {
            self.ensure_tray();
        } else {
            self.destroy_tray_if_unused();
        }
        json!({"success": true, "enabled": enabled})
    }

    pub fn handle_window_close(&self) -> bool {
        if self
            .shared
            .deps
            .is_quitting
            .as_ref()
            .map(|check| check())
            .unwrap_or(false)
        {
            return false;
        }
        if self.settings().get("tray_enabled").and_then(Value::as_bool) == Some(true) {
            let result = self.hide_to_tray();
            if result["success"] == true {
                return true;
            }
        }
        false
    }

    pub fn dispatch_tray_action(&self, action: TrayMenuAction) {
        match action {
            TrayMenuAction::ShowMainWindow => self.show_main_window(),
            TrayMenuAction::DisablePassthrough => {
                let _ = self.set_mouse_passthrough(false);
            }
            TrayMenuAction::ExitStealth => {
                if let Some(exit) = &self.shared.deps.on_exit_stealth {
                    exit();
                }
            }
            TrayMenuAction::Quit => {
                if let Some(quit) = &self.shared.deps.on_quit {
                    quit();
                }
            }
        }
    }

    /// Exposed for the window controller's tray-menu coordinate tests.
    pub fn tray_menu_items(&self) -> Vec<crate::tray::TrayMenuItem> {
        let tray = self.shared.tray.lock().unwrap();
        tray.menu_items()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boss_key::MemoryShortcutBackend;
    use crate::system::{CommandOutput, SpawnedProcess};
    use crate::tray::TrayMenuItem;
    use crate::window::{DisplayInfo, WorkArea};
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    const SAMPLE_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";

    struct FakeTray {
        destroyed: AtomicBool,
        menu: Mutex<Vec<TrayMenuItem>>,
        tooltip: Mutex<String>,
        destroy_count: AtomicUsize,
    }

    impl FakeTray {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                destroyed: AtomicBool::new(false),
                menu: Mutex::new(Vec::new()),
                tooltip: Mutex::new(String::new()),
                destroy_count: AtomicUsize::new(0),
            })
        }
    }

    impl TrayBackend for FakeTray {
        fn set_tooltip(&self, text: &str) -> Result<(), String> {
            *self.tooltip.lock().unwrap() = text.to_string();
            Ok(())
        }
        fn set_menu(&self, items: &[TrayMenuItem]) -> Result<(), String> {
            *self.menu.lock().unwrap() = items.to_vec();
            Ok(())
        }
        fn destroy(&self) -> Result<(), String> {
            self.destroyed.store(true, Ordering::SeqCst);
            self.destroy_count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn is_destroyed(&self) -> bool {
            self.destroyed.load(Ordering::SeqCst)
        }
    }

    struct FakeWindow {
        state: Mutex<FakeWindowState>,
        content_view: Mutex<Option<u64>>,
    }

    struct FakeWindowState {
        opacity: f64,
        ignored: bool,
        forward: bool,
        always_on_top: bool,
        hidden: bool,
        minimized: bool,
        maximized: bool,
        fullscreen: bool,
        bounds: Bounds,
        minimum: (i64, i64),
        sends: Vec<(String, Value)>,
        focus_calls: usize,
    }

    impl FakeWindow {
        fn new(bounds: Bounds) -> Arc<Self> {
            Arc::new(Self {
                state: Mutex::new(FakeWindowState {
                    opacity: 1.0,
                    ignored: false,
                    forward: false,
                    always_on_top: false,
                    hidden: false,
                    minimized: false,
                    maximized: false,
                    fullscreen: false,
                    bounds,
                    minimum: (900, 620),
                    sends: Vec::new(),
                    focus_calls: 0,
                }),
                content_view: Mutex::new(Some(7)),
            })
        }
    }

    impl WindowBackend for FakeWindow {
        fn is_destroyed(&self) -> bool {
            false
        }
        fn is_visible(&self) -> bool {
            !self.state.lock().unwrap().hidden
        }
        fn is_minimized(&self) -> bool {
            self.state.lock().unwrap().minimized
        }
        fn is_maximized(&self) -> bool {
            self.state.lock().unwrap().maximized
        }
        fn is_fullscreen(&self) -> bool {
            self.state.lock().unwrap().fullscreen
        }
        fn is_always_on_top(&self) -> bool {
            self.state.lock().unwrap().always_on_top
        }
        fn set_always_on_top(&self, value: bool) {
            self.state.lock().unwrap().always_on_top = value;
        }
        fn set_opacity(&self, opacity: f64) {
            self.state.lock().unwrap().opacity = opacity;
        }
        fn set_ignore_mouse_events(&self, ignore: bool, forward: bool) {
            let mut state = self.state.lock().unwrap();
            state.ignored = ignore;
            state.forward = forward;
        }
        fn get_bounds(&self) -> Bounds {
            self.state.lock().unwrap().bounds
        }
        fn get_normal_bounds(&self) -> Bounds {
            self.state.lock().unwrap().bounds
        }
        fn set_bounds(&self, bounds: Bounds) {
            self.state.lock().unwrap().bounds = bounds;
        }
        fn get_minimum_size(&self) -> (i64, i64) {
            self.state.lock().unwrap().minimum
        }
        fn set_minimum_size(&self, width: i64, height: i64) {
            self.state.lock().unwrap().minimum = (width, height);
        }
        fn hide(&self) {
            self.state.lock().unwrap().hidden = true;
        }
        fn show(&self) {
            self.state.lock().unwrap().hidden = false;
        }
        fn focus(&self) {
            self.state.lock().unwrap().focus_calls += 1;
        }
        fn restore(&self) {
            self.state.lock().unwrap().minimized = false;
        }
        fn unmaximize(&self) {
            self.state.lock().unwrap().maximized = false;
        }
        fn set_full_screen(&self, value: bool) {
            self.state.lock().unwrap().fullscreen = value;
        }
        fn send_renderer(&self, channel: &str, payload: Value) {
            self.state
                .lock()
                .unwrap()
                .sends
                .push((channel.to_string(), payload));
        }
    }

    struct FakeScreen {
        area: WorkArea,
    }

    impl ScreenBackend for FakeScreen {
        fn primary_display(&self) -> Option<DisplayInfo> {
            Some(DisplayInfo {
                id: 1,
                work_area: self.area,
            })
        }
        fn display_matching(&self, _bounds: Bounds) -> Option<DisplayInfo> {
            Some(DisplayInfo {
                id: 1,
                work_area: self.area,
            })
        }
    }

    fn fixture() -> (
        Arc<FakeWindow>,
        Arc<FakeTray>,
        Arc<MemoryShortcutBackend>,
        Arc<Mutex<Value>>,
        Arc<Mutex<Vec<(String, Value)>>>,
        DesktopUxController,
        tempfile_dir::TempDir,
    ) {
        let window = FakeWindow::new(Bounds {
            x: 200,
            y: 120,
            width: 1100,
            height: 760,
        });
        let tray = FakeTray::new();
        let shortcut = Arc::new(MemoryShortcutBackend::default());
        let settings = Arc::new(Mutex::new(json!({
            "tray_enabled": false,
            "mouse_passthrough_key": "CommandOrControl+Shift+T"
        })));
        let events = Arc::new(Mutex::new(Vec::new()));
        let tmp = tempfile_dir::TempDir::new();
        let mut deps = DesktopUxDeps::new(
            "linux",
            shortcut.clone(),
            Box::new({
                let window = window.clone();
                move || Some(window.clone() as Arc<dyn WindowBackend>)
            }),
            Arc::new(FakeScreen {
                area: WorkArea {
                    x: 0,
                    y: 0,
                    width: 1440,
                    height: 900,
                },
            }),
            Box::new({
                let settings = settings.clone();
                move || Ok(settings.lock().unwrap().clone())
            }),
        );
        deps.tray_backend = Some(tray.clone());
        deps.power_backend = Some(Arc::new(crate::power::MemoryPowerBackend::default()));
        deps.icon_path = String::new();
        deps.tray_has_visible_icon = false;
        deps.save_settings_patch = Some(Box::new({
            let settings = settings.clone();
            move |patch: &Value| {
                let mut current = settings.lock().unwrap().clone();
                if let (Some(target), Some(patch_obj)) =
                    (current.as_object_mut(), patch.as_object())
                {
                    for (key, value) in patch_obj {
                        target.insert(key.clone(), value.clone());
                    }
                }
                *settings.lock().unwrap() = current;
                Ok(())
            }
        }));
        deps.send_to_renderer = Some(Box::new({
            let events = events.clone();
            move |channel: &str, payload: Value| {
                events.lock().unwrap().push((channel.to_string(), payload));
            }
        }));
        deps.get_path = Some(Box::new({
            let dir = tmp.path.clone();
            move |kind: &str| {
                if kind == "pictures" {
                    Some(dir.clone())
                } else {
                    None
                }
            }
        }));
        let controller = DesktopUxController::new(deps);
        (window, tray, shortcut, settings, events, controller, tmp)
    }

    // Minimal temp dir helper avoiding additional dependencies.
    mod tempfile_dir {
        use std::path::PathBuf;
        pub struct TempDir {
            pub path: PathBuf,
        }
        impl TempDir {
            pub fn new() -> Self {
                let base = std::env::temp_dir().join(format!(
                    "hg-desktop-ux-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_nanos()
                ));
                let _ = std::fs::create_dir_all(&base);
                Self { path: base }
            }
        }
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.path);
            }
        }
    }

    #[test]
    fn opacity_passthrough_shortcut_recovery_keep_awake_portrait_and_screenshot() {
        let (window, tray, shortcut, settings, events, controller, tmp) = fixture();
        let op = controller.set_opacity(0.5);
        assert_eq!(op["opacity"], 0.5);
        assert_eq!(window.state.lock().unwrap().opacity, 0.5);

        let pt_on = controller.set_mouse_passthrough(true);
        assert_eq!(pt_on["success"], true);
        assert_eq!(pt_on["enabled"], true);
        assert_eq!(window.state.lock().unwrap().ignored, true);
        assert_eq!(window.state.lock().unwrap().forward, true);
        assert_eq!(window.state.lock().unwrap().always_on_top, true);
        assert!(shortcut.is_registered("CommandOrControl+Shift+T"));
        assert_eq!(
            tray.menu.lock().unwrap().len(),
            4,
            "tray menu shows disable passthrough"
        );

        assert!(shortcut.trigger("CommandOrControl+Shift+T"));
        assert_eq!(window.state.lock().unwrap().ignored, false);
        assert_eq!(window.state.lock().unwrap().always_on_top, false);
        assert_eq!(controller.get_mouse_passthrough()["enabled"], false);

        let key_res = controller.set_mouse_passthrough_key(Some("Alt+Shift+P"), true);
        assert_eq!(key_res["success"], true);
        assert_eq!(key_res["key"], "Alt+Shift+P");
        assert_eq!(
            settings.lock().unwrap()["mouse_passthrough_key"],
            "Alt+Shift+P"
        );

        assert_eq!(controller.set_keep_awake(true)["active"], true);
        assert_eq!(controller.set_keep_awake(false)["active"], false);

        let original = window.state.lock().unwrap().bounds;
        let fit = controller.fit_portrait_window(&json!({"videoWidth": 1080, "videoHeight": 1920}));
        assert_eq!(fit["success"], true);
        assert_eq!(fit["fitted"], true);
        let fitted_bounds = window.state.lock().unwrap().bounds;
        assert!(fitted_bounds.width < fitted_bounds.height);
        assert_eq!(
            window.state.lock().unwrap().minimum,
            (340.min(fitted_bounds.width), 480.min(fitted_bounds.height))
        );
        assert_eq!(controller.get_portrait_fit()["fitted"], true);
        let restored = controller.fit_portrait_window(&json!({"restore": true}));
        assert_eq!(restored["success"], true);
        assert_eq!(restored["fitted"], false);
        assert_eq!(window.state.lock().unwrap().bounds, original);
        assert_eq!(
            window.state.lock().unwrap().minimum,
            (640.min(original.width), 440.min(original.height))
        );
        assert_eq!(controller.get_portrait_fit()["fitted"], false);

        let shot = controller.save_video_screenshot(&json!({
            "dataUrl": format!("data:image/png;base64,{SAMPLE_PNG}"),
            "seriesTitle": "测试/短剧:01",
            "vidIndex": 5,
        }));
        assert_eq!(shot["success"], true, "{shot}");
        assert!(shot["fileName"].as_str().unwrap().contains("第5集"));
        assert!(std::path::Path::new(shot["filePath"].as_str().unwrap()).exists());
        // Second screenshot has a unique filename.
        let shot2 = controller.save_video_screenshot(&json!({
            "dataUrl": format!("data:image/png;base64,{SAMPLE_PNG}"),
            "seriesTitle": "测试/短剧:01",
            "vidIndex": 5,
        }));
        assert_ne!(shot["fileName"], shot2["fileName"]);

        let events = events.lock().unwrap();
        assert!(events
            .iter()
            .any(|(channel, _)| channel == "window-opacity-changed"));
        assert!(events
            .iter()
            .any(|(channel, _)| channel == "mouse-passthrough-state"));
        assert!(events
            .iter()
            .any(|(channel, _)| channel == "portrait-fit-state"));
        let _ = tmp;
    }

    #[test]
    fn refuses_passthrough_lockout_and_rolls_back_failed_shortcut_change() {
        let window = FakeWindow::new(Bounds {
            x: 0,
            y: 0,
            width: 1000,
            height: 700,
        });
        let shortcut = Arc::new(MemoryShortcutBackend::default());
        let settings = Arc::new(Mutex::new(json!({
            "tray_enabled": false,
            "mouse_passthrough_key": "CommandOrControl+Shift+T"
        })));
        let mut deps = DesktopUxDeps::new(
            "linux",
            shortcut.clone(),
            Box::new({
                let window = window.clone();
                move || Some(window.clone() as Arc<dyn WindowBackend>)
            }),
            Arc::new(FakeScreen {
                area: WorkArea {
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                },
            }),
            Box::new({
                let settings = settings.clone();
                move || Ok(settings.lock().unwrap().clone())
            }),
        );
        deps.icon_path = "/nonexistent/icon.png".to_string();
        deps.tray_has_visible_icon = false;
        // Sabotage initial registration by pre-registering the default chord.
        shortcut
            .register("CommandOrControl+Shift+T", Arc::new(|| {}))
            .unwrap();
        // Occupy a second chord too.
        shortcut.register("Alt+Shift+T", Arc::new(|| {})).unwrap();
        let controller = DesktopUxController::new(deps);
        let blocked = controller.set_mouse_passthrough(true);
        assert_eq!(blocked["success"], false);
        assert!(blocked["error"]
            .as_str()
            .unwrap()
            .contains("无法开启鼠标穿透"));
        assert_eq!(controller.get_mouse_passthrough()["enabled"], false);

        // Release the fixture reservations and register the default key.
        shortcut.unregister("CommandOrControl+Shift+T");
        shortcut.unregister("Alt+Shift+T");
        let registered = controller.set_mouse_passthrough_key(Some("Alt+Shift+T"), true);
        assert_eq!(registered["success"], true);
        assert!(shortcut.is_registered("Alt+Shift+T"));

        // A conflict-free key change passes validation; an occupied valid key fails.
        shortcut.register("Alt+Shift+P", Arc::new(|| {})).unwrap();
        let failed = controller.set_mouse_passthrough_key(Some("Alt+Shift+P"), true);
        assert_eq!(failed["success"], false);
        assert!(shortcut.is_registered("Alt+Shift+T"));
        assert_eq!(controller.get_mouse_passthrough()["key"], "Alt+Shift+T");
        // Invalid accelerators are rejected without touching the current key.
        assert_eq!(
            controller.set_mouse_passthrough_key(Some("T"), true)["success"],
            false
        );
        assert_eq!(
            controller.set_mouse_passthrough_key(Some("Space"), true)["success"],
            false
        );

        // Boss-key conflict rejection and tray-unavailable hideToTray failure.
        let wake_secret = Arc::new(Mutex::new(false));
        let before_show = Arc::new(AtomicUsize::new(0));
        let settings2 = Arc::new(Mutex::new(json!({
            "tray_enabled": true,
            "mouse_passthrough_key": ""
        })));
        let shortcut2 = Arc::new(MemoryShortcutBackend::default());
        let mut deps2 = DesktopUxDeps::new(
            "linux",
            shortcut2.clone(),
            Box::new({
                let window = window.clone();
                move || Some(window.clone() as Arc<dyn WindowBackend>)
            }),
            Arc::new(FakeScreen {
                area: WorkArea {
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                },
            }),
            Box::new({
                let settings2 = settings2.clone();
                move || Ok(settings2.lock().unwrap().clone())
            }),
        );
        deps2.icon_path = "/nonexistent/icon.png".to_string();
        deps2.tray_has_visible_icon = false;
        deps2.get_conflicting_shortcut = Some(Box::new(|| Some("Control+Shift+H".to_string())));
        deps2.on_before_show = Some(Box::new({
            let before_show = before_show.clone();
            move || {
                before_show.fetch_add(1, Ordering::SeqCst);
            }
        }));
        let controller2 = DesktopUxController::new(deps2);
        controller2.start();
        assert_eq!(controller2.get_mouse_passthrough()["key"], "");
        assert_eq!(
            controller2.set_mouse_passthrough_key(Some("Control+Shift+H"), true)["success"],
            false
        );
        let hide = controller2.hide_to_tray();
        assert_eq!(
            hide["success"], false,
            "tray unavailable must not hide window"
        );
        controller2.show_main_window();
        assert_eq!(before_show.load(Ordering::SeqCst), 1);
        let _ = wake_secret;
    }

    #[test]
    fn tray_actions_close_to_tray_and_language() {
        let (window, tray, _shortcut, settings, _events, controller, _tmp) = fixture();
        controller.start();
        // tray_enabled false -> close is not intercepted.
        assert!(!controller.handle_window_close());
        *settings.lock().unwrap() = json!({
            "tray_enabled": true,
            "mouse_passthrough_key": "CommandOrControl+Shift+T"
        });
        controller.sync_tray_setting(true);
        assert!(tray.menu.lock().unwrap().len() >= 3);
        assert!(controller.handle_window_close());
        assert_eq!(window.state.lock().unwrap().hidden, true);

        // Showing main window restores visibility and focuses it.
        controller.set_mouse_passthrough_key(Some("Alt+Shift+P"), true);
        controller.set_mouse_passthrough(true);
        controller.show_main_window();
        assert_eq!(window.state.lock().unwrap().hidden, false);
        assert_eq!(controller.get_mouse_passthrough()["enabled"], false);
        assert!(window.state.lock().unwrap().focus_calls >= 1);

        // Tray actions dispatch through controller callbacks.
        let quits = Arc::new(AtomicUsize::new(0));
        let exits = Arc::new(AtomicUsize::new(0));
        let mut deps = DesktopUxDeps::new(
            "linux",
            Arc::new(MemoryShortcutBackend::default()),
            Box::new({
                let window = window.clone();
                move || Some(window.clone() as Arc<dyn WindowBackend>)
            }),
            Arc::new(FakeScreen {
                area: WorkArea {
                    x: 0,
                    y: 0,
                    width: 1440,
                    height: 900,
                },
            }),
            Box::new(move || Ok(json!({"tray_enabled": true}))),
        );
        deps.tray_backend = Some(tray.clone());
        deps.on_quit = Some(Box::new({
            let quits = quits.clone();
            move || {
                quits.fetch_add(1, Ordering::SeqCst);
            }
        }));
        deps.on_exit_stealth = Some(Box::new({
            let exits = exits.clone();
            move || {
                exits.fetch_add(1, Ordering::SeqCst);
            }
        }));
        deps.is_stealth_enabled = Some(Box::new(|| true));
        deps.app_title = APP_TITLE.to_string();
        deps.interface_language = "en".to_string();
        let controller3 = DesktopUxController::new(deps);
        assert_eq!(controller3.current_title(), "Hongguo Drama");
        controller3.set_interface_language("zh-TW");
        assert_eq!(controller3.current_title(), "紅果短劇");
        controller3.start();
        let items = controller3.tray_menu_items();
        assert!(items
            .iter()
            .any(|item| item.action == Some(TrayMenuAction::ExitStealth)));
        controller3.dispatch_tray_action(TrayMenuAction::Quit);
        controller3.dispatch_tray_action(TrayMenuAction::ExitStealth);
        assert_eq!(quits.load(Ordering::SeqCst), 1);
        assert_eq!(exits.load(Ordering::SeqCst), 1);

        // Missing tray icon has no usable recovery tray for passthrough lockout.
        let mut deps4 = DesktopUxDeps::new(
            "linux",
            Arc::new(MemoryShortcutBackend::default()),
            Box::new(|| None),
            Arc::new(FakeScreen {
                area: WorkArea {
                    x: 0,
                    y: 0,
                    width: 1440,
                    height: 900,
                },
            }),
            Box::new(|| Ok(json!({}))),
        );
        deps4.tray_backend = None;
        let controller4 = DesktopUxController::new(deps4);
        assert_eq!(controller4.set_mouse_passthrough(true)["success"], false);
    }
}
