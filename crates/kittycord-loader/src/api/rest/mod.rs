// RestAPI through Phoenix's own HTTP client, so Phoenix adds the token, super
// properties and rate limits. Offsets are from docs/re/rest.md.

use std::collections::BTreeMap;

use serde_json::Value;

use super::local_net::is_loopback_http_url;

pub(crate) mod response;

pub struct Response {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub text: String,
    pub bytes: Vec<u8>,
}

#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
type Done = Box<dyn FnOnce(Result<Response, String>) + Send>;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(crate) use native::install;
#[cfg(any(windows, target_os = "macos"))]
pub use native::{Layout, StaticBytesVtable, core, defaults, install, put_body, resolved, take_bytes};

// request is {"method", "path", "body"?, "headers"?}.
#[cfg(test)]
type MockRest = Box<dyn FnMut(&Value) -> Result<Response, String> + Send>;

#[cfg(test)]
static MOCK_REST: std::sync::Mutex<Option<MockRest>> = std::sync::Mutex::new(None);

#[cfg(test)]
pub fn set_test_mock(mock: Option<impl FnMut(&Value) -> Result<Response, String> + Send + 'static>) {
    *MOCK_REST.lock().unwrap_or_else(|e| e.into_inner()) = mock.map(|f| Box::new(f) as MockRest);
}

#[cfg(test)]
pub fn clear_test_mock() {
    *MOCK_REST.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn send(request: &str, done: impl FnOnce(Result<Response, String>) + Send + 'static) {
    let request: Value = serde_json::from_str(request).unwrap_or_default();
    let path = request["path"].as_str().unwrap_or_default();
    if !path.starts_with('/') || path.starts_with("//") {
        return done(Err("url must be an API path like /users/@me".to_owned()));
    }
    #[cfg(test)]
    {
        let mocked = MOCK_REST
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .map(|mock| mock(&request));
        if let Some(result) = mocked {
            return done(result);
        }
    }
    #[cfg(any(windows, target_os = "macos"))]
    native::send(&request, false, Box::new(done));
    #[cfg(not(any(windows, target_os = "macos")))]
    done(Err("RestAPI is not available on this platform yet".to_owned()));
}

#[cfg(all(
    not(test),
    any(windows, target_os = "macos", all(target_os = "linux", target_arch = "x86_64"))
))]
pub(crate) fn send_history(channel: u64, message: u64, done: impl FnOnce(Result<Response, String>) + Send + 'static) {
    let request = serde_json::json!({
        "method": "GET",
        "path": format!("/channels/{channel}/messages?around={message}&limit=50"),
    });
    native::send(&request, false, Box::new(done));
}

// Our own calls to other hosts, straight to Phoenix's HTTP transport. Only our headers go out.
pub fn external(request: &Value, done: impl FnOnce(Result<Response, String>) + Send + 'static) {
    let body = (!request["body"].is_null()).then(|| (request["body"].to_string().into_bytes(), "application/json"));
    fetch(request, body, Box::new(done));
}

pub fn external_raw(request: &Value, body: Vec<u8>, done: impl FnOnce(Result<Response, String>) + Send + 'static) {
    fetch(request, Some((body, "application/octet-stream")), Box::new(done));
}

const EXTERNAL_URL_REFUSED: &str = "url must be https:// or http:// to localhost, 127.0.0.1 or [::1]";

fn is_allowed_external_url(url: &str) -> bool {
    url.starts_with("https://") || is_loopback_http_url(url)
}

#[cfg_attr(not(any(windows, target_os = "macos")), allow(unused_variables))]
fn fetch(request: &Value, body: Option<(Vec<u8>, &'static str)>, done: Done) {
    if !is_allowed_external_url(request["path"].as_str().unwrap_or_default()) {
        return done(Err(EXTERNAL_URL_REFUSED.to_owned()));
    }
    #[cfg(test)]
    {
        let mocked = MOCK_REST
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .map(|mock| mock(request));
        if let Some(result) = mocked {
            return done(result);
        }
    }
    #[cfg(windows)]
    {
        let url = request["path"].as_str().unwrap_or_default();
        if body.is_none()
            && request["method"].as_str() == Some("GET")
            && request["headers"].as_object().is_none_or(|headers| headers.is_empty())
            && !url.contains(['\r', '\n', '\0', '"', '\\'])
            && (url.starts_with("https://api.tenor.com/v1/")
                || url.starts_with("https://api.giphy.com/v1/gifs/")
                || url.starts_with("https://klipy.com/search/")
                || url == "https://klipy.com/gifs")
        {
            let url = url.to_owned();
            native::external(
                request,
                body,
                Box::new(move |result| match result {
                    Ok(response) => done(Ok(response)),
                    Err(error)
                        if matches!(
                            error.as_str(),
                            "RestAPI is not available on this Discord build" | "Discord is not ready yet"
                        ) =>
                    {
                        public_gif_get(url, done)
                    }
                    Err(error) => done(Err(error)),
                }),
            );
        } else {
            native::external(request, body, done);
        }
    }
    #[cfg(target_os = "macos")]
    macos_http::external(request, body, done);
    #[cfg(not(any(windows, target_os = "macos")))]
    done(Err("RestAPI is not available on this platform yet".to_owned()));
}

#[cfg(windows)]
fn public_gif_get(url: String, done: Done) {
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const LIMIT: usize = 4 << 20;
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);
    if ACTIVE
        .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
            (count < 8).then_some(count + 1)
        })
        .is_err()
    {
        return done(Err("too many GIF provider requests".to_owned()));
    }

    std::thread::spawn(move || {
        let result = (|| {
            let curl = std::env::var_os("SystemRoot")
                .map(std::path::PathBuf::from)
                .ok_or("Windows system directory is unavailable")?
                .join("System32")
                .join("curl.exe");
            let limit = LIMIT.to_string();
            let mut process = Command::new(curl)
                .creation_flags(0x08000000)
                .args([
                    "-q",
                    "--silent",
                    "--user-agent",
                    "Kittycord",
                    "--proto",
                    "=https",
                    "--max-time",
                    "12",
                    "--max-filesize",
                    &limit,
                    "--write-out",
                    "%{http_code}",
                    "--config",
                    "-",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|error| format!("GIF provider HTTP client: {error}"))?;
            // Keep search terms out of the child process command line.
            if let Some(mut input) = process.stdin.take()
                && writeln!(input, "url = \"{url}\"").is_err()
            {
                let _ = process.kill();
            }
            let response = process
                .wait_with_output()
                .map_err(|error| format!("GIF provider HTTP client: {error}"))?;
            if !response.status.success() || !(3..=LIMIT + 3).contains(&response.stdout.len()) {
                return Err("GIF provider HTTP request failed".to_owned());
            }
            let split = response.stdout.len() - 3;
            let status = std::str::from_utf8(&response.stdout[split..])
                .ok()
                .and_then(|status| status.parse().ok())
                .ok_or("GIF provider HTTP status is missing")?;
            let mut bytes = response.stdout;
            bytes.truncate(split);
            Ok(Response {
                status,
                headers: BTreeMap::new(),
                text: String::from_utf8_lossy(&bytes).into_owned(),
                bytes,
            })
        })();
        ACTIVE.fetch_sub(1, Ordering::Release);
        done(result);
    });
}

pub fn download_https(url: &str) -> Option<Vec<u8>> {
    if !url.starts_with("https://") {
        return None;
    }
    download(url)
}

pub fn download(url: &str) -> Option<Vec<u8>> {
    if !is_allowed_external_url(url) {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        macos_http::download(url)
    }
    #[cfg(windows)]
    {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let req = serde_json::json!({ "method": "GET", "path": url });
        native::external(
            &req,
            None,
            Box::new(move |res| {
                let bytes = res.ok().filter(|r| (200..300).contains(&r.status)).map(|r| r.bytes);
                let _ = tx.try_send(bytes);
            }),
        );
        rx.recv_timeout(std::time::Duration::from_secs(15)).ok().flatten()
    }
    #[cfg(target_os = "linux")]
    {
        let out = std::process::Command::new("curl")
            .env_remove("DYLD_INSERT_LIBRARIES")
            .env_remove("LD_PRELOAD")
            .args(["-fsSL", "--max-time", "15", "--max-filesize", "10485760", "--", url])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        (out.status.success() && !out.stdout.is_empty()).then_some(out.stdout)
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        None
    }
}

#[cfg(target_os = "macos")]
mod macos_http {
    use std::collections::BTreeMap;
    use std::ffi::{CStr, CString, c_char, c_int, c_long, c_void};
    use std::sync::Once;

    use serde_json::Value;

    use super::{Done, Response};

    #[repr(C)]
    struct CurlSlist {
        _private: [u8; 0],
    }

    #[link(name = "curl")]
    unsafe extern "C" {
        fn curl_global_init(flags: c_long) -> c_int;
        fn curl_easy_init() -> *mut c_void;
        fn curl_easy_cleanup(curl: *mut c_void);
        fn curl_easy_setopt(curl: *mut c_void, option: c_int, ...) -> c_int;
        fn curl_easy_perform(curl: *mut c_void) -> c_int;
        fn curl_easy_getinfo(curl: *mut c_void, info: c_int, ...) -> c_int;
        fn curl_easy_strerror(code: c_int) -> *const c_char;
        fn curl_slist_append(list: *mut CurlSlist, string: *const c_char) -> *mut CurlSlist;
        fn curl_slist_free_all(list: *mut CurlSlist);
    }

    const CURL_GLOBAL_DEFAULT: c_long = 3;
    const CURLOPT_WRITEDATA: c_int = 10001;
    const CURLOPT_URL: c_int = 10002;
    const CURLOPT_POSTFIELDS: c_int = 10015;
    const CURLOPT_HTTPHEADER: c_int = 10023;
    const CURLOPT_HEADERDATA: c_int = 10029;
    const CURLOPT_CUSTOMREQUEST: c_int = 10036;
    const CURLOPT_WRITEFUNCTION: c_int = 20011;
    const CURLOPT_HEADERFUNCTION: c_int = 20079;
    const CURLOPT_TIMEOUT: c_int = 13;
    const CURLOPT_NOBODY: c_int = 44;
    const CURLOPT_FOLLOWLOCATION: c_int = 52;
    const CURLOPT_MAXREDIRS: c_int = 68;
    const CURLOPT_POSTFIELDSIZE_LARGE: c_int = 30120;
    const CURLOPT_NOSIGNAL: c_int = 99;
    const CURLOPT_PROTOCOLS: c_int = 181;
    const CURLOPT_REDIR_PROTOCOLS: c_int = 182;
    const CURLPROTO_HTTP: c_long = 1;
    const CURLPROTO_HTTPS: c_long = 2;
    const CURLINFO_EFFECTIVE_URL: c_int = 0x10_0001;
    const CURLINFO_RESPONSE_CODE: c_int = 0x20_0002;
    const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

    extern "C" fn write_body(ptr: *const u8, size: usize, nmemb: usize, userdata: *mut c_void) -> usize {
        let Some(len) = size.checked_mul(nmemb) else {
            return 0;
        };
        // SAFETY: userdata is a `&mut Vec<u8>` valid for the duration of `curl_easy_perform`.
        let out = unsafe { &mut *(userdata as *mut Vec<u8>) };
        if out.len().saturating_add(len) > MAX_RESPONSE_BYTES {
            return 0;
        }
        if len > 0 {
            // SAFETY: libcurl guarantees `ptr` is valid for `len` bytes.
            out.extend_from_slice(unsafe { std::slice::from_raw_parts(ptr, len) });
        }
        len
    }

    extern "C" fn write_header(ptr: *const u8, size: usize, nmemb: usize, userdata: *mut c_void) -> usize {
        let Some(len) = size.checked_mul(nmemb) else {
            return 0;
        };
        if len == 0 {
            return 0;
        }
        // SAFETY: userdata is a `&mut BTreeMap<String, String>` valid for `curl_easy_perform`.
        let headers = unsafe { &mut *(userdata as *mut BTreeMap<String, String>) };
        // SAFETY: libcurl guarantees `ptr` is valid for `len` bytes.
        let line = String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(ptr, len) });
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.starts_with("HTTP/") {
            headers.clear();
        } else if let Some((name, value)) = trimmed.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
        len
    }

    fn perform(
        method: &str,
        url: &str,
        req_headers: &[(String, String)],
        body: Option<(Vec<u8>, &'static str)>,
    ) -> Result<Response, String> {
        static INIT: Once = Once::new();
        INIT.call_once(|| {
            // SAFETY: called once before any easy handle is created.
            unsafe {
                curl_global_init(CURL_GLOBAL_DEFAULT);
            }
        });
        if !super::is_allowed_external_url(url) {
            return Err(super::EXTERNAL_URL_REFUSED.to_owned());
        }
        let url_c = CString::new(url).map_err(|_| "url contains NUL byte".to_owned())?;
        if method.bytes().any(|b| b == b'\r' || b == b'\n' || b == b'\0') {
            return Err("invalid request method".to_owned());
        }
        let method_c = CString::new(method).map_err(|_| "method contains NUL byte".to_owned())?;
        for (k, v) in req_headers {
            if k.is_empty()
                || k.bytes().any(|b| b == b'\r' || b == b'\n' || b == b'\0' || b == b':')
                || v.bytes().any(|b| b == b'\r' || b == b'\n' || b == b'\0')
            {
                return Err("invalid request header".to_owned());
            }
        }
        let is_head = method.eq_ignore_ascii_case("HEAD");
        let allowed_proto = if url.starts_with("https://") {
            CURLPROTO_HTTPS
        } else {
            CURLPROTO_HTTP
        };
        // SAFETY: libcurl easy handle lifecycle is confined to this function.
        unsafe {
            let curl = curl_easy_init();
            if curl.is_null() {
                return Err("curl_easy_init failed".to_owned());
            }
            let mut body_out = Vec::<u8>::new();
            let mut headers_out = BTreeMap::<String, String>::new();
            let mut slist: *mut CurlSlist = std::ptr::null_mut();

            let mut has_ct = false;
            for (k, v) in req_headers {
                if k.eq_ignore_ascii_case("content-type") {
                    has_ct = true;
                }
                if let Ok(line) = CString::new(format!("{k}: {v}")) {
                    slist = curl_slist_append(slist, line.as_ptr());
                }
            }
            if let Some((_, default_ct)) = &body
                && !has_ct
                && let Ok(line) = CString::new(format!("content-type: {default_ct}"))
            {
                slist = curl_slist_append(slist, line.as_ptr());
            }

            curl_easy_setopt(curl, CURLOPT_URL, url_c.as_ptr());
            curl_easy_setopt(curl, CURLOPT_PROTOCOLS, allowed_proto);
            curl_easy_setopt(curl, CURLOPT_REDIR_PROTOCOLS, CURLPROTO_HTTPS);
            curl_easy_setopt(curl, CURLOPT_MAXREDIRS, 5 as c_long);
            if is_head {
                curl_easy_setopt(curl, CURLOPT_NOBODY, 1 as c_long);
            } else {
                curl_easy_setopt(curl, CURLOPT_CUSTOMREQUEST, method_c.as_ptr());
            }
            curl_easy_setopt(curl, CURLOPT_FOLLOWLOCATION, 1 as c_long);
            curl_easy_setopt(curl, CURLOPT_NOSIGNAL, 1 as c_long);
            curl_easy_setopt(curl, CURLOPT_TIMEOUT, 30 as c_long);
            curl_easy_setopt(curl, CURLOPT_WRITEFUNCTION, write_body as *const c_void);
            curl_easy_setopt(
                curl,
                CURLOPT_WRITEDATA,
                (&mut body_out as *mut Vec<u8>).cast::<c_void>(),
            );
            curl_easy_setopt(curl, CURLOPT_HEADERFUNCTION, write_header as *const c_void);
            curl_easy_setopt(
                curl,
                CURLOPT_HEADERDATA,
                (&mut headers_out as *mut BTreeMap<String, String>).cast::<c_void>(),
            );
            if !slist.is_null() {
                curl_easy_setopt(curl, CURLOPT_HTTPHEADER, slist);
            }
            let body_buf = (!is_head).then(|| body.map(|(bytes, _)| bytes)).flatten();
            if let Some(bytes) = &body_buf {
                curl_easy_setopt(curl, CURLOPT_POSTFIELDS, bytes.as_ptr());
                curl_easy_setopt(curl, CURLOPT_POSTFIELDSIZE_LARGE, bytes.len() as i64);
            }

            let code = curl_easy_perform(curl);
            let mut status: c_long = 0;
            let mut eff_url: Option<String> = None;
            if code == 0 {
                curl_easy_getinfo(curl, CURLINFO_RESPONSE_CODE, &mut status as *mut c_long);
                let mut eff_ptr: *const c_char = std::ptr::null();
                if curl_easy_getinfo(curl, CURLINFO_EFFECTIVE_URL, &mut eff_ptr as *mut *const c_char) == 0
                    && !eff_ptr.is_null()
                {
                    let s = CStr::from_ptr(eff_ptr).to_string_lossy().into_owned();
                    if !s.is_empty() {
                        eff_url = Some(s);
                    }
                }
            }
            if !slist.is_null() {
                curl_slist_free_all(slist);
            }
            curl_easy_cleanup(curl);

            if code != 0 {
                let err = CStr::from_ptr(curl_easy_strerror(code)).to_string_lossy().into_owned();
                return Err(err);
            }
            if let Some(final_url) = eff_url {
                headers_out.insert("x-equicord-effective-url".to_owned(), final_url);
            }
            let text = String::from_utf8_lossy(&body_out).into_owned();
            Ok(Response {
                status: status as u16,
                headers: headers_out,
                text,
                bytes: body_out,
            })
        }
    }

    pub fn external(request: &Value, body: Option<(Vec<u8>, &'static str)>, done: Done) {
        #[cfg(test)]
        {
            let _ = (request, body);
            done(Err("fetch is disabled in offline unit tests".to_owned()))
        }
        #[cfg(not(test))]
        {
            let method = request["method"].as_str().unwrap_or("GET").to_ascii_uppercase();
            let url = request["path"].as_str().unwrap_or_default().to_owned();
            let mut headers = Vec::new();
            if let Some(map) = request["headers"].as_object() {
                for (k, v) in map {
                    if let Some(v) = v.as_str() {
                        headers.push((k.clone(), v.to_owned()));
                    }
                }
            }
            std::thread::spawn(move || {
                done(perform(&method, &url, &headers, body));
            });
        }
    }

    pub fn download(url: &str) -> Option<Vec<u8>> {
        let resp = perform("GET", url, &[], None).ok()?;
        (200..300).contains(&resp.status).then_some(resp.bytes)
    }
}

#[cfg(any(windows, target_os = "macos", all(target_os = "linux", target_arch = "x86_64")))]
#[cfg_attr(all(test, target_os = "linux"), allow(dead_code))]
mod native {
    use std::collections::BTreeMap;
    use std::ffi::c_void;
    use std::ops::ControlFlow;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, OnceLock};

    use iced_x86::{
        Code, Decoder, DecoderOptions, FlowControl, Instruction, InstructionInfoFactory, Mnemonic, OpAccess, OpKind,
        Register,
    };
    use serde_json::Value;

    use super::{Done, Response};
    use crate::log;
    use crate::utils::arguments;
    use crate::utils::arm64::{self, Addressing, Ins};
    use crate::utils::flow;
    use crate::utils::hook::Hook;
    use crate::utils::image::{Arm64Rule, Arm64Thunks, Callees, Image, Slots, Survivors, choose};
    use crate::utils::ops::{self, Cond, Mem, Op, Operand, Reg, Target};

    const OPTIONS_LIMIT: usize = 0x1000;
    const SPAWN_ARGUMENTS: usize = 6;
    const BYTES_SIZE: usize = 0x20;
    const HEADER_SIZE: usize = std::mem::size_of::<[usize; 6]>();
    const STRING_SIZE: usize = 0x18;
    const VEC_SIZE: usize = 0x18;
    pub type Options = Vec<u64>;

    #[derive(Debug, PartialEq)]
    pub struct Layout {
        pub size: usize,
        defaults: Options,
        pub parts_content_type: Option<usize>,
        pub content_type: usize,
        pub(crate) body: usize,
        pub(crate) headers: usize,
        pub(crate) flags: usize,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(crate) struct Shape {
        pub(crate) size: usize,
        pub(crate) parts_content_type: Option<usize>,
        pub(crate) content_type: Option<usize>,
        pub(crate) flags: Option<usize>,
        pub(crate) headers: Option<usize>,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum Field {
        ContentType,
        PartsContentType,
        Body,
        Headers,
        Flags,
    }

    impl Field {
        fn width(self) -> usize {
            match self {
                Field::ContentType | Field::PartsContentType => STRING_SIZE,
                Field::Body => BYTES_SIZE,
                Field::Headers => VEC_SIZE,
                Field::Flags => 1,
            }
        }

        fn alignment(self) -> usize {
            match self {
                Field::ContentType | Field::PartsContentType | Field::Body | Field::Headers => 8,
                Field::Flags => 1,
            }
        }

        fn empty_in(self, defaults: &Defaults, at: usize) -> bool {
            match self {
                Field::ContentType | Field::PartsContentType | Field::Headers => {
                    defaults.holds(at, &u64::MAX.to_le_bytes())
                }
                Field::Flags => defaults.holds(at, &[0]),
                Field::Body => defaults.zero(at, BYTES_SIZE),
            }
        }
    }

    impl std::fmt::Display for Field {
        fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str(match self {
                Field::ContentType => "content type",
                Field::PartsContentType => "body parts content type",
                Field::Body => "body",
                Field::Headers => "header list",
                Field::Flags => "request flags",
            })
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum LayoutError {
        ContentTypeUnread,
        FlagsUnread,
        HeadersUnread,
        Defaults(DefaultsError),
        OutOfBounds { field: Field, offset: usize, size: usize },
        Overlap { first: Field, second: Field },
        NotEmpty { field: Field, offset: usize },
        BodyUnplaced { parts: usize, expected: usize },
        Misaligned { field: Field, offset: usize },
    }

    impl Layout {
        pub(crate) fn new(shape: Shape, defaults: Defaults) -> Result<Layout, LayoutError> {
            let content_type = shape.content_type.ok_or(LayoutError::ContentTypeUnread)?;
            let flags = shape.flags.ok_or(LayoutError::FlagsUnread)?;
            let headers = shape.headers.ok_or(LayoutError::HeadersUnread)?;
            let body = content_type.saturating_add(STRING_SIZE);
            let expected = body.saturating_add(BYTES_SIZE);
            if let Some(parts) = shape.parts_content_type.filter(|&parts| parts != expected) {
                return Err(LayoutError::BodyUnplaced { parts, expected });
            }
            let fields: Vec<(Field, usize)> = [
                (Field::ContentType, content_type),
                (Field::Body, body),
                (Field::Headers, headers),
                (Field::Flags, flags),
            ]
            .into_iter()
            .chain(shape.parts_content_type.map(|at| (Field::PartsContentType, at)))
            .collect();
            for &(field, offset) in &fields {
                if offset.checked_add(field.width()).is_none_or(|end| end > shape.size) {
                    return Err(LayoutError::OutOfBounds {
                        field,
                        offset,
                        size: shape.size,
                    });
                }
            }
            if let Some(&(field, offset)) = fields.iter().find(|&&(field, offset)| offset % field.alignment() != 0) {
                return Err(LayoutError::Misaligned { field, offset });
            }
            for (at, &(first, one)) in fields.iter().enumerate() {
                for &(second, other) in &fields[at + 1..] {
                    if one < other + second.width() && other < one + first.width() {
                        return Err(LayoutError::Overlap { first, second });
                    }
                }
            }
            if let Some(&(field, offset)) = fields
                .iter()
                .find(|&&(field, offset)| !field.empty_in(&defaults, offset))
            {
                return Err(LayoutError::NotEmpty { field, offset });
            }
            let mut words = vec![0u64; shape.size.div_ceil(8)];
            for (at, byte) in defaults.written() {
                if let Some(word) = words.get_mut(at / 8) {
                    *word |= u64::from(byte) << (at % 8 * 8);
                }
            }
            Ok(Layout {
                size: shape.size,
                defaults: words,
                parts_content_type: shape.parts_content_type,
                content_type,
                body,
                headers,
                flags,
            })
        }
    }

    impl std::fmt::Display for LayoutError {
        fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            match self {
                LayoutError::ContentTypeUnread => write!(f, "the body builder's content type check was not found"),
                LayoutError::FlagsUnread => write!(f, "the request builder's token flag check was not found"),
                LayoutError::HeadersUnread => write!(f, "the request builder's header list check was not found"),
                LayoutError::Defaults(err) => write!(f, "{err}"),
                LayoutError::OutOfBounds { field, offset, size } => {
                    write!(
                        f,
                        "the {field} at {offset:#x} runs past the {size:#x} byte request options"
                    )
                }
                LayoutError::Overlap { first, second } => {
                    write!(f, "the {first} and the {second} overlap in the request options")
                }
                LayoutError::Misaligned { field, offset } => {
                    write!(f, "the {field} at {offset:#x} is not on an 8 byte boundary")
                }
                LayoutError::BodyUnplaced { parts, expected } => {
                    write!(
                        f,
                        "the body is placed between the two content types, but the body parts content type is at {parts:#x}, not {expected:#x}"
                    )
                }
                LayoutError::NotEmpty { field, offset } => {
                    write!(
                        f,
                        "Phoenix's request defaults do not hold the {field} at {offset:#x} empty"
                    )
                }
            }
        }
    }

    #[derive(Debug, PartialEq)]
    pub(crate) struct Defaults {
        pub(crate) stores: std::ops::Range<usize>,
        bytes: Vec<u8>,
        written: Vec<bool>,
    }

    impl Defaults {
        pub(crate) fn written(&self) -> impl Iterator<Item = (usize, u8)> + '_ {
            self.bytes
                .iter()
                .zip(&self.written)
                .enumerate()
                .filter(|&(_, (_, &written))| written)
                .map(|(at, (&byte, _))| (at, byte))
        }

        fn holds(&self, at: usize, expected: &[u8]) -> bool {
            let range = at..at.saturating_add(expected.len());
            self.written
                .get(range.clone())
                .is_some_and(|written| written.iter().all(|&written| written))
                && self.bytes.get(range) == Some(expected)
        }

        fn zero(&self, at: usize, len: usize) -> bool {
            self.bytes
                .get(at..at.saturating_add(len))
                .is_some_and(|bytes| bytes.iter().all(|&byte| byte == 0))
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum DefaultsError {
        TooLarge(usize),
        NotFound,
        NotUnique(usize),
        UnknownStore { at: usize },
        UnknownValue { at: usize },
        PastEnd { at: usize, offset: usize, size: usize },
        TwoBases { at: usize },
        Derived { at: usize },
        NotHandedOn { at: usize },
    }

    impl std::fmt::Display for DefaultsError {
        fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            match self {
                DefaultsError::TooLarge(size) => write!(
                    f,
                    "request defaults: the options are {size:#x} bytes, more than the {OPTIONS_LIMIT:#x} they are read for"
                ),
                DefaultsError::NotFound => write!(
                    f,
                    "request defaults: no run of stores into the options was found in the saved messages send"
                ),
                DefaultsError::NotUnique(count) => {
                    write!(f, "request defaults: the run of stores is not unique ({count} matches)")
                }
                DefaultsError::UnknownStore { at } => write!(f, "request defaults: unknown store at {at:#x}"),
                DefaultsError::UnknownValue { at } => {
                    write!(f, "request defaults: the value stored at {at:#x} is not known")
                }
                DefaultsError::PastEnd { at, offset, size } => write!(
                    f,
                    "request defaults: the store at {at:#x} writes at {offset:#x}, past the {size:#x} byte options"
                ),
                DefaultsError::Derived { at } => write!(
                    f,
                    "request defaults: the instruction at {at:#x} makes a pointer from the options that is not followed"
                ),
                DefaultsError::NotHandedOn { at } => write!(
                    f,
                    "request defaults: the run of stores ends at {at:#x} without a call that takes the options"
                ),
                DefaultsError::TwoBases { at } => write!(
                    f,
                    "request defaults: the store at {at:#x} reaches the options through a second register"
                ),
            }
        }
    }

    const PENDING: u64 = -2i64 as u64;
    const OK: u64 = -1i64 as u64;

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct StaticBytesVtable(usize);

    #[cfg(test)]
    impl StaticBytesVtable {
        pub(super) const fn address(self) -> usize {
            self.0
        }
    }

    impl StaticBytesVtable {
        fn body_vtable(self) -> &'static BodyVtable {
            BODY_VTABLE.get_or_init(|| {
                let phoenix = self.0 as *const usize;
                // SAFETY: the address was resolved as Phoenix's static Bytes vtable, five code pointers in read-only data.
                body_vtable(unsafe { [*phoenix.add(1), *phoenix.add(2), *phoenix.add(3)] })
            })
        }
    }

    // bytes 1.12 order: clone, into_vec, into_mut, is_unique, drop. Phoenix reads the first five words.
    // The static into_vec and into_mut copy the bytes and ignore the data word, so ours call them and
    // then release the reference the consumed Bytes held. is_unique is the static one, always false.
    #[repr(C)]
    struct BodyVtable {
        clone: usize,
        into_vec: usize,
        into_mut: usize,
        is_unique: usize,
        drop: usize,
        static_into_vec: usize,
        static_into_mut: usize,
    }

    static BODY_VTABLE: OnceLock<BodyVtable> = OnceLock::new();

    fn body_vtable([static_into_vec, static_into_mut, is_unique]: [usize; 3]) -> BodyVtable {
        BodyVtable {
            clone: clone_body as *const () as usize,
            into_vec: into_vec_body as *const () as usize,
            into_mut: into_mut_body as *const () as usize,
            is_unique,
            drop: drop_body as *const () as usize,
            static_into_vec,
            static_into_mut,
        }
    }

    #[repr(C)]
    struct HostVec([usize; 3]);

    #[repr(C)]
    struct HostBytesMut([usize; 4]);

    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(crate) struct RawBytes {
        pub(crate) vtable: usize,
        pub(crate) ptr: usize,
        pub(crate) len: usize,
        pub(crate) data: usize,
    }

    impl RawBytes {
        fn words(self) -> [u64; 4] {
            [self.vtable, self.ptr, self.len, self.data].map(|word| word as u64)
        }
    }

    struct Body {
        vtable: &'static BodyVtable,
        bytes: Vec<u8>,
    }

    struct SharedBody(Arc<Body>);

    impl SharedBody {
        fn new(bytes: Vec<u8>, vtable: &'static BodyVtable) -> SharedBody {
            SharedBody(Arc::new(Body { vtable, bytes }))
        }

        fn lent(&self) -> RawBytes {
            RawBytes {
                vtable: self.0.vtable as *const BodyVtable as usize,
                ptr: self.0.bytes.as_ptr() as usize,
                len: self.0.bytes.len(),
                data: Arc::as_ptr(&self.0) as usize,
            }
        }

        #[cfg(any(windows, test))]
        fn into_bytes(self) -> RawBytes {
            let lent = self.lent();
            RawBytes {
                data: Arc::into_raw(self.0) as usize,
                ..lent
            }
        }
    }

    pub(crate) struct Native {
        pub(crate) send_bytes: usize,
        #[cfg_attr(target_os = "linux", allow(dead_code))]
        send_vtable: Option<usize>,
        pub(crate) join_drop: usize,
        pub(crate) box_drop: usize,
        pub(crate) error_drop: usize,
        pub(crate) body: usize,
        pub(crate) static_bytes: StaticBytesVtable,
        pub(crate) layout: Result<Layout, LayoutError>,
        pub(crate) token: TokenField,
        pub(crate) spawn_args: SpawnArgs,
        pub(crate) reply: ReplyField,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(crate) struct ReplyField {
        pub(crate) bytes: usize,
        pub(crate) status: usize,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(crate) enum SpawnArgs {
        LocationFifth,
        ZeroThenLocation,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(crate) struct TokenField {
        pub(crate) client: usize,
        pub(crate) no_token: usize,
    }

    impl Native {
        pub(crate) fn layout(&self) -> Result<&Layout, LayoutError> {
            self.layout.as_ref().map_err(Clone::clone)
        }
    }

    static NATIVE: OnceLock<Result<Native, String>> = OnceLock::new();
    static IMAGE: OnceLock<(usize, usize)> = OnceLock::new();
    static SPAWN_TRAMP: AtomicUsize = AtomicUsize::new(0);
    // Pointer to the shared client state Arc, kept alive by one strong count.
    static CORE: AtomicUsize = AtomicUsize::new(0);
    static REFUSAL_LOGGED: OnceLock<()> = OnceLock::new();
    static FIRST_ANSWER: OnceLock<()> = OnceLock::new();

    #[cfg(any(windows, target_os = "macos"))]
    pub fn core() -> usize {
        CORE.load(Ordering::Acquire)
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub fn resolved(image: &Image) -> Result<&'static Native, String> {
        NATIVE.get_or_init(|| resolve(image)).as_ref().map_err(Clone::clone)
    }

    #[repr(C)]
    struct Location {
        file: *const u8,
        len: usize,
        line: u32,
        col: u32,
    }

    // SAFETY: points at a static string.
    unsafe impl Sync for Location {}

    static LOCATION: Location = Location {
        file: "equicord".as_ptr(),
        len: 8,
        line: 1,
        col: 1,
    };

    // Box<dyn Future<Output = ()> + Send>. Size 0 so Phoenix never frees our memory.
    #[repr(C)]
    struct FutureVtable<T = Request> {
        drop: unsafe extern "C-unwind" fn(*mut T),
        size: usize,
        align: usize,
        poll: unsafe extern "C-unwind" fn(*mut T, *mut c_void) -> u8,
    }

    static FUTURE_VTABLE: FutureVtable = FutureVtable {
        drop: drop_request,
        size: 0,
        align: 8,
        poll: poll_request,
    };

    #[cfg(windows)]
    static FETCH_VTABLE: FutureVtable<Fetch> = FutureVtable {
        drop: drop_fetch,
        size: 0,
        align: 8,
        poll: poll_fetch,
    };

    // HttpRequest, 0x140 bytes: HeaderMap +0, body kind +0x60 with Bytes +0x68, URL String +0x98, Method +0xd0.
    #[cfg(windows)]
    const HTTP_REQUEST: usize = 0x140 / 8;

    #[cfg(windows)]
    pub(crate) struct External {
        pub(crate) execute: usize,
        pub(crate) header_map: usize,
        pub(crate) insert: usize,
        pub(crate) transport_error: usize,
        pub(crate) response_drop: usize,
        pub(crate) header_iter: usize,
        pub(crate) header_next: usize,
        pub(crate) header_name: usize,
    }

    #[cfg(windows)]
    static EXTERNAL: OnceLock<Result<External, String>> = OnceLock::new();

    #[cfg(windows)]
    struct Fetch {
        client: usize,
        method: u64,
        url: String,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
        future: Option<[usize; 2]>,
        done: Option<Done>,
    }

    #[cfg(all(target_arch = "x86_64", not(target_os = "linux")))]
    unsafe extern "C" {
        fn eq_call_fat(a: usize, b: usize, c: usize, d: usize, e: usize, f: usize, target: usize, out: *mut [usize; 2]);
    }

    // Calls a six argument function that returns a fat pointer in rax:rdx.
    #[cfg(all(target_arch = "x86_64", not(target_os = "linux")))]
    core::arch::global_asm!(
        ".globl eq_call_fat",
        ".p2align 4",
        "eq_call_fat:",
        "    push rbx",
        "    sub rsp, 0x30",
        "    mov rax, [rsp + 0x60]",
        "    mov [rsp + 0x20], rax",
        "    mov rax, [rsp + 0x68]",
        "    mov [rsp + 0x28], rax",
        "    mov rbx, [rsp + 0x78]",
        "    call qword ptr [rsp + 0x70]",
        "    mov [rbx], rax",
        "    mov [rbx + 8], rdx",
        "    add rsp, 0x30",
        "    pop rbx",
        "    ret",
    );

    #[cfg(target_arch = "aarch64")]
    #[allow(clippy::too_many_arguments)]
    unsafe fn eq_call_fat(
        a: usize,
        b: usize,
        c: usize,
        d: usize,
        e: usize,
        f: usize,
        target: usize,
        out: *mut [usize; 2],
    ) {
        let pair = arm64::call_sret(target, std::ptr::null_mut(), [a, b, c, d, e, f, 0, 0]);
        *out = [pair.0, pair.1];
    }

    struct Request {
        method: [u64; 3],
        route: String,
        options: Options,
        layout: &'static Layout,
        _content_type: &'static str,
        _headers: Vec<[usize; 6]>,
        _header_text: Vec<String>,
        _body: Option<SharedBody>,
        future: Option<[usize; 2]>,
        done: Option<Done>,
    }

    fn function(image: &Image, name: &str, sites: Vec<usize>) -> Result<usize, String> {
        let mut found: Vec<_> = sites
            .into_iter()
            .filter_map(|site| image.function_start(site))
            .collect();
        found.sort_unstable();
        found.dedup();
        match found.as_slice() {
            [found] => Ok(*found),
            found => Err(format!("{name} not unique ({} matches)", found.len())),
        }
    }

    pub(super) const CALLEES: Callees = Callees {
        arm64: Arm64Rule {
            thunks: Arm64Thunks::LookedThrough,
            ..Callees::DIRECT.arm64
        },
        ..Callees::OUTSIDE_DIRECT
    };

    pub(super) fn decoded(image: &Image, start: usize, end: usize) -> Vec<Instruction> {
        let code = image.read(start, end - start).unwrap_or_default();
        Decoder::with_ip(64, code, start as u64, DecoderOptions::NONE)
            .into_iter()
            .collect()
    }

    fn decoded_arm64(image: &Image, start: usize, end: usize) -> Vec<(usize, u32, Ins)> {
        let code = image.read(start, end.saturating_sub(start)).unwrap_or_default();
        code.as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .map(|(i, chunk)| {
                let at = start + i * 4;
                let word = u32::from_le_bytes(*chunk);
                (at, word, arm64::decode(word, at))
            })
            .collect()
    }

    // ASM: the reply poll stores the status with a 16 bit store into its answer, right after the body's Bytes.
    pub(crate) fn reply_field(image: &Image, poll: usize) -> Result<ReplyField, String> {
        let (start, end) = image
            .function_bounds(poll)
            .filter(|&(start, _)| start == poll)
            .ok_or_else(|| format!("reply poll {poll:#x} is not a function start"))?;
        let mut stores = Vec::new();
        flow::walk_outlined(image, flow::Returns::ThroughOutput, start, end, |insn, state| {
            if let Op::Store {
                src: Operand::Reg(_),
                mem:
                    mem @ ops::Mem {
                        mode: ops::Addressing::Offset,
                        ..
                    },
                size: 2,
                ..
            } = insn.op
                && let flow::Value::Offset {
                    from: flow::Holder::Output,
                    offset,
                } = state.address(mem, 0)
            {
                stores.push(offset as usize);
            }
            ControlFlow::<()>::Continue(())
        });
        stores.sort_unstable();
        stores.dedup();
        let [status] = stores[..] else {
            return Err(format!("reply status store not unique ({} matches)", stores.len()));
        };
        let bytes = status
            .checked_sub(BYTES_SIZE)
            .filter(|&bytes| bytes >= 8 && bytes.is_multiple_of(8))
            .ok_or_else(|| format!("reply status at {status:#x} leaves no room for Bytes"))?;
        Ok(ReplyField { bytes, status })
    }

    // ASM: has_token opens with the lock, then `cmp byte ptr [inner+no_token], 0xff` and `setne`. With the lock
    // inlined it loads that byte into a register and compares the register.
    fn no_token_check(image: &Image, target: usize) -> Option<usize> {
        let (start, end) = image.function_bounds(target).filter(|&(start, _)| start == target)?;
        let code = ops::code(image, start, end.min(start + 0x80));
        flow::walk(image, start, end.min(start + 0x80), |insn, state| {
            let Op::Compare {
                lhs,
                rhs: Operand::Imm(0xff),
            } = insn.op
            else {
                return ControlFlow::Continue(());
            };
            let sets = code.iter().find(|set| set.at == insn.next()).is_some_and(|set| {
                matches!(
                    set.op,
                    Op::Select {
                        yes: Operand::Imm(1),
                        no: Operand::Imm(0),
                        ..
                    }
                ) && set.condition == Some(ops::Condition::Flags(ops::Cond::NotEqual))
            });
            if !sets {
                return ControlFlow::Continue(());
            }
            let field = match lhs {
                Operand::Mem(mem) => state.load(mem, 0, 1),
                lhs => state.operand(lhs),
            };
            match field {
                flow::Value::Loaded { offset, size: 1, .. } if offset >= 0 => ControlFlow::Break(offset as usize),
                _ => ControlFlow::Continue(()),
            }
        })
    }

    // ASM: the fingerprint op asks has_token before it spawns: `lea reg, [core+client]`, `mov rcx, reg`, call.
    pub(super) fn token_field(image: &Image) -> Result<TokenField, String> {
        let abi = arguments::abi(image).map_err(|refusal| refusal.describe("client token field"))?;
        let first = flow::argument_registers(abi)[0];
        let mut found = Vec::new();
        for site in image
            .locations_at_column(b"ops/fingerprint.rs", 14)
            .into_iter()
            .flat_map(|at| image.lea_refs(at))
        {
            let Some((start, end)) = image.function_bounds(site) else {
                continue;
            };
            let code = ops::code(image, start, end);
            for (at, insn) in code.iter().enumerate() {
                let callee = match insn.op {
                    Op::Call(Target::Direct(target)) => Some(target),
                    Op::Call(Target::Slot(slot)) => image.slot(slot, Slots::InImage),
                    _ => continue,
                };
                let Some(no_token) = callee.and_then(|target| no_token_check(image, target)) else {
                    continue;
                };
                let window = &code[at.saturating_sub(6)..at];
                let argument = window
                    .iter()
                    .rev()
                    .find_map(|insn| match insn.op {
                        Op::Move { dst, src } if dst == first => Some(src),
                        _ => None,
                    })
                    .unwrap_or(first);
                let client = window.iter().rev().find_map(|insn| match insn.op {
                    Op::Add { dst, src, imm } if dst == argument && src != Reg::SP && imm > 0 => Some(imm as usize),
                    _ => None,
                });
                if let Some(client) = client {
                    found.push(TokenField { client, no_token });
                }
            }
        }
        found.sort_unstable_by_key(|field| (field.client, field.no_token));
        found.dedup();
        match found[..] {
            [field] => Ok(field),
            _ => Err(format!("client token field not unique ({} matches)", found.len())),
        }
    }

    pub fn hookable_spawn(image: &Image) -> Result<usize, String> {
        let [spawn, _] = spawn(image)?;
        match arguments::forwards(image, spawn, SPAWN_ARGUMENTS) {
            Ok(_) | Err(arguments::Refusal::Fewer { .. }) => Ok(spawn),
            Err(refusal) => Err(refusal.describe("spawn")),
        }
    }

    // ops/typing.rs column 14 passes its Location to spawn, then drops the JoinHandle.
    pub(super) fn spawn(image: &Image) -> Result<[usize; 2], String> {
        let sites = image.column_refs(b"ops/typing.rs", 14);
        let [site] = sites[..] else {
            return Err(format!("spawn caller not unique ({} matches)", sites.len()));
        };
        let (start, end) = image.function_bounds(site).ok_or("spawn caller has no unwind info")?;
        let calls = image.calls_in(site, end).into_iter().map(|(_, target)| target);
        match calls
            .filter(|target| !(start..end).contains(target))
            .collect::<Vec<_>>()[..]
        {
            [spawn, join_drop, ..] => Ok([spawn, join_drop]),
            _ => Err("spawn call not found".to_owned()),
        }
    }

    // ASM: the Location formed at the site is spawn's argument 4, or argument 5 with a 0 in argument 4.
    pub(super) fn spawn_args(image: &Image) -> Result<SpawnArgs, String> {
        let sites = image.column_refs(b"ops/typing.rs", 14);
        let [site] = sites[..] else {
            return Err(format!("spawn caller not unique ({} matches)", sites.len()));
        };
        let (_, end) = image.function_bounds(site).ok_or("spawn caller has no unwind info")?;
        let end = end.min(site + 0x40);
        let &(_, location) = flow::addresses(image, site, end)
            .first()
            .ok_or("spawn Location argument not found")?;
        let (fifth, sixth) = flow::walk(image, site, end, |insn, state| match insn.op {
            Op::Call(_) => ControlFlow::Break((state.argument(4), state.argument(5))),
            _ => ControlFlow::Continue(()),
        })
        .ok_or("spawn call not found")?;
        let location = flow::Value::Address(location);
        match (fifth, sixth) {
            (fifth, _) if fifth == location => Ok(SpawnArgs::LocationFifth),
            (flow::Value::Constant(0), sixth) if sixth == location => Ok(SpawnArgs::ZeroThenLocation),
            _ => Err("spawn Location argument not found".to_owned()),
        }
    }

    // ASM: the body builder tests each content type in turn with `cmp qword ptr [options+offset], -1`,
    // options in r8 or in a register copied from it.
    fn content_type_offsets(image: &Image, body: usize) -> Vec<usize> {
        let Some((start, end)) = image.function_bounds(body).filter(|&(start, _)| start == body) else {
            return Vec::new();
        };
        [1, 2]
            .into_iter()
            .map(|options| {
                let mut found = Vec::new();
                flow::walk_with_output(image, start, end.min(start + 0x100), |insn, state| {
                    if let ops::Flags::Compared(ops::Compared {
                        lhs,
                        rhs: Operand::Imm(-1),
                        and: false,
                        size: 8,
                    }) = insn.flags
                        && let Op::Compare { .. } = insn.op
                        && let flow::Value::Loaded {
                            from: flow::Holder::Argument(n),
                            offset,
                            size: 8,
                        } = match lhs {
                            Operand::Mem(mem) => state.load(mem, 0, 8),
                            lhs => state.operand(lhs),
                        }
                        && n == options
                        && offset >= 0
                    {
                        found.push(offset as usize);
                    }
                    ControlFlow::<()>::Continue(())
                });
                found
            })
            .find(|found| !found.is_empty())
            .unwrap_or_default()
    }

    fn content_types(image: &Image, body: usize) -> (Option<usize>, Option<usize>) {
        match content_type_offsets(image, body)[..] {
            [content_type] => (None, Some(content_type)),
            [parts, content_type] => (Some(parts), Some(content_type)),
            _ => (None, None),
        }
    }

    fn request_builder(image: &Image, body: usize) -> Option<usize> {
        let caller_functions = |target: usize| -> Vec<usize> {
            image
                .callers(target)
                .into_iter()
                .filter_map(|site| image.function_start(site))
                .collect()
        };
        let mfa: Vec<usize> = image
            .find(b"x-discord-mfa-authorization")
            .into_iter()
            .flat_map(|at| image.lea_refs(at))
            .filter_map(|site| image.function_start(site))
            .collect();
        let body_callers = caller_functions(body);
        let mut builders: Vec<usize> = mfa
            .iter()
            .copied()
            .chain(mfa.iter().flat_map(|&header| caller_functions(header)))
            .filter(|&candidate| {
                caller_functions(candidate)
                    .iter()
                    .any(|caller| body_callers.contains(caller))
            })
            .collect();
        builders.sort_unstable();
        builders.dedup();
        let [builder] = builders[..] else {
            return None;
        };
        Some(builder)
    }

    // ASM: the request builder tests a flag byte of the options, its argument after the return pointer, with
    // `cmp byte ptr [options+flags], 0` and a branch, or `ldrb` and `tbz` of bit 0.
    fn flags_offset(image: &Image, builder: usize) -> Option<usize> {
        let (start, end) = image.function_bounds(builder)?;
        flow::walk_with_output(image, start, end.min(start + 0x100), |insn, state| {
            match state.test(insn) {
                Some(flow::Test {
                    lhs:
                        flow::Value::Loaded {
                            from: flow::Holder::Argument(1),
                            offset,
                            size: 1,
                        },
                    rhs: flow::Value::Constant(rhs),
                    and,
                    ..
                }) if offset >= 0x100 && rhs == u64::from(and) => ControlFlow::Break(offset as usize),
                _ => ControlFlow::Continue(()),
            }
        })
    }

    // ASM: the request builder tests the header list with `cmp qword ptr [options+headers], -1`, or `ldr` and
    // `cmn #1` on arm64, then sizes it from the length at headers+0x10 times 0x30, the size of one header entry:
    // `imul` by 0x30, or `lea r, [n+n*2]` or `add r, n, n, lsl #1` and a shift by 4 in either order. Or it steps a
    // pointer from headers+8 by 0x30.
    pub(crate) fn header_list(image: &Image, start: usize, end: usize) -> Option<usize> {
        let mut tests: Vec<(usize, flow::Holder, i64)> = Vec::new();
        let mut factors: Vec<(i64, Reg, usize)> = Vec::new();
        let mut found: Vec<usize> = Vec::new();
        let mut count = 0;
        flow::walk::<()>(image, start, end, |insn, state| {
            count += 1;
            tests.retain(|&(until, ..)| count <= until);
            let mut grown = Vec::new();
            for &(_, from, list) in &tests {
                let field = |offset: i64| flow::Value::Loaded {
                    from,
                    offset: list + offset,
                    size: 8,
                };
                let factor = |reg: Reg| {
                    factors
                        .iter()
                        .find(|&&(at, held, _)| at == list && held == reg)
                        .map(|&(.., factor)| factor)
                };
                let constant = |operand: Operand| match state.operand(operand) {
                    flow::Value::Constant(value) => usize::try_from(value).ok(),
                    _ => None,
                };
                match insn.op {
                    Op::Add { src, imm, .. } if imm == HEADER_SIZE as i64 && state.value(src) == field(8) => {
                        found.push(list as usize);
                    }
                    Op::Load {
                        dst,
                        pair,
                        mem,
                        size: 8,
                    } => {
                        if state.load(mem, 0, 8) == field(0x10) {
                            grown.push((list, dst, 1));
                        }
                        if let Some(pair) = pair
                            && state.load(mem, 8, 8) == field(0x10)
                        {
                            grown.push((list, pair, 1));
                        }
                    }
                    Op::Index {
                        dst,
                        base: Some(base),
                        index,
                        shift,
                        offset: 0,
                    } if base == index
                        && let Some(factor) = factor(base) =>
                    {
                        grown.push((list, dst, factor * (1 + (1 << shift))));
                    }
                    Op::ShiftLeft { dst, src, by, .. } if let Some(factor) = factor(src) => {
                        grown.push((list, dst, factor << by));
                    }
                    Op::Multiply {
                        dst,
                        src,
                        by,
                        plus: None,
                        ..
                    } => {
                        let by_register = match by {
                            Operand::Reg(by) => factor(by).zip(constant(Operand::Reg(src))),
                            _ => None,
                        };
                        if let Some((factor, by)) = factor(src).zip(constant(by)).or(by_register) {
                            grown.push((list, dst, factor * by));
                        }
                    }
                    _ => {}
                }
            }
            factors.retain(|&(_, reg, _)| insn.writes & reg.bit() == 0);
            found.extend(
                grown
                    .iter()
                    .filter(|&&(.., factor)| factor == HEADER_SIZE)
                    .map(|&(list, ..)| list as usize),
            );
            factors.extend(grown);
            if let ops::Flags::Compared(ops::Compared {
                lhs,
                rhs: Operand::Imm(-1),
                and: false,
                size: 8,
            }) = insn.flags
                && let flow::Value::Loaded { from, offset, size: 8 } = match lhs {
                    Operand::Mem(mem) => state.load(mem, 0, 8),
                    lhs => state.operand(lhs),
                }
                && offset >= 0
            {
                tests.push((count + 16, from, offset));
            }
            ControlFlow::Continue(())
        });
        found.sort_unstable();
        found.dedup();
        match found[..] {
            [headers] => Some(headers),
            _ => None,
        }
    }

    fn headers_offset(image: &Image, builder: usize) -> Option<usize> {
        let (start, end) = image.function_bounds(builder)?;
        header_list(image, start, end)
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Slot {
        base: Register,
        offset: u64,
    }

    impl Slot {
        fn of(ins: &Instruction) -> Option<Slot> {
            let frame = ins.code() == Code::Lea_r64_m
                && !ins.is_ip_rel_memory_operand()
                && ins.memory_index() == Register::None;
            frame.then(|| Slot {
                base: ins.memory_base(),
                offset: ins.memory_displacement64(),
            })
        }
    }

    fn writes(access: OpAccess) -> bool {
        matches!(
            access,
            OpAccess::Write | OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite
        )
    }

    fn reads(access: OpAccess) -> bool {
        matches!(
            access,
            OpAccess::Read | OpAccess::CondRead | OpAccess::ReadWrite | OpAccess::ReadCondWrite
        )
    }

    fn ends_block(ins: &Instruction) -> bool {
        ins.flow_control() != FlowControl::Next
    }

    fn slot_in(window: &[Instruction], register: Register) -> Option<Slot> {
        let mut wanted = register;
        for ins in window.iter().rev() {
            if ins.op0_kind() != OpKind::Register || ins.op0_register() != wanted {
                continue;
            }
            match ins.code() {
                Code::Mov_r64_rm64 | Code::Mov_rm64_r64 if ins.op1_kind() == OpKind::Register => {
                    wanted = ins.op1_register();
                }
                _ => return Slot::of(ins),
            }
        }
        None
    }

    // ASM: a copy of the options is `mov ecx, size` and `rep movsb`, with rdi or rsi set from `lea reg, [frame+slot]`,
    // or the size in memcpy's third argument and a call with its first or second set that way.
    fn copied_slots(code: &[Instruction], size: usize, arguments: &[Register]) -> Vec<Slot> {
        let mut slots = Vec::new();
        for (at, ins) in code.iter().enumerate() {
            let (count, ends) = if ins.has_rep_prefix() && ins.mnemonic() == Mnemonic::Movsb {
                (Register::ECX, [Register::RDI, Register::RSI])
            } else if ins.mnemonic() == Mnemonic::Call {
                (arguments[2].full_register32(), [arguments[0], arguments[1]])
            } else {
                continue;
            };
            let window = &code[at.saturating_sub(6)..at];
            let sized = window.iter().any(|ins| {
                ins.code() == Code::Mov_r32_imm32 && ins.op0_register() == count && ins.immediate32() as usize == size
            });
            if sized {
                slots.extend(ends.into_iter().filter_map(|end| slot_in(window, end)));
            }
        }
        slots
    }

    fn stored(ins: &Instruction, values: &BTreeMap<Register, u128>) -> Result<u128, DefaultsError> {
        let at = ins.ip() as usize;
        let width = ins.memory_size().size();
        let all = 1u128.checked_shl(8 * width as u32).map_or(u128::MAX, |bit| bit - 1);
        match (ins.mnemonic(), ins.try_immediate(1).ok().map(u128::from)) {
            (Mnemonic::Mov, Some(value)) => Ok(value),
            (Mnemonic::And, Some(0)) => Ok(0),
            (Mnemonic::Or, Some(value)) if value & all == all => Ok(all),
            (Mnemonic::Mov | Mnemonic::Movups | Mnemonic::Movaps | Mnemonic::Movdqu | Mnemonic::Movdqa, None)
                if ins.op1_kind() == OpKind::Register =>
            {
                let source = ins.op1_register();
                let high = matches!(source, Register::AH | Register::BH | Register::CH | Register::DH);
                let value = values.get(&source.full_register()).filter(|_| !high);
                value.copied().ok_or(DefaultsError::UnknownValue { at })
            }
            _ => Err(DefaultsError::UnknownStore { at }),
        }
    }

    pub(crate) fn emulate(
        block: &[Instruction],
        lea: usize,
        size: usize,
        arguments: &[Register],
    ) -> Result<Option<Defaults>, DefaultsError> {
        let (Some(first), Some(slot)) = (block.first(), block.get(lea).and_then(Slot::of)) else {
            return Ok(None);
        };
        let primary = block[lea].op0_register();
        let mut values: BTreeMap<Register, u128> = BTreeMap::new();
        let mut pushed: Vec<Option<u128>> = Vec::new();
        let mut holders: Vec<Register> = Vec::new();
        let mut bytes = vec![0u8; size];
        let mut written = vec![false; size];
        let mut end = None;
        let mut factory = InstructionInfoFactory::new();
        let mut handed_on = None;
        for ins in block {
            let at = ins.ip() as usize;
            if ends_block(ins) {
                handed_on = (matches!(ins.flow_control(), FlowControl::Call | FlowControl::IndirectCall)
                    && holders.contains(&primary)
                    && arguments.contains(&primary))
                .then_some(at);
                break;
            }
            let info = factory.info(ins);
            for memory in info.used_memory().iter().filter(|memory| writes(memory.access())) {
                let held = holders.contains(&memory.base());
                let framed =
                    memory.base() == slot.base && memory.displacement().wrapping_sub(slot.offset) < size as u64;
                if !held && !framed {
                    continue;
                }
                if !held || memory.base() != primary {
                    return Err(DefaultsError::TwoBases { at });
                }
                if memory.index() != Register::None || ins.op0_kind() != OpKind::Memory {
                    return Err(DefaultsError::UnknownStore { at });
                }
                let value = stored(ins, &values)?;
                let width = ins.memory_size().size();
                let offset = ins.memory_displacement64() as usize;
                if offset.checked_add(width).is_none_or(|end| end > size) {
                    return Err(DefaultsError::PastEnd { at, offset, size });
                }
                for byte in 0..width {
                    bytes[offset + byte] = (value >> (8 * byte)) as u8;
                    written[offset + byte] = true;
                }
                end = Some(ins.next_ip() as usize);
            }
            let target = ins.op0_register().full_register();
            let register_to_register = ins.op0_kind() == OpKind::Register && ins.op1_kind() == OpKind::Register;
            let copy = ins.mnemonic() == Mnemonic::Mov
                && register_to_register
                && ins.op0_register().size() == 8
                && ins.op1_register().size() == 8;
            let registers = info.used_registers();
            let from_holder = registers
                .iter()
                .any(|used| reads(used.access()) && holders.contains(&used.register().full_register()));
            let into_register = registers.iter().any(|used| writes(used.access()));
            let interior = ins.mnemonic() == Mnemonic::Lea
                && ins.memory_base() == slot.base
                && Slot::of(ins) != Some(slot)
                && (ins.memory_index() != Register::None
                    || ins.memory_displacement64().wrapping_sub(slot.offset) < size as u64);
            if from_holder && into_register && !copy || interior {
                return Err(DefaultsError::Derived { at });
            }
            for used in registers.iter().filter(|used| writes(used.access())) {
                let register = used.register().full_register();
                values.remove(&register);
                holders.retain(|&holder| holder != register);
            }
            match ins.mnemonic() {
                Mnemonic::Xor | Mnemonic::Xorps | Mnemonic::Pxor
                    if register_to_register
                        && ins.op0_register() == ins.op1_register()
                        && ins.op0_register().size() >= 4 =>
                {
                    values.insert(target, 0);
                }
                Mnemonic::Push => pushed.push(match ins.op0_kind() {
                    OpKind::Register => values.get(&target).copied(),
                    _ => ins.try_immediate(0).ok().map(u128::from),
                }),
                Mnemonic::Pop if ins.op0_kind() == OpKind::Register => {
                    if let Some(value) = pushed.pop().flatten() {
                        values.insert(target, value);
                    }
                }
                Mnemonic::Mov if copy => {
                    let source = ins.op1_register();
                    if let Some(&value) = values.get(&source) {
                        values.insert(target, value);
                    }
                    if holders.contains(&source) {
                        holders.push(target);
                    }
                }
                Mnemonic::Mov if ins.op0_kind() == OpKind::Register => {
                    let value = ins.try_immediate(1).ok().map(u128::from);
                    match (ins.op0_register().size(), value) {
                        (8, Some(value)) => {
                            values.insert(target, value);
                        }
                        (4, Some(value)) => {
                            values.insert(target, value & 0xffff_ffff);
                        }
                        _ => {}
                    }
                }
                Mnemonic::Lea if Slot::of(ins) == Some(slot) => holders.push(target),
                _ => {}
            }
        }
        if end.is_none() {
            return Ok(None);
        }
        let Some(call) = handed_on else {
            let at = block
                .iter()
                .find(|ins| ends_block(ins))
                .or(block.last())
                .map_or(first.ip() as usize, |ins| ins.ip() as usize);
            return Err(DefaultsError::NotHandedOn { at });
        };
        Ok(Some(Defaults {
            stores: first.ip() as usize..call,
            bytes,
            written,
        }))
    }

    pub(crate) fn default_fill(
        functions: &[Vec<Instruction>],
        size: usize,
        arguments: &[Register],
    ) -> Result<Defaults, DefaultsError> {
        if size > OPTIONS_LIMIT {
            return Err(DefaultsError::TooLarge(size));
        }
        let mut found = Vec::new();
        let mut refused = None;
        for code in functions {
            let copied = copied_slots(code, size, arguments);
            let mut emulated = None;
            for (lea, ins) in code.iter().enumerate() {
                if !Slot::of(ins).is_some_and(|slot| copied.contains(&slot)) {
                    continue;
                }
                let start = code[..lea].iter().rposition(ends_block).map_or(0, |at| at + 1);
                let end = code[lea..]
                    .iter()
                    .position(ends_block)
                    .map_or(code.len(), |at| lea + at + 1);
                let block = &code[start..end];
                if emulated == Some(start) || block.iter().any(Instruction::is_string_instruction) {
                    continue;
                }
                emulated = Some(start);
                // The slot can be reused later for something else, so a block that fails only counts when none fills.
                match emulate(block, lea - start, size, arguments) {
                    Ok(defaults) => found.extend(defaults),
                    Err(error) => {
                        refused.get_or_insert(error);
                    }
                }
            }
        }
        match found.len() {
            0 => Err(refused.unwrap_or(DefaultsError::NotFound)),
            1 => Ok(found.remove(0)),
            count => Err(DefaultsError::NotUnique(count)),
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Held {
        Value(u64),
        Frame(i64),
    }

    // On arm64 part of the fill sits in outlined helpers that end in `ret`, and its slot is copied with x2 = size,
    // set in the block or in an outlined helper.
    pub(crate) fn default_fill_arm64(
        image: &Image,
        functions: &[(usize, usize)],
        size: usize,
    ) -> Result<Defaults, DefaultsError> {
        if size > OPTIONS_LIMIT {
            return Err(DefaultsError::TooLarge(size));
        }
        let mut found = Vec::new();
        let mut refused = None;
        for &(start, end) in functions {
            let mut held: [Option<Held>; 32] = [None; 32];
            let mut zeroed = 0u32;
            let mut stores: Vec<(usize, i64, usize, Option<u64>)> = Vec::new();
            let mut unplaced: Vec<usize> = Vec::new();
            let mut runs: Vec<(i64, Result<Defaults, DefaultsError>)> = Vec::new();
            let mut copied: Vec<i64> = Vec::new();
            let mut block = start;
            for (site, word, ins) in decoded_arm64(image, start, end) {
                let outlined = match ins {
                    Ins::Bl(target) => {
                        let helper = decoded_arm64(image, target, target + 0x80);
                        helper
                            .iter()
                            .position(|&(_, _, ins)| ins == Ins::Ret)
                            .map(|ret| helper[..ret].to_vec())
                            .filter(|body| {
                                body.iter().all(|&(_, word, ins)| {
                                    !arm64::writes_sp(word)
                                        && !matches!(
                                            ins,
                                            Ins::Bl(_)
                                                | Ins::B(_)
                                                | Ins::Br(_)
                                                | Ins::Blr(_)
                                                | Ins::BCond { .. }
                                                | Ins::Cbz { .. }
                                                | Ins::Tbz { .. }
                                        )
                                })
                            })
                    }
                    _ => None,
                };
                let steps = outlined.unwrap_or_else(|| vec![(site, word, ins)]);
                for (at, word, ins) in steps {
                    let ends = matches!(
                        ins,
                        Ins::Bl(_)
                            | Ins::B(_)
                            | Ins::Br(_)
                            | Ins::Blr(_)
                            | Ins::BCond { .. }
                            | Ins::Cbz { .. }
                            | Ins::Tbz { .. }
                            | Ins::Ret
                            | Ins::Brk
                            | Ins::Udf
                    );
                    if ends || arm64::writes_sp(word) {
                        let frames: Vec<(usize, i64)> = held[..8]
                            .iter()
                            .enumerate()
                            .filter_map(|(register, value)| match value {
                                Some(Held::Frame(slot)) => Some((register, *slot)),
                                _ => None,
                            })
                            .collect();
                        if let Ins::Bl(target) = ins {
                            let copies = held[2] == Some(Held::Value(size as u64))
                                || decoded_arm64(image, target, target + 0x20).iter().any(|&(_, _, ins)| {
                                    ins == Ins::Mov {
                                        rd: 2,
                                        imm: size as u64,
                                    }
                                });
                            if copies {
                                copied.extend(
                                    frames
                                        .iter()
                                        .filter(|&&(register, _)| register < 2)
                                        .map(|&(_, slot)| slot),
                                );
                            }
                        }
                        let calls = matches!(ins, Ins::Bl(_) | Ins::Blr(_));
                        for &(_, slot) in frames.iter().filter(|_| calls) {
                            let inside: Vec<_> = stores
                                .iter()
                                .filter(|&&(_, offset, width, _)| {
                                    offset + width as i64 > slot && offset < slot + size as i64
                                })
                                .collect();
                            if inside.is_empty() {
                                continue;
                            }
                            let unknown = inside.iter().find(|store| store.3.is_none()).map(|store| store.0);
                            let past = inside
                                .iter()
                                .find(|store| store.1 < slot || (store.1 - slot) as usize + store.2 > size);
                            let run = match (unplaced.first(), unknown, past) {
                                (Some(&at), _, _) => Err(DefaultsError::UnknownStore { at }),
                                (None, Some(at), _) => Err(DefaultsError::UnknownValue { at }),
                                (None, None, Some(&&(at, offset, ..))) => Err(DefaultsError::PastEnd {
                                    at,
                                    offset: (offset - slot).max(0) as usize,
                                    size,
                                }),
                                (None, None, None) => {
                                    let mut bytes = vec![0u8; size];
                                    let mut written = vec![false; size];
                                    for &&(_, offset, width, value) in &inside {
                                        let from = (offset - slot) as usize;
                                        for byte in 0..width {
                                            bytes[from + byte] =
                                                value.unwrap_or_default().checked_shr(8 * byte as u32).unwrap_or(0)
                                                    as u8;
                                            written[from + byte] = true;
                                        }
                                    }
                                    Ok(Defaults {
                                        stores: block..site,
                                        bytes,
                                        written,
                                    })
                                }
                            };
                            runs.push((slot, run));
                        }
                        held = [None; 32];
                        zeroed = 0;
                        stores.clear();
                        unplaced.clear();
                        block = site + 4;
                        continue;
                    }
                    let base = |rn: u8| {
                        if rn == 31 {
                            Some(Held::Frame(0))
                        } else {
                            held[rn as usize]
                        }
                    };
                    let value = |rt: u8, simd: bool| match (simd, rt) {
                        (true, rt) => (zeroed >> rt & 1 == 1).then_some(0),
                        (false, 31) => Some(0),
                        (false, rt) => match held[rt as usize] {
                            Some(Held::Value(value)) => Some(value),
                            _ => None,
                        },
                    };
                    let mut placed: Vec<(i64, usize, Option<u64>)> = Vec::new();
                    let mut moved: Option<(u8, Option<Held>)> = None;
                    match ins {
                        Ins::Store {
                            rt,
                            rn,
                            offset,
                            size,
                            mode,
                            simd,
                        } => {
                            if let Some(Held::Frame(from)) = base(rn) {
                                let address = if mode == Addressing::PostIndex {
                                    from
                                } else {
                                    from + offset
                                };
                                placed.push((address, size as usize, value(rt, simd)));
                                if mode != Addressing::Offset {
                                    moved = Some((rn, Some(Held::Frame(from + offset))));
                                }
                            }
                        }
                        Ins::StorePair {
                            rt,
                            rt2,
                            rn,
                            offset,
                            size,
                            mode,
                            simd,
                        } => {
                            if let Some(Held::Frame(from)) = base(rn) {
                                let address = if mode == Addressing::PostIndex {
                                    from
                                } else {
                                    from + offset
                                };
                                placed.push((address, size as usize, value(rt, simd)));
                                placed.push((address + size as i64, size as usize, value(rt2, simd)));
                                if mode != Addressing::Offset {
                                    moved = Some((rn, Some(Held::Frame(from + offset))));
                                }
                            }
                        }
                        Ins::StoreIndexed { rn, .. } => {
                            if matches!(base(rn), Some(Held::Frame(_))) {
                                unplaced.push(at);
                            }
                        }
                        Ins::Mov { rd, imm } => moved = Some((rd, Some(Held::Value(imm)))),
                        Ins::Movk { rd, imm, shift } => {
                            let merged = match held.get(rd as usize).copied().flatten() {
                                Some(Held::Value(value)) => {
                                    Some(Held::Value(value & !(0xffff << shift) | u64::from(imm) << shift))
                                }
                                _ => None,
                            };
                            moved = Some((rd, merged));
                        }
                        Ins::MovReg { rd, rm } => {
                            moved = Some((
                                rd,
                                if rm == 31 {
                                    Some(Held::Value(0))
                                } else {
                                    held[rm as usize]
                                },
                            ));
                        }
                        Ins::Add {
                            rd,
                            rn,
                            imm,
                            flags: false,
                        } => {
                            let sum = match base(rn) {
                                Some(Held::Frame(from)) => Some(Held::Frame(from + imm)),
                                Some(Held::Value(value)) => Some(Held::Value(value.wrapping_add(imm as u64))),
                                None => None,
                            };
                            moved = Some((rd, sum));
                        }
                        _ => {}
                    }
                    stores.extend(
                        placed
                            .into_iter()
                            .map(|(offset, width, value)| (at, offset, width, value)),
                    );
                    for register in 0..31u8 {
                        if arm64::writes_gpr(word, register) {
                            held[register as usize] = None;
                        }
                    }
                    match ins {
                        Ins::Load { rt, simd: true, .. } | Ins::LoadIndexed { rt, simd: true, .. } => {
                            zeroed &= !(1 << rt)
                        }
                        Ins::LoadPair {
                            rt, rt2, simd: true, ..
                        } => zeroed &= !(1 << rt | 1 << rt2),
                        Ins::Other => zeroed = 0,
                        _ => {}
                    }
                    // ASM: movi vN.2d, #0
                    if word & !0x1f == 0x6f00_e400 {
                        zeroed |= 1 << (word & 0x1f);
                    }
                    if let Some((rd, value)) = moved.filter(|&(rd, _)| rd < 31) {
                        held[rd as usize] = value;
                    }
                }
            }
            for (slot, run) in runs {
                if !copied.contains(&slot) {
                    continue;
                }
                match run {
                    Ok(defaults) => found.push(defaults),
                    Err(error) => {
                        refused.get_or_insert(error);
                    }
                }
            }
        }
        match found.len() {
            0 => Err(refused.unwrap_or(DefaultsError::NotFound)),
            1 => Ok(found.remove(0)),
            count => Err(DefaultsError::NotUnique(count)),
        }
    }

    pub(super) fn saved_messages_defaults(
        image: &Image,
        routes: &[usize],
        size: usize,
    ) -> Result<Defaults, DefaultsError> {
        let mut functions: Vec<(usize, usize)> = routes
            .iter()
            .filter_map(|&route| image.function_bounds(route))
            .collect();
        functions.sort_unstable();
        functions.dedup();
        if image.arm64 {
            return default_fill_arm64(image, &functions, size);
        }
        let arguments: &[Register] = match arguments::abi(image) {
            Ok(arguments::Abi::SysV) => &[
                Register::RDI,
                Register::RSI,
                Register::RDX,
                Register::RCX,
                Register::R8,
                Register::R9,
            ],
            _ => &[Register::RCX, Register::RDX, Register::R8, Register::R9],
        };
        let functions: Vec<Vec<Instruction>> = functions
            .into_iter()
            .map(|(start, end)| decoded(image, start, end))
            .collect();
        default_fill(&functions, size, arguments)
    }

    // Newer ARM64 builds split the raw request from the typed wrappers. The
    // raw helper takes a caller-supplied method and options and returns only
    // the boxed data pointer. The saved-messages route identifies its vtable.
    fn returns_raw_future_data(image: &Image, send: usize) -> bool {
        let Some((start, end)) = image.function_bounds(send).filter(|&(start, _)| start == send) else {
            return false;
        };
        let instructions = ops::code(image, start, end);
        let Some(call) = instructions
            .iter()
            .position(|insn| matches!(insn.op, Op::Call(Target::Direct(_))))
        else {
            return false;
        };
        let (mut reads_method, mut saves_options) = (false, false);
        flow::walk::<()>(image, start, instructions[call].at, |insn, state| {
            match insn.op {
                Op::Load { mem, size: 8, .. } => {
                    reads_method |= state.load(mem, 0, 8)
                        == (flow::Value::Loaded {
                            from: flow::Holder::Argument(1),
                            offset: 16,
                            size: 8,
                        });
                }
                Op::Store { src, mem, size: 8, .. } => {
                    saves_options |= state.operand(src) == flow::Value::Argument(5)
                        && matches!(state.address(mem, 0), flow::Value::Stack(_));
                }
                _ => {}
            }
            ControlFlow::Continue(())
        });
        let after = &instructions[call + 1..];
        reads_method
            && saves_options
            && after.last().is_some_and(|insn| insn.op == Op::Return)
            && after.iter().all(|insn| {
                matches!(
                    insn.op,
                    Op::Load {
                        mem: Mem {
                            base: Some(Reg::SP),
                            ..
                        },
                        ..
                    } | Op::Add {
                        dst: Reg::SP,
                        src: Reg::SP,
                        ..
                    } | Op::Return
                ) && insn.writes & Reg(0).bit() == 0
            })
    }
    // The SysV saved-messages route builds the future inline. Its vtable is
    // also stored by the out-of-line wrapper taking the full request method.
    fn sysv_request_wrappers(image: &Image, routes: &[usize], polls: &[usize]) -> Vec<(usize, usize)> {
        let mut vtables = Vec::new();
        for &route in routes {
            let Some((_, end)) = image.function_bounds(route) else {
                continue;
            };
            for ins in decoded(image, route, end).into_iter().take(20) {
                if ins.code() != Code::Lea_r64_m || !ins.is_ip_rel_memory_operand() {
                    continue;
                }
                let address = ins.ip_rel_memory_address() as usize;
                let Some(bytes) = image.read(address + 0x18, 8) else {
                    continue;
                };
                let poll = usize::from_le_bytes(bytes.try_into().unwrap());
                if let Some((start, end)) = image.function_bounds(poll).filter(|&(start, _)| start == poll)
                    && polls.iter().any(|site| (start..end).contains(site))
                {
                    vtables.push(address);
                }
            }
        }
        vtables.sort_unstable();
        vtables.dedup();
        let mut wrappers = Vec::new();
        for vtable in vtables {
            for site in image.lea_refs(vtable) {
                let Some((start, end)) = image.function_bounds(site) else {
                    continue;
                };
                let code = decoded(image, start, end);
                let Some(index) = code.iter().position(|ins| ins.ip() as usize == site) else {
                    continue;
                };
                let Some(store) = code.get(index + 1) else { continue };
                let output = store.memory_base();
                let reads_method = code[..index].iter().any(|ins| {
                    ins.code() == Code::Mov_r64_rm64
                        && ins.memory_base() == Register::RDX
                        && ins.memory_displacement64() == 0x10
                });
                let stores_data = code[..index].iter().rev().take(3).any(|ins| {
                    ins.code() == Code::Mov_rm64_r64
                        && ins.memory_base() == output
                        && ins.memory_displacement64() == 0
                        && ins.op1_register() == Register::RAX
                });
                if reads_method
                    && stores_data
                    && store.code() == Code::Mov_rm64_r64
                    && store.memory_displacement64() == 8
                    && store.op1_register() == code[index].op0_register()
                    && arguments::forwards(image, start, 7).is_ok()
                {
                    wrappers.push((start, vtable));
                }
            }
        }
        wrappers
    }

    fn sysv_box_drop(image: &Image, routes: &[usize]) -> Result<usize, String> {
        let mut candidates: Vec<_> = routes.iter().flat_map(|&route| image.callees(route, CALLEES)).collect();
        candidates.sort_unstable();
        candidates.dedup();
        choose(candidates, Survivors::One, |candidate| {
            let (start, end) = image.function_bounds(candidate).ok_or("Box drop outside image")?;
            let code = decoded(image, start, end.min(start + 0x50));
            let load = |ins: &Instruction, base: Register, offset| {
                ins.code() == Code::Mov_r64_rm64
                    && ins.memory_base() == base
                    && ins.memory_index() == Register::None
                    && ins.memory_displacement64() == offset
            };
            let vtable = code
                .iter()
                .find(|ins| load(ins, Register::RDI, 8))
                .ok_or("Box drop does not load its vtable")?
                .op0_register();
            let destructor = code
                .iter()
                .find(|ins| load(ins, vtable, 0))
                .ok_or("Box drop does not load its destructor")?
                .op0_register();
            if code
                .iter()
                .any(|ins| ins.mnemonic() == Mnemonic::Call && ins.op0_register() == destructor)
                && code.iter().any(|ins| load(ins, vtable, 8))
                && code.iter().any(|ins| load(ins, vtable, 16))
            {
                Ok(candidate)
            } else {
                Err("Box drop does not invoke the destructor and load the allocation layout".to_owned())
            }
        })
        .named("Box drop")
    }

    pub(super) fn resolve(image: &Image) -> Result<Native, String> {
        let code = image.code().ok_or("executable code range missing")?;
        let word = |at: usize| {
            image
                .read(at, 8)
                .map(|bytes| usize::from_le_bytes(bytes.try_into().unwrap()))
        };

        // Bytes::new() makes empty Bytes with the static vtable, the only lea pointing at code behind several panics.
        let mut vtable_lines: BTreeMap<usize, Vec<u32>> = BTreeMap::new();
        for location in image.locations_at_column(b"bytes.rs", 9) {
            let line = image
                .read(location + 16, 4)
                .and_then(|bytes| bytes.try_into().ok())
                .map(u32::from_le_bytes)
                .ok_or("bytes.rs location outside image")?;
            for (start, end) in image
                .lea_refs(location)
                .into_iter()
                .filter_map(|site| image.function_bounds(site))
            {
                let vtables = flow::addresses(image, start, end)
                    .into_iter()
                    .map(|(_, at)| at)
                    .filter(|&at| word(at).is_some_and(|slot| (code.base..code.base + code.size).contains(&slot)));
                for vtable in vtables {
                    vtable_lines.entry(vtable).or_default().push(line);
                }
            }
        }
        let shared: Vec<usize> = vtable_lines
            .into_iter()
            .filter_map(|(vtable, mut lines)| {
                lines.sort_unstable();
                lines.dedup();
                (lines.len() > 1).then_some(vtable)
            })
            .collect();
        let [static_bytes] = shared[..] else {
            return Err(format!("static Bytes vtable not unique ({} matches)", shared.len()));
        };

        let poll_sites = image.locations_at_column(b"http/src/client.rs", 22);
        let poll_sites: Vec<usize> = poll_sites.into_iter().flat_map(|at| image.lea_refs(at)).collect();
        let mut boxed = Vec::new();
        let routes: Vec<usize> = image
            .find(b"/users/@me/saved-messages")
            .into_iter()
            .flat_map(|at| image.lea_refs(at))
            .collect();
        let second = match arguments::abi(image) {
            Ok(arguments::Abi::Arm64) => Reg(1),
            _ => Reg(2),
        };
        for &route in &routes {
            for send_bytes in image.callees(route, CALLEES) {
                let mut candidates_fn = image.callees(send_bytes, CALLEES);
                // Only inspect `send_bytes` directly if it isn't a tiny outlined vtable-load snippet.
                if image
                    .function_bounds(send_bytes)
                    .is_some_and(|(s, e)| s == send_bytes && e - s > 0x18)
                {
                    candidates_fn.push(send_bytes);
                }
                for boxer in candidates_fn {
                    let Some((start, end)) = image.function_bounds(boxer).filter(|&(start, _)| start == boxer) else {
                        continue;
                    };
                    let mut candidates = Vec::new();
                    flow::walk::<()>(image, start, end, |insn, state| {
                        match insn.op {
                            Op::Address { dst, target } if dst == second => candidates.push(target),
                            Op::Add { dst, src, imm } if dst == second => {
                                if let flow::Value::Address(page) = state.value(src) {
                                    candidates.push(page.wrapping_add(imm as usize));
                                }
                            }
                            _ => {}
                        }
                        ControlFlow::Continue(())
                    });
                    for vtable in candidates {
                        let polls_column = word(vtable + 0x18)
                            .and_then(|poll| image.function_bounds(poll).filter(|&(from, _)| from == poll))
                            .is_some_and(|(from, to)| poll_sites.iter().any(|site| (from..to).contains(site)));
                        if !polls_column {
                            continue;
                        }
                        if boxer != send_bytes {
                            boxed.push((send_bytes, vtable));
                            continue;
                        }
                        // The route inlined send_bytes. Its out-of-line copy is the one caller that only calls the boxer.
                        boxed.extend(
                            image
                                .call_refs(boxer)
                                .into_iter()
                                .filter_map(|site| image.function_start(site))
                                .filter(
                                    |&wrapper| matches!(image.callees(wrapper, CALLEES)[..], [only] if only == boxer),
                                )
                                .map(|wrapper| (wrapper, vtable)),
                        );
                    }
                }
            }
        }
        // Const-folded copies for other request shapes return the box by pointer and write the vtable themselves.
        boxed.retain(|&(send_bytes, vtable)| {
            !image
                .lea_refs(vtable)
                .into_iter()
                .any(|site| image.function_start(site) == Some(send_bytes))
        });
        if matches!(arguments::abi(image), Ok(arguments::Abi::SysV)) {
            boxed.extend(sysv_request_wrappers(image, &routes, &poll_sites));
        }
        boxed.sort_unstable();
        boxed.dedup();
        let raw: Vec<_> = boxed
            .iter()
            .copied()
            .filter(|&(send, _)| returns_raw_future_data(image, send))
            .collect();
        let ((send_bytes, vtable), send_vtable) = match (raw.as_slice(), boxed.as_slice()) {
            ([raw], _) => (*raw, Some(raw.1)),
            ([], [only]) => (*only, None),
            _ => return Err(format!("send_bytes not unique ({} matches)", boxed.len())),
        };
        let poll = word(vtable + 0x18).ok_or_else(|| format!("reply poll unreadable in vtable {vtable:#x}"))?;
        let reply = reply_field(image, poll)?;
        // The future's drop frees the boxed send future, then the arguments.
        let box_drop = if image.arm64 {
            let mut found: Vec<usize> = image
                .callees(word(vtable).unwrap_or_default(), CALLEES)
                .into_iter()
                .filter(|&target| {
                    let Some((from, to)) = image.function_bounds(target).filter(|&(from, _)| from == target) else {
                        return false;
                    };
                    let insns = decoded_arm64(image, from, to.min(from + 0x60));
                    let loads_vtable = insns.iter().any(|&(_, _, ins)| {
                        matches!(
                            ins,
                            Ins::Load {
                                rn: 0,
                                offset: 8,
                                size: 8,
                                mode: Addressing::Offset,
                                simd: false,
                                ..
                            }
                        )
                    });
                    let indirect_call = insns.iter().any(|&(_, _, ins)| matches!(ins, Ins::Blr(_)));
                    loads_vtable && indirect_call
                })
                .collect();
            found.sort_unstable();
            found.dedup();
            match found[..] {
                [box_drop] => box_drop,
                _ => return Err(format!("Box drop not unique ({} matches)", found.len())),
            }
        } else if matches!(arguments::abi(image), Ok(arguments::Abi::SysV)) {
            sysv_box_drop(image, &routes)?
        } else {
            match image.callees(word(vtable).unwrap_or_default(), CALLEES)[..] {
                [box_drop, _] => box_drop,
                ref found => return Err(format!("Box drop not found ({} calls)", found.len())),
            }
        };

        // ASM: the Error drop opens with the niche of its tag, `sub rcx, 2` and `cmovae` over 1, or `sub x9, x8, #2`
        // and `csinc x8, x9, xzr, hi`, then compares it with 7. On arm64 the compare can become a tree in the drop
        // that calls the drops of its fields, not in the status getter that shares it.
        let send_poll = image
            .find(b"captcha: retry answered")
            .into_iter()
            .flat_map(|at| image.lea_refs(at))
            .collect();
        let send_poll = function(image, "send poll", send_poll)?;
        let mut errors: Vec<usize> = image
            .callees(send_poll, CALLEES)
            .into_iter()
            .filter(|&target| {
                let Some((start, end)) = image.function_bounds(target).filter(|&(start, _)| start == target) else {
                    return false;
                };
                let (mut less, mut niche) = (None, false);
                flow::walk(image, start, end.min(start + 0x60), |insn, state| {
                    let test = state.test(insn);
                    if niche
                        && (matches!(insn.op, Op::Call(_))
                            || test.is_some_and(|test| test.rhs == flow::Value::Constant(7)))
                    {
                        return ControlFlow::Break(());
                    }
                    match insn.op {
                        Op::Add { dst, src, imm: -2 } => less = Some((dst, state.value(src))),
                        Op::Select {
                            yes: Operand::Reg(yes),
                            no,
                            ..
                        } if let Some((less, tag)) = less
                            && less == yes
                            && state.operand(no) == flow::Value::Constant(1) =>
                        {
                            niche = test.is_some_and(|test| {
                                test.lhs == tag
                                    && matches!(
                                        (test.rhs, test.cond),
                                        (flow::Value::Constant(2), Cond::AboveOrEqual)
                                            | (flow::Value::Constant(1), Cond::Above)
                                    )
                            });
                        }
                        _ => {}
                    }
                    ControlFlow::Continue(())
                })
                .is_some()
            })
            .collect();
        errors.sort_unstable();
        errors.dedup();
        let [error_drop] = errors[..] else {
            return Err(format!("Error drop not unique ({} matches)", errors.len()));
        };

        let (body, layout) = request_options(image, &routes)?;
        Ok(Native {
            send_bytes,
            send_vtable,
            join_drop: spawn(image)?[1],
            box_drop,
            error_drop,
            body,
            static_bytes: StaticBytesVtable(static_bytes),
            layout,
            token: token_field(image)?,
            spawn_args: spawn_args(image)?,
            reply,
        })
    }

    pub(super) fn request_options(
        image: &Image,
        routes: &[usize],
    ) -> Result<(usize, Result<Layout, LayoutError>), String> {
        let mut sizes: Vec<usize> = routes
            .iter()
            .filter_map(|&route| image.function_bounds(route))
            .flat_map(|(start, end)| {
                let mut out = Vec::new();
                flow::walk_outlined(image, flow::Returns::InRegister, start, end, |insn, state| {
                    let size = match insn.op {
                        Op::Copy { count, size, .. } => match state.value(count) {
                            flow::Value::Constant(count) => count.saturating_mul(u64::from(size)),
                            _ => 0,
                        },
                        Op::Call(_) => match state.argument(2) {
                            flow::Value::Constant(size) => size,
                            _ => 0,
                        },
                        _ => 0,
                    };
                    if (0x180..=0x400).contains(&size) && size.is_multiple_of(8) {
                        out.push(size as usize);
                    }
                    ControlFlow::<()>::Continue(())
                });
                out
            })
            .collect();
        sizes.sort_unstable();
        sizes.dedup();
        let [options] = sizes[..] else {
            return Err(format!("request options size not unique ({} sizes)", sizes.len()));
        };

        let body = image
            .find(b"invalid Content-Type")
            .into_iter()
            .flat_map(|at| image.lea_refs(at))
            .collect();
        let body = function(image, "body builder", body)?;
        let (parts_content_type, content_type) = content_types(image, body);
        let builder = request_builder(image, body);
        let shape = Shape {
            size: options,
            parts_content_type,
            content_type,
            flags: builder.and_then(|builder| flags_offset(image, builder)),
            headers: builder.and_then(|builder| headers_offset(image, builder)),
        };
        let layout = saved_messages_defaults(image, routes, options)
            .map_err(LayoutError::Defaults)
            .and_then(|defaults| Layout::new(shape, defaults));
        Ok((body, layout))
    }

    #[cfg(windows)]
    pub(super) unsafe fn read_header_map(external: &External, map: *const u64) -> BTreeMap<String, String> {
        let mut headers = BTreeMap::new();
        let mut iter = [0usize; 4];
        let start: extern "C-unwind" fn(*mut [usize; 4], *const u64) = std::mem::transmute(external.header_iter);
        start(&mut iter, map);
        let iter = iter.as_mut_ptr() as usize;
        loop {
            let mut pair = [0usize; 2];
            eq_call_fat(iter, 0, 0, 0, 0, 0, external.header_next, &mut pair);
            let [name, value] = pair;
            if name == 0 {
                break;
            }
            let mut text = [0usize; 2];
            eq_call_fat(name, 0, 0, 0, 0, 0, external.header_name, &mut text);
            let name = std::slice::from_raw_parts(text[0] as *const u8, text[1]);
            let value = std::slice::from_raw_parts(*((value + 8) as *const *const u8), *((value + 16) as *const usize));
            let value = String::from_utf8_lossy(value).into_owned();
            headers
                .entry(String::from_utf8_lossy(name).to_ascii_lowercase())
                .and_modify(|joined: &mut String| {
                    joined.push_str(", ");
                    joined.push_str(&value);
                })
                .or_insert(value);
        }
        headers
    }

    // external_streaming.rs calls a foreign host the way external does: a default HttpRequest, inlined
    // on some builds, then Client::execute right before box_drop frees its future, then the response drop.
    #[cfg(windows)]
    pub(super) fn resolve_external(image: &Image, box_drop: usize) -> Result<External, String> {
        let first_call = |site: usize| {
            let (start, end) = image.function_bounds(site)?;
            let mut calls = image.calls_in(site, end).into_iter().map(|(_, target)| target);
            calls.find(|target| !(start..end).contains(target))
        };

        let builder = image
            .find(b"X-Installation-ID")
            .into_iter()
            .flat_map(|at| image.lea_refs(at))
            .collect();
        let builder = function(image, "header builder", builder)?;
        let header_map = *image
            .callees(builder, CALLEES)
            .first()
            .ok_or("HeaderMap::new not found")?;
        let mut inserts: Vec<usize> = [&b"X-Installation-ID"[..], b"X-Fingerprint"]
            .into_iter()
            .flat_map(|name| image.find(name))
            .flat_map(|at| image.lea_refs(at))
            .filter_map(first_call)
            .collect();
        inserts.sort_unstable();
        inserts.dedup();
        let [insert] = inserts[..] else {
            return Err(format!("header insert not unique ({} matches)", inserts.len()));
        };

        // The transport turns this message into its error with a helper that takes `(out, &str)`.
        let mut messages: Vec<usize> = image
            .find(b"a host file body needs the host's transport")
            .into_iter()
            .flat_map(|at| image.lea_refs(at))
            .filter(|&site| {
                decoded(image, site, site + 7)
                    .first()
                    .is_some_and(|lea| lea.op0_register() == Register::RDX)
            })
            .filter_map(first_call)
            .collect();
        messages.sort_unstable();
        messages.dedup();
        let message = match messages[..] {
            [message] => message,
            [] => return Err("transport error helper not found".to_owned()),
            _ => {
                return Err(format!(
                    "transport error helper not unique ({} matches)",
                    messages.len()
                ));
            }
        };

        let streaming = function(
            image,
            "external streaming poll",
            image.column_refs(b"external_streaming.rs", 22),
        )?;
        let calls = image.callees(streaming, CALLEES);
        let execute = match calls.iter().position(|&target| target == box_drop) {
            Some(at) if at > 0 => calls[at - 1],
            _ => return Err("Client::execute not found".to_owned()),
        };
        // ASM: the request is moved into execute with `mov ecx, size` and `rep movsb`, or `mov r8d, size` and memcpy.
        let (start, end) = image
            .function_bounds(streaming)
            .ok_or("external streaming poll has no unwind info")?;
        let code = decoded(image, start, end);
        let call = code
            .iter()
            .position(|ins| ins.code() == Code::Call_rel32_64 && ins.near_branch_target() as usize == execute)
            .ok_or("Client::execute call not found")?;
        let size = code[call.saturating_sub(6)..call]
            .iter()
            .find(|ins| {
                ins.code() == Code::Mov_r32_imm32 && matches!(ins.op0_register(), Register::ECX | Register::R8D)
            })
            .map(|ins| ins.immediate32() as usize);
        if size != Some(HTTP_REQUEST * 8) {
            return Err(format!(
                "HttpRequest is {size:x?} bytes, expected {:#x}",
                HTTP_REQUEST * 8
            ));
        }
        // The response drop frees the HeaderMap and the body Vec, both also dropped directly there.
        let mut drops: Vec<usize> = calls
            .iter()
            .copied()
            .filter(|&target| match image.callees(target, CALLEES)[..] {
                [map, vec] => calls.contains(&map) && calls.contains(&vec),
                _ => false,
            })
            .collect();
        drops.sort_unstable();
        drops.dedup();
        let [response_drop] = drops[..] else {
            return Err(format!("response drop not unique ({} matches)", drops.len()));
        };

        // hyper's h1 encode calls write_headers (HeaderMap::iter, Iter::next, HeaderName::as_str,
        // Vec::extend) and its title case twin, which starts with the same three. Encode calls extend too.
        let encode = function(image, "hyper encode", image.column_refs(b"h1/role.rs", 13))?;
        let encode_calls = image.callees(encode, CALLEES);
        let lists: Vec<Vec<usize>> = encode_calls
            .iter()
            .map(|&target| {
                image
                    .callees(target, CALLEES)
                    .into_iter()
                    .fold(Vec::new(), |mut calls, call| {
                        if !calls.contains(&call) {
                            calls.push(call);
                        }
                        calls
                    })
            })
            .collect();
        let mut writers: Vec<&Vec<usize>> = lists
            .iter()
            .filter(|calls| {
                calls.len() == 4
                    && encode_calls.contains(&calls[3])
                    && lists.iter().any(|twin| twin.len() > 4 && twin[..3] == calls[..3])
            })
            .collect();
        writers.sort_unstable();
        writers.dedup();
        let [writer] = writers[..] else {
            return Err(format!("write_headers not unique ({} matches)", writers.len()));
        };
        Ok(External {
            execute,
            header_map,
            insert,
            transport_error: message,
            response_drop,
            header_iter: writer[0],
            header_next: writer[1],
            header_name: writer[2],
        })
    }

    extern "C-unwind" fn spawn_detour(
        core: *const usize,
        flag: usize,
        data: usize,
        vtable: usize,
        fifth: usize,
        sixth: usize,
    ) -> usize {
        // SAFETY: spawn reads the Arc pointer from its first argument too.
        let arc = unsafe { *core };
        if CORE.load(Ordering::Relaxed) != arc {
            // SAFETY: the strong count is the first word of the ArcInner.
            unsafe { (*(arc as *const AtomicUsize)).fetch_add(1, Ordering::Relaxed) };
            CORE.store(arc, Ordering::Release);
            crate::api::state::retry_pending_hydrate();
        }
        // SAFETY: the trampoline is set before the entry is patched. Newer spawns take a sixth
        // stack argument, and where spawn takes five the extra slot is the caller's and goes unread.
        let original: extern "C-unwind" fn(*const usize, usize, usize, usize, usize, usize) -> usize =
            unsafe { std::mem::transmute(SPAWN_TRAMP.load(Ordering::Acquire)) };
        original(core, flag, data, vtable, fifth, sixth)
    }

    // Only the spawn hook has to be in place before Phoenix starts. The rest is
    // resolved on the first request.
    pub fn install(image: &Image) -> String {
        let _ = IMAGE.set((image.base, image.size));
        let spawn = match hookable_spawn(image) {
            Ok(spawn) => spawn,
            Err(err) => return format!("rest: {err}"),
        };
        // SAFETY: the signature starts at spawn's entry and the detour matches its ABI.
        match unsafe { Hook::install(spawn, spawn_detour as *const () as usize, &SPAWN_TRAMP) } {
            Ok(_) => format!("rest: spawn hooked at {spawn:#x}"),
            Err(err) => format!("rest: spawn hook failed: {err}"),
        }
    }

    fn put_bytes(options: &mut Options, at: usize, bytes: &[u8]) {
        for (at, &byte) in (at..).zip(bytes) {
            let shift = at % 8 * 8;
            let word = &mut options[at / 8];
            *word = *word & !(0xff << shift) | u64::from(byte) << shift;
        }
    }

    fn put_words(options: &mut [u64], at: usize, words: &[u64]) {
        options[at / 8..at / 8 + words.len()].copy_from_slice(words);
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub fn put_body(
        options: &mut [u64],
        layout: &Layout,
        content_type: &'static str,
        body: &'static [u8],
        static_bytes: StaticBytesVtable,
    ) {
        let bytes = RawBytes {
            vtable: static_bytes.0,
            ptr: body.as_ptr() as usize,
            len: body.len(),
            data: 0,
        };
        put_raw_body(options, layout, content_type, bytes);
    }

    fn put_raw_body(options: &mut [u64], layout: &Layout, content_type: &'static str, body: RawBytes) {
        let text = [0, content_type.as_ptr() as usize, content_type.len()];
        put_words(options, layout.content_type, &text.map(|word| word as u64));
        put_words(options, layout.body, &body.words());
    }

    pub fn defaults(layout: &Layout) -> Options {
        layout.defaults.clone()
    }

    pub(crate) fn fill(
        layout: &Layout,
        anonymous: bool,
        content_type: &'static str,
        body: Option<RawBytes>,
        headers: &[[usize; 6]],
    ) -> Options {
        let mut options = defaults(layout);
        if anonymous {
            put_bytes(&mut options, layout.flags, &[1, 0, 0, 0, 1, 1]);
        }
        if let Some(body) = body {
            put_raw_body(&mut options, layout, content_type, body);
        }
        if !headers.is_empty() {
            let list = [headers.len(), headers.as_ptr() as usize, headers.len()];
            put_words(&mut options, layout.headers, &list.map(|word| word as u64));
        }
        options
    }

    // Bytes is {vtable, ptr, len, data}; its vtable drop is at +0x20.
    pub unsafe fn take_bytes(bytes: *mut u64) -> String {
        let [vtable, ptr, len, data] = [*bytes, *bytes.add(1), *bytes.add(2), *bytes.add(3)].map(|word| word as usize);
        let text = String::from_utf8_lossy(std::slice::from_raw_parts(ptr as *const u8, len)).into_owned();
        let drop: extern "C-unwind" fn(usize, usize, usize) = std::mem::transmute(*((vtable + 0x20) as *const usize));
        drop(data, ptr, len);
        text
    }

    // send_bytes output: -1 Ok with the Bytes and status at the reply offsets, else an Error.
    unsafe fn finish(native: &Native, layout: &Layout, out: &mut [u64; 16]) -> Result<Response, String> {
        let words = out.as_mut_ptr();
        if out[0] == OK {
            let status = *words.cast::<u8>().add(native.reply.status).cast::<u16>();
            let text = take_bytes(words.add(native.reply.bytes / 8));
            return Ok(Response {
                status,
                headers: Default::default(),
                text,
                bytes: Vec::new(),
            });
        }
        let tag = out[0];
        let status = match tag {
            0 | 1 | 3 => Some(*words.cast::<u8>().add(0x70).cast::<u16>()),
            4 | 5 => Some(400),
            6 | 8 => Some(401),
            7 => Some(429),
            _ => None,
        };
        let mut text = String::new();
        if matches!(tag, 0 | 1 | 3) {
            let mut body = [0u64; 13];
            let options = defaults(layout);
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                native.body,
                body.as_mut_ptr().cast(),
                [words.add(5) as usize, options.as_ptr() as usize, 0, 0, 0, 0, 0, 0],
            );
            #[cfg(not(target_arch = "aarch64"))]
            {
                let build: extern "C-unwind" fn(*mut u64, *const u64, *const u64) = std::mem::transmute(native.body);
                build(body.as_mut_ptr(), words.add(5), options.as_ptr());
            }
            if body[0] == OK && body[1] == 1 {
                text = take_bytes(body.as_mut_ptr().add(2));
            }
        }
        let drop: extern "C-unwind" fn(*mut u64) = std::mem::transmute(native.error_drop);
        drop(words);
        match status {
            Some(status) => Ok(Response {
                status,
                headers: Default::default(),
                text,
                bytes: Vec::new(),
            }),
            None => Err(format!("request failed (error {tag})")),
        }
    }

    unsafe fn drop_future(future: &mut Option<[usize; 2]>) {
        if let Some(future) = future.take() {
            let native = NATIVE.get().and_then(|native| native.as_ref().ok()).unwrap();
            let drop: extern "C-unwind" fn(*const [usize; 2]) = std::mem::transmute(native.box_drop);
            drop(&future);
        }
    }

    // Runs a reply handler on Phoenix's executor. A panic in it ends there and
    // never unwinds into Phoenix.
    pub(super) fn settle(done: Option<Done>, result: Result<Response, String>) {
        let Some(done) = done else { return };
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| done(result))).is_err() {
            log("rest: a reply handler panicked, its reply is dropped");
        }
    }

    unsafe extern "C-unwind" fn poll_request(data: *mut Request, cx: *mut c_void) -> u8 {
        let request = &mut *data;
        let Some(Ok(native)) = NATIVE.get() else { return 0 };
        let future = match request.future {
            Some(future) => future,
            None => {
                let core = CORE.load(Ordering::Acquire);
                let client = core + native.token.client;
                if *((*(client as *const usize) + native.token.no_token) as *const u8) == 0xff {
                    settle(request.done.take(), Err("not signed in".to_owned()));
                    return 0;
                }
                let mut future = [0usize; 2];
                let method = request.method.as_mut_ptr() as usize;
                let route = request.route.as_ptr() as usize;
                let len = request.route.len();
                let options = request.options.as_ptr() as usize;
                #[cfg(target_os = "linux")]
                {
                    // SAFETY: the Linux locator verifies the indirect return and
                    // the six request inputs. The third output word is a typed
                    // response projection, which the raw response poll does not use.
                    let send: extern "C-unwind" fn(*mut [usize; 3], usize, usize, usize, usize, usize, usize) =
                        std::mem::transmute(native.send_bytes);
                    let mut returned = [0; 3];
                    send(&mut returned, client, method, route, len, 0, options);
                    future.copy_from_slice(&returned[..2]);
                }
                #[cfg(not(target_os = "linux"))]
                {
                    eq_call_fat(client, method, route, len, 0, options, native.send_bytes, &mut future);
                    if let Some(vtable) = native.send_vtable {
                        future[1] = vtable;
                    }
                }
                request.future = Some(future);
                future
            }
        };
        let mut out = [0u64; 16];
        #[cfg(target_arch = "aarch64")]
        {
            let poll = *((future[1] + 0x18) as *const usize);
            arm64::call_sret(
                poll,
                out.as_mut_ptr().cast(),
                [future[0], cx as usize, 0, 0, 0, 0, 0, 0],
            );
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            let poll: extern "C-unwind" fn(*mut u64, usize, *mut c_void) =
                std::mem::transmute(*((future[1] + 0x18) as *const usize));
            poll(out.as_mut_ptr(), future[0], cx);
        }
        if out[0] == PENDING {
            return 1;
        }
        let result = finish(native, request.layout, &mut out);
        if FIRST_ANSWER.set(()).is_ok() {
            log(&match &result {
                Ok(response) => format!(
                    "rest: first answer {} with {} bytes",
                    response.status,
                    response.text.len()
                ),
                Err(err) => format!("rest: first answer failed: {err}"),
            });
        }
        drop_future(&mut request.future);
        settle(request.done.take(), result);
        0
    }

    unsafe extern "C-unwind" fn drop_request(data: *mut Request) {
        let mut request = Box::from_raw(data);
        drop_future(&mut request.future);
        settle(request.done.take(), Err("the request was cancelled".to_owned()));
    }

    // Clone gets a pointer to the data word, drop, into_vec and into_mut get the word itself.
    unsafe extern "C" fn clone_body(data: *const *const Body, ptr: usize, len: usize) -> RawBytes {
        let body = *data;
        Arc::increment_strong_count(body);
        RawBytes {
            vtable: (*body).vtable as *const BodyVtable as usize,
            ptr,
            len,
            data: body as usize,
        }
    }

    unsafe extern "C" fn drop_body(data: *const Body, _: usize, _: usize) {
        Arc::decrement_strong_count(data);
    }

    unsafe extern "C-unwind" fn into_vec_body(data: *const Body, ptr: usize, len: usize) -> HostVec {
        let copy: unsafe extern "C-unwind" fn(*const Body, usize, usize) -> HostVec =
            std::mem::transmute((*data).vtable.static_into_vec);
        let vec = copy(data, ptr, len);
        drop_body(data, ptr, len);
        vec
    }

    unsafe extern "C-unwind" fn into_mut_body(data: *const Body, ptr: usize, len: usize) -> HostBytesMut {
        let copy: unsafe extern "C-unwind" fn(*const Body, usize, usize) -> HostBytesMut =
            std::mem::transmute((*data).vtable.static_into_mut);
        let bytes = copy(data, ptr, len);
        drop_body(data, ptr, len);
        bytes
    }

    #[cfg(windows)]
    unsafe extern "C-unwind" fn poll_fetch(data: *mut Fetch, cx: *mut c_void) -> u8 {
        let fetch = &mut *data;
        let (Some(Ok(native)), Some(Ok(external))) = (NATIVE.get(), EXTERNAL.get()) else {
            return 0;
        };
        let future = match fetch.future {
            Some(future) => future,
            None => {
                let mut request = [0u64; HTTP_REQUEST];
                let new: extern "C-unwind" fn(*mut u64) -> *mut u64 = std::mem::transmute(external.header_map);
                new(request.as_mut_ptr());
                let insert: extern "C-unwind" fn(*mut u64, *const u8, usize, *const u8, usize) =
                    std::mem::transmute(external.insert);
                for (name, value) in &fetch.headers {
                    insert(
                        request.as_mut_ptr(),
                        name.as_ptr(),
                        name.len(),
                        value.as_ptr(),
                        value.len(),
                    );
                }
                // Phoenix frees the URL, so it has to come from Phoenix's allocator.
                let transport_error: extern "C-unwind" fn(*mut u64, *const u8, usize) -> *mut u64 =
                    std::mem::transmute(external.transport_error);
                let mut error = [0u64; 4];
                transport_error(error.as_mut_ptr(), fetch.url.as_ptr(), fetch.url.len());
                put_words(&mut request, 0x98, &error[..3]);
                // The rest of Phoenix's default request: no timeouts, and the flag at +0x13a set.
                put_words(&mut request, 0xb8, &[0xffff_ffff]);
                put_words(&mut request, 0xc8, &[0xffff_ffff]);
                put_words(&mut request, 0x138, &[1 << 16]);
                put_words(&mut request, 0xd0, &[fetch.method, 0, 0]);
                if let Some(bytes) = fetch.body.take() {
                    let body = SharedBody::new(bytes, native.static_bytes.body_vtable()).into_bytes();
                    put_words(&mut request, 0x60, &[1]);
                    put_words(&mut request, 0x68, &body.words());
                }
                let mut future = [0usize; 2];
                let request = request.as_mut_ptr() as usize;
                eq_call_fat(fetch.client, request, 0, 0, 0, 0, external.execute, &mut future);
                fetch.future = Some(future);
                future
            }
        };
        let mut out = [0u64; 16];
        #[cfg(target_arch = "aarch64")]
        {
            let poll = *((future[1] + 0x18) as *const usize);
            arm64::call_sret(
                poll,
                out.as_mut_ptr().cast(),
                [future[0], cx as usize, 0, 0, 0, 0, 0, 0],
            );
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            let poll: extern "C-unwind" fn(*mut u64, usize, *mut c_void) =
                std::mem::transmute(*((future[1] + 0x18) as *const usize));
            poll(out.as_mut_ptr(), future[0], cx);
        }
        if out[0] == PENDING {
            return 1;
        }
        drop_future(&mut fetch.future);
        // Transport output: -1 an error at +8, leaked since its drop is not located. Else
        // HeaderMap +0, body Vec cap +0x60, ptr +0x68, len +0x70, status +0x78.
        let result = if out[0] == u64::MAX {
            Err("the request failed".to_owned())
        } else {
            const BODY_LIMIT: usize = 32 << 20;
            let body = (out[14] as usize <= BODY_LIMIT)
                .then(|| std::slice::from_raw_parts(out[13] as *const u8, out[14] as usize).to_vec());
            let status = out[15] as u16;
            let headers = read_header_map(external, out.as_ptr());
            let drop: extern "C-unwind" fn(*mut u64) = std::mem::transmute(external.response_drop);
            drop(out.as_mut_ptr());
            match body {
                Some(bytes) => Ok(Response {
                    status,
                    headers,
                    text: String::from_utf8_lossy(&bytes).into_owned(),
                    bytes,
                }),
                None => Err(format!("the response is larger than {} MiB", BODY_LIMIT >> 20)),
            }
        };
        settle(fetch.done.take(), result);
        0
    }

    #[cfg(windows)]
    unsafe extern "C-unwind" fn drop_fetch(data: *mut Fetch) {
        let mut fetch = Box::from_raw(data);
        drop_future(&mut fetch.future);
        settle(fetch.done.take(), Err("the request was cancelled".to_owned()));
    }

    fn loaded() -> Option<&'static Native> {
        let &(base, size) = IMAGE.get()?;
        NATIVE
            .get_or_init(|| {
                let image = Image::loaded(base, size);
                let native = resolve(&image);
                image.release_tables();
                crate::utils::sys::release_memory_pressure();
                if let Err(err) = &native {
                    log(&format!("rest: {err}"));
                }
                native
            })
            .as_ref()
            .ok()
    }

    fn method(request: &Value) -> Option<u64> {
        match request["method"].as_str()?.to_ascii_uppercase().as_str() {
            "GET" => Some(1),
            "POST" => Some(2),
            "PUT" => Some(3),
            "DELETE" => Some(4),
            "HEAD" => Some(5),
            "PATCH" => Some(8),
            _ => None,
        }
    }

    // SAFETY: spawn takes a Box<dyn Future> as data and vtable, and its stack arguments are the
    // ones Phoenix's typing.rs caller passes. CORE holds a strong count.
    unsafe fn spawn_future(native: &Native, data: usize, vtable: usize) {
        let core = &CORE;
        let tramp = SPAWN_TRAMP.load(Ordering::Acquire);
        let handle = match native.spawn_args {
            SpawnArgs::LocationFifth => {
                let spawn: extern "C-unwind" fn(*const AtomicUsize, usize, usize, usize, *const Location) -> usize =
                    std::mem::transmute(tramp);
                spawn(core, 0, data, vtable, &LOCATION)
            }
            SpawnArgs::ZeroThenLocation => {
                let spawn: extern "C-unwind" fn(
                    *const AtomicUsize,
                    usize,
                    usize,
                    usize,
                    usize,
                    *const Location,
                ) -> usize = std::mem::transmute(tramp);
                spawn(core, 0, data, vtable, 0, &LOCATION)
            }
        };
        let join_drop: extern "C-unwind" fn(*const usize) = std::mem::transmute(native.join_drop);
        join_drop(&handle);
    }

    pub fn send(request: &Value, anonymous: bool, done: Done) {
        let Some(native) = loaded() else {
            return done(Err("RestAPI is not available on this Discord build".to_owned()));
        };
        let layout = match native.layout() {
            Ok(layout) => layout,
            Err(err) => {
                if REFUSAL_LOGGED.set(()).is_ok() {
                    log(&format!("rest: {err}"));
                }
                return done(Err("RestAPI is not available on this Discord build".to_owned()));
            }
        };
        let core = CORE.load(Ordering::Acquire);
        if core == 0 {
            return done(Err("Discord is not ready yet".to_owned()));
        }
        let Some(method) = method(request) else {
            return done(Err("unsupported method".to_owned()));
        };

        let mut content_type = "";
        let mut body = None;
        if !request["body"].is_null() {
            content_type = "application/json";
            let bytes = request["body"].to_string().into_bytes();
            body = Some(SharedBody::new(bytes, native.static_bytes.body_vtable()));
        }
        let header_text: Vec<String> = request["headers"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(key, value)| Some([key.clone(), value.as_str()?.to_owned()]))
            .flatten()
            .collect();
        let headers: Vec<[usize; 6]> = header_text
            .chunks(2)
            .map(|pair| {
                let [key, value] = [&pair[0], &pair[1]];
                [
                    key.len(),
                    key.as_ptr() as usize,
                    key.len(),
                    value.len(),
                    value.as_ptr() as usize,
                    value.len(),
                ]
            })
            .collect();
        let options = fill(
            layout,
            anonymous,
            content_type,
            body.as_ref().map(SharedBody::lent),
            &headers,
        );

        let request = Box::into_raw(Box::new(Request {
            method: [method, 0, 0],
            route: request["path"].as_str().unwrap_or_default().to_owned(),
            options,
            layout,
            _content_type: content_type,
            _headers: headers,
            _header_text: header_text,
            _body: body,
            future: None,
            done: Some(done),
        }));
        unsafe { spawn_future(native, request as usize, &FUTURE_VTABLE as *const FutureVtable as usize) };
    }

    #[cfg(windows)]
    pub fn external(request: &Value, body: Option<(Vec<u8>, &'static str)>, done: Done) {
        let Some(native) = loaded() else {
            return done(Err("RestAPI is not available on this Discord build".to_owned()));
        };
        let external = EXTERNAL.get_or_init(|| {
            let external = IMAGE
                .get()
                .ok_or_else(|| "host image not found".to_owned())
                .and_then(|&(base, size)| {
                    let image = Image::loaded(base, size);
                    let res = resolve_external(&image, native.box_drop);
                    image.release_tables();
                    crate::utils::sys::release_memory_pressure();
                    if res.is_ok() {
                        crate::save_delayed_answers(image);
                    }
                    res
                });
            if let Err(err) = &external {
                log(&format!("rest: {err}"));
            }
            external
        });
        if external.is_err() {
            return done(Err("RestAPI is not available on this Discord build".to_owned()));
        }
        let core = CORE.load(Ordering::Acquire);
        if core == 0 {
            return done(Err("Discord is not ready yet".to_owned()));
        }
        let Some(method) = method(request) else {
            return done(Err("unsupported method".to_owned()));
        };
        let mut headers: Vec<(String, String)> = request["headers"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
            .collect();
        // GitHub's API refuses requests without a User-Agent.
        let content_type = body.as_ref().map(|&(_, kind)| ("Content-Type", kind));
        for (name, value) in [("User-Agent", "Kittycord")].into_iter().chain(content_type) {
            if !headers.iter().any(|(key, _)| key.eq_ignore_ascii_case(name)) {
                headers.push((name.to_owned(), value.to_owned()));
            }
        }
        let fetch = Box::into_raw(Box::new(Fetch {
            client: core + native.token.client,
            method,
            url: request["path"].as_str().unwrap_or_default().to_owned(),
            headers,
            body: body.map(|(bytes, _)| bytes),
            future: None,
            done: Some(done),
        }));
        unsafe {
            spawn_future(
                native,
                fetch as usize,
                &FETCH_VTABLE as *const FutureVtable<Fetch> as usize,
            )
        };
    }

    #[cfg(test)]
    mod body_tests {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, OnceLock, Weak};

        use super::{
            Body, BodyVtable, HostBytesMut, HostVec, Layout, RawBytes, Request, SharedBody, body_vtable, drop_request,
        };

        type CloneFn = unsafe extern "C" fn(*const usize, usize, usize) -> RawBytes;
        type DropFn = unsafe extern "C" fn(usize, usize, usize);
        type IntoVecFn = unsafe extern "C-unwind" fn(usize, usize, usize) -> HostVec;
        type IntoMutFn = unsafe extern "C-unwind" fn(usize, usize, usize) -> HostBytesMut;

        unsafe extern "C-unwind" fn copy_into_vec(_: *const Body, ptr: usize, len: usize) -> HostVec {
            let source_alive = DROPPED.with(|dropped| dropped.get()) == DROPPED_WHEN_SHARED.with(|shared| shared.get());
            let source = if source_alive {
                std::slice::from_raw_parts(ptr as *const u8, len)
            } else {
                &[]
            };
            let copy = std::mem::ManuallyDrop::new(source.to_vec());
            HostVec([copy.capacity(), copy.as_ptr() as usize, copy.len()])
        }

        unsafe extern "C-unwind" fn copy_into_mut(_: *const Body, ptr: usize, len: usize) -> HostBytesMut {
            let HostVec([capacity, ptr, len]) = copy_into_vec(std::ptr::null(), ptr, len);
            HostBytesMut([ptr, len, capacity, 0x5150])
        }

        fn copied(capacity: usize, ptr: usize, len: usize) -> Vec<u8> {
            // SAFETY: the parts come from a Vec the copy helpers above leaked.
            unsafe { Vec::from_raw_parts(ptr as *mut u8, len, capacity) }
        }

        fn vtable() -> &'static BodyVtable {
            static VTABLE: OnceLock<BodyVtable> = OnceLock::new();
            VTABLE.get_or_init(|| {
                body_vtable([
                    copy_into_vec as *const () as usize,
                    copy_into_mut as *const () as usize,
                    0,
                ])
            })
        }

        fn entry(bytes: RawBytes, at: usize) -> usize {
            // SAFETY: a RawBytes made here points at a BodyVtable, whose first five words are Phoenix's view.
            unsafe { (*(bytes.vtable as *const [usize; 5]))[at] }
        }

        thread_local! {
            static DROPPED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
            static DROPPED_WHEN_SHARED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        }

        impl Drop for Body {
            fn drop(&mut self) {
                DROPPED.with(|dropped| dropped.set(dropped.get() + 1));
            }
        }

        struct Watch {
            body: Weak<Body>,
            dropped_before: usize,
        }

        impl Watch {
            fn holds(&self, references: usize, drops: usize) {
                assert_eq!(self.body.strong_count(), references, "counted references");
                assert_eq!(
                    DROPPED.with(|dropped| dropped.get()) - self.dropped_before,
                    drops,
                    "payload drops"
                );
            }
        }

        fn shared(text: &[u8]) -> (SharedBody, Watch) {
            let body = SharedBody::new(text.to_vec(), vtable());
            let dropped_before = DROPPED.with(|dropped| dropped.get());
            DROPPED_WHEN_SHARED.with(|shared| shared.set(dropped_before));
            let watch = Watch {
                body: Arc::downgrade(&body.0),
                dropped_before,
            };
            (body, watch)
        }

        fn phoenix_clone(bytes: RawBytes) -> RawBytes {
            // SAFETY: entry 0 is clone_body and the data word points at a live Body.
            unsafe {
                let clone: CloneFn = std::mem::transmute(entry(bytes, 0));
                clone(&bytes.data, bytes.ptr, bytes.len)
            }
        }

        fn phoenix_drop(bytes: RawBytes) {
            // SAFETY: entry 4 is drop_body and the Bytes holds one counted reference.
            unsafe {
                let drop: DropFn = std::mem::transmute(entry(bytes, 4));
                drop(bytes.data, bytes.ptr, bytes.len);
            }
        }

        fn read(bytes: RawBytes) -> Vec<u8> {
            // SAFETY: the caller checked a counted reference is still held, so the bytes are alive.
            unsafe { std::slice::from_raw_parts(bytes.ptr as *const u8, bytes.len).to_vec() }
        }

        #[test]
        fn a_body_and_its_clone_free_the_payload_once_whichever_is_dropped_last() {
            let text = br#"{"timestamp":7}"#;
            for owner_first in [true, false] {
                let (body, watch) = shared(text);
                let lent = body.lent();
                assert_eq!(lent.vtable, vtable() as *const BodyVtable as usize);
                let clone = phoenix_clone(lent);
                assert_eq!(clone, lent);
                watch.holds(2, 0);
                if owner_first {
                    drop(body);
                    watch.holds(1, 0);
                    assert_eq!(read(clone), text);
                    phoenix_drop(clone);
                } else {
                    phoenix_drop(clone);
                    watch.holds(1, 0);
                    assert_eq!(read(lent), text);
                    drop(body);
                }
                watch.holds(0, 1);
            }
        }

        #[test]
        fn a_body_phoenix_turns_into_a_vec_or_bytes_mut_is_copied_and_its_reference_released() {
            let text = br#"{"timestamp":7}"#;
            let (body, watch) = shared(text);
            let into_vec = phoenix_clone(body.lent());
            let into_mut = phoenix_clone(body.lent());
            watch.holds(3, 0);
            // SAFETY: entry 1 is into_vec_body and the Bytes holds one counted reference, which it consumes.
            let HostVec([capacity, ptr, len]) = unsafe {
                let into: IntoVecFn = std::mem::transmute(entry(into_vec, 1));
                into(into_vec.data, into_vec.ptr, into_vec.len)
            };
            assert_ne!(ptr, into_vec.ptr);
            assert_eq!(copied(capacity, ptr, len), text);
            watch.holds(2, 0);
            // SAFETY: entry 2 is into_mut_body and the Bytes holds one counted reference, which it consumes.
            let HostBytesMut([ptr, len, capacity, data]) = unsafe {
                let into: IntoMutFn = std::mem::transmute(entry(into_mut, 2));
                into(into_mut.data, into_mut.ptr, into_mut.len)
            };
            assert_eq!(data, 0x5150);
            assert_eq!(copied(capacity, ptr, len), text);
            watch.holds(1, 0);
            drop(body);
            watch.holds(0, 1);
        }

        #[test]
        fn turning_the_last_reference_into_a_vec_or_bytes_mut_copies_before_it_frees() {
            let text = br#"{"id":"390884143749136386","username":"prism"}"#;
            let (body, watch) = shared(text);
            let last = body.into_bytes();
            watch.holds(1, 0);
            // SAFETY: entry 1 is into_vec_body and the Bytes holds the last counted reference, which it consumes.
            let HostVec([capacity, ptr, len]) = unsafe {
                let into: IntoVecFn = std::mem::transmute(entry(last, 1));
                into(last.data, last.ptr, last.len)
            };
            assert_eq!(copied(capacity, ptr, len), text);
            watch.holds(0, 1);

            let (body, watch) = shared(text);
            let last = body.into_bytes();
            // SAFETY: entry 2 is into_mut_body and the Bytes holds the last counted reference, which it consumes.
            let HostBytesMut([ptr, len, capacity, _]) = unsafe {
                let into: IntoMutFn = std::mem::transmute(entry(last, 2));
                into(last.data, last.ptr, last.len)
            };
            assert_eq!(copied(capacity, ptr, len), text);
            watch.holds(0, 1);
        }

        #[test]
        fn a_body_with_no_clone_is_freed_with_its_owner() {
            let (body, watch) = shared(b"{}");
            watch.holds(1, 0);
            drop(body);
            watch.holds(0, 1);
        }

        #[test]
        fn a_body_handed_to_phoenix_is_freed_by_phoenixs_last_drop_in_either_order() {
            for handed_first in [true, false] {
                let (body, watch) = shared(br#"{"username":"prism"}"#);
                let owned = body.into_bytes();
                let clone = phoenix_clone(owned);
                watch.holds(2, 0);
                let [first, last] = if handed_first { [owned, clone] } else { [clone, owned] };
                phoenix_drop(first);
                watch.holds(1, 0);
                phoenix_drop(last);
                watch.holds(0, 1);
            }
        }

        #[test]
        fn a_request_keeps_its_body_until_phoenix_drops_it_and_its_clones_are_gone() {
            static LAYOUT: OnceLock<Layout> = OnceLock::new();
            let layout = LAYOUT.get_or_init(|| Layout {
                size: 0,
                defaults: Vec::new(),
                parts_content_type: None,
                content_type: 0,
                body: 0,
                headers: 0,
                flags: 0,
            });
            let text = br#"{"content":"made-up message"}"#;
            for clones in [0, 2] {
                let (body, watch) = shared(text);
                let lent = body.lent();
                let cloned: Vec<RawBytes> = (0..clones).map(|_| phoenix_clone(lent)).collect();
                let settled = Arc::new(AtomicBool::new(false));
                let seen = settled.clone();
                let request = Box::into_raw(Box::new(Request {
                    method: [2, 0, 0],
                    route: "/channels/1/messages".to_owned(),
                    options: Vec::new(),
                    layout,
                    _content_type: "application/json",
                    _headers: Vec::new(),
                    _header_text: Vec::new(),
                    _body: Some(body),
                    future: None,
                    done: Some(Box::new(move |result| {
                        assert_eq!(result.err().as_deref(), Some("the request was cancelled"));
                        seen.store(true, std::sync::atomic::Ordering::Release);
                    })),
                }));
                watch.holds(1 + clones, 0);
                assert_eq!(read(lent), text);
                // SAFETY: the request was boxed here and never handed to Phoenix, so this is its only drop.
                unsafe { drop_request(request) };
                assert!(settled.load(std::sync::atomic::Ordering::Acquire));
                watch.holds(clones, usize::from(clones == 0));
                for (left, clone) in cloned.into_iter().enumerate().rev() {
                    phoenix_drop(clone);
                    watch.holds(left, usize::from(left == 0));
                }
                watch.holds(0, 1);
            }
        }
    }
}

#[cfg(test)]
mod external_url_tests {
    use crate::api::local_net::LOOPBACK_HTTP_CASES;

    #[test]
    fn plain_http_reaches_only_loopback_hosts() {
        for &(url, expected) in LOOPBACK_HTTP_CASES {
            assert_eq!(super::is_allowed_external_url(url), expected, "{url}");
        }
        assert!(super::is_allowed_external_url("https://example.com/"));
    }
}

#[cfg(all(test, any(windows, target_os = "macos")))]
mod tests {
    #[test]
    fn a_reply_handler_that_panics_does_not_unwind_into_its_caller() {
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen = ran.clone();
        super::native::settle(
            Some(Box::new(move |_| {
                seen.store(true, std::sync::atomic::Ordering::Release);
                panic!("made-up handler failure");
            })),
            Err("the request failed".to_owned()),
        );
        assert!(ran.load(std::sync::atomic::Ordering::Acquire));
        super::native::settle(None, Err("the request failed".to_owned()));
    }

    #[test]
    fn take_bytes_hands_the_data_word_itself_to_the_vtable_drop() {
        static DROPPED: std::sync::Mutex<Vec<[usize; 3]>> = std::sync::Mutex::new(Vec::new());
        extern "C-unwind" fn record(data: usize, ptr: usize, len: usize) {
            DROPPED.lock().unwrap().push([data, ptr, len]);
        }
        let vtable = [0, 0, 0, 0, record as *const () as usize];
        let text = b"{\"id\":\"390884143749136386\",\"username\":\"prism\"}";
        let mut bytes = [vtable.as_ptr() as u64, text.as_ptr() as u64, text.len() as u64, 0x5150];
        // SAFETY: the Bytes points at a live slice and its vtable drop only records its arguments.
        let taken = unsafe { super::native::take_bytes(bytes.as_mut_ptr()) };
        assert_eq!(taken.as_bytes(), text);
        assert_eq!(*DROPPED.lock().unwrap(), [[0x5150, text.as_ptr() as usize, text.len()]]);
    }

    #[cfg(windows)]
    use std::ffi::c_void;

    use iced_x86::{Instruction, Register};

    use super::native::{Defaults, DefaultsError, Field, Layout, LayoutError, Shape};
    #[cfg(windows)]
    use crate::utils::image::Image;
    use crate::utils::pins::{Count, Offset, Pins, Size};

    #[cfg(windows)]
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn VirtualAlloc(addr: *const c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
    }

    // Copies the sections to their RVAs at the preferred base, so absolute
    // pointers in the image are right without applying relocations.
    #[cfg(windows)]
    fn map(path: &std::path::Path) -> Image {
        let file = std::fs::read(path).unwrap();
        let read = |at: usize, len: usize| {
            u64::from_le_bytes(file[at..at + 8].try_into().unwrap()) & (u64::MAX >> (64 - 8 * len))
        };
        let pe = read(0x3c, 4) as usize;
        let (base, size) = (read(pe + 0x30, 8) as usize, read(pe + 0x50, 4) as usize);
        // SAFETY: a fresh allocation at the image's preferred base.
        let mapped = unsafe { VirtualAlloc(base as *const c_void, size, 0x3000, 0x04) } as usize;
        assert_eq!(mapped, base, "the preferred base is taken in this process");
        let copy = |to: usize, from: usize, len: usize| {
            // SAFETY: to..to + len lies inside the allocation, from..from + len inside the file.
            unsafe { std::ptr::copy_nonoverlapping(file[from..from + len].as_ptr(), (base + to) as *mut u8, len) };
        };
        copy(0, 0, read(pe + 0x54, 4) as usize);
        let sections = pe + 0x18 + read(pe + 0x14, 2) as usize;
        for i in 0..read(pe + 6, 2) as usize {
            let at = sections + i * 40;
            let len = (read(at + 0x10, 4) as usize).min(read(at + 8, 4) as usize);
            copy(read(at + 0xc, 4) as usize, read(at + 0x14, 4) as usize, len);
        }
        Image::loaded(base, size)
    }

    #[test]
    fn spawn_reads_no_argument_past_the_six_its_detour_forwards() {
        use crate::utils::arguments::{Refusal, forwards};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let [spawn, _] = super::native::spawn(&image).unwrap();
            let checked = forwards(&image, spawn, 6);
            assert!(
                matches!(checked, Ok(()) | Err(Refusal::Fewer { .. })),
                "{variable}: {checked:?}"
            );
        }
    }

    #[test]
    fn locates_rest_functions() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let [spawn, join_drop] = super::native::spawn(&image).unwrap();
            let native = super::native::resolve(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            assert_eq!(native.join_drop, join_drop);
            if let Err(err) = native.layout() {
                panic!("{variable}: {err}");
            }
            let mut pins = Pins::open(&image, "rest.native");
            pins.address("spawn", spawn);
            pins.address("join_drop", join_drop);
            pins.address("send_bytes", native.send_bytes);
            pins.address("box_drop", native.box_drop);
            pins.address("error_drop", native.error_drop);
            pins.address("body", native.body);
            pins.address("static_bytes", native.static_bytes.address());
            let token = super::native::token_field(&image).unwrap();
            pins.pin("token.client_offset", Offset(token.client));
            pins.pin("token.no_token_offset", Offset(token.no_token));
            pins.pin("reply.bytes_offset", Offset(native.reply.bytes));
            pins.pin("reply.status_offset", Offset(native.reply.status));
            if !image.arm64 {
                assert_eq!(native.spawn_args, super::native::SpawnArgs::ZeroThenLocation);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn locates_external_functions() {
        let Some((_memory, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_PE") else {
            return;
        };
        let native = super::native::resolve(&image).unwrap();
        let external = super::native::resolve_external(&image, native.box_drop).unwrap();
        let mut pins = Pins::open(&image, "rest.external");
        pins.address("execute", external.execute);
        pins.address("header_map", external.header_map);
        pins.address("insert", external.insert);
        pins.address("transport_error", external.transport_error);
        pins.address("response_drop", external.response_drop);
        pins.address("header_iter", external.header_iter);
        pins.address("header_next", external.header_next);
        pins.address("header_name", external.header_name);
    }

    #[test]
    fn locates_the_request_options_and_phoenixs_defaults_for_them() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let routes: Vec<usize> = image
                .find(b"/users/@me/saved-messages")
                .into_iter()
                .flat_map(|at| image.lea_refs(at))
                .collect();
            let (_, layout) =
                super::native::request_options(&image, &routes).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let layout = layout.unwrap_or_else(|err| panic!("{variable}: {err}"));
            let defaults = super::native::saved_messages_defaults(&image, &routes, layout.size).unwrap();
            let mut pins = Pins::open(&image, "rest.options");
            pins.pin("size", Size(layout.size));
            pins.pin("content_type_offset", Offset(layout.content_type));
            pins.pin("parts_content_type_offset", layout.parts_content_type.map(Offset));
            pins.pin("body_offset", Offset(layout.body));
            pins.pin("headers_offset", Offset(layout.headers));
            pins.pin("flags_offset", Offset(layout.flags));
            pins.address("defaults.start", defaults.stores.start);
            pins.address("defaults.call", defaults.stores.end);
            let written: Vec<(usize, u8)> = defaults.written().collect();
            pins.pin("defaults.written_bytes", Count(written.len()));
            let twos: Vec<usize> = written
                .iter()
                .filter(|&&(at, byte)| at > layout.flags && byte == 2)
                .map(|&(at, _)| at)
                .collect();
            let [idempotent_retries] = twos[..] else {
                panic!("{variable}: the idempotent retry limit is not the one 2 past the flags: {twos:x?}");
            };
            pins.pin("defaults.idempotent_retries_offset", Offset(idempotent_retries));
            let filled: Vec<u8> = super::native::defaults(&layout)
                .iter()
                .flat_map(|word| word.to_le_bytes())
                .collect();
            assert_eq!(filled[idempotent_retries], 2, "Phoenix's own retry limit is kept");
            let bytes: std::collections::BTreeMap<usize, u8> = written.iter().copied().collect();
            let value = |at: usize, len: usize| -> Option<u64> {
                (at..at + len)
                    .rev()
                    .try_fold(0u64, |value, at| Some(value << 8 | u64::from(*bytes.get(&at)?)))
            };
            let (mut unset_qwords, mut unset_dwords, mut eights, mut tags, mut others) =
                (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
            for qword in (0..layout.size).step_by(8) {
                match value(qword, 8) {
                    Some(u64::MAX) => unset_qwords.push(Offset(qword)),
                    Some(8) => eights.push(Offset(qword)),
                    Some(2) => tags.push(qword),
                    _ => {
                        for dword in [qword, qword + 4] {
                            if value(dword, 4) == Some(0xffff_ffff) {
                                unset_dwords.push(Offset(dword));
                            } else {
                                others.extend((dword..dword + 4).filter_map(|at| Some((at, *bytes.get(&at)?))));
                            }
                        }
                    }
                }
            }
            let [tag] = tags[..] else {
                panic!("{variable}: the defaults do not hold one qword tag of 2: {tags:x?}");
            };
            let unexplained: Vec<(usize, u8)> = others
                .into_iter()
                .filter(|&(at, byte)| byte != 0 && at != idempotent_retries)
                .collect();
            assert_eq!(unexplained, [], "{variable}: every other written byte is 0");
            pins.pin("defaults.tag_offset", Offset(tag));
            pins.list("defaults.unset_qword_offsets", unset_qwords);
            pins.list("defaults.unset_dword_offsets", unset_dwords);
            pins.list("defaults.eight_qword_offsets", eights);
        }
    }

    const WIN64: &[Register] = &[Register::RCX, Register::RDX, Register::R8, Register::R9];
    const SYSV: &[Register] = &[
        Register::RDI,
        Register::RSI,
        Register::RDX,
        Register::RCX,
        Register::R8,
        Register::R9,
    ];

    // ASM: xor eax, eax
    const XOR_EAX: &[u8] = &[0x31, 0xc0];
    // ASM: mov byte ptr [r10+0x328], al
    const OTHER_BASE: &[u8] = &[0x41, 0x88, 0x82, 0x28, 0x03, 0x00, 0x00];
    // ASM: lea rdx, [rbp-0x50]
    const LEA_RDX: &[u8] = &[0x48, 0x8d, 0x55, 0xb0];
    // ASM: lea rsi, [rbp-0x50]
    const LEA_RSI: &[u8] = &[0x48, 0x8d, 0x75, 0xb0];
    // ASM: mov qword ptr [rdx], 2
    const TAG: &[u8] = &[0x48, 0xc7, 0x02, 0x02, 0x00, 0x00, 0x00];
    // ASM: mov qword ptr [rsi], 2
    const TAG_RSI: &[u8] = &[0x48, 0xc7, 0x06, 0x02, 0x00, 0x00, 0x00];
    // ASM: push 8 then pop rcx then mov [rdx+0xd8], rcx
    const LIST: &[u8] = &[0x6a, 0x08, 0x59, 0x48, 0x89, 0x8a, 0xd8, 0x00, 0x00, 0x00];
    // ASM: xorps xmm0, xmm0 then movups [rdx+0xe0], xmm0
    const ZEROED: &[u8] = &[0x0f, 0x57, 0xc0, 0x0f, 0x11, 0x82, 0xe0, 0x00, 0x00, 0x00];
    // ASM: or qword ptr [rdx+0x178], -1
    const CONTENT_TYPE_NONE: &[u8] = &[0x48, 0x83, 0x8a, 0x78, 0x01, 0x00, 0x00, 0xff];
    // ASM: or qword ptr [rdx+0x1b0], -1
    const PARTS_NONE: &[u8] = &[0x48, 0x83, 0x8a, 0xb0, 0x01, 0x00, 0x00, 0xff];
    // ASM: or qword ptr [rdx+0x1f8], -1
    const HEADERS_NONE: &[u8] = &[0x48, 0x83, 0x8a, 0xf8, 0x01, 0x00, 0x00, 0xff];
    // ASM: or dword ptr [rdx+0x218], -1
    const DWORD_NONE: &[u8] = &[0x83, 0x8a, 0x18, 0x02, 0x00, 0x00, 0xff];
    // ASM: mov [rdx+0x280], al
    const FLAGS_280: &[u8] = &[0x88, 0x82, 0x80, 0x02, 0x00, 0x00];
    // ASM: mov [rdx+0x288], al
    const FLAGS_288: &[u8] = &[0x88, 0x82, 0x88, 0x02, 0x00, 0x00];
    // ASM: mov byte ptr [rdx+0x28c], 2
    const RETRIES: &[u8] = &[0xc6, 0x82, 0x8c, 0x02, 0x00, 0x00, 0x02];
    // ASM: or qword ptr [rdx+0x190], -1
    const BODY_NONE: &[u8] = &[0x48, 0x83, 0x8a, 0x90, 0x01, 0x00, 0x00, 0xff];
    // ASM: or qword ptr [rdx+0x1b8], -1
    const PARTS_NONE_1B8: &[u8] = &[0x48, 0x83, 0x8a, 0xb8, 0x01, 0x00, 0x00, 0xff];
    // ASM: add qword ptr [rdx+0xd0], 1
    const ADD: &[u8] = &[0x48, 0x83, 0x82, 0xd0, 0x00, 0x00, 0x00, 0x01];
    // ASM: mov [rdx+0xf0], rcx
    const UNSET_RCX: &[u8] = &[0x48, 0x89, 0x8a, 0xf0, 0x00, 0x00, 0x00];
    // ASM: mov rax, rdx then and qword ptr [rax+8], 0
    const SECOND_REGISTER: &[u8] = &[0x48, 0x89, 0xd0, 0x48, 0x83, 0x60, 0x08, 0x00];
    // ASM: mov qword ptr [rbp-0x48], 0
    const THROUGH_FRAME: &[u8] = &[0x48, 0xc7, 0x45, 0xb8, 0x00, 0x00, 0x00, 0x00];
    // ASM: lea rax, [rdx+0x240] then or qword ptr [rax], -1
    const LEA_FROM_BASE: &[u8] = &[0x48, 0x8d, 0x82, 0x40, 0x02, 0x00, 0x00, 0x48, 0x83, 0x08, 0xff];
    // ASM: lea rax, [rbp+0x1f0] then or qword ptr [rax], -1
    const LEA_INSIDE_SLOT: &[u8] = &[0x48, 0x8d, 0x85, 0xf0, 0x01, 0x00, 0x00, 0x48, 0x83, 0x08, 0xff];
    // ASM: add rdx, 8 then and qword ptr [rdx], 0
    const ADD_TO_BASE: &[u8] = &[0x48, 0x83, 0xc2, 0x08, 0x48, 0x83, 0x22, 0x00];
    // ASM: xchg rdx, rax then and qword ptr [rax], 0
    const XCHG_BASE: &[u8] = &[0x48, 0x92, 0x48, 0x83, 0x20, 0x00];
    // ASM: push rdx then pop rax then and qword ptr [rax], 0
    const PUSH_BASE: &[u8] = &[0x52, 0x58, 0x48, 0x83, 0x20, 0x00];
    // ASM: mov rdx, rbx
    const OVERWRITE_BASE: &[u8] = &[0x48, 0x89, 0xda];
    // ASM: lea rbx, [rbp-0x50] then mov qword ptr [rbx], 2
    const FILL_THROUGH_RBX: &[u8] = &[0x48, 0x8d, 0x5d, 0xb0, 0x48, 0xc7, 0x03, 0x02, 0x00, 0x00, 0x00];
    // ASM: mov al, 1 then mov byte ptr [rdx+0x280], al
    const PARTIAL_AL: &[u8] = &[0xb0, 0x01, 0x88, 0x82, 0x80, 0x02, 0x00, 0x00];
    // ASM: mov byte ptr [rdx+0x280], ah
    const FROM_AH: &[u8] = &[0x88, 0xa2, 0x80, 0x02, 0x00, 0x00];
    // ASM: mov ecx, -1 then mov qword ptr [rdx+8], rcx
    const ECX_ALL_ONES: &[u8] = &[0xb9, 0xff, 0xff, 0xff, 0xff, 0x48, 0x89, 0x4a, 0x08];
    // ASM: mov rdx, qword ptr [rbp] then and qword ptr [rdx], 0
    const RELOAD_BASE: &[u8] = &[0x48, 0x8b, 0x55, 0x00, 0x48, 0x83, 0x22, 0x00];
    // ASM: jmp rax
    const JMP_RAX: &[u8] = &[0xff, 0xe0];
    // ASM: call +0
    const CALL: &[u8] = &[0xe8, 0x00, 0x00, 0x00, 0x00];
    // ASM: lea rdx, [rbp-0x50] then mov ecx, 0x290 then mov rdi, rdx then rep movsb
    const COPY_290: &[u8] = &[
        0x48, 0x8d, 0x55, 0xb0, 0xb9, 0x90, 0x02, 0x00, 0x00, 0x48, 0x89, 0xd7, 0xf3, 0xa4,
    ];

    fn decoded(code: &[&[u8]]) -> Vec<Instruction> {
        iced_x86::Decoder::with_ip(64, &code.concat(), 0x1000, iced_x86::DecoderOptions::NONE)
            .into_iter()
            .collect()
    }

    fn run(code: &[&[u8]], size: usize) -> Result<Option<Defaults>, DefaultsError> {
        let mut code = code.to_vec();
        code.push(CALL);
        run_to_its_end(&code, size)
    }

    fn run_to_its_end(code: &[&[u8]], size: usize) -> Result<Option<Defaults>, DefaultsError> {
        let block = decoded(code);
        let lea = block
            .iter()
            .position(|ins| ins.code() == iced_x86::Code::Lea_r64_m)
            .unwrap();
        super::native::emulate(&block, lea, size, WIN64)
    }

    fn located(code: &[&[u8]]) -> Defaults {
        run(code, 0x290).unwrap().unwrap()
    }

    const FILL: [&[u8]; 8] = [
        XOR_EAX,
        LEA_RDX,
        TAG,
        CONTENT_TYPE_NONE,
        PARTS_NONE,
        HEADERS_NONE,
        FLAGS_280,
        RETRIES,
    ];

    fn shape(flags: usize) -> Shape {
        Shape {
            size: 0x290,
            parts_content_type: Some(0x1b0),
            content_type: Some(0x178),
            flags: Some(flags),
            headers: Some(0x1f8),
        }
    }

    #[test]
    fn models_the_stores_of_a_saved_messages_fill() {
        let defaults = located(&[
            XOR_EAX,
            OTHER_BASE,
            LEA_RDX,
            TAG,
            LIST,
            ZEROED,
            CONTENT_TYPE_NONE,
            DWORD_NONE,
            FLAGS_280,
            RETRIES,
        ]);
        let mut expected = vec![(0, 2)];
        expected.extend((1..8).map(|at| (at, 0)));
        expected.push((0xd8, 8));
        expected.extend((0xd9..0xf0).map(|at| (at, 0)));
        expected.extend((0x178..0x180).map(|at| (at, 0xff)));
        expected.extend((0x218..0x21c).map(|at| (at, 0xff)));
        expected.extend([(0x280, 0), (0x28c, 2)]);
        assert_eq!(defaults.written().collect::<Vec<_>>(), expected);
        assert_eq!(defaults.stores, 0x1000..0x1044);
    }

    #[test]
    fn a_block_with_no_store_through_the_slot_is_not_a_fill() {
        assert_eq!(run(&[XOR_EAX, LEA_RDX, OTHER_BASE], 0x290), Ok(None));
    }

    #[test]
    fn a_store_past_the_options_size_refuses() {
        let refused = run(&[LEA_RDX, TAG, RETRIES], 0x28c);
        assert_eq!(
            refused,
            Err(DefaultsError::PastEnd {
                at: 0x100b,
                offset: 0x28c,
                size: 0x28c
            })
        );
        assert_eq!(
            refused.unwrap_err().to_string(),
            "request defaults: the store at 0x100b writes at 0x28c, past the 0x28c byte options"
        );
    }

    #[test]
    fn an_instruction_the_emulation_does_not_know_refuses_with_its_address() {
        let refused = run(&[LEA_RDX, TAG, ADD], 0x290);
        assert_eq!(refused, Err(DefaultsError::UnknownStore { at: 0x100b }));
        assert_eq!(
            LayoutError::Defaults(refused.unwrap_err()).to_string(),
            "request defaults: unknown store at 0x100b"
        );
    }

    #[test]
    fn a_register_the_emulation_does_not_know_refuses_with_its_address() {
        assert_eq!(
            run(&[LEA_RDX, UNSET_RCX], 0x290),
            Err(DefaultsError::UnknownValue { at: 0x1004 })
        );
    }

    #[test]
    fn a_run_with_two_base_registers_refuses() {
        assert_eq!(
            run(&[LEA_RDX, TAG, SECOND_REGISTER], 0x290),
            Err(DefaultsError::TwoBases { at: 0x100e })
        );
        assert_eq!(
            run(&[LEA_RDX, TAG, THROUGH_FRAME], 0x290),
            Err(DefaultsError::TwoBases { at: 0x100b })
        );
    }

    #[test]
    fn a_pointer_made_from_the_options_that_is_not_followed_refuses() {
        for derived in [LEA_FROM_BASE, LEA_INSIDE_SLOT, ADD_TO_BASE, XCHG_BASE, PUSH_BASE] {
            assert_eq!(
                run(&[LEA_RDX, derived], 0x290),
                Err(DefaultsError::Derived { at: 0x1004 }),
                "{derived:02x?}"
            );
        }
        assert_eq!(
            DefaultsError::Derived { at: 0x1004 }.to_string(),
            "request defaults: the instruction at 0x1004 makes a pointer from the options that is not followed"
        );
    }

    #[test]
    fn a_run_that_is_not_handed_on_in_a_call_refuses() {
        assert_eq!(
            run_to_its_end(&[LEA_RDX, TAG, JMP_RAX], 0x290),
            Err(DefaultsError::NotHandedOn { at: 0x100b })
        );
        assert_eq!(
            run_to_its_end(&[LEA_RDX, TAG], 0x290),
            Err(DefaultsError::NotHandedOn { at: 0x1004 })
        );
        assert_eq!(
            run(&[LEA_RDX, TAG, OVERWRITE_BASE], 0x290),
            Err(DefaultsError::NotHandedOn { at: 0x100e })
        );
        assert_eq!(
            run(&[FILL_THROUGH_RBX], 0x290),
            Err(DefaultsError::NotHandedOn { at: 0x100b })
        );
        let jumped = decoded(&[JMP_RAX, XOR_EAX, LEA_RDX, TAG, JMP_RAX, COPY_290]);
        assert_eq!(
            super::native::default_fill(&[jumped], 0x290, WIN64),
            Err(DefaultsError::NotHandedOn { at: 0x100f })
        );
        assert_eq!(
            DefaultsError::NotHandedOn { at: 0x100f }.to_string(),
            "request defaults: the run of stores ends at 0x100f without a call that takes the options"
        );
    }

    #[test]
    fn options_in_rsi_are_handed_on_only_under_the_system_v_abi() {
        let block = decoded(&[LEA_RSI, TAG_RSI, CALL]);
        let found = super::native::emulate(&block, 0, 0x290, SYSV).unwrap().unwrap();
        assert_eq!(found.written().next(), Some((0, 2)));
        assert_eq!(
            super::native::emulate(&block, 0, 0x290, WIN64),
            Err(DefaultsError::NotHandedOn { at: 0x100b })
        );
    }

    #[test]
    fn a_partly_written_register_is_not_a_known_value() {
        assert_eq!(
            run(&[LEA_RDX, XOR_EAX, PARTIAL_AL], 0x290),
            Err(DefaultsError::UnknownValue { at: 0x1008 })
        );
        assert_eq!(
            run(&[LEA_RDX, XOR_EAX, FROM_AH], 0x290),
            Err(DefaultsError::UnknownValue { at: 0x1006 })
        );
    }

    #[test]
    fn a_32_bit_move_clears_the_upper_half() {
        let written: Vec<(usize, u8)> = located(&[LEA_RDX, ECX_ALL_ONES]).written().collect();
        assert_eq!(
            written,
            [
                (8, 0xff),
                (9, 0xff),
                (10, 0xff),
                (11, 0xff),
                (12, 0),
                (13, 0),
                (14, 0),
                (15, 0)
            ]
        );
    }

    #[test]
    fn a_register_that_no_longer_holds_the_options_is_not_a_store() {
        assert_eq!(run(&[LEA_RDX, RELOAD_BASE], 0x290), Ok(None));
    }

    #[test]
    fn a_block_that_takes_the_slot_twice_is_one_fill() {
        let code = decoded(&[JMP_RAX, XOR_EAX, LEA_RDX, TAG, LEA_RDX, TAG, CALL, COPY_290]);
        let defaults = super::native::default_fill(&[code], 0x290, WIN64).unwrap();
        assert_eq!(defaults.stores, 0x1002..0x101a);
    }

    #[test]
    fn finds_the_fill_by_the_copy_of_its_slot_with_the_options_size() {
        let function = decoded(&[JMP_RAX, XOR_EAX, LEA_RDX, TAG, CALL, COPY_290]);
        let found = super::native::default_fill(std::slice::from_ref(&function), 0x290, WIN64).unwrap();
        assert_eq!(found.stores, 0x1002..0x100f);
        assert_eq!(
            super::native::default_fill(std::slice::from_ref(&function), 0x298, WIN64),
            Err(DefaultsError::NotFound)
        );
        assert_eq!(
            super::native::default_fill(&[function.clone(), function], 0x290, WIN64),
            Err(DefaultsError::NotUnique(2))
        );
        assert_eq!(
            super::native::default_fill(&[], 0x1008, WIN64),
            Err(DefaultsError::TooLarge(0x1008))
        );
    }

    // ASM: mov w8, #8; str xzr, [sp, #0x2d8]; str x8, [sp, #0x2e0]; mov w8, #2; ret
    const OUTLINED_LIST: [u32; 5] = [0x5280_0108, 0xf901_6fff, 0xf901_73e8, 0x5280_0048, 0xd65f_03c0];
    // ASM: add x9, sp, #0x218; mov x10, #-1; str x10, [x9, #0x150]; str w10, [sp, #0x3d8]; ret
    const OUTLINED_NONE: [u32; 5] = [0x9108_63e9, 0x9280_000a, 0xf900_a92a, 0xb903_dbea, 0xd65f_03c0];

    // ASM: mov x2, #0x218; b to word 0
    const COPY: [u32; 2] = [0xd280_4302, 0x17ff_fff4];

    fn arm64_fill(run: &[u32]) -> (Vec<u8>, crate::utils::image::Image, usize) {
        let mut words = vec![0x1400_000d];
        words.extend(OUTLINED_LIST);
        words.extend(OUTLINED_NONE);
        words.extend(COPY);
        words.extend(run);
        words.extend([crate::utils::arm64::NOP; 32]);
        let code: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        let image = crate::utils::image::Image::new(code.as_ptr() as usize, code.len());
        let start = image.base + 4 * 13;
        (code, image, start)
    }

    // ASM: bl from word `from` of the run to word `to` of the image
    fn bl(from: usize, to: usize) -> u32 {
        0x9400_0000 | (to.wrapping_sub(13 + from) as u32 & 0x03ff_ffff)
    }

    #[test]
    fn follows_the_outlined_helpers_of_an_arm64_fill_into_the_slot_a_call_takes() {
        let words = [
            bl(0, 1),
            // ASM: strb w8, [sp, #0x42e]
            0x3910_bbe8,
            bl(2, 6),
            // ASM: add x0, sp, #0x218
            0x9108_63e0,
            bl(4, 0),
            // ASM: add x0, sp, #0x218
            0x9108_63e0,
            bl(6, 11),
        ];
        let (_code, image, start) = arm64_fill(&words);
        let found = super::native::default_fill_arm64(&image, &[(start, start + 4 * words.len())], 0x218).unwrap();
        let mut expected: Vec<(usize, u8)> = (0xc0..0xc8).map(|at| (at, 0)).collect();
        expected.push((0xc8, 8));
        expected.extend((0xc9..0xd0).map(|at| (at, 0)));
        expected.extend((0x150..0x158).map(|at| (at, 0xff)));
        expected.extend((0x1c0..0x1c4).map(|at| (at, 0xff)));
        expected.push((0x216, 2));
        assert_eq!(found.written().collect::<Vec<_>>(), expected);
        assert_eq!(found.stores, start..start + 16);
    }

    #[test]
    fn an_arm64_fill_with_a_register_it_does_not_know_refuses() {
        let words = [
            // ASM: str x9, [sp, #0x220]
            0xf901_13e9,
            // ASM: add x0, sp, #0x218
            0x9108_63e0,
            bl(2, 11),
        ];
        let (_code, image, start) = arm64_fill(&words);
        assert_eq!(
            super::native::default_fill_arm64(&image, &[(start, start + 4 * words.len())], 0x218),
            Err(DefaultsError::UnknownValue { at: start })
        );
    }

    #[test]
    fn an_arm64_fill_no_call_takes_or_that_is_never_copied_is_not_found() {
        let returned = [
            // ASM: str xzr, [sp, #0x220]
            0xf901_13ff,
            // ASM: add x0, sp, #0x218
            0x9108_63e0,
            // ASM: ret
            0xd65f_03c0,
        ];
        let not_copied = [0xf901_13ff, 0x9108_63e0, bl(2, 0)];
        for words in [returned, not_copied] {
            let (_code, image, start) = arm64_fill(&words);
            assert_eq!(
                super::native::default_fill_arm64(&image, &[(start, start + 4 * words.len())], 0x218),
                Err(DefaultsError::NotFound)
            );
        }
    }

    #[test]
    fn accepts_offsets_the_defaults_hold_empty() {
        let layout = Layout::new(shape(0x280), located(&FILL)).unwrap();
        let offsets = (
            layout.size,
            layout.content_type,
            layout.parts_content_type,
            layout.body,
            layout.headers,
            layout.flags,
        );
        assert_eq!(offsets, (0x290, 0x178, Some(0x1b0), 0x190, 0x1f8, 0x280));
    }

    #[test]
    fn accepts_options_without_a_body_parts_content_type() {
        let mut code = FILL.to_vec();
        code.remove(4);
        let layout = Layout::new(
            Shape {
                parts_content_type: None,
                ..shape(0x280)
            },
            located(&code),
        )
        .unwrap();
        assert_eq!(
            (layout.content_type, layout.body, layout.parts_content_type),
            (0x178, 0x190, None)
        );
    }

    #[test]
    fn a_content_type_reader_that_lands_on_a_slot_the_defaults_do_not_hold_empty_refuses() {
        let refused = Layout::new(
            Shape {
                content_type: Some(0x160),
                parts_content_type: Some(0x198),
                ..shape(0x280)
            },
            located(&FILL),
        );
        assert_eq!(
            refused,
            Err(LayoutError::NotEmpty {
                field: Field::ContentType,
                offset: 0x160
            })
        );
        assert_eq!(
            refused.unwrap_err().to_string(),
            "Phoenix's request defaults do not hold the content type at 0x160 empty"
        );
        let mut no_parts = FILL.to_vec();
        no_parts.remove(4);
        assert_eq!(
            Layout::new(shape(0x280), located(&no_parts)),
            Err(LayoutError::NotEmpty {
                field: Field::PartsContentType,
                offset: 0x1b0
            })
        );
    }

    #[test]
    fn two_runs_that_differ_only_in_the_flags_slot_give_different_flags_offsets() {
        let mut moved = FILL;
        moved[6] = FLAGS_288;
        let first = Layout::new(shape(0x280), located(&FILL)).unwrap();
        let second = Layout::new(shape(0x288), located(&moved)).unwrap();
        assert_eq!((first.flags, second.flags), (0x280, 0x288));
        assert_eq!(
            Layout::new(shape(0x288), located(&FILL)),
            Err(LayoutError::NotEmpty {
                field: Field::Flags,
                offset: 0x288
            })
        );
    }

    #[test]
    fn a_body_slot_the_defaults_write_refuses() {
        let mut code = FILL.to_vec();
        code.push(BODY_NONE);
        assert_eq!(
            Layout::new(shape(0x280), located(&code)),
            Err(LayoutError::NotEmpty {
                field: Field::Body,
                offset: 0x190
            })
        );
    }

    #[test]
    fn a_parts_content_type_not_right_after_the_body_refuses() {
        let mut code = FILL.to_vec();
        code[4] = PARTS_NONE_1B8;
        let refused = Layout::new(
            Shape {
                parts_content_type: Some(0x1b8),
                ..shape(0x280)
            },
            located(&code),
        );
        assert_eq!(
            refused,
            Err(LayoutError::BodyUnplaced {
                parts: 0x1b8,
                expected: 0x1b0
            })
        );
        assert_eq!(
            refused.unwrap_err().to_string(),
            "the body is placed between the two content types, but the body parts content type is at 0x1b8, not 0x1b0"
        );
    }

    #[test]
    fn refuses_offsets_past_the_options_or_on_top_of_each_other() {
        let refused = Layout::new(
            Shape {
                headers: Some(0x280),
                ..shape(0x288)
            },
            located(&FILL),
        );
        assert_eq!(
            refused,
            Err(LayoutError::OutOfBounds {
                field: Field::Headers,
                offset: 0x280,
                size: 0x290
            })
        );
        let refused = Layout::new(
            Shape {
                headers: Some(0x1b8),
                ..shape(0x280)
            },
            located(&FILL),
        );
        assert_eq!(
            refused,
            Err(LayoutError::Overlap {
                first: Field::Headers,
                second: Field::PartsContentType
            })
        );
        assert_eq!(
            refused.unwrap_err().to_string(),
            "the header list and the body parts content type overlap in the request options"
        );
    }

    #[test]
    fn refuses_a_field_off_its_8_byte_boundary() {
        let refused = Layout::new(
            Shape {
                headers: Some(0x1fc),
                ..shape(0x280)
            },
            located(&FILL),
        );
        assert_eq!(
            refused,
            Err(LayoutError::Misaligned {
                field: Field::Headers,
                offset: 0x1fc
            })
        );
        assert_eq!(
            refused.unwrap_err().to_string(),
            "the header list at 0x1fc is not on an 8 byte boundary"
        );
    }

    #[test]
    fn refuses_offsets_it_could_not_read() {
        let unread = |shape: Shape| Layout::new(shape, located(&FILL));
        assert_eq!(
            unread(Shape {
                content_type: None,
                ..shape(0x280)
            }),
            Err(LayoutError::ContentTypeUnread)
        );
        assert_eq!(
            unread(Shape {
                flags: None,
                ..shape(0x280)
            }),
            Err(LayoutError::FlagsUnread)
        );
        assert_eq!(
            unread(Shape {
                headers: None,
                ..shape(0x280)
            }),
            Err(LayoutError::HeadersUnread)
        );
    }

    #[test]
    fn reads_the_header_list_from_its_entry_size() {
        let header_reads = |bytes: &[u8]| {
            let image = crate::utils::image::Image::new(bytes.as_ptr() as usize, bytes.len());
            super::native::header_list(&image, image.base, image.base + bytes.len())
        };
        // ASM: cmp qword ptr [rdx+0x1f8], -1 then je +0x13 then mov rax, [rdx+0x200] then imul rdi, [rdx+0x208], 0x30
        // then lea r15, [rax+0x30]
        let found = [
            0x48, 0x83, 0xba, 0xf8, 0x01, 0x00, 0x00, 0xff, 0x74, 0x13, 0x48, 0x8b, 0x82, 0x00, 0x02, 0x00, 0x00, 0x48,
            0x6b, 0xba, 0x08, 0x02, 0x00, 0x00, 0x30, 0x4c, 0x8d, 0x78, 0x30,
        ];
        assert_eq!(header_reads(&found), Some(0x1f8));
        // ASM: the same, with a 0x28 byte entry
        let other_entry = [
            0x48, 0x83, 0xba, 0xf8, 0x01, 0x00, 0x00, 0xff, 0x74, 0x13, 0x48, 0x8b, 0x82, 0x00, 0x02, 0x00, 0x00, 0x48,
            0x6b, 0xba, 0x08, 0x02, 0x00, 0x00, 0x28, 0x4c, 0x8d, 0x78, 0x28,
        ];
        assert_eq!(header_reads(&other_entry), None);
        // ASM: cmp qword ptr [rdx+0x1e0], -1 then the same reads of 0x200 and 0x208
        let other_list = [
            0x48, 0x83, 0xba, 0xe0, 0x01, 0x00, 0x00, 0xff, 0x74, 0x13, 0x48, 0x8b, 0x82, 0x00, 0x02, 0x00, 0x00, 0x48,
            0x6b, 0xba, 0x08, 0x02, 0x00, 0x00, 0x30, 0x4c, 0x8d, 0x78, 0x30,
        ];
        assert_eq!(header_reads(&other_list), None);
        // ASM: cmp qword ptr [rsi+0x1f8], -1 then je +0x13 then mov rcx, [rsi+0x208] then lea rdi, [rcx+rcx*2]
        // then shl rdi, 4
        let multiplied = [
            0x48, 0x83, 0xbe, 0xf8, 0x01, 0x00, 0x00, 0xff, 0x74, 0x13, 0x48, 0x8b, 0x8e, 0x08, 0x02, 0x00, 0x00, 0x48,
            0x8d, 0x3c, 0x49, 0x48, 0xc1, 0xe7, 0x04,
        ];
        assert_eq!(header_reads(&multiplied), Some(0x1f8));
    }

    #[test]
    fn reads_the_arm64_header_list_from_its_entry_size() {
        let reads = |words: &[u32]| {
            let code: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
            let mut image = crate::utils::image::Image::new(code.as_ptr() as usize, code.len());
            image.arm64 = true;
            super::native::header_list(&image, image.base, image.base + code.len())
        };
        // ASM: ldr x8, [x20, #0x1a0]; cmn x8, #1; b.eq +0x34; ldp x8, x9, [x20, #0x1a8]; add x9, x9, x9, lsl #1;
        // lsl x22, x9, #4; cbz x22, +0x138; add x23, x8, #0x30
        let found = [
            0xf940_d288,
            0xb100_051f,
            0x5400_01a0,
            0xa95a_a688,
            0x8b09_0529,
            0xd37c_ed36,
            0xb400_09b6,
            0x9100_c117,
        ];
        assert_eq!(reads(&found), Some(0x1a0));
        let mut other_entry = found;
        // ASM: add x9, x9, x9, lsl #2; add x23, x8, #0x28
        other_entry[4] = 0x8b09_0929;
        other_entry[7] = 0x9100_a117;
        assert_eq!(reads(&other_entry), None);
    }

    #[test]
    fn fills_the_fields_it_sets_over_phoenixs_defaults() {
        static CONTENT_TYPE: &str = "application/json";
        static BODY: &[u8] = b"{}";
        let layout = Layout::new(shape(0x280), located(&FILL)).unwrap();
        let headers = vec![[1, 2, 3, 4, 5, 6]];
        let body = super::native::RawBytes {
            vtable: 0x5150,
            ptr: BODY.as_ptr() as usize,
            len: BODY.len(),
            data: 0x6160,
        };
        let options = super::native::fill(&layout, true, CONTENT_TYPE, Some(body), &headers);
        let [text, body, list] = [CONTENT_TYPE.as_ptr(), BODY.as_ptr(), headers.as_ptr().cast()].map(|at| at as u64);
        let mut expected = vec![0u64; 0x52];
        expected[0] = 2;
        expected[0x178 / 8..0x178 / 8 + 3].copy_from_slice(&[0, text, 16]);
        expected[0x190 / 8..0x190 / 8 + 4].copy_from_slice(&[0x5150, body, 2, 0x6160]);
        expected[0x1b0 / 8] = u64::MAX;
        expected[0x1f8 / 8..0x1f8 / 8 + 3].copy_from_slice(&[1, list, 1]);
        expected[0x280 / 8] = 0x0000_0101_0000_0001;
        expected[0x288 / 8] = 0x0000_0002_0000_0000;
        assert_eq!(options, expected);
    }

    #[test]
    fn leaves_content_type_and_headers_unset_without_them() {
        let layout = Layout::new(shape(0x280), located(&FILL)).unwrap();
        let options = super::native::fill(&layout, false, "", None, &[]);
        let read: Vec<u64> = [0x178, 0x190, 0x1b0, 0x1f8, 0x280]
            .iter()
            .map(|at| options[at / 8])
            .collect();
        assert_eq!(read, [u64::MAX, 0, u64::MAX, u64::MAX, 0]);
        assert_eq!(options, super::native::defaults(&layout));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "Maps KITTYCORD_TEST_PE at its preferred base."]
    fn locators_resolve_on_the_installed_build() {
        let Some(path) = std::env::var_os("KITTYCORD_TEST_PE") else {
            println!("KITTYCORD_TEST_PE is not set, skipping");
            return;
        };
        let image = map(path.as_ref());
        let (_memory, loaded) = crate::utils::image::testing::load("KITTYCORD_TEST_PE").unwrap();
        assert!(crate::patches::gateway::install(&image).starts_with("gateway: hooked"));
        assert!(super::native::install(&image).starts_with("rest: spawn hooked"));
        assert!(crate::patches::typing::install(&image).starts_with("typing: hooked at "));
        let rvas = |image: &Image| {
            let native = super::native::resolve(image).unwrap();
            [
                native.send_bytes,
                native.join_drop,
                native.box_drop,
                native.error_drop,
                native.body,
                native.static_bytes.address(),
            ]
            .map(|va| va - image.base)
        };
        assert_eq!(rvas(&image), rvas(&loaded));
        let applied = crate::bridge::patch_builtins(&image);
        let [line] = &applied[..] else {
            panic!("{applied:?}");
        };
        let site = line
            .strip_prefix("NoAccountGate: patch 0 at 0x")
            .and_then(|at| usize::from_str_radix(at, 16).ok())
            .unwrap_or_else(|| panic!("{line}"));
        let original = loaded.read(loaded.base + site - image.base, 2).unwrap();
        assert_eq!(image.read(site, 2), Some(&[0x90, 0x90][..]));
        crate::patches::declared::toggle("NoAccountGate", false);
        assert_eq!(image.read(site, 2), Some(original));
    }
}
