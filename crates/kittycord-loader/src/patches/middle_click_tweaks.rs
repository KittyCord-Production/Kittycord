use std::ffi::c_void;
#[cfg(target_arch = "x86_64")]
use std::sync::atomic::AtomicU64;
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
#[cfg(target_arch = "x86_64")]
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
const MOUSE_DOWN: u32 = 10;
#[cfg(target_arch = "x86_64")]
const MOUSE_UP: u32 = 11;
#[cfg(target_arch = "x86_64")]
const BUTTON: usize = 0x18;
#[cfg(target_arch = "x86_64")]
const MIDDLE: u8 = 4;
#[cfg(windows)]
const LEFT: u8 = 2;
#[cfg(windows)]
const KEY_DOWN: u32 = 7;
#[cfg(windows)]
const KEY_UP: u32 = 8;
#[cfg(windows)]
const MODIFIERS_CHANGED: u32 = 9;

#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenUrl {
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
    let names = |table: usize, at: usize, name: &[u8]| {
        image
            .read(table + at * size_of::<usize>(), size_of::<usize>())
            .and_then(|pointer| image.read(usize::from_le_bytes(pointer.try_into().ok()?), name.len()))
            == Some(name)
    };
    let mut found: Vec<usize> = image
        .find(b"key_down")
        .into_iter()
        .flat_map(|name| image.pointer_refs(name))
        .filter(|&table| names(table, 1, b"key_up") && names(table, 2, b"modifiers_changed"))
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
fn locate_open_url(image: &Image) -> Result<OpenUrl, String> {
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

#[cfg(target_arch = "x86_64")]
type DispatchEvent = extern "Rust" fn(*mut c_void, *const u8, *mut c_void) -> (bool, bool);

#[cfg(target_arch = "x86_64")]
extern "Rust" fn dispatch_event_detour(window: *mut c_void, event: *const u8, cx: *mut c_void) -> (bool, bool) {
    // SAFETY: the validated dispatch entry receives a PlatformInput with its discriminant at zero.
    let kind = unsafe { event.cast::<u32>().read() };
    #[cfg(windows)]
    let toolbox = crate::plugins::kittycord_toolbox::PLUGIN.enabled();
    #[cfg(windows)]
    let surface_focus = crate::components::gpui::tracks_surface_focus_input();
    #[cfg(windows)]
    if surface_focus && kind == MOUSE_DOWN {
        crate::components::gpui::note_surface_focus_input(window, false);
    }
    #[cfg(windows)]
    if surface_focus && matches!(kind, MOUSE_DOWN | MOUSE_UP) {
        crate::components::gpui::request_surface_popup(window, false);
    }
    #[cfg(windows)]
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
    #[cfg(windows)]
    if matches!(kind, KEY_DOWN | KEY_UP | MODIFIERS_CHANGED) {
        use crate::api::gateway::{self, Verdict};

        // SAFETY: the validated dispatch entry receives a PlatformInput. Key events keep the key String at 0x08,
        // key_char Option<String> at 0x20, modifiers at 0x38 and is_held at 0x40, modifiers_changed its modifiers at 0x04.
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
                if event.add(at).cast::<usize>().read_unaligned() > isize::MAX as usize {
                    return None;
                }
                let pointer = event.add(at + 8).cast::<*const u8>().read_unaligned();
                let size = event.add(at + 16).cast::<usize>().read_unaligned();
                if pointer.is_null() || !(1..=32).contains(&size) {
                    return None;
                }
                std::str::from_utf8(std::slice::from_raw_parts(pointer, size)).ok()
            };
            let Some(key) = text(0x08) else { return false };
            if kind == KEY_DOWN && key == "f1" && crate::plugin_api::tweaks::Tweak::NoF1.active() {
                return true;
            }
            let mut data = held(0x38);
            data["key"] = key.into();
            data["keyChar"] = text(0x20).into();
            if kind == KEY_UP {
                gateway::emit("equicord:keyup", &data.to_string());
                return false;
            }
            data["repeat"] = (event.add(0x40).read() != 0).into();
            let data = data.to_string();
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
    // SAFETY: event is the PlatformInput being dispatched. Its kind is a u32 at 0, and a
    // mouse_down or mouse_up keeps its button at BUTTON.
    if matches!(kind, MOUSE_DOWN | MOUSE_UP) && unsafe { event.add(BUTTON).read() == MIDDLE } {
        LAST_MIDDLE_CLICK_MS.store(now_ms(), Ordering::Release);
    }
    // SAFETY: set before the entry is patched.
    let original: DispatchEvent = unsafe { std::mem::transmute(DISPATCH_EVENT_TRAMP.load(Ordering::Acquire)) };
    #[cfg(windows)]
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

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn install_toolbox_input(image: &Image) -> String {
    if DISPATCH_EVENT_TRAMP.load(Ordering::Acquire) != 0 {
        return "toolbox keyboard: ready".into();
    }
    let target = match locate_dispatch_event(image).and_then(|at| x86_entry(image, at, 3)) {
        Ok(at) => at,
        Err(error) => return format!("toolbox keyboard: {error}"),
    };
    // SAFETY: the shared dispatch locator validates all three arguments.
    match unsafe {
        Hook::install(
            target,
            dispatch_event_detour as *const () as usize,
            &DISPATCH_EVENT_TRAMP,
        )
    } {
        Ok(hook) => {
            std::mem::forget(hook);
            "toolbox keyboard: ready".into()
        }
        Err(error) => format!("toolbox keyboard: {error}"),
    }
}

#[cfg(target_arch = "x86_64")]
pub fn install(image: &Image) -> String {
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
                dispatch_event_detour as *const () as usize,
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn locates_the_x86_hooks() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let at = |address: usize| Address(address - image.base);
            let mut pins = Pins::open(&image, "middle_click_tweaks");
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
