use std::ffi::c_void;
#[cfg(target_arch = "x86_64")]
use std::sync::atomic::{AtomicU8, AtomicU64};
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(target_arch = "x86_64")]
use std::time::{SystemTime, UNIX_EPOCH};

use super::locate::functions_referencing;
#[cfg(any(test, target_arch = "x86_64"))]
use super::locate::x86_entry;
use crate::api::settings_model;
use crate::components::settings::tabs::cloud;
use crate::utils::hook::Hook;
use crate::utils::image::Image;

#[cfg(target_arch = "aarch64")]
static MAC_OPEN_URL_TRAMP: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_arch = "aarch64")]
static PLATFORM_OPEN_URL_TRAMP: AtomicUsize = AtomicUsize::new(0);
static DISPATCH_EVENT_TRAMP: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_arch = "x86_64")]
static OPEN_URL_TRAMP: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_arch = "x86_64")]
static LAST_MIDDLE_CLICK_MS: AtomicU64 = AtomicU64::new(0);
pub fn no_f1_ready() -> bool {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        DISPATCH_EVENT_TRAMP.load(Ordering::Acquire) != 0
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        false
    }
}
#[cfg(target_arch = "x86_64")]
static HELD_BUTTONS: AtomicU8 = AtomicU8::new(0);

const MOUSE_DOWN: u32 = 10;
const MOUSE_UP: u32 = 11;
const MOUSE_MOVE: u32 = 13;
#[cfg(target_arch = "x86_64")]
const SCROLL_WHEEL: u32 = 15;
const BUTTON: usize = 0x18;
const RIGHT: u8 = 3;
#[cfg(target_arch = "x86_64")]
const MIDDLE: u8 = 4;
#[cfg(all(windows, target_arch = "x86_64"))]
const LEFT: u8 = 2;
const KEY_DOWN: u32 = 7;
const KEY_UP: u32 = 8;
const MODIFIERS_CHANGED: u32 = 9;

#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpenUrl {
    Target(usize),
    Platform(usize),
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
pub struct MiddleClickTweaksTargets {
    pub mac_open_url: usize,
    pub platform_open_url: usize,
}

#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
pub fn locate_middle_click_tweaks(image: &Image) -> Result<MiddleClickTweaksTargets, String> {
    let shims = functions_referencing(image, b"openURL:\0");
    if shims.len() != 1 {
        return Err(format!(
            "NSWorkspace::openURL: shim not unique ({} matches)",
            shims.len()
        ));
    }
    let shim = *shims.iter().next().unwrap();
    let mut callers: Vec<usize> = image
        .call_refs(shim)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    callers.sort_unstable();
    callers.dedup();
    // 2.0.101700 renamed the crate to gpui_platform_macos.
    let mut gpui_refs = functions_referencing(image, b"gpui_macos::platform");
    gpui_refs.extend(functions_referencing(image, b"gpui_platform_macos::platform"));
    let plat_refs = functions_referencing(image, b"NSWorkspace found no application to open it");
    let mut mac_hits: Vec<usize> = callers.iter().copied().filter(|f| gpui_refs.contains(f)).collect();
    // 2.0.101828 added a second gpui caller of openURL:, only open_url builds its NSURL with URLWithString:.
    if mac_hits.len() > 1 {
        let parse = functions_referencing(image, b"URLWithString:\0");
        mac_hits.retain(|&function| {
            image
                .function_bounds(function)
                .is_some_and(|(start, end)| image.calls_in(start, end).iter().any(|(_, to)| parse.contains(to)))
        });
    }
    let plat_hits: Vec<usize> = callers.iter().copied().filter(|f| plat_refs.contains(f)).collect();
    let [mac_open_url] = mac_hits[..] else {
        return Err(format!("MacPlatform::open_url not unique ({} matches)", mac_hits.len()));
    };
    let [platform_open_url] = plat_hits[..] else {
        return Err(format!(
            "discord_desktop_platform::open_url not unique ({} matches)",
            plat_hits.len()
        ));
    };
    Ok(MiddleClickTweaksTargets {
        mac_open_url,
        platform_open_url,
    })
}

#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub(crate) fn locate_dispatch_event(image: &Image) -> Result<usize, String> {
    let names = |table: usize, relative: bool| {
        [(1, &b"key_up"[..]), (2, &b"modifiers_changed"[..])]
            .into_iter()
            .all(|(at, name)| {
                let entry = if relative {
                    image
                        .try_read_i32(table + at * size_of::<i32>())
                        .map(|offset| table.wrapping_add_signed(offset as isize))
                } else {
                    image.read_uint(table + at * size_of::<usize>(), size_of::<usize>())
                };
                entry.and_then(|entry| image.read(entry, name.len())) == Some(name)
            })
    };
    let key_down = image.find(b"key_down");
    let mut tables: Vec<usize> = key_down
        .iter()
        .flat_map(|&name| image.pointer_refs(name))
        .filter(|&table| names(table, false))
        .collect();
    if tables.is_empty() {
        tables = key_down
            .iter()
            .flat_map(|&name| image.relative_refs(name))
            .filter(|&table| names(table, true))
            .collect();
    }
    let mut found: Vec<usize> = tables
        .into_iter()
        .flat_map(|table| image.lea_refs(table))
        .filter_map(|site| image.function_start(site))
        .collect();
    found.sort_unstable();
    found.dedup();
    let [dispatch_event] = found[..] else {
        return Err(format!("Window::dispatch_event not unique ({} matches)", found.len()));
    };
    Ok(dispatch_event)
}

#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub(crate) fn locate_open_url(image: &Image) -> Result<OpenUrl, String> {
    if image.read(image.base, 2) == Some(&b"MZ"[..]) {
        let reveal = functions_referencing(image, b"Opening target parent folder");
        let mut found: Vec<usize> = image
            .find(b"Unable to open target: ")
            .into_iter()
            .flat_map(|at| [at, at - 1])
            .flat_map(|at| image.lea_refs(at))
            .filter_map(|site| image.function_start(site))
            .filter(|function| !reveal.contains(function))
            .collect();
        found.sort_unstable();
        found.dedup();
        // 2.0.101700 split the url opener from the file opener, both log the same failure.
        if found.len() > 1 {
            let urls: Vec<usize> = image
                .find(b"Opening url: ")
                .into_iter()
                .flat_map(|at| image.lea_refs(at - 1))
                .filter_map(|site| image.function_start(site))
                .collect();
            found.retain(|function| urls.contains(function));
        }
        let [open_target] = found[..] else {
            return Err(format!("open_target not unique ({} matches)", found.len()));
        };
        return Ok(OpenUrl::Target(open_target));
    }
    let open_uri: Vec<usize> = image
        .functions_at_column(b"linux/platform.rs", 47)
        .into_iter()
        .map(|(start, _)| start)
        .collect();
    let wayland = image.functions_at_column(b"wayland/client.rs", 41);
    let found: Vec<usize> = image
        .functions_at_column(b"x11/client.rs", 23)
        .into_iter()
        .filter(|function| wayland.contains(function))
        .filter(|&(start, end)| image.calls_in(start, end).iter().any(|(_, to)| open_uri.contains(to)))
        .map(|(start, _)| start)
        .collect();
    let [open_url] = found[..] else {
        return Err(format!("LinuxPlatform::open_url not unique ({} matches)", found.len()));
    };
    Ok(OpenUrl::Platform(open_url))
}

#[cfg(target_arch = "x86_64")]
fn entries(image: &Image) -> Result<(usize, OpenUrl), String> {
    let mut dispatch_event = locate_dispatch_event(image)?;
    // The toolbox checked the entry before it hooked it, now it starts with our own jump.
    if DISPATCH_EVENT_TRAMP.load(Ordering::Acquire) == 0 {
        dispatch_event = x86_entry(image, dispatch_event, 3)?;
    }
    let open_url = match locate_open_url(image)? {
        OpenUrl::Target(target) => OpenUrl::Target(x86_entry(image, target, 1)?),
        OpenUrl::Platform(target) => OpenUrl::Platform(x86_entry(image, target, 3)?),
    };
    Ok((dispatch_event, open_url))
}

#[cfg(target_arch = "x86_64")]
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn is_media_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    if lower.contains("cdn.discordapp.com/")
        || lower.contains("media.discordapp.net/")
        || lower.contains("images-ext-")
        || lower.contains("tenor.com/")
        || lower.contains("giphy.com/")
    {
        return true;
    }
    let path = lower.split(['?', '#']).next().unwrap_or("");
    [
        ".png", ".jpg", ".jpeg", ".gif", ".webp", ".avif", ".bmp", ".svg", ".mp4", ".webm", ".mov", ".m4v", ".mp3",
        ".ogg", ".wav", ".flac",
    ]
    .iter()
    .any(|ext| path.ends_with(ext))
}

// The cloud's authorization waits for its redirect here.
pub fn catches_urls() -> bool {
    #[cfg(target_arch = "x86_64")]
    let tramp = &OPEN_URL_TRAMP;
    #[cfg(target_arch = "aarch64")]
    let tramp = &MAC_OPEN_URL_TRAMP;
    tramp.load(Ordering::Acquire) != 0
}

fn should_block_url(url_ptr: *const u8, url_len: usize) -> bool {
    let url = if !url_ptr.is_null() && url_len > 0 && url_len <= 16_384 {
        std::str::from_utf8(unsafe { std::slice::from_raw_parts(url_ptr, url_len) }).unwrap_or("")
    } else {
        ""
    };
    if cloud::take_redirect(url) {
        return true;
    }
    if !settings_model::get_or("plugins.MiddleClickTweaks.enabled", false) {
        return false;
    }
    let scope = settings_model::value("plugins.MiddleClickTweaks.openScope")
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "none".to_owned());
    if scope == "none" {
        return false;
    }
    let threshold = settings_model::value("plugins.MiddleClickTweaks.pasteThreshold")
        .and_then(|v| v.as_f64())
        .map(|n| n.round().max(1.0) as u64)
        .unwrap_or(100);
    #[cfg(target_os = "macos")]
    if crate::patches::macos_appkit::ms_since_middle_click() > threshold {
        return false;
    }
    #[cfg(target_arch = "x86_64")]
    if now_ms().saturating_sub(LAST_MIDDLE_CLICK_MS.load(Ordering::Acquire)) > threshold {
        return false;
    }
    #[cfg(not(any(target_os = "macos", target_arch = "x86_64")))]
    {
        let _ = threshold;
        return false;
    }
    match scope.as_str() {
        "both" => true,
        "media" => is_media_url(url),
        "links" => !is_media_url(url),
        _ => false,
    }
}

#[cfg(target_arch = "aarch64")]
extern "C" fn mac_open_url_detour(platform: *const c_void, url_ptr: *const u8, url_len: usize) {
    if should_block_url(url_ptr, url_len) {
        return;
    }
    let orig = MAC_OPEN_URL_TRAMP.load(Ordering::Acquire);
    let f: extern "C" fn(*const c_void, *const u8, usize) = unsafe { std::mem::transmute(orig) };
    f(platform, url_ptr, url_len);
}

#[cfg(target_arch = "aarch64")]
extern "C" fn platform_open_url_detour(this: *const c_void, url_ptr: *const u8, url_len: usize) -> *mut c_void {
    if should_block_url(url_ptr, url_len) {
        return std::ptr::null_mut();
    }
    let orig = PLATFORM_OPEN_URL_TRAMP.load(Ordering::Acquire);
    let f: extern "C" fn(*const c_void, *const u8, usize) -> *mut c_void = unsafe { std::mem::transmute(orig) };
    f(this, url_ptr, url_len)
}

#[cfg(target_arch = "aarch64")]
pub fn install(image: &Image) -> String {
    match locate_middle_click_tweaks(image) {
        Ok(targets) => {
            let ha = unsafe {
                Hook::install(
                    targets.mac_open_url,
                    mac_open_url_detour as *const () as usize,
                    &MAC_OPEN_URL_TRAMP,
                )
            };
            let hb = unsafe {
                Hook::install(
                    targets.platform_open_url,
                    platform_open_url_detour as *const () as usize,
                    &PLATFORM_OPEN_URL_TRAMP,
                )
            };
            match (ha, hb) {
                (Ok(ha), Ok(hb)) => {
                    std::mem::forget(ha);
                    std::mem::forget(hb);
                    format!(
                        "MiddleClickTweaks: hooked open_url at {:#x} and {:#x}",
                        targets.mac_open_url - image.base,
                        targets.platform_open_url - image.base,
                    )
                }
                (ra, rb) => format!(
                    "MiddleClickTweaks: hook failed (mac={:?}, plat={:?})",
                    ra.err(),
                    rb.err()
                ),
            }
        }
        Err(e) => format!("MiddleClickTweaks: {e}"),
    }
}

static TEXT_FOCUS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

#[cfg(any(test, target_arch = "x86_64"))]
fn text_focus_offset(image: &Image) -> Result<usize, String> {
    use iced_x86::{Mnemonic, OpKind, Register};

    let roots = functions_referencing(image, b"window root");
    let [root] = roots
        .into_iter()
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| "window root not unique")?;
    let draw = image
        .only_caller(root)
        .and_then(|site| image.function_start(site))
        .ok_or("Window::draw not unique")?;
    let (_, code) = super::locate::x86_body(image, draw).ok_or("Window::draw missing")?;
    let mut offsets = code.windows(11).filter_map(|ops| {
        let [old, index, new, rest @ ..] = ops else { return None };
        let offset = u16::try_from(old.memory_displacement64()).ok()? as u64;
        let window = old.memory_base();
        if matches!(window, Register::None | Register::RIP | Register::RSP | Register::RBP)
            || ![old, index, new].iter().all(|op| {
                op.mnemonic() == Mnemonic::Mov
                    && op.memory_base() == window
                    && op.memory_index() == Register::None
                    && op.memory_size().size() == 4
            })
            || old.op1_kind() != OpKind::Memory
            || index.op1_kind() != OpKind::Memory
            || index.memory_displacement64() != offset + 4
            || new.op0_kind() != OpKind::Memory
            || new.memory_displacement64() != offset
        {
            return None;
        }
        let rest = match rest {
            [reload, tail @ ..] if reload.mnemonic() == Mnemonic::Mov && reload.memory_base() == Register::RSP => tail,
            _ => rest,
        };
        let [store, before, had, after, has, changed, branch, ..] = rest else {
            return None;
        };
        (store.mnemonic() == Mnemonic::Mov
            && store.op0_kind() == OpKind::Memory
            && store.memory_base() == window
            && store.memory_index() == Register::None
            && store.memory_size().size() == 4
            && store.memory_displacement64() == offset + 4
            && before.mnemonic() == Mnemonic::Test
            && before.op0_register() == old.op0_register()
            && before.op1_register() == old.op0_register()
            && after.mnemonic() == Mnemonic::Test
            && after.op0_register() == new.op1_register()
            && after.op1_register() == new.op1_register()
            && had.mnemonic() == Mnemonic::Setne
            && has.mnemonic() == Mnemonic::Setne
            && changed.mnemonic() == Mnemonic::Xor
            && changed.op0_register() == has.op0_register()
            && changed.op1_register() == had.op0_register()
            && branch.mnemonic() == Mnemonic::Je)
            .then_some(offset as usize)
    });
    let offset = offsets.next().ok_or("focused text input missing")?;
    if offsets.next().is_some() {
        return Err("focused text input not unique".into());
    }
    Ok(offset)
}

type DispatchEvent = extern "Rust" fn(*mut c_void, *const u8, *mut c_void) -> (bool, bool);

extern "Rust" fn dispatch_event_detour<const KEYBOARD_ONLY: bool>(
    window: *mut c_void,
    event: *const u8,
    cx: *mut c_void,
) -> (bool, bool) {
    // SAFETY: set before the entry is patched.
    let original: DispatchEvent = unsafe { std::mem::transmute(DISPATCH_EVENT_TRAMP.load(Ordering::Acquire)) };
    // SAFETY: the validated dispatch entry receives a PlatformInput with its discriminant at zero.
    let kind = unsafe { event.cast::<u32>().read() };
    if matches!(kind, MOUSE_DOWN | MOUSE_UP | MOUSE_MOVE) {
        let at = if kind == MOUSE_MOVE { 0x04 } else { 0x08 };
        // SAFETY: a mouse_move keeps its window position in logical pixels at 0x04, a mouse_down or mouse_up at 0x08 and
        // its button at BUTTON.
        let (position, released) = unsafe {
            (
                event.add(at).cast::<[f32; 2]>().read_unaligned(),
                kind == MOUSE_UP && event.add(BUTTON).read() == RIGHT,
            )
        };
        crate::plugin_api::badges::full_profile::mouse_input(position, released);
    }
    if KEYBOARD_ONLY {
        let name = match kind {
            KEY_DOWN => "equicord:keydown",
            KEY_UP => "equicord:keyup",
            _ => return original(window, event, cx),
        };
        if !crate::api::gateway::has_after(name) {
            return original(window, event, cx);
        }
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    let toolbox = crate::plugins::kittycord_toolbox::PLUGIN.enabled();
    #[cfg(all(windows, target_arch = "x86_64"))]
    let surface_focus = crate::components::gpui::tracks_surface_focus_input();
    #[cfg(all(windows, target_arch = "x86_64"))]
    if surface_focus && kind == MOUSE_DOWN {
        crate::components::gpui::note_surface_focus_input(window, false);
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    if surface_focus && matches!(kind, MOUSE_DOWN | MOUSE_UP) {
        crate::components::gpui::request_surface_popup(window, false);
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    if kind == KEY_DOWN && (surface_focus || toolbox) {
        // SAFETY: the validated dispatch entry receives a PlatformInput; key-down owns these String and modifier fields.
        let handled = std::panic::catch_unwind(|| unsafe {
            let key = event.add(0x10).cast::<*const u8>().read_unaligned();
            let size = event.add(0x18).cast::<usize>().read_unaligned();
            if key.is_null() || !(1..=8).contains(&size) {
                return false;
            }
            let Ok(key) = std::str::from_utf8(std::slice::from_raw_parts(key, size)) else {
                return false;
            };
            if surface_focus && matches!(key, "tab" | "left" | "right" | "up" | "down" | "enter" | "space") {
                crate::components::gpui::note_surface_focus_input(window, true);
            }
            if surface_focus && matches!(key, "enter" | "space") {
                crate::components::gpui::request_surface_popup(window, true);
            }
            if event.add(0x38).cast::<u32>().read_unaligned() != 0 {
                return false;
            }
            if key == "escape" {
                return crate::components::gpui::with_input_app(cx, || {
                    if toolbox {
                        crate::plugins::kittycord_toolbox::dismiss_on_escape();
                    }
                    false
                });
            }
            toolbox
                && matches!(key, "left" | "right" | "up" | "down" | "enter")
                && crate::components::gpui::with_input_app(cx, || {
                    crate::plugins::kittycord_toolbox::navigate(key, window, cx)
                })
        })
        .unwrap_or(false);
        if handled {
            return (false, true);
        }
    }
    if matches!(kind, KEY_DOWN | KEY_UP | MODIFIERS_CHANGED) {
        use crate::api::gateway::{self, Verdict};

        // SAFETY: the validated dispatch entry receives a PlatformInput. Key events keep the key String at 0x08,
        // key_char Option<String> at 0x20, modifiers at 0x38 and is_held at 0x40, modifiers_changed its modifiers at 0x04.
        // Window::draw swaps the focused text input FocusId here. Its generation is zero for None.
        let prevented = std::panic::catch_unwind(|| unsafe {
            let held = |at: usize| {
                let flags = event.add(at).cast::<[u8; 4]>().read_unaligned();
                serde_json::json!({ "ctrl": flags[0] != 0, "alt": flags[1] != 0, "shift": flags[2] != 0, "meta": flags[3] != 0 })
            };
            if kind == MODIFIERS_CHANGED {
                gateway::emit("equicord:modifiers", &held(0x04).to_string());
                return false;
            }
            let text = |at: usize| {
                let capacity = event.add(at).cast::<usize>().read_unaligned();
                if capacity > isize::MAX as usize {
                    return None;
                }
                let pointer = event.add(at + 8).cast::<*const u8>().read_unaligned();
                let size = event.add(at + 16).cast::<usize>().read_unaligned();
                if pointer.is_null() || size > capacity || !(1..=32).contains(&size) {
                    return None;
                }
                std::str::from_utf8(std::slice::from_raw_parts(pointer, size)).ok()
            };
            let Some(key) = text(0x08) else { return false };
            if kind == KEY_DOWN && key == "f1" && crate::plugin_api::tweaks::Tweak::NoF1.active() {
                return true;
            }
            let mut data = held(0x38);
            data["textInputFocused"] = TEXT_FOCUS.get().map(|&offset| window.byte_add(offset).cast::<u32>().read_unaligned() != 0).into();
            data["key"] = key.into();
            data["keyChar"] = text(0x20).into();
            if kind == KEY_UP {
                gateway::emit("equicord:keyup", &data.to_string());
                return false;
            }
            data["repeat"] = (event.add(0x40).read() != 0).into();
            let data = data.to_string();
            if KEYBOARD_ONLY {
                gateway::emit("equicord:keydown", &data);
                return false;
            }
            let verdict = gateway::local("equicord:keydown", data.clone());
            gateway::emit("equicord:keydown", &data);
            matches!(verdict, Some(Verdict::Drop))
        })
        .unwrap_or(false);
        // The key strings of a prevented event are never freed, a few bytes per press.
        if prevented {
            return (false, true);
        }
    }
    #[cfg(target_arch = "x86_64")]
    if kind == SCROLL_WHEEL && crate::api::gateway::has_after("equicord:wheel") {
        // SAFETY: a scroll PlatformInput keeps its ScrollDelta tag (0 pixels, 1 lines) at 0x04, the delta at 0x08
        // and its modifiers at 0x18. Phoenix counts scrolling up and left as positive, the DOM down and right.
        let data = unsafe {
            let delta = event.add(0x08).cast::<[f32; 2]>().read_unaligned();
            let flags = event.add(0x18).cast::<[u8; 4]>().read_unaligned();
            serde_json::json!({
                "deltaX": 0.0 - delta[0],
                "deltaY": 0.0 - delta[1],
                "deltaMode": event.add(0x04).cast::<u32>().read_unaligned(),
                "ctrl": flags[0] != 0, "alt": flags[1] != 0, "shift": flags[2] != 0, "meta": flags[3] != 0,
            })
        };
        crate::api::gateway::emit("equicord:wheel", &data.to_string());
    }
    #[cfg(target_arch = "x86_64")]
    // SAFETY: event is the PlatformInput being dispatched. Its kind is a u32 at 0, and a
    // mouse_down or mouse_up keeps its button at BUTTON.
    if matches!(kind, MOUSE_DOWN | MOUSE_UP) && unsafe { event.add(BUTTON).read() == MIDDLE } {
        LAST_MIDDLE_CLICK_MS.store(now_ms(), Ordering::Release);
    }
    #[cfg(target_arch = "x86_64")]
    if matches!(kind, MOUSE_DOWN | MOUSE_UP) {
        use crate::api::gateway::{self, Verdict};

        // Phoenix's buttons are back 0, forward 1, left 2, right 3, middle 4, the DOM's left 0, middle 1, right 2,
        // back 3, forward 4.
        // SAFETY: a mouse_down or mouse_up keeps its button at BUTTON.
        let button = usize::from(unsafe { event.add(BUTTON).read() }.min(4));
        let bit = [8, 16, 1, 2, 4][button];
        if kind == MOUSE_DOWN {
            HELD_BUTTONS.fetch_or(bit, Ordering::AcqRel);
        } else {
            let held = HELD_BUTTONS.fetch_and(!bit, Ordering::AcqRel) & !bit;
            let aux = button != 2;
            let listens = |event: &str| gateway::has_before(event) || gateway::has_after(event);
            if listens("equicord:mouseup") || aux && listens("equicord:auxclick") {
                // SAFETY: a mouse_up keeps its window position in logical pixels at 0x08, its click count at 0x10
                // and its modifiers right after the button.
                let data = unsafe {
                    let position = event.add(0x08).cast::<[f32; 2]>().read_unaligned();
                    let flags = event.add(BUTTON + 1).cast::<[u8; 4]>().read_unaligned();
                    serde_json::json!({
                        "button": ([3, 4, 0, 2, 1][button]),
                        "buttons": held,
                        "clientX": position[0],
                        "clientY": position[1],
                        "detail": event.add(0x10).cast::<usize>().read_unaligned(),
                        "ctrl": flags[0] != 0, "alt": flags[1] != 0, "shift": flags[2] != 0, "meta": flags[3] != 0,
                    })
                    .to_string()
                };
                let mut prevented = matches!(gateway::local("equicord:mouseup", data.clone()), Some(Verdict::Drop));
                gateway::emit("equicord:mouseup", &data);
                if aux {
                    prevented |= matches!(gateway::local("equicord:auxclick", data.clone()), Some(Verdict::Drop));
                    gateway::emit("equicord:auxclick", &data);
                }
                if prevented {
                    return (false, true);
                }
            }
        }
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    if kind == MOUSE_UP && unsafe { event.add(BUTTON).read() == LEFT } {
        use crate::plugin_api::surface_classes::{SurfaceEvent, event_mask};

        if event_mask("userArea") & SurfaceEvent::Move.mask() != 0 {
            return crate::components::gpui::release_user_area_drag(window, || original(window, event, cx));
        }
    }
    original(window, event, cx)
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn open_target_detour(target: *const usize) -> usize {
    // SAFETY: target is the String open_target opens: capacity, pointer, length.
    let (url_ptr, url_len) = unsafe { (target.add(1).read() as *const u8, target.add(2).read()) };
    if should_block_url(url_ptr, url_len) {
        return 0;
    }
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(*const usize) -> usize =
        unsafe { std::mem::transmute(OPEN_URL_TRAMP.load(Ordering::Acquire)) };
    original(target)
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn open_url_detour(platform: *const c_void, url_ptr: *const u8, url_len: usize) {
    if should_block_url(url_ptr, url_len) {
        return;
    }
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(*const c_void, *const u8, usize) =
        unsafe { std::mem::transmute(OPEN_URL_TRAMP.load(Ordering::Acquire)) };
    original(platform, url_ptr, url_len);
}

#[cfg(any(windows, target_os = "macos", target_arch = "aarch64"))]
pub(crate) fn install_keyboard(image: &Image) -> String {
    #[cfg(all(windows, target_arch = "x86_64"))]
    let label = "toolbox keyboard";
    #[cfg(any(target_os = "macos", target_arch = "aarch64"))]
    let label = "keyboard";
    if DISPATCH_EVENT_TRAMP.load(Ordering::Acquire) != 0 {
        return format!("{label}: ready");
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    let entry = locate_dispatch_event(image).and_then(|at| x86_entry(image, at, 3));
    #[cfg(any(target_os = "macos", target_arch = "aarch64"))]
    let entry = passive_keyboard_entry(image);
    let target = match entry {
        Ok(at) => at,
        Err(error) => return format!("{label}: {error}"),
    };
    // SAFETY: the shared dispatch locator validates all three arguments.
    match unsafe {
        Hook::install(
            target,
            dispatch_event_detour::<{ cfg!(any(target_os = "macos", target_arch = "aarch64")) }> as *const () as usize,
            &DISPATCH_EVENT_TRAMP,
        )
    } {
        Ok(hook) => {
            std::mem::forget(hook);
            format!("{label}: ready")
        }
        Err(error) => format!("{label}: {error}"),
    }
}

#[cfg(target_arch = "x86_64")]
pub fn install(image: &Image) -> String {
    match text_focus_offset(image) {
        Ok(offset) => {
            let _ = TEXT_FOCUS.set(offset);
        }
        Err(error) => crate::log(&format!("keyboard: {error}")),
    }
    let (dispatch_event, open_url) = match entries(image) {
        Ok(found) => found,
        Err(err) => return format!("MiddleClickTweaks: {err}"),
    };
    let (open_url, open_url_detour) = match open_url {
        OpenUrl::Target(target) => (target, open_target_detour as *const () as usize),
        OpenUrl::Platform(target) => (target, open_url_detour as *const () as usize),
    };
    if DISPATCH_EVENT_TRAMP.load(Ordering::Acquire) != 0 {
        // SAFETY: the dispatch hook is already shared; the validated URL wrapper still needs its own hook.
        return match unsafe { Hook::install(open_url, open_url_detour, &OPEN_URL_TRAMP) } {
            Ok(hook) => {
                std::mem::forget(hook);
                "MiddleClickTweaks: reused input dispatch and installed URL hook".into()
            }
            Err(error) => format!("MiddleClickTweaks: {error}"),
        };
    }
    // SAFETY: dispatch_event starts Window::dispatch_event(&mut Window, PlatformInput, &mut App),
    // which returns (bool, bool) in two registers like the detour. open_url starts open_target(&String)
    // returning io::Result<()> on Windows, or LinuxPlatform::open_url(&self, &str) on Linux. None
    // reads a stack argument.
    match unsafe {
        Hook::install_all(&[
            (
                dispatch_event,
                dispatch_event_detour::<false> as *const () as usize,
                &DISPATCH_EVENT_TRAMP,
            ),
            (open_url, open_url_detour, &OPEN_URL_TRAMP),
        ])
    } {
        Ok(()) => format!(
            "MiddleClickTweaks: hooked dispatch_event at {:#x} and open_url at {:#x}",
            dispatch_event - image.base,
            open_url - image.base,
        ),
        Err((position, err)) => format!("MiddleClickTweaks: hook {position} failed: {err}"),
    }
}

#[cfg(any(test, target_os = "macos", target_arch = "aarch64"))]
fn passive_keyboard_entry(image: &Image) -> Result<usize, String> {
    use crate::utils::arm64::{self, Ins};
    use crate::utils::ops::{self, Op, Operand, Reg, Target};

    let entry = locate_dispatch_event(image)?;
    let (_, end) = image.function_bounds(entry).ok_or("missing dispatch bounds")?;
    let pe_or_elf_arm64 = image.arm64 && matches!(image.read(image.base, 2), Some(b"MZ" | b"\x7fE"));
    let args = if image.arm64 { [0, 1, 2] } else { [7, 6, 2] };
    let code = ops::code(image, entry, entry + 512);
    if !args.iter().all(|&r| {
        let bit = Reg(r).bit();
        code.iter()
            .take_while(|ins| !matches!(ins.op, Op::Call(Target::Direct(_))))
            .find(|ins| (ins.reads | ins.writes) & bit != 0)
            .is_some_and(|ins| ins.reads & bit != 0)
    }) {
        return Err("missing dispatch arguments".into());
    }
    if pe_or_elf_arm64 {
        crate::utils::arguments::forwards(image, entry, 3).map_err(|err| err.describe("dispatch_event"))?;
        if !code
            .iter()
            .take_while(|ins| !matches!(ins.op, Op::Call(_)) && ins.writes & Reg(1).bit() == 0)
            .any(|ins| matches!(ins.op, Op::Load { mem, size: 4, .. } if mem.base == Some(Reg(1)) && mem.offset == 0))
        {
            return Err("missing PlatformInput tag in second argument".into());
        }
    }
    let first = Reg(args[0]);
    for (_, target) in image.calls_in(entry, end) {
        let Some((start, stop)) = image.function_bounds(target) else {
            continue;
        };
        if start != target || stop - start > 512 {
            continue;
        }
        let body = ops::code(image, start, stop);
        let Some(tag) = body
            .iter()
            .take(6)
            .find(|ins| matches!(ins.op, Op::Load { mem, size: 4, .. } if mem.base == Some(first) && mem.offset == 0))
        else {
            continue;
        };
        let subtracts_key_down = if image.arm64 {
            let Op::Load { dst, .. } = tag.op else { continue };
            let at = tag.next() + if pe_or_elf_arm64 { 4 } else { 0 };
            matches!(
                super::locate::read_u32(image, at).map(|word| arm64::decode(word, at)),
                Some(Ins::Add { rn, imm: -7, .. }) if !pe_or_elf_arm64 || rn == dst.0
            )
        } else {
            super::locate::x86_code(image, tag.next(), tag.next() + 12)
                .iter()
                .take(2)
                .any(|ins| ins.mnemonic() == iced_x86::Mnemonic::Sub && super::locate::x86_has_immediate(ins, 7))
        };
        if !subtracts_key_down {
            continue;
        }
        for (i, ins) in body.iter().enumerate() {
            if !matches!(ins.op, Op::Add { dst, src, imm: 8 } if src == first && dst == first) {
                continue;
            }
            let Some(drop_key) =
                body[i + 1..]
                    .iter()
                    .take(if pe_or_elf_arm64 { 3 } else { 2 })
                    .find_map(|ins| match ins.op {
                        Op::Jump(Target::Direct(at)) => Some(at),
                        _ => None,
                    })
            else {
                continue;
            };
            let key = ops::code(image, drop_key, drop_key + 96);
            if key.iter().any(|ins| {
                matches!(ins.op,
                    Op::Load { mem, size: 8, .. } | Op::Compare { lhs: Operand::Mem(mem), .. } if mem.offset == 24
                )
            }) {
                return Ok(entry);
            }
        }
    }
    Err("unrecognized PlatformInput key layout".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_mac_keyboard() {
        let Some((_mem, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_MACHO") else {
            return;
        };
        let entry = passive_keyboard_entry(&image).unwrap();
        crate::utils::pins::Pins::open(&image, "mac_keyboard").address("dispatch_event", entry);
    }

    #[test]
    fn locates_the_arm64_hooks() {
        let Some((_mem, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_MACHO") else {
            return;
        };
        let mid_click = locate_middle_click_tweaks(&image).expect("MiddleClickTweaks");
        assert!(mid_click.mac_open_url > image.base && mid_click.platform_open_url > image.base);
        assert_ne!(mid_click.mac_open_url, mid_click.platform_open_url);
    }

    #[test]
    fn locates_windows_and_linux_hooks() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            if image.arm64 {
                let entry = passive_keyboard_entry(&image).unwrap();
                Pins::open(&image, "middle_click_tweaks").address("dispatch_event", entry);
                continue;
            }
            let at = |address: usize| Address(address - image.base);
            let mut pins = Pins::open(&image, "middle_click_tweaks");
            pins.pin(
                "text_focus_offset",
                crate::utils::pins::Offset(text_focus_offset(&image).unwrap()),
            );
            let dispatch_event = locate_dispatch_event(&image).and_then(|target| x86_entry(&image, target, 3));
            pins.pin("dispatch_event", dispatch_event.ok().map(at));
            let open_url = locate_open_url(&image).ok();
            pins.pin(
                "open_target",
                open_url.and_then(|open_url| match open_url {
                    OpenUrl::Target(target) => x86_entry(&image, target, 1).ok().map(at),
                    OpenUrl::Platform(_) => None,
                }),
            );
            pins.pin(
                "open_url",
                open_url.and_then(|open_url| match open_url {
                    OpenUrl::Target(_) => None,
                    OpenUrl::Platform(target) => x86_entry(&image, target, 3).ok().map(at),
                }),
            );
        }
    }
}
