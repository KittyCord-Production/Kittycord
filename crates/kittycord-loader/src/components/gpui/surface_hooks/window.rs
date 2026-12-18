use std::ffi::c_void;
use std::ptr::null;

use super::Hwnd;

#[link(name = "user32")]
unsafe extern "system" {
    pub(super) fn GetActiveWindow() -> Hwnd;
    fn InvalidateRect(window: Hwnd, rect: *const c_void, erase: i32) -> i32;
}

pub(super) fn redraw(hwnd: Hwnd) -> bool {
    // SAFETY: null asks Win32 to invalidate the whole Phoenix client area.
    unsafe { InvalidateRect(hwnd, null(), 0) != 0 }
}
