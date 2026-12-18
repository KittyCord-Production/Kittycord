// Windows only: the Linux build inlines os_notifications::show into its callers.
use core::ffi::c_void;
use core::mem::transmute;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;

use super::card::{CLICK_EVENT, Click};
use crate::api::SharedString;
use crate::components::gpui;
use crate::log;
use crate::utils::hook::Hook;
use crate::utils::image::{Image, Survivors};

const JOIN_CLOSURE: &[u8] = b"discord_desktop_voice::voice::op_runner::run<discord_desktop_voice::voice::joins::select_voice_channel<discord_desktop_voice::voice::joins::switch_to_voice_channel::{{closure}}>";

// os_notifications::Notification, moved into show.
const NOTIFICATION: usize = 0x1b8;
const ICON: usize = 0x40;
const TAG: usize = 0x90;
const TITLE: usize = 0xa8;
const BODY: usize = 0xc0;

static SHOW: AtomicUsize = AtomicUsize::new(0);
static SESSION: AtomicUsize = AtomicUsize::new(0);
static TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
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

// os_notifications::show: &Session, the Notification it moves, the posted callback and &mut App.
type Show = extern "C-unwind" fn(*const u8, *mut u8, usize, *const Vtable, *mut c_void);
// The toast click handler: the launch argument as a &str, then the typed reply.
type ToastClick = extern "C-unwind" fn(*const u8, usize, *mut c_void);

extern "C-unwind" fn toast_clicked(launch: *const u8, len: usize, reply: *mut c_void) {
    // SAFETY: Phoenix passes the launch argument as a valid &str.
    let text = unsafe { core::slice::from_raw_parts(launch, len) };
    let id = core::str::from_utf8(text)
        .ok()
        .and_then(|text| text.split('|').next()?.strip_prefix("kittycord-")?.parse::<u64>().ok());
    let click = id.and_then(|id| {
        let clicks = CLICKS.lock().unwrap_or_else(|err| err.into_inner());
        clicks.iter().find(|&&(known, _)| known == id).copied()
    });
    match click {
        Some((id, Click::Plugin)) => crate::bridge::dispatch_event(CLICK_EVENT, json!({ "id": id })),
        Some((_, Click::Log)) => crate::components::settings::tabs::equicord::open_notification_log(),
        Some((_, Click::Restart)) => crate::patches::relaunch::request(),
        None => {}
    }
    // SAFETY: set before the entry is patched.
    let original: ToastClick = unsafe { transmute(TRAMPOLINE.load(Ordering::Acquire)) };
    original(launch, len, reply);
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
    for none in [ICON, 0x60, 0x78] {
        out[none..none + 8].fill(0xff);
    }
    for none in [0xd8, 0xf0, 0x108, 0x120, 0x138, 0x150, 0x198] {
        out[none] = 0xff;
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
                notification[ICON + 24] = 1;
            }
        }
        show(session, notification.as_mut_ptr(), 1, &POSTED, app);
    }
}

pub fn available() -> bool {
    SHOW.load(Ordering::Relaxed) != 0
}

pub fn show(id: u64, title: &str, body: &str, icon: Option<String>, click: Click) {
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
        let icon = icon.and_then(|url| {
            let bytes = crate::api::rest::download_https(&url)?;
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

// Friend request alert -> os_notifications::show -> post, which logs at column 42 of
// os_notifications/mod.rs.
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

// switch_to_voice_channel starts with the active session.
fn locate_session(image: &Image) -> Result<usize, String> {
    let mut starts: Vec<usize> = image
        .find(JOIN_CLOSURE)
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_start(site))
        .collect();
    starts.sort_unstable();
    starts.dedup();
    let mut entries = Vec::new();
    for mut function in starts {
        for _ in 0..8 {
            let mut callers: Vec<usize> = image
                .callers(function)
                .into_iter()
                .filter_map(|site| image.function_start(site))
                .collect();
            callers.sort_unstable();
            callers.dedup();
            let [caller] = callers[..] else { break };
            function = caller;
        }
        entries.push(function);
    }
    entries.sort_unstable();
    entries.dedup();
    let [entry] = entries[..] else {
        return Err(format!("voice join entry not unique ({} matches)", entries.len()));
    };
    let (start, end) = image.function_bounds(entry).ok_or("voice join has no bounds")?;
    image
        .calls_in(start, end)
        .into_iter()
        .map(|(_, target)| target)
        .find(|target| !(start..end).contains(target))
        .ok_or_else(|| "session lookup not found".to_owned())
}

pub fn install(image: &Image) -> String {
    if image.arm64 {
        return "no desktop notifications on arm64".to_owned();
    }
    let found = locate_show(image).and_then(|show| Ok((show, locate_click(image)?, locate_session(image)?)));
    let (show, click, session) = match found {
        Ok(found) => found,
        Err(err) => return format!("desktop notifications: {err}"),
    };
    // SAFETY: click starts the toast click handler, whose ABI ToastClick matches.
    match unsafe { Hook::install(click, toast_clicked as *const () as usize, &TRAMPOLINE) } {
        Ok(_) => {
            SESSION.store(session, Ordering::Relaxed);
            SHOW.store(show, Ordering::Relaxed);
            format!("desktop notifications at {show:#x}, clicks at {click:#x}")
        }
        Err(err) => format!("desktop notifications: click hook failed: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{Desktop, notification, smol};
    use crate::utils::image::testing::load;
    use crate::utils::pins::Pins;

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
        let Some((_memory, image)) = load("KITTYCORD_TEST_PE") else {
            return;
        };
        if image.arm64 {
            return;
        }
        let mut pins = Pins::open(&image, "desktop_notifications");
        pins.address("show", super::locate_show(&image).unwrap());
        pins.address("click", super::locate_click(&image).unwrap());
        pins.address("session", super::locate_session(&image).unwrap());
    }
}
