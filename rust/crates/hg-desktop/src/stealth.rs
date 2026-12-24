//! Stealth mini-window controller compatible with `src/native/stealth-window.js`:
//! 400×600 always-on-top panel, wake-region concealment, Wayland compatibility
//! and optional macOS live-renderer panel transfer.

pub use hg_core::stealth::*;

use crate::window::{
    Bounds, ScreenBackend, ScreenPoint, VisibleOnAllWorkspacesOptions, WindowBackend,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub trait StealthPanelFactory: Send + Sync {
    fn create_panel(
        &self,
        window: &Arc<dyn WindowBackend>,
    ) -> Result<Arc<dyn WindowBackend>, String>;
}

pub fn is_wayland_session(platform: &str, env: &HashMap<String, String>) -> bool {
    platform == "linux"
        && (env
            .get("XDG_SESSION_TYPE")
            .map(|value| value.to_lowercase() == "wayland")
            .unwrap_or(false)
            || env
                .get("WAYLAND_DISPLAY")
                .map(|value| !value.is_empty())
                .unwrap_or(false))
}

struct PreviousState {
    bounds: Bounds,
    minimum: (i64, i64),
    on_top: bool,
    maximized: bool,
    visible_on_all_workspaces: bool,
}

struct StealthState {
    previous: Option<PreviousState>,
    concealed: bool,
    panel: Option<Arc<dyn WindowBackend>>,
    content_view: Option<u64>,
}

struct StealthShared {
    screen: Arc<dyn ScreenBackend>,
    get_window: Box<dyn Fn() -> Option<Arc<dyn WindowBackend>> + Send + Sync>,
    get_wake_region: Box<dyn Fn() -> Option<Value> + Send + Sync>,
    platform: String,
    wayland_session: bool,
    panel_factory: Option<Arc<dyn StealthPanelFactory>>,
    state: Mutex<StealthState>,
}

#[derive(Clone)]
pub struct StealthController {
    shared: Arc<StealthShared>,
}

pub struct StealthPoller {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for StealthPoller {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl StealthController {
    pub fn new(
        platform: &str,
        env: HashMap<String, String>,
        screen: Arc<dyn ScreenBackend>,
        get_window: Box<dyn Fn() -> Option<Arc<dyn WindowBackend>> + Send + Sync>,
        get_wake_region: Box<dyn Fn() -> Option<Value> + Send + Sync>,
        panel_factory: Option<Arc<dyn StealthPanelFactory>>,
    ) -> Self {
        let wayland_session = is_wayland_session(platform, &env);
        Self {
            shared: Arc::new(StealthShared {
                screen,
                get_window,
                get_wake_region,
                platform: platform.to_string(),
                wayland_session,
                panel_factory,
                state: Mutex::new(StealthState {
                    previous: None,
                    concealed: false,
                    panel: None,
                    content_view: None,
                }),
            }),
        }
    }

    pub fn enabled(&self) -> bool {
        self.shared.state.lock().unwrap().previous.is_some()
    }

    pub fn concealed(&self) -> bool {
        self.shared.state.lock().unwrap().concealed
    }

    pub fn wayland_session(&self) -> bool {
        self.shared.wayland_session
    }

    fn send_state(&self) {
        let Some(main) = (self.shared.get_window)() else {
            return;
        };
        if main.is_destroyed() {
            return;
        }
        let state = self.shared.state.lock().unwrap();
        let payload = json!({
            "enabled": state.previous.is_some(),
            "concealed": state.concealed,
        });
        drop(state);
        main.send_renderer("stealth-state", payload);
    }

    fn reveal(win: &Arc<dyn WindowBackend>) {
        win.set_ignore_mouse_events(false, false);
        win.set_opacity(1.0);
    }

    pub fn set_enabled(&self, enabled: bool) -> Result<(), String> {
        let Some(main) = (self.shared.get_window)() else {
            return Ok(());
        };
        if main.is_destroyed() {
            return Ok(());
        }
        if enabled == self.enabled() {
            return Ok(());
        }
        if !enabled {
            let (previous, panel, content_view) = {
                let mut state = self.shared.state.lock().unwrap();
                let previous = state.previous.take();
                state.concealed = false;
                let panel = state.panel.take();
                let content_view = state.content_view.take();
                (previous, panel, content_view)
            };
            if let Some(host) = panel {
                host.set_ignore_mouse_events(false, false);
                main.set_ignore_mouse_events(false, false);
                let _ = host.set_content_view(None);
                let _ = main.set_content_view(content_view);
                host.close();
                main.show();
                main.focus();
                main.focus_renderer();
                self.send_state();
                return Ok(());
            }
            if let Some(saved) = previous {
                Self::reveal(&main);
                main.set_minimum_size(saved.minimum.0, saved.minimum.1);
                main.set_bounds(saved.bounds);
                main.set_always_on_top(saved.on_top);
                main.set_visible_on_all_workspaces(
                    saved.visible_on_all_workspaces,
                    VisibleOnAllWorkspacesOptions {
                        visible_on_full_screen: true,
                        skip_transform_process_type: true,
                    },
                );
                main.set_fullscreenable(true);
                if saved.maximized {
                    main.maximize();
                }
            }
            self.send_state();
            return Ok(());
        }

        let previous = PreviousState {
            bounds: main.get_normal_bounds(),
            minimum: main.get_minimum_size(),
            on_top: main.is_always_on_top(),
            maximized: main.is_maximized(),
            visible_on_all_workspaces: main.is_visible_on_all_workspaces(),
        };
        let mut active = main.clone();
        let mut panel_created: Option<Arc<dyn WindowBackend>> = None;
        let mut content_view: Option<u64> = None;
        if self.shared.platform == "darwin" {
            if let Some(factory) = &self.shared.panel_factory {
                let panel = match factory.create_panel(&main) {
                    Ok(panel) => panel,
                    Err(error) => {
                        let _ = error;
                        return Err(error);
                    }
                };
                let saved_view = main.content_view();
                if let Err(error) = main.set_content_view(None) {
                    panel.destroy();
                    return Err(error);
                }
                if let Some(view) = saved_view {
                    if let Err(error) = panel.set_content_view(Some(view)) {
                        let _ = main.set_content_view(Some(view));
                        panel.destroy();
                        return Err(error);
                    }
                }
                content_view = saved_view;
                panel_created = Some(panel.clone());
                let controller = self.clone();
                panel.set_close_handler(Box::new(move || {
                    let _ = controller.set_enabled(false);
                }));
                main.hide();
                active = panel;
            }
        }
        {
            let mut state = self.shared.state.lock().unwrap();
            state.previous = Some(previous);
            state.concealed = false;
            state.panel = panel_created.clone();
            state.content_view = content_view;
        }
        if active.is_maximized() {
            active.unmaximize();
        }
        let cursor = self.shared.screen.cursor_screen_point();
        let area = self.shared.screen.display_nearest_point_work_area(cursor);
        let width = 400_i64.min(area.width);
        let height = 600_i64.min(area.height);
        active.set_minimum_size(260.min(width), 320.min(height));
        let half_width = (width as f64 / 2.0).round() as i64;
        let x = area
            .x
            .max(((cursor.x.round() as i64) - half_width).min(area.x + area.width - width));
        let y = area
            .y
            .max(((cursor.y.round() as i64) - 60).min(area.y + area.height - height));
        active.set_bounds(Bounds {
            x,
            y,
            width,
            height,
        });
        active.set_always_on_top(true);
        active.set_visible_on_all_workspaces(
            true,
            VisibleOnAllWorkspacesOptions {
                visible_on_full_screen: true,
                skip_transform_process_type: true,
            },
        );
        active.set_fullscreenable(false);
        Self::reveal(&active);
        if let Some(panel) = &panel_created {
            panel.show();
            panel.focus();
            main.focus_renderer();
        }
        self.send_state();
        Ok(())
    }

    /// Poll once for cursor leave/wake transitions (the original runs this every 100ms).
    pub fn tick(&self) {
        let Some(main) = (self.shared.get_window)() else {
            return;
        };
        if main.is_destroyed() {
            return;
        }
        let active = {
            let state = self.shared.state.lock().unwrap();
            let Some(previous) = state.previous.as_ref() else {
                return;
            };
            let _ = previous;
            state.panel.clone().unwrap_or_else(|| main.clone())
        };
        if active.is_destroyed() {
            return;
        }
        if self.shared.wayland_session {
            return;
        }
        let point: ScreenPoint = self.shared.screen.cursor_screen_point();
        let bounds = active.get_bounds();
        let outside = active.is_minimized()
            || point.x < bounds.x as f64
            || point.x >= (bounds.x + bounds.width) as f64
            || point.y < bounds.y as f64
            || point.y >= (bounds.y + bounds.height) as f64;
        let (currently_concealed, wake_region) = {
            let state = self.shared.state.lock().unwrap();
            let region = if state.concealed {
                let raw = (self.shared.get_wake_region)();
                Some(normalize_stealth_wake_region_opt(raw.as_ref()))
            } else {
                None
            };
            (state.concealed, region)
        };
        let inside_wake_region = wake_region
            .map(|region| {
                !outside
                    && point.x >= bounds.x as f64 + bounds.width as f64 * region.x
                    && point.x < bounds.x as f64 + bounds.width as f64 * (region.x + region.width)
                    && point.y >= bounds.y as f64 + bounds.height as f64 * region.y
                    && point.y < bounds.y as f64 + bounds.height as f64 * (region.y + region.height)
            })
            .unwrap_or(false);
        let next_concealed = if currently_concealed {
            !inside_wake_region
        } else {
            outside
        };
        if next_concealed == currently_concealed {
            return;
        }
        {
            let mut state = self.shared.state.lock().unwrap();
            state.concealed = next_concealed;
        }
        active.set_opacity(if next_concealed { 0.0 } else { 1.0 });
        active.set_ignore_mouse_events(next_concealed, false);
        self.send_state();
    }

    pub fn handle_escape(&self) {
        if self.enabled() {
            let _ = self.set_enabled(false);
        }
    }

    pub fn handle_dock_activate(&self) {
        if self.enabled() {
            let _ = self.set_enabled(false);
        }
    }

    pub fn start_polling(&self, interval_ms: u64) -> StealthPoller {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_for_thread = stop.clone();
        let controller = self.clone();
        let thread = std::thread::spawn(move || {
            while !stop_for_thread.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(interval_ms.max(1)));
                if stop_for_thread.load(Ordering::SeqCst) {
                    break;
                }
                if controller.enabled() {
                    controller.tick();
                }
            }
        });
        StealthPoller {
            stop,
            thread: Some(thread),
        }
    }

    pub fn dispose(&self) {
        if self.enabled() {
            let _ = self.set_enabled(false);
        }
        let (panel, _content_view) = {
            let mut state = self.shared.state.lock().unwrap();
            state.previous = None;
            state.concealed = false;
            let panel = state.panel.take();
            let content_view = state.content_view.take();
            (panel, content_view)
        };
        if let Some(panel) = panel {
            panel.destroy();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::{WindowBackend, WorkArea};
    use std::sync::atomic::AtomicUsize;

    struct FakeStealthWindow {
        bounds: Mutex<Bounds>,
        normal_bounds: Mutex<Option<Bounds>>,
        minimum: Mutex<(i64, i64)>,
        opacity: Mutex<f64>,
        ignored: Mutex<bool>,
        always_on_top: Mutex<bool>,
        visible_on_all_workspaces: Mutex<bool>,
        maximized: Mutex<bool>,
        minimized: Mutex<bool>,
        destroyed: Mutex<bool>,
        visible: Mutex<bool>,
        fullscreenable: Mutex<Option<bool>>,
        queue_transforms: Mutex<bool>,
        sends: Mutex<Vec<(String, Value)>>,
        content_view: Mutex<Option<u64>>,
        close_handler: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
        focus_calls: AtomicUsize,
        dock_visible: Mutex<bool>,
    }

    impl FakeStealthWindow {
        fn new(bounds: Bounds) -> Arc<Self> {
            Arc::new(Self {
                bounds: Mutex::new(bounds),
                normal_bounds: Mutex::new(None),
                minimum: Mutex::new((900, 620)),
                opacity: Mutex::new(1.0),
                ignored: Mutex::new(false),
                always_on_top: Mutex::new(false),
                visible_on_all_workspaces: Mutex::new(false),
                maximized: Mutex::new(false),
                minimized: Mutex::new(false),
                destroyed: Mutex::new(false),
                visible: Mutex::new(true),
                fullscreenable: Mutex::new(None),
                queue_transforms: Mutex::new(false),
                sends: Mutex::new(Vec::new()),
                content_view: Mutex::new(None),
                close_handler: Mutex::new(None),
                focus_calls: AtomicUsize::new(0),
                dock_visible: Mutex::new(true),
            })
        }
    }

    impl WindowBackend for FakeStealthWindow {
        fn is_destroyed(&self) -> bool {
            *self.destroyed.lock().unwrap()
        }
        fn is_visible(&self) -> bool {
            *self.visible.lock().unwrap()
        }
        fn is_minimized(&self) -> bool {
            *self.minimized.lock().unwrap()
        }
        fn is_maximized(&self) -> bool {
            *self.maximized.lock().unwrap()
        }
        fn is_always_on_top(&self) -> bool {
            *self.always_on_top.lock().unwrap()
        }
        fn set_always_on_top(&self, value: bool) {
            *self.always_on_top.lock().unwrap() = value;
        }
        fn set_opacity(&self, opacity: f64) {
            *self.opacity.lock().unwrap() = opacity;
        }
        fn set_ignore_mouse_events(&self, ignore: bool, _forward: bool) {
            *self.ignored.lock().unwrap() = ignore;
        }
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
        }
        fn get_minimum_size(&self) -> (i64, i64) {
            *self.minimum.lock().unwrap()
        }
        fn set_minimum_size(&self, width: i64, height: i64) {
            *self.minimum.lock().unwrap() = (width, height);
        }
        fn hide(&self) {
            *self.visible.lock().unwrap() = false;
        }
        fn show(&self) {
            *self.visible.lock().unwrap() = true;
        }
        fn focus(&self) {
            self.focus_calls.fetch_add(1, Ordering::SeqCst);
        }
        fn unmaximize(&self) {
            *self.maximized.lock().unwrap() = false;
        }
        fn set_full_screen(&self, _value: bool) {}
        fn set_fullscreenable(&self, value: bool) {
            *self.fullscreenable.lock().unwrap() = Some(value);
        }
        fn is_visible_on_all_workspaces(&self) -> bool {
            *self.visible_on_all_workspaces.lock().unwrap()
        }
        fn set_visible_on_all_workspaces(
            &self,
            value: bool,
            options: VisibleOnAllWorkspacesOptions,
        ) {
            *self.visible_on_all_workspaces.lock().unwrap() = value;
            if !options.skip_transform_process_type {
                let mut dock = self.dock_visible.lock().unwrap();
                *dock = !options.visible_on_full_screen;
            }
        }
        fn send_renderer(&self, channel: &str, payload: Value) {
            self.sends
                .lock()
                .unwrap()
                .push((channel.to_string(), payload));
        }
        fn focus_renderer(&self) {
            self.focus_calls.fetch_add(1, Ordering::SeqCst);
        }
        fn content_view(&self) -> Option<u64> {
            *self.content_view.lock().unwrap()
        }
        fn set_content_view(&self, view: Option<u64>) -> Result<(), String> {
            *self.content_view.lock().unwrap() = view;
            Ok(())
        }
        fn set_close_handler(&self, handler: Box<dyn Fn() + Send + Sync>) {
            *self.close_handler.lock().unwrap() = Some(handler);
        }
        fn close(&self) {
            let handler = self.close_handler.lock().unwrap().take();
            if let Some(handler) = handler {
                handler();
            }
            *self.destroyed.lock().unwrap() = true;
            *self.visible.lock().unwrap() = false;
        }
        fn destroy(&self) {
            *self.destroyed.lock().unwrap() = true;
            *self.visible.lock().unwrap() = false;
        }
    }

    struct FakeScreen {
        cursor: Mutex<ScreenPoint>,
        work_area: WorkArea,
    }

    impl ScreenBackend for FakeScreen {
        fn cursor_screen_point(&self) -> ScreenPoint {
            *self.cursor.lock().unwrap()
        }
        fn display_nearest_point_work_area(&self, _point: ScreenPoint) -> WorkArea {
            self.work_area
        }
        fn primary_display(&self) -> Option<crate::window::DisplayInfo> {
            Some(crate::window::DisplayInfo {
                id: 1,
                work_area: self.work_area,
            })
        }
    }

    fn fixture(
        platform: &str,
        env: HashMap<String, String>,
    ) -> (
        Arc<FakeStealthWindow>,
        Arc<FakeScreen>,
        Arc<Mutex<Value>>,
        StealthController,
    ) {
        let bounds = Bounds {
            x: 100,
            y: 100,
            width: 1100,
            height: 750,
        };
        let window = FakeStealthWindow::new(bounds);
        *window.content_view.lock().unwrap() = Some(77);
        let screen = Arc::new(FakeScreen {
            cursor: Mutex::new(ScreenPoint { x: 600.0, y: 200.0 }),
            work_area: WorkArea {
                x: 0,
                y: 0,
                width: 1440,
                height: 900,
            },
        });
        let wake = Arc::new(Mutex::new(Value::Null));
        let win_ref = window.clone();
        let wake_ref = wake.clone();
        let controller = StealthController::new(
            platform,
            env,
            screen.clone(),
            Box::new(move || Some(win_ref.clone() as Arc<dyn WindowBackend>)),
            Box::new(move || {
                let value = wake_ref.lock().unwrap().clone();
                if value.is_null() {
                    None
                } else {
                    Some(value)
                }
            }),
            None,
        );
        (window, screen, wake, controller)
    }

    #[test]
    fn conceal_reveal_restore_workarea_and_wake_region() {
        let (window, screen, _, controller) = fixture("win32", HashMap::new());
        assert!(!controller.enabled());
        controller.set_enabled(true).unwrap();
        assert!(controller.enabled());
        assert_eq!(*window.always_on_top.lock().unwrap(), true);
        assert_eq!(*window.visible_on_all_workspaces.lock().unwrap(), true);
        assert_eq!(*window.dock_visible.lock().unwrap(), true);
        let bounds = *window.bounds.lock().unwrap();
        assert_eq!(bounds.width, 400);
        assert_eq!(bounds.height, 600);
        assert_eq!(bounds.x, 400);
        assert_eq!(bounds.y, 140);
        assert_eq!(*window.minimum.lock().unwrap(), (260, 320));
        controller.tick();
        assert_eq!(*window.opacity.lock().unwrap(), 1.0);
        *screen.cursor.lock().unwrap() = ScreenPoint { x: 0.0, y: 0.0 };
        controller.tick();
        assert_eq!(*window.opacity.lock().unwrap(), 0.0);
        assert_eq!(*window.ignored.lock().unwrap(), true);
        let sends = window.sends.lock().unwrap().clone();
        assert_eq!(sends.last().unwrap().1["concealed"], true);
        let count = sends.len();
        controller.tick();
        assert_eq!(
            window.sends.lock().unwrap().len(),
            count,
            "unchanged state does not notify"
        );

        *screen.cursor.lock().unwrap() = ScreenPoint {
            x: (bounds.x + 100) as f64,
            y: (bounds.y + 100) as f64,
        };
        controller.tick();
        assert_eq!(*window.opacity.lock().unwrap(), 1.0);
        assert_eq!(*window.ignored.lock().unwrap(), false);
        assert_eq!(
            window.sends.lock().unwrap().last().unwrap().1["concealed"],
            false
        );

        controller.set_enabled(false).unwrap();
        assert_eq!(
            *window.bounds.lock().unwrap(),
            Bounds {
                x: 100,
                y: 100,
                width: 1100,
                height: 750
            }
        );
        assert_eq!(*window.minimum.lock().unwrap(), (900, 620));
        assert_eq!(*window.always_on_top.lock().unwrap(), false);
        assert_eq!(*window.visible_on_all_workspaces.lock().unwrap(), false);
        assert_eq!(*window.dock_visible.lock().unwrap(), true);
        assert!(!controller.enabled());

        // Wake region + negative-coordinate display + corrupt fallback.
        let (window, screen, wake, controller) = fixture("win32", HashMap::new());
        *wake.lock().unwrap() = json!({"x": 0.7, "y": 0.7, "width": 0.2, "height": 0.2});
        controller.set_enabled(true).unwrap();
        let bounds = *window.bounds.lock().unwrap();
        *screen.cursor.lock().unwrap() = ScreenPoint {
            x: (bounds.x - 1) as f64,
            y: bounds.y as f64,
        };
        controller.tick();
        assert_eq!(*window.opacity.lock().unwrap(), 0.0);
        let hidden_messages = window.sends.lock().unwrap().len();
        *screen.cursor.lock().unwrap() = ScreenPoint {
            x: (bounds.x as f64 + bounds.width as f64 * 0.1),
            y: (bounds.y as f64 + bounds.height as f64 * 0.1),
        };
        controller.tick();
        assert_eq!(*window.opacity.lock().unwrap(), 0.0);
        assert_eq!(window.sends.lock().unwrap().len(), hidden_messages);
        *screen.cursor.lock().unwrap() = ScreenPoint {
            x: (bounds.x as f64 + bounds.width as f64 * 0.8),
            y: (bounds.y as f64 + bounds.height as f64 * 0.8),
        };
        controller.tick();
        assert_eq!(*window.opacity.lock().unwrap(), 1.0);
        assert_eq!(*window.ignored.lock().unwrap(), false);
        *screen.cursor.lock().unwrap() = ScreenPoint {
            x: (bounds.x + 1) as f64,
            y: (bounds.y + 1) as f64,
        };
        controller.tick();
        assert_eq!(
            *window.opacity.lock().unwrap(),
            1.0,
            "visible controls outside region still usable"
        );
        *screen.cursor.lock().unwrap() = ScreenPoint {
            x: (bounds.x - 1) as f64,
            y: bounds.y as f64,
        };
        controller.tick();
        assert_eq!(*window.opacity.lock().unwrap(), 0.0);

        // Resize to a negative-coordinate display scales wake region.
        *window.bounds.lock().unwrap() = Bounds {
            x: -1600,
            y: -900,
            width: 800,
            height: 600,
        };
        *screen.cursor.lock().unwrap() = ScreenPoint {
            x: -1599.0,
            y: -899.0,
        };
        controller.tick();
        assert_eq!(*window.opacity.lock().unwrap(), 0.0);
        *screen.cursor.lock().unwrap() = ScreenPoint {
            x: -960.0,
            y: -420.0,
        };
        controller.tick();
        assert_eq!(*window.opacity.lock().unwrap(), 1.0);
        *screen.cursor.lock().unwrap() = ScreenPoint {
            x: -1601.0,
            y: -900.0,
        };
        controller.tick();

        // Corrupt stored region falls back to the entire window.
        *wake.lock().unwrap() = json!({"x": null, "y": 0, "width": 0, "height": 1});
        *screen.cursor.lock().unwrap() = ScreenPoint {
            x: -1599.0,
            y: -899.0,
        };
        controller.tick();
        assert_eq!(*window.opacity.lock().unwrap(), 1.0);
        *screen.cursor.lock().unwrap() = ScreenPoint {
            x: -1601.0,
            y: -900.0,
        };
        controller.tick();
        assert_eq!(*window.ignored.lock().unwrap(), true);
        controller.set_enabled(false).unwrap();
        assert_eq!(
            *window.ignored.lock().unwrap(),
            false,
            "Esc/Dock exit restores mouse events"
        );
    }

    struct FakePanelFactory {
        panel: Arc<FakeStealthWindow>,
        created: Mutex<usize>,
        fail_transfer: bool,
    }

    impl StealthPanelFactory for FakePanelFactory {
        fn create_panel(
            &self,
            _window: &Arc<dyn WindowBackend>,
        ) -> Result<Arc<dyn WindowBackend>, String> {
            *self.created.lock().unwrap() += 1;
            Ok(self.panel.clone())
        }
    }

    struct FailingTransferPanelFactory;

    impl StealthPanelFactory for FailingTransferPanelFactory {
        fn create_panel(
            &self,
            _window: &Arc<dyn WindowBackend>,
        ) -> Result<Arc<dyn WindowBackend>, String> {
            Ok(Arc::new(TransferFailingWindow))
        }
    }

    struct TransferFailingWindow;

    impl WindowBackend for TransferFailingWindow {
        fn is_destroyed(&self) -> bool {
            false
        }
        fn is_always_on_top(&self) -> bool {
            false
        }
        fn set_always_on_top(&self, _value: bool) {}
        fn set_opacity(&self, _opacity: f64) {}
        fn set_ignore_mouse_events(&self, _ignore: bool, _forward: bool) {}
        fn get_bounds(&self) -> Bounds {
            Bounds::default()
        }
        fn set_bounds(&self, _bounds: Bounds) {}
        fn set_minimum_size(&self, _width: i64, _height: i64) {}
        fn hide(&self) {}
        fn show(&self) {}
        fn focus(&self) {}
        fn set_full_screen(&self, _value: bool) {}
        fn set_content_view(&self, _view: Option<u64>) -> Result<(), String> {
            Err("panel transfer failed".to_string())
        }
    }

    #[test]
    fn macos_panel_moves_live_renderer_and_native_close_restores() {
        let bounds = Bounds {
            x: 100,
            y: 100,
            width: 1100,
            height: 750,
        };
        let main = FakeStealthWindow::new(bounds);
        *main.content_view.lock().unwrap() = Some(77);
        let panel = FakeStealthWindow::new(bounds);
        *panel.visible.lock().unwrap() = false;
        let screen = Arc::new(FakeScreen {
            cursor: Mutex::new(ScreenPoint { x: 600.0, y: 200.0 }),
            work_area: WorkArea {
                x: 0,
                y: 0,
                width: 1440,
                height: 900,
            },
        });
        let factory = Arc::new(FakePanelFactory {
            panel: panel.clone(),
            created: Mutex::new(0),
            fail_transfer: false,
        });
        let wake = Arc::new(Mutex::new(Value::Null));
        let main_ref = main.clone();
        let wake_ref = wake.clone();
        let controller = StealthController::new(
            "darwin",
            HashMap::new(),
            screen.clone(),
            Box::new(move || Some(main_ref.clone() as Arc<dyn WindowBackend>)),
            Box::new(move || {
                let value = wake_ref.lock().unwrap().clone();
                if value.is_null() {
                    None
                } else {
                    Some(value)
                }
            }),
            Some(factory.clone()),
        );
        controller.set_enabled(true).unwrap();
        assert_eq!(*factory.created.lock().unwrap(), 1);
        assert_eq!(panel.content_view(), Some(77));
        assert_eq!(main.content_view(), None);
        assert_eq!(*main.visible.lock().unwrap(), false);
        assert_eq!(
            *main.bounds.lock().unwrap(),
            bounds,
            "main window keeps its bounds"
        );

        *screen.cursor.lock().unwrap() = ScreenPoint { x: -10.0, y: -10.0 };
        controller.tick();
        assert_eq!(*panel.opacity.lock().unwrap(), 0.0);
        assert_eq!(*panel.ignored.lock().unwrap(), true);
        assert_eq!(
            main.sends.lock().unwrap().last().unwrap().1["concealed"],
            true
        );

        controller.set_enabled(false).unwrap();
        assert_eq!(main.content_view(), Some(77));
        assert_eq!(*main.visible.lock().unwrap(), true);
        assert_eq!(*panel.ignored.lock().unwrap(), false);
        assert_eq!(*panel.destroyed.lock().unwrap(), true);

        // Native close restores main window.
        controller.set_enabled(true).unwrap();
        panel.close();
        assert!(!controller.enabled());
        assert_eq!(main.content_view(), Some(77));
        assert_eq!(*main.visible.lock().unwrap(), true);

        // Dispose destroys an active panel.
        controller.set_enabled(true).unwrap();
        controller.dispose();
        assert!(!controller.enabled());
        assert_eq!(*panel.destroyed.lock().unwrap(), true);

        // Failed content transfer restores the renderer.
        let main2 = FakeStealthWindow::new(bounds);
        *main2.content_view.lock().unwrap() = Some(88);
        let screen2 = Arc::new(FakeScreen {
            cursor: Mutex::new(ScreenPoint { x: 600.0, y: 200.0 }),
            work_area: WorkArea {
                x: 0,
                y: 0,
                width: 1440,
                height: 900,
            },
        });
        let main2_ref = main2.clone();
        let controller2 = StealthController::new(
            "darwin",
            HashMap::new(),
            screen2,
            Box::new(move || Some(main2_ref.clone() as Arc<dyn WindowBackend>)),
            Box::new(|| None),
            Some(Arc::new(FailingTransferPanelFactory)),
        );
        let error = controller2.set_enabled(true).unwrap_err();
        assert!(error.contains("panel transfer failed"));
        assert_eq!(main2.content_view(), Some(88));
        assert!(!controller2.enabled());
    }

    #[test]
    fn wayland_session_disables_auto_conceal_but_keeps_window_features() {
        let mut env = HashMap::new();
        env.insert("XDG_SESSION_TYPE".to_string(), "wayland".to_string());
        assert!(is_wayland_session("linux", &env));
        let (window, screen, _, controller) = fixture("linux", env);
        controller.set_enabled(true).unwrap();
        assert!(controller.enabled());
        assert_eq!(*window.always_on_top.lock().unwrap(), true);
        assert_eq!(*window.opacity.lock().unwrap(), 1.0);
        assert_eq!(*window.ignored.lock().unwrap(), false);
        let bounds = *window.bounds.lock().unwrap();
        *screen.cursor.lock().unwrap() = ScreenPoint {
            x: (bounds.x - 100) as f64,
            y: (bounds.y - 100) as f64,
        };
        controller.tick();
        assert_eq!(*window.opacity.lock().unwrap(), 1.0);
        assert_eq!(*window.ignored.lock().unwrap(), false);
        controller.handle_escape();
        assert!(!controller.enabled());
        let _ = screen;
    }
}
