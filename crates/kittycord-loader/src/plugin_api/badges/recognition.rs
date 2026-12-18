use core::ffi::c_void;
use core::sync::atomic::{AtomicU64, Ordering};
#[cfg(windows)]
use std::ffi::OsString;
#[cfg(windows)]
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

static USER: AtomicU64 = AtomicU64::new(0);

#[cfg(windows)]
#[link(name = "urlmon")]
unsafe extern "system" {
    fn URLDownloadToCacheFileW(
        caller: *mut c_void,
        url: *const u16,
        path: *mut u16,
        len: u32,
        reserved: u32,
        callback: *mut c_void,
    ) -> i32;
}

#[cfg(windows)]
pub fn download(url: &str) -> Option<Vec<u8>> {
    let url: Vec<u16> = url.encode_utf16().chain([0]).collect();
    let mut path = [0u16; 1024];
    // SAFETY: URLMon fills the caller-owned UTF-16 path with its cached download.
    let result = unsafe {
        URLDownloadToCacheFileW(
            std::ptr::null_mut(),
            url.as_ptr(),
            path.as_mut_ptr(),
            path.len() as u32,
            0,
            std::ptr::null_mut(),
        )
    };
    if result < 0 {
        return None;
    }
    let len = path.iter().position(|&value| value == 0)?;
    std::fs::read(OsString::from_wide(&path[..len])).ok()
}

#[cfg(not(windows))]
pub fn download(url: &str) -> Option<Vec<u8>> {
    crate::api::rest::download_https(url)
}

fn account_id(root: PathBuf) -> Option<u64> {
    let accounts = std::fs::read(root.join("accounts.json")).ok()?;
    let serde_json::Value::Array(list) = serde_json::from_slice::<serde_json::Value>(&accounts).ok()? else {
        return None;
    };
    if list.len() != 1 {
        return None;
    }
    let id = match &list[0]["id"] {
        serde_json::Value::String(text) => text.parse::<u64>().ok(),
        value => value.as_u64(),
    }?;
    Some(id).filter(|id| *id != 0)
}

pub fn start() {
    let Some(root) = crate::phoenix_home() else {
        return;
    };
    if let Some(id) = account_id(root) {
        USER.store(id, Ordering::Relaxed);
    }
}

fn fetch_donors(_fresh: bool) -> Vec<(u8, Vec<u8>)> {
    Vec::new()
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn refetch() {
    std::thread::spawn(|| {
        let (text, variant) = if fetch_donors(true).len() == 2 {
            ("Successfully refetched badges!", "success")
        } else {
            ("Failed to refetch badges.", "danger")
        };
        let _ = crate::plugins::natives::call("showToast", &serde_json::json!([text, variant]));
    });
}

pub fn user() -> Option<u64> {
    Some(USER.load(Ordering::Relaxed)).filter(|id| *id != 0)
}
