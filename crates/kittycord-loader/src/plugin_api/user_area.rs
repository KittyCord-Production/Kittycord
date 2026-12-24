//! Live native User Area / Account Panel (`equicord.ui.userArea`) injection hook,
//! plus native 1:1 above-panel `MusicControls` player card.
//!
//! Locates Phoenix's bottom-left account panel voice controls builder via the
//! call graph from `"user-panel-mute"` ∩ `"user-panel-deafen"` (zero hex byte
//! patterns). That function returns `(AnyElement, AnyElement)` (the Mute and
//! Deafen buttons) in `x8`. When visible `user_area` extensions exist in
//! `crate::plugin_api::extensions`, wraps the first `AnyElement` in a horizontal `flex` row
//! with compact native Mana buttons placed directly beside Mute/Deafen/Settings.

use core::ffi::c_void;
use std::cell::Cell;
use std::collections::BTreeSet;
#[cfg(target_os = "macos")]
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Condvar, OnceLock};
#[cfg(target_os = "macos")]
use std::time::Duration;
use std::time::Instant;

use serde_json::{Value, json};

use crate::api::{ARC_TAG, settings_model};
use crate::components::gpui::{self, Div, Gpui};
#[cfg(target_os = "macos")]
use crate::utils::fnv::{FNV1A_64_OFFSET, fnv1a_64};
use crate::utils::image::{Callees, Image};
use crate::utils::ops::{self, Op, Reg};

static USER_AREA_TRAMP: AtomicUsize = AtomicUsize::new(0);
static CONTROL_TRAMP: AtomicUsize = AtomicUsize::new(0);
static CHILD_TRAMP: AtomicUsize = AtomicUsize::new(0);
static SETTINGS_TRAMP: AtomicUsize = AtomicUsize::new(0);
static TOOLTIP_TRAMP: AtomicUsize = AtomicUsize::new(0);
static MUTE: AtomicUsize = AtomicUsize::new(0);
static INLINE: OnceLock<Inline> = OnceLock::new();
static COLOR_OFFSETS: OnceLock<[usize; 3]> = OnceLock::new();
static COLORS: [AtomicU32; 3] = [const { AtomicU32::new(0) }; 3];
#[cfg(target_arch = "x86_64")]
static RENDER_TRAMP: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_arch = "x86_64")]
static RENDER_WINDOW: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_arch = "x86_64")]
static PANELS_CHILD_TRAMP: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_arch = "x86_64")]
static PANELS_CHILD_CALLS: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_arch = "x86_64")]
static PANELS_CHILD_LEFT: AtomicUsize = AtomicUsize::new(0);

const HOST: &[u8] = b"user-panels-host";
const HOST_ARGUMENTS: usize = 3;
const CONTROLS_ARGUMENTS: usize = 8;
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
const RENDER_ARGUMENTS: usize = 7;

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
static MUSIC_CARD_HOVERED: AtomicBool = AtomicBool::new(false);
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
static MUSIC_ANIMATING: AtomicBool = AtomicBool::new(false);
static MUSIC_PLAYING: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "macos")]
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
static MUSIC_TICKER_STARTED: AtomicBool = AtomicBool::new(false);
static LAST_USER_PANELS_APP: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_os = "macos")]
static REDRAW_QUEUED: AtomicBool = AtomicBool::new(false);
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
static MUSIC_TICKER_WAKE: OnceLock<(Mutex<u64>, Condvar)> = OnceLock::new();
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
static MUSIC_ICONS_REGISTERED: OnceLock<()> = OnceLock::new();
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
static MUSIC_HOVER_ANIM: Mutex<Option<HoverAnimState>> = Mutex::new(None);
#[cfg(target_os = "macos")]
static SPOTIFY_POLLER_STARTED: AtomicBool = AtomicBool::new(false);
static SPOTIFY_STATE: Mutex<Option<MusicPlayerState>> = Mutex::new(None);
static EXTERNAL_MUSIC_STATE: Mutex<Option<MusicPlayerState>> = Mutex::new(None);
static LYRICS_STATE: Mutex<Option<MusicLyricsState>> = Mutex::new(None);
thread_local! {
    static BARE_BUTTON: Cell<bool> = const { Cell::new(false) };
    #[cfg(target_arch = "x86_64")]
    static IN_HOST_DETOUR: Cell<bool> = const { Cell::new(false) };
}
#[cfg(target_os = "macos")]
const MOST_CACHED_ARTWORK: usize = 64;
#[cfg(target_os = "macos")]
static ARTWORK_CACHE: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
const HOVER_ANIM_SECS: f32 = 0.20;
const MAX_TIME_LABEL_SECS: u64 = 10 * 60 * 60 - 1;

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
const ICON_SHUFFLE: &str = "equicord/music/shuffle.svg";
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
const ICON_PREV: &str = "equicord/music/prev.svg";
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
const ICON_NEXT: &str = "equicord/music/next.svg";
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
const ICON_REPEAT: &str = "equicord/music/repeat.svg";

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
const SVG_SHUFFLE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M10.59 9.17 5.41 4 4 5.41l5.17 5.17 1.42-1.41zM14.5 4l2.04 2.04L4 18.59 5.41 20 17.96 7.46 20 9.5V4h-5.5zm.33 9.41-1.41 1.41 3.13 3.13L14.5 20H20v-5.5l-2.04 2.04-3.13-3.13z"/></svg>"#;
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
const SVG_PREV: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M6 6h2v12H6V6zm3.5 6 8.5 6V6l-8.5 6z"/></svg>"#;
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
const SVG_NEXT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M6 18l8.5-6L6 6v12zM16 6v12h2V6h-2z"/></svg>"#;
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
const SVG_REPEAT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M7 7h10v3l4-4-4-4v3H5v6h2V7zm10 10H7v-3l-4 4 4 4v-3h12v-6h-2v4z"/></svg>"#;

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn ensure_music_icons() {
    MUSIC_ICONS_REGISTERED.get_or_init(|| {
        crate::components::artwork::add(ICON_SHUFFLE, SVG_SHUFFLE);
        crate::components::artwork::add(ICON_PREV, SVG_PREV);
        crate::components::artwork::add(ICON_NEXT, SVG_NEXT);
        crate::components::artwork::add(ICON_REPEAT, SVG_REPEAT);
    });
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn wake_music_ticker() {
    if let Some((lock, cvar)) = MUSIC_TICKER_WAKE.get()
        && let Ok(mut seq) = lock.lock()
    {
        *seq = seq.wrapping_add(1);
        cvar.notify_one();
    }
}

#[derive(Clone, Copy, Debug)]
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
struct HoverAnimState {
    from: f32,
    to: f32,
    started: Instant,
}

impl HoverAnimState {
    #[cfg_attr(target_arch = "aarch64", allow(dead_code))]
    fn sample(&self) -> (f32, bool) {
        let raw_t = (self.started.elapsed().as_secs_f32() / HOVER_ANIM_SECS).clamp(0.0, 1.0);
        // Smooth ease-out cubic matching Stable's `hoverOnly.css` slide transition.
        let eased = 1.0 - (1.0 - raw_t).powi(3);
        let value = (self.from + (self.to - self.from) * eased).clamp(0.0, 1.0);
        (value, raw_t < 1.0)
    }
}

#[cfg(target_os = "macos")]
extern "C" fn on_main_queue_music_redraw(_ctx: *mut c_void) {
    REDRAW_QUEUED.store(false, Ordering::Release);
    let app = LAST_USER_PANELS_APP.load(Ordering::Acquire) as *mut c_void;
    if !app.is_null() {
        Gpui::trigger_user_panels_redraw(app);
    }
}

#[cfg(target_os = "macos")]
fn dispatch_main_async(work: extern "C" fn(*mut c_void)) -> bool {
    unsafe extern "C" {
        fn dlsym(handle: *mut c_void, name: *const core::ffi::c_char) -> *mut c_void;
    }
    const RTLD_DEFAULT: *mut c_void = (-2isize) as *mut c_void;
    static DISPATCH_FNS: std::sync::OnceLock<Option<(usize, usize)>> = std::sync::OnceLock::new();
    let Some(&(main_q, async_f)) = DISPATCH_FNS
        .get_or_init(|| {
            // SAFETY: resolve libSystem's GCD symbols dynamically to avoid adding odd Mach-O
            // indirect symbol table entries that misalign __LINKEDIT's string pool on macOS.
            unsafe {
                let q = dlsym(RTLD_DEFAULT, c"_dispatch_main_q".as_ptr());
                let f = dlsym(RTLD_DEFAULT, c"dispatch_async_f".as_ptr());
                if q.is_null() || f.is_null() {
                    None
                } else {
                    Some((q as usize, f as usize))
                }
            }
        })
        .as_ref()
    else {
        return false;
    };
    // SAFETY: `main_q` is `_dispatch_main_q` and `async_f` is `dispatch_async_f`.
    unsafe {
        let f: extern "C" fn(*const c_void, *mut c_void, extern "C" fn(*mut c_void)) = core::mem::transmute(async_f);
        f(main_q as *const c_void, core::ptr::null_mut(), work);
    }
    true
}

fn request_main_thread_redraw() {
    #[cfg(target_os = "macos")]
    {
        if LAST_USER_PANELS_APP.load(Ordering::Acquire) == 0 {
            return;
        }
        if REDRAW_QUEUED.swap(true, Ordering::AcqRel) {
            return;
        }
        if !dispatch_main_async(on_main_queue_music_redraw) {
            REDRAW_QUEUED.store(false, Ordering::Release);
        }
    }
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn ensure_music_ticker() {
    #[cfg(target_os = "macos")]
    {
        if MUSIC_TICKER_STARTED.swap(true, Ordering::AcqRel) {
            return;
        }
        let pair = MUSIC_TICKER_WAKE.get_or_init(|| (Mutex::new(0u64), Condvar::new()));
        std::thread::spawn(move || {
            let (lock, cvar) = pair;
            let mut last_seq = 0u64;
            loop {
                let wait_dur = if MUSIC_ANIMATING.load(Ordering::Acquire) {
                    request_main_thread_redraw();
                    Duration::from_millis(8)
                } else if MUSIC_PLAYING.load(Ordering::Acquire) {
                    request_main_thread_redraw();
                    Duration::from_millis(500)
                } else {
                    Duration::from_millis(500)
                };
                if let Ok(guard) = lock.lock() {
                    if *guard == last_seq {
                        let (g, _) = cvar.wait_timeout(guard, wait_dur).unwrap_or_else(|e| e.into_inner());
                        last_seq = *g;
                    } else {
                        last_seq = *guard;
                    }
                } else {
                    std::thread::sleep(wait_dur);
                }
            }
        });
    }
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn on_music_card_hover(inside: bool, app: *mut c_void) {
    if let Ok(mut guard) = MUSIC_HOVER_ANIM.lock() {
        let cur = guard.map(|a| a.sample().0).unwrap_or(if inside { 0.0 } else { 1.0 });
        *guard = Some(HoverAnimState {
            from: cur,
            to: if inside { 1.0 } else { 0.0 },
            started: Instant::now(),
        });
    }
    MUSIC_ANIMATING.store(true, Ordering::Release);
    ensure_music_ticker();
    wake_music_ticker();
    Gpui::notify_current_view(app);
}

#[derive(Clone, Debug)]
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
struct MusicPlayerState {
    service: String,
    track_id: String,
    title: String,
    artist: String,
    album: String,
    title_label: String,
    artist_label: String,
    album_label: String,
    dur_label: String,
    link: String,
    artwork_asset: Option<String>,
    playing: bool,
    position_ms: u64,
    duration_ms: u64,
    updated_at: Instant,
    shuffling: bool,
    repeating: bool,
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
type ActiveTrack = (MusicPlayerState, bool, bool);

#[derive(Clone, Debug)]
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
struct MusicLyricsState {
    track_id: String,
    line_label: String,
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_owned()
    } else {
        let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn mm_ss_label(ms: u64) -> String {
    let total_secs = (ms / 1000).min(MAX_TIME_LABEL_SECS);
    format!("{:02}:{:02}", total_secs / 60, total_secs % 60)
}

fn functions_referencing(image: &Image, needle: &[u8]) -> BTreeSet<usize> {
    image
        .find(needle)
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_start(site))
        .collect()
}

/// Locate the account panel Mute+Deafen controls builder:
/// 1. Find the unique single-control builder referencing `"user-panel-mute"` and `"user-panel-deafen"`.
/// 2. Find its unique caller (the `(AnyElement, AnyElement)` pair builder with zero stack args).
pub fn locate_user_area_controls(image: &Image) -> Result<(usize, usize), String> {
    let mute = functions_referencing(image, b"user-panel-mute");
    let deafen = functions_referencing(image, b"user-panel-deafen");
    let shared: Vec<usize> = mute.intersection(&deafen).copied().collect();
    let [control_fn] = shared[..] else {
        return Err(format!(
            "user_area single control builder not unique ({} matches; mute={}, deafen={})",
            shared.len(),
            mute.len(),
            deafen.len()
        ));
    };

    let mut callers: Vec<usize> = image
        .callers(control_fn)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    callers.sort_unstable();
    callers.dedup();
    match callers[..] {
        [pair_builder] => Ok((control_fn, pair_builder)),
        _ => Err(format!(
            "user_area pair builder caller not unique ({} matches for {control_fn:#x})",
            callers.len()
        )),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Site {
    Controls(usize),
    LastChild(usize, usize, usize),
}

enum HookRefusal {
    NoArm64Entry(String),
    Arguments(String),
}

fn hook_target(image: &Image, site: Site) -> Result<usize, HookRefusal> {
    let (target, count) = match site {
        Site::LastChild(target, ..) if image.arm64 => {
            return Err(HookRefusal::NoArm64Entry(format!(
                "no arm64 entry for the host's last child at {target:#x}"
            )));
        }
        Site::Controls(target) => (target, CONTROLS_ARGUMENTS),
        Site::LastChild(target, ..) => (target, HOST_ARGUMENTS),
    };
    if !image.arm64 {
        crate::utils::arguments::forwards(image, target, count)
            .map_err(|refusal| HookRefusal::Arguments(refusal.describe("hook target")))?;
    }
    Ok(target)
}

// Builds that stack the user area as leyline cards in a "user-panels-host" Div get the row as that Div's last child.
fn locate(image: &Image) -> Result<Site, String> {
    let hosts = image.find(HOST);
    if hosts.is_empty() {
        return locate_user_area_controls(image).map(|(_, pair)| Site::Controls(pair));
    }
    let sites: Vec<usize> = hosts.into_iter().flat_map(|at| image.lea_refs(at)).collect();
    let [site] = sites[..] else {
        return Err(format!(
            "user-panels-host reference not unique ({} matches)",
            sites.len()
        ));
    };
    let (render, end) = image
        .function_bounds(site)
        .ok_or_else(|| format!("no function around the user-panels-host reference at {site:#x}"))?;
    let target = gpui::surface_layers::user_panel_child(image, site, end)?;
    let calls: Vec<_> = image
        .branches(site, end, Callees::DIRECT_AND_SLOT_CALLS)
        .into_iter()
        .filter(|&(_, callee)| callee == target)
        .collect();
    let [(call, _)] = calls[..] else {
        return Err("account row call is not unique".into());
    };
    Ok(Site::LastChild(target, render, call))
}

// Without the host Div the overlays go on UserPanels' own element, which its render finishes with the last
// `child` call. Returns that `child`, the render and how many times the render calls it.
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn locate_panels(image: &Image) -> Result<(usize, usize, usize), String> {
    let mut renders: Vec<(usize, usize)> = image
        .find(b"user-panels")
        .into_iter()
        .filter(|&at| image.read(at + 11, 1) != Some(b"-"))
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_bounds(site))
        .collect();
    renders.sort_unstable();
    renders.dedup();
    let [(render, end)] = renders[..] else {
        return Err(format!("UserPanels render not unique ({} matches)", renders.len()));
    };
    image
        .read(render, end - render)
        .ok_or("UserPanels render outside the image")?;
    let calls: Vec<usize> = image
        .branches(render, end, Callees::CODE_CALLS)
        .into_iter()
        .map(|(_, target)| target)
        .collect();
    let mut latest: Vec<usize> = Vec::new();
    for &target in calls.iter().rev() {
        if !latest.contains(&target) {
            latest.push(target);
        }
    }
    latest
        .iter()
        .filter(|&&target| image.call_refs(target).iter().all(|site| (render..end).contains(site)))
        .find_map(|&target| {
            let callers = image.callers(target);
            (!callers.is_empty() && callers.iter().all(|site| (render..end).contains(site))).then_some((
                target,
                render,
                callers.len(),
            ))
        })
        .ok_or_else(|| "no call in the UserPanels render has callers only there".to_owned())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Inline {
    control: usize,
    child: usize,
    make_mut: usize,
    push: usize,
}

fn locate_inline(image: &Image) -> Result<Inline, String> {
    let (control, row) = locate_user_area_controls(image)?;
    let (start, end) = image
        .function_bounds(row)
        .ok_or_else(|| format!("no function around the account row at {row:#x}"))?;
    let children: BTreeSet<usize> = image
        .branches(start, end, Callees::CODE_CALLS)
        .windows(2)
        .filter(|pair| pair[0].1 == control)
        .map(|pair| pair[1].1)
        .collect();
    let [child] = children.iter().copied().collect::<Vec<_>>()[..] else {
        return Err(format!(
            "the calls after the account controls differ ({} targets)",
            children.len()
        ));
    };
    let (start, end) = image
        .function_bounds(child)
        .filter(|&(start, _)| start == child)
        .ok_or_else(|| format!("account row child {child:#x} is not a function start"))?;
    let pools = image.functions_at_column(b"leyline/src/box_pool.rs", 47);
    // Newer builds may turn the argument into a child in a call of its own first.
    let calls = image.branches(start, end, Callees::CODE_CALLS);
    let Some((make_mut, push)) = calls.windows(2).take(2).find_map(|pair| {
        let &[(_, first), (_, second)] = pair else {
            return None;
        };
        let make_mut = match image.calls_in(first, first + 5)[..] {
            [(at, target)] if at == first => target,
            _ => first,
        };
        pools
            .iter()
            .any(|&(start, _)| start == make_mut)
            .then_some((make_mut, second))
    }) else {
        return Err(format!(
            "account row child {child:#x} does not start with box_pool make_mut"
        ));
    };
    Ok(Inline {
        control,
        child,
        make_mut,
        push,
    })
}

// The account control's icon color comes from a small pick that returns the theme's danger, hover or normal field.
fn locate_colors(image: &Image, control: usize) -> Result<[usize; 3], String> {
    let calls = image.callees(control, Callees::CODE_CALLS);
    let found: Vec<[usize; 3]> = calls
        .iter()
        .copied()
        .collect::<BTreeSet<usize>>()
        .into_iter()
        .filter(|&target| calls.iter().filter(|&&call| call == target).count() >= 2)
        .filter_map(|target| {
            let code = ops::code(image, target, target + 0x80);
            let end = code.iter().position(|insn| insn.op == Op::Return)?;
            let offsets: Vec<usize> = code[..end]
                .iter()
                .filter_map(|insn| match insn.op {
                    Op::Add { dst, src, imm } if dst != Reg::SP && src != Reg::SP && imm >= 0x100 => Some(imm as usize),
                    _ => None,
                })
                .collect();
            match offsets[..] {
                [danger, hover, normal] if danger != hover && hover != normal && danger != normal => {
                    Some([danger, hover, normal])
                }
                _ => None,
            }
        })
        .collect();
    let [colors] = found[..] else {
        return Err(format!(
            "the account control's color pick not unique ({} matches)",
            found.len()
        ));
    };
    Ok(colors)
}

// The settings button and the account control each set one tooltip, with a setter that allocates it and then
// calls `make_mut`.
fn locate_tooltips(image: &Image, inline: Inline) -> Result<(usize, usize), String> {
    let builders = functions_referencing(image, b"user-panel-settings");
    let [settings] = builders.iter().copied().collect::<Vec<_>>()[..] else {
        return Err(format!(
            "the settings button builder not unique ({} matches)",
            builders.len()
        ));
    };
    let control = image.callees(inline.control, Callees::CODE_CALLS);
    let calls = image.callees(settings, Callees::CODE_CALLS);
    let found: BTreeSet<usize> = calls
        .iter()
        .copied()
        .filter(|&target| {
            control.iter().filter(|&&call| call == target).count() == 1
                && calls.iter().filter(|&&call| call == target).count() == 1
        })
        .filter(|&target| {
            let inner = image.callees(target, Callees::CODE_CALLS);
            inner
                .iter()
                .take(3)
                .skip(1)
                .any(|&call| match image.calls_in(call, call + 5)[..] {
                    [(at, thunked)] if at == call => thunked == inline.make_mut,
                    _ => call == inline.make_mut,
                })
        })
        .collect();
    let [tooltip] = found.iter().copied().collect::<Vec<_>>()[..] else {
        return Err(format!(
            "the account buttons' tooltip setter not unique ({} matches)",
            found.len()
        ));
    };
    Ok((settings, tooltip))
}

pub fn spotify_state_json() -> Value {
    ensure_spotify_poller();
    let guard = SPOTIFY_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(track) = guard.as_ref() else {
        return Value::Null;
    };
    let extra = if track.playing {
        track.updated_at.elapsed().as_millis() as u64
    } else {
        0
    };
    let pos_ms = (track.position_ms + extra).min(track.duration_ms.max(track.position_ms));
    json!({
        "service": track.service,
        "id": track.track_id,
        "name": track.title,
        "artist": track.artist,
        "album": track.album,
        "link": track.link,
        "isPlaying": track.playing,
        "positionMs": pos_ms,
        "durationMs": track.duration_ms,
        "shuffling": track.shuffling,
        "repeating": track.repeating,
    })
}

fn refresh_music_playing_flag() {
    let native_playing = SPOTIFY_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|t| t.playing);
    let ext_playing = EXTERNAL_MUSIC_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|t| t.playing);
    if !native_playing && !ext_playing {
        MUSIC_PLAYING.store(false, Ordering::Release);
    }
}

pub fn set_music_lyrics(val: &Value) {
    let mut guard = LYRICS_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if val.is_null() {
        *guard = None;
        drop(guard);
        refresh_music_playing_flag();
        request_main_thread_redraw();
        return;
    }
    let track_id = val["trackId"].as_str().unwrap_or_default().to_owned();
    let line = val["line"].as_str().unwrap_or_default().trim().to_owned();
    if line.is_empty() {
        *guard = None;
    } else {
        let line_label = truncate_chars(&line, 38);
        *guard = Some(MusicLyricsState { track_id, line_label });
    }
    drop(guard);
    request_main_thread_redraw();
}

pub fn set_external_music_state(val: &Value) {
    let mut guard = EXTERNAL_MUSIC_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if val.is_null() {
        *guard = None;
        drop(guard);
        refresh_music_playing_flag();
        request_main_thread_redraw();
        return;
    }
    let title = val["name"].as_str().unwrap_or_default().trim().to_owned();
    if title.is_empty() {
        *guard = None;
        drop(guard);
        refresh_music_playing_flag();
        request_main_thread_redraw();
        return;
    }
    let service = val["service"].as_str().unwrap_or("Music").to_owned();
    let track_id = val["id"].as_str().unwrap_or_default().to_owned();
    let artist = val["artist"].as_str().unwrap_or_default().to_owned();
    let album = val["album"].as_str().unwrap_or_default().to_owned();
    let link = val["link"].as_str().unwrap_or_default().to_owned();
    let playing = val["isPlaying"].as_bool().unwrap_or(true);
    let position_ms = val["positionMs"].as_u64().unwrap_or(0);
    let duration_ms = val["durationMs"].as_u64().unwrap_or(0);
    let shuffling = val["shuffling"].as_bool().unwrap_or(false);
    let repeating = val["repeating"].as_bool().unwrap_or(false);
    let title_label = truncate_chars(&title, 26);
    let artist_label = truncate_chars(&artist, 30);
    let album_label = truncate_chars(&album, 30);
    let dur_label = mm_ss_label(duration_ms);
    MUSIC_PLAYING.store(playing, Ordering::Release);
    *guard = Some(MusicPlayerState {
        service,
        track_id,
        title,
        artist,
        album,
        title_label,
        artist_label,
        album_label,
        dur_label,
        link,
        artwork_asset: None,
        playing,
        position_ms,
        duration_ms,
        updated_at: Instant::now(),
        shuffling,
        repeating,
    });
    drop(guard);
    request_main_thread_redraw();
}

#[cfg(target_os = "macos")]
static SPOTIFY_ERR_LOGGED: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "macos")]
static SPOTIFY_OK_LOGGED: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "macos")]
fn poll_spotify_macos() -> Option<MusicPlayerState> {
    // Note: avoid reserved AppleScript tokens like `st` (`1st`), which fail with -2741.
    const SCRIPT: &str = r#"if application "Spotify" is running then
    tell application "Spotify"
        set pState to (player state as text)
        if pState is not "stopped" then
            set tName to name of current track
            set tArtist to artist of current track
            set tAlbum to album of current track
            set tDur to duration of current track
            set tPos to player position
            set tArt to artwork url of current track
            set tId to id of current track
            set tShuf to shuffling
            set tRep to repeating
            return pState & linefeed & tName & linefeed & tArtist & linefeed & tAlbum & linefeed & tDur & linefeed & tPos & linefeed & tArt & linefeed & tId & linefeed & tShuf & linefeed & tRep
        end if
    end tell
end if"#;
    let out = std::process::Command::new("/usr/bin/osascript")
        .args(["-e", SCRIPT])
        .output()
        .ok()?;
    if !out.status.success() {
        if !SPOTIFY_ERR_LOGGED.swap(true, Ordering::AcqRel) {
            let err = String::from_utf8_lossy(&out.stderr);
            crate::log(&format!("MusicControls: Spotify osascript failed: {}", err.trim()));
        }
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = text.trim_end_matches(['\r', '\n']).split('\n').collect();
    if lines.len() < 10 {
        return None;
    }
    let state_str = lines[0].trim();
    if state_str != "playing" && state_str != "paused" {
        return None;
    }
    let title = lines[1].trim().to_owned();
    if title.is_empty() {
        return None;
    }
    let artist = lines[2].trim().to_owned();
    let album = lines[3].trim().to_owned();
    let raw_dur = lines[4].trim().replace(',', ".").parse::<f64>().unwrap_or(0.0);
    let duration_ms = if raw_dur > 0.0 && raw_dur < 10_000.0 {
        (raw_dur * 1000.0) as u64
    } else {
        raw_dur.max(0.0) as u64
    };
    let raw_pos = lines[5].trim().replace(',', ".").parse::<f64>().unwrap_or(0.0);
    let position_ms = (raw_pos.max(0.0) * 1000.0) as u64;
    let artwork_url = lines[6].trim().to_owned();
    let raw_id = lines[7].trim();
    let track_id = raw_id
        .strip_prefix("spotify:track:")
        .or_else(|| raw_id.rsplit(':').next())
        .unwrap_or(raw_id)
        .to_owned();
    let shuffling = lines[8].trim().eq_ignore_ascii_case("true");
    let repeating = lines[9].trim().eq_ignore_ascii_case("true");
    let link = if !track_id.is_empty() {
        if settings_model::get_or("plugins.MusicControls.useSpotifyUris", false) {
            format!("spotify:track:{track_id}")
        } else {
            format!("https://open.spotify.com/track/{track_id}")
        }
    } else {
        String::new()
    };

    let artwork_asset = resolve_artwork_asset(&artwork_url);
    if !SPOTIFY_OK_LOGGED.swap(true, Ordering::AcqRel) {
        crate::log(&format!(
            "MusicControls: detected Spotify track \"{title}\" by {artist} (art={})",
            artwork_asset.is_some()
        ));
    }
    let title_label = truncate_chars(&title, 26);
    let artist_label = truncate_chars(&artist, 30);
    let album_label = truncate_chars(&album, 30);
    let dur_label = mm_ss_label(duration_ms);
    Some(MusicPlayerState {
        service: "Spotify".to_owned(),
        track_id,
        title,
        artist,
        album,
        title_label,
        artist_label,
        album_label,
        dur_label,
        link,
        artwork_asset,
        playing: state_str == "playing",
        position_ms,
        duration_ms,
        updated_at: Instant::now(),
        shuffling,
        repeating,
    })
}

#[cfg(target_os = "macos")]
fn resolve_artwork_asset(url: &str) -> Option<String> {
    if !url.starts_with("https://") {
        return None;
    }
    {
        let guard = ARTWORK_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = guard.as_ref().and_then(|m| m.get(url).cloned()) {
            return Some(cached);
        }
    }
    let bytes = crate::plugin_api::badges::recognition::download(url)?;
    if bytes.is_empty() {
        return None;
    }
    let hash = fnv1a_64(FNV1A_64_OFFSET, url.as_bytes());
    let ext = if bytes.starts_with(b"\x89PNG") { "png" } else { "jpg" };
    let path = format!("equicord/music/art-{hash:016x}.{ext}");
    crate::components::artwork::add(path.clone(), bytes);
    let mut guard = ARTWORK_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    if map.len() >= MOST_CACHED_ARTWORK {
        for (_, cached) in map.drain() {
            crate::components::artwork::remove(&cached);
        }
    }
    map.insert(url.to_owned(), path.clone());
    Some(path)
}

fn ensure_spotify_poller() {
    #[cfg(target_os = "macos")]
    {
        if SPOTIFY_POLLER_STARTED.swap(true, Ordering::AcqRel) {
            return;
        }
        std::thread::spawn(|| {
            loop {
                let enabled = settings_model::get_or("plugins.MusicControls.enabled", false)
                    && (settings_model::get_or("plugins.MusicControls.showSpotifyControls", false)
                        || settings_model::get_or("plugins.MusicControls.showSpotifyLyrics", false));
                if !enabled {
                    if let Ok(mut g) = SPOTIFY_STATE.lock() {
                        *g = None;
                    }
                    std::thread::sleep(Duration::from_millis(2000));
                    continue;
                }
                let next = poll_spotify_macos();
                let playing = next.as_ref().is_some_and(|t| t.playing);
                MUSIC_PLAYING.store(playing, Ordering::Release);
                let sleep_ms = if next.is_some() { 2000 } else { 3000 };
                let changed = if let Ok(mut g) = SPOTIFY_STATE.lock() {
                    let diff = g.as_ref().map(|t| (&t.track_id, t.playing, t.shuffling, t.repeating))
                        != next
                            .as_ref()
                            .map(|t| (&t.track_id, t.playing, t.shuffling, t.repeating));
                    *g = next;
                    diff
                } else {
                    false
                };
                if changed {
                    request_main_thread_redraw();
                }
                std::thread::sleep(Duration::from_millis(sleep_ms));
            }
        });
    }
}

#[cfg(target_os = "macos")]
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn run_spotify_applescript(script: String) {
    std::thread::spawn(move || {
        let _ = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", &script])
            .output();
        std::thread::sleep(Duration::from_millis(120));
        let refreshed = poll_spotify_macos();
        MUSIC_PLAYING.store(refreshed.as_ref().is_some_and(|t| t.playing), Ordering::Release);
        if let Ok(mut g) = SPOTIFY_STATE.lock() {
            *g = refreshed;
        }
        request_main_thread_redraw();
    });
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn on_music_left_click(action: &'static str, app: *mut c_void) {
    on_music_action_with_app(action, app);
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn on_music_seek(pct: f32, app: *mut c_void) {
    let pct = f64::from(pct.clamp(0.0, 1.0));
    let is_spotify = SPOTIFY_STATE
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|t| t.service == "Spotify"))
        .unwrap_or(false);
    if is_spotify {
        #[cfg(target_os = "macos")]
        {
            let target_sec = SPOTIFY_STATE
                .lock()
                .ok()
                .and_then(|mut g| {
                    g.as_mut().map(|t| {
                        let sec = (t.duration_ms as f64 / 1000.0) * pct;
                        t.position_ms = (sec * 1000.0) as u64;
                        t.updated_at = Instant::now();
                        sec
                    })
                })
                .unwrap_or(0.0);
            run_spotify_applescript(format!(
                r#"tell application "Spotify" to set player position to {target_sec:.2}"#
            ));
            Gpui::notify_current_view(app);
            return;
        }
    }
    crate::bridge::dispatch_event("equicord:music-action", json!({ "action": format!("seek:{pct:.3}") }));
    Gpui::notify_current_view(app);
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn on_music_action_with_app(action: &'static str, app: *mut c_void) {
    let is_spotify = SPOTIFY_STATE
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|t| t.service == "Spotify"))
        .unwrap_or(false);

    if is_spotify {
        #[cfg(target_os = "macos")]
        {
            match action {
                "music:open" => {
                    let link = SPOTIFY_STATE
                        .lock()
                        .ok()
                        .and_then(|g| g.as_ref().map(|t| t.link.clone()))
                        .unwrap_or_default();
                    if !link.is_empty() {
                        let _ = crate::plugins::natives::call("openExternal", &json!([link]));
                    }
                    return;
                }
                "music:playpause" => {
                    if let Ok(mut g) = SPOTIFY_STATE.lock()
                        && let Some(t) = g.as_mut()
                    {
                        let extra = if t.playing {
                            t.updated_at.elapsed().as_millis() as u64
                        } else {
                            0
                        };
                        t.position_ms = (t.position_ms + extra).min(t.duration_ms.max(t.position_ms));
                        t.updated_at = Instant::now();
                        t.playing = !t.playing;
                    }
                    run_spotify_applescript(r#"tell application "Spotify" to playpause"#.to_owned());
                }
                "music:next" => {
                    run_spotify_applescript(r#"tell application "Spotify" to next track"#.to_owned());
                }
                "music:prev" => {
                    let restart_if_gt_3s =
                        settings_model::get_or("plugins.MusicControls.previousButtonRestartsTrack", true);
                    let pos_ms = SPOTIFY_STATE
                        .lock()
                        .ok()
                        .and_then(|g| {
                            g.as_ref().map(|t| {
                                t.position_ms
                                    + if t.playing {
                                        t.updated_at.elapsed().as_millis() as u64
                                    } else {
                                        0
                                    }
                            })
                        })
                        .unwrap_or(0);
                    if restart_if_gt_3s && pos_ms > 3000 {
                        if let Ok(mut g) = SPOTIFY_STATE.lock()
                            && let Some(t) = g.as_mut()
                        {
                            t.position_ms = 0;
                            t.updated_at = Instant::now();
                        }
                        run_spotify_applescript(r#"tell application "Spotify" to set player position to 0"#.to_owned());
                    } else {
                        run_spotify_applescript(r#"tell application "Spotify" to previous track"#.to_owned());
                    }
                }
                "music:shuffle" => {
                    let next = SPOTIFY_STATE
                        .lock()
                        .ok()
                        .and_then(|mut g| {
                            g.as_mut().map(|t| {
                                t.shuffling = !t.shuffling;
                                t.shuffling
                            })
                        })
                        .unwrap_or(false);
                    run_spotify_applescript(format!(
                        r#"tell application "Spotify" to set shuffling to {}"#,
                        if next { "true" } else { "false" }
                    ));
                }
                "music:repeat" => {
                    let next = SPOTIFY_STATE
                        .lock()
                        .ok()
                        .and_then(|mut g| {
                            g.as_mut().map(|t| {
                                t.repeating = !t.repeating;
                                t.repeating
                            })
                        })
                        .unwrap_or(false);
                    run_spotify_applescript(format!(
                        r#"tell application "Spotify" to set repeating to {}"#,
                        if next { "true" } else { "false" }
                    ));
                }
                _ => {}
            }
            Gpui::notify_current_view(app);
            return;
        }
    }

    let cmd = action.strip_prefix("music:").unwrap_or(action);
    crate::bridge::dispatch_event("equicord:music-action", json!({ "action": cmd }));
    Gpui::notify_current_view(app);
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn render_music_control_btn(
    g: &Gpui,
    action: &'static str,
    icon: &'static str,
    icon_size: f32,
    color: [f32; 4],
    bg: Option<[f32; 4]>,
) -> Div {
    let glyph = g.hover_icon(icon, icon_size, color, [0.0, 0.0, 1.0, 1.0]);
    let btn = g.style(g.flex(g.div()), |style| {
        style.px::<2>(style.layout.size, 30.0);
        style.flex_shrink(0.0);
        style.put(style.layout.align_items, 4u8); // Center
        style.put(style.layout.justify_content, 4u8); // Center
        style.px::<4>(style.layout.corner_radii, 6.0);
        if let Some(bg) = bg {
            style.background(bg);
        }
    });
    let btn = g.hover_background(btn, [0.0, 0.0, 1.0, 0.10]);
    let btn = g.attach_left_click(btn, action, on_music_left_click);
    g.child(btn, glyph)
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn render_lyrics_strip(g: &Gpui, line: &str) -> Div {
    let strip = g.style(g.flex(g.div()), |style| {
        style.width(1.0);
        style.px::<1>(style.layout.padding, 6.0);
        style.px::<1>(style.layout.padding + 8, 10.0);
        style.px::<1>(style.layout.padding + 16, 6.0);
        style.px::<1>(style.layout.padding + 24, 10.0);
        style.px::<2>(style.layout.gap, 6.0);
        style.put(style.layout.align_items, 4u8); // Center
        style.put(style.layout.justify_content, 4u8); // Center
        style.background([0.0, 0.0, 0.02, 1.0]);
        style.border();
        style.px::<4>(style.layout.corner_radii, 8.0);
    });
    let note = g.hover_icon("icons/Music.svg", 13.0, [0.0, 0.0, 0.72, 1.0], [0.0, 0.0, 0.90, 1.0]);
    let txt = g.style(g.text(line, 12.0, 500.0, [0.0, 0.0, 0.90, 1.0]), |style| {
        style.flex_shrink(1.0);
        style.px::<1>(style.layout.min_size, 0.0);
        style.put(style.layout.overflow, [2u8; 2]);
    });
    g.child(g.child(strip, note), txt)
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn active_music_track() -> Option<ActiveTrack> {
    if !settings_model::get_or("plugins.MusicControls.enabled", false) {
        return None;
    }
    let show_spotify_controls = settings_model::get_or("plugins.MusicControls.showSpotifyControls", false);
    let show_spotify_lyrics = settings_model::get_or("plugins.MusicControls.showSpotifyLyrics", false);
    let show_tidal_controls = settings_model::get_or("plugins.MusicControls.showTidalControls", false);
    let show_tidal_lyrics = settings_model::get_or("plugins.MusicControls.showTidalLyrics", false);

    if !show_spotify_controls && !show_spotify_lyrics && !show_tidal_controls && !show_tidal_lyrics {
        return None;
    }
    if show_spotify_controls || show_spotify_lyrics {
        ensure_spotify_poller();
    }

    let spotify = if show_spotify_controls || show_spotify_lyrics {
        SPOTIFY_STATE.lock().ok().and_then(|g| g.clone())
    } else {
        None
    };
    let external = EXTERNAL_MUSIC_STATE.lock().ok().and_then(|g| g.clone());
    let track = spotify.or_else(|| {
        external.filter(|t| {
            if t.service == "Tidal" {
                show_tidal_controls || show_tidal_lyrics
            } else {
                show_spotify_controls || show_spotify_lyrics
            }
        })
    })?;

    let is_tidal = track.service == "Tidal";
    let show_player = if is_tidal {
        show_tidal_controls
    } else {
        show_spotify_controls
    };
    let show_lyrics = if is_tidal {
        show_tidal_lyrics
    } else {
        show_spotify_lyrics
    };
    Some((track, show_player, show_lyrics))
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn build_music_player_div(g: &Gpui, track: MusicPlayerState, show_player: bool, show_lyrics: bool) -> Div {
    let is_tidal = track.service == "Tidal";

    let lyrics_above = settings_model::value("plugins.MusicControls.lyricsPosition")
        .and_then(|v| v.as_str().map(|s| s == "above"))
        .unwrap_or(false);
    let show_note = settings_model::get_or("plugins.MusicControls.showMusicNoteOnNoLyrics", true);
    let hover_controls = settings_model::get_or("plugins.MusicControls.hoverControls", false);
    ensure_music_icons();
    MUSIC_PLAYING.store(track.playing, Ordering::Release);
    ensure_music_ticker();

    let (controls_anim, is_animating) = if !hover_controls {
        (1.0f32, false)
    } else if let Ok(guard) = MUSIC_HOVER_ANIM.lock() {
        match *guard {
            Some(anim) => anim.sample(),
            None => (
                if MUSIC_CARD_HOVERED.load(Ordering::Acquire) {
                    1.0
                } else {
                    0.0
                },
                false,
            ),
        }
    } else {
        (
            if MUSIC_CARD_HOVERED.load(Ordering::Acquire) {
                1.0
            } else {
                0.0
            },
            false,
        )
    };
    MUSIC_ANIMATING.store(is_animating, Ordering::Release);

    let lyric_line: Option<String> = if show_lyrics {
        let l = LYRICS_STATE.lock().ok().and_then(|guard| {
            guard
                .as_ref()
                .filter(|s| s.track_id.is_empty() || s.track_id == track.track_id)
                .map(|s| s.line_label.clone())
        });
        l.or_else(|| show_note.then(|| "♪".to_owned()))
    } else {
        None
    };

    // Float flush directly above `UserPanels` (`bottom: 100%`, same exact left/right width as
    // Phoenix's `justjxke` account bar underneath).
    let mut wrapper = g.style(g.flex_col(g.flex(g.div())), |style| {
        style.put(style.layout.position, 1u8); // Absolute
        style.put(style.layout.inset + 16, (u64::from(1.0f32.to_bits()) << 32) | 2); // bottom: 100%
        style.px::<1>(style.layout.inset + 24, 0.0); // left: 0
        style.px::<1>(style.layout.inset + 8, 0.0); // right: 0
        style.width(1.0);
        style.px::<2>(style.layout.gap, 4.0);
        style.flex_shrink(0.0);
    });
    wrapper = g.block_mouse(wrapper);

    if lyrics_above && let Some(line) = &lyric_line {
        wrapper = g.child(wrapper, render_lyrics_strip(g, line));
    }

    if show_player {
        let extra_ms = if track.playing {
            track.updated_at.elapsed().as_millis() as u64
        } else {
            0
        };
        let pos_ms = (track.position_ms + extra_ms).min(track.duration_ms.max(track.position_ms));
        let progress = if track.duration_ms > 0 {
            (pos_ms as f32 / track.duration_ms as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };

        // 1:1 dark OLED player card docked flush above the account bar (matches Discord Stable).
        let mut card = g.style(g.flex_col(g.flex(g.div())), |style| {
            style.width(1.0);
            style.px::<1>(style.layout.padding, 10.0); // top
            style.px::<1>(style.layout.padding + 8, 12.0); // right
            style.px::<1>(style.layout.padding + 16, 8.0); // bottom
            style.px::<1>(style.layout.padding + 24, 12.0); // left
            style.px::<2>(style.layout.gap, 8.0);
            // Rounded top corners (10px), flush bottom edge (0px) sitting directly on account bar.
            style.put(
                style.layout.corner_radii,
                [
                    u64::from((10.0 * crate::components::gpui::zoom()).to_bits()) << 32,
                    u64::from((10.0 * crate::components::gpui::zoom()).to_bits()) << 32,
                    0u64,
                    0u64,
                ],
            );
            style.background([0.0, 0.0, 0.02, 1.0]);
            style.border();
        });
        if hover_controls {
            card = g.attach_hover_state(card, &MUSIC_CARD_HOVERED, on_music_card_hover);
        }

        // Row 1: 44x44 rounded Album Art + Title / Artist / Album
        let art_box = if let Some(asset) = &track.artwork_asset {
            g.rounded_image_with_radius(asset, 44.0, 4.0)
        } else {
            let fallback_icon = g.hover_icon(
                if is_tidal {
                    "icons/Music.svg"
                } else {
                    "icons/SpotifyBrand.svg"
                },
                24.0,
                if is_tidal {
                    [0.0, 0.0, 0.85, 1.0]
                } else {
                    [0.39, 0.65, 0.48, 1.0]
                },
                [0.0, 0.0, 1.0, 1.0],
            );
            let box_div = g.style(g.flex(g.div()), |style| {
                style.px::<2>(style.layout.size, 44.0);
                style.flex_shrink(0.0);
                style.put(style.layout.align_items, 4u8);
                style.put(style.layout.justify_content, 4u8);
                style.px::<4>(style.layout.corner_radii, 4.0);
                style.background([0.65, 0.08, 0.14, 1.0]);
            });
            g.child(box_div, fallback_icon)
        };
        let art_wrap = g.style(g.div(), |style| {
            style.px::<2>(style.layout.size, 44.0);
            style.flex_shrink(0.0);
        });
        let art_slot = g.child(
            g.attach_left_click(art_wrap, "music:open", on_music_left_click),
            art_box,
        );

        let mut info = g.style(g.flex_col(g.flex(g.div())), |style| {
            style.flex_grow(1.0);
            style.flex_shrink(1.0);
            style.px::<1>(style.layout.min_size, 0.0);
            style.px::<2>(style.layout.gap, 1.0);
            style.put(style.layout.overflow, [2u8; 2]);
        });
        info = g.child(info, g.text(&track.title_label, 13.5, 700.0, [0.0, 0.0, 1.0, 1.0]));
        if !track.artist_label.is_empty() {
            info = g.child(info, g.text(&track.artist_label, 12.0, 400.0, [0.0, 0.0, 0.80, 1.0]));
        }
        if !track.album_label.is_empty() {
            info = g.child(info, g.text(&track.album_label, 12.0, 400.0, [0.0, 0.0, 0.72, 1.0]));
        }

        let top_row = g.style(g.flex(g.div()), |style| {
            style.width(1.0);
            style.px::<2>(style.layout.gap, 10.0);
            style.put(style.layout.align_items, 4u8); // Center
        });
        card = g.child(card, g.child(g.child(top_row, art_slot), info));

        // Row 2: Scrubber Progress Bar + Timestamps (`00:10` .. `02:16`)
        let percent_len = |fraction: f32| (u64::from(fraction.to_bits()) << 32) | 2;
        let rail = g.style(g.div(), |style| {
            style.width(1.0);
            style.px::<1>(style.layout.size + 8, 4.0);
            style.px::<4>(style.layout.corner_radii, 2.0);
            style.background([0.65, 0.06, 0.25, 1.0]);
        });
        let fill = g.style(g.div(), |style| {
            style.put(style.layout.position, 1u8);
            style.px::<1>(style.layout.inset, 5.0); // top
            style.px::<1>(style.layout.inset + 24, 0.0); // left
            style.put(style.layout.size, percent_len(progress));
            style.px::<1>(style.layout.size + 8, 4.0);
            style.px::<4>(style.layout.corner_radii, 2.0);
            style.background([0.653, 0.86, 0.65, 1.0]); // Blurple progress bar
        });
        // Position the 12px scrubber knob via proportional flex spacers across the full bar width
        // so 0% sits flush at the left edge and 100% sits flush at the right edge at any sidebar width.
        let left_spacer = g.style(g.div(), |style| {
            style.px::<1>(style.layout.min_size, 0.0);
            style.flex_grow(progress);
            style.flex_shrink(1.0);
        });
        let knob = g.style(g.div(), |style| {
            style.px::<2>(style.layout.size, 12.0);
            style.flex_shrink(0.0);
            style.px::<4>(style.layout.corner_radii, 6.0);
            style.background([0.0, 0.0, 1.0, 1.0]); // White scrubber knob
        });
        let right_spacer = g.style(g.div(), |style| {
            style.px::<1>(style.layout.min_size, 0.0);
            style.flex_grow((1.0 - progress).max(0.0));
            style.flex_shrink(1.0);
        });
        let knob_track = g.style(g.flex(g.div()), |style| {
            style.put(style.layout.position, 1u8);
            style.px::<4>(style.layout.inset, 0.0);
            style.width(1.0);
            style.px::<1>(style.layout.size + 8, 14.0);
            style.put(style.layout.align_items, 4u8);
        });
        let knob_track = g.child(g.child(g.child(knob_track, left_spacer), knob), right_spacer);

        let bar_wrap = g.style(g.flex(g.div()), |style| {
            style.width(1.0);
            style.px::<1>(style.layout.size + 8, 14.0);
            style.put(style.layout.align_items, 4u8);
        });
        let bar_wrap = g.attach_seek_bar(bar_wrap, on_music_seek);
        let bar_wrap = g.child(g.child(g.child(bar_wrap, rail), fill), knob_track);

        let times = g.style(g.flex(g.div()), |style| {
            style.width(1.0);
            style.put(style.layout.justify_content, 6u8); // SpaceBetween
            style.put(style.layout.align_items, 4u8);
        });
        let times = g.child(
            g.child(times, g.text(&mm_ss_label(pos_ms), 11.0, 500.0, [0.0, 0.0, 0.85, 1.0])),
            g.text(&track.dur_label, 11.0, 500.0, [0.0, 0.0, 0.85, 1.0]),
        );
        let progress_col = g.child(g.child(g.stack(2.0), bar_wrap), times);
        card = g.child(card, progress_col);

        // Row 3: Shuffle / Previous / Play-Pause / Next / Repeat — smoothly slides open/closed
        // (180ms ease-out cubic height + opacity) when hovering anywhere on the card.
        if controls_anim > 0.01 {
            let mut ctrls = g.style(g.flex(g.div()), |style| {
                style.width(1.0);
                style.px::<2>(style.layout.gap, 12.0);
                style.put(style.layout.justify_content, 4u8); // Center
                style.put(style.layout.align_items, 4u8);
                if controls_anim < 0.999 {
                    style.px::<1>(style.layout.size + 8, 34.0 * controls_anim);
                    style.put(style.layout.overflow, [2u8; 2]); // Clip smoothly while sliding
                    style.put(style.layout.opacity, 1u32);
                    style.put(style.layout.opacity + 4, controls_anim);
                } else {
                    style.px::<1>(style.layout.size + 8, 34.0);
                }
            });
            let active_green = [0.39, 0.65, 0.48, 1.0];
            let active_green_bg = Some([0.39, 0.32, 0.14, 1.0]);
            let idle_col = [0.0, 0.0, 0.78, 1.0];
            let white = [0.0, 0.0, 0.96, 1.0];

            ctrls = g.child(
                ctrls,
                render_music_control_btn(
                    g,
                    "music:shuffle",
                    ICON_SHUFFLE,
                    18.0,
                    if track.shuffling { active_green } else { idle_col },
                    if track.shuffling { active_green_bg } else { None },
                ),
            );
            ctrls = g.child(
                ctrls,
                render_music_control_btn(g, "music:prev", ICON_PREV, 20.0, idle_col, None),
            );
            ctrls = g.child(
                ctrls,
                render_music_control_btn(
                    g,
                    "music:playpause",
                    if track.playing {
                        "icons/Pause.svg"
                    } else {
                        "icons/Play.svg"
                    },
                    20.0,
                    white,
                    None,
                ),
            );
            ctrls = g.child(
                ctrls,
                render_music_control_btn(g, "music:next", ICON_NEXT, 20.0, idle_col, None),
            );
            ctrls = g.child(
                ctrls,
                render_music_control_btn(
                    g,
                    "music:repeat",
                    ICON_REPEAT,
                    18.0,
                    if track.repeating { active_green } else { idle_col },
                    if track.repeating { active_green_bg } else { None },
                ),
            );
            card = g.child(card, ctrls);
        }

        wrapper = g.child(wrapper, card);
    }

    if !lyrics_above && let Some(line) = &lyric_line {
        wrapper = g.child(wrapper, render_lyrics_strip(g, line));
    }

    wrapper
}

fn on_user_area_right_click(arg: &'static str, _app: *mut c_void) {
    let mut parts = arg.splitn(3, '\x1f');
    let (Some(slot), Some(owner), Some(id)) = (parts.next(), parts.next(), parts.next()) else {
        return;
    };
    crate::bridge::dispatch_event(
        "equicord:extension-context",
        json!({ "slot": slot, "owner": owner, "id": id }),
    );
}

/// Appends any active above-panel cards (`MusicControls` Spotify/Tidal player + synced lyrics)
/// directly onto `UserPanels`'s own live `Div` — leaving Phoenix's native `justjxke` account bar 100%
/// untouched in place.
#[cfg(target_arch = "aarch64")]
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
pub fn attach_user_panels_overlays(orig_any: [u64; 4], app: *mut c_void) {
    let Some((track, show_player, show_lyrics)) = pending_overlays(app) else {
        return;
    };
    let g = Gpui;
    let _ = g.append_to_any_div(orig_any, || build_music_player_div(&g, track, show_player, show_lyrics));
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn pending_overlays(app: *mut c_void) -> Option<ActiveTrack> {
    if !app.is_null() {
        LAST_USER_PANELS_APP.store(app as usize, Ordering::Release);
    }
    if !gpui::is_ready() {
        return None;
    }
    active_music_track()
}

fn on_user_area_click(arg: &'static str) {
    let mut parts = arg.splitn(3, '\x1f');
    let (Some(slot), Some(owner), Some(id)) = (parts.next(), parts.next(), parts.next()) else {
        return;
    };
    let ctx = crate::plugin_api::extensions::live_context();
    let mut payload = json!({
        "slot": slot,
        "owner": owner,
        "id": id,
    });
    if ctx.channel_id != 0 {
        payload["channelId"] = json!(ctx.channel_id.to_string());
    }
    if ctx.guild_id != 0 {
        payload["guildId"] = json!(ctx.guild_id.to_string());
    }
    if ctx.user_id != 0 {
        payload["userId"] = json!(ctx.user_id.to_string());
    }
    crate::bridge::dispatch_event("equicord:extension-click", payload);
}

fn short_label(entry: &crate::plugin_api::extensions::ExtensionEntry, max_chars: usize) -> String {
    let raw = entry.meta["label"]
        .as_str()
        .or_else(|| entry.meta["text"].as_str())
        .or_else(|| entry.meta["tooltip"].as_str())
        .or_else(|| entry.meta["title"].as_str())
        .unwrap_or(&entry.id)
        .trim();
    if raw.is_empty() {
        entry.id.clone()
    } else if raw.chars().count() > max_chars {
        let mut s: String = raw.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    } else {
        raw.to_owned()
    }
}

fn tooltips_removed() -> bool {
    settings_model::get_or("plugins.Declutter.enabled", false)
        && settings_model::get_or("plugins.Declutter.removeButtonTooltips", false)
}

fn user_area_row(g: &Gpui) -> Option<Div> {
    let entries = crate::plugin_api::extensions::visible_by_priority("user_area");
    if entries.is_empty() {
        return None;
    }

    let mut row = g.style(g.flex(g.div()), |style| {
        style.px::<2>(style.layout.gap, 4.0);
        style.put(style.layout.align_items, 4u8); // Center
    });

    for entry in &entries {
        row = g.child(row, user_area_button(g, entry));
    }
    Some(row)
}

fn user_area_button(g: &Gpui, entry: &crate::plugin_api::extensions::ExtensionEntry) -> Div {
    if entry.meta.get("node").is_some_and(serde_json::Value::is_object) {
        let (owner, id) = (entry.owner.as_str(), entry.id.as_str());
        return crate::components::settings::tabs::plugins::render_extension_node(
            g,
            "user_area",
            owner,
            id,
            &entry.meta["node"],
        );
    }
    let Ok(arg) = gpui::interned(&format!("user_area\x1f{}\x1f{}", entry.owner, entry.id)) else {
        return g.div();
    };
    let icon = g.valid_icon(&entry.meta).or_else(|| {
        entry.meta["icon"]
            .as_str()
            .filter(|path| crate::components::artwork::has(path))
            .and_then(|path| gpui::interned_asset(path).ok())
    });
    let show_label = entry.meta["showLabel"].as_bool().unwrap_or(false);
    let slashed = entry.meta["slash"].as_bool().unwrap_or(false);
    let has_context_menu = entry.meta["contextMenu"].as_bool().unwrap_or(false);
    let disabled = entry.meta["disabled"].as_bool().unwrap_or(false);
    let click: fn(&'static str) = if disabled { |_| {} } else { on_user_area_click };
    let btn = if let (Some(icon_path), false) = (icon, show_label) {
        let tooltip = if tooltips_removed() {
            String::new()
        } else {
            short_label(entry, 32)
        };
        let (color, hover, bg) = Gpui::slot_icon_colors(&entry.meta);
        let [danger, theme_hover, normal] = COLORS.each_ref().map(|color| {
            let (h, s, l, a) = crate::components::theme_engine::rgba_u32_to_hsl(color.load(Ordering::Relaxed));
            (a != 0).then_some([h / 360.0, s, l, f32::from(a) / 255.0])
        });
        let (color, hover) = if let Some(red) = danger.filter(|_| entry.meta["redGlow"].as_bool() == Some(true)) {
            (red, red)
        } else if entry.meta["orangeGlow"].as_bool() == Some(true) {
            // Discord's warning color, the account row's theme pick has no orange.
            let orange = [40.0 / 360.0, 0.86, 0.57, 1.0];
            (orange, orange)
        } else if let (Some(normal), Some(theme_hover)) = (normal, theme_hover)
            && entry.meta["color"].is_null()
            && entry.meta["active"] != true
        {
            (normal, theme_hover)
        } else {
            (color, hover)
        };
        g.slot_icon_button_slashed(
            arg, &tooltip, icon_path, slashed, 32.0, 20.0, 6.0, 0.0, color, hover, bg, click,
        )
    } else {
        let label = &short_label(entry, 16);
        let variant = Gpui::slot_button_variant(&entry.meta);
        g.button_for_icon(g.div(), arg, label, variant, 0, icon, click)
    };
    let btn = if disabled {
        g.style(btn, |style| {
            style.put(style.layout.opacity, 1u32);
            style.put(style.layout.opacity + 4, 0.5f32);
        })
    } else if has_context_menu {
        g.attach_right_click(btn, arg, on_user_area_right_click)
    } else {
        btn
    };
    crate::plugin_api::button_menu::attach(g, btn, entry, crate::plugin_api::button_menu::Placement::Above(32.0))
}

extern "C" fn eq_user_area_post(out: *mut [[u64; 4]; 2]) {
    if out.is_null() || !gpui::is_ready() {
        return;
    }
    // SAFETY: `out` holds the initialized `(AnyElement, AnyElement)` pair (Mute, Deafen) written by original.
    let first = unsafe { (*out)[0] };
    if first[0] == 0 {
        return;
    }
    let g = Gpui;
    let Some(row) = user_area_row(&g) else {
        return;
    };
    let row = g.push_any(row, first);
    // SAFETY: `first` was moved into `row`; `into_any` replaces `(*out)[0]` while preserving `(*out)[1]`.
    g.into_any(row, unsafe { (*out)[0].as_mut_ptr().cast() });
}

#[repr(C)]
struct Hosted {
    drop: *const (),
    size: usize,
    align: usize,
    entity: *const (),
    empty: *const (),
    send: *const (),
    update: *const (),
    render: *const (),
    cached: *const (),
    styled: *const (),
}

// SAFETY: the table holds only function addresses and is never written.
unsafe impl Sync for Hosted {}

static HOSTED: Hosted = Hosted {
    drop: hosted_ignore as *const (),
    size: 8,
    align: 8,
    entity: eq_hosted_entity as *const (),
    empty: eq_hosted_empty as *const (),
    send: hosted_ignore as *const (),
    update: hosted_ignore as *const (),
    #[cfg(target_arch = "x86_64")]
    render: hosted_render as *const (),
    #[cfg(target_arch = "aarch64")]
    render: eq_hosted_render as *const (),
    cached: eq_hosted_cached as *const (),
    styled: hosted_styled as *const (),
};

extern "C" fn hosted_ignore() {}

extern "C" fn hosted_styled() -> bool {
    false
}

#[cfg(target_arch = "x86_64")]
extern "C" fn eq_hosted_empty(out: *mut u64) -> *mut u64 {
    // SAFETY: `out` is the slot the caller hands in for the returned value.
    unsafe { out.write(u64::MAX) };
    out
}

#[cfg(target_arch = "x86_64")]
extern "C" fn eq_hosted_cached(out: *mut u32) -> *mut u32 {
    // SAFETY: `out` is the slot the caller hands in for the returned Option.
    unsafe { out.write(0) };
    out
}

extern "C" fn hosted_render(out: *mut u64, index: *const usize, _: *mut u8, _: usize) -> *mut u64 {
    // SAFETY: `out` is the renderer's Option<AnyElement> slot and `index` the data of an Rc `add_plugin_buttons` made.
    let index = unsafe {
        out.write(0);
        index.read()
    };
    let _ = std::panic::catch_unwind(|| {
        if !gpui::is_ready() {
            return;
        }
        let g = Gpui;
        if let Some(entry) = crate::plugin_api::extensions::visible_by_priority("user_area").get(index) {
            g.into_any(user_area_button(&g, entry), out.cast());
        }
    });
    out
}

unsafe extern "C" {
    fn eq_hosted_entity();
    #[cfg(target_arch = "aarch64")]
    fn eq_hosted_empty();
    #[cfg(target_arch = "aarch64")]
    fn eq_hosted_cached();
    #[cfg(target_arch = "aarch64")]
    fn eq_hosted_render();
}

#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    ".globl eq_hosted_entity",
    "eq_hosted_entity:",
    "    mov eax, -1",
    "    xor edx, edx",
    "    ret",
);

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {eq_hosted_entity}",
    ".p2align 2",
    "{eq_hosted_entity}:",
    "    mov w0, #-1",
    "    mov w1, #0",
    "    ret",
    ".globl {eq_hosted_empty}",
    ".p2align 2",
    "{eq_hosted_empty}:",
    "    mov x9, #-1",
    "    str x9, [x8]",
    "    ret",
    ".globl {eq_hosted_cached}",
    ".p2align 2",
    "{eq_hosted_cached}:",
    "    str wzr, [x8]",
    "    ret",
    ".globl {eq_hosted_render}",
    ".p2align 2",
    "{eq_hosted_render}:",
    "    mov x3, x2",
    "    mov x2, x1",
    "    mov x1, x0",
    "    mov x0, x8",
    "    b {render}",
    render = sym hosted_render,
    eq_hosted_entity = sym eq_hosted_entity,
    eq_hosted_empty = sym eq_hosted_empty,
    eq_hosted_cached = sym eq_hosted_cached,
    eq_hosted_render = sym eq_hosted_render,
);

fn add_plugin_buttons(parent: &mut usize) {
    let Some(inline) = INLINE.get().filter(|_| gpui::is_ready()) else {
        return;
    };
    let count = crate::plugin_api::extensions::visible_by_priority("user_area").len();
    // SAFETY: make_mut and push are the ones the account row's child call makes, the Rc is laid out like
    // Phoenix's Rc<dyn _> with our table, and Phoenix frees it with its own allocator.
    unsafe {
        let make_mut: extern "C" fn(*mut usize) -> *mut u8 = core::mem::transmute(inline.make_mut);
        let push: extern "C" fn(*mut u8, *const [usize; 4]) = core::mem::transmute(inline.push);
        for index in 0..count {
            let rc = gpui::allocate(8, 24).cast::<[usize; 3]>();
            if rc.is_null() {
                return;
            }
            rc.write([1, 1, index]);
            push(
                make_mut(parent),
                &[4, rc as usize, &HOSTED as *const Hosted as usize, 0],
            );
        }
    }
}

extern "C-unwind" fn control_detour(index: usize, a: usize, b: usize, c: usize) -> usize {
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(usize, usize, usize, usize) -> usize =
        unsafe { core::mem::transmute(CONTROL_TRAMP.load(Ordering::Acquire)) };
    if let Some(offsets) = COLOR_OFFSETS.get()
        && b != 0
    {
        for (color, offset) in COLORS.iter().zip(offsets) {
            // SAFETY: the account control takes the theme it colors its icons from as its third argument, and
            // `offset` is a color field it reads from that theme.
            color.store(
                unsafe { ((b + offset) as *const u32).read_unaligned() },
                Ordering::Relaxed,
            );
        }
    }
    BARE_BUTTON.set(tooltips_removed());
    let control = original(index, a, b, c);
    BARE_BUTTON.set(false);
    if index as u8 == 0 {
        MUTE.store(control, Ordering::Release);
    }
    control
}

extern "C-unwind" fn child_detour(mut parent: usize, child: usize) -> usize {
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(usize, usize) -> usize =
        unsafe { core::mem::transmute(CHILD_TRAMP.load(Ordering::Acquire)) };
    if child != 0
        && MUTE
            .compare_exchange(child, 0, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
    {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| add_plugin_buttons(&mut parent)));
    }
    original(parent, child)
}

extern "C-unwind" fn settings_detour(a: usize, b: usize, c: usize, d: usize) -> usize {
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(usize, usize, usize, usize) -> usize =
        unsafe { core::mem::transmute(SETTINGS_TRAMP.load(Ordering::Acquire)) };
    BARE_BUTTON.set(tooltips_removed());
    let button = original(a, b, c, d);
    BARE_BUTTON.set(false);
    button
}

extern "C-unwind" fn tooltip_detour(element: usize, text: *const [usize; 3], a: usize, b: usize, c: usize) -> usize {
    if BARE_BUTTON.get() {
        // SAFETY: the text is moved in. Both builders gave a copy of it to the button's label first, so
        // giving up this owner of an `Arc<str>` never leaves it without one.
        unsafe {
            let words = text.read();
            if words[0] as u8 == ARC_TAG {
                AtomicUsize::from_ptr(words[1] as *mut usize).fetch_sub(1, Ordering::Release);
            }
        }
        return element;
    }
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(usize, *const [usize; 3], usize, usize, usize) -> usize =
        unsafe { core::mem::transmute(TOOLTIP_TRAMP.load(Ordering::Acquire)) };
    original(element, text, a, b, c)
}

fn install_tooltips(image: &Image, inline: Inline) -> Result<(), String> {
    use crate::utils::arguments::forwards;
    let (settings, tooltip) = locate_tooltips(image, inline)?;
    forwards(image, settings, 4).map_err(|refusal| refusal.describe("the settings button"))?;
    forwards(image, tooltip, 5).map_err(|refusal| refusal.describe("the tooltip setter"))?;
    let hooks = [
        (settings, settings_detour as *const () as usize, &SETTINGS_TRAMP),
        (tooltip, tooltip_detour as *const () as usize, &TOOLTIP_TRAMP),
    ];
    // SAFETY: `settings` builds the settings button and returns its element, `tooltip` takes an element, a moved
    // `SharedString` and three more words and returns the element, and each detour forwards them.
    unsafe { crate::utils::hook::Hook::install_all(&hooks) }
        .map_err(|(at, err)| format!("tooltip hook at {:#x} failed: {err}", at - image.base))
}

fn inline_targets(image: &Image) -> Result<Inline, String> {
    use crate::utils::arguments::forwards;
    let inline = locate_inline(image)?;
    forwards(image, inline.control, 4).map_err(|refusal| refusal.describe("the account control"))?;
    forwards(image, inline.child, 2).map_err(|refusal| refusal.describe("the account row child"))?;
    Ok(inline)
}

fn install_inline(image: &Image) -> Result<Inline, String> {
    let inline = inline_targets(image)?;
    let hooks = [
        (inline.control, control_detour as *const () as usize, &CONTROL_TRAMP),
        (inline.child, child_detour as *const () as usize, &CHILD_TRAMP),
    ];
    // SAFETY: `control` builds one account control by index and returns its element, `child` adds an element
    // to another and returns it, and each detour forwards the arguments its target reads.
    unsafe { crate::utils::hook::Hook::install_all(&hooks) }
        .map_err(|(at, err)| format!("account row hook at {:#x} failed: {err}", at - image.base))?;
    let _ = INLINE.set(inline);
    Ok(inline)
}

#[cfg(target_arch = "x86_64")]
type Pair = *mut [[u64; 4]; 2];

#[cfg(target_arch = "x86_64")]
#[allow(clippy::too_many_arguments)]
extern "C-unwind" fn controls_detour(
    out: Pair,
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    e: usize,
    f: usize,
    h: usize,
) -> Pair {
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(Pair, usize, usize, usize, usize, usize, usize, usize) -> Pair =
        unsafe { core::mem::transmute(USER_AREA_TRAMP.load(Ordering::Acquire)) };
    original(out, a, b, c, d, e, f, h);
    eq_user_area_post(out);
    out
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn host_detour(out: *mut Div, host: *mut Div, child: usize) -> *mut Div {
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(*mut Div, *mut Div, usize) -> *mut Div =
        unsafe { core::mem::transmute(USER_AREA_TRAMP.load(Ordering::Acquire)) };
    if IN_HOST_DETOUR.replace(true) {
        return original(out, host, child);
    }
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            IN_HOST_DETOUR.set(false);
        }
    }
    let _guard = Guard;
    // SAFETY: the verified builder receives an initialized native host.
    let panel = std::panic::catch_unwind(|| unsafe { gpui::surface_layers::pending_user_panel(host) })
        .ok()
        .flatten();
    original(out, host, child);
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(panel) = panel {
            // SAFETY: the original initialized the host output.
            unsafe { panel.defer(out) };
        }
        if !gpui::is_ready() {
            return;
        }
        let g = Gpui;
        if let Some(row) = user_area_row(&g).filter(|_| INLINE.get().is_none()) {
            // SAFETY: the original wrote the host Div to `out`, and it moves through `g.child` back into it.
            unsafe { out.write_unaligned(g.child(out.read_unaligned(), row)) };
        }
        attach_overlays(out);
    }));
    out
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn panels_child_detour(out: *mut Div, host: *mut Div, child: usize) -> *mut Div {
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(*mut Div, *mut Div, usize) -> *mut Div =
        unsafe { core::mem::transmute(PANELS_CHILD_TRAMP.load(Ordering::Acquire)) };
    original(out, host, child);
    if PANELS_CHILD_LEFT.try_update(Ordering::AcqRel, Ordering::Acquire, |left| left.checked_sub(1)) == Ok(1) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if !gpui::is_ready() {
                return;
            }
            attach_overlays(out);
        }));
    }
    out
}

#[cfg(target_arch = "x86_64")]
fn attach_overlays(out: *mut Div) {
    let Some((track, show_player, show_lyrics)) = pending_overlays(core::ptr::null_mut()) else {
        return;
    };
    let g = Gpui;
    Gpui::enter_render_guard();
    // SAFETY: the original wrote the Div to `out`, and it moves out of `out` and back into it.
    let mut host = unsafe { out.read_unaligned() };
    host = g.style(host, |style| style.put(style.layout.overflow, [0u8; 2]));
    host = g.child(host, build_music_player_div(&g, track, show_player, show_lyrics));
    // SAFETY: as above.
    unsafe { out.write_unaligned(host) };
    Gpui::leave_render_guard();
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn render_detour(out: usize, a: usize, b: usize, c: usize, d: usize, e: usize, f: usize) -> usize {
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(usize, usize, usize, usize, usize, usize, usize) -> usize =
        unsafe { core::mem::transmute(RENDER_TRAMP.load(Ordering::Acquire)) };
    if gpui::is_ready() {
        let window = [out, a, b, c, d, e, f][RENDER_WINDOW.load(Ordering::Relaxed)];
        Gpui::capture_user_panels_view(window as *mut c_void);
    }
    PANELS_CHILD_LEFT.store(PANELS_CHILD_CALLS.load(Ordering::Relaxed), Ordering::Release);
    original(out, a, b, c, d, e, f)
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn render_window(image: &Image, render: usize) -> Result<usize, crate::utils::arguments::Refusal> {
    use crate::utils::arguments::{self, Refusal};
    let registers = arguments::abi(image)?.registers();
    match arguments::forwards(image, render, RENDER_ARGUMENTS) {
        Ok(()) => Ok(RENDER_ARGUMENTS - 2),
        Err(Refusal::Fewer { found, .. }) if found > registers => Ok(found - 2),
        Err(refusal) => Err(refusal),
    }
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_user_area_entry();
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {eq_user_area_entry}",
    ".p2align 2",
    "{eq_user_area_entry}:",
    "    stp x29, x30, [sp, #-32]!",
    "    mov x29, sp",
    "    str x19, [sp, #16]",
    "    mov x19, x8",
    crate::utils::arm64::load_trampoline!("{tramp}"),
    "    blr x16",
    "    mov x0, x19",
    "    bl {post}",
    "    ldr x19, [sp, #16]",
    "    ldp x29, x30, [sp], #32",
    "    ret",
    tramp = sym USER_AREA_TRAMP,
    post = sym eq_user_area_post,
    eq_user_area_entry = sym eq_user_area_entry,
);

pub fn install(image: &Image) -> String {
    use crate::utils::hook::Hook;
    let site = match locate(image) {
        Ok(site) => site,
        Err(err) => return format!("user_area: {err}"),
    };
    let inline = match site {
        Site::Controls(_) => String::new(),
        Site::LastChild(..) => match install_inline(image) {
            Ok(inline) => {
                let danger = match locate_colors(image, inline.control) {
                    Ok(offsets) => {
                        let _ = COLOR_OFFSETS.set(offsets);
                        format!(", colors at theme {offsets:#x?}")
                    }
                    Err(err) => format!(", {err}"),
                };
                let tooltips = install_tooltips(image, inline)
                    .err()
                    .map_or_else(String::new, |err| format!(", {err}"));
                format!(
                    ", plugin buttons in the account row at {:#x}{danger}{tooltips}",
                    inline.child - image.base
                )
            }
            Err(err) => format!(", {err}"),
        },
    };
    let target = match hook_target(image, site) {
        Ok(target) => target,
        Err(HookRefusal::NoArm64Entry(err)) => return format!("user_area: {err}{inline}"),
        Err(HookRefusal::Arguments(err)) => return format!("user_area: {err}"),
    };
    #[cfg(target_arch = "aarch64")]
    let detour = eq_user_area_entry as *const () as usize;
    #[cfg(target_arch = "x86_64")]
    let detour = match site {
        Site::Controls(_) => controls_detour as *const () as usize,
        Site::LastChild(..) => host_detour as *const () as usize,
    };
    if matches!(site, Site::LastChild(..))
        && let Err(error) = gpui::surface_layers::prepare_user_panel(image)
    {
        crate::log(&format!("surface classes: account panel stacking unavailable, {error}"));
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    if let Site::LastChild(_, render, _) = site {
        match gpui::surface_layers::install_host_layer(image, render) {
            Ok(()) => crate::log("surface classes: native account host foreground layer installed"),
            Err(error) => crate::log(&format!(
                "surface classes: native account host foreground layer unavailable, {error}"
            )),
        }
    }
    if let Site::LastChild(_, _, call) = site {
        if let Err(err) = crate::utils::hook::replace_direct_call(image, call, target, detour, || {
            USER_AREA_TRAMP.store(target, Ordering::Release);
            Ok(())
        }) {
            return format!("user_area: {err}");
        }
    } else {
        // SAFETY: hook_target checked the controls builder's arguments before installing its detour.
        let hook = match unsafe { Hook::install(target, detour, &USER_AREA_TRAMP) } {
            Ok(h) => h,
            Err(err) => return format!("user_area: hook install failed at {target:#x}: {err}"),
        };
        std::mem::forget(hook);
    }
    ensure_spotify_poller();
    let what = match site {
        Site::Controls(_) => "account panel controls",
        Site::LastChild(..) => "user panels host",
    };
    #[cfg(target_arch = "aarch64")]
    let render = "";
    #[cfg(target_arch = "x86_64")]
    let render = match site {
        Site::Controls(_) => locate_panels(image).and_then(|(child, render, calls)| {
            crate::utils::arguments::forwards(image, child, HOST_ARGUMENTS)
                .map_err(|refusal| refusal.describe("the UserPanels child"))?;
            // SAFETY: `child` adds a child to the Div the UserPanels render builds (sret `Div`), and the
            // detour forwards its three arguments.
            let hook = unsafe { Hook::install(child, panels_child_detour as *const () as usize, &PANELS_CHILD_TRAMP) }
                .map_err(|err| format!("UserPanels child hook failed at {child:#x}: {err}"))?;
            std::mem::forget(hook);
            PANELS_CHILD_CALLS.store(calls, Ordering::Relaxed);
            Ok(render)
        }),
        Site::LastChild(_, render, _) => Ok(render),
    };
    #[cfg(target_arch = "x86_64")]
    let render = match render {
        Ok(render) => match render_window(image, render) {
            Ok(window) => {
                RENDER_WINDOW.store(window, Ordering::Relaxed);
                // SAFETY: `render` starts the user panels render, and the detour forwards every argument the
                // check counted.
                match unsafe { Hook::install(render, render_detour as *const () as usize, &RENDER_TRAMP) } {
                    Ok(hook) => {
                        std::mem::forget(hook);
                        format!(", its render at {:#x}", render - image.base)
                    }
                    Err(err) => format!(", render hook failed at {render:#x}: {err}"),
                }
            }
            Err(refusal) => format!(", {}", refusal.describe("the user panels render")),
        },
        Err(err) => format!(", {err}"),
    };
    format!("user_area: hooked {what} at {:#x}{render}{inline}", target - image.base)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::pins::{Address, Count, Index, Offset, Pins};

    #[test]
    fn time_labels_round_down_to_the_second_and_stop_at_the_ceiling() {
        assert_eq!(mm_ss_label(0), "00:00");
        assert_eq!(mm_ss_label(4_999_400), "83:19");
        assert_eq!(mm_ss_label(35_999_000), "599:59");
        assert_eq!(mm_ss_label(36_000_000), "599:59");
        assert_eq!(mm_ss_label(u64::MAX), "599:59");
    }

    #[test]
    fn locates_user_area_hook() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_mem, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let mut pins = Pins::open(&image, "user_area");
            match locate(&image).unwrap_or_else(|err| panic!("{variable}: {err}")) {
                Site::Controls(target) => {
                    pins.address("controls", target);
                    let panels = locate_panels(&image).ok().filter(|_| !image.arm64);
                    pins.pin("panels_child", panels.map(|(child, ..)| Address(child - image.base)));
                    pins.pin(
                        "panels_render",
                        panels.map(|(_, render, _)| Address(render - image.base)),
                    );
                    pins.pin("panels_child_calls", panels.map(|(.., calls)| Count(calls)));
                }
                Site::LastChild(target, render, _) => {
                    pins.address("last_child", target);
                    pins.address("render", render);
                    if !image.arm64 {
                        pins.pin("render_window", render_window(&image, render).ok().map(Index));
                    }
                    let inline = locate_inline(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
                    pins.address("account_control", inline.control);
                    pins.address("account_child", inline.child);
                    pins.address("account_make_mut", inline.make_mut);
                    pins.address("account_push", inline.push);
                    let [danger, hover, normal] =
                        locate_colors(&image, inline.control).unwrap_or_else(|err| panic!("{variable}: {err}"));
                    pins.pin("danger_color_offset", Offset(danger));
                    pins.pin("hover_color_offset", Offset(hover));
                    pins.pin("normal_color_offset", Offset(normal));
                    let (settings, tooltip) =
                        locate_tooltips(&image, inline).unwrap_or_else(|err| panic!("{variable}: {err}"));
                    pins.address("settings_button", settings);
                    pins.address("tooltip", tooltip);
                }
            }
        }
    }

    #[test]
    fn the_x86_hook_targets_forward_their_arguments() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF"] {
            let Some((_mem, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let (target, count) = match locate(&image).unwrap() {
                Site::Controls(target) => {
                    if let Ok((child, render, _)) = locate_panels(&image) {
                        assert_eq!(
                            crate::utils::arguments::forwards(&image, child, 3),
                            Ok(()),
                            "{variable}"
                        );
                        assert!(render_window(&image, render).is_ok(), "{variable}");
                    }
                    (target, 8)
                }
                Site::LastChild(target, render, _) => {
                    assert!(render_window(&image, render).is_ok(), "{variable}");
                    let inline = locate_inline(&image).unwrap();
                    assert_eq!(
                        crate::utils::arguments::forwards(&image, inline.control, 4),
                        Ok(()),
                        "{variable}"
                    );
                    assert_eq!(
                        crate::utils::arguments::forwards(&image, inline.child, 2),
                        Ok(()),
                        "{variable}"
                    );
                    let (settings, tooltip) = locate_tooltips(&image, inline).unwrap();
                    assert_eq!(
                        crate::utils::arguments::forwards(&image, settings, 4),
                        Ok(()),
                        "{variable}"
                    );
                    assert_eq!(
                        crate::utils::arguments::forwards(&image, tooltip, 5),
                        Ok(()),
                        "{variable}"
                    );
                    (target, 3)
                }
            };
            assert_eq!(
                crate::utils::arguments::forwards(&image, target, count),
                Ok(()),
                "{variable}"
            );
        }
    }
}
