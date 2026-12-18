use std::ffi::c_void;
use std::time::Duration;

use crate::api::settings_model::{self, CTRL_Q};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcessId() -> u32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetAsyncKeyState(key: i32) -> i16;
    fn GetForegroundWindow() -> *mut c_void;
    fn GetWindowThreadProcessId(wnd: *mut c_void, pid: *mut u32) -> u32;
    fn PostThreadMessageW(thread: u32, message: u32, wparam: usize, lparam: isize) -> i32;
}

// Quits the same way the relaunch button does: WM_QUIT to Phoenix's UI thread.
pub fn install() {
    const WM_QUIT: u32 = 0x0012;
    std::thread::spawn(|| {
        let down = |k| unsafe { GetAsyncKeyState(k) as u16 & 0x8000 != 0 };
        let mut prev = false;
        loop {
            std::thread::sleep(Duration::from_millis(40));
            let q = down(0x51);
            if q && !prev && down(0x11) && !down(0x10) && !down(0x12) && settings_model::get(CTRL_Q.key) {
                let mut pid = 0u32;
                // SAFETY: GetForegroundWindow may return null; GetWindowThreadProcessId tolerates it.
                let thread = unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut pid) };
                // SAFETY: WM_QUIT is a thread message and carries no pointers.
                if pid == unsafe { GetCurrentProcessId() } && unsafe { PostThreadMessageW(thread, WM_QUIT, 0, 0) } == 0
                {
                    crate::log(&format!("ctrl+q: {}", std::io::Error::last_os_error()));
                }
            }
            prev = q;
        }
    });
}
