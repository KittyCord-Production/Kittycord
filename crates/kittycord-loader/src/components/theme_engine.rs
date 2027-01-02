//! Live full-client GPUI Theme Engine.
//!
//! Hooks `ManaTheme::current(app: &App) -> &ManaTheme` (the single universal read choke point
//! with ~2,000 call sites across every Phoenix GPUI widget) and constructs contrast-checked
//! dynamic `Palette`s using Phoenix's own native `base_palette_for_theme` + `Palette::mix`
//! OKLab mixer, plus Blurple->accent hue shifting and text/muted overrides - zero hex patterns,
//! zero hardcoded token indices, zero Nitro requirement, and instant lossless restore.

use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::ffi::c_void;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::api::{settings_model, styles};
use crate::components::gpui::{self, Gpui};
use crate::plugin_api::notifications::card;
#[cfg(target_arch = "aarch64")]
use crate::utils::arm64;
use crate::utils::flow::{self, Value};
use crate::utils::hook::Hook;
#[cfg(windows)]
use crate::utils::image::Bounded;
use crate::utils::image::{Callees, Follow, Image, Own, X86Jumps, X86Rule};
use crate::utils::ops::{self, Compared, Flags, Op, Operand, Reg};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThemeLayout {
    pub static_theme_size: usize,
    pub palette_offset: usize,
    pub palette_size: usize,
}

impl ThemeLayout {
    pub const fn default_dev() -> Self {
        Self {
            static_theme_size: 0xc20,
            palette_offset: 0x30,
            palette_size: 0xbb8,
        }
    }

    pub const fn color_count(self) -> usize {
        (self.palette_size - 4) / 4
    }
}

#[repr(C)]
pub struct Palette {
    _opaque: [u8; 0],
}

#[repr(C)]
pub struct StaticTheme {
    _opaque: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MixSpec {
    pub mode: u32,          // 1
    pub strength: f32,      // 5.0
    pub primary_rgb: u32,   // 0x00RRGGBB
    pub secondary_rgb: u32, // 0x00RRGGBB
    pub primary_pct: f32,   // OKLab mix weight vs 100.0 base
    pub secondary_pct: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ManaTheme {
    pub base_tag: u64, // 0 = &'static StaticTheme, 1 = Arc<StaticTheme> (+0x10)
    pub base_static_theme: *const StaticTheme,
    pub palette_tag: u64, // 0 = &'static Palette, 1 = Arc<StaticTheme> (+0x10 + palette_offset), 2 = Arc<Palette> (+0x10)
    pub palette_ptr: *const Palette,
    pub secondary_tag: usize, // usize::MAX (-1) = None (Clone/Drop no-op)
    pub secondary_ptr: usize,
    pub extra: [u64; 2],
    pub gradient_storage: [u8; 0x60],
    pub gradient_tag: u8, // +0xa0: 2 = None
    pub _pad_a1: [u8; 7],
    pub saturation: f32, // +0xa8
    pub flags: [u8; 12], // +0xac..+0xb8
    pub base_theme: u8,  // +0xb8: 0=Ash, 1=Light, 2=Onyx, 3=Darker
    pub _pad_b9: [u8; 7],
}

const _: () = {
    assert!(core::mem::size_of::<MixSpec>() == 0x18);
    assert!(core::mem::size_of::<ManaTheme>() == 0xc0);
};

#[derive(Debug, Clone, Copy)]
pub struct ThemeEngineTargets {
    pub mana_theme_current: usize,
    pub base_palette_for_theme: usize,
    pub palette_mix: usize,
    pub layout: ThemeLayout,
}

static CURRENT_TRAMP: AtomicUsize = AtomicUsize::new(0);
static WRAPPER_TRAMP: AtomicUsize = AtomicUsize::new(0);
static SCOPES: AtomicUsize = AtomicUsize::new(0);
static TOKEN_NAMES: OnceLock<Vec<String>> = OnceLock::new();
static ROOT_TRAMP: AtomicUsize = AtomicUsize::new(0);
static OVERLAY_TRAMP: AtomicUsize = AtomicUsize::new(0);
static OVERLAY_THEMED: AtomicBool = AtomicBool::new(false);
// The roots of the windows that drew the overlay. An EntityId is never handed out twice.
static OVERLAY_ROOTS: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());
const INDEPENDENT_ROOT: bool = cfg!(any(
    all(target_os = "macos", target_arch = "x86_64"),
    all(any(windows, target_os = "linux"), target_arch = "aarch64")
));
// The component moved from gpui_base to mana_root in 2.0.101605.
const ROOT_NAMES: [&[u8]; 2] = [b"gpui_base::root::Root", b"mana_root::root::Root"];
const OVERLAY_NAMES: [&[u8]; 1] = [b"discord_desktop_overlay::overlay::OverlayView"];
#[cfg(not(all(windows, target_arch = "x86_64")))]
static CURSOR: OnceLock<usize> = OnceLock::new();
static WINDOW_SIZE: AtomicUsize = AtomicUsize::new(0);
type Backdrop = Option<(String, [f32; 4])>;
static BACKDROP: Mutex<(u64, Backdrop)> = Mutex::new((0, None));
// The surfaces let through to the image. They stack, so they go fully clear and one shade dims it.
const BACKDROP_LAYERS: [&str; 3] = ["background-base-low", "background-base-lower", "background-base-lowest"];
static BASE_PALETTE_FOR_THEME: AtomicUsize = AtomicUsize::new(0);
static PALETTE_MIX: AtomicUsize = AtomicUsize::new(0);
static STATIC_THEME_SIZE: AtomicUsize = AtomicUsize::new(ThemeLayout::default_dev().static_theme_size);
static PALETTE_OFFSET: AtomicUsize = AtomicUsize::new(ThemeLayout::default_dev().palette_offset);
static PALETTE_SIZE: AtomicUsize = AtomicUsize::new(ThemeLayout::default_dev().palette_size);

pub fn palette_offset() -> usize {
    PALETTE_OFFSET.load(Ordering::Relaxed)
}

fn current_layout() -> ThemeLayout {
    ThemeLayout {
        static_theme_size: STATIC_THEME_SIZE.load(Ordering::Relaxed),
        palette_offset: PALETTE_OFFSET.load(Ordering::Relaxed),
        palette_size: PALETTE_SIZE.load(Ordering::Relaxed),
    }
}

fn set_layout(layout: ThemeLayout) {
    STATIC_THEME_SIZE.store(layout.static_theme_size, Ordering::Relaxed);
    PALETTE_OFFSET.store(layout.palette_offset, Ordering::Relaxed);
    PALETTE_SIZE.store(layout.palette_size, Ordering::Relaxed);
}

#[derive(Clone, Copy, PartialEq)]
struct ThemeKey {
    revision: u64,
    base: u8,
    saturation: u32,
    flags: [u8; 12],
}

struct CachedTheme {
    key: ThemeKey,
    theme: *const ManaTheme,
}

static CACHED: [AtomicPtr<CachedTheme>; 8] = [const { AtomicPtr::new(core::ptr::null_mut()) }; 8];
static NEXT_CACHED: AtomicUsize = AtomicUsize::new(0);
static REBUILD_LOCK: Mutex<()> = Mutex::new(());

static DELETED_TEXT_REV: AtomicU64 = AtomicU64::new(u64::MAX);
static DELETED_TEXT_THEME: AtomicPtr<ManaTheme> = AtomicPtr::new(core::ptr::null_mut());
static DELETED_TEXT_LOCK: Mutex<()> = Mutex::new(());

type Leaked = Mutex<Option<HashMap<u64, usize>>>;
static LEAKED_STATICS: Leaked = Mutex::new(None);
static LEAKED_THEMES: Leaked = Mutex::new(None);
static LEAKED_PALETTES: Leaked = Mutex::new(None);

thread_local! {
    static DELETED_TEXT_OVERRIDE: Cell<bool> = const { Cell::new(false) };
    static DRAWN_ROOT: Cell<u64> = const { Cell::new(0) };
    static IN_OVERLAY: Cell<bool> = const { Cell::new(false) };
}

pub fn stock_overlay() -> bool {
    IN_OVERLAY.with(Cell::get) && !OVERLAY_THEMED.load(Ordering::Relaxed)
}

pub fn window_drawn() {
    DRAWN_ROOT.set(0);
    IN_OVERLAY.set(false);
}

extern "C" fn root_begin(view: *const u64) {
    if view.is_null() {
        return;
    }
    // SAFETY: a view render gets its AnyView, which starts with the view's EntityId.
    let root = unsafe { view.read() };
    DRAWN_ROOT.set(root);
    IN_OVERLAY.set(OVERLAY_ROOTS.lock().unwrap_or_else(|e| e.into_inner()).contains(&root));
}

extern "C" fn overlay_begin() {
    let root = DRAWN_ROOT.get();
    if root != 0 {
        OVERLAY_ROOTS.lock().unwrap_or_else(|e| e.into_inner()).insert(root);
    }
    IN_OVERLAY.set(true);
}

/// Temporarily redirects `ManaTheme::current` and `MessageRowTheme::with_flags` on the calling
/// thread to a danger-red text palette (`#f04747` / `#be3535`, matching Original Equicord's
/// `deleteStyleText.css`) while `MessageRow::render` builds a deleted message row.
pub fn set_deleted_text_override(active: bool) {
    DELETED_TEXT_OVERRIDE.with(|flag| flag.set(active));
}

pub fn is_deleted_text_override() -> bool {
    DELETED_TEXT_OVERRIDE.with(Cell::get)
}

fn rgb_f32_to_u24([r, g, b]: [f32; 3]) -> u32 {
    let rb = (r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let gb = (g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let bb = (b.clamp(0.0, 1.0) * 255.0).round() as u32;
    (rb << 16) | (gb << 8) | bb
}

fn rgb_f32_to_rgba_u32([r, g, b]: [f32; 3], a: u8) -> u32 {
    (rgb_f32_to_u24([r, g, b]) << 8) | u32::from(a)
}

pub(crate) fn rgba_u32_to_hsl(rgba: u32) -> (f32, f32, f32, u8) {
    let r = ((rgba >> 24) & 0xff) as f32 / 255.0;
    let g = ((rgba >> 16) & 0xff) as f32 / 255.0;
    let b = ((rgba >> 8) & 0xff) as f32 / 255.0;
    let a = (rgba & 0xff) as u8;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    if (max - min).abs() < 1e-6 {
        return (0.0, 0.0, l, a);
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if (max - r).abs() < 1e-6 {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if (max - g).abs() < 1e-6 {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    h *= 60.0;
    if h < 0.0 {
        h += 360.0;
    }
    (h, s, l, a)
}

pub(crate) fn hsl_to_rgba_u32(h_deg: f32, s: f32, l: f32, a: u8) -> u32 {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let h = h_deg.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r1, g1, b1) = if h < 1.0 {
        (c, x, 0.0)
    } else if h < 2.0 {
        (x, c, 0.0)
    } else if h < 3.0 {
        (0.0, c, x)
    } else if h < 4.0 {
        (0.0, x, c)
    } else if h < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let m = l - c * 0.5;
    rgb_f32_to_rgba_u32([r1 + m, g1 + m, b1 + m], a)
}

const OUTSIDE_BRANCHES: Callees = Callees {
    x86: X86Rule {
        jumps: X86Jumps::Any,
        ..Callees::CODE_CALLS.x86
    },
    own: Own::Dropped(Follow::Nothing),
    ..Callees::CODE_CALLS
};

fn hookable(image: &Image, targets: &ThemeEngineTargets) -> Result<(), String> {
    if image.arm64 {
        return Ok(());
    }
    crate::utils::arguments::forwards(image, targets.mana_theme_current, 2)
        .map_err(|refusal| refusal.describe("theme_engine: the ManaTheme getter"))
}

/// Locate `ManaTheme::current`, `base_palette_for_theme`, `Palette::mix`, and `ThemeLayout` via zero-hex anchors.
pub fn locate_theme_engine(image: &Image) -> Result<ThemeEngineTargets, String> {
    // 1. `ManaTheme::current` is the unique highest-caller function referencing `"mana_gpui::theme::ManaTheme"`.
    let theme_fns: BTreeSet<usize> = image
        .find(b"mana_gpui::theme::ManaTheme")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_start(site))
        .collect();
    if theme_fns.is_empty() {
        return Err("no functions reference mana_gpui::theme::ManaTheme".to_owned());
    }
    // On x86 ManaTheme::current is a wrapper, so the hook goes on the global getter it falls back to.
    if !image.arm64 && theme_fns.len() != 1 {
        return Err(format!("ManaTheme getter not unique ({} matches)", theme_fns.len()));
    }
    let mana_theme_current = if cfg!(windows) && !image.arm64 {
        theme_fns.first().copied().ok_or("ManaTheme::current not found")?
    } else {
        let (current, call_count) = theme_fns
            .into_iter()
            .map(|f| (f, image.call_refs(f).len()))
            .max_by_key(|&(_, count)| count)
            .ok_or_else(|| "ManaTheme::current not found".to_owned())?;
        if image.arm64 && call_count < 100 {
            return Err(format!(
                "ManaTheme::current caller count unexpectedly low ({call_count})"
            ));
        }
        current
    };

    let (base_palette_for_theme, palette_mix, layout) = locate_palette_mix(image)?;
    Ok(ThemeEngineTargets {
        mana_theme_current,
        base_palette_for_theme,
        palette_mix,
        layout,
    })
}

fn getter_inlines_scopes(image: &Image, getter: usize) -> bool {
    let Some((start, end)) = image.function_bounds(getter) else {
        return false;
    };
    let code = ops::code(image, start, end);
    let has_stride = code
        .iter()
        .any(|insn| matches!(insn.op, Op::Immediate { value: 0x180, .. }));
    let has_top_pop = code.iter().any(|insn| {
        matches!(insn.op, Op::Add { imm: -0x180, .. })
            && matches!(
                insn.flags,
                Flags::Compared(Compared {
                    rhs: Operand::Imm(0x180),
                    and: false,
                    ..
                })
            )
    });
    has_stride && has_top_pop
}

fn choose_wrapper(image: &Image, wrappers: BTreeSet<usize>) -> Result<usize, String> {
    const MIN_CALLERS: u32 = 1000;
    #[cfg(windows)]
    {
        let mut qualified = wrappers
            .iter()
            .copied()
            .filter(|&wrapper| matches!(image.callers_within(wrapper, MIN_CALLERS - 1), Bounded::Over));
        if let Some(wrapper) = qualified.next()
            && qualified.next().is_none()
        {
            return Ok(wrapper);
        }
    }
    let (wrapper, callers) = wrappers
        .into_iter()
        .map(|wrapper| (wrapper, image.callers(wrapper).len()))
        .max_by_key(|&(_, count)| count)
        .ok_or("the ManaTheme getter has no callers")?;
    if callers < MIN_CALLERS as usize {
        return Err(format!("ManaTheme wrapper at {wrapper:#x} has only {callers} callers"));
    }
    Ok(wrapper)
}

// The wrapper is the getter caller with the most callers, and its first call is `try_global::<Scopes>`.
fn locate_wrapper(image: &Image, getter: usize) -> Result<Option<(usize, usize)>, String> {
    if getter_inlines_scopes(image, getter) {
        return Ok(None);
    }
    let wrappers = image
        .callers(getter)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .filter(|&wrapper| image.function_bounds(wrapper).is_some_and(|(s, e)| e - s > 4))
        .collect();
    let wrapper = choose_wrapper(image, wrappers)?;
    let (start, end) = image
        .function_bounds(wrapper)
        .ok_or_else(|| format!("no bounds for the ManaTheme wrapper at {wrapper:#x}"))?;
    let scopes = image
        .branches(start, end, OUTSIDE_BRANCHES)
        .first()
        .map(|&(_, scopes)| scopes)
        .filter(|&scopes| scopes != getter)
        .ok_or_else(|| format!("the ManaTheme wrapper at {wrapper:#x} does not read the theme scopes first"))?;
    Ok(Some((wrapper, scopes)))
}

fn extract_palette_offset(image: &Image, (bs, be): (usize, usize)) -> Option<usize> {
    flow::walk(image, bs, be, |insn, state| match insn.op {
        Op::Add { dst: Reg(0), src, imm }
            if (0x10..=0x200).contains(&imm) && imm % 8 == 0 && !matches!(state.value(src), Value::Stack(_)) =>
        {
            ControlFlow::Break(imm as usize)
        }
        _ => ControlFlow::Continue(()),
    })
}

fn extract_static_theme_size(image: &Image, (bs, be): (usize, usize)) -> Option<usize> {
    let find_in = |(s, e): (usize, usize)| {
        flow::walk(image, s, e, |insn, state| {
            let Op::Multiply { src, by, .. } = insn.op else {
                return ControlFlow::Continue(());
            };
            [state.operand(src), state.operand(by)]
                .into_iter()
                .find_map(|value| match value {
                    Value::Constant(size) if (0x800..=0x2000).contains(&size) && size.is_multiple_of(8) => {
                        Some(size as usize)
                    }
                    _ => None,
                })
                .map_or(ControlFlow::Continue(()), ControlFlow::Break)
        })
    };
    if let Some(size) = find_in((bs, be)) {
        return Some(size);
    }
    for (_, callee) in image.branches(bs, be, OUTSIDE_BRANCHES) {
        let Some((cs, ce)) = image
            .function_bounds(callee)
            .filter(|&(s, e)| s == callee && e - s <= 0x100)
        else {
            continue;
        };
        if let Some(size) = find_in((cs, ce)) {
            return Some(size);
        }
    }
    None
}

fn extract_palette_size(
    image: &Image,
    (ms, me): (usize, usize),
    static_theme_size: usize,
    palette_offset: usize,
) -> Option<usize> {
    let fits =
        |sz: usize| (0x800..=0x2000).contains(&sz) && sz.is_multiple_of(4) && palette_offset + sz <= static_theme_size;
    let mut palette_size = None;
    flow::walk_with_output::<()>(image, ms, me, |insn, state| {
        if let Op::Store {
            pair: None,
            mem,
            size: 4,
            ..
        } = insn.op
            && mem.base.is_some_and(|base| state.value(base) == Value::Output)
            && mem.offset > 0
            && fits(mem.offset as usize + 4)
        {
            palette_size = palette_size.max(Some(mem.offset as usize + 4));
        }
        ControlFlow::Continue(())
    });
    palette_size
}

pub fn locate_palette_mix(image: &Image) -> Result<(usize, usize, ThemeLayout), String> {
    // 2. `theme_mix_cached_gradient` - smaller function referencing `mana-gpui/src/theme_mix.rs`.
    let mut mix_fns: Vec<(usize, usize)> = image.functions_in_file(b"mana-gpui/src/theme_mix.rs");
    mix_fns.sort_by_key(|&(s, e)| e - s);
    let &(cached_start, cached_end) = mix_fns
        .first()
        .ok_or_else(|| "theme_mix.rs function not found".to_owned())?;

    // 3. Inside `theme_mix_cached_gradient`, find `palette_cache_get_2`: the callee containing the
    //    adjacent call pair `base_palette_for_theme; ...; Palette::mix` (<= 0x30 bytes apart),
    //    where `base_palette_for_theme` is <= 0x100 bytes and `Palette::mix` is >= 0x2000 bytes.
    for (_, callee) in image.branches(cached_start, cached_end, OUTSIDE_BRANCHES) {
        let Some((cs, ce)) = image.function_bounds(callee) else {
            continue;
        };
        let sub_calls = image.branches(cs, ce, OUTSIDE_BRANCHES);
        for pair in sub_calls.windows(2) {
            let (call0_site, base_fn) = pair[0];
            let (call1_site, mix_candidate) = pair[1];
            if call1_site.saturating_sub(call0_site) > 0x30 {
                continue;
            }
            let Some((ms, me)) = image
                .function_bounds(mix_candidate)
                .filter(|&(s, _)| s == mix_candidate)
            else {
                continue;
            };
            if me - ms < 0x2000 {
                continue;
            }
            let Some((bs, be)) = image.function_bounds(base_fn).filter(|&(s, _)| s == base_fn) else {
                continue;
            };
            if be - bs > 0x100 {
                continue;
            }
            let Some(palette_offset) = extract_palette_offset(image, (bs, be)) else {
                continue;
            };
            let Some(static_theme_size) = extract_static_theme_size(image, (bs, be)) else {
                continue;
            };
            let Some(palette_size) = extract_palette_size(image, (ms, me), static_theme_size, palette_offset) else {
                continue;
            };
            let layout = ThemeLayout {
                static_theme_size,
                palette_offset,
                palette_size,
            };
            return Ok((base_fn, mix_candidate, layout));
        }
    }

    Err("could not resolve base_palette_for_theme and Palette::mix from theme_mix.rs".to_owned())
}

// Phoenix keeps its design token names in a sorted table with one name per palette slot.
pub fn locate_token_names(image: &Image, count: usize) -> Result<Vec<String>, String> {
    const KNOWN: &str = "background-base-lowest";
    let token = |slot: usize| {
        let at = image.read_uint(slot, 8)?;
        let len = image.read_uint(slot + 8, 8).filter(|len| (1..=64).contains(len))?;
        std::str::from_utf8(image.read(at, len)?)
            .ok()
            .filter(|name| name.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-')))
    };
    for slot in image
        .find(KNOWN.as_bytes())
        .into_iter()
        .flat_map(|at| image.pointer_refs(at))
    {
        if token(slot) != Some(KNOWN) {
            continue;
        }
        let (mut first, mut last) = (slot, slot);
        while token(first - 16).is_some_and(|previous| Some(previous) < token(first)) {
            first -= 16;
        }
        while token(last + 16) > token(last) {
            last += 16;
        }
        if (last - first) / 16 + 1 == count {
            return Ok((first..=last)
                .step_by(16)
                .filter_map(token)
                .map(str::to_owned)
                .collect());
        }
    }
    Err(format!("no table of {count} design token names"))
}

fn read_u32_at(bytes: &[u8], byte_offset: usize) -> u32 {
    u32::from_ne_bytes([
        bytes[byte_offset],
        bytes[byte_offset + 1],
        bytes[byte_offset + 2],
        bytes[byte_offset + 3],
    ])
}

fn write_u32_at(bytes: &mut [u8], byte_offset: usize, value: u32) {
    bytes[byte_offset..byte_offset + 4].copy_from_slice(&value.to_ne_bytes());
}

fn alloc_words(byte_len: usize) -> Vec<u64> {
    vec![0u64; byte_len.div_ceil(8)]
}

fn words_bytes_mut(words: &mut [u64], byte_len: usize) -> &mut [u8] {
    // SAFETY: `words.len() * 8 >= byte_len` and `u8` has no alignment restriction.
    unsafe { core::slice::from_raw_parts_mut(words.as_mut_ptr().cast::<u8>(), byte_len) }
}

fn words_bytes(words: &[u64], byte_len: usize) -> &[u8] {
    // SAFETY: `words.len() * 8 >= byte_len` and `u8` has no alignment restriction.
    unsafe { core::slice::from_raw_parts(words.as_ptr().cast::<u8>(), byte_len) }
}

fn copy_from_raw(src: *const u8, byte_len: usize) -> Vec<u64> {
    let mut words = alloc_words(byte_len);
    // SAFETY: caller ensures `src` is valid for `byte_len` readable bytes.
    unsafe { words_bytes_mut(&mut words, byte_len).copy_from_slice(core::slice::from_raw_parts(src, byte_len)) };
    words
}

fn lerp_rgba_rgb(orig: u32, target_rgb: [f32; 3], t: f32) -> u32 {
    let r = ((orig >> 24) & 0xff) as f32 / 255.0;
    let g = ((orig >> 16) & 0xff) as f32 / 255.0;
    let b = ((orig >> 8) & 0xff) as f32 / 255.0;
    let a = (orig & 0xff) as u8;
    let mix = |a: f32, b: f32| a + (b - a) * t;
    rgb_f32_to_rgba_u32([mix(r, target_rgb[0]), mix(g, target_rgb[1]), mix(b, target_rgb[2])], a)
}

fn rebuild_static(
    orig_base: u8,
    layout: ThemeLayout,
    token_names: &[String],
    base_palette_fn: impl Fn(u8) -> *const u8,
) -> Option<(Vec<u64>, u8)> {
    let orig_is_light = orig_base == 1;
    let pal = styles::active_palette_for_mode(orig_is_light);
    let tokens: Vec<(usize, u32)> = pal
        .tokens
        .iter()
        .filter_map(|(name, rgba)| Some((token_names.binary_search(name).ok()?, *rgba)))
        .collect();
    let has_colors = pal.bg_primary_rgb.is_some()
        || pal.bg_secondary_rgb.is_some()
        || pal.bg_tertiary_rgb.is_some()
        || pal.surface_rgb.is_some()
        || pal.border_rgb.is_some()
        || pal.header_rgb.is_some()
        || pal.accent_rgb.is_some()
        || pal.text_rgb.is_some()
        || pal.muted_rgb.is_some();
    let backdrop = pal.background_image.is_some() && ROOT_TRAMP.load(Ordering::Relaxed) != 0;
    if !has_colors && tokens.is_empty() && !backdrop {
        return None;
    }

    let mix_fn_addr = PALETTE_MIX.load(Ordering::Relaxed);
    if mix_fn_addr == 0 {
        return None;
    }

    let primary_rgb = pal
        .bg_primary_rgb
        .or(pal.bg_secondary_rgb)
        .or(pal.bg_tertiary_rgb)
        .unwrap_or(if orig_is_light {
            [0.95, 0.95, 0.96]
        } else {
            [0.07, 0.07, 0.10]
        });
    let secondary_rgb = pal
        .bg_secondary_rgb
        .or(pal.bg_tertiary_rgb)
        .or(pal.bg_primary_rgb)
        .unwrap_or(primary_rgb);
    let luma = 0.2126 * primary_rgb[0] + 0.7152 * primary_rgb[1] + 0.0722 * primary_rgb[2];
    let has_background =
        pal.bg_primary_rgb.is_some() || pal.bg_secondary_rgb.is_some() || pal.bg_tertiary_rgb.is_some();
    let base_theme: u8 = if !has_background {
        orig_base
    } else if luma > 0.52 {
        1 // Light
    } else if luma < 0.14 {
        2 // Onyx / rich dark base so dark themes (e.g. ClientTheme dark red) stay deep, not washed out
    } else {
        3 // Darker (default dark)
    };
    let is_light_base = base_theme == 1;

    let base_palette_ptr = base_palette_fn(base_theme);
    if base_palette_ptr.is_null() {
        return None;
    }
    // `base_palette_for_theme` returns `&static_themes[base].palette`; step back by `palette_offset`
    // to read the full `StaticTheme`.
    let base_static_ptr = base_palette_ptr.wrapping_sub(layout.palette_offset);
    let mut custom_static = copy_from_raw(base_static_ptr, layout.static_theme_size);
    // SAFETY: `base_palette_ptr` points to a live static `Palette` of `layout.palette_size` bytes.
    let base_palette_bytes = unsafe { core::slice::from_raw_parts(base_palette_ptr, layout.palette_size) };
    let color_count = layout.color_count();

    // 1. Run Phoenix's native OKLab `Palette::mix(&base_palette, &mix_spec)` when background colors are provided.
    if has_background {
        let (primary_pct, secondary_pct) = if luma < 0.20 { (175.0, 195.0) } else { (120.0, 140.0) };
        let spec = MixSpec {
            mode: 1,
            strength: 5.0,
            primary_rgb: rgb_f32_to_u24(primary_rgb),
            secondary_rgb: rgb_f32_to_u24(secondary_rgb),
            primary_pct,
            secondary_pct,
        };
        let mut mixed = copy_from_raw(base_palette_ptr, layout.palette_size);
        #[cfg(target_arch = "aarch64")]
        // SAFETY: `Palette::mix` takes `(x0=&base, x1=&spec, x8=sret)` and initializes `mixed`.
        unsafe {
            arm64::call_sret(
                mix_fn_addr,
                mixed.as_mut_ptr().cast(),
                [
                    base_palette_ptr as usize,
                    (&spec as *const MixSpec) as usize,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ],
            );
        }
        #[cfg(not(target_arch = "aarch64"))]
        // SAFETY: `Palette::mix` takes the sret pointer first, then `&base` and `&spec`, and initializes `mixed`.
        unsafe {
            let mix: extern "C-unwind" fn(*mut u8, *const u8, *const MixSpec) -> *mut u8 =
                core::mem::transmute(mix_fn_addr);
            mix(mixed.as_mut_ptr().cast::<u8>(), base_palette_ptr, &spec);
        }
        // `Palette::mix` pulls text, icons and status colours toward the background too.
        let mixed_bytes = words_bytes_mut(&mut mixed, layout.palette_size);
        for i in 0..color_count {
            let off = i * 4;
            let base = read_u32_at(base_palette_bytes, off);
            let [r, g, b, a] = base.to_be_bytes();
            let light = rgba_u32_to_hsl(base).2;
            if a >= 200
                && (r.max(g).max(b) - r.min(g).min(b) >= 64
                    || if is_light_base { light <= 0.55 } else { light >= 0.45 })
            {
                write_u32_at(mixed_bytes, off, base);
            }
        }
        let custom_palette = &mut words_bytes_mut(&mut custom_static, layout.static_theme_size)
            [layout.palette_offset..layout.palette_offset + layout.palette_size];
        custom_palette.copy_from_slice(words_bytes(&mixed, layout.palette_size));
    }

    // 2. Shift Blurple brand tokens to theme's `--brand-500` / accent and remap text, heading,
    //    muted, border, and elevated surface tokens by matching against the unmodified base palette
    //    (zero hardcoded token indices!).
    let custom_palette = &mut words_bytes_mut(&mut custom_static, layout.static_theme_size)
        [layout.palette_offset..layout.palette_offset + layout.palette_size];
    let accent_hsl = pal.accent_rgb.map(|rgb| rgba_u32_to_hsl(rgb_f32_to_rgba_u32(rgb, 255)));
    let text_rgb = pal.text_rgb;
    let header_rgb = pal.header_rgb.or(pal.text_rgb);
    for i in 0..color_count {
        let off = i * 4;
        let orig_c = read_u32_at(base_palette_bytes, off);
        let orig_a = (orig_c & 0xff) as u8;
        if orig_a == 0 {
            continue;
        }
        let (bh, bsat, blig, _) = rgba_u32_to_hsl(orig_c);
        // Brand / accent Blurple tokens.
        if let Some((ah, asat, _, _)) = accent_hsl
            && (220.0..=252.0).contains(&bh)
            && bsat > 0.40
        {
            write_u32_at(
                custom_palette,
                off,
                hsl_to_rgba_u32(ah, (bsat * 0.3 + asat * 0.7).clamp(0.0, 1.0), blig, orig_a),
            );
            continue;
        }
        // Semi-transparent neutral border / hairline divider tokens.
        if let Some(border_rgb) = pal.border_rgb
            && (8..=90).contains(&orig_a)
            && bsat < 0.15
        {
            write_u32_at(custom_palette, off, rgb_f32_to_rgba_u32(border_rgb, orig_a));
            continue;
        }
        // Opaque / high-alpha neutral text, heading, muted, and elevated card surface tokens.
        if orig_a >= 200 && bsat < 0.14 {
            if !is_light_base {
                // Dark base: bright neutral tokens are heading/body text; mid-lightness are muted text;
                // subtle elevated dark grays are floating/card surfaces.
                if let Some(hdr) = header_rgb
                    && blig >= 0.96
                    && pal.header_rgb.is_some()
                {
                    write_u32_at(custom_palette, off, lerp_rgba_rgb(orig_c, hdr, 0.75));
                    continue;
                }
                if let Some(txt) = text_rgb
                    && ((0.82..0.995).contains(&blig)
                        || matches!(orig_c & 0xffff_ff00, 0xf3f3_f400 | 0xf2f3_f500 | 0xdbde_e100))
                {
                    write_u32_at(custom_palette, off, rgb_f32_to_rgba_u32(txt, orig_a));
                    continue;
                }
                if let Some(mut_c) = pal.muted_rgb
                    && ((0.48..0.82).contains(&blig)
                        || matches!(orig_c & 0xffff_ff00, 0xabac_b200 | 0x949b_a400 | 0x9d9e_a500))
                {
                    write_u32_at(custom_palette, off, rgb_f32_to_rgba_u32(mut_c, orig_a));
                    continue;
                }
                if let Some(surf_rgb) = pal.surface_rgb
                    && orig_a == 255
                    && (0.14..0.28).contains(&blig)
                {
                    let cur = read_u32_at(custom_palette, off);
                    write_u32_at(custom_palette, off, lerp_rgba_rgb(cur, surf_rgb, 0.65));
                }
            } else {
                // Light base: dark neutral tokens are heading/body text; mid-dark are muted text;
                // high-lightness off-whites are floating/card surfaces.
                if let Some(hdr) = header_rgb
                    && blig <= 0.12
                {
                    write_u32_at(custom_palette, off, rgb_f32_to_rgba_u32(hdr, orig_a));
                    continue;
                }
                if let Some(txt) = text_rgb
                    && (blig <= 0.28 || matches!(orig_c & 0xffff_ff00, 0x2e30_3500 | 0x3133_3800 | 0x0606_0700))
                {
                    write_u32_at(custom_palette, off, rgb_f32_to_rgba_u32(txt, orig_a));
                    continue;
                }
                if let Some(mut_c) = pal.muted_rgb
                    && (0.28..0.58).contains(&blig)
                {
                    write_u32_at(custom_palette, off, rgb_f32_to_rgba_u32(mut_c, orig_a));
                    continue;
                }
                if let Some(surf_rgb) = pal.surface_rgb
                    && orig_a == 255
                    && (0.90..0.985).contains(&blig)
                {
                    let cur = read_u32_at(custom_palette, off);
                    write_u32_at(custom_palette, off, lerp_rgba_rgb(cur, surf_rgb, 0.65));
                }
            }
        }
    }

    // The table order is assumed to be the palette order, white and black show whether it still is.
    let holds = |name: &str, rgba: u32| {
        token_names
            .binary_search_by(|token| token.as_str().cmp(name))
            .is_ok_and(|i| read_u32_at(base_palette_bytes, i * 4) == rgba)
    };
    if holds("white", 0xffff_ffff) && holds("black", 0x0000_00ff) {
        for (i, rgba) in tokens {
            // Without a background image there is nothing behind an opaque surface to show through.
            let solid = !backdrop && read_u32_at(base_palette_bytes, i * 4) & 0xff == 0xff;
            write_u32_at(custom_palette, i * 4, if solid { rgba | 0xff } else { rgba });
        }
        for name in BACKDROP_LAYERS.into_iter().filter(|_| backdrop) {
            let Ok(i) = token_names.binary_search_by(|token| token.as_str().cmp(name)) else {
                continue;
            };
            let colour = read_u32_at(custom_palette, i * 4);
            if colour & 0xff == 0xff {
                write_u32_at(custom_palette, i * 4, colour & 0xffff_ff00);
            }
        }
    }

    Some((custom_static, base_theme))
}

unsafe fn bytes_of<T: Copy>(value: &T) -> &[u8] {
    // SAFETY: the caller passes a theme struct without padding, so every byte is initialized.
    unsafe { core::slice::from_raw_parts((value as *const T).cast::<u8>(), core::mem::size_of::<T>()) }
}

// Phoenix may keep a tag 0 `&'static` from any theme we return, so nothing here is ever freed.
unsafe fn leak_once<T: Copy>(leaked: &Leaked, value: T) -> &'static T {
    // SAFETY: the caller passes a theme struct without padding.
    let bytes = unsafe { bytes_of(&value) };
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    let key = hasher.finish();
    let mut guard = leaked.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    if let Some(&at) = map.get(&key) {
        // SAFETY: the caller keeps one `T` per map, and its entries are leaked and never freed.
        let existing = unsafe { &*(at as *const T) };
        // SAFETY: as above.
        if unsafe { bytes_of(existing) } == bytes {
            return existing;
        }
    }
    let fresh: &'static T = Box::leak(Box::new(value));
    map.insert(key, fresh as *const T as usize);
    fresh
}

fn leak_words_once(leaked: &Leaked, words: Vec<u64>, byte_len: usize) -> *const u8 {
    let bytes = words_bytes(&words, byte_len);
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    let key = hasher.finish();
    let mut guard = leaked.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    if let Some(&at) = map.get(&key) {
        // SAFETY: the caller keeps one fixed byte size per map, and entries are leaked and never freed.
        let existing = unsafe { core::slice::from_raw_parts(at as *const u8, byte_len) };
        if existing == bytes {
            return at as *const u8;
        }
    }
    let fresh: &'static [u64] = Box::leak(words.into_boxed_slice());
    let ptr = fresh.as_ptr().cast::<u8>();
    map.insert(key, ptr as usize);
    ptr
}

fn rebuild_theme(orig: *const ManaTheme, orig_is_light: bool) -> *mut ManaTheme {
    let base_fn_addr = BASE_PALETTE_FOR_THEME.load(Ordering::Relaxed);
    if base_fn_addr == 0 {
        return core::ptr::null_mut();
    }
    let layout = current_layout();
    // SAFETY: `base_palette_for_theme` returns a `&'static Palette` inside `StaticTheme` for `0..=3`.
    let base_palette_fn: unsafe extern "C" fn(u8) -> *const u8 = unsafe { core::mem::transmute(base_fn_addr) };
    // SAFETY: `orig` is null or the live `&ManaTheme` returned by the trampoline.
    let orig_base = unsafe { orig.as_ref() }.map_or(u8::from(orig_is_light), |o| o.base_theme);
    let token_names = TOKEN_NAMES.get().map_or(&[][..], Vec::as_slice);
    // SAFETY: caller ensures `base_palette_for_theme` accepts `u8` base enum `0..=3`.
    let Some((custom_static, base_theme)) =
        rebuild_static(orig_base, layout, token_names, |base| unsafe { base_palette_fn(base) })
    else {
        return core::ptr::null_mut();
    };
    let leaked_static_ptr = leak_words_once(&LEAKED_STATICS, custom_static, layout.static_theme_size);
    let (saturation, flags) = if !orig.is_null() {
        // SAFETY: `orig` is the live `&ManaTheme` returned by the trampoline.
        let o = unsafe { &*orig };
        (o.saturation, o.flags)
    } else {
        (1.0, [0u8; 12])
    };
    let custom_mana = ManaTheme {
        base_tag: 0,
        base_static_theme: leaked_static_ptr.cast::<StaticTheme>(),
        palette_tag: 0,
        // SAFETY: `leaked_static_ptr` owns `layout.static_theme_size` bytes with `palette` at `layout.palette_offset`.
        palette_ptr: unsafe { leaked_static_ptr.add(layout.palette_offset) }.cast::<Palette>(),
        secondary_tag: usize::MAX,
        secondary_ptr: 0,
        extra: [0, 0],
        gradient_storage: [0u8; 0x60],
        gradient_tag: 2, // None
        _pad_a1: [0u8; 7],
        saturation,
        flags,
        base_theme,
        _pad_b9: [0u8; 7],
    };
    // SAFETY: `ManaTheme` has no padding and `LEAKED_THEMES` holds only `ManaTheme`s.
    unsafe { leak_once(&LEAKED_THEMES, custom_mana) as *const ManaTheme }.cast_mut()
}

fn build_deleted_text_palette(src_palette: &[u8], layout: ThemeLayout, is_light: bool) -> Vec<u64> {
    let mut out = alloc_words(layout.palette_size);
    let out_bytes = words_bytes_mut(&mut out, layout.palette_size);
    out_bytes.copy_from_slice(src_palette);

    // Exact colors from Original Equicord's `deleteStyleText.css`:
    // --text-default / --text-muted / --interactive-icon-default: #f04747
    // --text-strong / --embed-title / --text-link: #be3535
    let danger_text: [f32; 3] = [0xf0 as f32 / 255.0, 0x47 as f32 / 255.0, 0x47 as f32 / 255.0];
    let danger_muted: [f32; 3] = [0xd8 as f32 / 255.0, 0x43 as f32 / 255.0, 0x43 as f32 / 255.0];
    let danger_link: [f32; 3] = [0xbe as f32 / 255.0, 0x35 as f32 / 255.0, 0x35 as f32 / 255.0];

    for i in 0..layout.color_count() {
        let off = i * 4;
        let orig_c = read_u32_at(src_palette, off);
        let orig_a = (orig_c & 0xff) as u8;
        if orig_a < 160 {
            continue;
        }
        let (bh, bsat, blig, _) = rgba_u32_to_hsl(orig_c);
        // Link blue tokens -> #be3535 (`--text-link`)
        if (195.0..=225.0).contains(&bh) && bsat > 0.45 && blig > 0.35 && blig < 0.78 {
            write_u32_at(out_bytes, off, rgb_f32_to_rgba_u32(danger_link, orig_a));
            continue;
        }
        if bsat >= 0.16 {
            continue;
        }
        if !is_light {
            // Dark/Ash/Onyx base: bright & mid-lightness neutrals are message text, usernames,
            // timestamps, and icons; low-lightness (< 0.38) are backgrounds/surfaces - leave untouched.
            if blig >= 0.72 {
                write_u32_at(out_bytes, off, rgb_f32_to_rgba_u32(danger_text, orig_a));
            } else if blig >= 0.42 {
                write_u32_at(out_bytes, off, rgb_f32_to_rgba_u32(danger_muted, orig_a));
            }
        } else {
            // Light base: dark & mid-dark neutrals are text/icons; high-lightness (> 0.75) are backgrounds.
            if blig <= 0.35 {
                write_u32_at(out_bytes, off, rgb_f32_to_rgba_u32(danger_text, orig_a));
            } else if blig <= 0.60 {
                write_u32_at(out_bytes, off, rgb_f32_to_rgba_u32(danger_muted, orig_a));
            }
        }
    }
    out
}

/// Returns a cached leaked `&'static Palette` with neutral text/muted/link tokens remapped
/// to Original Equicord's `#f04747` / `#be3535` danger red for deleted messages.
pub fn deleted_text_palette(src: *const Palette, is_light: bool) -> *const Palette {
    static CACHE: Mutex<Option<HashMap<u64, usize>>> = Mutex::new(None);
    if src.is_null() {
        return core::ptr::null();
    }
    let layout = current_layout();
    // SAFETY: `src` points to a live `Palette` of `layout.palette_size` bytes.
    let src_bytes = unsafe { core::slice::from_raw_parts(src.cast::<u8>(), layout.palette_size) };
    let mut hasher = DefaultHasher::new();
    src_bytes.hash(&mut hasher);
    is_light.hash(&mut hasher);
    let key = hasher.finish();
    {
        let guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&cached) = guard.as_ref().and_then(|m| m.get(&key)) {
            return cached as *const Palette;
        }
    }
    let built = build_deleted_text_palette(src_bytes, layout, is_light);
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    if let Some(&cached) = map.get(&key) {
        return cached as *const Palette;
    }
    let leaked_ptr = leak_words_once(&LEAKED_PALETTES, built, layout.palette_size);
    map.insert(key, leaked_ptr as usize);
    leaked_ptr.cast::<Palette>()
}

fn build_deleted_text_theme(active: *const ManaTheme) -> *mut ManaTheme {
    if active.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: `active` is a live `&ManaTheme` from Phoenix or our cached theme.
    let src = unsafe { &*active };
    if src.base_static_theme.is_null() || src.palette_ptr.is_null() {
        return core::ptr::null_mut();
    }
    let layout = current_layout();
    let is_light = src.base_theme == 1;
    let actual_base_ptr = match src.base_tag {
        0 => src.base_static_theme.cast::<u8>(),
        // SAFETY: when `base_tag == 1`, `base_static_theme` points to an `ArcInner<StaticTheme>` whose value starts at `+0x10`.
        1 => unsafe { src.base_static_theme.cast::<u8>().add(0x10) },
        _ => return core::ptr::null_mut(),
    };
    let actual_palette_ptr = match src.palette_tag {
        0 => src.palette_ptr.cast::<u8>(),
        // SAFETY: when `palette_tag == 1`, `palette_ptr` points to an `ArcInner<StaticTheme>` whose palette starts at `+0x10 + palette_offset`.
        1 => unsafe { src.palette_ptr.cast::<u8>().add(0x10 + layout.palette_offset) },
        // SAFETY: when `palette_tag == 2`, `palette_ptr` points to an `ArcInner<Palette>` whose value starts at `+0x10`.
        2 => unsafe { src.palette_ptr.cast::<u8>().add(0x10) },
        _ => return core::ptr::null_mut(),
    };
    let mut custom_static = copy_from_raw(actual_base_ptr, layout.static_theme_size);
    // SAFETY: `actual_palette_ptr` points to a live `Palette` of `layout.palette_size` bytes.
    let src_palette = unsafe { core::slice::from_raw_parts(actual_palette_ptr, layout.palette_size) };
    let red_palette = build_deleted_text_palette(src_palette, layout, is_light);
    words_bytes_mut(&mut custom_static, layout.static_theme_size)
        [layout.palette_offset..layout.palette_offset + layout.palette_size]
        .copy_from_slice(words_bytes(&red_palette, layout.palette_size));

    let leaked_static_ptr = leak_words_once(&LEAKED_STATICS, custom_static, layout.static_theme_size);
    let mut custom_mana = *src;
    custom_mana.base_tag = 0;
    custom_mana.base_static_theme = leaked_static_ptr.cast::<StaticTheme>();
    custom_mana.palette_tag = 0;
    // SAFETY: `leaked_static_ptr` owns `layout.static_theme_size` bytes with `palette` at `layout.palette_offset`.
    custom_mana.palette_ptr = unsafe { leaked_static_ptr.add(layout.palette_offset) }.cast::<Palette>();
    custom_mana.secondary_tag = usize::MAX;
    custom_mana.secondary_ptr = 0;
    custom_mana.gradient_tag = 2;
    // SAFETY: `ManaTheme` has no padding and `LEAKED_THEMES` holds only `ManaTheme`s.
    unsafe { leak_once(&LEAKED_THEMES, custom_mana) as *const ManaTheme }.cast_mut()
}

fn deleted_text_theme(active: *const ManaTheme, rev_key: u64) -> *const ManaTheme {
    if DELETED_TEXT_REV.load(Ordering::Acquire) == rev_key {
        let ptr = DELETED_TEXT_THEME.load(Ordering::Acquire);
        if !ptr.is_null() {
            return ptr;
        }
    }
    let _guard = DELETED_TEXT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if DELETED_TEXT_REV.load(Ordering::Acquire) == rev_key {
        let ptr = DELETED_TEXT_THEME.load(Ordering::Acquire);
        if !ptr.is_null() {
            return ptr;
        }
    }
    let next = build_deleted_text_theme(active);
    if !next.is_null() {
        DELETED_TEXT_THEME.store(next, Ordering::Release);
        DELETED_TEXT_REV.store(rev_key, Ordering::Release);
        next
    } else {
        active
    }
}

extern "C-unwind" fn mana_theme_current_detour(app: *const c_void, location: *const c_void) -> *const ManaTheme {
    let orig_fn: extern "C-unwind" fn(*const c_void, *const c_void) -> *const ManaTheme =
        unsafe { core::mem::transmute(CURRENT_TRAMP.load(Ordering::Acquire)) };
    themed(orig_fn(app, location))
}

extern "C-unwind" fn mana_theme_wrapper_detour(app: *const c_void) -> *const ManaTheme {
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(*const c_void) -> *const ManaTheme =
        unsafe { core::mem::transmute(WRAPPER_TRAMP.load(Ordering::Acquire)) };
    let theme = original(app);
    // SAFETY: `try_global::<Scopes>` takes the app and returns the `Vec` of pushed themes or null.
    let scopes: extern "C-unwind" fn(*const c_void) -> *const [usize; 3] =
        unsafe { core::mem::transmute(SCOPES.load(Ordering::Relaxed)) };
    // SAFETY: the scopes `Vec` is an app global and outlives this call, and cache entries are never freed.
    // The wrapper returns the top scope whenever one is pushed. Those are deliberately different themes.
    if unsafe { scopes(app).as_ref() }.is_some_and(|scopes| scopes[2] != 0)
        || CACHED
            .iter()
            .any(|slot| unsafe { slot.load(Ordering::Acquire).as_ref() }.is_some_and(|c| c.theme == theme))
        || theme == DELETED_TEXT_THEME.load(Ordering::Acquire).cast_const()
    {
        return theme;
    }
    themed(theme)
}

pub(super) fn light_theme(app: *const c_void) -> bool {
    if app.is_null() || WRAPPER_TRAMP.load(Ordering::Acquire) == 0 {
        return crate::api::styles::host_light_mode();
    }
    // SAFETY: the checked wrapper returns the live theme for the app of the current native render.
    unsafe { mana_theme_wrapper_detour(app).as_ref() }.is_some_and(|theme| theme.base_theme == 1)
}

/// # Safety
/// The app must be borrowed from the current native render callback.
pub(super) unsafe fn active_token(app: *const c_void, token: &str) -> Option<[f32; 4]> {
    if app.is_null() || WRAPPER_TRAMP.load(Ordering::Acquire) == 0 {
        return None;
    }
    let index = TOKEN_NAMES
        .get()?
        .binary_search_by(|name| name.as_str().cmp(token))
        .ok()?;
    // SAFETY: the checked wrapper returns the live theme for the borrowed app.
    let theme = unsafe { mana_theme_wrapper_detour(app).as_ref() }?;
    if theme.palette_tag > 2 || theme.palette_ptr.is_null() || index >= current_layout().color_count() {
        return None;
    }
    // SAFETY: the named token is within the palette borrowed from the live theme.
    let offset = match theme.palette_tag {
        1 => 0x10 + current_layout().palette_offset,
        2 => 0x10,
        _ => 0,
    };
    let rgba = unsafe {
        theme
            .palette_ptr
            .cast::<u8>()
            .add(offset + index * 4)
            .cast::<u32>()
            .read_unaligned()
    };
    let (h, s, l, a) = rgba_u32_to_hsl(rgba);
    Some([h / 360.0, s, l, f32::from(a) / 255.0])
}

fn themed(orig: *const ManaTheme) -> *const ManaTheme {
    if stock_overlay() {
        return orig;
    }
    // SAFETY: `orig` is null or the live `&ManaTheme` Phoenix returned.
    let (base, saturation, flags) = unsafe { orig.as_ref() }.map_or((0, 1.0f32.to_bits(), [0; 12]), |o| {
        (o.base_theme, o.saturation.to_bits(), o.flags)
    });
    let key = ThemeKey {
        revision: styles::theme_revision(),
        base,
        saturation,
        flags,
    };
    let orig_is_light = base == 1;
    styles::set_host_light_mode(orig_is_light);

    // SAFETY: cache entries are leaked and never freed.
    let cached = || {
        CACHED
            .iter()
            .find_map(|slot| unsafe { slot.load(Ordering::Acquire).as_ref() }.filter(|c| c.key == key))
    };
    let active = match cached() {
        Some(c) => c.theme,
        None => {
            let _guard = REBUILD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            cached().map_or_else(
                || {
                    let theme = rebuild_theme(orig, orig_is_light).cast_const();
                    let entry = Box::leak(Box::new(CachedTheme { key, theme }));
                    CACHED[NEXT_CACHED.fetch_add(1, Ordering::Relaxed) % CACHED.len()].store(entry, Ordering::Release);
                    theme
                },
                |c| c.theme,
            )
        }
    };
    let active = if active.is_null() { orig } else { active };

    if DELETED_TEXT_OVERRIDE.with(Cell::get) {
        let base_theme_byte = if !active.is_null() {
            u64::from(unsafe { (*active).base_theme })
        } else {
            0
        };
        let key = (key.revision << 4) | (u64::from(orig_is_light) << 3) | (base_theme_byte & 0x7);
        return deleted_text_theme(active, key);
    }
    active
}

fn on_setting_change(key: &str) {
    if key == styles::OVERLAY_KEY {
        OVERLAY_THEMED.store(settings_model::get(key), Ordering::Relaxed);
    }
    if key == styles::ENABLED_THEMES_KEY || key == styles::ENABLED_THEME_LINKS_KEY || key == styles::THEME_LINKS_KEY {
        styles::sync_online_themes_async();
    }
}

fn add_backdrop(element: *mut [u64; 4], window: *const u8, app: *mut c_void) {
    let at = WINDOW_SIZE.load(Ordering::Relaxed);
    if !gpui::is_ready() || window.is_null() || at == 0 || stock_overlay() {
        return;
    }
    let full = [(u64::from(1.0f32.to_bits()) << 32) | 2; 2];
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    if let Some(&cursor) = CURSOR.get()
        // SAFETY: the root render owns this window until the hook returns.
        && let Some(metrics) = (unsafe { gpui::overlay_metrics(window, at, cursor) })
    {
        gpui::render_with_app(app, || {
            let Some(layer) = crate::plugin_api::overlay::render(window as usize, DRAWN_ROOT.get(), metrics) else {
                return;
            };
            let g = Gpui;
            let root = g.style(g.stack(0.0), |style| {
                style.put(style.layout.size, full);
            });
            // SAFETY: the returned AnyElement moves into the new root before replacing the return slot.
            let root = g.push_any(root, unsafe { element.read() });
            g.into_any(g.push_any(root, layer), element.cast());
        });
    }
    if INDEPENDENT_ROOT && CURRENT_TRAMP.load(Ordering::Acquire) == 0 {
        return;
    }
    let mut cached = BACKDROP.lock().unwrap_or_else(|e| e.into_inner());
    let revision = styles::theme_revision();
    if cached.0 != revision {
        let is_light = styles::host_light_mode();
        let pal = styles::active_palette_for_mode(is_light);
        let shade = pal.bg_primary_rgb.or(pal.bg_secondary_rgb).map_or(
            if is_light {
                [0.0, 0.0, 0.98, 1.0]
            } else {
                [0.667, 0.07, 0.11, 1.0]
            },
            |rgb| {
                let (h, s, l, _) = rgba_u32_to_hsl(rgb_f32_to_rgba_u32(rgb, 255));
                [h / 360.0, s, l, 1.0]
            },
        );
        *cached = (revision, pal.background_image.map(|url| (url, shade)));
    }
    let Some((url, shade)) = cached.1.as_ref() else {
        return;
    };
    // SAFETY: the window is live on this thread and holds its width and height at the located offset.
    let [width, height] = unsafe { window.add(at).cast::<[f32; 2]>().read_unaligned() };
    gpui::render_with_app(app, || {
        let g = Gpui;
        let picture = g.style(
            g.cover_image(url, width / gpui::zoom(), height / gpui::zoom()),
            |style| {
                style.put(style.layout.position, 1u8);
                style.px::<1>(style.layout.inset, 0.0);
                style.px::<1>(style.layout.inset + 24, 0.0);
            },
        );
        let dim = g.style(g.div(), |style| {
            style.put(style.layout.position, 1u8);
            style.px::<1>(style.layout.inset, 0.0);
            style.px::<1>(style.layout.inset + 24, 0.0);
            style.put(style.layout.size, full);
            style.background([shade[0], shade[1], shade[2], 0.7]);
        });
        // Opaque underneath, so nothing shows white while the image loads.
        let layers = g.style(g.stack(0.0), |style| {
            style.put(style.layout.size, full);
            style.background(*shade);
        });
        let layers = g.child(g.child(layers, picture), dim);
        // SAFETY: `element` is the initialized AnyElement the root view just returned, moved into
        // `layers` here and replaced by it below.
        let layers = g.push_any(layers, unsafe { element.read() });
        g.into_any(layers, element.cast());
    });
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn root_detour(out: *mut [u64; 4], view: usize, window: *const u8, app: *mut c_void) -> usize {
    // SAFETY: the trampoline takes the same return slot, view, window and app.
    let original: extern "C-unwind" fn(*mut [u64; 4], usize, *const u8, *mut c_void) -> usize =
        unsafe { core::mem::transmute(ROOT_TRAMP.load(Ordering::Acquire)) };
    root_begin(view as *const u64);
    let result = original(out, view, window, app);
    add_backdrop(out, window, app);
    result
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn overlay_detour(out: *mut [u64; 4], view: usize, window: *const u8, app: *mut c_void) -> usize {
    // SAFETY: the trampoline takes the same return slot, view, window and app.
    let original: extern "C-unwind" fn(*mut [u64; 4], usize, *const u8, *mut c_void) -> usize =
        unsafe { core::mem::transmute(OVERLAY_TRAMP.load(Ordering::Acquire)) };
    overlay_begin();
    original(out, view, window, app)
}

// The return slot is in x8, which a Rust detour would lose.
#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_theme_root_entry();
    fn eq_theme_overlay_entry();
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {entry}",
    ".p2align 2",
    "{entry}:",
    "    stp x29, x30, [sp, #-48]!",
    "    mov x29, sp",
    "    stp x19, x20, [sp, #16]",
    "    stp x21, x22, [sp, #32]",
    "    mov x19, x8",
    "    mov x20, x1",
    "    mov x21, x2",
    "    mov x22, x0",
    "    bl {begin}",
    "    mov x0, x22",
    "    mov x1, x20",
    "    mov x2, x21",
    "    mov x8, x19",
    crate::utils::arm64::load_trampoline!("{tramp}"),
    "    blr x16",
    "    mov x0, x19",
    "    mov x1, x20",
    "    mov x2, x21",
    "    bl {backdrop}",
    "    ldp x21, x22, [sp, #32]",
    "    ldp x19, x20, [sp, #16]",
    "    ldp x29, x30, [sp], #48",
    "    ret",
    ".globl {overlay_entry}",
    ".p2align 2",
    "{overlay_entry}:",
    "    stp x29, x30, [sp, #-96]!",
    "    mov x29, sp",
    "    stp x0, x1, [sp, #16]",
    "    stp x2, x3, [sp, #32]",
    "    stp x4, x5, [sp, #48]",
    "    stp x6, x7, [sp, #64]",
    "    str x8, [sp, #80]",
    "    bl {overlay}",
    "    ldr x8, [sp, #80]",
    "    ldp x6, x7, [sp, #64]",
    "    ldp x4, x5, [sp, #48]",
    "    ldp x2, x3, [sp, #32]",
    "    ldp x0, x1, [sp, #16]",
    "    ldp x29, x30, [sp], #96",
    crate::utils::arm64::load_trampoline!("{overlay_tramp}"),
    "    br x16",
    entry = sym eq_theme_root_entry,
    tramp = sym ROOT_TRAMP,
    begin = sym root_begin,
    backdrop = sym root_rendered,
    overlay = sym overlay_begin,
    overlay_entry = sym eq_theme_overlay_entry,
    overlay_tramp = sym OVERLAY_TRAMP,
);

#[cfg(target_arch = "aarch64")]
extern "C" fn root_rendered(element: *mut [u64; 4], window: *const u8, app: *mut c_void) {
    add_backdrop(element, window, app);
}

// A view keeps its render function next to its type name, so the pointer stored beside
// the root's name is the one that draws each window.
pub fn locate_view_render(image: &Image, names: &[&[u8]]) -> Result<usize, String> {
    let view = String::from_utf8_lossy(names[names.len() - 1]).into_owned();
    let names: Vec<usize> = names
        .iter()
        .flat_map(|name| image.find(name))
        .flat_map(|at| image.lea_refs(at))
        .collect();
    let renders: BTreeSet<usize> = gpui::locate::gpui_functions_at_column(image, "view.rs", 49)
        .into_iter()
        .map(|(start, _)| start)
        .collect();
    let near = |site: usize, name: usize| site.abs_diff(name) <= 0x40;
    let mut found = BTreeSet::new();
    for &name in &names {
        let Some(start) = image.function_start(name) else {
            continue;
        };
        flow::walk::<()>(image, start, name + 0x40, |insn, state| {
            // Windows takes the pointer with a lea, Linux loads it from a GOT slot.
            let target = match insn.op {
                Op::Address { target, .. } => Some(target),
                Op::Add { src, imm, .. } => match state.value(src) {
                    Value::Address(page) => Some(page.wrapping_add(imm as usize)),
                    _ => None,
                },
                Op::Load { mem, .. } => match state.load(mem, 0, 8) {
                    Value::Static(slot) => image.read_uint(slot, 8),
                    _ => None,
                },
                _ => None,
            };
            if near(insn.at, name) {
                found.extend(target.filter(|target| renders.contains(target)));
            }
            ControlFlow::Continue(())
        });
    }
    match found.into_iter().collect::<Vec<_>>()[..] {
        [render] => Ok(render),
        ref many => Err(format!("{view} render not unique ({} matches)", many.len())),
    }
}

fn hook_backdrop(image: &Image) -> Result<(), String> {
    let target = locate_view_render(image, &ROOT_NAMES)?;
    #[cfg(all(any(windows, target_os = "linux"), target_arch = "aarch64"))]
    crate::utils::arguments::forwards(image, target, 3).map_err(|refusal| refusal.describe("the root view render"))?;
    let viewport = card::locate_viewport(image)?;
    WINDOW_SIZE.store(viewport, Ordering::Relaxed);
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    match crate::plugin_api::overlay::locate_cursor(image, viewport) {
        Ok(offset) => _ = CURSOR.set(offset),
        Err(err) => crate::log(&format!("overlay: {err}")),
    }
    #[cfg(target_arch = "aarch64")]
    let detour = eq_theme_root_entry as *const () as usize;
    #[cfg(target_arch = "x86_64")]
    let detour = {
        crate::utils::arguments::forwards(image, target, 4)
            .map_err(|refusal| refusal.describe("the root view render"))?;
        root_detour as *const () as usize
    };
    // SAFETY: a view render takes the return slot, the view, the window and the app, all forwarded.
    let hook = unsafe { Hook::install(target, detour, &ROOT_TRAMP) }?;
    std::mem::forget(hook);
    Ok(())
}

pub fn install(image: &Image) -> String {
    if INDEPENDENT_ROOT && let Err(err) = hook_backdrop(image) {
        crate::log(&format!("background images and overlays off: {err}"));
    }
    let targets = match locate_theme_engine(image) {
        Ok(t) => t,
        Err(err) => return format!("theme_engine: {err}"),
    };
    if let Err(refusal) = hookable(image, &targets) {
        return refusal;
    }
    BASE_PALETTE_FOR_THEME.store(targets.base_palette_for_theme, Ordering::Relaxed);
    PALETTE_MIX.store(targets.palette_mix, Ordering::Relaxed);
    set_layout(targets.layout);
    settings_model::on_change(on_setting_change);

    // SAFETY: the getter takes the app and at most a panic `Location` (checked above on x86) and returns
    // `&ManaTheme`, and the detour forwards both registers.
    match unsafe {
        Hook::install(
            targets.mana_theme_current,
            mana_theme_current_detour as *const () as usize,
            &CURRENT_TRAMP,
        )
    } {
        Ok(h) => {
            std::mem::forget(h);
            let mut msg = format!(
                "theme_engine: hooked ManaTheme::current at {:#x} (base_palette={:#x}, mix={:#x}, static={:#x}, palette=+{:#x}/{:#x})",
                targets.mana_theme_current - image.base,
                targets.base_palette_for_theme - image.base,
                targets.palette_mix - image.base,
                targets.layout.static_theme_size,
                targets.layout.palette_offset,
                targets.layout.palette_size,
            );
            match locate_token_names(image, targets.layout.color_count()) {
                Ok(names) => _ = TOKEN_NAMES.set(names),
                Err(err) => msg.push_str(&format!(" - tokens off: {err}")),
            }
            if !INDEPENDENT_ROOT && let Err(err) = hook_backdrop(image) {
                msg.push_str(&format!(" - background images off: {err}"));
            }
            OVERLAY_THEMED.store(settings_model::get(styles::OVERLAY_KEY), Ordering::Relaxed);
            let overlay = locate_view_render(image, &OVERLAY_NAMES).and_then(|target| {
                #[cfg(target_arch = "aarch64")]
                let detour = eq_theme_overlay_entry as *const () as usize;
                #[cfg(target_arch = "x86_64")]
                let detour = {
                    crate::utils::arguments::forwards(image, target, 4)
                        .map_err(|refusal| refusal.describe("the overlay view render"))?;
                    overlay_detour as *const () as usize
                };
                // SAFETY: a view render takes the return slot, the view, the window and the app, all forwarded.
                std::mem::forget(unsafe { Hook::install(target, detour, &OVERLAY_TRAMP) }?);
                Ok(())
            });
            if let Err(err) = overlay {
                msg.push_str(&format!(" - game overlay left themed: {err}"));
            }
            msg.push_str(
                &match locate_wrapper(image, targets.mana_theme_current).and_then(|found| {
                    let Some((wrapper, scopes)) = found else {
                        return Ok(None);
                    };
                    if !image.arm64 {
                        crate::utils::arguments::forwards(image, wrapper, 1)
                            .map_err(|refusal| refusal.describe("the wrapper"))?;
                    }
                    SCOPES.store(scopes, Ordering::Relaxed);
                    // SAFETY: the wrapper takes only the app (checked above on x86) and returns `&ManaTheme`.
                    let hook = unsafe {
                        Hook::install(wrapper, mana_theme_wrapper_detour as *const () as usize, &WRAPPER_TRAMP)
                    }?;
                    std::mem::forget(hook);
                    Ok(Some(wrapper))
                }) {
                    Ok(Some(wrapper)) => format!(" - wrapper={:#x}", wrapper - image.base),
                    Ok(None) => " - scopes inline".to_owned(),
                    Err(err) => format!(" - wrapper off: {err}"),
                },
            );
            msg
        }
        Err(err) => format!("theme_engine: hook failed: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::pins::{Address, Offset, Pins, Size};

    const CANARY_LAYOUT: ThemeLayout = ThemeLayout {
        static_theme_size: 0xc28,
        palette_offset: 0x60,
        palette_size: 0xbc4,
    };

    static FAKE_LAYOUT: AtomicUsize = AtomicUsize::new(0);

    fn make_fake_static(layout: ThemeLayout, fill: u32) -> Vec<u64> {
        let mut words = alloc_words(layout.static_theme_size);
        let bytes = words_bytes_mut(&mut words, layout.static_theme_size);
        let pal = &mut bytes[layout.palette_offset..layout.palette_offset + layout.palette_size];
        for i in 0..layout.color_count() {
            write_u32_at(pal, i * 4, fill);
        }
        let sat_off = layout.palette_size - 4;
        write_u32_at(pal, sat_off, 1.0f32.to_bits());
        words
    }

    extern "C" fn fake_base_palette_for_theme(_base: u8) -> *const u8 {
        if FAKE_LAYOUT.load(Ordering::Relaxed) == 1 {
            static CANARY: Mutex<Option<usize>> = Mutex::new(None);
            let mut g = CANARY.lock().unwrap();
            let base = *g.get_or_insert_with(|| {
                Box::leak(make_fake_static(CANARY_LAYOUT, 0x5865_f2ff).into_boxed_slice()).as_ptr() as usize
            });
            (base + CANARY_LAYOUT.palette_offset) as *const u8
        } else {
            static DEV: Mutex<Option<usize>> = Mutex::new(None);
            let mut g = DEV.lock().unwrap();
            let dev = ThemeLayout::default_dev();
            let base = *g.get_or_insert_with(|| {
                Box::leak(make_fake_static(dev, 0x5865_f2ff).into_boxed_slice()).as_ptr() as usize
            });
            (base + dev.palette_offset) as *const u8
        }
    }

    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    core::arch::global_asm!(
        ".globl _eq_fake_palette_mix_sret",
        "_eq_fake_palette_mix_sret:",
        "mov x2, x1",
        "mov x1, x0",
        "mov x0, x8",
        "b {impl_fn}",
        impl_fn = sym fake_palette_mix_impl,
    );

    #[cfg(all(target_arch = "aarch64", not(target_os = "macos")))]
    core::arch::global_asm!(
        ".globl eq_fake_palette_mix_sret",
        "eq_fake_palette_mix_sret:",
        "mov x2, x1",
        "mov x1, x0",
        "mov x0, x8",
        "b {impl_fn}",
        impl_fn = sym fake_palette_mix_impl,
    );

    #[cfg(target_arch = "aarch64")]
    unsafe extern "C-unwind" {
        #[link_name = "eq_fake_palette_mix_sret"]
        fn fake_palette_mix_sret();
    }

    extern "C-unwind" fn fake_palette_mix_impl(out: *mut u8, base: *const u8, _spec: *const MixSpec) -> *mut u8 {
        let layout = current_layout();
        // SAFETY: tests initialize `base` and `out` with `layout.palette_size` valid bytes.
        unsafe { core::ptr::copy_nonoverlapping(base, out, layout.palette_size) };
        out
    }

    fn fake_palette_mix_addr() -> usize {
        #[cfg(target_arch = "aarch64")]
        {
            fake_palette_mix_sret as *const () as usize
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            fake_palette_mix_impl as *const () as usize
        }
    }

    #[test]
    fn rebuilding_the_same_theme_returns_the_same_leaked_pointers() {
        let _lock = crate::api::settings_model::tests::LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("eq-theme-cache-test-{}", std::process::id()));
        // SAFETY: the test holds LOCK, so no other test uses the variable.
        unsafe { std::env::set_var("KITTYCORD_HOME", &tmp) };
        styles::register_style(
            "ThemeCacheTest",
            "main",
            ".theme-dark { --background-primary: #1e1e2e; --brand-500: #cba6f7; }
             .theme-light { --background-primary: #eff1f5; --brand-500: #8839ef; }",
        )
        .unwrap();
        BASE_PALETTE_FOR_THEME.store(fake_base_palette_for_theme as *const () as usize, Ordering::Relaxed);
        PALETTE_MIX.store(fake_palette_mix_addr(), Ordering::Relaxed);

        for (tag, layout) in [(0usize, ThemeLayout::default_dev()), (1usize, CANARY_LAYOUT)] {
            FAKE_LAYOUT.store(tag, Ordering::Relaxed);
            set_layout(layout);
            CACHED
                .iter()
                .for_each(|slot| slot.store(core::ptr::null_mut(), Ordering::Relaxed));

            let dark = rebuild_theme(core::ptr::null(), false);
            let light = rebuild_theme(core::ptr::null(), true);
            assert!(!dark.is_null() && !light.is_null());
            assert_ne!(dark, light);
            assert_eq!(rebuild_theme(core::ptr::null(), false), dark);
            assert_eq!(rebuild_theme(core::ptr::null(), true), light);

            let deleted = build_deleted_text_theme(dark);
            assert!(!deleted.is_null());
            assert_eq!(build_deleted_text_theme(dark), deleted);

            // SAFETY: `dark` points to a leaked `StaticTheme` with its palette at `layout.palette_offset`.
            let palette =
                unsafe { (*dark).base_static_theme.cast::<u8>().add(layout.palette_offset) }.cast::<Palette>();
            let red = deleted_text_palette(palette, false);
            assert!(!red.is_null());
            let moved = copy_from_raw(palette.cast::<u8>(), layout.palette_size);
            assert_eq!(deleted_text_palette(moved.as_ptr().cast::<Palette>(), false), red);
        }

        FAKE_LAYOUT.store(0, Ordering::Relaxed);
        set_layout(ThemeLayout::default_dev());
        styles::clear_owner("ThemeCacheTest");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn theme_tokens_land_in_their_slots() {
        let _lock = crate::api::settings_model::tests::LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("eq-theme-token-test-{}", std::process::id()));
        // SAFETY: the test holds LOCK, so no other test uses the variable.
        unsafe { std::env::set_var("KITTYCORD_HOME", &tmp) };
        styles::register_style(
            "ThemeTokenTest",
            "main",
            ":root { --raised: #112233; --veil: rgba(1, 2, 3, 0.2); --solid: rgba(4, 5, 6, 0.2); --unknown: #fff; }",
        )
        .unwrap();
        PALETTE_MIX.store(fake_palette_mix_addr(), Ordering::Relaxed);
        let names = ["black", "raised", "solid", "veil", "white"].map(str::to_owned);
        let layout = CANARY_LAYOUT;
        let mut base = make_fake_static(layout, 0x7777_77ff);
        let palette = &mut words_bytes_mut(&mut base, layout.static_theme_size)[layout.palette_offset..];
        for (slot, rgba) in [(0, 0x0000_00ff), (3, 0x7777_7780), (4, 0xffff_ffff)] {
            write_u32_at(palette, slot * 4, rgba);
        }
        let at = base.as_ptr().cast::<u8>().wrapping_add(layout.palette_offset);
        let (built, base_theme) = rebuild_static(0, layout, &names, |_| at).unwrap();
        let built = &words_bytes(&built, layout.static_theme_size)[layout.palette_offset..];
        assert_eq!(base_theme, 0);
        assert_eq!(read_u32_at(built, 4), 0x1122_33ff);
        assert_eq!(read_u32_at(built, 8), 0x0405_06ff);
        assert_eq!(read_u32_at(built, 12), 0x0102_0333);
        assert_eq!(read_u32_at(built, 16), 0xffff_ffff);
        styles::clear_owner("ThemeTokenTest");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn locates_overlay_root_arm64() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF"] {
            let Some((_mem, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            if !image.arm64 {
                continue;
            }
            let root = locate_view_render(&image, &ROOT_NAMES).unwrap_or_else(|err| panic!("{variable}: {err}"));
            crate::utils::arguments::forwards(&image, root, 3).unwrap();
            Pins::open(&image, "theme_engine").address("root_render", root);
        }
    }

    #[test]
    fn locates_overlay_root_macho() {
        let Some((_mem, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_MACHO") else {
            return;
        };
        let root = locate_view_render(&image, &ROOT_NAMES).expect("root view render");
        if !image.arm64 {
            crate::utils::arguments::forwards(&image, root, 4).unwrap();
        }
    }

    #[test]
    fn locates_theme_engine_hooks_macho() {
        let Some((_mem, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_MACHO") else {
            return;
        };
        let targets = locate_theme_engine(&image).expect("theme engine targets");
        let names = locate_token_names(&image, targets.layout.color_count()).expect("design token names");
        assert!(names.is_sorted() && names.iter().any(|name| name == "white"));
        locate_view_render(&image, &ROOT_NAMES).expect("root view render");
        assert!(targets.mana_theme_current > image.base);
        assert!(targets.base_palette_for_theme > image.base);
        assert!(targets.palette_mix > image.base);
        assert_ne!(targets.base_palette_for_theme, targets.palette_mix);
        let wrapper = locate_wrapper(&image, targets.mana_theme_current).expect("ManaTheme wrapper");
        let mut pins = Pins::open(&image, "theme_engine");
        pins.address("mana_theme_current", targets.mana_theme_current);
        pins.address("base_palette_for_theme", targets.base_palette_for_theme);
        pins.address("palette_mix", targets.palette_mix);
        pins.pin("wrapper", wrapper.map(|(w, _)| Address(w - image.base)));
        pins.pin("scopes", wrapper.map(|(_, s)| Address(s - image.base)));
        pins.pin("static_theme_size", Size(targets.layout.static_theme_size));
        pins.pin("palette_offset", Offset(targets.layout.palette_offset));
        pins.pin("palette_size", Size(targets.layout.palette_size));
        pins.address(
            "overlay_render",
            locate_view_render(&image, &OVERLAY_NAMES).expect("overlay view render"),
        );
        let (ms, me) = image.function_bounds(targets.palette_mix).expect("palette_mix bounds");
        assert!(me - ms >= 0x2000, "unexpected palette_mix size {:#x}", me - ms);
    }

    #[cfg(windows)]
    #[test]
    fn ranks_qualifying_wrappers_by_exact_count() {
        let mut bytes = vec![0x90u8; 0x8000];
        for (start, target, count) in [(0x1000, 0x100, 1002), (0x4000, 0x200, 1001)] {
            for site in (start..).step_by(8).take(count) {
                bytes[site] = 0xe8;
                let displacement = target - site as i32 - 5;
                bytes[site + 1..site + 5].copy_from_slice(&displacement.to_le_bytes());
            }
        }
        let base = bytes.as_ptr() as usize;
        let image = Image::new(base, bytes.len());
        let wrappers = [base + 0x100, base + 0x200].into_iter().collect();
        assert_eq!(choose_wrapper(&image, wrappers), Ok(base + 0x100));
    }

    #[test]
    fn locates_the_mana_theme_getter_on_x86() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF"] {
            let Some((_mem, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            if image.arm64 {
                continue;
            }
            let targets = locate_theme_engine(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let names = locate_token_names(&image, targets.layout.color_count())
                .unwrap_or_else(|err| panic!("{variable}: {err}"));
            assert!(names.is_sorted() && names.iter().any(|name| name == "white"));
            locate_view_render(&image, &ROOT_NAMES).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let mut pins = Pins::open(&image, "theme_engine");
            pins.address("mana_theme_current", targets.mana_theme_current);
            pins.address("base_palette_for_theme", targets.base_palette_for_theme);
            pins.address("palette_mix", targets.palette_mix);
            crate::utils::arguments::forwards(&image, targets.mana_theme_current, 2)
                .unwrap_or_else(|refusal| panic!("{}", refusal.describe(variable)));
            let Some((wrapper, scopes)) =
                locate_wrapper(&image, targets.mana_theme_current).unwrap_or_else(|err| panic!("{variable}: {err}"))
            else {
                panic!("{variable}: ManaTheme wrapper missing");
            };
            pins.address("wrapper", wrapper);
            pins.address("scopes", scopes);
            pins.pin("static_theme_size", Size(targets.layout.static_theme_size));
            pins.pin("palette_offset", Offset(targets.layout.palette_offset));
            pins.pin("palette_size", Size(targets.layout.palette_size));
            crate::utils::arguments::forwards(&image, wrapper, 1)
                .unwrap_or_else(|refusal| panic!("{}", refusal.describe(variable)));
            let overlay = locate_view_render(&image, &OVERLAY_NAMES).unwrap_or_else(|err| panic!("{variable}: {err}"));
            pins.address("overlay_render", overlay);
            crate::utils::arguments::forwards(&image, overlay, 4)
                .unwrap_or_else(|refusal| panic!("{}", refusal.describe(variable)));
        }
    }
}
