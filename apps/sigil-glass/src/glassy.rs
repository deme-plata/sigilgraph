//! The Windows "glass": turn on the Windows 11 acrylic backdrop (the desktop blurs through
//! the window), a dark title bar, and rounded corners. Best-effort — on an older Windows,
//! or if a call is not there, nothing happens and the window is exactly as it was.
#![cfg(windows)]

use raw_window_handle::{HasWindowHandle, RawWindowHandle};

#[link(name = "dwmapi")]
extern "system" {
    fn DwmSetWindowAttribute(hwnd: isize, attr: u32, value: *const core::ffi::c_void, size: u32) -> i32;
}

const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
const DWMSBT_ACRYLIC: i32 = 3; // the heavy, frosted blur — the most "glass"
const DWMWCP_ROUND: i32 = 2;

/// Make the window a pane of glass. Call once, after the window exists.
pub fn make_glass(win: &slint::Window) {
    // Slint's own handle → the raw-window-handle → the Win32 HWND.
    let slint_handle = win.window_handle();
    let Ok(raw) = slint_handle.window_handle() else { return };
    let RawWindowHandle::Win32(w) = raw.as_raw() else { return };
    let hwnd = w.hwnd.get();
    let set = |attr: u32, v: i32| unsafe { DwmSetWindowAttribute(hwnd, attr, &v as *const i32 as *const _, 4) };
    set(DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
    set(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND);
    set(DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_ACRYLIC);
}
