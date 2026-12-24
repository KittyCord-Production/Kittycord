use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use serde_json::json;

use crate::api::SharedString;
use crate::components::artwork;
use crate::components::gpui::{self, Div, Gpui, MODAL_SIZE_LG, MODAL_SIZE_SM};
use crate::components::settings::tabs::{
    equicord,
    plugins::{plugin_cards_column, plugin_cards_grid},
};
use crate::plugin_api::badges::{self, ProfileBadge, Source, directory, full_profile};
use crate::plugin_api::notifications::card;
use crate::plugins::{self, natives};
use crate::utils::flow::{self, Value};
use crate::utils::image::{Callees, Image, Slots};
use crate::utils::leaked_text;
use crate::utils::ops::{Mem, Op, Reg, Target};

const ROW_ARGUMENTS: usize = 7;
const ITEMS_ARGUMENTS: usize = 6;
const ITEM_SIZE: usize = 0x140;
const TOOLTIP_IMAGE: usize = 0x08;
const TOOLTIP_TITLE: usize = 0x48;
const TOOLTIP_HEADER: usize = 0x60;
const TOOLTIP_INFO: usize = 0x78;
const ITEM_NAME: usize = 0xd8;
const ITEM_LINK: usize = 0xf0;
const ITEM_LABEL: usize = 0x108;
const ITEM_CLICK: usize = 0x120;
const ITEM_HOVER: usize = 0x130;
const IMAGE_SIZE: usize = 0x18;
const IMAGE_ARGUMENTS: usize = 7;
const NODE_CHILD: usize = 0xc0;
const NODE_CHILDREN: usize = 0xe0;
const IMAGE_NODE: u32 = 7;
// In the image box, after its two reference counts.
const IMAGE_STILL: usize = 0x60;
const IMAGE_URL: usize = 0x78;
const IMAGE_SIZE_AND_RADIUS: usize = 0x98;
const MOST_ITEMS: usize = 1024;
const TEXT: [f32; 4] = [0.0, 0.0, 0.96, 1.0];
const LINK: [f32; 4] = [0.556, 0.95, 0.50, 1.0];
const MENU_WIDTH: f32 = 220.0;
const MENU_BACKGROUND: [f32; 4] = [0.66, 0.08, 0.07, 0.99];
const MENU_HOVER: [f32; 4] = [0.65, 0.09, 0.22, 1.0];
const DONOR_EMOJIS: [&str; 2] = [
    "https://raw.githubusercontent.com/KittyCord-Production/Kittycord/phoenix/web/plugins/kittycord-badges/donor.png",
    "https://raw.githubusercontent.com/KittyCord-Production/Kittycord/phoenix/web/plugins/kittycord-badges/kittycord.png",
];
const TRANSLATOR: &str = "Kittycord Translator";
const EQUICORD_CARD: [f32; 4] = [0.63, 0.07, 0.14, 1.0];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
// The settings card grid virtualizes against the settings scroll past 24 rows of two.
const CARDS_PER_GRID: usize = 48;
const MOST_PROFILES: usize = 64;
pub(super) const MOST_SHOWN_BADGES: usize = 32;

static ROW_TRAMP: AtomicUsize = AtomicUsize::new(0);
static ITEMS_TRAMP: AtomicUsize = AtomicUsize::new(0);
static IMAGE_TRAMP: AtomicUsize = AtomicUsize::new(0);
static IMAGE_ANIMATED: AtomicUsize = AtomicUsize::new(0);
static RESERVE: AtomicUsize = AtomicUsize::new(0);
static USER_OFFSET: AtomicUsize = AtomicUsize::new(0);
// The badge whose menu is open, and where in the window when its row cannot draw it.
static MENU: Mutex<Option<(String, Option<[f32; 2]>)>> = Mutex::new(None);
static PROFILES: Mutex<Profiles> = Mutex::new(Profiles::new());
static MODAL_USER: AtomicU64 = AtomicU64::new(0);

thread_local! {
    // The profile whose row is being built, taken by the items hook once our badges are in Phoenix's list.
    static PROFILE: RefCell<Option<(u64, String)>> = const { RefCell::new(None) };
    static INJECTED: Cell<bool> = const { Cell::new(false) };
    static ROUND_IMAGES: RefCell<HashMap<[usize; 3], String>> = RefCell::new(HashMap::new());
    static HOVERED: RefCell<Option<String>> = const { RefCell::new(None) };
}

struct Profiles {
    slots: Vec<(u64, String, u64)>,
    builds: u64,
}

impl Profiles {
    const fn new() -> Self {
        Self {
            slots: Vec::new(),
            builds: 0,
        }
    }

    fn slot(&mut self, user: u64, guild: &str) -> usize {
        self.builds += 1;
        let builds = self.builds;
        if let Some(slot) = self
            .slots
            .iter()
            .position(|(owner, at, _)| *owner == user && at == guild)
        {
            self.slots[slot].2 = builds;
            return slot;
        }
        let profile = (user, guild.to_owned(), builds);
        if self.slots.len() < MOST_PROFILES {
            self.slots.push(profile);
            return self.slots.len() - 1;
        }
        let oldest = (0..self.slots.len())
            .min_by_key(|&slot| self.slots[slot].2)
            .unwrap_or(0);
        self.slots[oldest] = profile;
        oldest
    }
}

fn element_id(user: u64, guild: &str, index: usize) -> Option<&'static str> {
    static IDS: gpui::Places<{ MOST_PROFILES * MOST_SHOWN_BADGES }> = gpui::Places::new();
    if index >= MOST_SHOWN_BADGES {
        return None;
    }
    let slot = profile_slot(user, guild);
    IDS.get(slot * MOST_SHOWN_BADGES + index, || {
        format!("badge\x1f{slot}\x1f{index}")
    })
}

pub(super) fn profile_slot(user: u64, guild: &str) -> usize {
    PROFILES.lock().unwrap_or_else(|err| err.into_inner()).slot(user, guild)
}

pub(super) fn slot_arg(slot: usize, index: usize) -> Option<String> {
    let profiles = PROFILES.lock().unwrap_or_else(|err| err.into_inner());
    let (user, guild, _) = profiles.slots.get(slot)?;
    Some(badge_arg(*user, guild, index))
}

fn badge_arg(user: u64, guild: &str, index: usize) -> String {
    format!("{user}\x1f{guild}\x1f{index}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub builder: usize,
    pub user_offset: usize,
    pub items: Option<Items>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Items {
    pub build: usize,
    pub reserve: usize,
    pub image: Option<usize>,
}

pub(super) fn functions_referencing(image: &Image, needle: &[u8]) -> Vec<usize> {
    let mut found: Vec<usize> = image
        .find(needle)
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_start(site))
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

fn hookable(image: &Image, row: &Row) -> Result<(), String> {
    if image.arm64 {
        return Ok(());
    }
    crate::utils::arguments::forwards(image, row.builder, ROW_ARGUMENTS)
        .map_err(|refusal| refusal.describe("badges: row builder"))?;
    match row.items {
        Some(items) => crate::utils::arguments::forwards(image, items.build, ITEMS_ARGUMENTS)
            .map_err(|refusal| refusal.describe("badges: item row")),
        None => Ok(()),
    }
}

pub fn locate(image: &Image) -> Result<Row, String> {
    let overflow = functions_referencing(image, b"PROFILE_USER_BADGES_OVERFLOW_COUNT");
    let mut builds = functions_referencing(image, b"\x15profile-badge-popout-");
    builds.retain(|function| overflow.contains(function));
    let found: Vec<usize> = if let [build] = builds[..] {
        let previews = functions_referencing(image, b"identity-embed-badges");
        let mut callers: Vec<usize> = image
            .call_refs(build)
            .into_iter()
            .filter_map(|site| image.function_start(site))
            .filter(|function| !previews.contains(function))
            .collect();
        callers.sort_unstable();
        callers.dedup();
        callers
    } else {
        functions_referencing(image, b"Customize your badges")
            .into_iter()
            .filter(|function| overflow.contains(function))
            .collect()
    };
    let [builder] = found[..] else {
        return Err(format!("badge row builder not unique ({} matches)", found.len()));
    };
    let (start, end) = image
        .function_bounds(builder)
        .ok_or_else(|| format!("no bounds for the badge row builder at {builder:#x}"))?;
    let profile_field = |offset: i64| (0x80..0x1000).contains(&offset).then_some(offset as usize);
    let user_offset = flow::walk(image, start, end.min(start + 0x100), |insn, state| match insn.op {
        Op::Load {
            dst,
            pair: None,
            mem: mem @ Mem { base: Some(base), .. },
            size: 8,
        } if dst.0 < Reg::SP.0 && base != Reg::SP && !matches!(state.value(base), Value::Stack(_)) => {
            profile_field(mem.accessed()).map_or(ControlFlow::Continue(()), ControlFlow::Break)
        }
        _ => ControlFlow::Continue(()),
    })
    .ok_or("the badge row builder reads no profile user")?;
    let items = match builds[..] {
        [build] => Some(Items {
            build,
            reserve: locate_reserve(image, builder)?,
            image: {
                let mut found = functions_referencing(image, b"\xc0\x07-badge-\xc0");
                found.retain(|&function| {
                    crate::utils::arguments::forwards(image, function, IMAGE_ARGUMENTS).is_ok()
                        && (!image.arm64 || image_animated_flag(image, function).is_some())
                });
                found.first().copied().filter(|_| found.len() == 1)
            },
        }),
        _ => None,
    };
    Ok(Row {
        builder,
        user_offset,
        items,
    })
}

// The function that turns Phoenix's badges into items is the callee of the builder's collector that grows a Vec of
// ITEM_SIZE elements, and it fills the fields we write.
fn locate_reserve(image: &Image, builder: usize) -> Result<usize, String> {
    let callees = |function: usize| -> Vec<usize> {
        let mut found = image.callees(function, Callees::CODE_CALLS);
        found.sort_unstable();
        found.dedup();
        found
    };
    let mut found = Vec::new();
    for mapper in callees(builder).into_iter().flat_map(callees) {
        let Some((start, end)) = image.function_bounds(mapper) else {
            continue;
        };
        let mut stores = Vec::new();
        let mut calls = Vec::new();
        flow::walk::<()>(image, start, end, |insn, state| {
            match insn.op {
                Op::Store {
                    src,
                    pair,
                    mem: mem @ Mem { base: Some(base), .. },
                    size,
                } => {
                    stores.push((base, mem.accessed(), size, state.operand(src)));
                    if let Some(pair) = pair {
                        stores.push((base, mem.accessed() + i64::from(size), size, state.value(pair)));
                    }
                }
                Op::Call(Target::Direct(target)) => calls.push((target, state.argument(3), state.argument(4))),
                Op::Call(Target::Slot(slot)) => calls.extend(
                    image
                        .slot(slot, Slots::InCode)
                        .map(|target| (target, state.argument(3), state.argument(4))),
                ),
                _ => {}
            }
            ControlFlow::Continue(())
        });
        let fills_item = stores.iter().any(|&(base, at, size, none)| {
            size == 8
                && none == Value::Constant(-3i64 as u64)
                && [(ITEM_LINK, 1), (ITEM_LABEL, 1), (ITEM_CLICK, 8), (ITEM_HOVER, 8)]
                    .into_iter()
                    .all(|(offset, size)| {
                        stores
                            .iter()
                            .any(|&(other, to, width, _)| other == base && to == at + offset as i64 && width == size)
                    })
        });
        if !fills_item {
            continue;
        }
        found.extend(
            calls
                .into_iter()
                .filter(|&(_, align, size)| align == Value::Constant(8) && size == Value::Constant(ITEM_SIZE as u64))
                .map(|(target, ..)| target),
        );
    }
    found.sort_unstable();
    found.dedup();
    let [reserve] = found[..] else {
        return Err(format!("badge item list growth not unique ({} matches)", found.len()));
    };
    Ok(reserve)
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {eq_badge_row_entry}",
    ".p2align 2",
    "{eq_badge_row_entry}:",
    "    stp x29, x30, [sp, #-96]!",
    "    mov x29, sp",
    "    stp x19, x20, [sp, #16]",
    "    str x21, [sp, #32]",
    "    mov x19, x8",
    "    mov x20, x4",
    "    mov x21, x5",
    "    stp x0, x1, [sp, #48]",
    "    stp x2, x3, [sp, #64]",
    "    mov x0, x4",
    "    bl {pre}",
    "    ldp x0, x1, [sp, #48]",
    "    ldp x2, x3, [sp, #64]",
    "    mov x4, x20",
    "    mov x5, x21",
    "    mov x8, x19",
    crate::utils::arm64::load_trampoline!("{tramp}"),
    "    blr x16",
    "    mov x0, x19",
    "    mov x1, x20",
    "    mov x2, x21",
    "    bl {post}",
    "    ldr x21, [sp, #32]",
    "    ldp x19, x20, [sp, #16]",
    "    ldp x29, x30, [sp], #96",
    "    ret",
    ".globl {eq_badge_items_entry}",
    ".p2align 2",
    "{eq_badge_items_entry}:",
    "    stp x29, x30, [sp, #-80]!",
    "    mov x29, sp",
    "    stp x0, x1, [sp, #16]",
    "    stp x2, x3, [sp, #32]",
    "    stp x4, x5, [sp, #48]",
    "    str x8, [sp, #64]",
    "    mov x0, x1",
    "    mov x1, x2",
    "    bl {items_pre}",
    "    ldp x0, x1, [sp, #16]",
    "    ldp x2, x3, [sp, #32]",
    "    ldp x4, x5, [sp, #48]",
    "    ldr x8, [sp, #64]",
    "    ldp x29, x30, [sp], #80",
    crate::utils::arm64::load_trampoline!("{items_tramp}"),
    "    br x16",
    tramp = sym ROW_TRAMP,
    pre = sym eq_badge_row_pre,
    post = sym eq_badge_row_post,
    items_pre = sym eq_badge_items_pre,
    items_tramp = sym ITEMS_TRAMP,
    eq_badge_row_entry = sym eq_badge_row_entry,
    eq_badge_items_entry = sym eq_badge_items_entry,
);

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_badge_row_entry();
    fn eq_badge_items_entry();
}

#[cfg(target_arch = "x86_64")]
type Builder = extern "C-unwind" fn(*mut [u64; 4], usize, usize, usize, usize, *const u8, *mut c_void) -> *mut [u64; 4];

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn row_detour(
    out: *mut [u64; 4],
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    profile: *const u8,
    app: *mut c_void,
) -> *mut [u64; 4] {
    // SAFETY: set before the entry is patched.
    let original: Builder = unsafe { core::mem::transmute(ROW_TRAMP.load(Ordering::Acquire)) };
    eq_badge_row_pre(profile);
    let result = original(out, a, b, c, d, profile, app);
    eq_badge_row_post(out, profile, app);
    result
}

#[cfg(target_arch = "x86_64")]
type ItemsBuilder = extern "C-unwind" fn(*mut u8, usize, *mut RawVec, *mut RawVec, usize, usize) -> *mut u8;

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn items_detour(
    out: *mut u8,
    context: usize,
    items: *mut RawVec,
    images: *mut RawVec,
    props: usize,
    app: usize,
) -> *mut u8 {
    eq_badge_items_pre(items, images);
    // SAFETY: set before the entry is patched.
    let original: ItemsBuilder = unsafe { core::mem::transmute(ITEMS_TRAMP.load(Ordering::Acquire)) };
    original(out, context, items, images, props, app)
}

type ImageBuilder = extern "C-unwind" fn(usize, usize, usize, *const SharedString, usize, usize, usize) -> *mut u8;

fn image_animated_flag(image: &Image, builder: usize) -> Option<usize> {
    let constructor = *image.callees(builder, Callees::CODE_CALLS).first()?;
    let mut id = None;
    let mut animated = None;
    flow::walk_with_output(image, constructor, constructor + 0x100, |insn, state| {
        match insn.op {
            Op::Store { src, mem, size, .. } => match (mem.accessed(), size, state.operand(src)) {
                (0x50, 1, Value::Constant(0xff)) => id = mem.base,
                (offset @ 0x98..=0x9a, 2, Value::Constant(0)) => animated = Some((mem.base, offset as usize + 0x11)),
                _ => {}
            },
            Op::Return => {
                return ControlFlow::Break(
                    animated.and_then(|(base, offset)| (id.is_some() && id == base).then_some(offset)),
                );
            }
            _ => {}
        }
        ControlFlow::Continue(())
    })?
}

extern "C-unwind" fn image_detour(
    group: usize,
    group_len: usize,
    index: usize,
    url: *const SharedString,
    disabled: usize,
    tinted: usize,
    tint: usize,
) -> *mut u8 {
    // SAFETY: set before the entry is patched.
    let original: ImageBuilder = unsafe { core::mem::transmute(IMAGE_TRAMP.load(Ordering::Acquire)) };
    // SAFETY: url is the cell's image, which the original copies into the node it builds.
    let source = unsafe { url.cast::<[usize; 3]>().read() };
    let node = original(group, group_len, index, url, disabled, tinted, tint);
    let animated = IMAGE_ANIMATED.load(Ordering::Relaxed);
    // SAFETY: the node was just built and has one owner. Its only child is an image box when the kind matches, and
    // the box holds the URL we passed at the offset we know before we write the fields next to it. The box keeps the
    // URL alive while the still image becomes its second owner, which Phoenix drops with the box.
    unsafe {
        let child = node.add(NODE_CHILD);
        if node.add(NODE_CHILDREN).cast::<usize>().read() == 1 && child.cast::<u32>().read() == IMAGE_NODE {
            let image = child.add(0x10).cast::<*mut u8>().read();
            if image as usize > 0x10000
                && let url = image.add(IMAGE_URL).cast::<[usize; 3]>().read()
                && (url[0] as u8, &url[1..]) == (source[0] as u8, &source[1..])
                && image.add(IMAGE_STILL).read() == 0xff
                && image.add(animated).read() == 0
                && let Some(still) = SharedString::second_owner(source)
            {
                let dimensions = image.add(IMAGE_SIZE_AND_RADIUS).cast::<[f32; 3]>();
                if dimensions.read() == [20.0, 20.0, 0.0]
                    && ROUND_IMAGES.with_borrow(|images| {
                        images.get(&source).is_some_and(|url| {
                            SharedString::bytes_at(image.add(IMAGE_URL), url.len()).ok() == Some(url.as_bytes())
                        })
                    })
                {
                    dimensions.write([18.0, 18.0, 9.0]);
                }
                image.add(IMAGE_STILL).cast::<[usize; 3]>().write(still);
                image.add(animated).write(1);
            }
        }
    }
    node
}

#[repr(C)]
struct RawVec {
    capacity: usize,
    data: *mut u8,
    len: usize,
}

type Call = fn(*const [usize; 2], usize, usize, usize);

#[repr(C)]
#[derive(Clone, Copy)]
struct ItemVtable {
    drop: Option<unsafe fn(*mut u8)>,
    size: usize,
    align: usize,
    call_once: Call,
    call_mut: Call,
    call: Call,
}

/// # Safety
/// `data` is the closure data of one of our items, the badge argument `leaked_text::leak` made for it.
unsafe fn item_arg<'a>(data: *const [usize; 2]) -> &'a str {
    // SAFETY: the caller hands the closure data of a live item.
    unsafe {
        let [text, len] = *data;
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(text as *const u8, len))
    }
}

/// # Safety
/// `data` is the closure data of one of our items and Phoenix drops it once.
unsafe fn drop_item_arg(data: *mut u8) {
    // SAFETY: the caller hands the closure data of one of our items, its words are the leaked argument.
    unsafe { leaked_text::free(data.cast::<[usize; 2]>().read()) };
}

/// An `Rc` of one item closure holding its own copy of `arg`, or null when `memory` is.
///
/// # Safety
/// `memory` is null or 32 writable bytes aligned to 8.
unsafe fn item_closure(memory: *mut u8, arg: &str) -> *mut [usize; 4] {
    let closure = memory.cast::<[usize; 4]>();
    if !closure.is_null() {
        let [text, len] = leaked_text::leak(arg);
        // SAFETY: the caller hands 32 writable bytes aligned to 8.
        unsafe { closure.write([1, 1, text, len]) };
    }
    closure
}

fn item_clicked(data: *const [usize; 2], _: usize, _: usize, _: usize) {
    // SAFETY: only our items carry this vtable.
    let _ = catch_unwind(|| on_click(unsafe { item_arg(data) }));
}

fn item_hovered(data: *const [usize; 2], _: usize, _: usize, _: usize) {
    // SAFETY: only our items carry this vtable.
    HOVERED.set(Some(unsafe { item_arg(data) }.to_owned()));
}

fn native_hovered(data: *const [usize; 2], a: usize, b: usize, c: usize) {
    HOVERED.set(None);
    if let Some((_, original)) = NATIVE_HOVER.get() {
        original(data, a, b, c);
    }
}

const fn item_vtable(call: Call) -> ItemVtable {
    ItemVtable {
        drop: Some(drop_item_arg),
        size: 16,
        align: 8,
        call_once: call,
        call_mut: call,
        call,
    }
}

static CLICK: ItemVtable = item_vtable(item_clicked);
static HOVER: ItemVtable = item_vtable(item_hovered);
// Phoenix's hover vtable with our call in it, and the call it had.
static NATIVE_HOVER: OnceLock<(ItemVtable, Call)> = OnceLock::new();

pub(super) fn tooltip_info(badge: &ProfileBadge) -> Option<String> {
    let unlocked = badge.text("obtainedAt").and_then(|date| {
        let mut parts = date.get(..10)?.split('-').map(str::parse::<usize>);
        let (Some(Ok(year)), Some(Ok(month)), Some(Ok(day))) = (parts.next(), parts.next(), parts.next()) else {
            return None;
        };
        Some(format!(
            "Unlocked on {} {day}, {year}",
            MONTHS.get(month.checked_sub(1)?)?
        ))
    });
    match (badge.text("detail"), unlocked) {
        (Some(detail), Some(unlocked)) => Some(format!("{detail} · {unlocked}")),
        (detail, unlocked) => unlocked.or(detail.map(str::to_owned)),
    }
}

pub(super) fn shown_before_native<'a>(
    mut shown: impl DoubleEndedIterator<Item = &'a ProfileBadge> + ExactSizeIterator,
) -> usize {
    shown
        .rposition(|badge| badge.value["position"] != 1)
        .map_or(0, |last| last + 1)
}

pub(super) fn remember_style(source: [usize; 3], badge: &ProfileBadge, url: &str) {
    ROUND_IMAGES.with_borrow_mut(|images| {
        if images.len() >= MOST_ITEMS {
            images.clear();
        }
        if badge.text("style") == Some("round") && url.len() <= 4096 {
            images.insert(source, url.to_owned());
        } else {
            images.remove(&source);
        }
    });
}

extern "C" fn eq_badge_items_pre(items: *mut RawVec, images: *mut RawVec) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let Some((user, guild)) = PROFILE.take() else {
            return;
        };
        if items.is_null() || images.is_null() {
            return;
        }
        // SAFETY: both are Vecs the row builder passes by reference and gives up.
        let (items, images) = unsafe { (&mut *items, &mut *images) };
        if items.len != images.len || items.len > MOST_ITEMS {
            return;
        }
        let shown = badges::for_profile(&user.to_string(), &guild);
        let shown: Vec<_> = shown
            .iter()
            .enumerate()
            .filter_map(|(index, badge)| Some((index, badge, badge.text("iconSrc")?)))
            .collect();
        if shown.is_empty() {
            return;
        }
        let native = items.len;
        // SAFETY: Phoenix's own growth for a Vec of these sizes, its allocator frees both Vecs later.
        unsafe {
            let reserve: extern "C-unwind" fn(*mut RawVec, usize, usize, usize, usize) =
                core::mem::transmute(RESERVE.load(Ordering::Relaxed));
            for (list, size) in [(&mut *items, ITEM_SIZE), (&mut *images, IMAGE_SIZE)] {
                if list.capacity - list.len < shown.len() {
                    reserve(list, list.len, shown.len(), 8, size);
                }
            }
        }
        let start = shown_before_native(shown.iter().map(|&(_, badge, _)| badge));
        // SAFETY: both Vecs have room for every badge, the items are plain data that moves, and each slot is
        // filled before the lengths grow over it.
        unsafe {
            for (list, size) in [(&*items, ITEM_SIZE), (&*images, IMAGE_SIZE)] {
                core::ptr::copy(list.data, list.data.add(start * size), native * size);
            }
            for index in start..start + native {
                let hover = items.data.add(index * ITEM_SIZE + ITEM_HOVER).cast::<[usize; 2]>();
                let [closure, vtable] = hover.read();
                if closure == 0 {
                    continue;
                }
                let original = (vtable as *const ItemVtable).read();
                let (patched, call) = NATIVE_HOVER.get_or_init(|| {
                    let patched = ItemVtable {
                        call: native_hovered,
                        ..original
                    };
                    (patched, original.call)
                });
                if original.call as usize == *call as usize {
                    hover.write([closure, patched as *const ItemVtable as usize]);
                }
            }
            for (slot, &(index, badge, url)) in shown.iter().enumerate() {
                let slot = if slot < start { slot } else { slot + native };
                let arg = badge_arg(user, &guild, index);
                let name = || SharedString::owned(badge.text("description").unwrap_or_default());
                let item = items.data.add(slot * ITEM_SIZE);
                item.write_bytes(0, ITEM_SIZE);
                // Phoenix's badge tooltip starts the item. Its first word, zero, says the image is a URL.
                item.add(TOOLTIP_IMAGE)
                    .cast::<SharedString>()
                    .write(SharedString::owned(badge.text("largeIconSrc").unwrap_or(url)));
                item.add(0x44).write(2);
                item.add(TOOLTIP_TITLE)
                    .cast::<SharedString>()
                    .write(SharedString::owned(
                        badge.text("name").or(badge.text("description")).unwrap_or_default(),
                    ));
                let header = badge.text("infoLabel").map(str::to_owned);
                for (field, text) in [(TOOLTIP_HEADER, header), (TOOLTIP_INFO, tooltip_info(badge))] {
                    match text {
                        Some(text) => item.add(field).cast::<SharedString>().write(SharedString::owned(&text)),
                        None => item.add(field).write(0xff),
                    }
                }
                item.add(0x90).cast::<SharedString>().write(name());
                item.add(0xa8).write(0xff);
                item.add(0xc8).cast::<f32>().write(1.5);
                item.add(0xd2).write(0xff);
                item.add(ITEM_NAME).cast::<SharedString>().write(name());
                item.add(ITEM_LINK).write(0xff);
                item.add(ITEM_LABEL).cast::<SharedString>().write(name());
                for (field, vtable) in [(ITEM_CLICK, &CLICK), (ITEM_HOVER, &HOVER)] {
                    let closure = item_closure(gpui::allocate(8, 32), &arg);
                    if !closure.is_null() {
                        item.add(field)
                            .cast::<[usize; 2]>()
                            .write([closure as usize, vtable as *const ItemVtable as usize]);
                    }
                }
                let image = images.data.add(slot * IMAGE_SIZE);
                image.cast::<SharedString>().write(SharedString::owned(url));
                remember_style(image.cast::<[usize; 3]>().read(), badge, url);
            }
        }
        items.len += shown.len();
        images.len += shown.len();
        INJECTED.set(true);
    }));
}

pub(super) fn profile_of(profile: *const u8, offset: usize) -> Option<(u64, String)> {
    if (profile as usize) < 0x10000 || offset == 0 || !gpui::is_ready() {
        return None;
    }
    // SAFETY: profile is the props the builder read the user from at this offset.
    let user = unsafe { profile.add(offset).cast::<u64>().read_unaligned() };
    if !crate::plugin_api::extensions::is_snowflake(user) {
        return None;
    }
    crate::plugin_api::extensions::record_profile_user(user);
    let guild = match crate::plugin_api::extensions::live_context().guild_id {
        0 => String::new(),
        id => id.to_string(),
    };
    Some((user, guild))
}

extern "C" fn eq_badge_row_pre(profile: *const u8) {
    let _ = catch_unwind(|| {
        INJECTED.set(false);
        PROFILE.set(
            profile_of(profile, USER_OFFSET.load(Ordering::Relaxed))
                .filter(|_| ITEMS_TRAMP.load(Ordering::Relaxed) != 0),
        );
    });
}

extern "C" fn eq_badge_row_post(out: *mut [u64; 4], profile: *const u8, app: *mut c_void) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        PROFILE.set(None);
        let injected = INJECTED.replace(false);
        if out.is_null() || app.is_null() {
            return;
        }
        let Some((user, guild)) = profile_of(profile, USER_OFFSET.load(Ordering::Relaxed)) else {
            return;
        };
        let shown = badges::for_profile(&user.to_string(), &guild);
        if shown.is_empty() {
            return;
        }
        // SAFETY: out holds the Option<AnyElement> the builder returned, None is a first word of zero.
        let native = unsafe {
            let value = *out;
            (*out)[0] = 0;
            value
        };
        let g = Gpui;
        if injected && native[0] != 0 {
            let row = gpui::render_with_app(app, || {
                let row = g.attach_right_click(g.push_any(g.div(), native), "", |_, app| {
                    if let Some(arg) = HOVERED.with_borrow(Clone::clone) {
                        on_context(&arg, app);
                    }
                });
                let open = MENU.lock().unwrap_or_else(|err| err.into_inner()).clone();
                match open.and_then(|(arg, at)| at.is_none().then_some(Some((find(&arg)?, arg)))?) {
                    Some(((owner, _, badge), arg)) if owner == user => menu(&g, row, &arg, &badge),
                    _ => row,
                }
            });
            g.into_any(row, out.cast());
            return;
        }
        let row = gpui::render_with_app(app, || {
            let row = g.style(g.flex(g.div()), |style| {
                style.put(style.layout.flex_wrap, 1u8);
                style.put(style.layout.align_items, 4u8);
                style.px::<2>(style.layout.gap, 4.0);
            });
            let mut row = shown.iter().enumerate().fold(row, |row, (index, badge)| {
                g.child(row, icon(&g, user, &guild, index, badge))
            });
            if native[0] != 0 {
                row = g.push_any(row, native);
            }
            row
        });
        g.into_any(row, out.cast());
    }));
}

pub(crate) unsafe fn append_directory(div: *mut Div, app: usize, name: &str, user: Option<u64>) {
    if directory::installed() {
        if name == "badge-detail-scroller"
            && let Some(arg) = directory::selected()
        {
            gpui::render_with_app(app as *mut _, || {
                let g = Gpui;
                let Some(section) = directory_detail(&g, &arg) else {
                    return;
                };
                let mut element = [0u64; 4];
                g.into_any(section, element.as_mut_ptr().cast());
                unsafe { div.write(g.push_any(div.read(), element)) };
            });
        }
        return;
    }
    if name != "badge-directory-content" {
        return;
    }
    gpui::render_with_app(app as *mut _, || {
        let profile = user.filter(|&id| crate::plugin_api::extensions::is_snowflake(id));
        let Some(user) = profile.or_else(|| crate::api::state::query("me", "", "")["id"].as_str()?.parse().ok()) else {
            return;
        };
        let shown = badges::for_profile(&user.to_string(), "");
        if shown.is_empty() {
            return;
        }
        let g = Gpui;
        let title = if profile.is_some() {
            "Plugin badges"
        } else {
            "Your plugin badges"
        };
        let mut column = g.child(g.stack(8.0), g.text(title, 14.0, 600.0, TEXT));
        for (index, badge) in shown.iter().enumerate() {
            let name = badge.text("name").or(badge.text("description")).unwrap_or_default();
            let mut label = g.child(g.stack(2.0), g.text(name, 14.0, 500.0, TEXT));
            if let Some(detail) = badge
                .text("detail")
                .or(badge.text("description"))
                .filter(|&detail| detail != name)
            {
                label = g.child(label, g.text(detail, 12.0, 400.0, TEXT));
            }
            let row = g.child(g.gap(g.flex(g.div()), 8.0), icon(&g, user, "", index, badge));
            column = g.child(column, g.child(row, label));
        }
        let mut element = [0u64; 4];
        g.into_any(column, element.as_mut_ptr().cast());
        unsafe { div.write(g.push_any(div.read(), element)) };
    });
}

fn icon(g: &Gpui, user: u64, guild: &str, index: usize, badge: &ProfileBadge) -> Div {
    let Some(id) = element_id(user, guild, index) else {
        return g.div();
    };
    let arg = badge_arg(user, guild, index);
    let round = match &badge.source {
        Source::EquicordDonor | Source::VencordDonor => true,
        Source::Contributor => badge.text("id") != Some("vencord_contributor_badge"),
        Source::Plugin { .. } => badge.text("style") == Some("round"),
    };
    let image = match badge.text("iconSrc") {
        Some(url)
            if url
                .split(['?', '#'])
                .next()
                .is_some_and(|path| path.to_ascii_lowercase().ends_with(".gif")) =>
        {
            use crate::utils::fnv::{FNV1A_64_OFFSET, fnv1a_64};
            let key = fnv1a_64(fnv1a_64(FNV1A_64_OFFSET, arg.as_bytes()), url.as_bytes());
            let (size, radius) = if round { (18.0, 9.0) } else { (20.0, 0.0) };
            g.animated_cover_image(url, size, radius, key)
        }
        Some(url) if round => g.raster_image(url, 18.0, 9.0),
        Some(url) => g.raster_image(url, 20.0, 0.0),
        None => g.div(),
    };
    let tooltip = badge.text("description").unwrap_or_default();
    let cell = g.slot_glyph_button_owned(id, &arg, tooltip, image, 22.0, 4.0, None, on_click);
    let cell = g.attach_right_click_owned(cell, &arg, on_context);
    let open = MENU.lock().unwrap_or_else(|err| err.into_inner());
    if !matches!(&*open, Some((shown, None)) if *shown == arg) {
        return cell;
    }
    drop(open);
    menu(g, cell, &arg, badge)
}

fn menu(g: &Gpui, cell: Div, arg: &str, badge: &ProfileBadge) -> Div {
    g.deferred_overlay(cell, menu_items(g, arg, badge, 26.0, (24, 0.0)), Some(close_menu))
}

pub(crate) fn window_menu(parent: Div) -> Div {
    let open = MENU.lock().unwrap_or_else(|err| err.into_inner()).clone();
    let Some((arg, Some(at))) = open else { return parent };
    let Some((_, _, badge)) = find(&arg) else { return parent };
    let Some([width, _]) = card::window_size() else {
        return parent;
    };
    let [left, top] = at.map(|along| along / gpui::zoom());
    let right = width - card::CAPTIONS - left - MENU_WIDTH;
    Gpui.deferred_overlay(
        parent,
        menu_items(&Gpui, &arg, &badge, top, (8, right)),
        Some(close_menu),
    )
}

fn menu_items(g: &Gpui, arg: &str, badge: &ProfileBadge, top: f32, (side, along): (usize, f32)) -> Div {
    let mut menu = g.style(g.flex_col(g.flex(g.div())), |style| {
        style.put(style.layout.position, 1u8);
        style.px::<1>(style.layout.inset, top);
        style.px::<1>(style.layout.inset + side, along);
        style.px::<1>(style.layout.size, MENU_WIDTH);
        style.px::<4>(style.layout.padding, 6.0);
        style.px::<4>(style.layout.corner_radii, 8.0);
        style.background(MENU_BACKGROUND);
        style.border();
    });
    for (field, label, icon, copy) in [
        ("description", "Copy Badge Name", "icons/Copy.svg", "name"),
        ("iconSrc", "Copy Badge Image Link", "icons/Link.svg", "link"),
    ] {
        if badge.text(field).is_none() {
            continue;
        }
        let item = g.style(g.flex(g.div()), |style| {
            style.px::<4>(style.layout.padding, 8.0);
            style.px::<2>(style.layout.gap, 8.0);
            style.put(style.layout.align_items, 4u8);
            style.px::<4>(style.layout.corner_radii, 4.0);
        });
        let item = g.hover_background(item, MENU_HOVER);
        let item = g.attach_left_click_owned(item, &format!("{arg}\x1f{copy}"), on_copy);
        let item = g.child(item, g.hover_icon(icon, 16.0, TEXT, TEXT));
        menu = g.child(menu, g.child(item, g.text(label, 14.0, 500.0, TEXT)));
    }
    menu
}

fn parse_arg(arg: &str) -> Option<(u64, &str, usize)> {
    let mut parts = arg.split('\x1f');
    let user = parts.next()?.parse().ok()?;
    let guild = parts.next()?;
    let index = parts.next()?.parse().ok()?;
    parts.next().is_none().then_some((user, guild, index))
}

fn find(arg: &str) -> Option<(u64, String, ProfileBadge)> {
    let (user, guild, index) = parse_arg(arg)?;
    let guild = guild.to_owned();
    let badge = badges::for_profile(&user.to_string(), &guild).into_iter().nth(index)?;
    Some((user, guild, badge))
}

fn dispatch(user: u64, guild: String, badge: &ProfileBadge, context: bool) {
    if let Source::Plugin { owner, key, index } = &badge.source {
        let ([x, y], detail, modifiers) = gpui::LAST_PRESS
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .unwrap_or_default();
        crate::bridge::dispatch_event(
            "equicord:badge-click",
            json!({
                "owner": owner,
                "key": key,
                "index": index,
                "userId": user.to_string(),
                "guildId": guild,
                "context": context,
                "event": {
                    "type": if context { "contextmenu" } else { "click" },
                    "clientX": x,
                    "clientY": y,
                    "button": if context { 2 } else { 0 },
                    "detail": detail,
                    "ctrlKey": modifiers & 1 != 0,
                    "altKey": modifiers & 2 != 0,
                    "shiftKey": modifiers & 4 != 0,
                    "metaKey": modifiers & 8 != 0,
                },
            }),
        );
    }
}

pub(super) fn on_click(arg: &str) {
    let Some((user, guild, badge)) = find(arg) else {
        return;
    };
    if let Some(link) = badge.text("link") {
        let _ = natives::call("openExternal", &json!([link]));
    }
    match badge.source {
        Source::Contributor => {
            MODAL_USER.store(user, Ordering::Relaxed);
            let name = display_name(user);
            let _ = gpui::open_custom_view_modal(name, MODAL_SIZE_LG, contributor_modal);
        }
        Source::EquicordDonor if badge.text("description") == Some(TRANSLATOR) => {
            let _ = gpui::open_custom_view_modal(TRANSLATOR, MODAL_SIZE_SM, translator_modal);
        }
        Source::EquicordDonor | Source::VencordDonor => {
            let _ = gpui::open_custom_view_modal("Kittycord Donor", MODAL_SIZE_SM, donor_modal);
        }
        Source::Plugin { .. } => dispatch(user, guild, &badge, false),
    }
}

fn on_context(arg: &str, app: *mut c_void) {
    if opens_menu(arg, None) {
        Gpui::notify_current_view(app);
    }
}

pub(super) fn opens_menu(arg: &str, at: Option<[f32; 2]>) -> bool {
    let Some((user, guild, badge)) = find(arg) else {
        return false;
    };
    match &badge.source {
        Source::Plugin { .. } if badge.text("contextMenu") != Some("copy") => {
            dispatch(user, guild, &badge, true);
            false
        }
        Source::Contributor => false,
        _ => {
            *MENU.lock().unwrap_or_else(|err| err.into_inner()) = Some((arg.to_owned(), at));
            true
        }
    }
}

fn close_menu(app: *mut c_void) {
    let closed = MENU.lock().unwrap_or_else(|err| err.into_inner()).take();
    match closed {
        Some((_, Some(_))) => card::redraw(),
        Some(_) => Gpui::notify_current_view(app),
        None => {}
    }
}

fn on_copy(arg: &str, app: *mut c_void) {
    let Some((badge_arg, copy)) = arg.rsplit_once('\x1f') else {
        return;
    };
    let field = if copy == "name" { "description" } else { "iconSrc" };
    if let Some(text) = find(badge_arg).and_then(|(_, _, badge)| badge.text(field).map(str::to_owned))
        && natives::call("copyToClipboard", &json!([text])).is_ok()
    {
        let _ = natives::call("showToast", &json!(["Copied to clipboard!", "success"]));
    }
    close_menu(app);
}

fn display_name(user: u64) -> String {
    #[cfg(any(windows, target_os = "macos"))]
    if let Some(name) = crate::api::users::get(user)
        .as_ref()
        .and_then(|found| found["username"].as_str())
        .filter(|name| !name.is_empty())
    {
        return name.to_owned();
    }
    let author = plugins::all()
        .into_iter()
        .flat_map(|plugin| plugin.authors)
        .find(|author| author.id == user)
        .map(|author| author.name);
    author.map_or_else(|| user.to_string(), str::to_owned)
}

fn open_link(url: &'static str) {
    let _ = natives::call("openExternal", &json!([url]));
}

fn centered(g: &Gpui, gap: f32) -> Div {
    g.style(g.flex(g.div()), |style| {
        style.width(1.0);
        style.put(style.layout.align_items, 4u8);
        style.put(style.layout.justify_content, 4u8);
        style.px::<2>(style.layout.gap, gap);
    })
}

fn special_modal(
    g: &Gpui,
    images: &[(&'static str, f32)],
    lines: &[&'static str],
    button: &'static str,
    click: fn(),
) -> Div {
    let pictures = images.iter().fold(centered(g, 16.0), |row, &(url, size)| {
        g.child(row, g.raster_image(url, size, 0.0))
    });
    let text = lines.iter().fold(g.stack(12.0), |text, &line| {
        g.child(text, g.text(line, 16.0, 0.0, TEXT))
    });
    let body = g.child(g.child(g.stack(16.0), pictures), text);
    g.child(body, g.button(centered(g, 0.0), button, 0, click))
}

fn donor_modal(g: &Gpui, _: &str) -> Div {
    let images = [(DONOR_EMOJIS[0], 64.0), (DONOR_EMOJIS[1], 64.0)];
    special_modal(
        g,
        &images,
        &[
            "This badge is a special perk for Kittycord donors.",
            "Thank you for supporting Kittycord!",
        ],
        "Close",
        || {},
    )
}

fn translator_modal(g: &Gpui, _: &str) -> Div {
    special_modal(
        g,
        &[],
        &["Awarded to contributors who expand Kittycord's language support by translating content for the community."],
        "Close",
        || {},
    )
}

fn directory_detail(g: &Gpui, arg: &str) -> Option<Div> {
    let (user, _, badge) = find(arg)?;
    let own = badges::recognition::user() == Some(user);
    match badge.source {
        Source::Contributor => {
            let authored = authored_plugins(user);
            let count = authored.len();
            let (before, after) = match (own, count) {
                (true, 0) => (
                    "You have not made any plugins yet. You likely",
                    "in other ways!".to_owned(),
                ),
                (false, 0) => (
                    "This person has not made any plugins. They likely",
                    "in other ways!".to_owned(),
                ),
                (own, _) => (
                    if own { "You have" } else { "This person has" },
                    format!("to {count} {}!", if count == 1 { "plugin" } else { "plugins" }),
                ),
            };
            let summary = [
                (before, None),
                ("contributed", Some(crate::branding::GITHUB)),
                (after.as_str(), None),
            ];
            let section = g.child(g.stack(12.0), g.rich_text(&summary, 14.0, LINK, open_link));
            Some(g.child(section, plugin_cards_column(g, &authored)))
        }
        Source::EquicordDonor if badge.text("description") == Some(TRANSLATOR) => {
            let (subtitle, description) = if own {
                (
                    "Thank you for translating!",
                    "Awarded for helping expand Kittycord's language support.",
                )
            } else {
                (
                    "This user is a Kittycord translator!",
                    "Awarded to contributors who expand Kittycord's language support by translating content for the community.",
                )
            };
            let card = g.recognition_card(artwork::CONTRIBUTIONS, artwork::VENCORD_EMOJI, 138.0, EQUICORD_CARD);
            let card = g.child(card, g.card_text(subtitle, 16.0, true, false));
            Some(g.child(card, g.card_text(description, 14.0, false, false)))
        }
        Source::EquicordDonor | Source::VencordDonor => {
            let (subtitle, description) = if own {
                ("Thank you for donating!", "Thank you for supporting Kittycord!")
            } else {
                (
                    "This user is a Kittycord donor!",
                    "This badge is a special perk for Kittycord donors.",
                )
            };
            let card = g.recognition_card(artwork::CONTRIBUTIONS, artwork::VENCORD_EMOJI, 138.0, EQUICORD_CARD);
            let card = g.child(card, g.card_text(subtitle, 16.0, true, false));
            let card = g.child(card, g.card_text(description, 14.0, false, false));
            let invite: fn() = equicord::invite;
            let buttons = [("Invite\u{2002}\u{2003}", "icons/LinkExternalSmall.svg", 37.0, invite)];
            Some(g.child(card, g.action_row(false, None, &buttons)))
        }
        Source::Plugin { .. } => None,
    }
}

fn authored_plugins(user: u64) -> Vec<&'static plugins::Plugin> {
    let mut authored: Vec<_> = plugins::all()
        .into_iter()
        .filter(|plugin| !plugin.name.ends_with("API") && plugin.authors.iter().any(|author| author.id == user))
        .collect();
    authored.sort_by_key(|plugin| plugin.required);
    authored
}

fn contributor_modal(g: &Gpui, name: &str) -> Div {
    let user = MODAL_USER.load(Ordering::Relaxed);
    let authored = authored_plugins(user);
    let mut header = g.style(g.flex(g.div()), |style| {
        style.put(style.layout.align_items, 4u8);
        style.px::<2>(style.layout.gap, 12.0);
    });
    if let Some(avatar) = g.native_avatar(user, name, 4) {
        header = g.child(header, avatar);
    }
    header = g.child(header, g.text(name, 20.0, 700.0, TEXT));
    let (before, after) = match authored.len() {
        0 => (
            format!("{name} has not made any plugins. They likely"),
            "in other ways!".to_owned(),
        ),
        count => (
            format!("{name} has"),
            format!("to {count} {}!", if count == 1 { "plugin" } else { "plugins" }),
        ),
    };
    let summary = [
        (before.as_str(), None),
        ("contributed", Some(crate::branding::GITHUB)),
        (after.as_str(), None),
    ];
    let body = g.child(
        g.child(g.stack(16.0), header),
        g.rich_text(&summary, 14.0, LINK, open_link),
    );
    authored
        .chunks(CARDS_PER_GRID)
        .fold(body, |body, plugins| g.child(body, plugin_cards_grid(g, plugins, 0.0)))
}

pub fn refresh() {
    let _ = crate::plugin_api::notifications::on_app(Gpui::notify_current_view);
}

pub fn install(image: &Image) -> String {
    if let Err(err) = directory::install(image) {
        crate::log(&format!("badges: {err}"));
    }
    if let Err(err) = full_profile::install(image) {
        crate::log(&format!("badges: {err}"));
    }
    let row = match locate(image) {
        Ok(found) => found,
        Err(err) => return format!("badges: {err}"),
    };
    if let Err(refusal) = hookable(image, &row) {
        return refusal;
    }
    if let Some(items) = row.items {
        #[cfg(target_arch = "aarch64")]
        let detour = eq_badge_items_entry as *const () as usize;
        #[cfg(target_arch = "x86_64")]
        let detour = items_detour as *const () as usize;
        RESERVE.store(items.reserve, Ordering::Relaxed);
        // SAFETY: items.build is the one function that draws the popout badges, and the detour forwards every
        // argument the check counted.
        if let Err(err) = unsafe { crate::utils::hook::Hook::install(items.build, detour, &ITEMS_TRAMP) } {
            return format!("badges: hook at {:#x} failed: {err}", items.build - image.base);
        }
        if let Some(target) = items.image
            && let Some(animated) = image_animated_flag(image, target)
        {
            IMAGE_ANIMATED.store(animated, Ordering::Relaxed);
            // SAFETY: the target takes the seven words the detour passes on and returns the node's box.
            let hook =
                unsafe { crate::utils::hook::Hook::install(target, image_detour as *const () as usize, &IMAGE_TRAMP) };
            if let Err(err) = hook {
                crate::log(&format!("badges: animated and styled grid images unavailable: {err}"));
            }
        }
    }
    #[cfg(target_arch = "aarch64")]
    let detour = eq_badge_row_entry as *const () as usize;
    #[cfg(target_arch = "x86_64")]
    let detour = row_detour as *const () as usize;
    USER_OFFSET.store(row.user_offset, Ordering::Relaxed);
    // SAFETY: row.builder was found by its strings and returns its Option<AnyElement> through the sret, and the
    // detour forwards every argument the check counted.
    match unsafe { crate::utils::hook::Hook::install(row.builder, detour, &ROW_TRAMP) } {
        Ok(_) => format!(
            "badges: hooked the badge row at {:#x}, user at profile {:#x}{}",
            row.builder - image.base,
            row.user_offset,
            row.items
                .map(|items| format!(", items at {:#x}", items.build - image.base))
                .unwrap_or_default()
        ),
        Err(err) => format!("badges: hook at {:#x} failed: {err}", row.builder - image.base),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Offset, Pins};

    const PRISM: u64 = 390_884_143_749_136_386;
    const NOBODY: u64 = 1;

    #[test]
    fn a_profile_keeps_its_slot_while_it_is_shown() {
        let mut profiles = Profiles::new();
        let prism = profiles.slot(PRISM, "");
        for user in 2..100_000 {
            profiles.slot(user, "");
            assert_eq!(profiles.slot(PRISM, ""), prism);
        }
        assert_eq!(profiles.slots.len(), MOST_PROFILES);
        assert_eq!((profiles.slots[prism].0, profiles.slots[prism].1.as_str()), (PRISM, ""));
    }

    #[test]
    fn the_profile_built_longest_ago_gives_up_its_slot() {
        let mut profiles = Profiles::new();
        let nobody = profiles.slot(NOBODY, "");
        let prism = profiles.slot(PRISM, "");
        let in_guild = profiles.slot(PRISM, "1");
        assert_ne!(prism, in_guild);
        for user in 2..MOST_PROFILES as u64 - 1 {
            profiles.slot(user, "");
        }
        profiles.slot(NOBODY, "");
        let newcomer = profiles.slot(u64::MAX, "");
        assert_eq!(newcomer, prism);
        assert_eq!(
            (profiles.slots[nobody].0, profiles.slots[nobody].1.as_str()),
            (NOBODY, "")
        );
        assert_eq!(
            (profiles.slots[newcomer].0, profiles.slots[newcomer].1.as_str()),
            (u64::MAX, "")
        );
    }

    #[test]
    fn an_injected_badge_tooltip_shows_its_name_label_and_unlock_date() {
        let _guard = crate::api::settings_model::tests::LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let badge = json!({
            "id": "duck",
            "style": "round",
            "iconSrc": "https://test/a.png",
            "description": "A duck",
            "name": "Duck",
            "infoLabel": "Kittycord",
            "obtainedAt": "2025-12-03T10:00:00Z",
            "rarity": 5,
        });
        badges::register("TooltipPlugin", &json!({ "key": 1, "badge": badge })).unwrap();
        let mut items = vec![0u64; ITEM_SIZE / 8];
        let mut images = [0usize; 3];
        let mut item_list = RawVec {
            capacity: 1,
            data: items.as_mut_ptr().cast(),
            len: 0,
        };
        let mut image_list = RawVec {
            capacity: 1,
            data: images.as_mut_ptr().cast(),
            len: 0,
        };
        PROFILE.set(Some((PRISM, String::new())));
        eq_badge_items_pre(&mut item_list, &mut image_list);
        badges::clear_owner("TooltipPlugin");
        assert_eq!(item_list.len, 1);
        ROUND_IMAGES.with_borrow_mut(|round| {
            assert_eq!(round.remove(&images).as_deref(), Some("https://test/a.png"));
        });
        // SAFETY: the item was just filled with inline text at these fields.
        let text = |field: usize| unsafe {
            SharedString::bytes_at(items.as_ptr().cast::<u8>().add(field), 64).map(|bytes| bytes.to_vec())
        };
        assert_eq!(text(TOOLTIP_TITLE), Ok(b"Duck".to_vec()));
        assert_eq!(text(TOOLTIP_HEADER), Ok(b"Kittycord".to_vec()));
        assert_eq!(text(TOOLTIP_INFO), Ok(b"Unlocked on Dec 3, 2025".to_vec()));
    }

    #[test]
    fn a_badge_item_frees_its_own_argument_when_phoenix_drops_it() {
        let [text, len] = leaked_text::leak(&badge_arg(PRISM, "", 0));
        let mut data = [text, len];
        // SAFETY: the data is a live leaked argument, as in the items we build.
        assert_eq!(unsafe { item_arg(&data) }, "390884143749136386\x1f\x1f0");
        leaked_text::take_freed();
        let drop = CLICK.drop.unwrap();
        // SAFETY: Phoenix drops the closure data of an item once, as here.
        unsafe { drop((&raw mut data).cast()) };
        assert_eq!(leaked_text::take_freed(), [[text, len]]);
    }

    #[test]
    fn a_badge_click_names_its_own_profile_after_the_slot_is_reused() {
        let mut profiles = Profiles::new();
        let slot = profiles.slot(PRISM, "1");
        let mut memory = [0usize; 4];
        // SAFETY: `memory` is 32 bytes aligned to 8.
        let closure = unsafe { item_closure(memory.as_mut_ptr().cast(), &badge_arg(PRISM, "1", 2)) };
        for user in 2..=MOST_PROFILES as u64 + 1 {
            profiles.slot(user, "");
        }
        assert_eq!(profiles.builds, MOST_PROFILES as u64 + 1);
        assert_ne!(profiles.slots[slot].0, PRISM);
        // SAFETY: the closure data is the badge argument `item_closure` leaked.
        let data = unsafe { closure.cast::<[usize; 2]>().add(1) };
        // SAFETY: the data holds a live leaked argument.
        assert_eq!(parse_arg(unsafe { item_arg(data) }), Some((PRISM, "1", 2)));
        // SAFETY: freed once, as Phoenix drops the closure.
        unsafe { drop_item_arg(data.cast()) };
        assert_eq!(parse_arg(&badge_arg(NOBODY, "", 0)), Some((NOBODY, "", 0)));
        assert_eq!(parse_arg(&format!("{}\x1fname", badge_arg(PRISM, "1", 2))), None);
        assert_eq!(parse_arg("badge\x1f3\x1f0"), None);
    }

    #[test]
    fn locates_the_badge_row_and_its_profile_user() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let row = locate(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let mut pins = Pins::open(&image, "badges");
            pins.address("row", row.builder);
            pins.pin("user_offset", Offset(row.user_offset));
            if let Some(items) = row.items {
                pins.address("items", items.build);
                pins.address("reserve", items.reserve);
                let builder = items
                    .image
                    .unwrap_or_else(|| panic!("{variable}: missing badge image builder"));
                pins.address("image", builder);
                pins.pin(
                    "animated_offset",
                    Offset(
                        image_animated_flag(&image, builder)
                            .unwrap_or_else(|| panic!("{variable}: missing badge animation flag")),
                    ),
                );
                if !image.arm64 {
                    assert_eq!(
                        crate::utils::arguments::forwards(&image, items.build, 6),
                        Ok(()),
                        "{variable}"
                    );
                }
            }
            if !image.arm64 {
                assert_eq!(
                    crate::utils::arguments::forwards(&image, row.builder, 7),
                    Ok(()),
                    "{variable}"
                );
            }
        }
    }
}
