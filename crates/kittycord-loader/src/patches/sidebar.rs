use std::cell::Cell;
use std::collections::BTreeSet;
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::locate::{literal_functions, through_outlined};
use crate::utils::arguments;
use crate::utils::flow::{self, State, Value};
use crate::utils::hook::{Hook, replace_direct_call};
use crate::utils::image::{Image, Slots};
use crate::utils::ops::{self, Cond, Condition, Flags, Insn, Op, Operand, Target};

const SIDEBAR_RESIZE: &[u8] = b"sidebar_resize::SidebarResize";
const HANDLE_ID: &[u8] = b"channel-sidebar-resize";
const SMALL: usize = 0x60;
const HANDLE_REACH: usize = 0x400;
const RAIL_BORDER: f32 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldPatch {
    pub site: usize,
    pub len: u8,
    pub patched: [u8; 4],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandleGate {
    Call { covered: usize, site: usize },
    Field(FieldPatch),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Targets {
    pub width: usize,
    pub column: usize,
    pub column_site: usize,
    pub publish: usize,
    pub publish_site: Option<usize>,
    pub rail: usize,
    pub gate: HandleGate,
}

struct StoredPatch {
    site: usize,
    original: Vec<u8>,
    patched: Vec<u8>,
}

static FLAG: Mutex<Option<StoredPatch>> = Mutex::new(None);
static WIDTH: AtomicUsize = AtomicUsize::new(0);
static COLUMN: AtomicUsize = AtomicUsize::new(0);
static PUBLISH: AtomicUsize = AtomicUsize::new(0);
static RAIL: AtomicUsize = AtomicUsize::new(0);
static COVERED: AtomicUsize = AtomicUsize::new(0);
static READY: AtomicBool = AtomicBool::new(false);
static COLLAPSED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static LAYOUT: Cell<bool> = const { Cell::new(false) };
}

fn call_target(image: &Image, op: Op) -> Option<usize> {
    match op {
        Op::Call(Target::Direct(target)) => Some(target),
        Op::Call(Target::Slot(slot)) => image.slot(slot, Slots::InImage),
        _ => None,
    }
}

fn flat_calls(image: &Image, start: usize, end: usize) -> Vec<(usize, usize)> {
    ops::code(image, start, end)
        .into_iter()
        .filter_map(|step| {
            let callee = call_target(image, step.op)?;
            Some((step.at, through_outlined(image, callee)?))
        })
        .collect()
}

fn straight(image: &Image, start: usize, end: usize) -> bool {
    let steps = ops::code(image, start, end);
    steps.last().is_some_and(|step| step.op == Op::Return)
        && !steps.iter().any(|step| matches!(step.op, Op::Branch(_) | Op::Jump(_)))
}

fn passes_stack(image: &Image, start: usize, end: usize, width: usize) -> bool {
    let mut past_width = false;
    let mut passes = false;
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Some(callee) = call_target(image, insn.op).and_then(|callee| through_outlined(image, callee)) {
            if callee == width {
                past_width = true;
            } else if past_width
                && (matches!(state.argument(2), Value::Stack(_)) || matches!(state.argument(3), Value::Stack(_)))
            {
                passes = true;
            }
        }
        ControlFlow::Continue(())
    });
    passes
}

fn exact_load(image: &Image, id: &[u8]) -> Result<(usize, usize), String> {
    let mut loads = Vec::new();
    for at in image.find(id) {
        for site in image.lea_refs(at) {
            loads.push((site, at));
        }
    }
    loads.sort_unstable();
    loads.dedup();
    match loads[..] {
        [only] => Ok(only),
        ref all => Err(format!(
            "{} load not unique ({} matches)",
            String::from_utf8_lossy(id),
            all.len()
        )),
    }
}

fn states(image: &Image, start: usize, end: usize) -> Vec<(Insn, State)> {
    let mut out = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        out.push((*insn, state.clone()));
        ControlFlow::Continue(())
    });
    out
}

fn field_gate(image: &Image, steps: &[(Insn, State)], publish_at: usize) -> Option<Result<HandleGate, String>> {
    let after = steps.iter().position(|(insn, _)| insn.at == publish_at)? + 1;
    let window: Vec<(Insn, State)> = steps
        .get(after..after + 6)?
        .iter()
        .take_while(|(insn, _)| !matches!(insn.op, Op::Call(_)))
        .cloned()
        .collect();
    let (at, offset) = if image.arm64 {
        window.iter().enumerate().find_map(|(at, (insn, state))| {
            let Op::Load { mem, .. } = insn.op else {
                return None;
            };
            let Value::Stack(offset) = state.address(mem, 0) else {
                return None;
            };
            Some((at, offset))
        })?
    } else {
        window.iter().enumerate().find_map(|(at, (insn, state))| {
            let Op::Compare {
                lhs: Operand::Mem(mem),
                rhs: Operand::Imm(0),
            } = insn.op
            else {
                return None;
            };
            let Flags::Compared(compared) = insn.flags else {
                return None;
            };
            if compared.size != 1 {
                return None;
            }
            let Value::Stack(offset) = state.address(mem, 0) else {
                return None;
            };
            Some((at, offset))
        })?
    };
    let branch = if image.arm64 {
        window[at + 1..]
            .iter()
            .find(|(insn, _)| matches!(insn.op, Op::Branch(_)))?
    } else {
        window
            .get(at + 1)
            .filter(|(insn, _)| matches!(insn.op, Op::Branch(_)))?
    };
    let mut stores: Vec<usize> = steps
        .iter()
        .enumerate()
        .filter(|(_, (insn, state))| {
            matches!(insn.op, Op::Store { mem, .. } if matches!(state.address(mem, 0), Value::Stack(stored) if stored == offset))
        })
        .map(|(index, _)| index)
        .collect();
    if stores.len() > 1 {
        stores.retain(|&index| matches!(steps[index].0.op, Op::Store { size: 1, .. }));
    }
    let [store_at] = stores[..] else {
        return Some(Err(format!(
            "the sidebar handle flag at sp+{offset:#x} has {} stores",
            stores.len()
        )));
    };
    let (store, _) = &steps[store_at];
    let Op::Store {
        src: Operand::Reg(held),
        ..
    } = store.op
    else {
        return Some(Err(format!(
            "the sidebar handle flag store {:#x} keeps no register",
            store.at
        )));
    };
    let load = steps[store_at.saturating_sub(3)..store_at]
        .iter()
        .rev()
        .find(|(insn, state)| {
            matches!(
                insn.op,
                Op::Load { dst, mem, size: 1, .. }
                    if dst == held && !matches!(state.address(mem, 0), Value::Stack(_))
            )
        });
    let Some((load, _)) = load else {
        return Some(Err(format!(
            "the sidebar handle flag store {:#x} keeps no byte the render loaded",
            store.at
        )));
    };
    if !image.arm64 {
        let compare = &window[at].0;
        if !matches!(branch.0.condition, Some(Condition::Flags(Cond::Equal | Cond::NotEqual))) {
            return Some(Err(format!(
                "the sidebar handle flag's branch {:#x} is no je or jne",
                branch.0.at
            )));
        }
        let Some(bytes) = image.read(compare.at, compare.len) else {
            return Some(Err(format!("{:#x} is unmapped", compare.at)));
        };
        let opcode = bytes.iter().find(|&&byte| byte & 0xF0 != 0x40);
        if opcode != Some(&0x80) || bytes.last() != Some(&0) {
            return Some(Err(format!(
                "the sidebar handle flag's test {:#x} is no cmp byte with an immediate 0",
                compare.at
            )));
        }
        return Some(Ok(HandleGate::Field(FieldPatch {
            site: compare.at + compare.len - 1,
            len: 1,
            patched: [2, 0, 0, 0],
        })));
    }
    let set = 0x5280_0020 | u32::from(held.0);
    Some(Ok(HandleGate::Field(FieldPatch {
        site: load.at,
        len: 4,
        patched: set.to_le_bytes(),
    })))
}

fn covered(image: &Image, publish: (usize, usize), width: usize) -> Result<(HandleGate, Option<usize>), String> {
    const INLINED: usize = 3;
    let tail = flat_calls(image, publish.0, publish.1)
        .last()
        .map(|&(_, callee)| callee);
    let publishes = |calls: &[(usize, usize)], at: usize| {
        calls[at].1 == publish.0
            || Some(calls[at].1) == tail
                && calls[at.saturating_sub(INLINED)..at]
                    .iter()
                    .any(|&(_, callee)| callee == width)
    };
    let (mut load, id) = exact_load(image, HANDLE_ID)?;
    let mut render = image
        .function_bounds(load)
        .ok_or_else(|| format!("the sidebar handle id load at {load:#x} is in no function"))?;
    let calls_of = |bounds: (usize, usize)| flat_calls(image, bounds.0, bounds.1);
    let direct = calls_of(render);
    if !(0..direct.len()).any(|at| publishes(&direct, at)) {
        let sites = image.callers(render.0);
        if let [site] = sites[..] {
            load = site;
            render = image
                .function_bounds(site)
                .ok_or_else(|| format!("the sidebar handle helper's call {site:#x} is in no function"))?;
        }
    }
    let steps = states(image, render.0, render.1);
    let calls = calls_of(render);
    let after = (0..calls.len())
        .find(|&at| publishes(&calls, at))
        .ok_or_else(|| format!("{:#x} loads the sidebar handle id but never publishes", render.0))?;
    let inlined = (calls[after].1 != publish.0)
        .then(|| {
            calls[after.saturating_sub(INLINED)..after]
                .iter()
                .rev()
                .find(|&&(_, callee)| callee == width)
                .map(|&(site, _)| site)
        })
        .flatten();
    if let Some(patch) = field_gate(image, &steps, calls[after].0) {
        return patch.map(|patch| (patch, inlined));
    }
    let Some(&(site, covered)) = calls.get(after + 1) else {
        return Err("nothing is called after the sidebar width publish".to_owned());
    };
    if !(site..site + HANDLE_REACH).contains(&load) {
        return Err(format!(
            "the sidebar handle id {id:#x} loads at {load:#x}, not just past {site:#x}"
        ));
    }
    let callers = image.callers(covered);
    let in_render = |caller: usize| {
        let outer = match image.callers(caller)[..] {
            [site] => image.function_start(site),
            _ => None,
        };
        caller == render.0 || outer == Some(render.0)
    };
    if image.arm64
        && !callers
            .iter()
            .filter_map(|&call| image.function_start(call))
            .all(in_render)
    {
        return Err(format!("the sidebar handle gate {covered:#x} has other callers"));
    }
    Ok((HandleGate::Call { covered, site }, inlined))
}

pub fn locate_sidebar(image: &Image) -> Result<Targets, String> {
    let named = literal_functions(image, SIDEBAR_RESIZE);
    if named.is_empty() {
        return Err("SidebarResize is never named in code".to_owned());
    }
    let mut reads = BTreeSet::new();
    for &named_fn in &named {
        let (start, end) = image
            .function_bounds(named_fn)
            .ok_or_else(|| format!("SidebarResize loader {named_fn:#x} is in no function"))?;
        if end - start <= SMALL / 4 {
            for site in image.callers(named_fn) {
                if let Some(caller) = image.function_start(site) {
                    reads.insert(caller);
                }
            }
        }
        reads.insert(start);
    }
    let mut candidates = BTreeSet::new();
    for &read in &reads {
        for site in image.callers(read) {
            if let Some(width) = image.function_start(site) {
                candidates.insert(width);
            }
        }
    }
    for &named_fn in &named {
        if image
            .function_bounds(named_fn)
            .is_some_and(|(start, end)| end - start <= SMALL * 2)
        {
            candidates.insert(named_fn);
        }
    }
    let mut widths = Vec::new();
    for width in candidates {
        let Some((ws, we)) = image.function_bounds(width) else {
            continue;
        };
        let direct = we - ws <= SMALL
            && straight(image, ws, we)
            && matches!(flat_calls(image, ws, we)[..], [(_, read)] if reads.contains(&read));
        let inlined = named.contains(&width) && we - ws <= SMALL * 2;
        if !direct && !inlined {
            continue;
        }
        let callers: BTreeSet<usize> = image
            .callers(width)
            .into_iter()
            .filter_map(|site| image.function_start(site))
            .filter(|&caller| {
                image
                    .function_bounds(caller)
                    .is_some_and(|(start, end)| end - start <= SMALL)
            })
            .collect();
        let mut publishes = Vec::new();
        let mut columns = Vec::new();
        for caller in callers {
            let Some((cs, ce)) = image.function_bounds(caller) else {
                continue;
            };
            if passes_stack(image, cs, ce, width) {
                publishes.push(caller);
            } else {
                columns.push(caller);
            }
        }
        if let ([publish], [column]) = (&publishes[..], &columns[..]) {
            widths.push((width, *publish, *column));
        }
    }
    widths.sort_unstable();
    widths.dedup();
    let (width, publish, column) = match widths[..] {
        [one] => one,
        ref all => return Err(format!("sidebar width getter not unique ({} matches)", all.len())),
    };
    let (cs, ce) = image
        .function_bounds(column)
        .ok_or_else(|| format!("sidebar column width {column:#x} has no bounds"))?;
    let column_calls: Vec<usize> = flat_calls(image, cs, ce)
        .into_iter()
        .map(|(_, callee)| callee)
        .collect();
    let rail = column_calls
        .iter()
        .copied()
        .skip_while(|&callee| callee != width)
        .nth(1)
        .ok_or_else(|| format!("sidebar column width {column:#x} calls nothing after the width"))?;
    let column_site = ops::code(image, cs, ce)
        .into_iter()
        .find_map(|step| {
            let callee = call_target(image, step.op)?;
            (through_outlined(image, callee) == Some(width)).then_some(step.at)
        })
        .ok_or_else(|| format!("sidebar column width {column:#x} never calls the width"))?;
    let (rs, re) = image
        .function_bounds(rail)
        .ok_or_else(|| format!("sidebar rail width {rail:#x} has no bounds"))?;
    if re - rs > SMALL {
        return Err(format!("sidebar rail width {rail:#x} is no small function"));
    }
    let publish_bounds = (
        publish,
        image.function_bounds(publish).map_or(publish, |bounds| bounds.1),
    );
    let (gate, publish_site) = covered(image, publish_bounds, width)?;
    Ok(Targets {
        width,
        column,
        column_site,
        publish,
        publish_site,
        rail,
        gate,
    })
}

pub fn ready() -> bool {
    READY.load(Ordering::Acquire)
}

pub fn set(on: bool) {
    if COLLAPSED.swap(on, Ordering::AcqRel) == on {
        return;
    }
    let bytes = {
        let stored = FLAG.lock().unwrap_or_else(|error| error.into_inner());
        stored.as_ref().map(|patch| {
            (
                patch.site,
                if on {
                    patch.patched.clone()
                } else {
                    patch.original.clone()
                },
            )
        })
    };
    if let Some((site, bytes)) = bytes
        && !unsafe { crate::utils::sys::write_code(site, &bytes) }
    {
        crate::log(&format!("sidebar: could not write {site:#x}"));
    }
    crate::components::gpui::redraw_workspace();
}

type WidthFn = extern "C-unwind" fn(*const c_void, *const c_void) -> f32;
type PublishFn = extern "C-unwind" fn(*const c_void, *const c_void, *const c_void);
type RailFn = extern "C-unwind" fn() -> f32;
type CoveredFn = extern "C-unwind" fn(*const c_void, *const c_void) -> bool;

extern "C-unwind" fn width_detour(root: *const c_void, cx: *const c_void) -> f32 {
    if COLLAPSED.load(Ordering::Acquire) && LAYOUT.get() && RAIL.load(Ordering::Acquire) != 0 {
        let rail: RailFn = unsafe { std::mem::transmute(RAIL.load(Ordering::Acquire)) };
        return rail() + RAIL_BORDER;
    }
    let width: WidthFn = unsafe { std::mem::transmute(WIDTH.load(Ordering::Acquire)) };
    width(root, cx)
}

extern "C-unwind" fn column_detour(root: *const c_void, cx: *const c_void) -> f32 {
    let column: WidthFn = unsafe { std::mem::transmute(COLUMN.load(Ordering::Acquire)) };
    let outer = LAYOUT.replace(true);
    let width = column(root, cx);
    LAYOUT.set(outer);
    width
}

extern "C-unwind" fn column_width_detour(root: *const c_void, cx: *const c_void) -> f32 {
    let outer = LAYOUT.replace(true);
    let width = width_detour(root, cx);
    LAYOUT.set(outer);
    width
}

extern "C-unwind" fn publish_detour(root: *const c_void, target: *const c_void, cx: *const c_void) {
    let publish: PublishFn = unsafe { std::mem::transmute(PUBLISH.load(Ordering::Acquire)) };
    let outer = LAYOUT.replace(true);
    publish(root, target, cx);
    LAYOUT.set(outer);
}

extern "C-unwind" fn covered_detour(root: *const c_void, extra: *const c_void) -> bool {
    if COLLAPSED.load(Ordering::Acquire) {
        return true;
    }
    let covered: CoveredFn = unsafe { std::mem::transmute(COVERED.load(Ordering::Acquire)) };
    covered(root, extra)
}

pub fn install(image: &Image) -> String {
    let targets = match locate_sidebar(image) {
        Ok(targets) => targets,
        Err(error) => return format!("sidebar: {error}"),
    };
    if let Err(refusal) = arguments::forwards(image, targets.width, 2)
        .and(arguments::forwards(image, targets.column, 2))
        .and(arguments::forwards(image, targets.publish, 3))
    {
        return format!("sidebar: {}", refusal.describe("hook target"));
    }
    RAIL.store(targets.rail, Ordering::Release);
    match unsafe { Hook::install(targets.width, width_detour as *const () as usize, &WIDTH) } {
        Ok(hook) => {
            std::mem::forget(hook);
        }
        Err(error) => return format!("sidebar: width hook failed: {error}"),
    }
    let column = match unsafe { Hook::install(targets.column, column_detour as *const () as usize, &COLUMN) } {
        Ok(hook) => {
            std::mem::forget(hook);
            true
        }
        Err(_) => replace_direct_call(
            image,
            targets.column_site,
            targets.width,
            column_width_detour as *const () as usize,
            || Ok(()),
        )
        .is_ok(),
    };
    if !column {
        return format!(
            "sidebar: column width call at {:#x} could not be hooked",
            targets.column_site - image.base
        );
    }
    match unsafe { Hook::install(targets.publish, publish_detour as *const () as usize, &PUBLISH) } {
        Ok(hook) => {
            std::mem::forget(hook);
        }
        Err(error) => return format!("sidebar: publish hook failed: {error}"),
    }
    if let Some(site) = targets.publish_site
        && let Err(error) = replace_direct_call(
            image,
            site,
            targets.width,
            column_width_detour as *const () as usize,
            || Ok(()),
        )
    {
        return format!("sidebar: publish width call hook failed: {error}");
    }
    match targets.gate {
        HandleGate::Call { covered, site } => {
            COVERED.store(covered, Ordering::Release);
            if let Err(error) =
                replace_direct_call(image, site, covered, covered_detour as *const () as usize, || Ok(()))
            {
                return format!("sidebar: handle gate hook failed: {error}");
            }
        }
        HandleGate::Field(patch) => {
            let Some(original) = image.read(patch.site, usize::from(patch.len)).map(<[u8]>::to_vec) else {
                return format!("sidebar: {:#x} is outside the image", patch.site);
            };
            *FLAG.lock().unwrap_or_else(|error| error.into_inner()) = Some(StoredPatch {
                site: patch.site,
                original,
                patched: patch.patched[..usize::from(patch.len)].to_vec(),
            });
        }
    }
    READY.store(true, Ordering::Release);
    let gate = match targets.gate {
        HandleGate::Call { site, .. } | HandleGate::Field(FieldPatch { site, .. }) => site,
    };
    format!(
        "sidebar: hooked width at {:#x}, column at {:#x}, publish at {:#x} and gate at {:#x}",
        targets.width - image.base,
        targets.column - image.base,
        targets.publish - image.base,
        gate - image.base
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Pins};

    #[test]
    fn locates_the_channel_sidebar() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let found = locate_sidebar(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "collapse_channels");
            pins.pin("width", Some(Address(found.width - image.base)));
            pins.pin("column", Some(Address(found.column - image.base)));
            pins.pin("publish", Some(Address(found.publish - image.base)));
            pins.pin("rail", Some(Address(found.rail - image.base)));
            let gate = match found.gate {
                HandleGate::Call { site, .. } | HandleGate::Field(FieldPatch { site, .. }) => site,
            };
            pins.pin("gate", Some(Address(gate - image.base)));
        }
    }
}
