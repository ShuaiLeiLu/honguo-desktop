//! Window control, layout switching, zoom, always-on-top, fullscreen/immersive
//! handling and main-window state persistence compatible with `main.js` and
//! `src/native/window-layout.js`.

pub use hg_core::window_layout::*;

use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VisibleOnAllWorkspacesOptions {
    pub visible_on_full_screen: bool,
    pub skip_transform_process_type: bool,
}

pub trait ScreenBackend: Send + Sync {
    fn cursor_screen_point(&self) -> ScreenPoint {
        ScreenPoint { x: 0.0, y: 0.0 }
    }

    fn display_nearest_point_work_area(&self, _point: ScreenPoint) -> WorkArea {
        self.primary_work_area().unwrap_or(WorkArea {
            x: 0,
            y: 0,
            width: 1280,
            height: 800,
        })
    }

    fn display_matching(&self, bounds: Bounds) -> Option<DisplayInfo> {
        let _ = bounds;
        self.primary_display()
    }

    fn all_displays(&self) -> Vec<DisplayInfo> {
        self.primary_display().into_iter().collect()
    }

    fn primary_display(&self) -> Option<DisplayInfo>;

    fn primary_work_area(&self) -> Option<WorkArea> {
        self.primary_display().map(|display| display.work_area)
    }

    fn display_matching_work_area(&self, bounds: Bounds) -> WorkArea {
        self.display_matching(bounds)
            .map(|display| display.work_area)
            .or_else(|| self.primary_work_area())
            .unwrap_or(WorkArea {
                x: 0,
                y: 0,
                width: 1280,
                height: 800,
            })
    }
}

pub trait WindowBackend: Send + Sync {
    fn is_destroyed(&self) -> bool {
        false
    }
    fn is_visible(&self) -> bool {
        true
    }
    fn is_minimized(&self) -> bool {
        false
    }
    fn is_maximized(&self) -> bool {
        false
    }
    fn is_focused(&self) -> bool {
        false
    }
    fn is_fullscreen(&self) -> bool {
        false
    }
    fn is_always_on_top(&self) -> bool;
    fn set_always_on_top(&self, value: bool);
    fn set_opacity(&self, opacity: f64);
    fn set_ignore_mouse_events(&self, ignore: bool, forward: bool);
    fn get_bounds(&self) -> Bounds;
    fn get_normal_bounds(&self) -> Bounds {
        self.get_bounds()
    }
    fn set_bounds(&self, bounds: Bounds);
    fn get_minimum_size(&self) -> (i64, i64) {
        (0, 0)
    }
    fn set_minimum_size(&self, width: i64, height: i64);
    fn hide(&self);
    fn show(&self);
    fn focus(&self);
    fn restore(&self) {
        self.show();
    }
    fn maximize(&self) {}
    fn unmaximize(&self) {}
    fn set_full_screen(&self, value: bool);
    fn wait_leave_full_screen(&self, timeout_ms: u64) -> Result<(), String> {
        let _ = timeout_ms;
        Ok(())
    }
    fn set_fullscreenable(&self, value: bool) {
        let _ = value;
    }
    fn is_visible_on_all_workspaces(&self) -> bool {
        false
    }
    fn set_visible_on_all_workspaces(&self, value: bool, options: VisibleOnAllWorkspacesOptions) {
        let _ = value;
        let _ = options;
    }
    fn set_window_button_visibility(&self, visible: bool) {
        let _ = visible;
    }
    fn set_zoom_factor(&self, scale: f64) {
        let _ = scale;
    }
    fn get_title(&self) -> String {
        String::new()
    }
    fn content_view(&self) -> Option<u64> {
        None
    }
    fn set_content_view(&self, view: Option<u64>) -> Result<(), String> {
        let _ = view;
        Ok(())
    }
    fn set_close_handler(&self, handler: Box<dyn Fn() + Send + Sync>) {
        let _ = handler;
    }
    fn send_renderer(&self, channel: &str, payload: Value) {
        let _ = channel;
        let _ = payload;
    }
    fn focus_renderer(&self) {}
    fn close(&self) {}
    fn destroy(&self) {
        self.close();
    }
}

/// Restore the main window using the screen's display list and primary
/// fallback, matching `restoreMainWindowBounds` in `window-layout.js`.
pub fn restore_main_window_bounds_with_screen(
    saved: Option<&Value>,
    screen: &dyn ScreenBackend,
) -> Option<RestoredWindow> {
    let saved = saved?;
    let obj = saved.as_object()?;
    let schema = obj.get("schemaVersion").and_then(Value::as_i64)?;
    if schema != WINDOW_STATE_SCHEMA_VERSION {
        return None;
    }
    let display_id = obj.get("displayId").and_then(Value::as_i64);
    let displays = screen.all_displays();
    let chosen = display_id
        .and_then(|id| displays.iter().find(|display| display.id == id).cloned())
        .or_else(|| screen.primary_display())?;
    restore_main_window_bounds(Some(saved), &[chosen])
}

pub struct WindowDeps {
    pub platform: String,
    pub get_window: Box<dyn Fn() -> Option<Arc<dyn WindowBackend>> + Send + Sync>,
    pub screen: Arc<dyn ScreenBackend>,
    pub get_settings: Box<dyn Fn() -> Result<Value, String> + Send + Sync>,
    pub save_settings: Box<dyn Fn(&Value) -> Result<(), String> + Send + Sync>,
    pub send_to_renderer: Option<Box<dyn Fn(&str, Value) + Send + Sync>>,
    pub get_portrait_fitted: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    pub clear_portrait_fit: Option<Box<dyn Fn() + Send + Sync>>,
    pub close_episode_panel: Option<Box<dyn Fn() + Send + Sync>>,
    pub is_stealth_enabled: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    pub is_quitting: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    pub close_to_tray: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    pub now_ms: Option<Box<dyn Fn() -> i64 + Send + Sync>>,
}

impl WindowDeps {
    pub fn new(
        platform: &str,
        get_window: Box<dyn Fn() -> Option<Arc<dyn WindowBackend>> + Send + Sync>,
        screen: Arc<dyn ScreenBackend>,
        get_settings: Box<dyn Fn() -> Result<Value, String> + Send + Sync>,
        save_settings: Box<dyn Fn(&Value) -> Result<(), String> + Send + Sync>,
    ) -> Self {
        Self {
            platform: platform.to_string(),
            get_window,
            screen,
            get_settings,
            save_settings,
            send_to_renderer: None,
            get_portrait_fitted: None,
            clear_portrait_fit: None,
            close_episode_panel: None,
            is_stealth_enabled: None,
            is_quitting: None,
            close_to_tray: None,
            now_ms: None,
        }
    }
}

fn system_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowCreation {
    pub layout: String,
    pub bounds: Bounds,
    pub min_width: i64,
    pub min_height: i64,
    pub restored: bool,
}

struct WindowStateMemory {
    last_normal: Option<WindowState>,
    entering_full_screen: bool,
    persist_due_at: Option<i64>,
}

struct WindowInner {
    layout: String,
    landscape_bounds: Option<Bounds>,
    portrait_bounds: Option<Bounds>,
    layout_changing: bool,
    layout_memory_suppressed_until: i64,
    memory: WindowStateMemory,
}

pub struct WindowController {
    deps: WindowDeps,
    state: Mutex<WindowInner>,
}

impl WindowController {
    pub fn new(deps: WindowDeps) -> Self {
        Self {
            deps,
            state: Mutex::new(WindowInner {
                layout: "landscape".to_string(),
                landscape_bounds: None,
                portrait_bounds: None,
                layout_changing: false,
                layout_memory_suppressed_until: 0,
                memory: WindowStateMemory {
                    last_normal: None,
                    entering_full_screen: false,
                    persist_due_at: None,
                },
            }),
        }
    }

    fn now_ms(&self) -> i64 {
        self.deps
            .now_ms
            .as_ref()
            .map(|clock| clock())
            .unwrap_or_else(system_now_ms)
    }

    fn send(&self, channel: &str, payload: Value) {
        if let Some(send) = &self.deps.send_to_renderer {
            send(channel, payload);
        }
    }

    fn settings(&self) -> Value {
        (self.deps.get_settings)().unwrap_or_else(|_| json!({}))
    }

    /// Mirrors `createWindow` restore logic and returns initial creation
    /// bounds, layout and minimum sizes.
    pub fn restore_for_new_window(&self) -> WindowCreation {
        let settings = self.settings();
        let restored = restore_main_window_bounds_with_screen(
            settings.get("main_window_state"),
            self.deps.screen.as_ref(),
        );
        let primary_area = self.deps.screen.primary_work_area();
        let initial_bounds = primary_area
            .map(fit_initial_window_bounds)
            .unwrap_or(Bounds {
                x: 0,
                y: 0,
                width: DEFAULT_INITIAL_WIDTH,
                height: DEFAULT_INITIAL_HEIGHT,
            });
        if let Some(restored) = restored {
            let bounds = Bounds {
                x: restored.x,
                y: restored.y,
                width: restored.width,
                height: restored.height,
            };
            let mut state = self.state.lock().unwrap();
            state.layout = restored.layout.clone();
            if restored.layout == "portrait" {
                state.portrait_bounds = Some(bounds);
                state.landscape_bounds = None;
            } else {
                state.landscape_bounds = Some(bounds);
                state.portrait_bounds = None;
            }
            WindowCreation {
                layout: restored.layout,
                bounds,
                min_width: restored.min_width,
                min_height: restored.min_height,
                restored: true,
            }
        } else {
            let mut state = self.state.lock().unwrap();
            state.layout = "landscape".to_string();
            state.landscape_bounds = None;
            state.portrait_bounds = None;
            WindowCreation {
                layout: "landscape".to_string(),
                bounds: initial_bounds,
                min_width: 640.min(initial_bounds.width),
                min_height: 440.min(initial_bounds.height),
                restored: false,
            }
        }
    }

    pub fn layout(&self) -> String {
        self.state.lock().unwrap().layout.clone()
    }

    pub fn sync_main_window_scale(&self) -> f64 {
        let settings = self.settings();
        let scale = get_window_scale(settings.get("ui_zoom").and_then(Value::as_f64));
        if let Some(win) = (self.deps.get_window)() {
            if !win.is_destroyed() {
                win.set_zoom_factor(scale);
            }
        }
        scale
    }

    pub fn change_window_zoom(&self, direction: &str) -> Value {
        let result: Result<f64, String> = (|| {
            let settings = self.settings();
            let next =
                save_window_zoom(settings.get("ui_zoom").and_then(Value::as_f64), direction)?;
            let mut merged = settings.as_object().cloned().unwrap_or_default();
            merged.insert("ui_zoom".to_string(), json!(next));
            (self.deps.save_settings)(&Value::Object(merged))?;
            Ok(next)
        })();
        match result {
            Ok(_) => {
                let zoom = self.sync_main_window_scale();
                self.send("interface-zoom-changed", json!(zoom));
                json!({"success": true, "zoom": zoom})
            }
            Err(_) => {
                let error = "界面大小保存失败，请检查磁盘空间或目录权限后重试。".to_string();
                self.send("storage-error", json!({"error": error}));
                json!({"success": false, "error": error})
            }
        }
    }

    pub fn handle_get_always_on_top(&self) -> Result<bool, String> {
        let win = (self.deps.get_window)().ok_or_else(|| "窗口请求无效".to_string())?;
        if win.is_destroyed() {
            return Err("窗口请求无效".to_string());
        }
        Ok(win.is_always_on_top())
    }

    pub fn handle_set_always_on_top(&self, value: &Value) -> Result<bool, String> {
        let win = (self.deps.get_window)().ok_or_else(|| "窗口请求无效".to_string())?;
        if win.is_destroyed() {
            return Err("窗口请求无效".to_string());
        }
        let Some(enabled) = value.as_bool() else {
            return Err("置顶状态无效".to_string());
        };
        win.set_always_on_top(enabled);
        Ok(win.is_always_on_top())
    }

    pub fn set_window_buttons_visible(&self, visible: &Value) -> Value {
        let Some(visible) = visible.as_bool() else {
            return json!({"success": false, "error": "窗口按钮请求无效"});
        };
        let Some(win) = (self.deps.get_window)() else {
            return json!({"success": false, "error": "窗口按钮请求无效"});
        };
        if win.is_destroyed() {
            return json!({"success": false, "error": "窗口按钮请求无效"});
        }
        if self.deps.platform == "darwin" {
            win.set_window_button_visibility(visible);
        }
        json!({"success": true, "visible": visible})
    }

    pub fn set_full_screen(&self, enabled: bool) -> Result<bool, String> {
        let win = (self.deps.get_window)().ok_or_else(|| "窗口请求无效".to_string())?;
        if win.is_destroyed() {
            return Err("窗口请求无效".to_string());
        }
        win.set_full_screen(enabled);
        Ok(win.is_fullscreen())
    }

    fn suppress_layout_memory(&self, quiet_ms: i64) {
        let mut state = self.state.lock().unwrap();
        state.layout_memory_suppressed_until = self.now_ms() + quiet_ms;
    }

    pub fn set_window_layout(&self, mode: &str) -> Value {
        let Some(win) = (self.deps.get_window)() else {
            return json!({"success": false, "error": "无法切换窗口布局"});
        };
        if win.is_destroyed() || !["portrait", "landscape", "immersive"].contains(&mode) {
            return json!({"success": false, "error": "无法切换窗口布局"});
        }
        if self
            .deps
            .is_stealth_enabled
            .as_ref()
            .map(|check| check())
            .unwrap_or(false)
        {
            return json!({"success": false, "error": "请先退出隐身小窗"});
        }
        {
            let state = self.state.lock().unwrap();
            if state.layout_changing {
                return json!({"success": false, "error": "窗口正在切换，请稍后重试"});
            }
        }
        let target_mode = if mode == "immersive" {
            "landscape"
        } else {
            mode
        };
        {
            let mut state = self.state.lock().unwrap();
            if mode != "immersive" && target_mode == state.layout {
                return json!({"success": true, "mode": target_mode});
            }
            state.layout_changing = true;
        }
        let result = (|| -> Result<String, String> {
            let was_portrait_fitted = self
                .deps
                .get_portrait_fitted
                .as_ref()
                .map(|check| check())
                .unwrap_or(false);
            let current_normal = win.get_normal_bounds();
            {
                let mut state = self.state.lock().unwrap();
                if !was_portrait_fitted {
                    if state.layout == "portrait" {
                        state.portrait_bounds = Some(current_normal);
                    } else {
                        state.landscape_bounds = Some(current_normal);
                    }
                }
            }
            if was_portrait_fitted {
                if let Some(clear) = &self.deps.clear_portrait_fit {
                    clear();
                }
            }
            if mode == "immersive" && (win.is_fullscreen() || win.is_maximized()) {
                if let Some(close) = &self.deps.close_episode_panel {
                    close();
                }
                let mut state = self.state.lock().unwrap();
                state.layout = target_mode.to_string();
                drop(state);
                self.sync_main_window_scale();
                return Ok(target_mode.to_string());
            }
            if win.is_fullscreen() {
                win.set_full_screen(false);
                win.wait_leave_full_screen(3000)
                    .map_err(|_| "请先退出全屏后再切换".to_string())?;
            }
            if win.is_maximized() {
                win.unmaximize();
            }
            if target_mode == "landscape" {
                if let Some(close) = &self.deps.close_episode_panel {
                    close();
                }
            }
            let current = win.get_bounds();
            let area = self.deps.screen.display_matching_work_area(current);
            let bounds = if mode == "immersive" {
                fit_immersive_bounds(area)
            } else {
                let previous = {
                    let state = self.state.lock().unwrap();
                    if target_mode == "portrait" {
                        state.portrait_bounds
                    } else {
                        state.landscape_bounds
                    }
                };
                fit_window_bounds(target_mode, current, area, previous)?
            };
            let min_width = if target_mode == "portrait" { 340 } else { 640 };
            let min_height = if target_mode == "portrait" { 480 } else { 440 };
            win.set_minimum_size(min_width.min(bounds.width), min_height.min(bounds.height));
            self.suppress_layout_memory(1500);
            win.set_bounds(bounds);
            let mut state = self.state.lock().unwrap();
            state.layout = target_mode.to_string();
            drop(state);
            self.sync_main_window_scale();
            Ok(target_mode.to_string())
        })();
        self.state.lock().unwrap().layout_changing = false;
        match result {
            Ok(mode) => json!({"success": true, "mode": mode}),
            Err(error) => json!({"success": false, "error": error}),
        }
    }

    pub fn handle_window_close(&self) -> bool {
        let quitting = self
            .deps
            .is_quitting
            .as_ref()
            .map(|check| check())
            .unwrap_or(false);
        if quitting {
            return false;
        }
        let tray_enabled =
            self.settings().get("tray_enabled").and_then(Value::as_bool) == Some(true);
        if tray_enabled {
            if let Some(close_to_tray) = &self.deps.close_to_tray {
                if close_to_tray() {
                    return true;
                }
            }
        }
        false
    }

    // ----- Main window state memory (rememberMainWindowBounds) -----

    fn memory_is_normal(&self) -> bool {
        let state = self.state.lock().unwrap();
        let now = self.now_ms();
        let stealth = self
            .deps
            .is_stealth_enabled
            .as_ref()
            .map(|check| check())
            .unwrap_or(false);
        !stealth && !state.layout_changing && now >= state.layout_memory_suppressed_until
    }

    pub fn capture_window_state(&self) {
        let Some(win) = (self.deps.get_window)() else {
            return;
        };
        let entering = self.state.lock().unwrap().memory.entering_full_screen;
        if win.is_destroyed()
            || entering
            || !self.memory_is_normal()
            || win.is_fullscreen()
            || win.is_minimized()
            || !win.is_visible()
        {
            return;
        }
        let bounds = if win.is_maximized() {
            win.get_normal_bounds()
        } else {
            win.get_bounds()
        };
        if !valid_bounds(&bounds) {
            return;
        }
        let Some(display) = self.deps.screen.display_matching(bounds) else {
            return;
        };
        if !is_safe_integer(display.id as f64) {
            return;
        }
        let layout = {
            let state = self.state.lock().unwrap();
            if state.layout.is_empty() {
                "landscape".to_string()
            } else {
                state.layout.clone()
            }
        };
        let next = WindowState {
            schema_version: WINDOW_STATE_SCHEMA_VERSION,
            bounds,
            display_id: display.id,
            layout,
        };
        self.state.lock().unwrap().memory.last_normal = Some(next);
    }

    pub fn persist_window_state(&self) {
        let last = self.state.lock().unwrap().memory.last_normal.clone();
        let Some(last) = last else {
            return;
        };
        let Ok(settings) = (self.deps.get_settings)() else {
            return;
        };
        let next_value = serde_json::to_value(&last).unwrap_or(Value::Null);
        if settings.get("main_window_state") == Some(&next_value) {
            return;
        }
        let mut merged = settings.as_object().cloned().unwrap_or_default();
        merged.insert("main_window_state".to_string(), next_value);
        let _ = (self.deps.save_settings)(&Value::Object(merged));
    }

    pub fn schedule_window_state_persist(&self) {
        let due = self.now_ms() + 500;
        let mut state = self.state.lock().unwrap();
        state.memory.persist_due_at = Some(due);
    }

    /// Advance the 500ms debounce clock; if due, capture and persist.
    pub fn poll_window_state_persist(&self, now_ms: i64) {
        let due = self.state.lock().unwrap().memory.persist_due_at;
        let Some(due) = due else {
            return;
        };
        if now_ms < due {
            return;
        }
        self.state.lock().unwrap().memory.persist_due_at = None;
        self.capture_window_state();
        self.persist_window_state();
    }

    pub fn on_window_move(&self) {
        self.capture_window_state();
        self.schedule_window_state_persist();
    }

    pub fn on_window_resize(&self) {
        self.capture_window_state();
        self.schedule_window_state_persist();
    }

    pub fn on_window_maximize(&self) {
        self.capture_window_state();
        self.schedule_window_state_persist();
    }

    pub fn on_will_enter_full_screen(&self) {
        self.capture_window_state();
        self.state.lock().unwrap().memory.entering_full_screen = true;
    }

    pub fn on_leave_full_screen(&self) {
        self.state.lock().unwrap().memory.entering_full_screen = false;
        self.capture_window_state();
        self.schedule_window_state_persist();
    }

    pub fn on_window_close(&self) {
        self.state.lock().unwrap().memory.persist_due_at = None;
        self.capture_window_state();
        self.persist_window_state();
    }

    pub fn last_saved_window_state(&self) -> Option<WindowState> {
        self.state.lock().unwrap().memory.last_normal.clone()
    }
}

/// Shared spatial-interaction backend helper for Linux XShape click-through.
/// Uses dlopen on libX11/libXext; returns an error when unavailable.
#[cfg(target_os = "linux")]
pub fn x11_set_input_shape(window_id: u64, bounds: Bounds, ignore: bool) -> Result<(), String> {
    use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void, CString};
    type OpenDisplay = unsafe extern "C" fn(*const c_char) -> *mut c_void;
    type CloseDisplay = unsafe extern "C" fn(*mut c_void) -> c_int;
    type Sync = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
    type XextShape = unsafe extern "C" fn(
        *mut c_void,
        c_ulong,
        c_int,
        c_int,
        c_int,
        *mut Rect,
        c_int,
        c_int,
        c_int,
    );
    #[repr(C)]
    struct Rect {
        x: i16,
        y: i16,
        width: u16,
        height: u16,
    }
    let x11 = unsafe {
        let mut handle = libc::dlopen(b"libX11.so.6\0".as_ptr() as *const c_char, libc::RTLD_LAZY);
        if handle.is_null() {
            handle = libc::dlopen(b"libX11.so\0".as_ptr() as *const c_char, libc::RTLD_LAZY);
        }
        handle
    };
    if x11.is_null() {
        return Err("未找到 X11 动态库".to_string());
    }
    let xext = unsafe {
        let mut handle = libc::dlopen(b"libXext.so.6\0".as_ptr() as *const c_char, libc::RTLD_LAZY);
        if handle.is_null() {
            handle = libc::dlopen(b"libXext.so\0".as_ptr() as *const c_char, libc::RTLD_LAZY);
        }
        handle
    };
    if xext.is_null() {
        unsafe {
            libc::dlclose(x11);
        }
        return Err("未找到 Xext 动态库".to_string());
    }
    let outcome = (|| -> Result<(), String> {
        let open: OpenDisplay = unsafe {
            let ptr = libc::dlsym(x11, b"XOpenDisplay\0".as_ptr() as *const c_char);
            if ptr.is_null() {
                return Err("X11 缺少 XOpenDisplay".to_string());
            }
            std::mem::transmute(ptr)
        };
        let close: CloseDisplay = unsafe {
            let ptr = libc::dlsym(x11, b"XCloseDisplay\0".as_ptr() as *const c_char);
            if ptr.is_null() {
                return Err("X11 缺少 XCloseDisplay".to_string());
            }
            std::mem::transmute(ptr)
        };
        let sync: Sync = unsafe {
            let ptr = libc::dlsym(x11, b"XSync\0".as_ptr() as *const c_char);
            if ptr.is_null() {
                return Err("X11 缺少 XSync".to_string());
            }
            std::mem::transmute(ptr)
        };
        let shape: XextShape = unsafe {
            let ptr = libc::dlsym(xext, b"XShapeCombineRectangles\0".as_ptr() as *const c_char);
            if ptr.is_null() {
                return Err("Xext 缺少 XShapeCombineRectangles".to_string());
            }
            std::mem::transmute(ptr)
        };
        let display = unsafe { open(std::ptr::null()) };
        if display.is_null() {
            return Err("X11 显示服务不可用".to_string());
        }
        const SHAPE_INPUT: c_int = 2;
        const SHAPE_SET: c_int = 0;
        const UNSORTED: c_int = 0;
        if ignore {
            unsafe {
                shape(
                    display,
                    window_id as c_ulong,
                    SHAPE_INPUT,
                    0,
                    0,
                    std::ptr::null_mut(),
                    0,
                    SHAPE_SET,
                    UNSORTED,
                );
                sync(display, 0);
                close(display);
            }
        } else {
            let mut rect = Rect {
                x: 0,
                y: 0,
                width: bounds.width.clamp(0, u16::MAX as i64) as u16,
                height: bounds.height.clamp(0, u16::MAX as i64) as u16,
            };
            unsafe {
                shape(
                    display,
                    window_id as c_ulong,
                    SHAPE_INPUT,
                    0,
                    0,
                    &mut rect,
                    1,
                    SHAPE_SET,
                    UNSORTED,
                );
                sync(display, 0);
                close(display);
            }
        }
        Ok(())
    })();
    unsafe {
        libc::dlclose(x11);
        libc::dlclose(xext);
    }
    outcome
}

#[cfg(not(target_os = "linux"))]
pub fn x11_set_input_shape(_window_id: u64, _bounds: Bounds, _ignore: bool) -> Result<(), String> {
    Err("仅 Linux X11 支持窗口输入形状".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct FakeWindow {
        bounds: Mutex<Bounds>,
        normal_bounds: Mutex<Option<Bounds>>,
        minimum: Mutex<(i64, i64)>,
        fullscreen: AtomicBool,
        maximized: AtomicBool,
        minimized: AtomicBool,
        visible: AtomicBool,
        destroyed: AtomicBool,
        always_on_top: AtomicBool,
        zoom: Mutex<f64>,
        buttons: Mutex<Option<bool>>,
        calls: Mutex<Vec<String>>,
        leave_fullscreen_fails: AtomicBool,
    }

    impl FakeWindow {
        fn new(bounds: Bounds) -> Arc<Self> {
            Arc::new(Self {
                bounds: Mutex::new(bounds),
                normal_bounds: Mutex::new(None),
                minimum: Mutex::new((900, 620)),
                fullscreen: AtomicBool::new(false),
                maximized: AtomicBool::new(false),
                minimized: AtomicBool::new(false),
                visible: AtomicBool::new(true),
                destroyed: AtomicBool::new(false),
                always_on_top: AtomicBool::new(false),
                zoom: Mutex::new(1.0),
                buttons: Mutex::new(None),
                calls: Mutex::new(Vec::new()),
                leave_fullscreen_fails: AtomicBool::new(false),
            })
        }
    }

    impl WindowBackend for FakeWindow {
        fn is_destroyed(&self) -> bool {
            self.destroyed.load(Ordering::SeqCst)
        }
        fn is_visible(&self) -> bool {
            self.visible.load(Ordering::SeqCst)
        }
        fn is_minimized(&self) -> bool {
            self.minimized.load(Ordering::SeqCst)
        }
        fn is_maximized(&self) -> bool {
            self.maximized.load(Ordering::SeqCst)
        }
        fn is_fullscreen(&self) -> bool {
            self.fullscreen.load(Ordering::SeqCst)
        }
        fn is_always_on_top(&self) -> bool {
            self.always_on_top.load(Ordering::SeqCst)
        }
        fn set_always_on_top(&self, value: bool) {
            self.always_on_top.store(value, Ordering::SeqCst);
            self.calls.lock().unwrap().push(format!("top:{value}"));
        }
        fn set_opacity(&self, _opacity: f64) {}
        fn set_ignore_mouse_events(&self, _ignore: bool, _forward: bool) {}
        fn get_bounds(&self) -> Bounds {
            *self.bounds.lock().unwrap()
        }
        fn get_normal_bounds(&self) -> Bounds {
            self.normal_bounds
                .lock()
                .unwrap()
                .unwrap_or_else(|| *self.bounds.lock().unwrap())
        }
        fn set_bounds(&self, bounds: Bounds) {
            *self.bounds.lock().unwrap() = bounds;
            self.calls.lock().unwrap().push(format!(
                "bounds:{},{},{},{}",
                bounds.x, bounds.y, bounds.width, bounds.height
            ));
        }
        fn get_minimum_size(&self) -> (i64, i64) {
            *self.minimum.lock().unwrap()
        }
        fn set_minimum_size(&self, width: i64, height: i64) {
            *self.minimum.lock().unwrap() = (width, height);
        }
        fn hide(&self) {
            self.visible.store(false, Ordering::SeqCst);
        }
        fn show(&self) {
            self.visible.store(true, Ordering::SeqCst);
        }
        fn focus(&self) {}
        fn unmaximize(&self) {
            self.maximized.store(false, Ordering::SeqCst);
        }
        fn maximize(&self) {
            self.maximized.store(true, Ordering::SeqCst);
        }
        fn set_full_screen(&self, value: bool) {
            self.fullscreen.store(value, Ordering::SeqCst);
        }
        fn wait_leave_full_screen(&self, _timeout_ms: u64) -> Result<(), String> {
            if self.leave_fullscreen_fails.load(Ordering::SeqCst) {
                Err("timeout".to_string())
            } else {
                Ok(())
            }
        }
        fn set_window_button_visibility(&self, visible: bool) {
            *self.buttons.lock().unwrap() = Some(visible);
        }
        fn set_zoom_factor(&self, scale: f64) {
            *self.zoom.lock().unwrap() = scale;
        }
    }

    struct FakeScreen {
        displays: Mutex<Vec<DisplayInfo>>,
        primary: Mutex<Option<DisplayInfo>>,
        primary_lookups: AtomicUsize,
        cursor: ScreenPoint,
        nearest: WorkArea,
    }

    impl ScreenBackend for FakeScreen {
        fn cursor_screen_point(&self) -> ScreenPoint {
            self.cursor
        }
        fn display_nearest_point_work_area(&self, _point: ScreenPoint) -> WorkArea {
            self.nearest
        }
        fn display_matching(&self, bounds: Bounds) -> Option<DisplayInfo> {
            self.displays
                .lock()
                .unwrap()
                .iter()
                .find(|display| {
                    bounds.x >= display.work_area.x
                        && bounds.x < display.work_area.x + display.work_area.width
                })
                .cloned()
                .or_else(|| self.primary.lock().unwrap().clone())
        }
        fn all_displays(&self) -> Vec<DisplayInfo> {
            self.displays.lock().unwrap().clone()
        }
        fn primary_display(&self) -> Option<DisplayInfo> {
            self.primary_lookups.fetch_add(1, Ordering::SeqCst);
            self.primary.lock().unwrap().clone()
        }
    }

    fn memory_fixture() -> (
        Arc<FakeWindow>,
        Arc<FakeScreen>,
        Arc<Mutex<Value>>,
        Arc<AtomicBool>,
        Arc<Mutex<Vec<(String, Value)>>>,
        WindowController,
    ) {
        let primary = DisplayInfo {
            id: 1,
            work_area: WorkArea {
                x: 0,
                y: 25,
                width: 1920,
                height: 1055,
            },
        };
        let secondary = DisplayInfo {
            id: 2,
            work_area: WorkArea {
                x: -1920,
                y: 25,
                width: 1920,
                height: 1055,
            },
        };
        let screen = Arc::new(FakeScreen {
            displays: Mutex::new(vec![primary.clone(), secondary]),
            primary: Mutex::new(Some(primary)),
            primary_lookups: AtomicUsize::new(0),
            cursor: ScreenPoint { x: 600.0, y: 200.0 },
            nearest: WorkArea {
                x: 0,
                y: 0,
                width: 1440,
                height: 900,
            },
        });
        let normal = Bounds {
            x: -1700,
            y: 100,
            width: 1200,
            height: 800,
        };
        let window = FakeWindow::new(normal);
        let settings = Arc::new(Mutex::new(json!({
            "ui_zoom": 1.2,
            "main_window_state": null
        })));
        let fail_save = Arc::new(AtomicBool::new(false));
        let events = Arc::new(Mutex::new(Vec::new()));
        let win_ref = window.clone();
        let settings_get = settings.clone();
        let settings_save = settings.clone();
        let fail = fail_save.clone();
        let events_ref = events.clone();
        let screen_ref = screen.clone();
        let mut deps = WindowDeps::new(
            "darwin",
            Box::new(move || Some(win_ref.clone() as Arc<dyn WindowBackend>)),
            screen_ref,
            Box::new(move || Ok(settings_get.lock().unwrap().clone())),
            Box::new(move |next: &Value| {
                if fail.load(Ordering::SeqCst) {
                    return Err("disk full".to_string());
                }
                *settings_save.lock().unwrap() = next.clone();
                Ok(())
            }),
        );
        deps.send_to_renderer = Some(Box::new(move |channel: &str, payload: Value| {
            events_ref
                .lock()
                .unwrap()
                .push((channel.to_string(), payload));
        }));
        let controller = WindowController::new(deps);
        (window, screen, settings, fail_save, events, controller)
    }

    #[test]
    fn restores_window_from_saved_display_or_primary_fallback() {
        let (_, screen, settings, _, _, controller) = memory_fixture();
        let normal = Bounds {
            x: -1700,
            y: 100,
            width: 1200,
            height: 800,
        };
        // First launch uses defaults.
        assert!(restore_main_window_bounds_with_screen(None, screen.as_ref()).is_none());

        *settings.lock().unwrap() = json!({
            "ui_zoom": 1.2,
            "main_window_state": {
                "schemaVersion": 2,
                "bounds": {"x": normal.x, "y": normal.y, "width": normal.width, "height": normal.height},
                "displayId": 2,
                "layout": "landscape"
            }
        });
        let restored = restore_main_window_bounds_with_screen(
            settings.lock().unwrap().get("main_window_state"),
            screen.as_ref(),
        )
        .unwrap();
        assert_eq!(restored.layout, "landscape");
        assert_eq!(restored.x, normal.x);
        assert_eq!(restored.min_width, 640);
        assert_eq!(restored.min_height, 440);
        assert_eq!(screen.primary_lookups.load(Ordering::SeqCst), 0);

        // Unplug secondary display -> primary fallback.
        screen.displays.lock().unwrap().retain(|d| d.id == 1);
        let restored = restore_main_window_bounds_with_screen(
            settings.lock().unwrap().get("main_window_state"),
            screen.as_ref(),
        )
        .unwrap();
        assert_eq!(restored.x, 0);
        assert_eq!(screen.primary_lookups.load(Ordering::SeqCst), 1);

        // Primary fallback must use primary display, not first enumerated.
        let primary = DisplayInfo {
            id: 1,
            work_area: WorkArea {
                x: 0,
                y: 25,
                width: 1920,
                height: 1055,
            },
        };
        let other_primary = DisplayInfo {
            id: 3,
            work_area: WorkArea {
                x: -1920,
                y: 25,
                width: 1920,
                height: 1055,
            },
        };
        *screen.displays.lock().unwrap() = vec![other_primary, primary.clone()];
        let restored = restore_main_window_bounds_with_screen(
            settings.lock().unwrap().get("main_window_state"),
            screen.as_ref(),
        )
        .unwrap();
        assert_eq!(restored.x, 0);

        // No displays -> default options.
        screen.displays.lock().unwrap().clear();
        *screen.primary.lock().unwrap() = None;
        assert!(restore_main_window_bounds_with_screen(
            settings.lock().unwrap().get("main_window_state"),
            screen.as_ref()
        )
        .is_none());

        // Invalid schema/bounds safely default.
        *screen.primary.lock().unwrap() = Some(primary);
        for value in [
            json!(null),
            json!({}),
            json!({"schemaVersion": 1, "bounds": {"x": 0, "y": 0, "width": 1000, "height": 700}, "displayId": 1}),
            json!({"schemaVersion": 2, "bounds": {"x": "0", "y": 0, "width": 1000, "height": 700}, "displayId": 1}),
            json!({"schemaVersion": 2, "bounds": {"x": 0, "y": 0, "width": -1, "height": 700}, "displayId": 1}),
        ] {
            assert!(
                restore_main_window_bounds_with_screen(Some(&value), screen.as_ref()).is_none()
            );
        }

        // restore_for_new_window returns portrait bounds and minimums.
        screen.displays.lock().unwrap().clear();
        *screen.displays.lock().unwrap() = vec![DisplayInfo {
            id: 1,
            work_area: WorkArea {
                x: 0,
                y: 25,
                width: 1920,
                height: 1055,
            },
        }];
        *settings.lock().unwrap() = json!({
            "ui_zoom": 1.2,
            "main_window_state": {
                "schemaVersion": 2,
                "bounds": {"x": 100, "y": 100, "width": 520, "height": 840},
                "displayId": 1,
                "layout": "portrait"
            }
        });
        let creation = controller.restore_for_new_window();
        assert_eq!(creation.layout, "portrait");
        assert_eq!(creation.bounds.width, 520);
        assert_eq!(creation.min_width, 340);
        assert_eq!(creation.min_height, 480);
        assert!(creation.restored);

        // Small work area clamps complete restored window.
        *settings.lock().unwrap() = json!({
            "ui_zoom": 1.2,
            "main_window_state": {
                "schemaVersion": 2,
                "bounds": {"x": -1700, "y": 100, "width": 1200, "height": 800},
                "displayId": 2,
                "layout": "landscape"
            }
        });
        *screen.displays.lock().unwrap() = vec![DisplayInfo {
            id: 2,
            work_area: WorkArea {
                x: 0,
                y: 25,
                width: 800,
                height: 575,
            },
        }];
        *screen.primary.lock().unwrap() = Some(DisplayInfo {
            id: 2,
            work_area: WorkArea {
                x: 0,
                y: 25,
                width: 800,
                height: 575,
            },
        });
        let restored = restore_main_window_bounds_with_screen(
            settings.lock().unwrap().get("main_window_state"),
            screen.as_ref(),
        )
        .unwrap();
        assert_eq!(restored.width, 800);
        assert_eq!(restored.height, 575);
        assert_eq!(restored.min_width, 640);
        assert_eq!(restored.min_height, 440);
    }

    #[test]
    fn window_memory_persists_normal_bounds_and_ignores_abnormal_states() {
        let (window, screen, settings, fail_save, _, controller) = memory_fixture();
        // Close persists bounds and display across reload.
        controller.on_window_close();
        let saved = settings.lock().unwrap()["main_window_state"].clone();
        assert_eq!(saved["schemaVersion"], 2);
        assert_eq!(saved["displayId"], 2);
        assert_eq!(saved["layout"], "landscape");
        assert_eq!(saved["bounds"]["x"], -1700);
        assert_eq!(settings.lock().unwrap()["ui_zoom"], 1.2);

        // Maximized/fullscreen/minimized/hidden never overwrite normal bounds.
        let normal = *window.bounds.lock().unwrap();
        for mode in ["maximized", "fullscreen", "minimized", "hidden"] {
            *settings.lock().unwrap() = json!({"ui_zoom": 1.2, "main_window_state": null});
            // Re-seed last_normal from original fixture bounds.
            *window.bounds.lock().unwrap() = normal;
            *window.normal_bounds.lock().unwrap() = None;
            window.maximized.store(false, Ordering::SeqCst);
            window.fullscreen.store(false, Ordering::SeqCst);
            window.minimized.store(false, Ordering::SeqCst);
            window.visible.store(true, Ordering::SeqCst);
            // Recreate controller so last_normal is clean for each mode.
            let settings_get = settings.clone();
            let settings_save = settings.clone();
            let fail = fail_save.clone();
            let win_ref = window.clone();
            let screen_ref = screen.clone();
            let controller = WindowController::new(WindowDeps::new(
                "darwin",
                Box::new(move || Some(win_ref.clone() as Arc<dyn WindowBackend>)),
                screen_ref,
                Box::new(move || Ok(settings_get.lock().unwrap().clone())),
                Box::new(move |next: &Value| {
                    if fail.load(Ordering::SeqCst) {
                        return Err("disk full".to_string());
                    }
                    *settings_save.lock().unwrap() = next.clone();
                    Ok(())
                }),
            ));
            controller.on_window_close();
            let baseline = settings.lock().unwrap()["main_window_state"].clone();
            match mode {
                "maximized" => {
                    window.maximized.store(true, Ordering::SeqCst);
                    *window.normal_bounds.lock().unwrap() = Some(normal);
                    window.bounds.lock().unwrap().x = 0;
                    window.bounds.lock().unwrap().width = 1920;
                }
                "fullscreen" => {
                    window.fullscreen.store(true, Ordering::SeqCst);
                    window.bounds.lock().unwrap().x = 0;
                    window.bounds.lock().unwrap().width = 1920;
                }
                "minimized" => window.minimized.store(true, Ordering::SeqCst),
                "hidden" => window.visible.store(false, Ordering::SeqCst),
                _ => {}
            }
            controller.on_window_resize();
            controller.on_window_move();
            controller.on_window_close();
            let after = settings.lock().unwrap()["main_window_state"].clone();
            assert_eq!(after, baseline, "{mode}");
        }

        // will-enter-full-screen freezes memory until leave.
        let win_ref = window.clone();
        let settings_get = settings.clone();
        let settings_save = settings.clone();
        let fail = fail_save.clone();
        let screen_ref = screen.clone();
        let controller = WindowController::new(WindowDeps::new(
            "darwin",
            Box::new(move || Some(win_ref.clone() as Arc<dyn WindowBackend>)),
            screen_ref,
            Box::new(move || Ok(settings_get.lock().unwrap().clone())),
            Box::new(move |next: &Value| {
                if fail.load(Ordering::SeqCst) {
                    return Err("disk full".to_string());
                }
                *settings_save.lock().unwrap() = next.clone();
                Ok(())
            }),
        ));
        window.maximized.store(false, Ordering::SeqCst);
        window.fullscreen.store(false, Ordering::SeqCst);
        window.minimized.store(false, Ordering::SeqCst);
        window.visible.store(true, Ordering::SeqCst);
        window.bounds.lock().unwrap().x = -1700;
        window.bounds.lock().unwrap().width = 1200;
        controller.on_window_close();
        let baseline = settings.lock().unwrap()["main_window_state"].clone();
        controller.on_will_enter_full_screen();
        window.bounds.lock().unwrap().x = 0;
        window.bounds.lock().unwrap().width = 1920;
        controller.on_window_resize();
        controller.on_window_close();
        assert_eq!(settings.lock().unwrap()["main_window_state"], baseline);
        controller.on_leave_full_screen();

        // Normal resize immediately followed by close retained.
        controller.on_leave_full_screen();
        window.bounds.lock().unwrap().x = -1800;
        window.bounds.lock().unwrap().width = 1300;
        controller.on_window_resize();
        controller.on_window_close();
        let saved = settings.lock().unwrap()["main_window_state"].clone();
        assert_eq!(saved["bounds"]["x"], -1800);
        assert_eq!(saved["bounds"]["width"], 1300);

        // Storage write failure leaves existing data intact and does not cancel close.
        let before = settings.lock().unwrap().clone();
        fail_save.store(true, Ordering::SeqCst);
        window.bounds.lock().unwrap().width = 1111;
        controller.on_window_close();
        assert_eq!(*settings.lock().unwrap(), before);
    }

    #[test]
    fn layout_switching_zoom_always_on_top_buttons_and_close_to_tray() {
        let (window, _screen, settings, _, events, controller) = memory_fixture();
        // Zoom follows saved ui_zoom and updates via IPC.
        assert_eq!(controller.sync_main_window_scale(), 1.2);
        assert_eq!(*window.zoom.lock().unwrap(), 1.2);
        let zoom = controller.change_window_zoom("out");
        assert_eq!(zoom["success"], true);
        assert_eq!(zoom["zoom"], 1.1);
        assert_eq!(settings.lock().unwrap()["ui_zoom"], 1.1);
        assert_eq!(
            events
                .lock()
                .unwrap()
                .iter()
                .filter(|(c, _)| c == "interface-zoom-changed")
                .count(),
            1
        );

        // Invalid direction reports storage error and preserves settings.
        let bad = controller.change_window_zoom("sideways");
        assert_eq!(bad["success"], false);
        assert!(bad["error"].as_str().unwrap().contains("界面大小"));
        assert_eq!(settings.lock().unwrap()["ui_zoom"], 1.1);

        // Always-on-top get/set with type validation.
        assert_eq!(controller.handle_get_always_on_top().unwrap(), false);
        assert_eq!(
            controller.handle_set_always_on_top(&json!(true)).unwrap(),
            true
        );
        assert_eq!(window.always_on_top.load(Ordering::SeqCst), true);
        assert!(controller.handle_set_always_on_top(&json!("yes")).is_err());

        // Buttons visibility only touched on macOS.
        let result = controller.set_window_buttons_visible(&json!(false));
        assert_eq!(result["success"], true);
        assert_eq!(*window.buttons.lock().unwrap(), Some(false));
        assert_eq!(
            controller.set_window_buttons_visible(&json!("no"))["error"],
            "窗口按钮请求无效"
        );

        // Layout switching: landscape -> portrait -> landscape restores previous bounds.
        let initial = *window.bounds.lock().unwrap();
        let portrait = controller.set_window_layout("portrait");
        assert_eq!(portrait["success"], true);
        assert_eq!(portrait["mode"], "portrait");
        assert_eq!(controller.layout(), "portrait");
        let fitted = *window.bounds.lock().unwrap();
        assert!(fitted.height >= fitted.width || fitted.width < initial.width);
        assert_eq!(
            *window.minimum.lock().unwrap(),
            (340.min(fitted.width), 480.min(fitted.height))
        );
        let landscape = controller.set_window_layout("landscape");
        assert_eq!(landscape["success"], true);
        assert_eq!(controller.layout(), "landscape");
        assert_eq!(*window.bounds.lock().unwrap(), initial);
        assert_eq!(
            *window.minimum.lock().unwrap(),
            (640.min(initial.width), 440.min(initial.height))
        );

        // Immersive uses initial window bounds and keeps fullscreen/maximized active.
        let immersive = controller.set_window_layout("immersive");
        assert_eq!(immersive["success"], true);
        assert_eq!(immersive["mode"], "landscape");
        window.fullscreen.store(true, Ordering::SeqCst);
        let before = *window.bounds.lock().unwrap();
        let immersive_again = controller.set_window_layout("immersive");
        assert_eq!(immersive_again["success"], true);
        assert_eq!(
            *window.bounds.lock().unwrap(),
            before,
            "fullscreen immersive keeps bounds"
        );
        assert_eq!(window.fullscreen.load(Ordering::SeqCst), true);

        // Leaving fullscreen for another layout waits and reports timeout failures.
        window.leave_fullscreen_fails.store(true, Ordering::SeqCst);
        let failed = controller.set_window_layout("portrait");
        assert_eq!(failed["success"], false);
        assert!(failed["error"].as_str().unwrap().contains("全屏"));
        window.leave_fullscreen_fails.store(false, Ordering::SeqCst);
        window.fullscreen.store(false, Ordering::SeqCst);
        assert_eq!(controller.set_window_layout("portrait")["success"], true);
        assert_eq!(
            controller.set_window_layout("weird")["error"],
            "无法切换窗口布局"
        );

        // Switching while pushing bounds suppresses async window memory.
        let clock = Arc::new(Mutex::new(10_000i64));
        let win_ref = window.clone();
        let settings_get = settings.clone();
        let settings_save = settings.clone();
        let screen_ref = _screen.clone();
        let clock_ref = clock.clone();
        let controller = WindowController::new({
            let mut deps = WindowDeps::new(
                "darwin",
                Box::new(move || Some(win_ref.clone() as Arc<dyn WindowBackend>)),
                screen_ref,
                Box::new(move || Ok(settings_get.lock().unwrap().clone())),
                Box::new(move |next: &Value| {
                    *settings_save.lock().unwrap() = next.clone();
                    Ok(())
                }),
            );
            deps.now_ms = Some(Box::new(move || *clock_ref.lock().unwrap()));
            deps
        });
        window.bounds.lock().unwrap().x = -1700;
        window.bounds.lock().unwrap().width = 1200;
        window.bounds.lock().unwrap().height = 800;
        controller.on_window_close();
        let baseline = settings.lock().unwrap()["main_window_state"].clone();
        assert_eq!(controller.set_window_layout("portrait")["success"], true);
        // Layout transition updates bounds while memory capture stays suppressed.
        window.bounds.lock().unwrap().width = 620;
        window.bounds.lock().unwrap().height = 940;
        controller.on_window_resize();
        *clock.lock().unwrap() += 1000;
        let now = *clock.lock().unwrap();
        controller.poll_window_state_persist(now);
        assert_eq!(settings.lock().unwrap()["main_window_state"], baseline);
        *clock.lock().unwrap() += 600;
        window.bounds.lock().unwrap().width = 700;
        controller.on_window_resize();
        *clock.lock().unwrap() += 600;
        let now = *clock.lock().unwrap();
        controller.poll_window_state_persist(now);
        let updated = settings.lock().unwrap()["main_window_state"].clone();
        assert_eq!(updated["layout"], "portrait");
        assert_eq!(updated["bounds"]["width"], 700);
    }
}
