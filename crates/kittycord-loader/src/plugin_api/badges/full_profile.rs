use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::row;
use crate::api::SharedString;
use crate::components::gpui;
use crate::plugin_api::badges::{self, ProfileBadge};
use crate::plugin_api::notifications::card;
use crate::utils::arguments;
use crate::utils::flow::{self, Value};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};
use crate::utils::ops::Op;

const RENDER_ARGUMENTS: usize = 2;
const CELLS_ARGUMENTS: usize = 2;
const PRESS_ARGUMENTS: usize = 3;
const ITEM_SIZE: usize = 0x1d8;
const ITEM_LABEL: usize = 0x18;
const ITEM_LINK: usize = 0x48;
const ITEM_ICON: usize = 0x80;
const TOOLTIP_SIZE: usize = 0xb0;
const TOOLTIP_HEADER: usize = 0x00;
const TOOLTIP_INFO: usize = 0x18;
const TOOLTIP_TITLE: usize = 0x60;
const TOOLTIP_IMAGE: usize = 0x78;
const TOOLTIP_LABEL: usize = 0x90;
const TOOLTIP_TAG: usize = 0xa9;
const CELL_SIZE: usize = 0xf8;
const CELL_INDEX: usize = 0x08;
const CELL_ICON: usize = 0x48;
const CELL_HOVER: usize = 0xd8;
const CLOSURE_DATA: usize = 2;
const MOST_NATIVE: usize = 1024;
// Above every index of a native badge. The profile's slot and the badge's place follow in the low bits.
const FIRST_INDEX: usize = 1 << 32;
const CELL_REACH: f32 = 24.0;

static RENDER_TRAMP: AtomicUsize = AtomicUsize::new(0);
static CELLS_TRAMP: AtomicUsize = AtomicUsize::new(0);
static PRESS_TRAMP: AtomicUsize = AtomicUsize::new(0);
static USER_OFFSET: AtomicUsize = AtomicUsize::new(0);
// Phoenix's hover vtable with our call in it, and the call it had.
static HOVER_CALL: AtomicUsize = AtomicUsize::new(0);
static HOVER: OnceLock<HoverVtable> = OnceLock::new();

thread_local! {
    static PROFILE: RefCell<Option<(u64, String)>> = const { RefCell::new(None) };
    static MOUSE: Cell<[f32; 2]> = const { Cell::new([0.0; 2]) };
    // The badge under the mouse and where the mouse entered it.
    static HOVERED: Cell<Option<(usize, [f32; 2])>> = const { Cell::new(None) };
}

type Hover = extern "C-unwind" fn(*mut u8, *const usize, u8) -> *mut u8;

#[repr(C)]
#[derive(Clone, Copy)]
struct HoverVtable {
    drop: usize,
    size: usize,
    align: usize,
    call_once: usize,
    call_mut: usize,
    call: usize,
}

#[repr(C)]
struct Cells {
    capacity: usize,
    data: *mut u8,
    len: usize,
}

#[repr(C)]
struct Badges {
    start: *const u8,
    end: *const u8,
    index: usize,
    tooltips: *const u8,
    tooltip_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FullProfile {
    pub render: usize,
    pub cells: usize,
    pub press: usize,
    pub user_offset: usize,
}

pub fn locate(image: &Image) -> Result<FullProfile, String> {
    let only = |name: &str, found: Vec<usize>| match found[..] {
        [one] => Ok(one),
        _ => Err(format!("{name} not unique ({} matches)", found.len())),
    };
    let render = only("full profile", row::functions_referencing(image, b"fp-card-column"))?;
    let (start, end) = image.function_bounds(render).ok_or("the full profile has no bounds")?;
    let view_field = |mem, state: &flow::State| match state.load(mem, 0, 8) {
        Value::Loaded {
            from: flow::Holder::Argument(0),
            offset: offset @ 0x80..0x1000,
            ..
        } => Some(offset as usize),
        _ => None,
    };
    let user_offset = flow::walk(image, start, end.min(start + 0x100), |insn, state| match insn.op {
        Op::Load { mem, size: 8, .. } => view_field(mem, state).map_or(ControlFlow::Continue(()), ControlFlow::Break),
        _ => ControlFlow::Continue(()),
    })
    .ok_or("the full profile reads no user")?;

    let multiplies = |function: usize, by: usize| {
        image.function_bounds(function).is_some_and(|(start, end)| {
            flow::walk(image, start, end, |insn, state| match insn.op {
                Op::Multiply { by: factor, .. } if state.operand(factor) == Value::Constant(by as u64) => {
                    ControlFlow::Break(())
                }
                _ => ControlFlow::Continue(()),
            })
            .is_some()
        })
    };
    let overflow = row::functions_referencing(image, b"PROFILE_USER_BADGES_OVERFLOW_COUNT");
    let mut cells: Vec<usize> = row::functions_referencing(image, b"full-profile-badges")
        .into_iter()
        .flat_map(|function| image.callees(function, Callees::CODE_CALLS))
        .filter(|builder| overflow.contains(builder))
        .flat_map(|builder| image.callees(builder, Callees::CODE_CALLS))
        .filter(|&mapper| {
            image
                .callees(mapper, Callees::CODE_CALLS)
                .into_iter()
                .chain([mapper])
                .any(|function| [TOOLTIP_SIZE, CELL_SIZE].iter().all(|&size| multiplies(function, size)))
        })
        .collect();
    cells.sort_unstable();
    cells.dedup();
    let cells = only("full profile badge cells", cells)?;

    let pressed: Vec<usize> = image
        .find(b"user-popout-badge-press:")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .collect();
    let pressed = only("full profile badge press", pressed)?;
    let (_, end) = image
        .function_bounds(pressed)
        .ok_or("the full profile badge press has no bounds")?;
    let press = image
        .calls_in(pressed, end)
        .into_iter()
        .map(|(_, target)| target)
        .find(|&target| {
            image.function_bounds(target).is_some_and(|(start, end)| {
                flow::walk(image, start, end, |insn, state| match insn.op {
                    Op::Load { mem, size: 8, .. } if view_field(mem, state) == Some(user_offset) => {
                        ControlFlow::Break(())
                    }
                    _ => ControlFlow::Continue(()),
                })
                .is_some()
            })
        })
        .ok_or("full profile badge press not found")?;
    Ok(FullProfile {
        render,
        cells,
        press,
        user_offset,
    })
}

fn tooltip(badge: &ProfileBadge, icon: &str) -> [[usize; 3]; 7] {
    let mut fields = [[0xffusize, 0, 0]; 7];
    let label = badge.text("description").unwrap_or_default();
    for (field, text) in [
        (TOOLTIP_HEADER, badge.text("infoLabel")),
        (TOOLTIP_INFO, row::tooltip_info(badge).as_deref()),
        (TOOLTIP_TITLE, Some(badge.text("name").unwrap_or(label))),
        (TOOLTIP_IMAGE, Some(badge.text("largeIconSrc").unwrap_or(icon))),
        (TOOLTIP_LABEL, Some(label)),
    ] {
        if let Some(text) = text {
            // SAFETY: a SharedString is three words.
            fields[field / 0x18] =
                unsafe { core::mem::transmute::<SharedString, [usize; 3]>(SharedString::owned(text)) };
        }
    }
    fields
}

type BuildCells = extern "C-unwind" fn(*mut Cells, *mut Badges) -> *mut Cells;

/// # Safety
/// The arguments are the ones Phoenix gave the function behind `original`.
unsafe fn build_cells(out: *mut Cells, native: *mut Badges, original: BuildCells) -> Option<*mut Cells> {
    let (user, guild) = PROFILE.with_borrow(Clone::clone)?;
    // SAFETY: the caller hands Phoenix's own iterator.
    let given = unsafe { &*native };
    let count = (given.end as usize - given.start as usize) / ITEM_SIZE;
    if given.index != 0 || count > MOST_NATIVE {
        return None;
    }
    let all = badges::for_profile(&user.to_string(), &guild);
    let shown: Vec<_> = all
        .iter()
        .enumerate()
        .take(row::MOST_SHOWN_BADGES)
        .filter_map(|(index, badge)| Some((index, badge, badge.text("iconSrc")?)))
        .collect();
    if shown.is_empty() {
        return None;
    }
    let first = FIRST_INDEX + row::profile_slot(user, &guild) * row::MOST_SHOWN_BADGES;
    let before = row::shown_before_native(shown.iter().map(|&(_, badge, _)| badge));
    let total = count + shown.len();
    let mut items = vec![0usize; total * ITEM_SIZE / 8];
    let mut tooltips = vec![0usize; total * TOOLTIP_SIZE / 8];
    let place = |ours: usize| if ours < before { ours } else { ours + count };
    let mut owned = Vec::new();
    // SAFETY: Phoenix reads the items and tooltips by reference and clones what a cell keeps, so the native ones can
    // be lent to it as plain copies. Both lists have room for every badge.
    let cells = unsafe {
        let (item_data, tooltip_data) = (items.as_mut_ptr().cast::<u8>(), tooltips.as_mut_ptr().cast::<u8>());
        core::ptr::copy_nonoverlapping(given.start, item_data.add(before * ITEM_SIZE), count * ITEM_SIZE);
        core::ptr::copy_nonoverlapping(
            given.tooltips,
            tooltip_data.add(before * TOOLTIP_SIZE),
            count.min(given.tooltip_count) * TOOLTIP_SIZE,
        );
        for missing in given.tooltip_count..count {
            tooltip_data
                .add((before + missing) * TOOLTIP_SIZE + TOOLTIP_TAG)
                .write(0xff);
        }
        for (ours, &(_, badge, icon)) in shown.iter().enumerate() {
            let item = item_data.add(place(ours) * ITEM_SIZE);
            for (field, text) in [
                (ITEM_LABEL, badge.text("description").unwrap_or_default()),
                (ITEM_ICON, icon),
            ] {
                item.add(field)
                    .cast::<[usize; 3]>()
                    .write([text.len(), text.as_ptr() as usize, text.len()]);
            }
            item.add(ITEM_LINK).cast::<usize>().write(usize::MAX);
            let fields = tooltip(badge, icon);
            tooltip_data
                .add(place(ours) * TOOLTIP_SIZE)
                .cast::<[[usize; 3]; 7]>()
                .write(fields);
            owned.extend(fields);
        }
        original(
            out,
            &mut Badges {
                start: item_data,
                end: item_data.add(total * ITEM_SIZE),
                index: 0,
                tooltips: tooltip_data,
                tooltip_count: total,
            },
        );
        for field in owned {
            SharedString::release_copy(field);
        }
        &*out
    };
    for at in 0..cells.len {
        let ours = match at {
            at if at < before => Some(at),
            at if at >= before + count => Some(at - count),
            _ => None,
        };
        // SAFETY: Phoenix just filled the cells, each with a hover closure of its own that holds the badge's index.
        unsafe {
            let cell = cells.data.add(at * CELL_SIZE);
            let index = ours.map_or(at - before.min(at), |ours| first + shown[ours].0);
            let [closure, vtable] = cell.add(CELL_HOVER).cast::<[usize; 2]>().read();
            cell.add(CELL_INDEX).cast::<usize>().write(index);
            (closure as *mut usize).add(CLOSURE_DATA).write(index);
            let Some(ours) = ours else { continue };
            let native = (vtable as *const HoverVtable).read();
            let patched = HOVER.get_or_init(|| {
                HOVER_CALL.store(native.call, Ordering::Release);
                HoverVtable {
                    call: sret_entry!(hovered),
                    ..native
                }
            });
            if native.call == HOVER_CALL.load(Ordering::Acquire) {
                cell.add(CELL_HOVER + 8).cast::<*const HoverVtable>().write(patched);
            }
            let (_, badge, icon) = shown[ours];
            row::remember_style(cell.add(CELL_ICON).cast::<[usize; 3]>().read(), badge, icon);
        }
    }
    Some(out)
}

extern "C-unwind" fn cells_detour(out: *mut Cells, native: *mut Badges) -> *mut Cells {
    // SAFETY: set before the entry is patched.
    let original: BuildCells = unsafe { core::mem::transmute(sret_target!(CELLS_TRAMP)) };
    // SAFETY: the detour hands on what Phoenix passed.
    unsafe { build_cells(out, native, original) }.unwrap_or_else(|| original(out, native))
}

extern "C-unwind" fn hovered(out: *mut u8, index: *const usize, entered: u8) -> *mut u8 {
    // SAFETY: only our cells carry this vtable, and their closure holds the index.
    HOVERED.set((entered & 1 != 0).then(|| (unsafe { index.read() }, MOUSE.get())));
    // SAFETY: the original call is saved before the replacement vtable is published.
    let original: Hover = unsafe { core::mem::transmute(sret_target!(HOVER_CALL)) };
    original(out, index, entered)
}

extern "C-unwind" fn render_detour(view: *const u8, context: *mut c_void) -> *mut u8 {
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(*const u8, *mut c_void) -> *mut u8 =
        unsafe { core::mem::transmute(RENDER_TRAMP.load(Ordering::Acquire)) };
    PROFILE.set(catch_unwind(|| row::profile_of(view, USER_OFFSET.load(Ordering::Relaxed))).unwrap_or_default());
    let node = original(view, context);
    PROFILE.set(None);
    node
}

fn badge_arg(index: usize) -> Option<String> {
    let index = index.checked_sub(FIRST_INDEX)?;
    row::slot_arg(index / row::MOST_SHOWN_BADGES, index % row::MOST_SHOWN_BADGES)
}

extern "C-unwind" fn press_detour(view: *mut u8, index: usize, context: *mut c_void) {
    if index >= FIRST_INDEX {
        let _ = catch_unwind(|| {
            if let Some(arg) = badge_arg(index) {
                *gpui::LAST_PRESS.lock().unwrap_or_else(|err| err.into_inner()) = Some((MOUSE.get(), 1, 0));
                row::on_click(&arg);
            }
        });
        return;
    }
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(*mut u8, usize, *mut c_void) =
        unsafe { core::mem::transmute(PRESS_TRAMP.load(Ordering::Acquire)) };
    original(view, index, context);
}

pub fn mouse_input(position: [f32; 2], right_click: bool) {
    MOUSE.set(position);
    if !right_click {
        return;
    }
    // A profile closed under the mouse never reports that the mouse left the badge.
    let reach = CELL_REACH * gpui::zoom();
    let badge = HOVERED
        .get()
        .filter(|(_, entered)| (entered[0] - position[0]).abs() < reach && (entered[1] - position[1]).abs() < reach);
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let Some(arg) = badge.and_then(|(index, _)| badge_arg(index)) else {
            return;
        };
        *gpui::LAST_PRESS.lock().unwrap_or_else(|err| err.into_inner()) = Some((position, 1, 0));
        if row::opens_menu(&arg, Some(position)) {
            card::redraw();
        }
    }));
}

pub fn install(image: &Image) -> Result<(), String> {
    let found = locate(image)?;
    USER_OFFSET.store(found.user_offset, Ordering::Relaxed);
    for (name, target, count, detour, tramp) in [
        (
            "press",
            found.press,
            PRESS_ARGUMENTS,
            press_detour as *const () as usize,
            &PRESS_TRAMP,
        ),
        (
            "cells",
            found.cells,
            CELLS_ARGUMENTS,
            sret_entry!(cells_detour),
            &CELLS_TRAMP,
        ),
        (
            "render",
            found.render,
            RENDER_ARGUMENTS,
            render_detour as *const () as usize,
            &RENDER_TRAMP,
        ),
    ] {
        arguments::forwards(image, target, count)
            .map_err(|refusal| refusal.describe(&format!("full profile badge {name}")))?;
        // SAFETY: each detour forwards the arguments the check counted. The render hook goes last, and without it the
        // other two only pass their calls on.
        unsafe { Hook::install(target, detour, tramp) }
            .map(drop)
            .map_err(|err| format!("full profile badge {name} hook failed: {err}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Offset, Pins};

    #[test]
    fn locates_the_full_profile_badges() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let found = locate(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let mut pins = Pins::open(&image, "full_profile_badges");
            pins.address("render", found.render);
            pins.address("cells", found.cells);
            pins.address("press", found.press);
            pins.pin("user_offset", Offset(found.user_offset));
            for (target, count) in [
                (found.render, RENDER_ARGUMENTS),
                (found.cells, CELLS_ARGUMENTS),
                (found.press, PRESS_ARGUMENTS),
            ] {
                assert_eq!(arguments::forwards(&image, target, count), Ok(()), "{variable}");
            }
        }
    }
}
