//! System tray, notifications, and single-instance coordination backends.
//!
//! The tray menu text mirrors `updateTrayMenu` in `src/native/desktop-ux.js`;
//! notification and single-instance backends use injectable traits with real
//! platform command/file-lock implementations where practical.

use crate::state::{notification_payload, SingleInstance, TrayState};
use crate::system::CommandRunner;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const APP_TITLE: &str = "红果短剧";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayMenuAction {
    ShowMainWindow,
    DisablePassthrough,
    ExitStealth,
    Quit,
}

impl TrayMenuAction {
    pub fn as_str(&self) -> &'static str {
        match self {
            TrayMenuAction::ShowMainWindow => "show-main-window",
            TrayMenuAction::DisablePassthrough => "disable-passthrough",
            TrayMenuAction::ExitStealth => "exit-stealth",
            TrayMenuAction::Quit => "quit",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMenuItem {
    pub label: Option<String>,
    pub separator: bool,
    pub action: Option<TrayMenuAction>,
}

impl TrayMenuItem {
    pub fn action(label: impl Into<String>, action: TrayMenuAction) -> Self {
        Self {
            label: Some(label.into()),
            separator: false,
            action: Some(action),
        }
    }

    pub fn separator() -> Self {
        Self {
            label: None,
            separator: true,
            action: None,
        }
    }

    pub fn to_json(&self) -> Value {
        if self.separator {
            serde_json::json!({"type": "separator"})
        } else {
            serde_json::json!({
                "label": self.label,
                "action": self.action.map(|action| action.as_str()),
            })
        }
    }
}

pub trait TrayBackend: Send + Sync {
    fn set_tooltip(&self, text: &str) -> Result<(), String>;
    fn set_menu(&self, items: &[TrayMenuItem]) -> Result<(), String>;
    fn destroy(&self) -> Result<(), String>;
    fn is_destroyed(&self) -> bool;
}

fn normalized_language(language: &str) -> &str {
    if matches!(language, "en" | "zh-TW" | "zh-CN") {
        language
    } else {
        "zh-CN"
    }
}

pub fn tray_label(language: &str, zh_cn: &str, en: &str, zh_tw: &str) -> String {
    match normalized_language(language) {
        "en" => en.to_string(),
        "zh-TW" => zh_tw.to_string(),
        _ => zh_cn.to_string(),
    }
}

pub fn current_app_title(
    language: &str,
    app_title: &str,
    preview: bool,
    custom_title: Option<&str>,
) -> String {
    if let Some(custom) = custom_title {
        if !custom.is_empty() {
            return custom.to_string();
        }
    }
    if let Some(custom) =
        crate::passthrough::current_app_title_for(language, app_title, preview, None)
    {
        return custom;
    }
    app_title.to_string()
}

pub fn build_tray_menu(
    language: &str,
    title: &str,
    passthrough: bool,
    stealth_enabled: bool,
) -> Vec<TrayMenuItem> {
    let mut items = vec![TrayMenuItem::action(
        tray_label(
            language,
            &format!("显示 {title}"),
            &format!("Show {title}"),
            &format!("顯示 {title}"),
        ),
        TrayMenuAction::ShowMainWindow,
    )];
    if passthrough {
        items.push(TrayMenuItem::action(
            tray_label(
                language,
                "关闭鼠标穿透",
                "Disable Click-Through",
                "關閉滑鼠穿透",
            ),
            TrayMenuAction::DisablePassthrough,
        ));
    }
    if stealth_enabled {
        items.push(TrayMenuItem::action(
            tray_label(language, "退出隐身小窗", "Exit Mini Window", "離開隱身小窗"),
            TrayMenuAction::ExitStealth,
        ));
    }
    items.push(TrayMenuItem::separator());
    items.push(TrayMenuItem::action(
        tray_label(
            language,
            &format!("退出 {title}"),
            &format!("Quit {title}"),
            &format!("結束 {title}"),
        ),
        TrayMenuAction::Quit,
    ));
    items
}

/// Tray state for the desktop UX controller.
pub struct TrayController {
    backend: Option<Arc<dyn TrayBackend>>,
    icon_path: String,
    tray_has_visible_icon: bool,
    active: bool,
    language: String,
    app_title: String,
    preview: bool,
    get_app_title: Option<Box<dyn Fn(&str) -> Option<String> + Send + Sync>>,
    passthrough: bool,
    stealth_enabled: bool,
    on_action: Option<Box<dyn Fn(TrayMenuAction) + Send + Sync>>,
}

impl TrayController {
    pub fn new(
        backend: Option<Arc<dyn TrayBackend>>,
        icon_path: &str,
        tray_has_visible_icon: bool,
        app_title: &str,
        preview: bool,
        language: &str,
    ) -> Self {
        Self {
            backend,
            icon_path: icon_path.to_string(),
            tray_has_visible_icon,
            active: false,
            language: normalized_language(language).to_string(),
            app_title: app_title.to_string(),
            preview,
            get_app_title: None,
            passthrough: false,
            stealth_enabled: false,
            on_action: None,
        }
    }

    pub fn with_app_title_provider(
        mut self,
        provider: Box<dyn Fn(&str) -> Option<String> + Send + Sync>,
    ) -> Self {
        self.get_app_title = Some(provider);
        self
    }

    pub fn with_action_handler(
        mut self,
        handler: Box<dyn Fn(TrayMenuAction) + Send + Sync>,
    ) -> Self {
        self.on_action = Some(handler);
        self
    }

    pub fn language(&self) -> &str {
        &self.language
    }

    pub fn is_active(&self) -> bool {
        self.active
            && self
                .backend
                .as_ref()
                .map(|backend| !backend.is_destroyed())
                .unwrap_or(false)
    }

    pub fn has_usable_tray(&self) -> bool {
        self.is_active() && (self.tray_has_visible_icon || self.icon_path.is_empty())
    }

    pub fn title(&self) -> String {
        let custom = self
            .get_app_title
            .as_ref()
            .and_then(|provider| provider(&self.language));
        current_app_title(
            &self.language,
            &self.app_title,
            self.preview,
            custom.as_deref(),
        )
    }

    pub fn menu_items(&self) -> Vec<TrayMenuItem> {
        build_tray_menu(
            &self.language,
            &self.title(),
            self.passthrough,
            self.stealth_enabled,
        )
    }

    pub fn update_menu(&self) {
        if !self.is_active() {
            return;
        }
        if let Some(backend) = &self.backend {
            let _ = backend.set_menu(&self.menu_items());
        }
    }

    pub fn ensure(&mut self) -> bool {
        if self.is_active() {
            self.update_menu();
            return true;
        }
        let Some(backend) = self.backend.clone() else {
            return false;
        };
        self.active = true;
        if backend.set_tooltip(&self.title()).is_err()
            && backend.set_menu(&self.menu_items()).is_err()
        {
            self.active = false;
            self.tray_has_visible_icon = false;
            return false;
        }
        let _ = backend.set_menu(&self.menu_items());
        self.is_active()
    }

    pub fn destroy(&mut self) {
        if let Some(backend) = &self.backend {
            if !backend.is_destroyed() {
                let _ = backend.destroy();
            }
        }
        self.active = false;
        self.tray_has_visible_icon = false;
    }

    pub fn destroy_if_unused(&mut self, tray_enabled: bool) {
        if !tray_enabled && !self.passthrough && self.is_active() {
            self.destroy();
        }
    }

    pub fn set_passthrough(&mut self, passthrough: bool) {
        self.passthrough = passthrough;
    }

    pub fn set_stealth_enabled(&mut self, enabled: bool) {
        self.stealth_enabled = enabled;
    }

    pub fn set_interface_language(&mut self, language: &str) {
        self.language = normalized_language(language).to_string();
        if self.is_active() {
            if let Some(backend) = &self.backend {
                let _ = backend.set_tooltip(&self.title());
            }
            self.update_menu();
        }
    }

    pub fn dispatch_action(&self, action: TrayMenuAction) {
        if let Some(handler) = &self.on_action {
            handler(action);
        }
    }
}

/// System notification backend. A `None` backend mirrors headless environments.
pub trait NotificationBackend: Send + Sync {
    fn show(&self, title: &str, body: &str, silent: bool) -> Result<(), String>;
}

pub struct SystemNotificationBackend {
    runner: Arc<dyn CommandRunner>,
    platform: String,
}

impl SystemNotificationBackend {
    pub fn new(runner: Arc<dyn CommandRunner>) -> Self {
        Self::with_platform(runner, crate::power::current_platform())
    }

    pub fn with_platform(runner: Arc<dyn CommandRunner>, platform: &str) -> Self {
        Self {
            runner,
            platform: platform.to_string(),
        }
    }
}

fn escape_applescript(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn escape_powershell_single_quote(value: &str) -> String {
    value.replace('\'', "''")
}

impl NotificationBackend for SystemNotificationBackend {
    fn show(&self, title: &str, body: &str, silent: bool) -> Result<(), String> {
        match self.platform.as_str() {
            "darwin" => {
                let script = format!(
                    "display notification \"{}\" with title \"{}\"{}",
                    escape_applescript(body),
                    escape_applescript(title),
                    if silent { " without sound" } else { "" }
                );
                let output =
                    self.runner
                        .run("osascript", &["-e".to_string(), script], &[], Some(10_000))?;
                if output.success() {
                    Ok(())
                } else {
                    Err(output.stderr.trim().to_string())
                }
            }
            "win32" => {
                let script = format!(
                    "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null; \
                     $template = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
                     $texts = $template.GetElementsByTagName('text'); \
                     $texts.Item(0).AppendChild($template.CreateTextNode('{}')) | Out-Null; \
                     $texts.Item(1).AppendChild($template.CreateTextNode('{}')) | Out-Null; \
                     $toast = [Windows.UI.Notifications.ToastNotification]::new($template); \
                     [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{}').Show($toast);",
                    escape_powershell_single_quote(title),
                    escape_powershell_single_quote(body),
                    if silent { APP_TITLE } else { APP_TITLE }
                );
                let output = self.runner.run(
                    "powershell.exe",
                    &[
                        "-NoProfile".to_string(),
                        "-NonInteractive".to_string(),
                        "-Command".to_string(),
                        script,
                    ],
                    &[],
                    Some(10_000),
                )?;
                if output.success() {
                    Ok(())
                } else {
                    Err(output.stderr.trim().to_string())
                }
            }
            _ => {
                let mut args = vec![title.to_string(), body.to_string()];
                if silent {
                    args.insert(0, "--urgency=low".to_string());
                }
                let output = self.runner.run("notify-send", &args, &[], Some(10_000))?;
                if output.success() {
                    Ok(())
                } else {
                    Err(output.stderr.trim().to_string())
                }
            }
        }
    }
}

/// Notification controller honoring tray/notification preference state.
pub struct NotificationController {
    backend: Arc<dyn NotificationBackend>,
    state: Mutex<TrayState>,
}

impl NotificationController {
    pub fn new(backend: Arc<dyn NotificationBackend>, tray_available: bool) -> Self {
        Self {
            backend,
            state: Mutex::new(TrayState {
                tray_available,
                ..TrayState::default()
            }),
        }
    }

    pub fn set_hidden(&self, hidden: bool) {
        let mut state = self.state.lock().unwrap();
        if hidden {
            if state.tray_available {
                state.hidden = true;
            }
        } else {
            state.hidden = false;
        }
    }

    pub fn set_notifications_enabled(&self, enabled: bool) {
        self.state.lock().unwrap().notifications_enabled = enabled;
    }

    pub fn notifications_enabled(&self) -> bool {
        self.state.lock().unwrap().notifications_enabled
    }

    pub fn should_notify(&self) -> bool {
        self.state.lock().unwrap().should_notify()
    }

    pub fn notify(&self, title: &str, body: &str, silent: bool) -> Result<bool, String> {
        if !self.should_notify() {
            return Ok(false);
        }
        self.backend.show(title, body, silent)?;
        Ok(true)
    }

    pub fn payload(title: &str, body: &str, silent: bool) -> Value {
        notification_payload(title, body, silent)
    }
}

/// Single-instance handoff backend. The first process becomes primary and
/// receives activation callbacks when another instance starts.
pub trait SingleInstanceBackend: Send + Sync {
    fn acquire(&self, on_activate: Arc<dyn Fn() + Send + Sync>) -> Result<bool, String>;
    fn release(&self);
    fn notify_existing(&self) -> Result<bool, String>;
}

/// File-lock + local socket single-instance backend (real on Unix; fallback
/// lock file elsewhere).
pub struct FileLockSingleInstance {
    lock_path: PathBuf,
    socket_path: PathBuf,
    state: Mutex<FileLockState>,
}

#[derive(Default)]
struct FileLockState {
    #[cfg(unix)]
    file: Option<std::fs::File>,
    #[cfg(not(unix))]
    file: Option<std::fs::File>,
    stop: Option<Arc<AtomicBool>>,
    thread: Option<std::thread::JoinHandle<()>>,
    #[cfg(unix)]
    listener_alive: bool,
    locked: bool,
}

impl FileLockSingleInstance {
    pub fn new(lock_path: impl Into<PathBuf>) -> Self {
        let lock_path = lock_path.into();
        let socket_path = lock_path.with_extension(format!(
            "{}sock",
            lock_path
                .extension()
                .and_then(|value| value.to_str())
                .map(|value| format!("{value}."))
                .unwrap_or_default()
        ));
        Self {
            lock_path,
            socket_path,
            state: Mutex::new(FileLockState::default()),
        }
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }
}

#[cfg(unix)]
impl SingleInstanceBackend for FileLockSingleInstance {
    fn acquire(&self, on_activate: Arc<dyn Fn() + Send + Sync>) -> Result<bool, String> {
        use std::fs::OpenOptions;
        use std::io::{Read, Write};
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::io::AsRawFd;
        use std::os::unix::net::UnixListener;

        if let Some(parent) = self.lock_path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&self.lock_path)
            .map_err(|error| error.to_string())?;
        let _ = std::fs::set_permissions(&self.lock_path, std::fs::Permissions::from_mode(0o600));
        let locked = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
        if !locked {
            // Another instance owns the lock: notify its socket.
            for _ in 0..40 {
                if let Ok(mut stream) = std::os::unix::net::UnixStream::connect(&self.socket_path) {
                    let _ = stream.write_all(b"1");
                    let _ = stream.flush();
                    return Ok(false);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            return Ok(false);
        }
        let _ = std::fs::remove_file(&self.socket_path);
        let listener = UnixListener::bind(&self.socket_path).map_err(|error| error.to_string())?;
        let _ = std::fs::set_permissions(&self.socket_path, std::fs::Permissions::from_mode(0o600));
        listener
            .set_nonblocking(true)
            .map_err(|error| error.to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_for_thread = stop.clone();
        let socket_for_thread = self.socket_path.clone();
        let thread = std::thread::spawn(move || {
            while !stop_for_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let mut byte = [0u8; 1];
                        let _ = stream.read(&mut byte);
                        on_activate();
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
            let _ = std::fs::remove_file(&socket_for_thread);
        });
        let mut state = self.state.lock().unwrap();
        state.file = Some(file);
        state.stop = Some(stop);
        state.thread = Some(thread);
        state.listener_alive = true;
        state.locked = true;
        Ok(true)
    }

    fn release(&self) {
        let (stop, thread, file) = {
            let mut state = self.state.lock().unwrap();
            let stop = state.stop.take();
            let thread = state.thread.take();
            let file = state.file.take();
            state.listener_alive = false;
            state.locked = false;
            (stop, thread, file)
        };
        if let Some(stop) = stop {
            stop.store(true, Ordering::SeqCst);
        }
        if let Some(thread) = thread {
            let _ = thread.join();
        }
        let _ = std::fs::remove_file(&self.socket_path);
        drop(file);
    }

    fn notify_existing(&self) -> Result<bool, String> {
        use std::io::Write;
        match std::os::unix::net::UnixStream::connect(&self.socket_path) {
            Ok(mut stream) => {
                stream.write_all(b"1").map_err(|error| error.to_string())?;
                let _ = stream.flush();
                Ok(true)
            }
            Err(_) => Ok(false),
        }
    }
}

#[cfg(not(unix))]
impl SingleInstanceBackend for FileLockSingleInstance {
    fn acquire(&self, on_activate: Arc<dyn Fn() + Send + Sync>) -> Result<bool, String> {
        use std::fs::OpenOptions;
        if let Some(parent) = self.lock_path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&self.lock_path)
        {
            Ok(file) => {
                let mut state = self.state.lock().unwrap();
                state.file = Some(file);
                state.locked = true;
                let _ = on_activate;
                Ok(true)
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(error.to_string()),
        }
    }

    fn release(&self) {
        let file = {
            let mut state = self.state.lock().unwrap();
            state.locked = false;
            state.file.take()
        };
        drop(file);
        let _ = std::fs::remove_file(&self.lock_path);
    }

    fn notify_existing(&self) -> Result<bool, String> {
        Ok(false)
    }
}

impl Drop for FileLockSingleInstance {
    fn drop(&mut self) {
        let locked = self.state.lock().unwrap().locked;
        if locked {
            self.release();
        }
    }
}

/// Controller wrapping `SingleInstance` state with verify/activation hooks.
pub struct SingleInstanceController {
    state: Arc<Mutex<SingleInstance>>,
    backend: Option<Arc<dyn SingleInstanceBackend>>,
    on_activate: Arc<dyn Fn() + Send + Sync>,
}

impl SingleInstanceController {
    pub fn new(
        backend: Option<Arc<dyn SingleInstanceBackend>>,
        on_activate: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        Self {
            state: Arc::new(Mutex::new(SingleInstance::default())),
            backend,
            on_activate,
        }
    }

    pub fn acquire(&self) -> bool {
        if let Some(backend) = &self.backend {
            let state = self.state.clone();
            let user_callback = self.on_activate.clone();
            let callback: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                // Locking inside the callback is safe because the backend thread
                // does not hold the controller's state lock.
                if let Ok(mut guard) = state.lock() {
                    guard.pending_activate = true;
                }
                user_callback();
            });
            match backend.acquire(callback) {
                Ok(true) => {
                    let mut state = self.state.lock().unwrap();
                    state.locked = true;
                    return true;
                }
                Ok(false) => {
                    return false;
                }
                Err(_) => return false,
            }
        }
        let mut state = self.state.lock().unwrap();
        if state.locked {
            state.pending_activate = true;
            drop(state);
            (self.on_activate)();
            false
        } else {
            state.locked = true;
            true
        }
    }

    pub fn consume_activate(&self) -> bool {
        self.state.lock().unwrap().consume_activate()
    }

    pub fn release(&self) {
        self.state.lock().unwrap().release();
        if let Some(backend) = &self.backend {
            backend.release();
        }
    }

    pub fn is_locked(&self) -> bool {
        self.state.lock().unwrap().locked
    }
}

/// Events emitted by the native system tray back to the host application.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    ShowWindow,
    DisablePassthrough,
    Quit,
}

impl TrayEvent {
    pub fn from_menu_action(action: TrayMenuAction) -> Option<Self> {
        event_from_code(action_code(action))
    }
}

fn action_code(action: TrayMenuAction) -> usize {
    match action {
        TrayMenuAction::ShowMainWindow => 1,
        TrayMenuAction::DisablePassthrough => 2,
        TrayMenuAction::ExitStealth => 4,
        TrayMenuAction::Quit => 3,
    }
}

fn event_from_code(code: usize) -> Option<TrayEvent> {
    match code {
        1 | 4 => Some(TrayEvent::ShowWindow),
        2 => Some(TrayEvent::DisablePassthrough),
        3 => Some(TrayEvent::Quit),
        _ => None,
    }
}

/// Default native tray menu used until the host pushes a localized menu.
pub fn default_native_tray_menu() -> Vec<TrayMenuItem> {
    vec![
        TrayMenuItem::action("显示主窗口", TrayMenuAction::ShowMainWindow),
        TrayMenuItem::action("恢复操作（关闭穿透）", TrayMenuAction::DisablePassthrough),
        TrayMenuItem::action("退出", TrayMenuAction::Quit),
    ]
}

type TrayEventCallback = Arc<dyn Fn(TrayEvent) + Send + Sync>;

struct TrayCore {
    events: Mutex<std::collections::VecDeque<TrayEvent>>,
    callback: Mutex<Option<TrayEventCallback>>,
    destroyed: AtomicBool,
}

impl TrayCore {
    fn emit(&self, event: TrayEvent) {
        self.events.lock().unwrap().push_back(event);
        let callback = self.callback.lock().unwrap().clone();
        if let Some(callback) = callback {
            callback(event);
        }
    }
}

type TrayRegistry = Mutex<std::collections::HashMap<usize, Arc<TrayCore>>>;

fn tray_registry() -> &'static TrayRegistry {
    static REGISTRY: std::sync::OnceLock<TrayRegistry> = std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn register_tray(core: Arc<TrayCore>) -> usize {
    static NEXT_ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
    let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    tray_registry().lock().unwrap().insert(id, core);
    id
}

fn unregister_tray(id: usize) {
    tray_registry().lock().unwrap().remove(&id);
}

fn emit_tray_code(id: usize, code: usize) {
    let Some(event) = event_from_code(code) else {
        return;
    };
    let core = tray_registry().lock().unwrap().get(&id).cloned();
    if let Some(core) = core {
        core.emit(event);
    }
}

/// Platform-native system tray icon with a real OS menu.
pub struct NativeTrayBackend {
    id: usize,
    core: Arc<TrayCore>,
    platform: PlatformTray,
    destroyed: AtomicBool,
}

pub type NativeTrayHandle = NativeTrayBackend;

impl NativeTrayBackend {
    /// Pop the next queued tray event without blocking.
    pub fn try_recv_event(&self) -> Option<TrayEvent> {
        self.core.events.lock().unwrap().pop_front()
    }

    /// Register a callback invoked for every tray event (in addition to the queue).
    pub fn set_event_callback(&self, callback: TrayEventCallback) {
        *self.core.callback.lock().unwrap() = Some(callback);
    }

    pub fn tray_id(&self) -> usize {
        self.id
    }

    fn destroy_internal(&self) -> Result<(), String> {
        if self.destroyed.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let result = self.platform.destroy();
        self.core.destroyed.store(true, Ordering::SeqCst);
        unregister_tray(self.id);
        result
    }
}

impl TrayBackend for NativeTrayBackend {
    fn set_tooltip(&self, text: &str) -> Result<(), String> {
        if self.is_destroyed() {
            return Err("系统托盘已销毁".to_string());
        }
        self.platform.set_tooltip(text)
    }

    fn set_menu(&self, items: &[TrayMenuItem]) -> Result<(), String> {
        if self.is_destroyed() {
            return Err("系统托盘已销毁".to_string());
        }
        self.platform.set_menu(items)
    }

    fn destroy(&self) -> Result<(), String> {
        self.destroy_internal()
    }

    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst) || self.core.destroyed.load(Ordering::SeqCst)
    }
}

impl Drop for NativeTrayBackend {
    fn drop(&mut self) {
        let _ = self.destroy_internal();
    }
}

enum PlatformTray {
    #[cfg(target_os = "linux")]
    Linux(linux::LinuxTray),
    #[cfg(target_os = "windows")]
    Windows(windows::WindowsTray),
    #[cfg(target_os = "macos")]
    Macos(macos::MacTray),
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    Unsupported,
}

impl PlatformTray {
    fn create(id: usize, tooltip: &str) -> Result<Self, String> {
        #[cfg(target_os = "linux")]
        {
            Ok(Self::Linux(linux::LinuxTray::new(id, tooltip)?))
        }
        #[cfg(target_os = "windows")]
        {
            Ok(Self::Windows(windows::WindowsTray::new(id, tooltip)?))
        }
        #[cfg(target_os = "macos")]
        {
            Ok(Self::Macos(macos::MacTray::new(id, tooltip)?))
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        {
            let _ = (id, tooltip);
            Err("当前系统不支持原生系统托盘".to_string())
        }
    }

    fn set_tooltip(&self, text: &str) -> Result<(), String> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Linux(tray) => tray.set_tooltip(text),
            #[cfg(target_os = "windows")]
            Self::Windows(tray) => tray.set_tooltip(text),
            #[cfg(target_os = "macos")]
            Self::Macos(tray) => tray.set_tooltip(text),
            #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
            Self::Unsupported => Err("当前系统不支持原生系统托盘".to_string()),
        }
    }

    fn set_menu(&self, items: &[TrayMenuItem]) -> Result<(), String> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Linux(tray) => tray.set_menu(items),
            #[cfg(target_os = "windows")]
            Self::Windows(tray) => tray.set_menu(items),
            #[cfg(target_os = "macos")]
            Self::Macos(tray) => tray.set_menu(items),
            #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
            Self::Unsupported => Err("当前系统不支持原生系统托盘".to_string()),
        }
    }

    fn destroy(&self) -> Result<(), String> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Linux(tray) => tray.destroy(),
            #[cfg(target_os = "windows")]
            Self::Windows(tray) => tray.destroy(),
            #[cfg(target_os = "macos")]
            Self::Macos(tray) => tray.destroy(),
            #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
            Self::Unsupported => Ok(()),
        }
    }
}

/// Create a native system tray icon with the default menu.
pub fn create_native_tray(tooltip: &str) -> Result<NativeTrayHandle, String> {
    let core = Arc::new(TrayCore {
        events: Mutex::new(std::collections::VecDeque::new()),
        callback: Mutex::new(None),
        destroyed: AtomicBool::new(false),
    });
    let id = register_tray(core.clone());
    match PlatformTray::create(id, tooltip) {
        Ok(platform) => Ok(NativeTrayBackend {
            id,
            core,
            platform,
            destroyed: AtomicBool::new(false),
        }),
        Err(error) => {
            unregister_tray(id);
            Err(error)
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{action_code, default_native_tray_menu, emit_tray_code, TrayMenuItem, APP_TITLE};
    use libc::{c_char, c_int, c_uint, c_ulong, c_void};
    use std::collections::HashMap;
    use std::ffi::CString;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::Duration;

    type GtkInitCheck = unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char) -> c_int;
    type GtkMain = unsafe extern "C" fn();
    type GtkMainQuit = unsafe extern "C" fn();
    type GtkTimeoutAdd = unsafe extern "C" fn(
        c_uint,
        Option<extern "C" fn(*mut c_void) -> c_int>,
        *mut c_void,
    ) -> c_uint;
    type GtkMenuNew = unsafe extern "C" fn() -> *mut c_void;
    type GtkMenuItemNewWithLabel = unsafe extern "C" fn(*const c_char) -> *mut c_void;
    type GtkSeparatorMenuItemNew = unsafe extern "C" fn() -> *mut c_void;
    type GtkMenuShellAppend = unsafe extern "C" fn(*mut c_void, *mut c_void);
    type GtkWidgetShow = unsafe extern "C" fn(*mut c_void);
    type GtkWidgetDestroy = unsafe extern "C" fn(*mut c_void);
    type GSignalConnectData = unsafe extern "C" fn(
        *mut c_void,
        *const c_char,
        *mut c_void,
        *mut c_void,
        *mut c_void,
        c_int,
    ) -> c_ulong;
    type GtkStatusIconNewFromIconName = unsafe extern "C" fn(*const c_char) -> *mut c_void;
    type GtkStatusIconSetTooltipText = unsafe extern "C" fn(*mut c_void, *const c_char);
    type GtkStatusIconSetVisible = unsafe extern "C" fn(*mut c_void, c_int);
    type GtkStatusIconSetFromIconName = unsafe extern "C" fn(*mut c_void, *const c_char);
    type GtkMenuPopupAtPointer = unsafe extern "C" fn(*mut c_void, *mut c_void);
    type GObjectUnref = unsafe extern "C" fn(*mut c_void);
    type GObjectRefSink = unsafe extern "C" fn(*mut c_void) -> *mut c_void;

    type AppIndicatorNew = unsafe extern "C" fn(*const c_char, *const c_char, c_int) -> *mut c_void;
    type AppIndicatorSetStatus = unsafe extern "C" fn(*mut c_void, c_int);
    type AppIndicatorSetMenu = unsafe extern "C" fn(*mut c_void, *mut c_void);
    type AppIndicatorSetTitle = unsafe extern "C" fn(*mut c_void, *const c_char);

    struct AppIndicatorApi {
        handle: *mut c_void,
        app_indicator_new: AppIndicatorNew,
        app_indicator_set_status: AppIndicatorSetStatus,
        app_indicator_set_menu: AppIndicatorSetMenu,
        app_indicator_set_title: AppIndicatorSetTitle,
    }

    unsafe impl Send for AppIndicatorApi {}
    unsafe impl Sync for AppIndicatorApi {}

    struct GtkApi {
        handle: *mut c_void,
        gtk_init_check: GtkInitCheck,
        gtk_main: GtkMain,
        gtk_main_quit: GtkMainQuit,
        g_timeout_add: GtkTimeoutAdd,
        gtk_menu_new: GtkMenuNew,
        gtk_menu_item_new_with_label: GtkMenuItemNewWithLabel,
        gtk_separator_menu_item_new: GtkSeparatorMenuItemNew,
        gtk_menu_shell_append: GtkMenuShellAppend,
        gtk_widget_show: GtkWidgetShow,
        gtk_widget_destroy: GtkWidgetDestroy,
        g_signal_connect_data: GSignalConnectData,
        g_object_unref: GObjectUnref,
        g_object_ref_sink: GObjectRefSink,
        status_icon_new_from_icon_name: Option<GtkStatusIconNewFromIconName>,
        status_icon_set_tooltip_text: Option<GtkStatusIconSetTooltipText>,
        status_icon_set_visible: Option<GtkStatusIconSetVisible>,
        status_icon_set_from_icon_name: Option<GtkStatusIconSetFromIconName>,
        gtk_menu_popup_at_pointer: Option<GtkMenuPopupAtPointer>,
        appindicator: Option<AppIndicatorApi>,
    }

    unsafe impl Send for GtkApi {}
    unsafe impl Sync for GtkApi {}

    impl Drop for GtkApi {
        fn drop(&mut self) {
            unsafe {
                if let Some(appindicator) = &self.appindicator {
                    if !appindicator.handle.is_null() {
                        libc::dlclose(appindicator.handle);
                    }
                }
                if !self.handle.is_null() {
                    libc::dlclose(self.handle);
                }
            }
        }
    }

    fn open_library(names: &[&str]) -> Option<*mut c_void> {
        for name in names {
            let Ok(c_name) = CString::new(*name) else {
                continue;
            };
            let handle =
                unsafe { libc::dlopen(c_name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
            if !handle.is_null() {
                return Some(handle);
            }
        }
        None
    }

    fn required_symbol<T: Copy>(handle: *mut c_void, name: &str) -> Result<T, String> {
        let Ok(c_name) = CString::new(name) else {
            return Err(format!("无效的符号名 {name}"));
        };
        let symbol = unsafe { libc::dlsym(handle, c_name.as_ptr()) };
        if symbol.is_null() {
            return Err(format!("动态库缺少符号 {name}"));
        }
        Ok(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&symbol) })
    }

    fn optional_symbol<T: Copy>(handle: *mut c_void, name: &str) -> Option<T> {
        let c_name = CString::new(name).ok()?;
        let symbol = unsafe { libc::dlsym(handle, c_name.as_ptr()) };
        if symbol.is_null() {
            None
        } else {
            Some(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&symbol) })
        }
    }

    fn load_appindicator() -> Option<AppIndicatorApi> {
        let handle = open_library(&["libayatana-appindicator3.so.1", "libappindicator3.so.1"])?;
        let api = AppIndicatorApi {
            handle,
            app_indicator_new: required_symbol(handle, "app_indicator_new").ok()?,
            app_indicator_set_status: required_symbol(handle, "app_indicator_set_status").ok()?,
            app_indicator_set_menu: required_symbol(handle, "app_indicator_set_menu").ok()?,
            app_indicator_set_title: required_symbol(handle, "app_indicator_set_title").ok()?,
        };
        Some(api)
    }

    fn load_gtk_api() -> Result<Arc<GtkApi>, String> {
        let handle = open_library(&["libgtk-3.so.0"])
            .ok_or_else(|| "未找到 GTK3 动态库 (libgtk-3.so.0)".to_string())?;
        let api = GtkApi {
            handle,
            gtk_init_check: required_symbol(handle, "gtk_init_check")?,
            gtk_main: required_symbol(handle, "gtk_main")?,
            gtk_main_quit: required_symbol(handle, "gtk_main_quit")?,
            g_timeout_add: required_symbol(handle, "g_timeout_add")?,
            gtk_menu_new: required_symbol(handle, "gtk_menu_new")?,
            gtk_menu_item_new_with_label: required_symbol(handle, "gtk_menu_item_new_with_label")?,
            gtk_separator_menu_item_new: required_symbol(handle, "gtk_separator_menu_item_new")?,
            gtk_menu_shell_append: required_symbol(handle, "gtk_menu_shell_append")?,
            gtk_widget_show: required_symbol(handle, "gtk_widget_show")?,
            gtk_widget_destroy: required_symbol(handle, "gtk_widget_destroy")?,
            g_signal_connect_data: required_symbol(handle, "g_signal_connect_data")?,
            g_object_unref: required_symbol(handle, "g_object_unref")?,
            g_object_ref_sink: required_symbol(handle, "g_object_ref_sink")?,
            status_icon_new_from_icon_name: optional_symbol(
                handle,
                "gtk_status_icon_new_from_icon_name",
            ),
            status_icon_set_tooltip_text: optional_symbol(
                handle,
                "gtk_status_icon_set_tooltip_text",
            ),
            status_icon_set_visible: optional_symbol(handle, "gtk_status_icon_set_visible"),
            status_icon_set_from_icon_name: optional_symbol(
                handle,
                "gtk_status_icon_set_from_icon_name",
            ),
            gtk_menu_popup_at_pointer: optional_symbol(handle, "gtk_menu_popup_at_pointer"),
            appindicator: load_appindicator(),
        };
        Ok(Arc::new(api))
    }

    struct FallbackMenuInfo {
        menu: usize,
        popup: usize,
    }

    fn fallback_menus() -> &'static Mutex<HashMap<usize, FallbackMenuInfo>> {
        static MENUS: std::sync::OnceLock<Mutex<HashMap<usize, FallbackMenuInfo>>> =
            std::sync::OnceLock::new();
        MENUS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    extern "C" fn on_menu_activate(_item: *mut c_void, user_data: *mut c_void) {
        let packed = user_data as usize;
        emit_tray_code(packed >> 8, packed & 0xff);
    }

    extern "C" fn on_status_icon_activate(_icon: *mut c_void, user_data: *mut c_void) {
        let id = (user_data as usize) >> 8;
        emit_tray_code(id, 1);
    }

    extern "C" fn on_status_icon_popup(
        _icon: *mut c_void,
        _button: c_uint,
        _activate_time: c_uint,
        user_data: *mut c_void,
    ) {
        let id = (user_data as usize) >> 8;
        let info = fallback_menus()
            .lock()
            .unwrap()
            .get(&id)
            .map(|info| (info.menu, info.popup));
        if let Some((menu, popup)) = info {
            if popup != 0 {
                let function: GtkMenuPopupAtPointer = unsafe { std::mem::transmute(popup) };
                unsafe {
                    function(menu as *mut c_void, std::ptr::null_mut());
                }
            }
        }
    }

    struct LinuxTrayState {
        tooltip: Mutex<String>,
        menu: Mutex<Vec<TrayMenuItem>>,
        dirty: AtomicBool,
        quit: AtomicBool,
    }

    struct GtkRuntime {
        api: Arc<GtkApi>,
        id: usize,
        shared: Arc<LinuxTrayState>,
        menu: *mut c_void,
        items: Vec<*mut c_void>,
        indicator: Option<*mut c_void>,
        status_icon: Option<*mut c_void>,
        last_tooltip: String,
    }

    impl GtkRuntime {
        fn rebuild_menu(&mut self) {
            let items_snapshot = self.shared.menu.lock().unwrap().clone();
            unsafe {
                for item in self.items.drain(..) {
                    (self.api.gtk_widget_destroy)(item);
                }
                for menu_item in items_snapshot {
                    let widget = if menu_item.separator {
                        (self.api.gtk_separator_menu_item_new)()
                    } else {
                        let label = menu_item.label.unwrap_or_default();
                        let c_label =
                            CString::new(label).unwrap_or_else(|_| CString::new("").unwrap());
                        let widget = (self.api.gtk_menu_item_new_with_label)(c_label.as_ptr());
                        if let Some(action) = menu_item.action {
                            let packed = (self.id << 8) | action_code(action);
                            let handler = on_menu_activate as *const () as *mut c_void;
                            let signal = c"activate".as_ptr();
                            (self.api.g_signal_connect_data)(
                                widget,
                                signal,
                                handler,
                                packed as *mut c_void,
                                std::ptr::null_mut(),
                                0,
                            );
                        }
                        widget
                    };
                    if !widget.is_null() {
                        (self.api.gtk_menu_shell_append)(self.menu, widget);
                        (self.api.gtk_widget_show)(widget);
                        self.items.push(widget);
                    }
                }
            }
        }
    }

    extern "C" fn tray_tick(data: *mut c_void) -> c_int {
        let runtime = unsafe { &mut *(data as *mut GtkRuntime) };
        if runtime.shared.quit.load(Ordering::SeqCst) {
            unsafe {
                (runtime.api.gtk_main_quit)();
            }
            return 0;
        }
        if runtime.shared.dirty.swap(false, Ordering::SeqCst) {
            let tooltip = runtime.shared.tooltip.lock().unwrap().clone();
            if tooltip != runtime.last_tooltip {
                let c_tip = CString::new(tooltip.clone())
                    .unwrap_or_else(|_| CString::new(APP_TITLE).unwrap());
                unsafe {
                    if let Some(indicator) = runtime.indicator {
                        if let Some(appindicator) = &runtime.api.appindicator {
                            (appindicator.app_indicator_set_title)(indicator, c_tip.as_ptr());
                        }
                    }
                    if let Some(icon) = runtime.status_icon {
                        if let Some(set_tooltip) = runtime.api.status_icon_set_tooltip_text {
                            set_tooltip(icon, c_tip.as_ptr());
                        }
                    }
                }
                runtime.last_tooltip = tooltip;
            }
            runtime.rebuild_menu();
        }
        1
    }

    fn run_gtk_thread(
        id: usize,
        shared: Arc<LinuxTrayState>,
        init_sender: std::sync::mpsc::Sender<Result<(), String>>,
    ) {
        let api = match load_gtk_api() {
            Ok(api) => api,
            Err(error) => {
                let _ = init_sender.send(Err(error));
                return;
            }
        };
        let mut argc: c_int = 0;
        let mut argv: *mut *mut c_char = std::ptr::null_mut();
        let initialized = unsafe { (api.gtk_init_check)(&mut argc, &mut argv) };
        if initialized == 0 {
            let _ = init_sender.send(Err("无法连接图形会话，创建系统托盘失败".to_string()));
            return;
        }
        let menu = unsafe { (api.gtk_menu_new)() };
        if menu.is_null() {
            let _ = init_sender.send(Err("创建 GTK 托盘菜单失败".to_string()));
            return;
        }
        unsafe {
            (api.g_object_ref_sink)(menu);
        }
        let icon_name = CString::new("applications-multimedia").unwrap();
        let mut indicator: Option<*mut c_void> = None;
        if let Some(appindicator) = &api.appindicator {
            let app_id = CString::new("hongguo-drama").unwrap();
            let candidate =
                unsafe { (appindicator.app_indicator_new)(app_id.as_ptr(), icon_name.as_ptr(), 0) };
            if !candidate.is_null() {
                unsafe {
                    (appindicator.app_indicator_set_status)(candidate, 1);
                    (api.gtk_widget_show)(menu);
                    (appindicator.app_indicator_set_menu)(candidate, menu);
                }
                indicator = Some(candidate);
            }
        }
        let mut status_icon: Option<*mut c_void> = None;
        if indicator.is_none() {
            let Some(create_status_icon) = api.status_icon_new_from_icon_name else {
                unsafe {
                    (api.gtk_widget_destroy)(menu);
                    (api.g_object_unref)(menu);
                }
                let _ = init_sender.send(Err(
                    "未找到 libayatana-appindicator3/libappindicator3 或 GtkStatusIcon 支持"
                        .to_string(),
                ));
                return;
            };
            let icon = unsafe { create_status_icon(icon_name.as_ptr()) };
            if icon.is_null() {
                unsafe {
                    (api.gtk_widget_destroy)(menu);
                    (api.g_object_unref)(menu);
                }
                let _ = init_sender.send(Err("创建 GtkStatusIcon 托盘图标失败".to_string()));
                return;
            }
            unsafe {
                if let Some(set_icon) = api.status_icon_set_from_icon_name {
                    set_icon(icon, icon_name.as_ptr());
                }
                if let Some(set_tooltip) = api.status_icon_set_tooltip_text {
                    let tip = shared.tooltip.lock().unwrap().clone();
                    let c_tip =
                        CString::new(tip).unwrap_or_else(|_| CString::new(APP_TITLE).unwrap());
                    set_tooltip(icon, c_tip.as_ptr());
                }
                if let Some(set_visible) = api.status_icon_set_visible {
                    set_visible(icon, 1);
                }
                let activate_handler = on_status_icon_activate as *const () as *mut c_void;
                (api.g_signal_connect_data)(
                    icon,
                    c"activate".as_ptr(),
                    activate_handler,
                    (id << 8) as *mut c_void,
                    std::ptr::null_mut(),
                    0,
                );
                if let Some(popup) = api.gtk_menu_popup_at_pointer {
                    fallback_menus().lock().unwrap().insert(
                        id,
                        FallbackMenuInfo {
                            menu: menu as usize,
                            popup: popup as usize,
                        },
                    );
                    let popup_handler = on_status_icon_popup as *const () as *mut c_void;
                    (api.g_signal_connect_data)(
                        icon,
                        c"popup-menu".as_ptr(),
                        popup_handler,
                        (id << 8) as *mut c_void,
                        std::ptr::null_mut(),
                        0,
                    );
                }
            }
            status_icon = Some(icon);
        }
        let last_tooltip = shared.tooltip.lock().unwrap().clone();
        let runtime = Box::into_raw(Box::new(GtkRuntime {
            api: api.clone(),
            id,
            shared: shared.clone(),
            menu,
            items: Vec::new(),
            indicator,
            status_icon,
            last_tooltip,
        }));
        unsafe {
            (*runtime).rebuild_menu();
            (api.g_timeout_add)(100, Some(tray_tick), runtime as *mut c_void);
        }
        let _ = init_sender.send(Ok(()));
        unsafe {
            (api.gtk_main)();
        }
        let mut runtime = unsafe { Box::from_raw(runtime) };
        unsafe {
            for item in runtime.items.drain(..) {
                (runtime.api.gtk_widget_destroy)(item);
            }
            if let Some(indicator) = runtime.indicator {
                (runtime.api.g_object_unref)(indicator);
            }
            if let Some(icon) = runtime.status_icon {
                (runtime.api.g_object_unref)(icon);
            }
            (runtime.api.gtk_widget_destroy)(runtime.menu);
            (runtime.api.g_object_unref)(runtime.menu);
        }
        fallback_menus().lock().unwrap().remove(&id);
    }

    pub struct LinuxTray {
        state: Arc<LinuxTrayState>,
        join: Mutex<Option<JoinHandle<()>>>,
    }

    impl LinuxTray {
        pub fn new(id: usize, tooltip: &str) -> Result<Self, String> {
            if std::env::var_os("DISPLAY").is_none()
                && std::env::var_os("WAYLAND_DISPLAY").is_none()
            {
                return Err("当前没有可用的图形会话，无法创建系统托盘".to_string());
            }
            let state = Arc::new(LinuxTrayState {
                tooltip: Mutex::new(tooltip.to_string()),
                menu: Mutex::new(default_native_tray_menu()),
                dirty: AtomicBool::new(true),
                quit: AtomicBool::new(false),
            });
            let (init_sender, init_receiver) = std::sync::mpsc::channel::<Result<(), String>>();
            let thread_state = state.clone();
            let join = std::thread::Builder::new()
                .name("hg-gtk-tray".to_string())
                .spawn(move || {
                    run_gtk_thread(id, thread_state, init_sender);
                })
                .map_err(|error| format!("无法启动 GTK 托盘线程：{error}"))?;
            match init_receiver.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(())) => Ok(Self {
                    state,
                    join: Mutex::new(Some(join)),
                }),
                Ok(Err(error)) => {
                    let _ = join.join();
                    Err(error)
                }
                Err(_) => {
                    state.quit.store(true, Ordering::SeqCst);
                    let _ = join.join();
                    Err("GTK 托盘初始化超时".to_string())
                }
            }
        }

        pub fn set_tooltip(&self, text: &str) -> Result<(), String> {
            *self.state.tooltip.lock().unwrap() = text.to_string();
            self.state.dirty.store(true, Ordering::SeqCst);
            Ok(())
        }

        pub fn set_menu(&self, items: &[TrayMenuItem]) -> Result<(), String> {
            *self.state.menu.lock().unwrap() = items.to_vec();
            self.state.dirty.store(true, Ordering::SeqCst);
            Ok(())
        }

        pub fn destroy(&self) -> Result<(), String> {
            self.state.quit.store(true, Ordering::SeqCst);
            if let Some(join) = self.join.lock().unwrap().take() {
                let _ = join.join();
            }
            Ok(())
        }
    }

    impl Drop for LinuxTray {
        fn drop(&mut self) {
            let _ = self.destroy();
        }
    }
}

#[cfg(target_os = "windows")]
mod windows {
    use super::{action_code, default_native_tray_menu, emit_tray_code, TrayMenuItem, APP_TITLE};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::Duration;

    const WM_APP_TRAY: u32 = 0x8001;
    const WM_APP_WAKE: u32 = 0x8002;
    const WM_APP_DESTROY: u32 = 0x8003;
    const WM_DESTROY: u32 = 0x0002;
    const WM_LBUTTONUP: u32 = 0x0202;
    const WM_LBUTTONDBLCLK: u32 = 0x0203;
    const WM_RBUTTONUP: u32 = 0x0205;
    const WM_CONTEXTMENU: u32 = 0x007B;
    const NIM_ADD: u32 = 0x0000;
    const NIM_MODIFY: u32 = 0x0001;
    const NIM_DELETE: u32 = 0x0002;
    const NIF_MESSAGE: u32 = 0x0001;
    const NIF_ICON: u32 = 0x0002;
    const NIF_TIP: u32 = 0x0004;
    const MF_STRING: u32 = 0x0000;
    const MF_SEPARATOR: u32 = 0x0800;
    const TPM_RIGHTBUTTON: u32 = 0x0002;
    const TPM_RETURNCMD: u32 = 0x0100;
    const GWLP_USERDATA: i32 = -21;
    const HWND_MESSAGE: isize = -3;

    #[repr(C)]
    struct WinMsg {
        hwnd: isize,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: WinPoint,
        l_private: u32,
    }

    #[repr(C)]
    struct WinPoint {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct WndClassExW {
        cb_size: u32,
        style: u32,
        lpfn_wnd_proc: Option<extern "system" fn(isize, u32, usize, isize) -> isize>,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: isize,
        h_icon: isize,
        h_cursor: isize,
        hbr_background: isize,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
        h_icon_sm: isize,
    }

    #[repr(C)]
    struct NotifyIconDataW {
        cb_size: u32,
        hwnd: isize,
        u_id: u32,
        u_flags: u32,
        u_callback_message: u32,
        h_icon: isize,
        sz_tip: [u16; 128],
        dw_state: u32,
        dw_state_mask: u32,
        sz_info: [u16; 256],
        u_version: u32,
        sz_info_title: [u16; 64],
        dw_info_flags: u32,
        guid_item: [u8; 16],
        h_balloon_icon: isize,
    }

    impl NotifyIconDataW {
        fn new(hwnd: isize, tooltip: &str) -> Self {
            let mut data: Self = unsafe { std::mem::zeroed() };
            data.cb_size = std::mem::size_of::<Self>() as u32;
            data.hwnd = hwnd;
            data.u_id = 1;
            data.u_callback_message = WM_APP_TRAY;
            fill_wide(&mut data.sz_tip, tooltip);
            data
        }
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassExW(class: *const WndClassExW) -> u16;
        fn UnregisterClassW(name: *const u16, instance: isize) -> i32;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: isize,
            menu: isize,
            instance: isize,
            param: *mut c_void,
        ) -> isize;
        fn DefWindowProcW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn DestroyWindow(hwnd: isize) -> i32;
        fn GetMessageW(msg: *mut WinMsg, hwnd: isize, min: u32, max: u32) -> i32;
        fn TranslateMessage(msg: *const WinMsg) -> i32;
        fn DispatchMessageW(msg: *const WinMsg) -> isize;
        fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
        fn PostQuitMessage(code: i32);
        fn LoadIconW(instance: isize, icon: *const u16) -> isize;
        fn GetWindowLongPtrW(hwnd: isize, index: i32) -> isize;
        fn SetWindowLongPtrW(hwnd: isize, index: i32, value: isize) -> isize;
        fn CreatePopupMenu() -> isize;
        fn AppendMenuW(menu: isize, flags: u32, id: usize, text: *const u16) -> i32;
        fn DestroyMenu(menu: isize) -> i32;
        fn TrackPopupMenuEx(
            menu: isize,
            flags: u32,
            x: i32,
            y: i32,
            hwnd: isize,
            params: *const c_void,
        ) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
        fn GetCursorPos(point: *mut WinPoint) -> i32;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn Shell_NotifyIconW(message: u32, data: *const NotifyIconDataW) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> isize;
    }

    fn wide_null(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn fill_wide(slot: &mut [u16], value: &str) {
        slot.fill(0);
        for (index, unit) in value
            .encode_utf16()
            .take(slot.len().saturating_sub(1))
            .enumerate()
        {
            slot[index] = unit;
        }
    }

    struct WindowsTrayState {
        id: usize,
        tooltip: Mutex<String>,
        menu: Mutex<Vec<TrayMenuItem>>,
        hwnd: AtomicIsize,
    }

    fn update_tray_tip(hwnd: isize, state: &WindowsTrayState) {
        let tip = state.tooltip.lock().unwrap().clone();
        let mut data = NotifyIconDataW::new(hwnd, &tip);
        data.u_flags = NIF_TIP;
        unsafe {
            Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }

    fn show_popup_menu(hwnd: isize, state: &WindowsTrayState) {
        let items = state.menu.lock().unwrap().clone();
        let menu = unsafe { CreatePopupMenu() };
        if menu == 0 {
            return;
        }
        for item in items {
            if item.separator {
                unsafe {
                    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                }
            } else {
                let label = item.label.unwrap_or_default();
                let wide = wide_null(&label);
                let id = item.action.map(action_code).unwrap_or(0);
                unsafe {
                    AppendMenuW(menu, MF_STRING, id, wide.as_ptr());
                }
            }
        }
        let mut point = WinPoint { x: 0, y: 0 };
        let command = unsafe {
            GetCursorPos(&mut point);
            SetForegroundWindow(hwnd);
            let command = TrackPopupMenuEx(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                hwnd,
                std::ptr::null(),
            );
            DestroyMenu(menu);
            command
        };
        if command > 0 {
            emit_tray_code(state.id, command as usize);
        }
    }

    extern "system" fn wnd_proc(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize {
        let shared_ptr =
            unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowsTrayState;
        match msg {
            WM_APP_TRAY => {
                if !shared_ptr.is_null() {
                    let state = unsafe { &*shared_ptr };
                    let mouse = (lparam & 0xffff) as u32;
                    match mouse {
                        WM_LBUTTONUP | WM_LBUTTONDBLCLK => emit_tray_code(state.id, 1),
                        WM_RBUTTONUP | WM_CONTEXTMENU => show_popup_menu(hwnd, state),
                        _ => {}
                    }
                }
                0
            }
            WM_APP_WAKE => {
                if !shared_ptr.is_null() {
                    let state = unsafe { &*shared_ptr };
                    update_tray_tip(hwnd, state);
                }
                0
            }
            WM_APP_DESTROY => {
                if !shared_ptr.is_null() {
                    let state = unsafe { &*shared_ptr };
                    let mut data = NotifyIconDataW::new(hwnd, "");
                    data.u_flags = 0;
                    unsafe {
                        Shell_NotifyIconW(NIM_DELETE, &data);
                        DestroyWindow(hwnd);
                    }
                    let _ = state;
                }
                0
            }
            WM_DESTROY => {
                unsafe {
                    PostQuitMessage(0);
                }
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    fn run_tray_thread(
        state: Arc<WindowsTrayState>,
        init_sender: mpsc::Sender<Result<(), String>>,
    ) {
        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        let class_name = wide_null(&format!("HongguoDramaTrayWindow_{}", state.id));
        let window_title = wide_null(APP_TITLE);
        let icon = unsafe { LoadIconW(0, 32512usize as *const u16) };
        let wnd_class = WndClassExW {
            cb_size: std::mem::size_of::<WndClassExW>() as u32,
            style: 0,
            lpfn_wnd_proc: Some(wnd_proc),
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: instance,
            h_icon: icon,
            h_cursor: 0,
            hbr_background: 0,
            lpsz_menu_name: std::ptr::null(),
            lpsz_class_name: class_name.as_ptr(),
            h_icon_sm: icon,
        };
        if unsafe { RegisterClassExW(&wnd_class) } == 0 {
            let _ = init_sender.send(Err("注册 Windows 托盘窗口类失败".to_string()));
            return;
        }
        let state_ptr = Arc::as_ptr(&state) as *mut c_void;
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class_name.as_ptr(),
                window_title.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                0,
                instance,
                state_ptr,
            )
        };
        if hwnd == 0 {
            unsafe {
                UnregisterClassW(class_name.as_ptr(), instance);
            }
            let _ = init_sender.send(Err("创建 Windows 托盘消息窗口失败".to_string()));
            return;
        }
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        }
        state.hwnd.store(hwnd, Ordering::SeqCst);
        let tip = state.tooltip.lock().unwrap().clone();
        let mut data = NotifyIconDataW::new(hwnd, &tip);
        data.u_flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.h_icon = icon;
        let added = unsafe { Shell_NotifyIconW(NIM_ADD, &data) };
        if added == 0 {
            unsafe {
                DestroyWindow(hwnd);
                UnregisterClassW(class_name.as_ptr(), instance);
            }
            let _ = init_sender.send(Err("创建 Windows 系统托盘图标失败".to_string()));
            return;
        }
        let _ = init_sender.send(Ok(()));
        let mut msg = unsafe { std::mem::zeroed::<WinMsg>() };
        while unsafe { GetMessageW(&mut msg, 0, 0, 0) } > 0 {
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let mut cleanup = NotifyIconDataW::new(hwnd, "");
        cleanup.u_flags = 0;
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &cleanup);
            UnregisterClassW(class_name.as_ptr(), instance);
        }
    }

    pub struct WindowsTray {
        state: Arc<WindowsTrayState>,
        join: Mutex<Option<JoinHandle<()>>>,
    }

    impl WindowsTray {
        pub fn new(id: usize, tooltip: &str) -> Result<Self, String> {
            let state = Arc::new(WindowsTrayState {
                id,
                tooltip: Mutex::new(tooltip.to_string()),
                menu: Mutex::new(default_native_tray_menu()),
                hwnd: AtomicIsize::new(0),
            });
            let (init_sender, init_receiver) = mpsc::channel::<Result<(), String>>();
            let thread_state = state.clone();
            let join = std::thread::Builder::new()
                .name("hg-win-tray".to_string())
                .spawn(move || run_tray_thread(thread_state, init_sender))
                .map_err(|error| format!("无法启动 Windows 托盘线程：{error}"))?;
            match init_receiver.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(())) => Ok(Self {
                    state,
                    join: Mutex::new(Some(join)),
                }),
                Ok(Err(error)) => {
                    let _ = join.join();
                    Err(error)
                }
                Err(_) => {
                    let hwnd = state.hwnd.load(Ordering::SeqCst);
                    if hwnd != 0 {
                        unsafe {
                            PostMessageW(hwnd, WM_APP_DESTROY, 0, 0);
                        }
                    }
                    let _ = join.join();
                    Err("Windows 托盘线程初始化超时".to_string())
                }
            }
        }

        pub fn set_tooltip(&self, text: &str) -> Result<(), String> {
            *self.state.tooltip.lock().unwrap() = text.to_string();
            let hwnd = self.state.hwnd.load(Ordering::SeqCst);
            if hwnd == 0 {
                return Err("Windows 托盘消息窗口不可用".to_string());
            }
            let ok = unsafe { PostMessageW(hwnd, WM_APP_WAKE, 0, 0) };
            if ok == 0 {
                Err("刷新 Windows 托盘提示失败".to_string())
            } else {
                Ok(())
            }
        }

        pub fn set_menu(&self, items: &[TrayMenuItem]) -> Result<(), String> {
            *self.state.menu.lock().unwrap() = items.to_vec();
            Ok(())
        }

        pub fn destroy(&self) -> Result<(), String> {
            let hwnd = self.state.hwnd.load(Ordering::SeqCst);
            if hwnd != 0 {
                unsafe {
                    PostMessageW(hwnd, WM_APP_DESTROY, 0, 0);
                }
            }
            if let Some(join) = self.join.lock().unwrap().take() {
                let _ = join.join();
            }
            Ok(())
        }
    }

    impl Drop for WindowsTray {
        fn drop(&mut self) {
            let _ = self.destroy();
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::{action_code, default_native_tray_menu, emit_tray_code, TrayMenuItem};
    use objc::declare::ClassDecl;
    use objc::runtime::{Class, Object, Sel};
    use objc::{msg_send, sel, sel_impl};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    #[repr(C)]
    #[derive(Copy, Clone)]
    struct NsSize {
        width: f64,
        height: f64,
    }

    unsafe impl objc::Encode for NsSize {
        fn encode() -> objc::Encoding {
            unsafe { objc::Encoding::from_str("{CGSize=dd}") }
        }
    }

    #[allow(dead_code)]
    #[link(name = "AppKit", kind = "framework")]
    extern "C" {
        fn NSApplicationLoad() -> u8;
    }

    struct MacTrayState {
        id: usize,
        tooltip: Mutex<String>,
        menu: Mutex<Vec<TrayMenuItem>>,
    }

    extern "C" fn handle_menu_item(_this: &Object, _cmd: Sel, sender: *mut Object) {
        if sender.is_null() {
            return;
        }
        let tag: isize = unsafe { msg_send![sender, tag] };
        let packed = tag as usize;
        emit_tray_code(packed >> 8, packed & 0xff);
    }

    fn target_class() -> Option<&'static Class> {
        if let Some(class) = Class::get("HGTrayMenuTarget") {
            return Some(class);
        }
        let superclass = Class::get("NSObject")?;
        let mut decl = ClassDecl::new("HGTrayMenuTarget", superclass)?;
        unsafe {
            decl.add_method(
                sel!(handleMenuItem:),
                handle_menu_item as extern "C" fn(&Object, Sel, *mut Object),
            );
        }
        Some(decl.register())
    }

    fn ns_string(text: &str) -> *mut Object {
        let Some(class) = Class::get("NSString") else {
            return std::ptr::null_mut();
        };
        let bytes = text.as_bytes();
        unsafe {
            let alloc: *mut Object = msg_send![class, alloc];
            if alloc.is_null() {
                return std::ptr::null_mut();
            }
            let obj: *mut Object = msg_send![
                alloc,
                initWithBytes: bytes.as_ptr()
                length: bytes.len()
                encoding: 4usize
            ];
            obj
        }
    }

    unsafe fn release(obj: *mut Object) {
        if !obj.is_null() {
            let _: () = msg_send![obj, release];
        }
    }

    fn set_button_tooltip(item: *mut Object, text: &str) {
        unsafe {
            let button: *mut Object = msg_send![item, button];
            if button.is_null() {
                return;
            }
            let value = ns_string(text);
            if !value.is_null() {
                let _: () = msg_send![button, setToolTip: value];
                release(value);
            }
        }
    }

    pub struct MacTray {
        state: Arc<MacTrayState>,
        status_item: Mutex<*mut Object>,
        menu: Mutex<*mut Object>,
        target: Mutex<*mut Object>,
        destroyed: AtomicBool,
    }

    unsafe impl Send for MacTray {}
    unsafe impl Sync for MacTray {}

    impl MacTray {
        pub fn new(id: usize, tooltip: &str) -> Result<Self, String> {
            let Some(target_class) = target_class() else {
                return Err("无法创建 macOS 托盘菜单目标类".to_string());
            };
            let bar_class = Class::get("NSStatusBar").ok_or("未找到 NSStatusBar")?;
            let menu_class = Class::get("NSMenu").ok_or("未找到 NSMenu")?;
            let state = Arc::new(MacTrayState {
                id,
                tooltip: Mutex::new(tooltip.to_string()),
                menu: Mutex::new(default_native_tray_menu()),
            });
            unsafe {
                let bar: *mut Object = msg_send![bar_class, systemStatusBar];
                if bar.is_null() {
                    return Err("无法获取 macOS 状态栏".to_string());
                }
                let length: f64 = -1.0;
                let status_item: *mut Object = msg_send![bar, statusItemWithLength: length];
                if status_item.is_null() {
                    return Err("无法创建 macOS 状态栏图标".to_string());
                }
                let _retained: *mut Object = msg_send![status_item, retain];
                let button: *mut Object = msg_send![status_item, button];
                if !button.is_null() {
                    let icon_name = ns_string("NSApplicationIcon");
                    let mut applied_image = false;
                    if let Some(image_class) = Class::get("NSImage") {
                        if !icon_name.is_null() {
                            let image: *mut Object = msg_send![image_class, imageNamed: icon_name];
                            if !image.is_null() {
                                let copied: *mut Object = msg_send![image, copy];
                                let sized = if !copied.is_null() { copied } else { image };
                                let icon_size = NsSize {
                                    width: 18.0,
                                    height: 18.0,
                                };
                                let _: () = msg_send![sized, setSize: icon_size];
                                let _: () = msg_send![button, setImage: sized];
                                if !copied.is_null() {
                                    release(copied);
                                }
                                applied_image = true;
                            }
                        }
                    }
                    if !icon_name.is_null() {
                        release(icon_name);
                    }
                    if !applied_image {
                        let title = ns_string("红果");
                        if !title.is_null() {
                            let _: () = msg_send![button, setTitle: title];
                            release(title);
                        }
                    }
                }
                let target_alloc: *mut Object = msg_send![target_class, alloc];
                let target: *mut Object = msg_send![target_alloc, init];
                let menu_alloc: *mut Object = msg_send![menu_class, alloc];
                let empty = ns_string("");
                let menu: *mut Object = msg_send![menu_alloc, initWithTitle: empty];
                if !empty.is_null() {
                    release(empty);
                }
                if target.is_null() || menu.is_null() {
                    if !target.is_null() {
                        release(target);
                    }
                    if !menu.is_null() {
                        release(menu);
                    }
                    let _: () = msg_send![bar, removeStatusItem: status_item];
                    release(status_item);
                    return Err("无法初始化 macOS 托盘菜单".to_string());
                }
                let tray = Self {
                    state,
                    status_item: Mutex::new(status_item),
                    menu: Mutex::new(menu),
                    target: Mutex::new(target),
                    destroyed: AtomicBool::new(false),
                };
                set_button_tooltip(status_item, tooltip);
                let _: () = msg_send![status_item, setMenu: menu];
                tray.rebuild_menu();
                Ok(tray)
            }
        }

        fn rebuild_menu(&self) {
            let items = self.state.menu.lock().unwrap().clone();
            let menu = *self.menu.lock().unwrap();
            let target = *self.target.lock().unwrap();
            if menu.is_null() {
                return;
            }
            unsafe {
                let _: () = msg_send![menu, removeAllItems];
                let Some(item_class) = Class::get("NSMenuItem") else {
                    return;
                };
                let action = sel!(handleMenuItem:);
                let empty = ns_string("");
                for entry in items {
                    if entry.separator {
                        let separator: *mut Object = msg_send![item_class, separatorItem];
                        if !separator.is_null() {
                            let _: () = msg_send![menu, addItem: separator];
                        }
                        continue;
                    }
                    let label = ns_string(entry.label.as_deref().unwrap_or(""));
                    let alloc: *mut Object = msg_send![item_class, alloc];
                    let item: *mut Object = msg_send![
                        alloc,
                        initWithTitle: label
                        action: action
                        keyEquivalent: empty
                    ];
                    if !label.is_null() {
                        release(label);
                    }
                    if item.is_null() {
                        continue;
                    }
                    let _: () = msg_send![item, setTarget: target];
                    let tag = ((self.state.id << 8) | entry.action.map(action_code).unwrap_or(0))
                        as isize;
                    let _: () = msg_send![item, setTag: tag];
                    let _: () = msg_send![menu, addItem: item];
                    release(item);
                }
                if !empty.is_null() {
                    release(empty);
                }
            }
        }

        pub fn set_tooltip(&self, text: &str) -> Result<(), String> {
            *self.state.tooltip.lock().unwrap() = text.to_string();
            let item = *self.status_item.lock().unwrap();
            set_button_tooltip(item, text);
            Ok(())
        }

        pub fn set_menu(&self, items: &[TrayMenuItem]) -> Result<(), String> {
            *self.state.menu.lock().unwrap() = items.to_vec();
            self.rebuild_menu();
            Ok(())
        }

        pub fn destroy(&self) -> Result<(), String> {
            if self.destroyed.swap(true, Ordering::SeqCst) {
                return Ok(());
            }
            let item = {
                let mut slot = self.status_item.lock().unwrap();
                let item = *slot;
                *slot = std::ptr::null_mut();
                item
            };
            unsafe {
                if !item.is_null() {
                    if let Some(bar_class) = Class::get("NSStatusBar") {
                        let bar: *mut Object = msg_send![bar_class, systemStatusBar];
                        if !bar.is_null() {
                            let _: () = msg_send![bar, removeStatusItem: item];
                        }
                    }
                    release(item);
                }
                let target = {
                    let mut slot = self.target.lock().unwrap();
                    let target = *slot;
                    *slot = std::ptr::null_mut();
                    target
                };
                release(target);
                let menu = {
                    let mut slot = self.menu.lock().unwrap();
                    let menu = *slot;
                    *slot = std::ptr::null_mut();
                    menu
                };
                release(menu);
            }
            Ok(())
        }
    }

    impl Drop for MacTray {
        fn drop(&mut self) {
            let _ = self.destroy();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::{CommandOutput, SpawnedProcess};

    struct FakeTray {
        destroyed: AtomicBool,
        tooltip: Mutex<String>,
        menu: Mutex<Vec<TrayMenuItem>>,
        destroy_calls: Mutex<usize>,
    }

    impl FakeTray {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                destroyed: AtomicBool::new(false),
                tooltip: Mutex::new(String::new()),
                menu: Mutex::new(Vec::new()),
                destroy_calls: Mutex::new(0),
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
            *self.destroy_calls.lock().unwrap() += 1;
            Ok(())
        }

        fn is_destroyed(&self) -> bool {
            self.destroyed.load(Ordering::SeqCst)
        }
    }

    #[test]
    fn tray_menu_follows_language_passthrough_stealth_and_lifecycle() {
        let tray = FakeTray::new();
        let actions = Arc::new(Mutex::new(Vec::new()));
        let actions2 = actions.clone();
        let mut controller = TrayController::new(
            Some(tray.clone()),
            "/icon.png",
            true,
            APP_TITLE,
            false,
            "zh-CN",
        )
        .with_action_handler(Box::new(move |action| {
            actions2.lock().unwrap().push(action);
        }));
        assert!(!controller.has_usable_tray());
        assert!(controller.ensure());
        assert!(controller.has_usable_tray());
        let menu = tray.menu.lock().unwrap().clone();
        assert_eq!(menu.len(), 3);
        assert_eq!(menu[0].label.as_deref(), Some("显示 红果短剧"));
        assert_eq!(menu[2].action, Some(TrayMenuAction::Quit));
        controller.dispatch_action(menu[0].action.unwrap());
        assert_eq!(
            actions.lock().unwrap().as_slice(),
            &[TrayMenuAction::ShowMainWindow]
        );

        controller.set_passthrough(true);
        controller.set_stealth_enabled(true);
        controller.update_menu();
        let menu = tray.menu.lock().unwrap().clone();
        assert_eq!(menu.len(), 5);
        assert_eq!(menu[1].action, Some(TrayMenuAction::DisablePassthrough));
        assert_eq!(menu[2].action, Some(TrayMenuAction::ExitStealth));
        assert!(menu[3].separator);
        assert_eq!(
            tray.menu.lock().unwrap()[0].label.as_deref(),
            Some("显示 红果短剧")
        );

        controller.set_interface_language("en");
        assert_eq!(tray.tooltip.lock().unwrap().as_str(), "Hongguo Drama");
        assert_eq!(
            tray.menu.lock().unwrap()[0].label.as_deref(),
            Some("Show Hongguo Drama")
        );
        controller.set_interface_language("zh-TW");
        assert_eq!(tray.tooltip.lock().unwrap().as_str(), "紅果短劇");
        assert_eq!(
            tray.menu.lock().unwrap()[2].label.as_deref(),
            Some("離開隱身小窗")
        );
        controller.set_interface_language("invalid");
        assert_eq!(controller.language(), "zh-CN");

        // destroy_if_unused only destroys when tray setting disabled and passthrough off.
        controller.destroy_if_unused(false);
        assert!(!tray.destroyed.load(Ordering::SeqCst));
        controller.set_passthrough(false);
        controller.destroy_if_unused(true);
        assert!(!tray.destroyed.load(Ordering::SeqCst));
        controller.destroy_if_unused(false);
        assert!(tray.destroyed.load(Ordering::SeqCst));
        assert_eq!(*tray.destroy_calls.lock().unwrap(), 1);
        assert!(!controller.is_active());
        assert!(!controller.has_usable_tray());
    }

    #[test]
    fn native_tray_events_queue_and_callback_from_registry() {
        let core = Arc::new(TrayCore {
            events: Mutex::new(std::collections::VecDeque::new()),
            callback: Mutex::new(None),
            destroyed: AtomicBool::new(false),
        });
        let calls = Arc::new(Mutex::new(Vec::new()));
        let calls_for_callback = calls.clone();
        *core.callback.lock().unwrap() = Some(Arc::new(move |event| {
            calls_for_callback.lock().unwrap().push(event);
        }));
        let id = register_tray(core.clone());
        emit_tray_code(id, action_code(TrayMenuAction::ShowMainWindow));
        emit_tray_code(id, action_code(TrayMenuAction::DisablePassthrough));
        emit_tray_code(id, action_code(TrayMenuAction::ExitStealth));
        emit_tray_code(id, action_code(TrayMenuAction::Quit));
        emit_tray_code(id, 99);
        unregister_tray(id);

        let queued: Vec<TrayEvent> =
            std::iter::from_fn(|| core.events.lock().unwrap().pop_front()).collect();
        assert_eq!(
            queued,
            vec![
                TrayEvent::ShowWindow,
                TrayEvent::DisablePassthrough,
                TrayEvent::ShowWindow,
                TrayEvent::Quit,
            ]
        );
        assert_eq!(*calls.lock().unwrap(), queued);
        assert_eq!(
            TrayEvent::from_menu_action(TrayMenuAction::ShowMainWindow),
            Some(TrayEvent::ShowWindow)
        );
        assert_eq!(
            TrayEvent::from_menu_action(TrayMenuAction::DisablePassthrough),
            Some(TrayEvent::DisablePassthrough)
        );
        assert_eq!(
            TrayEvent::from_menu_action(TrayMenuAction::Quit),
            Some(TrayEvent::Quit)
        );
        let menu = default_native_tray_menu();
        assert_eq!(menu.len(), 3);
        assert_eq!(menu[0].label.as_deref(), Some("显示主窗口"));
        assert_eq!(menu[1].label.as_deref(), Some("恢复操作（关闭穿透）"));
        assert_eq!(menu[2].label.as_deref(), Some("退出"));
        assert_eq!(menu[0].action, Some(TrayMenuAction::ShowMainWindow));
        assert_eq!(menu[1].action, Some(TrayMenuAction::DisablePassthrough));
        assert_eq!(menu[2].action, Some(TrayMenuAction::Quit));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn native_tray_linux_creates_updates_and_destroys_cleanly() {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            match create_native_tray("红果短剧") {
                Err(error) => assert!(!error.is_empty()),
                Ok(tray) => tray.destroy().unwrap(),
            }
            return;
        }
        match create_native_tray("红果短剧") {
            Ok(tray) => {
                tray.set_tooltip("测试托盘").unwrap();
                tray.set_menu(&build_tray_menu("zh-CN", APP_TITLE, true, false))
                    .unwrap();
                std::thread::sleep(Duration::from_millis(250));
                tray.destroy().unwrap();
                assert!(tray.is_destroyed());
                assert!(tray.try_recv_event().is_none());
            }
            Err(error) => {
                assert!(!error.is_empty());
            }
        }
    }

    #[test]
    fn tray_without_icon_is_not_usable_for_lockout_recovery() {
        let tray = FakeTray::new();
        let mut controller = TrayController::new(
            Some(tray.clone()),
            "/nonexistent/icon.png",
            false,
            APP_TITLE,
            false,
            "zh-CN",
        );
        assert!(controller.ensure());
        assert!(
            !controller.has_usable_tray(),
            "missing icon has no recovery affordance"
        );
        let mut empty_path = TrayController::new(None, "", true, APP_TITLE, false, "zh-CN");
        assert!(!empty_path.ensure());
        let mut no_backend = TrayController::new(None, "", true, APP_TITLE, false, "zh-CN");
        assert!(!no_backend.ensure());
    }

    struct FakeNotificationRunner {
        calls: Mutex<Vec<(String, Vec<String>)>>,
    }

    impl CommandRunner for FakeNotificationRunner {
        fn run(
            &self,
            program: &str,
            args: &[String],
            _envs: &[(String, String)],
            _timeout_ms: Option<u64>,
        ) -> Result<CommandOutput, String> {
            self.calls
                .lock()
                .unwrap()
                .push((program.to_string(), args.to_vec()));
            Ok(CommandOutput {
                status: 0,
                stdout: String::new(),
                stderr: String::new(),
            })
        }

        fn run_with_input(
            &self,
            _program: &str,
            _args: &[String],
            _input: &str,
            _timeout_ms: Option<u64>,
        ) -> Result<CommandOutput, String> {
            Ok(CommandOutput::default())
        }

        fn spawn(
            &self,
            _program: &str,
            _args: &[String],
            _envs: &[(String, String)],
        ) -> Result<Arc<dyn SpawnedProcess>, String> {
            Err("unused".into())
        }
    }

    #[test]
    fn notifications_respect_preferences_and_use_platform_commands() {
        let runner = Arc::new(FakeNotificationRunner {
            calls: Mutex::new(Vec::new()),
        });
        let backend = Arc::new(SystemNotificationBackend::with_platform(
            runner.clone(),
            "linux",
        ));
        let controller = NotificationController::new(backend.clone(), true);
        assert_eq!(controller.notify("标题", "内容", false).unwrap(), true);
        let calls = runner.calls.lock().unwrap().clone();
        assert_eq!(calls[0].0, "notify-send");
        assert_eq!(calls[0].1, vec!["标题", "内容"]);

        controller.set_notifications_enabled(false);
        assert_eq!(controller.notify("a", "b", false).unwrap(), false);
        controller.set_notifications_enabled(true);
        controller.set_hidden(true);
        assert_eq!(controller.notify("a", "b", false).unwrap(), false);
        controller.set_hidden(false);
        assert_eq!(controller.notify("a", "b", false).unwrap(), true);

        let mac_runner = Arc::new(FakeNotificationRunner {
            calls: Mutex::new(Vec::new()),
        });
        let mac = SystemNotificationBackend::with_platform(mac_runner.clone(), "darwin");
        mac.show("Ti\"tle", "Bo\\dy", true).unwrap();
        let calls = mac_runner.calls.lock().unwrap().clone();
        assert_eq!(calls[0].0, "osascript");
        let script = &calls[0].1[1];
        assert!(script.contains("display notification"));
        assert!(script.contains("without sound"));
        assert!(script.contains("Bo\\\\dy"));

        let win_runner = Arc::new(FakeNotificationRunner {
            calls: Mutex::new(Vec::new()),
        });
        let win = SystemNotificationBackend::with_platform(win_runner.clone(), "win32");
        win.show("It's", "Body", false).unwrap();
        let calls = win_runner.calls.lock().unwrap().clone();
        assert_eq!(calls[0].0, "powershell.exe");
        assert!(calls[0].1.last().unwrap().contains("It''s"));
    }

    #[test]
    fn single_instance_state_and_file_lock_backend() {
        let activations = Arc::new(Mutex::new(0usize));
        let backend = Arc::new(FileLockSingleInstance::new(std::env::temp_dir().join(
            format!("hg-desktop-single-{}/instance.lock", std::process::id()),
        )));
        let controller = SingleInstanceController::new(
            Some(backend.clone()),
            Arc::new({
                let activations = activations.clone();
                move || *activations.lock().unwrap() += 1
            }),
        );
        assert!(controller.acquire());
        assert!(controller.is_locked());
        let second_activations = activations.clone();
        let second = SingleInstanceController::new(
            Some(backend.clone()),
            Arc::new(move || *second_activations.lock().unwrap() += 1),
        );
        assert!(!second.acquire());
        // Wait for the primary listener to observe handoff.
        for _ in 0..100 {
            if *activations.lock().unwrap() == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(*activations.lock().unwrap(), 1);
        assert!(controller.consume_activate());
        assert!(!controller.consume_activate());
        controller.release();
        assert!(!controller.is_locked());
        // After release a new instance can acquire the lock again.
        let third = SingleInstanceController::new(Some(backend), Arc::new(|| {}));
        assert!(third.acquire());
        third.release();

        // In-memory state-machine fallback used when no OS backend is supplied.
        let state_activations = Arc::new(Mutex::new(0usize));
        let fallback = SingleInstanceController::new(
            None,
            Arc::new({
                let state_activations = state_activations.clone();
                move || *state_activations.lock().unwrap() += 1
            }),
        );
        assert!(fallback.acquire());
        assert!(!fallback.acquire());
        assert_eq!(*state_activations.lock().unwrap(), 1);
        assert!(fallback.consume_activate());
        fallback.release();
    }
}
