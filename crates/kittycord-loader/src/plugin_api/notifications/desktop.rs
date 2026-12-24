use core::ffi::c_void;
use core::mem::transmute;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;

use super::card::{CLICK_EVENT, CLOSE_EVENT, Click};
use crate::api::SharedString;
use crate::components::gpui;
use crate::log;
use crate::utils::flow::{self, Value};
use crate::utils::hook::Hook;
use crate::utils::image::{Branch, Callees, Image, Slots, Survivors};
use crate::utils::ops::{Op, Target};

// os_notifications::Notification, moved into show. A Windows PathBuf ends in a flag the Unix one lacks, which moves
// everything after the second path up a word.
const PATH: usize = if cfg!(windows) { 0x20 } else { 0x18 };
const SHIFT: usize = 0x20 - PATH;
const NOTIFICATION: usize = 0x1b8 - SHIFT;
const ICON: usize = 0x40;
const TAG: usize = 0x90 - SHIFT;
const TITLE: usize = 0xa8 - SHIFT;
const BODY: usize = 0xc0 - SHIFT;

static SHOW: AtomicUsize = AtomicUsize::new(0);
static SESSION: AtomicUsize = AtomicUsize::new(0);
static TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
static CLOSED: AtomicUsize = AtomicUsize::new(0);
static QUEUE: Mutex<Vec<Desktop>> = Mutex::new(Vec::new());
static CLICKS: Mutex<Vec<(u64, Click)>> = Mutex::new(Vec::new());

struct Desktop {
    id: u64,
    title: String,
    body: String,
    icon: Option<PathBuf>,
}

// Box<dyn FnOnce(bool, &mut App)> of a zero-sized closure.
#[repr(C)]
struct Vtable {
    drop: usize,
    size: usize,
    align: usize,
    call_once: *const c_void,
}

// SAFETY: the vtable contains only immutable function pointers and layout data.
unsafe impl Sync for Vtable {}

static POSTED: Vtable = Vtable {
    drop: 0,
    size: 0,
    align: 1,
    call_once: posted as *const c_void,
};

extern "C-unwind" fn posted(_closure: usize, _shown: bool, _app: *mut c_void) {}

// Windows os_notifications::show: &Session, the Notification it moves, the posted callback and &mut App.
#[cfg(windows)]
type Show = extern "C-unwind" fn(*const u8, *mut u8, usize, *const Vtable, *mut c_void);
// The show Linux and macOS post with: &Session, the Notification it moves, no reply target, the options, the posted
// callback and &mut App.
#[cfg(not(windows))]
type Show = extern "C-unwind" fn(*const u8, *mut u8, usize, usize, *const [u8; 2], usize, *const Vtable, *mut c_void);
// The toast click handler: the launch argument as a &str, then the typed reply.
#[cfg(windows)]
type ToastClick = extern "C-unwind" fn(*const u8, usize, *mut c_void);
#[cfg(windows)]
type ToastDismissed = extern "system" fn(*const u8, *mut c_void, *mut c_void) -> i32;

#[cfg(target_os = "linux")]
type Action = extern "C-unwind" fn(*mut u8, *const u8, *const u8, usize) -> *mut u8;
#[cfg(target_os = "linux")]
type Closed = extern "C-unwind" fn(*mut c_void, *const u8, u32);

#[cfg(target_os = "macos")]
const RESPONSE_TAG: usize = 0x30;
#[cfg(target_os = "macos")]
type Response = extern "C-unwind" fn(*mut u8);

fn ours(tag: &[u8]) -> Option<(u64, Click)> {
    let id = core::str::from_utf8(tag)
        .ok()?
        .strip_prefix("kittycord-")?
        .parse::<u64>()
        .ok()?;
    let clicks = CLICKS.lock().unwrap_or_else(|err| err.into_inner());
    clicks.iter().find(|&&(known, _)| known == id).copied()
}

fn clicked(tag: &[u8]) {
    match ours(tag) {
        Some((id, Click::Plugin)) => crate::bridge::dispatch_event(CLICK_EVENT, json!({ "id": id })),
        Some((_, Click::Log)) => crate::components::settings::tabs::equicord::open_notification_log(),
        Some((_, Click::Restart)) => crate::patches::relaunch::request(),
        None => {}
    }
}

fn closed(tag: &[u8]) {
    if let Some((id, _)) = ours(tag) {
        crate::bridge::dispatch_event(CLOSE_EVENT, json!({ "id": id }));
    }
}

#[cfg(windows)]
extern "C-unwind" fn toast_clicked(launch: *const u8, len: usize, reply: *mut c_void) {
    // SAFETY: Phoenix passes the launch argument as a valid &str.
    let text = unsafe { core::slice::from_raw_parts(launch, len) };
    clicked(text.split(|&byte| byte == b'|').next().unwrap_or_default());
    // SAFETY: set before the entry is patched.
    let original: ToastClick = unsafe { transmute(TRAMPOLINE.load(Ordering::Acquire)) };
    original(launch, len, reply);
}

#[cfg(windows)]
extern "system" fn toast_dismissed(delegate: *const u8, toast: *mut c_void, args: *mut c_void) -> i32 {
    if let Ok(tag) = unsafe { SharedString::bytes_at(delegate.add(8), 64) } {
        closed(tag);
    }
    let original: ToastDismissed = unsafe { transmute(CLOSED.load(Ordering::Acquire)) };
    original(delegate, toast, args)
}

#[cfg(target_os = "macos")]
extern "C-unwind" fn response_clicked(response: *mut u8) {
    if let Ok(tag) = unsafe { SharedString::bytes_at(response.add(RESPONSE_TAG), 64) } {
        clicked(tag);
    }
    let original: Response = unsafe { transmute(TRAMPOLINE.load(Ordering::Acquire)) };
    original(response);
}

#[cfg(target_os = "macos")]
extern "C-unwind" fn response_dismissed(tag: *mut u8) {
    if let Ok(text) = unsafe { SharedString::bytes_at(tag, 64) } {
        closed(text);
    }
    let original: Response = unsafe { transmute(CLOSED.load(Ordering::Acquire)) };
    original(tag);
}

#[cfg(target_os = "linux")]
extern "C-unwind" fn action_invoked(out: *mut u8, notification: *const u8, action: *const u8, len: usize) -> *mut u8 {
    if let Ok(tag) = unsafe { SharedString::bytes_at(notification.add(TAG), 64) } {
        clicked(tag);
    }
    let original: Action = unsafe { transmute(TRAMPOLINE.load(Ordering::Acquire)) };
    original(out, notification, action, len)
}

#[cfg(target_os = "linux")]
extern "C-unwind" fn notification_closed(map: *mut c_void, notification: *const u8, id: u32) {
    if let Ok(tag) = unsafe { SharedString::bytes_at(notification.add(TAG), 64) } {
        closed(tag);
    }
    let original: Closed = unsafe { transmute(CLOSED.load(Ordering::Acquire)) };
    original(map, notification, id);
}

// A SmolStr has the layout of a SharedString, and Phoenix frees the one it moves in with the notification. `None`
// when Phoenix's allocator has no memory for a long text.
fn smol(text: &str) -> Option<[u8; 24]> {
    let text = SharedString::try_owned(text)?;
    // SAFETY: SharedString is three words with no Drop, so its bytes carry the one owner it holds.
    Some(unsafe { core::mem::transmute::<SharedString, [u8; 24]>(text) })
}

// What Phoenix's own restricted hours warning passes: no header, actions, reply or deep link.
fn notification(desktop: &Desktop) -> Option<[u8; NOTIFICATION]> {
    let mut out = [0; NOTIFICATION];
    for vec in [0x10, 0x28] {
        out[vec + 8] = 8;
    }
    for none in [ICON, 0x60 - SHIFT, 0x78 - SHIFT] {
        out[none..none + 8].fill(0xff);
    }
    for none in [0xd8, 0xf0, 0x108, 0x120, 0x138, 0x150, 0x198] {
        out[none - SHIFT] = 0xff;
    }
    out[TAG..TAG + 24].copy_from_slice(&smol(&format!("kittycord-{}", desktop.id))?);
    out[TITLE..TITLE + 24].copy_from_slice(&smol(&desktop.title)?);
    out[BODY..BODY + 24].copy_from_slice(&smol(&desktop.body)?);
    Some(out)
}

fn show_queued(app: *mut c_void) {
    let queued = std::mem::take(&mut *QUEUE.lock().unwrap_or_else(|err| err.into_inner()));
    // SAFETY: the session lookup takes the app and returns an Option<&Session>.
    let session: extern "C-unwind" fn(*mut c_void) -> *const u8 = unsafe { transmute(SESSION.load(Ordering::Relaxed)) };
    let session = session(app);
    if session.is_null() {
        return log("notifications: nobody is signed in, a desktop notification was dropped");
    }
    // SAFETY: located as os_notifications::show, whose arguments Show spells out.
    let show: Show = unsafe { transmute(SHOW.load(Ordering::Relaxed)) };
    for desktop in queued {
        let Some(mut notification) = notification(&desktop) else {
            log(&format!(
                "notifications: Phoenix's allocator had no memory for the text of desktop notification {}, it was dropped",
                desktop.id
            ));
            continue;
        };
        if let Some(icon) = &desktop.icon {
            let path = icon.to_string_lossy();
            let bytes = gpui::allocate(1, path.len());
            if !bytes.is_null() {
                // SAFETY: `bytes` holds `path.len()` bytes from Phoenix's allocator, which frees
                // the PathBuf it moves.
                unsafe { core::ptr::copy_nonoverlapping(path.as_ptr(), bytes, path.len()) };
                notification[ICON..ICON + 8].copy_from_slice(&path.len().to_le_bytes());
                notification[ICON + 8..ICON + 16].copy_from_slice(&(bytes as usize).to_le_bytes());
                notification[ICON + 16..ICON + 24].copy_from_slice(&path.len().to_le_bytes());
                if cfg!(windows) {
                    notification[ICON + 24] = 1;
                }
            }
        }
        #[cfg(windows)]
        show(session, notification.as_mut_ptr(), 1, &POSTED, app);
        #[cfg(not(windows))]
        show(session, notification.as_mut_ptr(), 0, 0, &[0, 1], 1, &POSTED, app);
    }
}

#[cfg(not(windows))]
pub fn watch_focus(app: *mut c_void) {
    let lookup = SESSION.load(Ordering::Relaxed);
    if lookup == 0 {
        return;
    }
    let lookup: extern "C-unwind" fn(*mut c_void) -> *const u8 = unsafe { transmute(lookup) };
    let session = lookup(app);
    super::card::note_focus(
        session.is_null() || crate::patches::message_alerts::focused(session.cast_mut().cast(), app).unwrap_or(true),
    );
}

pub fn available() -> bool {
    SHOW.load(Ordering::Relaxed) != 0
}

fn combine(icon: &[u8], picture: &[u8]) -> Option<Vec<u8>> {
    let decode = |bytes: &[u8]| {
        let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .ok()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(64 << 20);
        reader.limits(limits);
        reader.decode().ok()
    };
    let picture = decode(picture)?.thumbnail(768, 512).into_rgba8();
    let size = (picture.height() / 3).max(1);
    let icon = decode(icon)?.thumbnail(size, size).into_rgba8();
    let mut canvas = image::RgbaImage::new(picture.width() + size + 8, picture.height());
    image::imageops::overlay(&mut canvas, &icon, 0, 0);
    image::imageops::overlay(&mut canvas, &picture, i64::from(size + 8), 0);
    let mut bytes = std::io::Cursor::new(Vec::new());
    canvas.write_to(&mut bytes, image::ImageFormat::Png).ok()?;
    Some(bytes.into_inner())
}

pub fn show(id: u64, title: &str, body: &str, icon: Option<String>, image: Option<String>, click: Click) {
    {
        let mut clicks = CLICKS.lock().unwrap_or_else(|err| err.into_inner());
        if clicks.len() >= 128 {
            clicks.remove(0);
        }
        clicks.push((id, click));
    }
    let title: String = title.chars().take(200).collect();
    let body: String = body.chars().take(2000).collect();
    std::thread::spawn(move || {
        let icon = icon.as_deref().and_then(crate::api::rest::download_https);
        let picture = image.as_deref().and_then(crate::api::rest::download_https);
        let bytes = match (icon, picture) {
            (Some(icon), Some(picture)) => combine(&icon, &picture).or(Some(icon)),
            (icon, picture) => icon.or(picture),
        };
        let icon = bytes.and_then(|bytes| {
            let path = crate::home()
                .join("cache")
                .join(format!("notification-{}.png", id % 32));
            std::fs::create_dir_all(path.parent()?).ok()?;
            std::fs::write(&path, bytes).ok()?;
            Some(path)
        });
        QUEUE
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push(Desktop { id, title, body, icon });
        if let Err(refusal) = super::on_app(show_queued) {
            log(&format!(
                "notifications: a desktop notification was dropped: {refusal:?}"
            ));
        }
        super::wake();
    });
}

// Friend request alert -> os_notifications::show -> post, which logs at column 42 of os_notifications/mod.rs. Linux
// calls post itself with the options.
fn locate_show(image: &Image) -> Result<usize, String> {
    let alerts: Vec<usize> = image
        .find(b"friend request alert")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_bounds(site))
        .flat_map(|(start, end)| image.calls_in(start, end))
        .map(|(_, target)| target)
        .collect();
    image
        .choose_in_file(&[b"os_notifications/mod.rs"], 42, Survivors::Agree, |(post, _)| {
            if alerts.contains(&post) {
                return Ok(post);
            }
            let posters: Vec<usize> = image
                .call_refs(post)
                .into_iter()
                .filter_map(|site| image.function_start(site))
                .collect();
            let mut shows: Vec<usize> = alerts
                .iter()
                .copied()
                .filter(|target| posters.contains(target))
                .collect();
            shows.sort_unstable();
            shows.dedup();
            match shows[..] {
                [show] => Ok(show),
                _ => Err(format!("{} shows", shows.len())),
            }
        })
        .named("notification show")
}

// The tag before the first | of a toast's launch argument comes back to this handler on a click.
fn locate_click(image: &Image) -> Result<usize, String> {
    let mut handlers: Vec<usize> = image
        .find(b"toast click routed")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_start(site))
        .collect();
    handlers.sort_unstable();
    handlers.dedup();
    match handlers[..] {
        [handler] => Ok(handler),
        _ => Err(format!("toast click handler not unique ({} matches)", handlers.len())),
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn locate_dismiss(image: &Image, click: usize) -> Result<usize, String> {
    const DISMISSED_IID: u32 = 0x61c2_402f;
    let vtables = |function: usize| -> Vec<usize> {
        image.function_bounds(function).map_or_else(Vec::new, |(start, end)| {
            flow::addresses(image, start, end)
                .into_iter()
                .map(|(_, at)| at)
                .filter(|&at| image.slot(at, Slots::InCode).is_some())
                .collect()
        })
    };
    let invoke = |vtable: usize| image.slot(vtable + 0x18, Slots::InCode);
    let builders: Vec<usize> = image
        .call_refs(click)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .flat_map(|activated| image.pointer_refs(activated))
        .filter_map(|slot| slot.checked_sub(0x18))
        .flat_map(|vtable| image.lea_refs(vtable))
        .filter_map(|site| image.function_start(site))
        .flat_map(|maker| image.call_refs(maker))
        .filter_map(|site| image.function_start(site))
        .collect();
    let mut found: Vec<usize> = builders
        .iter()
        .flat_map(|&builder| image.callees(builder, Callees::DIRECT))
        .flat_map(vtables)
        .filter(|&vtable| {
            let Some((start, end)) = image
                .slot(vtable, Slots::InCode)
                .and_then(|query| image.function_bounds(query))
            else {
                return false;
            };
            let code = image.read(start, end - start).unwrap_or_default();
            iced_x86::Decoder::with_ip(64, code, start as u64, iced_x86::DecoderOptions::NONE)
                .into_iter()
                .any(|ins| ins.mnemonic() == iced_x86::Mnemonic::Cmp && ins.immediate32() == DISMISSED_IID)
        })
        .filter_map(invoke)
        .collect();
    found.sort_unstable();
    found.dedup();
    match found[..] {
        [invoke] => Ok(invoke),
        _ => Err(format!("toast dismiss handler not unique ({} matches)", found.len())),
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn locate_responses(image: &Image) -> Result<(usize, usize), String> {
    let [default, dismiss] = [
        b"_UNNotificationDefaultActionIdentifier".as_slice(),
        b"_UNNotificationDismissActionIdentifier",
    ]
    .map(|symbol| {
        image
            .macho_got_symbol(symbol)
            .map(|got| image.lea_refs(got))
            .unwrap_or_default()
    });
    let mut delegates: Vec<usize> = dismiss
        .iter()
        .filter_map(|&site| image.function_start(site))
        .filter(|&start| default.iter().any(|&site| image.function_start(site) == Some(start)))
        .collect();
    delegates.sort_unstable();
    delegates.dedup();
    let [delegate] = delegates[..] else {
        return Err(format!(
            "notification delegate not unique ({} matches)",
            delegates.len()
        ));
    };
    let (start, end) = image
        .function_bounds(delegate)
        .ok_or("notification delegate has no bounds")?;
    let after = dismiss
        .iter()
        .copied()
        .filter(|site| (start..end).contains(site))
        .min()
        .unwrap_or(end);
    let mut handlers = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Call(Target::Direct(target)) = insn.op
            && insn.at > after
            && !(start..end).contains(&target)
            && matches!(state.argument(0), Value::Stack(_))
            && image.call_refs(target).len() == 1
        {
            handlers.push(target);
        }
        ControlFlow::Continue(())
    });
    match handlers[..] {
        [dismissed, clicked] => Ok((clicked, dismissed)),
        _ => Err(format!("{} notification response handlers", handlers.len())),
    }
}

#[cfg_attr(windows, allow(dead_code))]
fn locate_signals(image: &Image) -> Result<(usize, usize), String> {
    let loops: Vec<usize> = image
        .find(b"/org/freedesktop/Notifications")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_start(site))
        .collect();
    let mut found: Vec<(usize, usize)> = image
        .find(b"action-")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_start(site))
        .flat_map(|action| {
            let mut sites = image.call_refs(action);
            sites.extend(image.through_slots(action, Branch::Call));
            sites
                .into_iter()
                .filter_map(|site| image.function_start(site))
                .filter(|caller| loops.contains(caller))
                .map(move |caller| (action, caller))
        })
        .collect();
    found.sort_unstable();
    found.dedup();
    let [(action, signals)] = found[..] else {
        return Err(format!("signal loop not unique ({} matches)", found.len()));
    };
    let (start, end) = image.function_bounds(signals).ok_or("signal loop has no bounds")?;
    let mut copied = false;
    let closed = flow::walk(image, start, end, |insn, state| {
        let Op::Call(target) = insn.op else {
            return ControlFlow::Continue(());
        };
        if copied {
            return ControlFlow::Break(match target {
                Target::Direct(target) => Some(target),
                Target::Slot(slot) => image.slot(slot, Slots::InImage),
                _ => None,
            });
        }
        copied = state.argument(2) == Value::Constant(0x1b0 - 8);
        ControlFlow::Continue(())
    })
    .flatten()
    .ok_or("closed notification handler not found")?;
    Ok((action, closed))
}

// The voice session lookup falls back to any signed-in account with a warning that names "voice". The fallback panics
// when there is no account window, so this returns the getter the lookup tries first, which returns null then.
fn locate_session(image: &Image) -> Result<usize, String> {
    let mut lookups = Vec::new();
    for fallback in image
        .find(b"call isn't bound to an account window; using a signed-in account")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_start(site))
    {
        let mut sites = image.call_refs(fallback);
        sites.extend(image.through_slots(fallback, Branch::CallOrJump));
        for site in sites {
            let Some((start, end)) = image.function_bounds(site) else {
                continue;
            };
            let asker = flow::walk(image, start, end, |insn, state| {
                if insn.at == site {
                    ControlFlow::Break(state.argument(0))
                } else {
                    ControlFlow::Continue(())
                }
            });
            if let Some(Value::Address(text)) = asker
                && image.read(text, 5) == Some(b"voice")
            {
                lookups.extend(
                    image
                        .branches(start, site, Callees::DIRECT_AND_SLOT_CALLS)
                        .first()
                        .map(|&(_, getter)| getter),
                );
            }
        }
    }
    lookups.sort_unstable();
    lookups.dedup();
    match lookups[..] {
        [lookup] => Ok(lookup),
        _ => Err(format!("session lookup not unique ({} matches)", lookups.len())),
    }
}

pub fn install(image: &Image) -> String {
    if cfg!(windows) && image.arm64 {
        return "no desktop notifications on arm64".to_owned();
    }
    let found = locate_show(image).and_then(|show| Ok((show, locate_session(image)?)));
    let (show, session) = match found {
        Ok(found) => found,
        Err(err) => return format!("desktop notifications: {err}"),
    };
    SESSION.store(session, Ordering::Relaxed);
    SHOW.store(show, Ordering::Relaxed);
    #[cfg(windows)]
    let handlers = locate_click(image).and_then(|click| Ok((click, locate_dismiss(image, click)?)));
    #[cfg(target_os = "linux")]
    let handlers = locate_signals(image);
    #[cfg(target_os = "macos")]
    let handlers = locate_responses(image);
    #[cfg(windows)]
    let callbacks = (toast_clicked as *const (), toast_dismissed as *const ());
    #[cfg(target_os = "linux")]
    let callbacks = (action_invoked as *const (), notification_closed as *const ());
    #[cfg(target_os = "macos")]
    let callbacks = (response_clicked as *const (), response_dismissed as *const ());
    let (click, close) = match handlers {
        Ok(found) => found,
        Err(err) => return format!("desktop notifications at {show:#x}, callbacks off: {err}"),
    };
    let hooked = unsafe {
        Hook::install_all(&[
            (click, callbacks.0 as usize, &TRAMPOLINE),
            (close, callbacks.1 as usize, &CLOSED),
        ])
    };
    if let Err((at, err)) = hooked {
        return format!("desktop notifications at {show:#x}, callback hook at {at:#x} failed: {err}");
    }
    format!("desktop notifications at {show:#x}, clicks at {click:#x}, closes at {close:#x}")
}

#[cfg(test)]
mod tests {
    use super::{Desktop, notification, smol};
    use crate::utils::image::testing::load;
    use crate::utils::pins::Pins;

    #[test]
    fn desktop_image_keeps_the_icon_beside_the_picture() {
        let png = |color| {
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::RgbaImage::from_pixel(60, 60, image::Rgba(color))
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            bytes.into_inner()
        };
        let icon = [255, 0, 0, 255];
        let picture = [0, 0, 255, 255];
        let bytes = super::combine(&png(icon), &png(picture)).unwrap();
        let result = image::load_from_memory(&bytes).unwrap().into_rgba8();
        assert_eq!(result.get_pixel(0, 0).0, icon);
        assert_eq!(result.get_pixel(result.width() - 1, 0).0, picture);
        assert!(super::combine(&[], &bytes).is_none());
    }

    #[test]
    fn short_text_goes_inline_after_its_length() {
        let inline = smol("nobody").unwrap();
        assert_eq!(&inline[..7], b"\x06nobody");
    }

    #[test]
    fn a_long_text_without_memory_from_phoenix_refuses_the_notification() {
        let long = "nobody sent a message long enough to need its own allocation";
        assert_eq!(smol(long), None);
        let desktop = Desktop {
            id: 1,
            title: "nobody".to_owned(),
            body: long.to_owned(),
            icon: None,
        };
        assert!(notification(&desktop).is_none());
    }

    #[test]
    fn locates_the_desktop_notification() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let mut pins = Pins::open(&image, "desktop_notifications");
            pins.address("show", super::locate_show(&image).unwrap());
            pins.address("session", super::locate_session(&image).unwrap());
            if variable == "KITTYCORD_TEST_PE" {
                let click = super::locate_click(&image).unwrap();
                pins.address("click", click);
                pins.address("dismiss", super::locate_dismiss(&image, click).unwrap());
            }
            if variable == "KITTYCORD_TEST_MACHO" {
                let (clicked, dismissed) = super::locate_responses(&image).unwrap();
                pins.address("response", clicked);
                pins.address("dismissed", dismissed);
            }
            if variable == "KITTYCORD_TEST_ELF" {
                let (action, closed) = super::locate_signals(&image).unwrap();
                pins.address("action", action);
                pins.address("closed", closed);
            }
        }
    }
}
