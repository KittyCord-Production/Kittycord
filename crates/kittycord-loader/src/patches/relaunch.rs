use core::sync::atomic::{AtomicBool, Ordering};
#[cfg(windows)]
use std::ffi::OsString;

use crate::log;

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
    fn WaitForSingleObject(handle: *mut core::ffi::c_void, milliseconds: u32) -> u32;
    fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
}

#[cfg(windows)]
#[link(name = "user32")]
unsafe extern "system" {
    fn PostThreadMessageW(thread: u32, message: u32, wparam: usize, lparam: isize) -> i32;
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
unsafe extern "C" {
    fn kill(pid: i32, signal: i32) -> i32;
}

#[cfg(target_os = "macos")]
static PRELOAD: std::sync::OnceLock<std::ffi::OsString> = std::sync::OnceLock::new();

#[cfg(target_os = "macos")]
pub fn remember_preload() {
    if let Some(value) = std::env::var_os("DYLD_INSERT_LIBRARIES") {
        let _ = PRELOAD.set(value);
    }
}

#[cfg(windows)]
const PREVIOUS: &str = "KITTYCORD_RELAUNCH_AFTER";

static REQUESTED: AtomicBool = AtomicBool::new(false);

// The patched Discord.exe loads us again, and waits in DllMain until this process is gone.
#[cfg(windows)]
pub fn request() {
    const WM_QUIT: u32 = 0x0012;
    if REQUESTED.swap(true, Ordering::Relaxed) {
        return;
    }
    // SAFETY: the native button callback runs on Phoenix's message loop.
    let ui_thread = unsafe { GetCurrentThreadId() };
    // Starting a child on the UI thread can re-enter GPUI's event dispatch.
    std::thread::spawn(move || {
        let result = if let Some(launcher) = std::env::var_os("SUNBIRD_RESTART_EXE").filter(|value| !value.is_empty()) {
            let mut command = std::process::Command::new(launcher);
            command.arg("--wait-pid").arg(std::process::id().to_string());
            if let Some(args) = std::env::var_os("SUNBIRD_RESTART_ARGS") {
                command.args(split_restart_args(&args.to_string_lossy()));
            }
            command.args(std::env::args_os().skip(1)).spawn()
        } else {
            std::env::current_exe().and_then(|exe| {
                std::process::Command::new(exe)
                    .args(std::env::args_os().skip(1))
                    .env(PREVIOUS, std::process::id().to_string())
                    .spawn()
            })
        };
        match result {
            Ok(mut child) => {
                // SAFETY: WM_QUIT is a thread message and carries no pointers.
                if unsafe { PostThreadMessageW(ui_thread, WM_QUIT, 0, 0) } == 0 {
                    log(&format!("relaunch: {}", std::io::Error::last_os_error()));
                    let _ = child.kill();
                    let _ = child.wait();
                    REQUESTED.store(false, Ordering::Relaxed);
                }
            }
            Err(error) => {
                log(&format!("relaunch: {error}"));
                REQUESTED.store(false, Ordering::Relaxed);
            }
        }
    });
}

#[cfg(windows)]
fn split_restart_args(text: &str) -> Vec<OsString> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut started = false;
    let mut slashes = 0;
    for ch in text.chars() {
        match ch {
            '\\' => slashes += 1,
            '"' => {
                current.push_str(&"\\".repeat(slashes / 2));
                if slashes % 2 == 1 {
                    current.push('"');
                } else {
                    quoted = !quoted;
                }
                slashes = 0;
                started = true;
            }
            ch if ch.is_whitespace() && !quoted => {
                current.push_str(&"\\".repeat(slashes));
                slashes = 0;
                if started {
                    args.push(OsString::from(std::mem::take(&mut current)));
                    started = false;
                }
            }
            ch => {
                current.push_str(&"\\".repeat(slashes));
                slashes = 0;
                current.push(ch);
                started = true;
            }
        }
    }
    current.push_str(&"\\".repeat(slashes));
    if started {
        args.push(OsString::from(current));
    }
    args
}

#[cfg(all(test, windows))]
mod split_restart_args_tests {
    #[test]
    fn restart_arguments_split_like_windows_command_lines() {
        let args = |text: &str| super::split_restart_args(text);
        assert_eq!(args("--"), ["--"]);
        assert_eq!(args("--no-runtime --"), ["--no-runtime", "--"]);
        assert_eq!(args(r#""C:\a b\x.dll" --"#), [r"C:\a b\x.dll", "--"]);
        assert_eq!(args(r#""C:\a b\\" --"#), [r"C:\a b\", "--"]);
        assert_eq!(args(r#""a\"b" --"#), [r#"a"b"#, "--"]);
        assert_eq!(args("\"\" --"), ["", "--"]);
        assert!(args("").is_empty());
    }
}

#[cfg(windows)]
pub fn wait_for_previous() {
    const SYNCHRONIZE: u32 = 0x00100000;
    let Some(pid) = std::env::var(PREVIOUS).ok().and_then(|pid| pid.parse().ok()) else {
        return;
    };
    // SAFETY: Windows only, where the environment may change while other threads read it.
    unsafe { std::env::remove_var(PREVIOUS) };
    // SAFETY: the handle is requested only for waiting and closed here.
    unsafe {
        let handle = OpenProcess(SYNCHRONIZE, 0, pid);
        if !handle.is_null() {
            WaitForSingleObject(handle, 30_000);
            CloseHandle(handle);
        }
    }
}

// LD_PRELOAD is inherited. An AppImage is started again from the image, since
// the running copy's mount or extracted folder goes away with this process.
#[cfg(target_os = "linux")]
pub fn request() {
    use std::os::unix::process::CommandExt;
    const SIGTERM: i32 = 15;
    if REQUESTED.swap(true, Ordering::Relaxed) {
        return;
    }
    let ld_preload = std::env::var_os("LD_PRELOAD");
    let mut command = std::process::Command::new("/bin/sh");
    command
        .env_remove("DYLD_INSERT_LIBRARIES")
        .env_remove("LD_PRELOAD")
        .env_remove("KITTYCORD_RELAUNCH_LD_PRELOAD")
        .args([
            "-c",
            "i=0; while [ \"$i\" -lt 150 ] && kill -0 \"$0\" 2>/dev/null; do sleep 0.1; i=$((i + 1)); done; v=\"$KITTYCORD_RELAUNCH_LD_PRELOAD\"; unset KITTYCORD_RELAUNCH_LD_PRELOAD; if [ -n \"$v\" ]; then LD_PRELOAD=\"$v\" exec \"$@\"; else exec \"$@\"; fi",
        ])
        .arg(std::process::id().to_string());
    if let Some(preload) = ld_preload {
        command.env("KITTYCORD_RELAUNCH_LD_PRELOAD", preload);
    }
    match (std::env::var_os("APPIMAGE"), std::env::current_exe()) {
        (Some(appimage), _) => command.arg(appimage).arg("--appimage-extract-and-run"),
        (None, Ok(exe)) => command.arg(exe),
        (None, Err(error)) => {
            log(&format!("relaunch: {error}"));
            REQUESTED.store(false, Ordering::Relaxed);
            return;
        }
    };
    match command.args(std::env::args_os().skip(1)).process_group(0).spawn() {
        // SAFETY: Phoenix quits normally on SIGTERM.
        Ok(_) => unsafe {
            kill(std::process::id() as i32, SIGTERM);
        },
        Err(error) => {
            log(&format!("relaunch: {error}"));
            REQUESTED.store(false, Ordering::Relaxed);
        }
    }
}

#[cfg(target_os = "macos")]
pub fn request() {
    use std::os::unix::process::CommandExt;
    const SIGTERM: i32 = 15;
    if REQUESTED.swap(true, Ordering::Relaxed) {
        return;
    }
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            log(&format!("relaunch: {error}"));
            REQUESTED.store(false, Ordering::Relaxed);
            return;
        }
    };
    let mut command = std::process::Command::new("/bin/sh");
    command
        .env_remove("DYLD_INSERT_LIBRARIES")
        .env_remove("LD_PRELOAD")
        .env_remove("KITTYCORD_RELAUNCH_DYLD")
        .args([
            "-c",
            "i=0; while [ \"$i\" -lt 150 ] && kill -0 \"$0\" 2>/dev/null; do sleep 0.1; i=$((i + 1)); done; v=\"$KITTYCORD_RELAUNCH_DYLD\"; unset KITTYCORD_RELAUNCH_DYLD; if [ -n \"$v\" ]; then DYLD_INSERT_LIBRARIES=\"$v\" exec \"$@\"; else exec \"$@\"; fi",
        ])
        .arg(std::process::id().to_string())
        .arg(exe)
        .args(std::env::args_os().skip(1))
        .env("DISCORD_DESKTOP_MALLOC_REEXEC", "1");
    if let Some(preload) = PRELOAD.get() {
        command.env("KITTYCORD_RELAUNCH_DYLD", preload);
    }
    match command.process_group(0).spawn() {
        // SAFETY: Phoenix quits normally on SIGTERM.
        Ok(_) => unsafe {
            kill(std::process::id() as i32, SIGTERM);
        },
        Err(error) => {
            log(&format!("relaunch: {error}"));
            REQUESTED.store(false, Ordering::Relaxed);
        }
    }
}
