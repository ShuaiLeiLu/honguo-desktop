//! Native window integration that egui's `ViewportCommand` cannot express:
//! per-window opacity (Linux X11 `_NET_WM_WINDOW_OPACITY`, Windows layered
//! window alpha, macOS `NSWindow.alphaValue`).

use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Apply window opacity immediately through the platform window manager.
pub fn apply_window_opacity(frame: &eframe::Frame, opacity: f32) -> Result<(), String> {
    let opacity = opacity.clamp(0.2, 1.0);
    let handle = frame
        .window_handle()
        .map_err(|e| format!("无法获取原生窗口句柄：{e}"))?;
    match handle.as_raw() {
        #[cfg(target_os = "linux")]
        RawWindowHandle::Xlib(h) => apply_x11_opacity(h.window as u64, opacity),
        #[cfg(target_os = "linux")]
        RawWindowHandle::Xcb(h) => apply_x11_opacity(h.window.get() as u64, opacity),
        #[cfg(target_os = "windows")]
        RawWindowHandle::Win32(h) => apply_win32_opacity(h.hwnd.get(), opacity),
        #[cfg(target_os = "macos")]
        RawWindowHandle::AppKit(h) => apply_macos_opacity(h.ns_view.as_ptr(), opacity),
        _ => Err("当前窗口系统不支持透明度设置".into()),
    }
}

#[cfg(target_os = "linux")]
fn apply_x11_opacity(window: u64, opacity: f32) -> Result<(), String> {
    use std::ffi::CString;
    let x11 = x11_dl::xlib::Xlib::open().map_err(|e| format!("无法加载 X11：{e}"))?;
    unsafe {
        let display_ptr = (x11.XOpenDisplay)(std::ptr::null());
        if display_ptr.is_null() {
            return Err("X11 显示服务不可用".into());
        }
        let atom_name = CString::new("_NET_WM_WINDOW_OPACITY").unwrap();
        let atom = (x11.XInternAtom)(display_ptr, atom_name.as_ptr(), 0);
        let value: u32 = ((opacity.clamp(0.0, 1.0)) * u32::MAX as f32).round() as u32;
        (x11.XChangeProperty)(
            display_ptr,
            window as x11_dl::xlib::Window,
            atom,
            x11_dl::xlib::XA_CARDINAL,
            32,
            x11_dl::xlib::PropModeReplace,
            (&value as *const u32) as *const u8,
            1,
        );
        (x11.XFlush)(display_ptr);
        (x11.XCloseDisplay)(display_ptr);
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn apply_win32_opacity(hwnd: isize, opacity: f32) -> Result<(), String> {
    #[link(name = "user32")]
    extern "system" {
        fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
        fn SetWindowLongW(hwnd: isize, index: i32, value: i32) -> i32;
        fn SetLayeredWindowAttributes(hwnd: isize, key: u32, alpha: u8, flags: u32) -> i32;
    }
    const GWL_EXSTYLE: i32 = -20;
    const WS_EX_LAYERED: i32 = 0x0008_0000;
    const LWA_ALPHA: u32 = 0x2;
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE);
        if style & WS_EX_LAYERED == 0 {
            SetWindowLongW(hwnd, GWL_EXSTYLE, style | WS_EX_LAYERED);
        }
        let alpha = (opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
        if SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA) == 0 {
            return Err("设置窗口透明度失败".into());
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn apply_macos_opacity(ns_view: *mut std::ffi::c_void, opacity: f32) -> Result<(), String> {
    use objc::runtime::Object;
    use objc::{msg_send, sel, sel_impl};
    unsafe {
        let window: *mut Object = msg_send![ns_view as *mut Object, window];
        if window.is_null() {
            return Err("无法获取 macOS 窗口".into());
        }
        let _: () = msg_send![window, setAlphaValue: opacity.clamp(0.0, 1.0) as f64];
    }
    Ok(())
}
