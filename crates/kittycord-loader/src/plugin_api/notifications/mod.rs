// Mana toasts need &mut App, so show() queues the text for the next App::flush_effects.
#![cfg_attr(not(windows), allow(dead_code))]

pub mod card;
pub mod desktop;

use core::ffi::c_void;
use core::mem::transmute;
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::api::{SharedString, datastore, settings_model};
use crate::components::gpui::interned_asset;
use crate::log;
use crate::plugins::natives;
use crate::utils::flow;
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image, Slots, X86Jumps, X86Rule};
use crate::utils::ops::Op;

type AppTask = Box<dyn FnOnce(*mut c_void) + Send>;

static TOAST: AtomicUsize = AtomicUsize::new(0);
static TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
static PENDING: AtomicBool = AtomicBool::new(false);
static WOKEN: AtomicBool = AtomicBool::new(false);
pub static CARDS: AtomicBool = AtomicBool::new(false);
static QUEUE: Mutex<Vec<(String, u8)>> = Mutex::new(Vec::new());
static APP_TASKS: Mutex<Vec<AppTask>> = Mutex::new(Vec::new());
static TASKS: Mutex<Vec<fn(*mut c_void)>> = Mutex::new(Vec::new());

type FlushEffects = extern "C-unwind" fn(*mut c_void);

// App::flush_effects ends every outermost update, the one after each frame included, so queued work runs while
// Phoenix is idle.
extern "C-unwind" fn detour(app: *mut c_void) {
    // SAFETY: set before the entry is patched.
    let original: FlushEffects = unsafe { transmute(TRAMPOLINE.load(Ordering::Acquire)) };
    if PENDING.load(Ordering::Relaxed) && PENDING.swap(false, Ordering::Acquire) {
        WOKEN.store(false, Ordering::Release);
        show_queued(app);
    }
    super::self_video::watch(app);
    #[cfg(not(windows))]
    desktop::watch_focus(app);
    original(app);
    super::self_voice::watch(app);
}

fn show_queued(app: *mut c_void) {
    let items = std::mem::take(&mut *QUEUE.lock().unwrap_or_else(|err| err.into_inner()));
    let tasks = std::mem::take(&mut *APP_TASKS.lock().unwrap_or_else(|err| err.into_inner()));
    let fn_tasks = std::mem::take(&mut *TASKS.lock().unwrap_or_else(|err| err.into_inner()));
    let toast_fn = TOAST.load(Ordering::Relaxed);
    if toast_fn != 0 && !items.is_empty() {
        // SAFETY: the helper takes a target (tag 0 is every window), the app, a
        // SharedString it moves and the toast kind.
        let toast: extern "C-unwind" fn(*const [usize; 3], *mut c_void, *const SharedString, u8) =
            unsafe { transmute(toast_fn) };
        for (text, kind) in items {
            toast(&[0; 3], app, &SharedString::owned(&text), kind);
        }
    }
    for task in tasks {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| task(app)));
    }
    for task in fn_tasks {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| task(app)));
    }
}

// A mouse leave makes GPUI update its window, which flushes, so queued work does not wait out an idle spell. Not sent
// to a window under the cursor, whose hover it would drop. That window is invalidated instead, so its next paint
// flushes too while the pointer stays over it.
#[cfg(windows)]
pub fn wake() {
    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }
    unsafe extern "system" {
        fn EnumWindows(each: extern "system" fn(*mut c_void, isize) -> i32, data: isize) -> i32;
        fn GetWindowThreadProcessId(window: *mut c_void, process: *mut u32) -> u32;
        fn IsWindowVisible(window: *mut c_void) -> i32;
        fn PostMessageW(window: *mut c_void, message: u32, wparam: usize, lparam: isize) -> i32;
        fn GetCursorPos(point: *mut Point) -> i32;
        fn WindowFromPoint(point: Point) -> *mut c_void;
        fn InvalidateRect(window: usize, rect: *const c_void, erase: i32) -> i32;
    }
    const WM_MOUSELEAVE: u32 = 0x02a3;
    extern "system" fn leave(window: *mut c_void, _: isize) -> i32 {
        let mut process = 0;
        let mut cursor = Point { x: 0, y: 0 };
        // SAFETY: EnumWindows passes a live window, the rest only fill the locals.
        unsafe {
            GetWindowThreadProcessId(window, &mut process);
            if process == std::process::id() && IsWindowVisible(window) != 0 {
                if GetCursorPos(&mut cursor) == 0 || WindowFromPoint(cursor) != window {
                    PostMessageW(window, WM_MOUSELEAVE, 0, 0);
                } else {
                    InvalidateRect(window as usize, std::ptr::null(), 0);
                }
            }
        }
        1
    }
    // SAFETY: the callback keeps nothing past the call.
    unsafe { EnumWindows(leave, 0) };
}

#[cfg(not(windows))]
pub fn wake() {}

// Main thread tasks waiting at once, past which on_app refuses.
const MOST_TASKS: usize = 32;

#[derive(Debug, PartialEq)]
pub enum AppRefusal {
    NotHooked,
    Full,
}

// Runs task on the main thread with &mut App when effects next flush.
pub fn on_app(task: fn(*mut c_void)) -> Result<(), AppRefusal> {
    if TRAMPOLINE.load(Ordering::Acquire) == 0 {
        return Err(AppRefusal::NotHooked);
    }
    queue_task(&mut TASKS.lock().unwrap_or_else(|err| err.into_inner()), task)?;
    PENDING.store(true, Ordering::Release);
    Ok(())
}

// For a redraw a plugin asks for outside a click or render. Wakes GPUI at most once until the queue is drained, also
// when on_app queued work before without waking.
pub fn on_app_soon(task: fn(*mut c_void)) -> Result<(), AppRefusal> {
    if TRAMPOLINE.load(Ordering::Acquire) == 0 {
        return Err(AppRefusal::NotHooked);
    }
    queue_task(&mut TASKS.lock().unwrap_or_else(|err| err.into_inner()), task)?;
    PENDING.store(true, Ordering::Release);
    if !WOKEN.swap(true, Ordering::AcqRel) {
        wake();
    }
    Ok(())
}

fn queue_task(tasks: &mut Vec<fn(*mut c_void)>, task: fn(*mut c_void)) -> Result<(), AppRefusal> {
    if tasks.len() >= MOST_TASKS {
        return Err(AppRefusal::Full);
    }
    tasks.push(task);
    Ok(())
}

pub fn run_on_app(task: impl FnOnce(*mut c_void) + Send + 'static) -> bool {
    if TRAMPOLINE.load(Ordering::Acquire) == 0 {
        return false;
    }
    APP_TASKS
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .push(Box::new(task));
    PENDING.store(true, Ordering::Release);
    true
}

const LOG_KEY: &str = "notification-log";
const DEFAULT_LOG_LIMIT: usize = 50;
static NEXT_LOG_ID: AtomicU64 = AtomicU64::new(1);

fn log_limit() -> usize {
    settings_model::value("notifications.logLimit")
        .and_then(|v| v.as_u64())
        .map_or(DEFAULT_LOG_LIMIT, |n| n as usize)
}

fn persist_entry(title: &str, body: &str, icon: Option<&str>, image: Option<&str>, color: Option<&str>) {
    let limit = log_limit();
    if limit == 0 {
        return;
    }
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let seq = NEXT_LOG_ID.fetch_add(1, Ordering::Relaxed);
    let id = format!("{timestamp}-{seq}");
    let mut entries = datastore::get(None, LOG_KEY)
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let mut entry = json!({
        "id": id,
        "title": title,
        "body": body,
        "timestamp": timestamp,
    });
    if let Some(icon) = icon.filter(|s| !s.is_empty()) {
        entry["icon"] = Value::from(icon);
    }
    if let Some(image) = image.filter(|s| !s.is_empty()) {
        entry["image"] = Value::from(image);
    }
    if let Some(color) = color.filter(|s| !s.is_empty()) {
        entry["color"] = Value::from(color);
    }
    entries.insert(0, entry);
    // Original Equicord treats logLimit == 200 as unlimited.
    if limit != 200 && entries.len() > limit {
        entries.truncate(limit);
    }
    let _ = datastore::set(None, LOG_KEY.to_owned(), Value::Array(entries));
}

pub fn parse_kind(value: &Value) -> u8 {
    if let Some(n) = value.as_u64() {
        return (n as u8).min(3);
    }
    match value.as_str().map(str::to_ascii_lowercase).as_deref() {
        Some("success" | "positive") => 1,
        Some("warning" | "warn") => 2,
        Some("critical" | "danger" | "error") => 3,
        _ => 0,
    }
}

const MOST_TOAST_BYTES: usize = 512;

pub fn show_with_kind(text: impl Into<String>, kind: u8) {
    let mut text = text.into();
    if TRAMPOLINE.load(Ordering::Acquire) == 0 {
        return log(&format!("notification[{kind}]: {text}"));
    }
    if text.len() > MOST_TOAST_BYTES {
        let end = text.floor_char_boundary(MOST_TOAST_BYTES);
        text.truncate(end);
    }
    QUEUE
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .push((text, kind.min(3)));
    PENDING.store(true, Ordering::Release);
    wake();
}

pub fn show(text: impl Into<String>) {
    show_with_kind(text, 0);
}

pub fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn aspect(bytes: &[u8]) -> Option<f32> {
    let big = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let short = |at: usize| Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
    let little = |at: usize, len: usize| {
        let bytes = bytes.get(at..at + len)?;
        Some(bytes.iter().rev().fold(0u32, |n, &byte| n << 8 | u32::from(byte)))
    };
    let (width, height) = match bytes {
        [0x89, b'P', b'N', b'G', ..] => (big(16)?, big(20)?),
        [b'G', b'I', b'F', ..] => (little(6, 2)?, little(8, 2)?),
        [b'R', b'I', b'F', b'F', ..] if bytes.get(12..16) == Some(b"VP8X") => (little(24, 3)? + 1, little(27, 3)? + 1),
        [0xff, 0xd8, ..] => {
            let mut at = 2;
            loop {
                let marker = short(at)?;
                // Start of frame, which C4, C8 and CC are not.
                if matches!(marker, 0xffc0..=0xffcf) && !matches!(marker, 0xffc4 | 0xffc8 | 0xffcc) {
                    break (short(at + 7)?.into(), short(at + 5)?.into());
                }
                at += 2 + usize::from(short(at + 2)?);
            }
        }
        _ => return None,
    };
    (width > 0 && height > 0).then(|| height as f32 / width as f32)
}

// Blocks on the download, so only off the main thread.
pub fn image_asset(url: &str) -> Option<(&'static str, f32)> {
    static ASSETS: Mutex<Option<HashMap<String, (&'static str, f32)>>> = Mutex::new(None);
    const MOST: usize = 256;
    let cached = ASSETS
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get_or_insert_default()
        .get(url)
        .copied();
    if cached.is_some() {
        return cached;
    }
    let bytes = crate::api::rest::download_https(url)?;
    let extension = match bytes.as_slice() {
        [0x89, b'P', b'N', b'G', ..] => "png",
        [0xff, 0xd8, ..] => "jpg",
        [b'G', b'I', b'F', ..] => "gif",
        [b'R', b'I', b'F', b'F', ..] => "webp",
        _ => return None,
    };
    let mut assets = ASSETS.lock().unwrap_or_else(|err| err.into_inner());
    let assets = assets.get_or_insert_default();
    if assets.len() >= MOST {
        return None;
    }
    let path = interned_asset(&format!("equicord/notification/{}.{extension}", assets.len())).ok()?;
    let asset = (path, aspect(&bytes).unwrap_or(9.0 / 16.0));
    crate::components::artwork::add(path, bytes);
    assets.insert(url.to_owned(), asset);
    Some(asset)
}

pub fn loaded_image(url: &str) -> Option<(&'static str, f32)> {
    type Loaded = Option<(&'static str, f32)>;
    static REQUESTED: Mutex<Option<HashMap<String, Loaded>>> = Mutex::new(None);
    let mut requested = REQUESTED.lock().unwrap_or_else(|err| err.into_inner());
    let requested = requested.get_or_insert_default();
    if let Some(&asset) = requested.get(url) {
        return asset;
    }
    requested.insert(url.to_owned(), None);
    let url = url.to_owned();
    std::thread::spawn(move || {
        let Some(asset) = image_asset(&url) else {
            return;
        };
        REQUESTED
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get_or_insert_default()
            .insert(url, Some(asset));
        crate::components::gpui::redraw_workspace();
        let _ = crate::components::gpui::redraw_view();
    });
    None
}

pub fn show_rich(data: &Value) -> Option<u64> {
    show_clicking(data, card::Click::Plugin)
}

pub fn show_clicking(data: &Value, click: card::Click) -> Option<u64> {
    let (title, body) = match data.as_str() {
        Some(text) => ("Kittycord", text),
        None => (
            data["title"].as_str().unwrap_or_default(),
            data["body"].as_str().unwrap_or_default(),
        ),
    };
    if title.is_empty() && body.is_empty() {
        return None;
    }
    let [icon, image, color] = ["icon", "image", "color"].map(|key| data[key].as_str().filter(|s| !s.is_empty()));
    let toast = data["toast"].is_object().then(|| card::Toast {
        corner: match data["toast"]["position"].as_str() {
            Some("top-left") => card::Corner::TopLeft,
            Some("top-right") => card::Corner::TopRight,
            Some("bottom-right") => card::Corner::BottomRight,
            _ => card::Corner::BottomLeft,
        },
        opacity: data["toast"]["opacity"]
            .as_f64()
            .map_or(1.0, |opacity| opacity.clamp(0.0, 1.0) as f32),
        timeout: data["toast"]["timeout"].as_u64().map(Duration::from_millis),
        limit: data["toast"]["limit"].as_u64().map_or(3, |limit| limit.max(1) as usize),
    });
    if !data["noPersist"].as_bool().unwrap_or(false) {
        persist_entry(title, body, icon, image, color);
    }
    let id = next_id();
    let style = settings_model::value("notifications.useNative");
    let native = toast.is_none()
        && desktop::available()
        && match style.as_ref().and_then(Value::as_str) {
            Some("always") => true,
            Some("never") => false,
            _ => !card::focused(),
        };
    if native {
        desktop::show(
            id,
            title,
            body,
            icon.map(str::to_owned),
            image.map(str::to_owned),
            click,
        );
        if !card::focused() {
            card::miss();
        }
        return Some(id);
    }
    if !CARDS.load(Ordering::Relaxed) {
        let display = match (title.is_empty(), body.is_empty()) {
            (false, false) => format!("{title}: {body}"),
            (false, true) => title.to_owned(),
            _ => body.to_owned(),
        };
        show(display);
        return Some(id);
    }
    let card = card::Card {
        id,
        title: if toast.is_some() {
            title.to_owned()
        } else {
            title.to_uppercase()
        },
        body: body.to_owned(),
        icon: None,
        image: None,
        color: color.map(str::to_owned),
        permanent: data["permanent"].as_bool().unwrap_or(false),
        dismiss_on_click: data["dismissOnClick"].as_bool().unwrap_or(true),
        click,
        toast,
    };
    // Tests stay offline.
    if cfg!(test) || icon.is_none() && image.is_none() {
        card::push(card);
        return Some(id);
    }
    let [icon, image] = [icon, image].map(|url| url.map(str::to_owned));
    std::thread::spawn(move || {
        card::push(card::Card {
            icon: icon.as_deref().and_then(image_asset).map(|(path, _)| path),
            image: image.as_deref().and_then(image_asset),
            ..card
        });
    });
    Some(id)
}

pub fn log_entries() -> Value {
    datastore::get(None, LOG_KEY)
        .filter(Value::is_array)
        .unwrap_or_else(|| Value::Array(Vec::new()))
}

pub fn delete_entry(id: &str) -> bool {
    let mut entries = datastore::get(None, LOG_KEY)
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let before = entries.len();
    entries.retain(|entry| entry["id"].as_str() != Some(id));
    if entries.len() != before {
        let _ = datastore::set(None, LOG_KEY.to_owned(), Value::Array(entries));
        true
    } else {
        false
    }
}

pub fn clear_log() {
    let _ = datastore::set(None, LOG_KEY.to_owned(), Value::Array(Vec::new()));
}

// The boot warning shows a warning toast, kind 2 in the fourth argument.
fn locate_toast(image: &Image) -> Result<usize, String> {
    let sites: Vec<usize> = image
        .find(b"DESKTOP_SECRETS_SESSION_ONLY_WARNING")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .collect();
    let [site] = sites[..] else {
        return Err(format!("boot warning not unique ({} matches)", sites.len()));
    };
    let (_, end) = image.function_bounds(site).ok_or("boot warning has no bounds")?;
    // Linux calls through GOT slots.
    let rule = Callees {
        x86: X86Rule {
            jumps: X86Jumps::Skipped,
            slots: Slots::InImage,
        },
        ..Callees::DIRECT
    };
    let mut kinds = HashMap::new();
    flow::walk::<()>(image, site, end, |insn, state| {
        if let Op::Call(_) | Op::Jump(_) = insn.op {
            kinds.insert(insn.at, state.argument(3));
        }
        ControlFlow::Continue(())
    });
    image
        .branches(site, end, rule)
        .into_iter()
        .find_map(|(call_at, target)| (kinds.get(&call_at) == Some(&flow::Value::Constant(2))).then_some(target))
        .ok_or_else(|| "toast helper not found".to_owned())
}

fn locate_app_flush(image: &Image) -> Result<usize, String> {
    // 2.0.101700 renamed the vendored gpui-pre crate to gpui.
    let mut flushes: Vec<(usize, usize)> = [&b"gpui-pre/src/app.rs"[..], b"gpui/src/app.rs"]
        .into_iter()
        .flat_map(|file| image.functions_at_column(file, 61))
        .collect();
    flushes.sort_unstable();
    flushes.dedup();
    let [(flush, _)] = flushes[..] else {
        return Err(format!("App::flush_effects not unique ({} matches)", flushes.len()));
    };
    crate::utils::arguments::forwards(image, flush, 1).map_err(|error| error.describe("App::flush_effects"))?;
    Ok(flush)
}

fn hook_app_tasks(image: &Image) -> Result<usize, String> {
    let flush = locate_app_flush(image)?;
    // SAFETY: the target starts App::flush_effects(&mut App), and the detour matches its ABI.
    unsafe { Hook::install(flush, detour as *const () as usize, &TRAMPOLINE) }
        .map_err(|error| format!("App::flush_effects hook failed: {error}"))?;
    Ok(flush)
}

#[cfg(target_os = "linux")]
pub(crate) fn install_app_tasks(image: &Image) -> String {
    match hook_app_tasks(image) {
        Ok(flush) => format!(
            "app tasks: hooked App::flush_effects at {flush:#x}, {}",
            desktop::install(image)
        ),
        Err(error) => format!("app tasks: {error}"),
    }
}

pub fn install(image: &Image) -> String {
    let flush = match hook_app_tasks(image) {
        Ok(flush) => flush,
        Err(err) => return format!("notifications: {err}"),
    };
    let toast = match locate_toast(image) {
        Ok(toast) => toast,
        Err(err) => {
            return format!("app tasks: hooked App::flush_effects at {flush:#x}, notifications unavailable: {err}");
        }
    };
    TOAST.store(toast, Ordering::Relaxed);
    natives::register("showToast", |args| {
        let text = args[0].as_str().ok_or("expected a string")?;
        let kind = parse_kind(&args[1]);
        show_with_kind(text, kind);
        Ok(Value::Null)
    });
    format!(
        "notifications: hooked at {flush:#x}, {}, {}",
        card::install(image),
        desktop::install(image)
    )
}

#[cfg(test)]
mod tests {
    use crate::utils::image::testing::load;
    use crate::utils::pins::Pins;

    #[test]
    fn reads_image_shapes_from_their_headers() {
        let png = [
            b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".as_slice(),
            &[0, 0, 1, 0, 0, 0, 0, 0x80],
        ]
        .concat();
        assert_eq!(super::aspect(&png), Some(0.5));
        assert_eq!(super::aspect(b"GIF89a\x04\0\x02\0"), Some(0.5));
        let jpeg = b"\xff\xd8\xff\xe0\0\x04\0\0\xff\xc0\0\x0b\x08\0\x20\0\x40";
        assert_eq!(super::aspect(jpeg), Some(0.5));
        assert_eq!(super::aspect(b"\xff\xd8\xff"), None);
    }

    fn nothing(_app: *mut core::ffi::c_void) {}

    #[test]
    fn a_full_queue_refuses_the_next_task_and_keeps_the_rest() {
        let mut tasks = Vec::new();
        for _ in 0..32 {
            assert_eq!(super::queue_task(&mut tasks, nothing), Ok(()));
        }
        assert_eq!(super::queue_task(&mut tasks, nothing), Err(super::AppRefusal::Full));
        assert_eq!(tasks.len(), 32);
    }

    #[test]
    fn parses_toast_kinds() {
        use serde_json::json;
        assert_eq!(super::parse_kind(&json!(null)), 0);
        assert_eq!(super::parse_kind(&json!(1)), 1);
        assert_eq!(super::parse_kind(&json!(2)), 2);
        assert_eq!(super::parse_kind(&json!(99)), 3);
        assert_eq!(super::parse_kind(&json!("success")), 1);
        assert_eq!(super::parse_kind(&json!("warning")), 2);
        assert_eq!(super::parse_kind(&json!("critical")), 3);
        assert_eq!(super::parse_kind(&json!("danger")), 3);
    }

    #[test]
    fn locates_the_app_tasks_scheduler_for_each_platform() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            super::locate_app_flush(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
        }
    }

    #[test]
    fn locates_the_toast_path() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let flush = super::locate_app_flush(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let toast = super::locate_toast(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let found = [toast, flush];
            Pins::open(&image, "notifications").addresses("toast_path", found);
        }
    }
}
