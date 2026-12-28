/*
 * Kittycord, a Discord client mod
 * Copyright (c) 2026 Vendicated and contributors
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Networking::WinHttp::*;

struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> Result<Self, String> {
        if raw.is_null() { Err(last_error()) } else { Ok(Self(raw)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn last_error() -> String {
    format!("WinHTTP {}", std::io::Error::last_os_error().raw_os_error().unwrap_or_default())
}

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Takes a chunk of the body and the total size, which is 0 when the server doesn't say.
type Sink<'a> = &'a mut dyn FnMut(&[u8], u64) -> Result<(), String>;

/// Fetches `https://{host}{path}` and hands the body over in chunks.
pub fn get(host: &str, path: &str, sink: Sink) -> Result<(), String> {
    unsafe {
        let session =
            Handle::new(WinHttpOpen(wide("Kittycord-Installer").as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0))?;
        let connection = Handle::new(WinHttpConnect(session.0, wide(host).as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            wide("GET").as_ptr(),
            wide(path).as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        if WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) == 0
            || WinHttpReceiveResponse(request.0, null_mut()) == 0
        {
            return Err(last_error());
        }

        let number = |header: u32| {
            let mut value = 0u32;
            let mut size = size_of::<u32>() as u32;
            let query = header | WINHTTP_QUERY_FLAG_NUMBER;
            let ok = WinHttpQueryHeaders(request.0, query, null(), (&raw mut value).cast(), &mut size, null_mut());
            (ok != 0).then_some(value)
        };
        let status = number(WINHTTP_QUERY_STATUS_CODE).ok_or_else(last_error)?;
        if status != 200 {
            return Err(format!("HTTP {status}"));
        }
        let total = u64::from(number(WINHTTP_QUERY_CONTENT_LENGTH).unwrap_or(0));

        let mut buffer = vec![0u8; 64 << 10];
        loop {
            let mut read = 0u32;
            if WinHttpReadData(request.0, buffer.as_mut_ptr().cast(), buffer.len() as u32, &mut read) == 0 {
                return Err(last_error());
            }
            if read == 0 {
                return Ok(());
            }
            sink(&buffer[..read as usize], total)?;
        }
    }
}
