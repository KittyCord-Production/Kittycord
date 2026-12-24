use std::borrow::Cow;
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Cursor, Read};
use std::sync::Mutex;

use serde_json::json;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

use super::equicord::open as open_target;
use crate::api::{settings_model, styles};
use crate::plugin_api::notifications;

const TEXT: &str = "text/plain; charset=utf-8";
const SCRIPT: &str = "text/javascript; charset=utf-8";
const MAX_BODY: usize = 2 << 20;
static CURRENT_URL: Mutex<Option<String>> = Mutex::new(None);

macro_rules! asset {
    ($file:literal) => {
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../dist/quick-css/", $file))
    };
}

pub(super) fn open() {
    match editor_url() {
        Ok(url) => open_target(OsStr::new(&url)),
        Err(error) => notifications::show_with_kind(format!("Could not open QuickCSS: {error}"), 3),
    }
}

pub(super) fn customize() {
    match editor_url() {
        Ok(url) => open_target(OsStr::new(&format!("{url}#themes"))),
        Err(error) => notifications::show_with_kind(format!("Could not open theme settings: {error}"), 3),
    }
}

fn editor_url() -> Result<String, String> {
    let mut current = CURRENT_URL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(url) = current.as_ref() {
        return Ok(url.clone());
    }
    let server = Server::http("127.0.0.1:0").map_err(|e| e.to_string())?;
    let address = server.server_addr().to_string();
    let origin = format!("http://{address}");
    let mut random = [0u8; 24];
    getrandom::fill(&mut random).map_err(|e| e.to_string())?;
    let mut prefix = String::from("/");
    for byte in random {
        let _ = write!(prefix, "{byte:02x}");
    }
    prefix.push('/');
    let url = format!("{origin}{prefix}");

    std::thread::Builder::new()
        .name("equicord-quick-css".into())
        .spawn(move || {
            for mut request in server.incoming_requests() {
                let result = serve(&mut request, &address, &origin, &prefix);
                let _ = request.respond(result);
            }
            *CURRENT_URL.lock().unwrap_or_else(|e| e.into_inner()) = None;
        })
        .map_err(|e| e.to_string())?;

    *current = Some(url.clone());
    Ok(url)
}

type Page = Response<Cursor<Cow<'static, [u8]>>>;

fn response(code: u16, content_type: &str, body: impl Into<Cow<'static, [u8]>>) -> Page {
    let headers = [
        ("Content-Type", content_type),
        ("Cache-Control", "no-store"),
        ("Referrer-Policy", "no-referrer"),
        ("X-Content-Type-Options", "nosniff"),
        ("Cross-Origin-Resource-Policy", "same-origin"),
        (
            "Content-Security-Policy",
            "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; font-src 'self' data:; \
             img-src 'self' data:; worker-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'",
        ),
    ]
    .into_iter()
    .filter_map(|(name, value)| Header::from_bytes(name, value).ok())
    .collect();
    let body = body.into();
    let len = body.len();
    Response::new(StatusCode(code), headers, Cursor::new(body), Some(len), None)
}

fn error(code: u16, message: &str) -> Page {
    response(code, TEXT, message.as_bytes().to_vec())
}

fn header<'a>(request: &'a Request, name: &'static str) -> Option<&'a str> {
    request
        .headers()
        .iter()
        .find(|header| header.field.equiv(name))
        .map(|header| header.value.as_str())
}

fn version(css: &str) -> String {
    let mut hash = DefaultHasher::new();
    css.hash(&mut hash);
    format!("\"{:016x}\"", hash.finish())
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
use crate::components::gpui::surface_css::diagnostics;
#[cfg(not(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
)))]
fn diagnostics(_: &str) -> Vec<(u32, String)> {
    Vec::new()
}

fn state() -> Page {
    let css = styles::get_quick_css();
    let body = json!({
        "version": version(&css),
        "issues":diagnostics(&css),
        "css": css,
        "light": styles::host_light_mode(),
        "enabled": settings_model::get("useQuickCss"),
    });
    response(200, "application/json", body.to_string().into_bytes())
}

fn save(request: &mut Request) -> Page {
    if request.body_length().is_none_or(|len| len > MAX_BODY) {
        return error(413, "QuickCSS exceeds the size limit.");
    }
    let Some(previous) = header(request, "If-Match").map(str::to_owned) else {
        return error(428, "Reload the editor before saving.");
    };
    let mut css = String::new();
    if request
        .as_reader()
        .take((MAX_BODY + 1) as u64)
        .read_to_string(&mut css)
        .is_err()
    {
        return error(400, "QuickCSS must be valid UTF-8.");
    }
    if css.len() > MAX_BODY {
        return error(413, "QuickCSS exceeds the size limit.");
    }
    let current = styles::get_quick_css();
    if previous != version(&current) {
        return error(409, "QuickCSS changed elsewhere.");
    }
    if css != current {
        if let Err(error) = styles::set_quick_css(&css) {
            return self::error(500, &format!("Could not save QuickCSS: {error}"));
        }
        #[cfg(windows)]
        crate::components::gpui::redraw_workspace();
    }
    response(
        200,
        "application/json",
        json!({"version":version(&css),"issues":diagnostics(&css)})
            .to_string()
            .into_bytes(),
    )
}

fn serve(request: &mut Request, address: &str, origin: &str, prefix: &str) -> Page {
    if header(request, "Host") != Some(address) {
        return error(404, "Editor session not found.");
    }
    let Some(path) = request.url().strip_prefix(prefix) else {
        return error(404, "Editor session not found.");
    };
    match (request.method(), path) {
        (&Method::Get, "") => response(200, "text/html; charset=utf-8", &asset!("index.html")[..]),
        (&Method::Get, "editor.js") => response(200, SCRIPT, &asset!("editor.js")[..]),
        (&Method::Get, "editor.css") => response(200, "text/css; charset=utf-8", &asset!("editor.css")[..]),
        (&Method::Get, "editor-worker.js") => response(200, SCRIPT, &asset!("editor-worker.js")[..]),
        (&Method::Get, "css-worker.js") => response(200, SCRIPT, &asset!("css-worker.js")[..]),
        (&Method::Get, "LICENSE") => response(200, TEXT, &asset!("LICENSE")[..]),
        (&Method::Get, "ThirdPartyNotices.txt") => response(200, TEXT, &asset!("ThirdPartyNotices.txt")[..]),
        (&Method::Get, "options") => response(
            200,
            "application/json",
            styles::options::options().to_string().into_bytes(),
        ),
        (&Method::Put, "options") if header(request, "Origin") == Some(origin) => {
            if request.body_length().is_none_or(|v| v > 16384) {
                return error(413, "Theme setting too large.");
            }
            if serde_json::from_reader(request.as_reader().take(16385))
                .ok()
                .and_then(|v| styles::options::change(&v))
                .is_none()
            {
                return error(400, "Invalid theme setting. Check the theme or icon pack.");
            }
            #[cfg(windows)]
            crate::components::gpui::redraw_workspace();
            response(200, TEXT, "Saved".as_bytes())
        }
        (&Method::Get, "state") => state(),
        (&Method::Put, "state") if header(request, "Origin") == Some(origin) => save(request),
        (&Method::Put, "state") => error(403, "Open the QuickCSS editor from Kittycord."),
        _ => error(404, "Editor page not found."),
    }
}
