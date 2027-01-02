use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::ControlFlow;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};

use crate::patches::locate::functions_referencing;
use crate::plugin_api::badges::{self, ProfileBadge, row};
use crate::utils::arm64::{self, Ins};
use crate::utils::flow;
use crate::utils::image::{Arm64Jumps, Callees, Image};
use crate::utils::ops::{self, Op};

const SELECT_ARGUMENTS: usize = 4;
const DETAIL_ARGUMENTS: usize = 7;
const ICON_ARGUMENTS: usize = 3;
const LEAST_SHARED: usize = 7;
const LARGEST_LOOP: usize = 0x200;
const PANEL_BADGES: usize = 0x20;
const PANEL_LOADING: usize = 0x28;
const JSON_DEPTH: u64 = 128;
const MOST_BADGE_SIZE: usize = 0x1000;
const MOST_NATIVE: usize = 4096;
// Discord numbers its badges from the bottom of the u32 range.
const FIRST_ID: u32 = 0xeec0_0000;

static SELECT_TRAMP: AtomicUsize = AtomicUsize::new(0);
static DETAIL_TRAMP: AtomicUsize = AtomicUsize::new(0);
static ICON_TRAMP: AtomicUsize = AtomicUsize::new(0);
static ANIMATE: AtomicUsize = AtomicUsize::new(0);
static DECODE: AtomicUsize = AtomicUsize::new(0);
static BADGE_SIZE: AtomicUsize = AtomicUsize::new(0);
static BADGE_ID: AtomicUsize = AtomicUsize::new(usize::MAX);
// Discord's list and our badges as JSON, with the list that holds both. An entry keeps its two lists for good, so an
// address stands for one list and the strings the copies share stay alive.
static EXTENDED: Mutex<Option<HashMap<(usize, String), usize>>> = Mutex::new(None);
static ANIMATED: Mutex<Option<HashSet<String>>> = Mutex::new(None);

thread_local! {
    static SELECTED: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// The box of an `Arc<Vec<Badge>>`.
#[repr(C)]
struct List {
    strong: AtomicUsize,
    weak: AtomicUsize,
    capacity: usize,
    data: *mut u8,
    len: usize,
}

pub struct Directory {
    pub select: usize,
    pub decode: usize,
    pub badge_size: usize,
    pub detail: usize,
    pub icon: usize,
    pub animate: usize,
}

pub fn locate(image: &Image) -> Result<Directory, String> {
    let selectors: Vec<(usize, usize)> = functions_referencing(image, b"BadgeDirectoryPanel")
        .into_iter()
        .filter_map(|function| Some((function, listed_badge_size(image, function)?)))
        .collect();
    let [(select, badge_size)] = selectors[..] else {
        return Err(format!(
            "badge directory selector not unique ({} matches)",
            selectors.len()
        ));
    };
    let mut decoders: Vec<usize> = functions_referencing(image, b"previous_acked_tier")
        .into_iter()
        .flat_map(|decoder| image.callers(decoder))
        .filter_map(|site| image.function_start(site))
        .filter(|&function| {
            image.function_bounds(function).is_some_and(|(start, end)| {
                flow::walk(image, start, end, |insn, state| match insn.op {
                    Op::Store { src, size: 1, .. } if state.operand(src) == flow::Value::Constant(JSON_DEPTH) => {
                        ControlFlow::Break(())
                    }
                    _ => ControlFlow::Continue(()),
                })
                .is_some()
            })
        })
        .collect();
    decoders.sort_unstable();
    decoders.dedup();
    let [decode] = decoders[..] else {
        return Err(format!("badge decoder not unique ({} matches)", decoders.len()));
    };
    let [detail] = Vec::from_iter(functions_referencing(image, b"badge-detail-scroller"))[..] else {
        return Err("badge detail not unique".to_owned());
    };
    let (icon, animate) = locate_icons(image, detail, badge_size)?;
    Ok(Directory {
        icon,
        animate,
        detail,
        select,
        decode,
        badge_size,
    })
}

// The detail builds an animated picture on top of a still one. The grid's own still builder makes the same calls as
// that one, and a small loop through the badges calls it.
fn locate_icons(image: &Image, detail: usize, badge_size: usize) -> Result<(usize, usize), String> {
    let mut rule = Callees::CODE_CALLS;
    rule.arm64.jumps = Arm64Jumps::Skipped;
    let calls = |function: usize| BTreeSet::from_iter(image.callees(function, rule));
    let through = |target: usize| {
        if image.arm64
            && let Some(word) = image.read(target, 4).and_then(|bytes| bytes.try_into().ok())
            && let Ins::B(dest) = arm64::decode(u32::from_le_bytes(word), target)
        {
            return dest;
        }
        target
    };
    let builder = |&at: &usize| {
        !image.arm64
            || image
                .function_bounds(at)
                .is_some_and(|(start, end)| start == at && end - start < 0x500)
    };
    let mut found = BTreeSet::new();
    for animate in calls(detail).into_iter().map(through).filter(builder) {
        let called = calls(animate);
        for still in called.iter().copied().filter(builder) {
            let shared = calls(still);
            if shared.len() < LEAST_SHARED || shared.difference(&called).count() > 1 {
                continue;
            }
            let Some(sites) = shared.iter().map(|&call| image.callers(call)).min_by_key(Vec::len) else {
                continue;
            };
            let icons = BTreeSet::from_iter(sites.into_iter().filter_map(|site| image.function_start(site)))
                .into_iter()
                .filter(|&icon| icon != still && calls(icon) == shared)
                .filter(|&icon| {
                    image
                        .callers(icon)
                        .into_iter()
                        .flat_map(|site| {
                            if through(site) == icon {
                                image.call_refs(site)
                            } else {
                                vec![site]
                            }
                        })
                        .any(|site| {
                            image.function_bounds(site).is_some_and(|(start, end)| {
                                end - start < LARGEST_LOOP
                                    && ops::code(image, start, end)
                                        .iter()
                                        .any(|insn| matches!(insn.op, Op::Add { imm, .. } if imm == badge_size as i64))
                            })
                        })
                });
            found.extend(icons.map(|icon| (icon, animate)));
        }
    }
    let [icons] = Vec::from_iter(found)[..] else {
        return Err("badge directory icon builders not unique".to_owned());
    };
    Ok(icons)
}

// The selector walks the list it returns, so it multiplies the list's length by the size of a badge and steps by it.
fn listed_badge_size(image: &Image, function: usize) -> Option<usize> {
    let (start, end) = image.function_bounds(function)?;
    let mut sizes = Vec::new();
    let mut steps = Vec::new();
    let mut badges = Vec::new();
    let mut loading = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        match insn.op {
            Op::Multiply { by, .. } => {
                if let flow::Value::Constant(size) = state.operand(by) {
                    sizes.push(size as i64);
                }
            }
            Op::Add { imm, .. } => steps.push(imm),
            Op::Store { mem, size: 8, .. } if mem.accessed() == PANEL_BADGES as i64 => badges.push(mem.base),
            Op::Store { mem, size: 1, .. } if mem.accessed() == PANEL_LOADING as i64 => loading.push(mem.base),
            _ => {}
        }
        ControlFlow::Continue(())
    });
    let size = sizes.into_iter().find(|size| steps.contains(size))? as usize;
    ((1..=MOST_BADGE_SIZE).contains(&size) && badges.iter().any(|base| loading.contains(base))).then_some(size)
}

fn directory_badge(id: u32, badge: &ProfileBadge) -> Option<Value> {
    let icon = badge.text("iconSrc")?;
    let large = badge.text("largeIconSrc").unwrap_or(icon);
    let name = badge.text("name").or(badge.text("description")).unwrap_or_default();
    Some(json!({
        "badge_id": id,
        "name": name,
        "description": badge.text("detail").or(badge.text("description")).unwrap_or(name),
        "info_label": badge.text("infoLabel").unwrap_or("Kittycord"),
        "rarity": badge.value["rarity"].as_u64().unwrap_or(1),
        "simple_icon_url": icon,
        "complex_icon_static_url": large,
        "complex_icon_animated_url": large.split(['?', '#']).next().is_some_and(|path| !path.ends_with(".svg")).then_some(large),
        "obtained_at": badge.text("obtainedAt"),
        "is_earnable": false,
        "owned": true,
        "hidden": false,
        "tiers": [],
    }))
}

/// # Safety
/// `DECODE` and `BADGE_SIZE` hold what `locate` found and `out` has room for one badge.
unsafe fn decode(badge: &str, out: *mut u8) -> bool {
    let mut decoded = [0usize; MOST_BADGE_SIZE / size_of::<usize>()];
    let (data, len) = (badge.as_ptr() as usize, badge.len());
    let reader = [data, len, 0, 0, data, len];
    // SAFETY: the caller vouches for the address, and the reader is the one Phoenix makes for a response body.
    unsafe {
        let decode: extern "C-unwind" fn(*mut usize, *const [usize; 6]) -> *mut usize =
            core::mem::transmute(sret_target!(DECODE));
        decode(decoded.as_mut_ptr(), &reader);
        if decoded[0] == usize::MAX {
            return false;
        }
        core::ptr::copy_nonoverlapping(decoded.as_ptr().cast::<u8>(), out, BADGE_SIZE.load(Ordering::Relaxed));
    }
    true
}

/// # Safety
/// `native` is a live list, and the caller gives up one reference to it for one to the list this returns.
unsafe fn extend(native: *mut List, user: u64) -> *mut List {
    let first = FIRST_ID + (row::profile_slot(user, "") * row::MOST_SHOWN_BADGES) as u32;
    let shown: Vec<Value> = badges::for_profile(&user.to_string(), "")
        .iter()
        .enumerate()
        .take(row::MOST_SHOWN_BADGES)
        .filter_map(|(index, badge)| directory_badge(first + index as u32, badge))
        .collect();
    // SAFETY: the caller hands a live list.
    let list = unsafe { &*native };
    if shown.is_empty() || list.len > MOST_NATIVE {
        return native;
    }
    let mut extended = EXTENDED.lock().unwrap_or_else(|err| err.into_inner());
    let key = (native as usize, Value::from(shown.as_slice()).to_string());
    if let Some(&held) = extended.get_or_insert_default().get(&key) {
        let held = held as *mut List;
        // SAFETY: the entry holds a reference to both, so neither count reaches zero here.
        unsafe { (*held).strong.fetch_add(1, Ordering::Relaxed) };
        list.strong.fetch_sub(1, Ordering::Release);
        return held;
    }
    ANIMATED
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get_or_insert_default()
        .extend(
            shown
                .iter()
                .filter_map(|badge| badge["complex_icon_animated_url"].as_str().map(str::to_owned)),
        );
    let size = BADGE_SIZE.load(Ordering::Relaxed);
    let mut data = vec![0usize; ((list.len + shown.len()) * size).div_ceil(size_of::<usize>())];
    let start = data.as_mut_ptr().cast::<u8>();
    let mut len = list.len;
    // SAFETY: the new list has room for every badge, and the native strings it shares are never freed because the
    // entry keeps the reference the caller gave up.
    unsafe {
        core::ptr::copy_nonoverlapping(list.data, start, list.len * size);
        for badge in &shown {
            let slot = start.add(len * size);
            if decode(&badge.to_string(), slot) {
                len += 1;
                let id = badge["badge_id"].as_u64().unwrap_or_default() as u32;
                if let Some(at) = (0..size / 4).position(|word| slot.cast::<u32>().add(word).read() == id) {
                    BADGE_ID.store(at * 4, Ordering::Relaxed);
                }
            } else {
                crate::log("badges: Phoenix refused a badge for the directory");
            }
        }
    }
    let list = Box::into_raw(Box::new(List {
        strong: AtomicUsize::new(2),
        weak: AtomicUsize::new(1),
        capacity: len,
        data: Vec::leak(data).as_mut_ptr().cast(),
        len,
    }));
    extended.get_or_insert_default().insert(key, list as usize);
    list
}

type Select = extern "C-unwind" fn(*mut u8, usize, *const u64, usize) -> *mut u8;

extern "C-unwind" fn select_detour(out: *mut u8, state: usize, user: *const u64, app: usize) -> *mut u8 {
    // SAFETY: set before the entry is patched, and the selector starts by reading the user it is given.
    let (original, id) = unsafe {
        (
            core::mem::transmute::<usize, Select>(sret_target!(SELECT_TRAMP)),
            user.read(),
        )
    };
    let panel = original(out, state, user, app);
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the selector just wrote the panel, whose list is null until Discord answers.
        unsafe {
            let badges = out.add(PANEL_BADGES).cast::<*mut List>();
            let native = badges.read();
            if !native.is_null() {
                badges.write(extend(native, id));
            }
        }
    }));
    panel
}

type Icon = extern "C-unwind" fn(usize, *const u8, usize, f32) -> usize;

extern "C-unwind" fn icon_detour(out: usize, url: *const u8, len: usize, size: f32) -> usize {
    let ours = catch_unwind(|| {
        // SAFETY: the builder copies the address it is given from these bytes.
        let url = unsafe { core::slice::from_raw_parts(url, len) };
        let animated = ANIMATED.lock().unwrap_or_else(|err| err.into_inner());
        animated
            .as_ref()
            .zip(core::str::from_utf8(url).ok())
            .is_some_and(|(animated, url)| animated.contains(url))
    });
    if ours.unwrap_or_default() {
        // SAFETY: `locate` found the builder the detail calls with these arguments.
        let animate: extern "C-unwind" fn(usize, *const u8, usize, bool, f32) -> usize =
            unsafe { core::mem::transmute(sret_target!(ANIMATE)) };
        return animate(out, url, len, true, size);
    }
    // SAFETY: set before the entry is patched.
    let original: Icon = unsafe { core::mem::transmute(sret_target!(ICON_TRAMP)) };
    original(out, url, len, size)
}

type Detail = extern "C-unwind" fn(usize, usize, *const u8, usize, usize, usize, usize) -> usize;

extern "C-unwind" fn detail_detour(
    out: usize,
    view: usize,
    badge: *const u8,
    owner: usize,
    progress: usize,
    window: usize,
    app: usize,
) -> usize {
    let at = BADGE_ID.load(Ordering::Relaxed);
    // SAFETY: the detail starts by reading the badge it is given, and the offset is inside one.
    let id = (at != usize::MAX).then(|| unsafe { badge.add(at).cast::<u32>().read() });
    let ours = id.and_then(|id| id.checked_sub(FIRST_ID)).map(|index| index as usize);
    let arg = ours.and_then(|index| row::slot_arg(index / row::MOST_SHOWN_BADGES, index % row::MOST_SHOWN_BADGES));
    SELECTED.set(arg);
    // SAFETY: set before the entry is patched.
    let original: Detail = unsafe { core::mem::transmute(sret_target!(DETAIL_TRAMP)) };
    original(out, view, badge, owner, progress, window, app)
}

pub(super) fn selected() -> Option<String> {
    SELECTED.with_borrow(Clone::clone)
}

pub fn installed() -> bool {
    SELECT_TRAMP.load(Ordering::Relaxed) != 0
}

pub fn install(image: &Image) -> Result<(), String> {
    let directory = locate(image)?;
    crate::utils::arguments::forwards(image, directory.select, SELECT_ARGUMENTS)
        .map_err(|refusal| refusal.describe("badge directory selector"))?;
    crate::utils::arguments::forwards(image, directory.detail, DETAIL_ARGUMENTS)
        .map_err(|refusal| refusal.describe("badge detail"))?;
    crate::utils::arguments::forwards(image, directory.icon, ICON_ARGUMENTS)
        .map_err(|refusal| refusal.describe("badge directory icon"))?;
    ANIMATE.store(directory.animate, Ordering::Relaxed);
    DECODE.store(directory.decode, Ordering::Relaxed);
    BADGE_SIZE.store(directory.badge_size, Ordering::Relaxed);
    // SAFETY: the detour forwards the three arguments the check counted and the size, and returns what a builder returns.
    unsafe { crate::utils::hook::Hook::install(directory.icon, sret_entry!(icon_detour), &ICON_TRAMP) }
        .map_err(|err| format!("badge directory icon hook failed: {err}"))?;
    // SAFETY: the detour forwards the seven arguments the check counted and returns what the detail returns.
    unsafe { crate::utils::hook::Hook::install(directory.detail, sret_entry!(detail_detour), &DETAIL_TRAMP) }
        .map_err(|err| format!("badge detail hook failed: {err}"))?;
    // SAFETY: the detour forwards the four arguments the check counted and returns the panel the selector wrote.
    unsafe { crate::utils::hook::Hook::install(directory.select, sret_entry!(select_detour), &SELECT_TRAMP) }
        .map(drop)
        .map_err(|err| format!("badge directory hook failed: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Pins, Size};

    #[test]
    fn locates_the_badge_directory() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let directory = locate(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let mut pins = Pins::open(&image, "badge_directory");
            pins.address("select", directory.select);
            pins.address("decode", directory.decode);
            pins.pin("badge_size", Size(directory.badge_size));
            pins.address("detail", directory.detail);
            pins.address("icon", directory.icon);
            pins.address("animate", directory.animate);
            for (target, count) in [
                (directory.select, SELECT_ARGUMENTS),
                (directory.detail, DETAIL_ARGUMENTS),
                (directory.icon, ICON_ARGUMENTS),
            ] {
                assert_eq!(
                    crate::utils::arguments::forwards(&image, target, count),
                    Ok(()),
                    "{variable}"
                );
            }
        }
    }
}
