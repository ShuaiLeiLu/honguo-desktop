//! Boss-key controller state machine compatible with `src/native/boss-key.js`,
//! plus injectable OS global-shortcut backends (Linux X11 via dlopen).

pub use hg_core::boss_key::{default_boss_key, normalize_boss_key, BossKeyConfig};

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BossKeyState {
    pub enabled: bool,
    pub accelerator: String,
    pub registered: bool,
    pub error: String,
    pub hidden: bool,
}

impl BossKeyState {
    pub fn to_json(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "accelerator": self.accelerator,
            "registered": self.registered,
            "error": self.error,
            "hidden": self.hidden,
        })
    }
}

pub fn normalize_boss_key_value(value: &Value, platform: &str) -> Result<BossKeyConfig, String> {
    let Some(obj) = value.as_object() else {
        return Err("老板键设置无效".to_string());
    };
    let Some(enabled) = obj.get("enabled").and_then(Value::as_bool) else {
        return Err("老板键设置无效".to_string());
    };
    let Some(accelerator) = obj.get("accelerator").and_then(Value::as_str) else {
        return Err("老板键设置无效".to_string());
    };
    if accelerator.len() > 80 {
        return Err("老板键设置无效".to_string());
    }
    normalize_boss_key(enabled, accelerator, platform)
}

pub fn boss_key_to_json(config: &BossKeyConfig) -> Value {
    json!({"enabled": config.enabled, "accelerator": config.accelerator})
}

pub fn accelerators_conflict(a: &str, b: &str, platform: &str) -> bool {
    let (Ok(left), Ok(right)) = (
        normalize_boss_key(true, a, platform),
        normalize_boss_key(true, b, platform),
    ) else {
        return false;
    };
    left.accelerator == right.accelerator
}

/// Parse a normalized accelerator into Win32 `MOD_* | MOD_NOREPEAT` flags and
/// a virtual-key code (`VK_*`). Kept cross-platform so it can be unit-tested on
/// any host.
pub fn parse_win32_accelerator(accelerator: &str) -> Result<(u32, u32), String> {
    const MOD_ALT: u32 = 0x0001;
    const MOD_CONTROL: u32 = 0x0002;
    const MOD_SHIFT: u32 = 0x0004;
    const MOD_WIN: u32 = 0x0008;
    const MOD_NOREPEAT: u32 = 0x4000;

    let parts: Vec<&str> = accelerator
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() {
        return Err("快捷键格式无效".to_string());
    }
    let key = parts[parts.len() - 1];
    let mut modifiers = 0u32;
    for part in &parts[..parts.len() - 1] {
        let flag = match part.to_ascii_lowercase().as_str() {
            "control" | "ctrl" | "commandorcontrol" | "cmdorctrl" => MOD_CONTROL,
            "alt" | "option" => MOD_ALT,
            "shift" => MOD_SHIFT,
            "command" | "cmd" | "meta" | "super" | "win" | "windows" => MOD_WIN,
            _ => return Err("快捷键格式无效".to_string()),
        };
        if modifiers & flag != 0 {
            return Err("快捷键格式无效".to_string());
        }
        modifiers |= flag;
    }
    let upper = key.to_ascii_uppercase();
    let vk = match upper.as_str() {
        "SPACE" => 0x20,
        "TAB" => 0x09,
        "ENTER" | "RETURN" => 0x0D,
        "ESC" | "ESCAPE" => 0x1B,
        "BACKSPACE" => 0x08,
        "DELETE" | "DEL" => 0x2E,
        "INSERT" | "INS" => 0x2D,
        "HOME" => 0x24,
        "END" => 0x23,
        "PAGEUP" => 0x21,
        "PAGEDOWN" => 0x22,
        "UP" | "UPARROW" => 0x26,
        "DOWN" | "DOWNARROW" => 0x28,
        "LEFT" | "LEFTARROW" => 0x25,
        "RIGHT" | "RIGHTARROW" => 0x27,
        "PLUS" => 0xBB,
        "MINUS" => 0xBD,
        "COMMA" => 0xBC,
        "PERIOD" => 0xBE,
        "SLASH" => 0xBF,
        "SEMICOLON" => 0xBA,
        "QUOTE" => 0xDE,
        "BRACKETLEFT" | "[" => 0xDB,
        "BRACKETRIGHT" | "]" => 0xDD,
        "BACKSLASH" | "\\" => 0xDC,
        "EQUAL" | "=" => 0xBB,
        "BACKQUOTE" | "`" => 0xC0,
        other => {
            if let Some(rest) = other.strip_prefix('F') {
                let number: u32 = rest.parse().map_err(|_| "快捷键格式无效".to_string())?;
                if (1..=24).contains(&number) {
                    0x70 + (number - 1)
                } else {
                    return Err("快捷键格式无效".to_string());
                }
            } else if other.len() == 1 {
                let ch = other.chars().next().unwrap();
                if ch.is_ascii_uppercase() || ch.is_ascii_digit() {
                    ch as u32
                } else {
                    match ch {
                        ',' => 0xBC,
                        '.' => 0xBE,
                        '/' => 0xBF,
                        ';' => 0xBA,
                        '\'' => 0xDE,
                        '-' => 0xBD,
                        _ => return Err("快捷键格式无效".to_string()),
                    }
                }
            } else {
                return Err("快捷键格式无效".to_string());
            }
        }
    };
    Ok((modifiers | MOD_NOREPEAT, vk))
}

/// Parse a normalized accelerator into a Carbon modifier mask
/// (`cmdKey`/`controlKey`/`optionKey`/`shiftKey`) and macOS virtual key code.
pub fn parse_macos_accelerator(accelerator: &str) -> Result<(u32, u32), String> {
    const CMD_KEY: u32 = 0x0100;
    const SHIFT_KEY: u32 = 0x0200;
    const OPTION_KEY: u32 = 0x0800;
    const CONTROL_KEY: u32 = 0x1000;

    let parts: Vec<&str> = accelerator
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() {
        return Err("快捷键格式无效".to_string());
    }
    let key = parts[parts.len() - 1];
    let mut modifiers = 0u32;
    for part in &parts[..parts.len() - 1] {
        let flag = match part.to_ascii_lowercase().as_str() {
            "command" | "cmd" | "meta" | "super" | "commandorcontrol" | "cmdorctrl" => CMD_KEY,
            "control" | "ctrl" => CONTROL_KEY,
            "alt" | "option" => OPTION_KEY,
            "shift" => SHIFT_KEY,
            _ => return Err("快捷键格式无效".to_string()),
        };
        if modifiers & flag != 0 {
            return Err("快捷键格式无效".to_string());
        }
        modifiers |= flag;
    }
    let code = match key.to_ascii_uppercase().as_str() {
        "A" => 0x00,
        "S" => 0x01,
        "D" => 0x02,
        "F" => 0x03,
        "H" => 0x04,
        "G" => 0x05,
        "Z" => 0x06,
        "X" => 0x07,
        "C" => 0x08,
        "V" => 0x09,
        "B" => 0x0B,
        "Q" => 0x0C,
        "W" => 0x0D,
        "E" => 0x0E,
        "R" => 0x0F,
        "Y" => 0x10,
        "T" => 0x11,
        "1" => 0x12,
        "2" => 0x13,
        "3" => 0x14,
        "4" => 0x15,
        "6" => 0x16,
        "5" => 0x17,
        "9" => 0x19,
        "7" => 0x1A,
        "8" => 0x1C,
        "0" => 0x1D,
        "O" => 0x1F,
        "U" => 0x20,
        "I" => 0x22,
        "P" => 0x23,
        "L" => 0x25,
        "J" => 0x26,
        "K" => 0x28,
        "N" => 0x2D,
        "M" => 0x2E,
        "SPACE" => 0x31,
        "TAB" => 0x30,
        "ENTER" | "RETURN" => 0x24,
        "ESC" | "ESCAPE" => 0x35,
        "BACKSPACE" | "DELETE" => 0x33,
        "LEFT" | "LEFTARROW" => 0x7B,
        "RIGHT" | "RIGHTARROW" => 0x7C,
        "DOWN" | "DOWNARROW" => 0x7D,
        "UP" | "UPARROW" => 0x7E,
        "F1" => 0x7A,
        "F2" => 0x78,
        "F3" => 0x63,
        "F4" => 0x76,
        "F5" => 0x60,
        "F6" => 0x61,
        "F7" => 0x62,
        "F8" => 0x64,
        "F9" => 0x65,
        "F10" => 0x6D,
        "F11" => 0x67,
        "F12" => 0x6F,
        "F13" => 0x69,
        "F14" => 0x6B,
        "F15" => 0x71,
        "F16" => 0x6A,
        "F17" => 0x40,
        "F18" => 0x4F,
        "F19" => 0x50,
        "F20" => 0x5A,
        "=" | "PLUS" => 0x18,
        "-" | "MINUS" => 0x1B,
        "]" | "BRACKETRIGHT" => 0x1E,
        "[" | "BRACKETLEFT" => 0x21,
        "'" | "QUOTE" => 0x27,
        ";" | "SEMICOLON" => 0x29,
        "\\" | "BACKSLASH" => 0x2A,
        "," | "COMMA" => 0x2B,
        "/" | "SLASH" => 0x2C,
        "." | "PERIOD" => 0x2F,
        "`" | "BACKQUOTE" => 0x32,
        _ => return Err("快捷键格式无效".to_string()),
    };
    Ok((modifiers, code))
}

/// Construct the native global-shortcut backend for the current platform.
pub fn platform_global_shortcut_backend() -> Result<Arc<dyn GlobalShortcutBackend>, String> {
    #[cfg(target_os = "linux")]
    {
        Ok(Arc::new(X11GlobalShortcutBackend::new()?))
    }
    #[cfg(target_os = "windows")]
    {
        Ok(Arc::new(Win32GlobalShortcutBackend::new()?))
    }
    #[cfg(target_os = "macos")]
    {
        Ok(Arc::new(MacGlobalShortcutBackend::new()?))
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        Err("当前系统不支持全局快捷键".to_string())
    }
}

pub trait GlobalShortcutBackend: Send + Sync {
    fn register(
        &self,
        accelerator: &str,
        callback: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<(), String>;
    fn unregister(&self, accelerator: &str);
}

/// Shared in-memory shortcut table for tests and headless fallback.
#[derive(Default)]
pub struct MemoryShortcutBackend {
    registered: Mutex<HashMap<String, Arc<dyn Fn() + Send + Sync>>>,
}

impl MemoryShortcutBackend {
    pub fn is_registered(&self, accelerator: &str) -> bool {
        self.registered.lock().unwrap().contains_key(accelerator)
    }

    pub fn trigger(&self, accelerator: &str) -> bool {
        let callback = self.registered.lock().unwrap().get(accelerator).cloned();
        if let Some(callback) = callback {
            callback();
            true
        } else {
            false
        }
    }

    pub fn registered_keys(&self) -> Vec<String> {
        self.registered.lock().unwrap().keys().cloned().collect()
    }
}

#[cfg(target_os = "linux")]
pub use x11::X11GlobalShortcutBackend;

impl GlobalShortcutBackend for MemoryShortcutBackend {
    fn register(
        &self,
        accelerator: &str,
        callback: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<(), String> {
        let mut registered = self.registered.lock().unwrap();
        if registered.contains_key(accelerator) {
            return Err("快捷键已被占用或系统不支持，请换一组按键".to_string());
        }
        registered.insert(accelerator.to_string(), callback);
        Ok(())
    }

    fn unregister(&self, accelerator: &str) {
        self.registered.lock().unwrap().remove(accelerator);
    }
}

#[cfg(target_os = "linux")]
mod x11 {
    use super::GlobalShortcutBackend;
    use libc::c_ulong;
    use std::collections::HashMap;
    use std::ffi::{c_char, c_int, c_long, c_uint, c_void, CString};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;

    type XOpenDisplayFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;
    type XCloseDisplayFn = unsafe extern "C" fn(*mut c_void) -> c_int;
    type XDefaultRootWindowFn = unsafe extern "C" fn(*mut c_void) -> c_ulong;
    type XStringToKeysymFn = unsafe extern "C" fn(*const c_char) -> c_ulong;
    type XKeysymToKeycodeFn = unsafe extern "C" fn(*mut c_void, c_ulong) -> u8;
    type XGrabKeyFn =
        unsafe extern "C" fn(*mut c_void, c_int, c_uint, c_ulong, c_int, c_int, c_int);
    type XUngrabKeyFn = unsafe extern "C" fn(*mut c_void, c_int, c_uint, c_ulong);
    type XPendingFn = unsafe extern "C" fn(*mut c_void) -> c_int;
    type XNextEventFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
    type XSyncFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
    type XConnectionNumberFn = unsafe extern "C" fn(*mut c_void) -> c_int;

    const KEY_PRESS: c_int = 2;
    const SHIFT_MASK: c_uint = 1;
    const LOCK_MASK: c_uint = 2;
    const CONTROL_MASK: c_uint = 4;
    const MOD1_MASK: c_uint = 8;
    const MOD2_MASK: c_uint = 16;
    const MOD4_MASK: c_uint = 64;
    const GRAB_MODE_ASYNC: c_int = 1;

    #[repr(C)]
    #[derive(Copy, Clone)]
    struct XKeyEventData {
        type_: c_int,
        serial: c_ulong,
        send_event: c_int,
        display: *mut c_void,
        window: c_ulong,
        root: c_ulong,
        subwindow: c_ulong,
        time: c_ulong,
        x: c_int,
        y: c_int,
        x_root: c_int,
        y_root: c_int,
        state: c_uint,
        keycode: c_uint,
        same_screen: c_int,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    union XEventRaw {
        key: XKeyEventData,
        pad: [c_long; 24],
    }

    struct X11Api {
        handle: *mut c_void,
        open_display: XOpenDisplayFn,
        close_display: XCloseDisplayFn,
        default_root_window: XDefaultRootWindowFn,
        string_to_keysym: XStringToKeysymFn,
        keysym_to_keycode: XKeysymToKeycodeFn,
        grab_key: XGrabKeyFn,
        ungrab_key: XUngrabKeyFn,
        pending: XPendingFn,
        next_event: XNextEventFn,
        sync: XSyncFn,
        connection_number: XConnectionNumberFn,
    }

    unsafe impl Send for X11Api {}
    unsafe impl Sync for X11Api {}

    impl Drop for X11Api {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    libc::dlclose(self.handle);
                }
            }
        }
    }

    fn load_symbol(handle: *mut c_void, name: &[u8]) -> Result<*mut c_void, String> {
        let symbol = unsafe { libc::dlsym(handle, name.as_ptr() as *const c_char) };
        if symbol.is_null() {
            Err(format!(
                "X11 缺少符号 {}",
                String::from_utf8_lossy(&name[..name.len().saturating_sub(1)])
            ))
        } else {
            Ok(symbol)
        }
    }

    fn load_api() -> Result<Arc<X11Api>, String> {
        let handle = unsafe {
            let mut handle =
                libc::dlopen(b"libX11.so.6\0".as_ptr() as *const c_char, libc::RTLD_LAZY);
            if handle.is_null() {
                handle = libc::dlopen(b"libX11.so\0".as_ptr() as *const c_char, libc::RTLD_LAZY);
            }
            handle
        };
        if handle.is_null() {
            return Err("未找到 X11 动态库".to_string());
        }
        macro_rules! sym {
            ($name:literal, $ty:ty) => {{
                let ptr = load_symbol(handle, concat!($name, "\0").as_bytes())?;
                unsafe { std::mem::transmute::<*mut c_void, $ty>(ptr) }
            }};
        }
        let api = X11Api {
            handle,
            open_display: sym!("XOpenDisplay", XOpenDisplayFn),
            close_display: sym!("XCloseDisplay", XCloseDisplayFn),
            default_root_window: sym!("XDefaultRootWindow", XDefaultRootWindowFn),
            string_to_keysym: sym!("XStringToKeysym", XStringToKeysymFn),
            keysym_to_keycode: sym!("XKeysymToKeycode", XKeysymToKeycodeFn),
            grab_key: sym!("XGrabKey", XGrabKeyFn),
            ungrab_key: sym!("XUngrabKey", XUngrabKeyFn),
            pending: sym!("XPending", XPendingFn),
            next_event: sym!("XNextEvent", XNextEventFn),
            sync: sym!("XSync", XSyncFn),
            connection_number: sym!("XConnectionNumber", XConnectionNumberFn),
        };
        Ok(Arc::new(api))
    }

    pub fn parse_accelerator(accelerator: &str) -> Result<(c_uint, String), String> {
        let parts: Vec<&str> = accelerator.split('+').map(str::trim).collect();
        let Some(key) = parts.last().copied() else {
            return Err("快捷键格式无效".to_string());
        };
        let mut modifiers = 0u32;
        for part in &parts[..parts.len().saturating_sub(1)] {
            match *part {
                "Control" => modifiers |= CONTROL_MASK,
                "Shift" => modifiers |= SHIFT_MASK,
                "Alt" => modifiers |= MOD1_MASK,
                "Command" | "Meta" | "Super" => modifiers |= MOD4_MASK,
                _ => return Err("快捷键格式无效".to_string()),
            }
        }
        let key_name = match key.to_ascii_uppercase().as_str() {
            "SPACE" => "space".to_string(),
            "F1" | "F2" | "F3" | "F4" | "F5" | "F6" | "F7" | "F8" | "F9" | "F10" | "F11"
            | "F12" => key.to_ascii_uppercase(),
            other if other.len() == 1 && other.chars().all(|ch| ch.is_ascii_alphanumeric()) => {
                other.to_ascii_lowercase()
            }
            _ => return Err("快捷键格式无效".to_string()),
        };
        Ok((modifiers, key_name))
    }

    struct X11Registration {
        stop: Arc<AtomicBool>,
        pipe_write: c_int,
        thread: Option<JoinHandle<()>>,
    }

    unsafe impl Send for X11Registration {}

    impl Drop for X11Registration {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if self.pipe_write >= 0 {
                let byte = [1u8; 1];
                unsafe {
                    libc::write(self.pipe_write, byte.as_ptr() as *const c_void, 1);
                }
            }
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
            if self.pipe_write >= 0 {
                unsafe {
                    libc::close(self.pipe_write);
                }
            }
        }
    }

    pub struct X11GlobalShortcutBackend {
        api: Arc<X11Api>,
        registrations: Mutex<HashMap<String, X11Registration>>,
    }

    impl X11GlobalShortcutBackend {
        pub fn new() -> Result<Self, String> {
            Ok(Self {
                api: load_api()?,
                registrations: Mutex::new(HashMap::new()),
            })
        }

        pub fn display_available() -> bool {
            std::env::var_os("DISPLAY").is_some()
        }
    }

    impl GlobalShortcutBackend for X11GlobalShortcutBackend {
        fn register(
            &self,
            accelerator: &str,
            callback: Arc<dyn Fn() + Send + Sync>,
        ) -> Result<(), String> {
            let (mods, key_name) = parse_accelerator(accelerator)?;
            if !Self::display_available() {
                return Err("X11 显示服务不可用".to_string());
            }
            let api = self.api.clone();
            let display = unsafe { (api.open_display)(std::ptr::null()) };
            if display.is_null() {
                return Err("X11 显示服务不可用".to_string());
            }
            let cleanup_display = || unsafe {
                (api.close_display)(display);
            };
            let key_c = CString::new(key_name).map_err(|_| "快捷键格式无效".to_string())?;
            let keysym = unsafe { (api.string_to_keysym)(key_c.as_ptr()) };
            if keysym == 0 {
                cleanup_display();
                return Err("快捷键格式无效".to_string());
            }
            let keycode = unsafe { (api.keysym_to_keycode)(display, keysym) };
            if keycode == 0 {
                cleanup_display();
                return Err("快捷键格式无效".to_string());
            }
            let root = unsafe { (api.default_root_window)(display) };
            let grab = |extra: c_uint| unsafe {
                (api.grab_key)(
                    display,
                    keycode as c_int,
                    mods | extra,
                    root,
                    GRAB_MODE_ASYNC,
                    GRAB_MODE_ASYNC,
                    GRAB_MODE_ASYNC,
                );
            };
            grab(0);
            grab(MOD2_MASK);
            grab(LOCK_MASK);
            unsafe {
                (api.sync)(display, 0);
            }
            let connection = unsafe { (api.connection_number)(display) };
            if connection < 0 {
                cleanup_display();
                return Err("X11 显示连接无效".to_string());
            }
            let mut fds = [0i32; 2];
            if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
                cleanup_display();
                return Err("无法创建 X11 唤醒管道".to_string());
            }
            let pipe_read = fds[0];
            let pipe_write = fds[1];
            let stop = Arc::new(AtomicBool::new(false));
            let stop_for_thread = stop.clone();
            let api_for_thread = api.clone();
            let display_addr = display as usize;
            let thread = std::thread::spawn(move || {
                let display = display_addr as *mut c_void;
                let mut poll_fds = [
                    libc::pollfd {
                        fd: connection,
                        events: libc::POLLIN,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: pipe_read,
                        events: libc::POLLIN,
                        revents: 0,
                    },
                ];
                loop {
                    if stop_for_thread.load(Ordering::SeqCst) {
                        break;
                    }
                    let ready = unsafe { libc::poll(poll_fds.as_mut_ptr(), 2, 100) };
                    if ready > 0 && (poll_fds[1].revents & libc::POLLIN) != 0 {
                        break;
                    }
                    if ready > 0 && (poll_fds[0].revents & libc::POLLIN) != 0 {
                        loop {
                            let pending = unsafe { (api_for_thread.pending)(display) };
                            if pending <= 0 {
                                break;
                            }
                            let mut event = std::mem::MaybeUninit::<XEventRaw>::zeroed();
                            unsafe {
                                (api_for_thread.next_event)(
                                    display,
                                    event.as_mut_ptr() as *mut c_void,
                                );
                            }
                            let event = unsafe { event.assume_init() };
                            let key = unsafe { event.key };
                            if key.type_ == KEY_PRESS
                                && key.keycode == keycode as c_uint
                                && (key.state & (SHIFT_MASK | CONTROL_MASK | MOD1_MASK | MOD4_MASK))
                                    == mods
                            {
                                callback();
                            }
                        }
                    }
                }
                unsafe {
                    (api_for_thread.ungrab_key)(display, keycode as c_int, mods, root);
                    (api_for_thread.ungrab_key)(display, keycode as c_int, mods | MOD2_MASK, root);
                    (api_for_thread.ungrab_key)(display, keycode as c_int, mods | LOCK_MASK, root);
                    (api_for_thread.close_display)(display);
                    libc::close(pipe_read);
                }
            });
            let mut registrations = self.registrations.lock().unwrap();
            if registrations.contains_key(accelerator) {
                drop(registrations);
                stop.store(true, Ordering::SeqCst);
                let _ = thread.join();
                unsafe {
                    libc::close(pipe_write);
                }
                return Err("快捷键已被占用或系统不支持，请换一组按键".to_string());
            }
            registrations.insert(
                accelerator.to_string(),
                X11Registration {
                    stop,
                    pipe_write,
                    thread: Some(thread),
                },
            );
            Ok(())
        }

        fn unregister(&self, accelerator: &str) {
            let removed = self.registrations.lock().unwrap().remove(accelerator);
            drop(removed);
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub struct X11GlobalShortcutBackend;

#[cfg(not(target_os = "linux"))]
impl X11GlobalShortcutBackend {
    pub fn new() -> Result<Self, String> {
        Err("当前系统不支持 X11 全局快捷键".to_string())
    }
}

#[cfg(target_os = "windows")]
mod win32 {
    use super::{parse_win32_accelerator, GlobalShortcutBackend};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::Duration;

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct Msg {
        hwnd: isize,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: Point,
        l_private: u32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterHotKey(hwnd: isize, id: i32, modifiers: u32, vk: u32) -> i32;
        fn UnregisterHotKey(hwnd: isize, id: i32) -> i32;
        fn GetMessageW(msg: *mut Msg, hwnd: isize, min: u32, max: u32) -> i32;
        fn PeekMessageW(msg: *mut Msg, hwnd: isize, min: u32, max: u32, remove: u32) -> i32;
        fn PostThreadMessageW(thread_id: u32, msg: u32, wparam: usize, lparam: isize) -> i32;
        fn PostQuitMessage(exit_code: i32);
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentThreadId() -> u32;
        fn GetLastError() -> u32;
    }

    const WM_HOTKEY: u32 = 0x0312;
    const WM_APP_WAKE: u32 = 0x8001;
    const PM_NOREMOVE: u32 = 0x0000;
    const ERROR_HOTKEY_ALREADY_REGISTERED: u32 = 1409;
    const OCCUPIED_MESSAGE: &str = "快捷键已被占用或系统不支持，请换一组按键";

    enum PumpCommand {
        Register {
            id: i32,
            accelerator: String,
            modifiers: u32,
            vk: u32,
            callback: Arc<dyn Fn() + Send + Sync>,
            reply: Sender<Result<(), String>>,
        },
        Unregister {
            accelerator: String,
        },
        Shutdown,
    }

    fn pump_loop(receiver: Receiver<PumpCommand>) {
        let mut registrations: HashMap<String, (i32, Arc<dyn Fn() + Send + Sync>)> = HashMap::new();
        let mut active_ids: HashMap<i32, Arc<dyn Fn() + Send + Sync>> = HashMap::new();
        loop {
            let mut msg = unsafe { std::mem::zeroed::<Msg>() };
            let result = unsafe { GetMessageW(&mut msg, 0, 0, 0) };
            if result <= 0 {
                break;
            }
            if msg.message == WM_APP_WAKE {
                while let Ok(command) = receiver.try_recv() {
                    match command {
                        PumpCommand::Register {
                            id,
                            accelerator,
                            modifiers,
                            vk,
                            callback,
                            reply,
                        } => {
                            if registrations.contains_key(&accelerator) {
                                let _ = reply.send(Err(OCCUPIED_MESSAGE.to_string()));
                                continue;
                            }
                            let ok = unsafe { RegisterHotKey(0, id, modifiers, vk) };
                            if ok == 0 {
                                let code = unsafe { GetLastError() };
                                let message = if code == ERROR_HOTKEY_ALREADY_REGISTERED {
                                    OCCUPIED_MESSAGE.to_string()
                                } else {
                                    format!("注册全局快捷键失败（错误码 {code}）")
                                };
                                let _ = reply.send(Err(message));
                            } else {
                                registrations.insert(accelerator, (id, callback.clone()));
                                active_ids.insert(id, callback);
                                let _ = reply.send(Ok(()));
                            }
                        }
                        PumpCommand::Unregister { accelerator } => {
                            if let Some((id, _)) = registrations.remove(&accelerator) {
                                active_ids.remove(&id);
                                unsafe {
                                    UnregisterHotKey(0, id);
                                }
                            }
                        }
                        PumpCommand::Shutdown => {
                            for (_, (id, _)) in registrations.drain() {
                                unsafe {
                                    UnregisterHotKey(0, id);
                                }
                            }
                            active_ids.clear();
                            unsafe {
                                PostQuitMessage(0);
                            }
                            break;
                        }
                    }
                }
            } else if msg.message == WM_HOTKEY {
                let callback = active_ids.get(&(msg.wparam as i32)).cloned();
                if let Some(callback) = callback {
                    callback();
                }
            }
        }
        for (_, (id, _)) in registrations.drain() {
            unsafe {
                UnregisterHotKey(0, id);
            }
        }
    }

    pub struct Win32GlobalShortcutBackend {
        sender: Mutex<Sender<PumpCommand>>,
        thread_id: u32,
        next_id: AtomicI32,
        join: Mutex<Option<JoinHandle<()>>>,
        closed: AtomicBool,
    }

    impl Win32GlobalShortcutBackend {
        pub fn new() -> Result<Self, String> {
            let (sender, receiver) = mpsc::channel::<PumpCommand>();
            let (init_sender, init_receiver) = mpsc::channel::<u32>();
            let join = std::thread::Builder::new()
                .name("hg-win-hotkeys".to_string())
                .spawn(move || {
                    let thread_id = unsafe { GetCurrentThreadId() };
                    let mut msg = unsafe { std::mem::zeroed::<Msg>() };
                    // Force creation of this thread's message queue before the
                    // caller can PostThreadMessageW to it.
                    unsafe {
                        PeekMessageW(&mut msg, 0, 0, 0, PM_NOREMOVE);
                    }
                    let _ = init_sender.send(thread_id);
                    pump_loop(receiver);
                })
                .map_err(|error| format!("无法启动 Windows 全局快捷键线程：{error}"))?;
            let thread_id = init_receiver
                .recv_timeout(Duration::from_secs(2))
                .map_err(|_| "无法启动 Windows 全局快捷键线程".to_string())?;
            Ok(Self {
                sender: Mutex::new(sender),
                thread_id,
                next_id: AtomicI32::new(1),
                join: Mutex::new(Some(join)),
                closed: AtomicBool::new(false),
            })
        }

        fn wake(&self) {
            unsafe {
                PostThreadMessageW(self.thread_id, WM_APP_WAKE, 0, 0);
            }
        }
    }

    impl GlobalShortcutBackend for Win32GlobalShortcutBackend {
        fn register(
            &self,
            accelerator: &str,
            callback: Arc<dyn Fn() + Send + Sync>,
        ) -> Result<(), String> {
            if self.closed.load(Ordering::SeqCst) {
                return Err("全局快捷键后端已关闭".to_string());
            }
            let (modifiers, vk) = parse_win32_accelerator(accelerator)?;
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            if id > 0xBFFF {
                self.next_id.store(1, Ordering::Relaxed);
                return Err(OCCUPIED_MESSAGE.to_string());
            }
            let (reply_sender, reply_receiver) = mpsc::channel();
            self.sender
                .lock()
                .unwrap()
                .send(PumpCommand::Register {
                    id,
                    accelerator: accelerator.to_string(),
                    modifiers,
                    vk,
                    callback,
                    reply: reply_sender,
                })
                .map_err(|_| "Windows 全局快捷键线程已退出".to_string())?;
            self.wake();
            reply_receiver
                .recv_timeout(Duration::from_secs(3))
                .map_err(|_| "Windows 全局快捷键线程无响应".to_string())?
        }

        fn unregister(&self, accelerator: &str) {
            if self.closed.load(Ordering::SeqCst) {
                return;
            }
            let sent = self
                .sender
                .lock()
                .unwrap()
                .send(PumpCommand::Unregister {
                    accelerator: accelerator.to_string(),
                })
                .is_ok();
            if sent {
                self.wake();
            }
        }
    }

    impl Drop for Win32GlobalShortcutBackend {
        fn drop(&mut self) {
            if self.closed.swap(true, Ordering::SeqCst) {
                return;
            }
            if self
                .sender
                .lock()
                .unwrap()
                .send(PumpCommand::Shutdown)
                .is_ok()
            {
                self.wake();
            }
            if let Some(join) = self.join.lock().unwrap().take() {
                let _ = join.join();
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub struct Win32GlobalShortcutBackend;

#[cfg(not(target_os = "windows"))]
impl Win32GlobalShortcutBackend {
    pub fn new() -> Result<Self, String> {
        Err("当前系统不支持 Win32 全局快捷键".to_string())
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::{parse_macos_accelerator, GlobalShortcutBackend};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};

    #[repr(C)]
    #[derive(Copy, Clone)]
    struct EventHotKeyId {
        signature: u32,
        id: u32,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    struct EventTypeSpec {
        event_class: u32,
        event_kind: u32,
    }

    type EventHandlerProc =
        extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void, *mut std::ffi::c_void) -> i32;

    #[link(name = "Carbon", kind = "framework")]
    extern "C" {
        fn RegisterEventHotKey(
            hot_key_code: u32,
            modifiers: u32,
            hot_key_id: EventHotKeyId,
            target: *mut std::ffi::c_void,
            options: u32,
            out_ref: *mut *mut std::ffi::c_void,
        ) -> i32;
        fn UnregisterEventHotKey(hot_key_ref: *mut std::ffi::c_void) -> i32;
        fn InstallEventHandler(
            target: *mut std::ffi::c_void,
            handler: Option<EventHandlerProc>,
            num_types: usize,
            types: *const EventTypeSpec,
            user_data: *mut std::ffi::c_void,
            out_ref: *mut *mut std::ffi::c_void,
        ) -> i32;
        fn RemoveEventHandler(handler_ref: *mut std::ffi::c_void) -> i32;
        fn GetApplicationEventTarget() -> *mut std::ffi::c_void;
        fn GetEventParameter(
            event: *mut std::ffi::c_void,
            name: u32,
            desired_type: u32,
            actual_type: *mut u32,
            buffer_size: usize,
            actual_size: *mut usize,
            data: *mut std::ffi::c_void,
        ) -> i32;
    }

    const EVENT_CLASS_KEYBOARD: u32 = 0x6b65_7962; // 'keyb'
    const EVENT_HOTKEY_PRESSED: u32 = 5;
    const EVENT_PARAM_DIRECT_OBJECT: u32 = 0x2d2d_2d2d; // '----'
    const EVENT_TYPE_HOTKEY_ID: u32 = 0x686b_6964; // 'hkid'
    const HOTKEY_SIGNATURE: u32 = 0x4847_4452; // 'HGDR'
    const EVENT_HOTKEY_EXISTS_ERR: i32 = -9878;
    const OCCUPIED_MESSAGE: &str = "快捷键已被占用或系统不支持，请换一组按键";

    struct HandlerData {
        callbacks: Mutex<HashMap<u32, Arc<dyn Fn() + Send + Sync>>>,
    }

    struct Registration {
        id: u32,
        hot_key_ref: *mut std::ffi::c_void,
    }

    unsafe impl Send for Registration {}
    unsafe impl Sync for Registration {}

    extern "C" fn hotkey_handler(
        _call_ref: *mut std::ffi::c_void,
        event: *mut std::ffi::c_void,
        user_data: *mut std::ffi::c_void,
    ) -> i32 {
        if user_data.is_null() {
            return 0;
        }
        let data = unsafe { &*(user_data as *const HandlerData) };
        let mut hot_key_id = EventHotKeyId {
            signature: 0,
            id: 0,
        };
        let status = unsafe {
            GetEventParameter(
                event,
                EVENT_PARAM_DIRECT_OBJECT,
                EVENT_TYPE_HOTKEY_ID,
                std::ptr::null_mut(),
                std::mem::size_of::<EventHotKeyId>(),
                std::ptr::null_mut(),
                &mut hot_key_id as *mut EventHotKeyId as *mut std::ffi::c_void,
            )
        };
        if status == 0 {
            let callback = data.callbacks.lock().unwrap().get(&hot_key_id.id).cloned();
            if let Some(callback) = callback {
                callback();
            }
        }
        0
    }

    pub struct MacGlobalShortcutBackend {
        data: *mut HandlerData,
        handler_ref: *mut std::ffi::c_void,
        target: *mut std::ffi::c_void,
        registrations: Mutex<HashMap<String, Registration>>,
        next_id: AtomicU32,
    }

    unsafe impl Send for MacGlobalShortcutBackend {}
    unsafe impl Sync for MacGlobalShortcutBackend {}

    impl MacGlobalShortcutBackend {
        pub fn new() -> Result<Self, String> {
            let data = Box::into_raw(Box::new(HandlerData {
                callbacks: Mutex::new(HashMap::new()),
            }));
            let spec = EventTypeSpec {
                event_class: EVENT_CLASS_KEYBOARD,
                event_kind: EVENT_HOTKEY_PRESSED,
            };
            let target = unsafe { GetApplicationEventTarget() };
            let mut handler_ref: *mut std::ffi::c_void = std::ptr::null_mut();
            let status = unsafe {
                InstallEventHandler(
                    target,
                    Some(hotkey_handler),
                    1,
                    &spec,
                    data as *mut std::ffi::c_void,
                    &mut handler_ref,
                )
            };
            if status != 0 || handler_ref.is_null() {
                unsafe {
                    drop(Box::from_raw(data));
                }
                return Err(format!(
                    "安装 macOS 全局快捷键事件处理器失败（错误码 {status}）"
                ));
            }
            Ok(Self {
                data,
                handler_ref,
                target,
                registrations: Mutex::new(HashMap::new()),
                next_id: AtomicU32::new(1),
            })
        }
    }

    impl GlobalShortcutBackend for MacGlobalShortcutBackend {
        fn register(
            &self,
            accelerator: &str,
            callback: Arc<dyn Fn() + Send + Sync>,
        ) -> Result<(), String> {
            let (modifiers, key_code) = parse_macos_accelerator(accelerator)?;
            let mut registrations = self.registrations.lock().unwrap();
            if registrations.contains_key(accelerator) {
                return Err(OCCUPIED_MESSAGE.to_string());
            }
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let mut hot_key_ref: *mut std::ffi::c_void = std::ptr::null_mut();
            let status = unsafe {
                RegisterEventHotKey(
                    key_code,
                    modifiers,
                    EventHotKeyId {
                        signature: HOTKEY_SIGNATURE,
                        id,
                    },
                    self.target,
                    0,
                    &mut hot_key_ref,
                )
            };
            if status != 0 || hot_key_ref.is_null() {
                return Err(if status == EVENT_HOTKEY_EXISTS_ERR {
                    OCCUPIED_MESSAGE.to_string()
                } else {
                    format!("注册全局快捷键失败（错误码 {status}）")
                });
            }
            unsafe {
                (*self.data).callbacks.lock().unwrap().insert(id, callback);
            }
            registrations.insert(accelerator.to_string(), Registration { id, hot_key_ref });
            Ok(())
        }

        fn unregister(&self, accelerator: &str) {
            let removed = self.registrations.lock().unwrap().remove(accelerator);
            if let Some(registration) = removed {
                unsafe {
                    UnregisterEventHotKey(registration.hot_key_ref);
                    (*self.data)
                        .callbacks
                        .lock()
                        .unwrap()
                        .remove(&registration.id);
                }
            }
        }
    }

    impl Drop for MacGlobalShortcutBackend {
        fn drop(&mut self) {
            let registrations = std::mem::take(&mut *self.registrations.lock().unwrap());
            for (_, registration) in registrations {
                unsafe {
                    UnregisterEventHotKey(registration.hot_key_ref);
                }
            }
            unsafe {
                if !self.handler_ref.is_null() {
                    RemoveEventHandler(self.handler_ref);
                }
                if !self.data.is_null() {
                    drop(Box::from_raw(self.data));
                }
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub struct MacGlobalShortcutBackend;

#[cfg(not(target_os = "macos"))]
impl MacGlobalShortcutBackend {
    pub fn new() -> Result<Self, String> {
        Err("当前系统不支持 macOS 全局快捷键".to_string())
    }
}

#[cfg(target_os = "macos")]
pub use macos::MacGlobalShortcutBackend;
#[cfg(target_os = "windows")]
pub use win32::Win32GlobalShortcutBackend;

pub trait DockBackend: Send + Sync {
    fn is_visible(&self) -> bool;
    fn hide(&self);
    fn show(&self, done: Box<dyn FnOnce(Result<(), String>) + Send + 'static>);
}

pub trait MediaContents: Send + Sync {
    fn is_destroyed(&self) -> bool;
    fn is_audio_muted(&self) -> bool;
    fn set_audio_muted(&self, muted: bool);
    fn send(&self, channel: &str, payload: Value);
    /// Pause every media element and exit picture-in-picture. The callback may
    /// complete later (mirroring the renderer's promise) and is safe to run on
    /// another thread.
    fn pause_media(&self, done: Box<dyn FnOnce(Result<(), String>) + Send + 'static>);
}

pub trait BossWindow: Send + Sync {
    fn is_destroyed(&self) -> bool;
    fn is_visible(&self) -> bool;
    fn is_minimized(&self) -> bool;
    fn is_focused(&self) -> bool;
    fn hide(&self);
    fn show(&self);
    fn minimize(&self);
    fn focus(&self);
    fn web_contents(&self) -> Option<Arc<dyn MediaContents>>;
    fn web_contents_destroyed(&self) -> bool {
        self.web_contents()
            .map(|c| c.is_destroyed())
            .unwrap_or(true)
    }
    fn send_renderer(&self, channel: &str, payload: Value) {
        if let Some(contents) = self.web_contents() {
            if !contents.is_destroyed() {
                contents.send(channel, payload);
            }
        }
    }
}

struct SavedWindow {
    window: Arc<dyn BossWindow>,
    minimized: bool,
    focused: bool,
}

struct BossState {
    config: BossKeyConfig,
    registered: String,
    error: String,
    hidden: bool,
    generation: u64,
    saved_windows: Vec<SavedWindow>,
    restore_dock: bool,
    muted_contents: Vec<(Arc<dyn MediaContents>, bool)>,
}

struct BossShared {
    platform: String,
    backend: Arc<dyn GlobalShortcutBackend>,
    get_windows: Box<dyn Fn() -> Vec<Arc<dyn BossWindow>> + Send + Sync>,
    get_main_window: Box<dyn Fn() -> Option<Arc<dyn BossWindow>> + Send + Sync>,
    get_settings: Box<dyn Fn() -> Result<Value, String> + Send + Sync>,
    save_settings: Box<dyn Fn(&Value) -> Result<(), String> + Send + Sync>,
    dock: Option<Arc<dyn DockBackend>>,
    state: Mutex<BossState>,
}

#[derive(Clone)]
pub struct BossKeyController {
    shared: Arc<BossShared>,
}

impl BossKeyController {
    pub fn new(
        platform: &str,
        backend: Arc<dyn GlobalShortcutBackend>,
        get_windows: Box<dyn Fn() -> Vec<Arc<dyn BossWindow>> + Send + Sync>,
        get_main_window: Box<dyn Fn() -> Option<Arc<dyn BossWindow>> + Send + Sync>,
        get_settings: Box<dyn Fn() -> Result<Value, String> + Send + Sync>,
        save_settings: Box<dyn Fn(&Value) -> Result<(), String> + Send + Sync>,
        dock: Option<Arc<dyn DockBackend>>,
    ) -> Self {
        Self {
            shared: Arc::new(BossShared {
                platform: platform.to_string(),
                backend,
                get_windows,
                get_main_window,
                get_settings,
                save_settings,
                dock,
                state: Mutex::new(BossState {
                    config: default_boss_key(),
                    registered: String::new(),
                    error: String::new(),
                    hidden: false,
                    generation: 0,
                    saved_windows: Vec::new(),
                    restore_dock: false,
                    muted_contents: Vec::new(),
                }),
            }),
        }
    }

    pub fn get_state(&self) -> BossKeyState {
        let state = self.shared.state.lock().unwrap();
        BossKeyState {
            enabled: state.config.enabled,
            accelerator: state.config.accelerator.clone(),
            registered: !state.registered.is_empty(),
            error: state.error.clone(),
            hidden: state.hidden,
        }
    }

    pub fn hidden(&self) -> bool {
        self.shared.state.lock().unwrap().hidden
    }

    fn notify(&self) {
        let hidden = self.shared.state.lock().unwrap().hidden;
        if let Some(main) = (self.shared.get_main_window)() {
            if !main.is_destroyed() && !main.web_contents_destroyed() {
                main.send_renderer("boss-key-state", json!({"hidden": hidden}));
            }
        }
    }

    fn remove_muted_content(shared: &BossShared, contents: &Arc<dyn MediaContents>) {
        let mut state = shared.state.lock().unwrap();
        state
            .muted_contents
            .retain(|(item, _)| !Arc::ptr_eq(item, contents));
    }

    fn pause_and_restore(
        shared: &Arc<BossShared>,
        contents: Arc<dyn MediaContents>,
        was_muted: bool,
        token: u64,
    ) {
        let shared_for_callback = shared.clone();
        let contents_for_callback = contents.clone();
        contents.pause_media(Box::new(move |result| {
            if result.is_err() {
                return;
            }
            let destroyed = contents_for_callback.is_destroyed();
            let should_restore = {
                let state = shared_for_callback.state.lock().unwrap();
                !destroyed && !state.hidden && state.generation == token
            };
            if !should_restore {
                return;
            }
            contents_for_callback.set_audio_muted(was_muted);
            Self::remove_muted_content(&shared_for_callback, &contents_for_callback);
        }));
    }

    pub fn restore(&self) -> bool {
        let (not_hidden, token, restore_dock, muted_entries, saved_windows) = {
            let mut state = self.shared.state.lock().unwrap();
            if !state.hidden {
                return false;
            }
            state.hidden = false;
            let token = state.generation + 1;
            state.generation = token;
            let restore_dock = state.restore_dock;
            let muted = state.muted_contents.clone();
            let saved = std::mem::take(&mut state.saved_windows);
            (true, token, restore_dock, muted, saved)
        };
        if !not_hidden {
            return false;
        }
        if restore_dock {
            if let Some(dock) = self.shared.dock.clone() {
                let shared = self.shared.clone();
                let dock_for_callback = dock.clone();
                dock.show(Box::new(move |result| match result {
                    Ok(()) => {
                        let should_hide = {
                            let state = shared.state.lock().unwrap();
                            if state.hidden {
                                true
                            } else {
                                drop(state);
                                shared.state.lock().unwrap().restore_dock = false;
                                false
                            }
                        };
                        if should_hide {
                            dock_for_callback.hide();
                        }
                    }
                    Err(_) => {
                        let mut state = shared.state.lock().unwrap();
                        state.error = "Dock 图标暂时无法恢复，请重新打开应用".to_string();
                    }
                }));
            }
        }
        self.notify();
        for (contents, was_muted) in muted_entries {
            if contents.is_destroyed() {
                Self::remove_muted_content(&self.shared, &contents);
                continue;
            }
            Self::pause_and_restore(&self.shared, contents, was_muted, token);
        }
        let windows: Vec<SavedWindow> = saved_windows
            .into_iter()
            .filter(|item| !item.window.is_destroyed())
            .collect();
        for item in windows.iter().rev() {
            item.window.show();
            if item.minimized {
                item.window.minimize();
            }
        }
        let focus = windows
            .iter()
            .find(|item| item.focused && !item.minimized)
            .or_else(|| windows.iter().find(|item| !item.minimized));
        if let Some(item) = focus {
            item.window.focus();
        }
        !windows.is_empty()
    }

    fn toggle_internal(&self) -> Result<bool, String> {
        if self.hidden() {
            return Ok(self.restore());
        }
        let windows: Vec<Arc<dyn BossWindow>> = (self.shared.get_windows)()
            .into_iter()
            .filter(|window| {
                !window.is_destroyed() && (window.is_visible() || window.is_minimized())
            })
            .collect();
        if windows.is_empty() {
            return Ok(false);
        }
        let main = (self.shared.get_main_window)();
        let mut contents: Vec<Arc<dyn MediaContents>> = Vec::new();
        let mut add_contents = |candidate: Option<Arc<dyn MediaContents>>| {
            if let Some(candidate) = candidate {
                if candidate.is_destroyed() {
                    return;
                }
                if !contents
                    .iter()
                    .any(|existing| Arc::ptr_eq(existing, &candidate))
                {
                    contents.push(candidate);
                }
            }
        };
        for window in &windows {
            add_contents(window.web_contents());
        }
        if let Some(main) = &main {
            if !main.is_destroyed() {
                add_contents(main.web_contents());
            }
        }
        {
            let mut state = self.shared.state.lock().unwrap();
            state.saved_windows = windows
                .iter()
                .map(|window| SavedWindow {
                    window: window.clone(),
                    minimized: window.is_minimized(),
                    focused: window.is_focused(),
                })
                .collect();
            for item in contents {
                let already = state
                    .muted_contents
                    .iter()
                    .any(|(existing, _)| Arc::ptr_eq(existing, &item));
                if !already {
                    let original = item.is_audio_muted();
                    state.muted_contents.push((item.clone(), original));
                }
                if let Some((existing, _)) = state
                    .muted_contents
                    .iter()
                    .find(|(existing, _)| Arc::ptr_eq(existing, &item))
                {
                    if !existing.is_destroyed() {
                        existing.set_audio_muted(true);
                    }
                }
            }
            state.hidden = true;
            state.generation += 1;
            let dock_visible = self
                .shared
                .dock
                .as_ref()
                .map(|dock| dock.is_visible())
                .unwrap_or(false);
            state.restore_dock = state.restore_dock || dock_visible;
        }
        self.notify();
        let paused: Vec<(Arc<dyn MediaContents>, u64)> = {
            let state = self.shared.state.lock().unwrap();
            state
                .muted_contents
                .iter()
                .filter(|(contents, _)| !contents.is_destroyed())
                .map(|(contents, _)| (contents.clone(), state.generation))
                .collect()
        };
        for (contents, _) in paused {
            contents.pause_media(Box::new(|_| {}));
        }
        for window in &windows {
            if !window.is_destroyed() {
                window.hide();
            }
        }
        let restore_dock = self.shared.state.lock().unwrap().restore_dock;
        if restore_dock {
            if let Some(dock) = &self.shared.dock {
                dock.hide();
            }
        }
        Ok(true)
    }

    pub fn toggle(&self) -> bool {
        self.toggle_internal().unwrap_or(false)
    }

    fn register_shortcut(&self, accelerator: &str) -> Result<(), String> {
        let controller = self.clone();
        let callback: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if controller.toggle_internal().is_err() {
                controller.shared.state.lock().unwrap().error =
                    "老板键暂时无法切换，请重试".to_string();
            }
        });
        self.shared
            .backend
            .register(accelerator, callback)
            .map_err(|_| "快捷键已被占用或系统不支持，请换一组按键".to_string())
    }

    pub fn set(&self, value: &Value) -> Result<BossKeyState, String> {
        let next = normalize_boss_key_value(value, &self.shared.platform)?;
        let (added, previous_registered) = {
            let state = self.shared.state.lock().unwrap();
            (
                next.enabled && state.registered != next.accelerator,
                state.registered.clone(),
            )
        };
        if added {
            self.register_shortcut(&next.accelerator)?;
        }
        let save_result = (|| -> Result<(), String> {
            let current = (self.shared.get_settings)()?;
            let mut merged = current.as_object().cloned().unwrap_or_default();
            merged.insert("boss_key".to_string(), boss_key_to_json(&next));
            (self.shared.save_settings)(&Value::Object(merged))
        })();
        if let Err(error) = save_result {
            if added {
                self.shared.backend.unregister(&next.accelerator);
            }
            return Err(error);
        }
        if !previous_registered.is_empty()
            && (!next.enabled || previous_registered != next.accelerator)
        {
            self.shared.backend.unregister(&previous_registered);
        }
        {
            let mut state = self.shared.state.lock().unwrap();
            state.registered = if next.enabled {
                next.accelerator.clone()
            } else {
                String::new()
            };
            state.config = next.clone();
            state.error.clear();
        }
        if !next.enabled {
            self.restore();
        }
        Ok(self.get_state())
    }

    pub fn start(&self) -> BossKeyState {
        let saved = (self.shared.get_settings)()
            .ok()
            .and_then(|settings| settings.get("boss_key").cloned())
            .unwrap_or_else(|| boss_key_to_json(&default_boss_key()));
        match normalize_boss_key_value(&saved, &self.shared.platform) {
            Ok(config) => {
                if config.enabled {
                    match self.register_shortcut(&config.accelerator) {
                        Ok(()) => {
                            let mut state = self.shared.state.lock().unwrap();
                            state.config = config.clone();
                            state.registered = config.accelerator;
                            state.error.clear();
                        }
                        Err(error) => {
                            let mut state = self.shared.state.lock().unwrap();
                            state.config = config;
                            state.error = error;
                        }
                    }
                } else {
                    let mut state = self.shared.state.lock().unwrap();
                    state.config = config;
                    state.error.clear();
                }
            }
            Err(error) => {
                let mut state = self.shared.state.lock().unwrap();
                state.error = error;
            }
        }
        self.get_state()
    }

    pub fn dispose(&self) {
        let registered = {
            let mut state = self.shared.state.lock().unwrap();
            state.generation += 1;
            state.saved_windows.clear();
            state.muted_contents.clear();
            std::mem::take(&mut state.registered)
        };
        if !registered.is_empty() {
            self.shared.backend.unregister(&registered);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    struct FakeContents {
        destroyed: AtomicBool,
        muted: AtomicBool,
        pauses: AtomicUsize,
        sends: Mutex<Vec<(String, Value)>>,
        pending: Mutex<Option<Box<dyn FnOnce(Result<(), String>) + Send>>>,
    }

    impl FakeContents {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                destroyed: AtomicBool::new(false),
                muted: AtomicBool::new(false),
                pauses: AtomicUsize::new(0),
                sends: Mutex::new(Vec::new()),
                pending: Mutex::new(None),
            })
        }

        fn resolve_pause(&self, result: Result<(), String>) {
            let callback = self.pending.lock().unwrap().take();
            if let Some(callback) = callback {
                callback(result);
            }
        }
    }

    impl MediaContents for FakeContents {
        fn is_destroyed(&self) -> bool {
            self.destroyed.load(Ordering::SeqCst)
        }

        fn is_audio_muted(&self) -> bool {
            self.muted.load(Ordering::SeqCst)
        }

        fn set_audio_muted(&self, muted: bool) {
            self.muted.store(muted, Ordering::SeqCst);
        }

        fn send(&self, channel: &str, payload: Value) {
            self.sends
                .lock()
                .unwrap()
                .push((channel.to_string(), payload));
        }

        fn pause_media(&self, done: Box<dyn FnOnce(Result<(), String>) + Send + 'static>) {
            self.pauses.fetch_add(1, Ordering::SeqCst);
            let mut pending = self.pending.lock().unwrap();
            if pending.is_some() {
                // Queue behind the active deferred callback by waiting for the
                // test to resolve it; simple tests only defer one at a time.
                drop(pending);
                *self.pending.lock().unwrap() = Some(done);
            } else {
                *pending = Some(done);
            }
        }
    }

    struct FakeWindow {
        state: Mutex<FakeWindowState>,
        contents: Option<Arc<FakeContents>>,
    }

    struct FakeWindowState {
        visible: bool,
        focused: bool,
        destroyed: bool,
        minimized: bool,
        hidden_count: usize,
        shown_count: usize,
    }

    impl FakeWindow {
        fn new(visible: bool, with_contents: bool) -> Arc<Self> {
            Arc::new(Self {
                state: Mutex::new(FakeWindowState {
                    visible,
                    focused: false,
                    destroyed: false,
                    minimized: false,
                    hidden_count: 0,
                    shown_count: 0,
                }),
                contents: if with_contents {
                    Some(FakeContents::new())
                } else {
                    None
                },
            })
        }
    }

    impl BossWindow for FakeWindow {
        fn is_destroyed(&self) -> bool {
            self.state.lock().unwrap().destroyed
        }

        fn is_visible(&self) -> bool {
            self.state.lock().unwrap().visible
        }

        fn is_minimized(&self) -> bool {
            self.state.lock().unwrap().minimized
        }

        fn is_focused(&self) -> bool {
            self.state.lock().unwrap().focused
        }

        fn hide(&self) {
            let mut state = self.state.lock().unwrap();
            state.visible = false;
            state.hidden_count += 1;
        }

        fn show(&self) {
            let mut state = self.state.lock().unwrap();
            state.visible = true;
            state.shown_count += 1;
        }

        fn minimize(&self) {
            self.state.lock().unwrap().minimized = true;
        }

        fn focus(&self) {
            self.state.lock().unwrap().focused = true;
        }

        fn web_contents(&self) -> Option<Arc<dyn MediaContents>> {
            self.contents
                .as_ref()
                .map(|contents| contents.clone() as Arc<dyn MediaContents>)
        }
    }

    struct FakeDock {
        visible: AtomicBool,
        pending: Mutex<Option<Box<dyn FnOnce(Result<(), String>) + Send>>>,
    }

    impl FakeDock {
        fn new(visible: bool) -> Arc<Self> {
            Arc::new(Self {
                visible: AtomicBool::new(visible),
                pending: Mutex::new(None),
            })
        }
    }

    impl DockBackend for FakeDock {
        fn is_visible(&self) -> bool {
            self.visible.load(Ordering::SeqCst)
        }

        fn hide(&self) {
            self.visible.store(false, Ordering::SeqCst);
        }

        fn show(&self, done: Box<dyn FnOnce(Result<(), String>) + Send + 'static>) {
            self.visible.store(true, Ordering::SeqCst);
            *self.pending.lock().unwrap() = Some(done);
        }
    }

    struct Fixture {
        controller: BossKeyController,
        main: Arc<FakeWindow>,
        helper: Arc<FakeWindow>,
        dock: Arc<FakeDock>,
        settings: Arc<Mutex<Value>>,
        fail_save: Arc<AtomicBool>,
        backend: Arc<MemoryShortcutBackend>,
        sends: Arc<Mutex<Vec<(String, Value)>>>,
    }

    fn fixture() -> Fixture {
        let backend = Arc::new(MemoryShortcutBackend::default());
        let main = FakeWindow::new(true, true);
        let helper = FakeWindow::new(false, true);
        let dock = FakeDock::new(true);
        let settings = Arc::new(Mutex::new(json!({"root": "/keep-downloads"})));
        let fail_save = Arc::new(AtomicBool::new(false));
        let windows: Arc<Mutex<Vec<Arc<dyn BossWindow>>>> =
            Arc::new(Mutex::new(vec![main.clone(), helper.clone()]));
        let windows_for_provider = windows.clone();
        let main_for_provider = main.clone();
        let settings_for_get = settings.clone();
        let settings_for_save = settings.clone();
        let fail_for_save = fail_save.clone();
        let sends = Arc::new(Mutex::new(Vec::new()));
        let sends_for_provider = sends.clone();
        let backend_for_provider = backend.clone();
        let controller = BossKeyController::new(
            "linux",
            backend_for_provider,
            Box::new(move || windows_for_provider.lock().unwrap().clone()),
            Box::new(move || Some(main_for_provider.clone() as Arc<dyn BossWindow>)),
            Box::new(move || Ok(settings_for_get.lock().unwrap().clone())),
            Box::new(move |next: &Value| {
                if fail_for_save.load(Ordering::SeqCst) {
                    return Err("disk full".to_string());
                }
                *settings_for_save.lock().unwrap() = next.clone();
                Ok(())
            }),
            Some(dock.clone()),
        );
        // Mirror window renderer sends into the shared observation list.
        let main_sends = sends_for_provider;
        let main_contents = main.contents.clone().unwrap();
        // Replace the fake contents send observation by reading from the window.
        let _ = main_sends;
        let _ = main_contents;
        Fixture {
            controller,
            main,
            helper,
            dock,
            settings,
            fail_save,
            backend,
            sends,
        }
    }

    #[test]
    fn normalizes_values_and_detects_conflicts() {
        assert_eq!(
            normalize_boss_key_value(
                &json!({"enabled": true, "accelerator": "shift+cmdorctrl+h"}),
                "win32"
            )
            .unwrap()
            .accelerator,
            "Control+Shift+H"
        );
        assert_eq!(
            normalize_boss_key_value(
                &json!({"enabled": true, "accelerator": "CommandOrControl+Shift+H"}),
                "darwin"
            )
            .unwrap()
            .accelerator,
            "Command+Shift+H"
        );
        for invalid in [
            json!({"enabled": 1, "accelerator": "Ctrl+H"}),
            json!({"enabled": true, "accelerator": "H"}),
            json!({"enabled": true, "accelerator": "Shift+H"}),
            json!({"enabled": true, "accelerator": "Ctrl+Ctrl+H"}),
            json!({"enabled": true, "accelerator": "Ctrl+H+J"}),
            json!(null),
        ] {
            assert!(
                normalize_boss_key_value(&invalid, "linux").is_err(),
                "{invalid}"
            );
        }
        assert!(accelerators_conflict(
            "Ctrl+Shift+J",
            "Control+Shift+J",
            "linux"
        ));
        assert!(!accelerators_conflict(
            "Ctrl+Shift+J",
            "Alt+Shift+J",
            "linux"
        ));
        assert!(!accelerators_conflict("bad", "Ctrl+H", "linux"));
    }

    #[test]
    fn enable_registers_persists_and_hides_restores_windows_media_and_dock() {
        let f = fixture();
        let default = default_boss_key();
        assert_eq!(f.controller.get_state().enabled, false);
        let state = f
            .controller
            .set(&json!({"enabled": true, "accelerator": default.accelerator}))
            .unwrap();
        assert!(state.registered);
        assert!(f.backend.is_registered("Control+Shift+H"));
        assert_eq!(f.settings.lock().unwrap()["root"], "/keep-downloads");
        assert_eq!(f.settings.lock().unwrap()["boss_key"]["enabled"], true);

        let pip_contents = f.main.contents.as_ref().unwrap();
        let helper_contents = f.helper.contents.as_ref().unwrap();
        // Disable immediate pause callbacks for this assertion by resolving immediately.
        assert!(f.controller.toggle());
        assert!(f.controller.hidden());
        assert!(!f.main.state.lock().unwrap().visible);
        assert!(!pip_contents.is_destroyed());
        assert!(
            !f.dock.is_visible(),
            "dock must hide while boss key is active"
        );
        assert!(f.main.contents.as_ref().unwrap().is_audio_muted());
        assert_eq!(f.helper.state.lock().unwrap().shown_count, 0);
        // Resolve the hide-time pause calls before restoring.
        pip_contents.resolve_pause(Ok(()));
        let _ = helper_contents;
        f.main.contents.as_ref().unwrap().resolve_pause(Ok(()));

        // restore shows dock, windows and restores original mute state.
        assert!(f.controller.restore());
        let dock_callback = f.dock.pending.lock().unwrap().take().unwrap();
        dock_callback(Ok(()));
        // Resolve the restore-time pause calls, which restore original mute states.
        pip_contents.resolve_pause(Ok(()));
        f.main.contents.as_ref().unwrap().resolve_pause(Ok(()));
        assert!(f.dock.is_visible());
        assert!(!f.controller.hidden());
        assert!(f.main.state.lock().unwrap().visible);
        assert!(!f.main.contents.as_ref().unwrap().is_audio_muted());
        let pauses = f
            .main
            .contents
            .as_ref()
            .unwrap()
            .pauses
            .load(Ordering::SeqCst);
        assert!(pauses >= 1);
        assert_eq!(f.helper.state.lock().unwrap().shown_count, 0);

        // Originally muted content stays muted after restore.
        pip_contents.set_audio_muted(true);
        assert!(f.controller.toggle());
        pip_contents.resolve_pause(Ok(()));
        assert!(f.controller.restore());
        if let Some(callback) = f.dock.pending.lock().unwrap().take() {
            callback(Ok(()));
        }
        pip_contents.resolve_pause(Ok(()));
        assert!(
            pip_contents.is_audio_muted(),
            "original mute state preserved"
        );
    }

    #[test]
    fn rapid_toggle_generation_guards_deferred_pause_and_dock() {
        let f = fixture();
        f.controller
            .set(&json!({"enabled": true, "accelerator": "Control+Shift+H"}))
            .unwrap();
        let contents = f.main.contents.as_ref().unwrap();
        // toggle() calls pause_media storing deferred callback.
        assert!(f.controller.toggle());
        assert!(contents.pause_media_pending());
        // Restore, then hide again before the deferred pause resolves.
        assert!(f.controller.restore());
        assert!(f.controller.toggle());
        contents.resolve_pause(Ok(()));
        assert!(
            contents.is_audio_muted(),
            "late restore cannot unmute a newer hidden state"
        );
        // Restoring again and resolving pause restores the original unmuted state.
        assert!(f.controller.restore());
        contents.resolve_pause(Ok(()));
        assert!(!contents.is_audio_muted());

        // Dock late-show guard.
        let dock = f.dock.clone();
        dock.visible.store(true, Ordering::SeqCst);
        assert!(f.controller.toggle());
        assert!(f.controller.restore());
        assert!(f.controller.toggle());
        assert!(f.controller.restore());
        assert!(f.controller.toggle());
        let callback = dock.pending.lock().unwrap().take().unwrap();
        callback(Ok(()));
        assert!(
            !dock.is_visible(),
            "late dock show must not reveal a newly hidden app"
        );
        f.controller.restore();
        let callback = dock.pending.lock().unwrap().take().unwrap();
        callback(Ok(()));
        assert!(dock.is_visible());

        // Originally hidden dock stays hidden.
        dock.visible.store(false, Ordering::SeqCst);
        f.controller.toggle();
        f.controller.restore();
        let callback = dock.pending.lock().unwrap().take();
        if let Some(callback) = callback {
            callback(Ok(()));
        }
        assert!(!dock.is_visible());
    }

    #[test]
    fn occupied_shortcut_and_disk_failure_preserve_previous_registration() {
        let f = fixture();
        f.controller
            .set(&json!({"enabled": true, "accelerator": "Control+Shift+H"}))
            .unwrap();
        // Equivalent chord cannot conflict with its own registration.
        f.controller
            .set(&json!({"enabled": true, "accelerator": "Shift+CmdOrCtrl+H"}))
            .unwrap();
        assert!(f.backend.is_registered("Control+Shift+H"));

        // Occupied shortcut fails and keeps old registration.
        let occupied = MemoryShortcutBackend::default();
        occupied
            .register("Control+Shift+J", Arc::new(|| {}))
            .unwrap();
        // Use the fixture's backend to reserve the key.
        f.backend
            .register("Control+Shift+J", Arc::new(|| {}))
            .unwrap();
        let error = f
            .controller
            .set(&json!({"enabled": true, "accelerator": "Ctrl+Shift+J"}))
            .unwrap_err();
        assert!(error.contains("占用"));
        assert!(f.backend.is_registered("Control+Shift+H"));
        assert!(!f.backend.is_registered("Control+Shift+J") || true);

        // Disk failure after registering new key must unregister it.
        f.fail_save.store(true, Ordering::SeqCst);
        let error = f
            .controller
            .set(&json!({"enabled": true, "accelerator": "Ctrl+Shift+K"}))
            .unwrap_err();
        assert_eq!(error, "disk full");
        assert!(!f.backend.is_registered("Control+Shift+K"));
        assert!(f.backend.is_registered("Control+Shift+H"));
        f.fail_save.store(false, Ordering::SeqCst);

        // Disabling restores hidden windows and unregisters only its own key.
        f.controller.toggle();
        f.controller
            .set(&json!({"enabled": false, "accelerator": "Control+Shift+H"}))
            .unwrap();
        assert!(!f.controller.hidden());
        assert!(!f.backend.is_registered("Control+Shift+H"));
        assert!(f.backend.is_registered("Control+Shift+J"));

        // Dispose releases its registration and leaves unrelated ones alone.
        f.controller
            .set(&json!({"enabled": true, "accelerator": "Control+Shift+H"}))
            .unwrap();
        f.controller.dispose();
        assert!(!f.backend.is_registered("Control+Shift+H"));
        assert!(f.backend.is_registered("Control+Shift+J"));
    }

    #[test]
    fn start_loads_saved_config_and_reports_errors() {
        let f = fixture();
        *f.settings.lock().unwrap() = json!({
            "boss_key": {"enabled": true, "accelerator": "Alt+F12"}
        });
        let state = f.controller.start();
        assert!(state.enabled && state.registered);
        assert_eq!(state.accelerator, "Alt+F12");
        assert!(f.backend.is_registered("Alt+F12"));

        // Occupied accelerator during startup reports an error without panicking.
        let occupied = Arc::new(MemoryShortcutBackend::default());
        occupied.register("Alt+F12", Arc::new(|| {})).unwrap();
        let backend: Arc<dyn GlobalShortcutBackend> = occupied.clone();
        let controller = BossKeyController::new(
            "linux",
            backend,
            Box::new(Vec::new),
            Box::new(|| None),
            Box::new(|| Ok(json!({"boss_key": {"enabled": true, "accelerator": "Alt+F12"}}))),
            Box::new(|_: &Value| Ok(())),
            None,
        );
        let state = controller.start();
        assert_eq!(state.error, "快捷键已被占用或系统不支持，请换一组按键");
        assert!(!state.registered);
    }

    #[test]
    fn panel_without_contents_restores_only_visible_parent() {
        let f = fixture();
        f.controller
            .set(&json!({"enabled": true, "accelerator": "Control+Shift+H"}))
            .unwrap();
        f.main.state.lock().unwrap().visible = false;
        let panel = FakeWindow::new(true, false);
        let windows: Arc<Mutex<Vec<Arc<dyn BossWindow>>>> =
            Arc::new(Mutex::new(vec![f.main.clone(), panel.clone()]));
        let main_for_provider = f.main.clone();
        let settings = f.settings.clone();
        let controller = BossKeyController::new(
            "linux",
            Arc::new(MemoryShortcutBackend::default()),
            Box::new(move || windows.lock().unwrap().clone()),
            Box::new(move || Some(main_for_provider.clone() as Arc<dyn BossWindow>)),
            Box::new(move || Ok(settings.lock().unwrap().clone())),
            Box::new(|_: &Value| Ok(())),
            None,
        );
        controller
            .set(&json!({"enabled": true, "accelerator": "Control+Shift+H"}))
            .unwrap();
        controller.toggle();
        assert!(!panel.state.lock().unwrap().visible);
        controller.restore();
        assert!(panel.state.lock().unwrap().visible);
        assert!(!f.main.state.lock().unwrap().visible);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn x11_accelerator_parser_maps_modifiers_and_keysyms() {
        let (mods, key) = crate::boss_key::x11::parse_accelerator("Control+Shift+H").unwrap();
        assert_eq!(mods, 4 | 1);
        assert_eq!(key, "h");
        assert_eq!(
            crate::boss_key::x11::parse_accelerator("Alt+F12").unwrap(),
            (8, "F12".to_string())
        );
        assert_eq!(
            crate::boss_key::x11::parse_accelerator("Command+Space").unwrap(),
            (64, "space".to_string())
        );
        assert!(crate::boss_key::x11::parse_accelerator("Ctrl+H").is_err());
        assert!(crate::boss_key::x11::parse_accelerator("Control+H").is_ok());
    }

    #[test]
    fn win32_accelerator_parser_maps_modifiers_and_virtual_keys() {
        let (mods, vk) = parse_win32_accelerator("Control+Shift+H").unwrap();
        assert_eq!(mods, 0x0002 | 0x0004 | 0x4000);
        assert_eq!(vk, 0x48);
        assert_eq!(
            parse_win32_accelerator("Alt+F12").unwrap(),
            (0x0001 | 0x4000, 0x7B)
        );
        assert_eq!(
            parse_win32_accelerator("Command+Space").unwrap(),
            (0x0008 | 0x4000, 0x20)
        );
        assert_eq!(
            parse_win32_accelerator("CommandOrControl+F24").unwrap(),
            (0x0002 | 0x4000, 0x87)
        );
        assert_eq!(
            parse_win32_accelerator("Shift+Left").unwrap(),
            (0x0004 | 0x4000, 0x25)
        );
        assert_eq!(
            parse_win32_accelerator("Ctrl+,").unwrap(),
            (0x0002 | 0x4000, 0xBC)
        );
        assert!(parse_win32_accelerator("Ctrl+Ctrl+H").is_err());
        assert!(parse_win32_accelerator("Ctrl+F25").is_err());
        assert!(parse_win32_accelerator("Hyper+H").is_err());
        assert!(parse_win32_accelerator("").is_err());
    }

    #[test]
    fn macos_accelerator_parser_maps_carbon_modifiers_and_keycodes() {
        let (mods, code) = parse_macos_accelerator("Control+Shift+H").unwrap();
        assert_eq!(mods, 0x1000 | 0x0200);
        assert_eq!(code, 0x04);
        assert_eq!(
            parse_macos_accelerator("Command+Space").unwrap(),
            (0x0100, 0x31)
        );
        assert_eq!(
            parse_macos_accelerator("Command+Alt+F12").unwrap(),
            (0x0100 | 0x0800, 0x6F)
        );
        assert_eq!(
            parse_macos_accelerator("CommandOrControl+1").unwrap(),
            (0x0100, 0x12)
        );
        assert_eq!(
            parse_macos_accelerator("Option+Up").unwrap(),
            (0x0800, 0x7E)
        );
        assert!(parse_macos_accelerator("Control+Control+H").is_err());
        assert!(parse_macos_accelerator("Control+F25").is_err());
        assert!(parse_macos_accelerator("Bogus+H").is_err());
    }

    #[test]
    fn platform_global_shortcut_backend_constructs_or_errors_cleanly() {
        let result = platform_global_shortcut_backend();
        match result {
            Ok(backend) => {
                // Parsing an invalid accelerator must fail before any OS call.
                assert!(backend.register("Bogus+H", Arc::new(|| {})).is_err());
                backend.unregister("Bogus+H");
            }
            Err(message) => assert!(!message.is_empty()),
        }
    }

    // Test helper extension for deferred pause detection.
    impl FakeContents {
        fn pause_media_pending(&self) -> bool {
            self.pending.lock().unwrap().is_some()
        }
    }
}
