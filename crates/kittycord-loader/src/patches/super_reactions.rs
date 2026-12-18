use std::cell::Cell;
use std::collections::BTreeSet;
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use super::locate::{literal_loads, through_outlined};
use crate::utils::arguments::{self, Abi};
use crate::utils::flow::{self, Holder, State, Value};
use crate::utils::hook::Hook;
use crate::utils::image::{Image, Slots};
use crate::utils::ops::{self, Flags, Insn, Op, Operand, Reg, Target};

const NEEDS_NITRO: &[u8] = b"super reactions need Nitro";
const REACTIONS_FILE: &[u8] = b"ops/reactions.rs";
const PANE_REACTIONS: &[u8] = b"chat/pane_reactions.rs";
const BURST_COLORS: &[u8] = b"burst_colors.rs";
const STATE_REACH: usize = 32;
const ENTRY_ARGS: usize = 8;
const CHECK_MOST: usize = 0x100;
const UNRESUMED: u8 = 0;
const MARK_TTL: Duration = Duration::from_secs(60);
const MOST_POLLS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReactionPoll {
    pub poll: usize,
    pub state: i64,
    pub burst: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BurstEntry {
    pub entry: usize,
    pub has_reacted: usize,
}

#[repr(C)]
struct CheckArgs {
    channel: *const u64,
    message: *const u64,
    emoji: *const c_void,
    burst: *mut u8,
}

type PollFn = unsafe extern "C-unwind" fn(*mut u8, *mut u8, *mut c_void);
type EntryFn = extern "C-unwind" fn(usize, u64, u64, usize, usize, usize, usize, usize);
type CheckFn = extern "C-unwind" fn(*const c_void, *const CheckArgs, usize) -> bool;

static POLL_TRAMPS: [AtomicUsize; MOST_POLLS] = [const { AtomicUsize::new(0) }; MOST_POLLS];
static POLL_STATES: [AtomicIsize; MOST_POLLS] = [const { AtomicIsize::new(0) }; MOST_POLLS];
static POLL_BURSTS: [AtomicIsize; MOST_POLLS] = [const { AtomicIsize::new(0) }; MOST_POLLS];
static ENTRY_TRAMP: AtomicUsize = AtomicUsize::new(0);
static CHECK_TRAMP: AtomicUsize = AtomicUsize::new(0);
static ON: AtomicBool = AtomicBool::new(false);
static READY: AtomicBool = AtomicBool::new(false);
static MARKS: Mutex<Vec<(u64, u64, Instant)>> = Mutex::new(Vec::new());

thread_local! {
    static REMOVE_NORMAL: Cell<bool> = const { Cell::new(false) };
}

fn callees(image: &Image, start: usize) -> Vec<usize> {
    let Some((s, e)) = image.function_bounds(start).filter(|&(s, _)| s == start) else {
        return Vec::new();
    };
    ops::code(image, s, e)
        .into_iter()
        .filter_map(|step| match step.op {
            Op::Call(Target::Direct(target)) => Some(target),
            Op::Call(Target::Slot(slot)) => image.slot(slot, Slots::InImage),
            Op::Jump(Target::Direct(target)) if !(s..e).contains(&target) => Some(target),
            _ => None,
        })
        .filter_map(|target| through_outlined(image, target))
        .collect()
}

fn states(image: &Image, start: usize, end: usize) -> Vec<(Insn, State)> {
    let mut out = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        out.push((*insn, state.clone()));
        ControlFlow::Continue(())
    });
    out
}

fn future_holder(abi: Abi) -> u8 {
    if abi == Abi::Arm64 { 0 } else { 1 }
}

fn future_offset(state: &State, mem: ops::Mem, future: u8) -> Option<i64> {
    match state.address(mem, 0) {
        Value::Offset {
            from: Holder::Argument(argument),
            offset,
        } if argument == future => Some(offset),
        _ => None,
    }
}

fn reaction_poll(image: &Image, abi: Abi, func: usize) -> Option<ReactionPoll> {
    let (start, end) = image.function_bounds(func)?;
    if start != func {
        return None;
    }
    let future = future_holder(abi);
    let steps = states(image, start, end);
    let mut state = None;
    for (insn, state_at) in steps.iter().take(STATE_REACH) {
        if let Op::Load { mem, size: 1, .. } = insn.op
            && let Some(offset) = future_offset(state_at, mem, future)
        {
            state = Some(offset);
            break;
        }
        if matches!(insn.op, Op::Call(_) | Op::Jump(_) | Op::Branch(_) | Op::Return) {
            break;
        }
    }
    let state = state?;
    let burst = state + 1;
    let reads = |at: i64| {
        steps.iter().any(|(insn, state)| match insn.op {
            Op::Load {
                mem,
                size: size @ (1 | 2),
                ..
            } => {
                future_offset(state, mem, future).is_some_and(|offset| (offset..offset + i64::from(size)).contains(&at))
            }
            Op::Compare { lhs, rhs } => {
                matches!(insn.flags, Flags::Compared(compared) if compared.size == 1)
                    && [lhs, rhs].into_iter().any(|operand| match operand {
                        Operand::Mem(mem) => future_offset(state, mem, future) == Some(at),
                        _ => false,
                    })
            }
            _ => false,
        })
    };
    let writes = steps.iter().any(|(insn, state)| match insn.op {
        Op::Store { mem, size, pair, .. } => future_offset(state, mem, future).is_some_and(|offset| {
            let bytes = i64::from(size) * if pair.is_some() { 2 } else { 1 };
            offset < burst + 2 && burst < offset + bytes
        }),
        _ => false,
    });
    (reads(burst) && reads(burst + 1) && !writes).then_some(ReactionPoll {
        poll: start,
        state,
        burst,
    })
}

pub fn locate_reaction_polls(image: &Image) -> Result<Vec<ReactionPoll>, String> {
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("reaction polls"))?;
    let mut candidates: BTreeSet<usize> = image
        .functions_in_file(REACTIONS_FILE)
        .into_iter()
        .map(|(start, _)| start)
        .collect();
    candidates.extend(
        literal_loads(image, NEEDS_NITRO)
            .into_iter()
            .filter_map(|site| image.function_start(site)),
    );
    let mut polls: Vec<ReactionPoll> = candidates
        .into_iter()
        .filter_map(|func| reaction_poll(image, abi, func))
        .collect();
    polls.sort_unstable_by_key(|poll| poll.poll);
    polls.dedup_by_key(|poll| poll.poll);
    if polls.is_empty() {
        return Err("no reaction future reads its burst flag".to_owned());
    }
    Ok(polls)
}

fn stack_arity(image: &Image, start: usize, end: usize) -> Option<usize> {
    let abi = arguments::abi(image).ok()?;
    let first: i64 = match abi {
        Abi::Win64 => 0x28,
        Abi::SysV => 8,
        Abi::Arm64 => 0,
    };
    let regs = flow::argument_registers(abi).len();
    let width = 8i64;
    let mut highest: Option<usize> = None;
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Load { mem, size, pair, .. } = insn.op
            && let Value::Stack(at) = state.address(mem, 0)
        {
            let mut check = |offset: i64| {
                let slot = offset - first;
                if slot >= 0 && slot % width == 0 && slot < 32 * width {
                    let argument = regs + (slot / width) as usize;
                    highest = Some(highest.map_or(argument, |known| known.max(argument)));
                }
            };
            check(at);
            if pair.is_some() {
                check(at + i64::from(size));
            }
        }
        ControlFlow::Continue(())
    });
    highest.map(|argument| argument + 1)
}

fn reads_burst_arg(image: &Image, func: usize) -> bool {
    let Some((start, end)) = image.function_bounds(func).filter(|&(start, _)| start == func) else {
        return false;
    };
    let Ok(abi) = arguments::abi(image) else {
        return false;
    };
    let Some(args) = flow::argument_registers(abi).get(1).copied() else {
        return false;
    };
    let steps = ops::code(image, start, end);
    let word_at = |at: i64| -> Option<Reg> {
        for step in &steps {
            if let Op::Load {
                dst,
                mem,
                size: 8,
                pair,
                ..
            } = step.op
                && mem.base == Some(args)
            {
                if mem.offset == at {
                    return Some(dst);
                }
                if let Some(pair) = pair
                    && mem.offset + 8 == at
                {
                    return Some(pair);
                }
            }
        }
        None
    };
    let (Some(_), Some(_), Some(burst)) = (word_at(0), word_at(8), word_at(0x18)) else {
        return false;
    };
    steps.iter().any(|step| {
        matches!(
            step.op,
            Op::Load { mem, size: 1, .. } if mem.base == Some(burst) && mem.offset == 0
        )
    })
}

pub fn locate_burst_entry(image: &Image, polls: &[ReactionPoll]) -> Result<BurstEntry, String> {
    let colors: BTreeSet<usize> = image
        .functions_in_file(BURST_COLORS)
        .into_iter()
        .map(|(start, _)| start)
        .collect();
    let pane: Vec<(usize, usize)> = image.functions_in_file(PANE_REACTIONS);
    let pane_starts: BTreeSet<usize> = pane.iter().map(|&(start, _)| start).collect();
    let mut entries: Vec<usize> = pane
        .iter()
        .filter_map(|&(start, end)| {
            if !callees(image, start).iter().any(|callee| colors.contains(callee)) {
                return None;
            }
            let ok = match stack_arity(image, start, end) {
                Some(args) => args == ENTRY_ARGS,
                None => image.arm64,
            };
            ok.then_some(start)
        })
        .collect();
    entries.sort_unstable();
    entries.dedup();
    let [entry] = entries[..] else {
        return Err(format!("pane reaction entry matched {} times", entries.len()));
    };
    let mut queries = Vec::new();
    let mut checks = Vec::new();
    for poll in polls {
        for check in callees(image, poll.poll) {
            queries.extend(callees(image, check));
        }
        let mut tasks: Vec<usize> = image
            .callers(poll.poll)
            .into_iter()
            .filter_map(|site| image.function_start(site))
            .filter(|start| pane_starts.contains(start))
            .collect();
        tasks.sort_unstable();
        tasks.dedup();
        for task in tasks {
            for callee in callees(image, task) {
                if callee == poll.poll {
                    continue;
                }
                let Some((start, end)) = image.function_bounds(callee) else {
                    continue;
                };
                if end - start > CHECK_MOST || !reads_burst_arg(image, callee) {
                    continue;
                }
                if callees(image, callee).iter().any(|query| queries.contains(query)) {
                    checks.push(callee);
                }
            }
        }
    }
    checks.sort_unstable();
    checks.dedup();
    let [has_reacted] = checks[..] else {
        return Err(format!("has-reacted check matched {} times", checks.len()));
    };
    Ok(BurstEntry { entry, has_reacted })
}

fn mark(channel: u64, message: u64) {
    let mut marks = MARKS.lock().unwrap_or_else(|error| error.into_inner());
    marks.retain(|&(_, _, at)| at.elapsed() < MARK_TTL);
    marks.push((channel, message, Instant::now()));
}

fn unmark(channel: u64, message: u64) -> bool {
    let mut marks = MARKS.lock().unwrap_or_else(|error| error.into_inner());
    marks.retain(|&(_, _, at)| at.elapsed() < MARK_TTL);
    let Some(at) = marks
        .iter()
        .position(|&(a, b, _)| (a, b) == (channel, message) || (b, a) == (channel, message))
    else {
        return false;
    };
    marks.remove(at);
    true
}

unsafe extern "C-unwind" fn poll_detour<const N: usize>(out: *mut u8, future: *mut u8, cx: *mut c_void) {
    let original: PollFn = unsafe { std::mem::transmute(POLL_TRAMPS[N].load(Ordering::Acquire)) };
    let state = POLL_STATES[N].load(Ordering::Acquire);
    let burst = POLL_BURSTS[N].load(Ordering::Acquire);
    let remove_normal = REMOVE_NORMAL.with(|cell| cell.take());
    unsafe {
        let burst_ptr = future.offset(burst);
        let add = *future.offset(burst + 1);
        if *future.offset(state) == UNRESUMED {
            if remove_normal && add == 0 {
                *burst_ptr = 0;
            } else if ON.load(Ordering::Acquire) && add == 1 {
                *burst_ptr = 1;
            }
        }
    }
    unsafe { original(out, future, cx) }
}

const POLL_DETOURS: [PollFn; MOST_POLLS] = [poll_detour::<0>, poll_detour::<1>, poll_detour::<2>, poll_detour::<3>];

extern "C-unwind" fn has_reacted(client: *const c_void, args: *const CheckArgs, caller: usize) -> bool {
    let original: CheckFn = unsafe { std::mem::transmute(CHECK_TRAMP.load(Ordering::Acquire)) };
    REMOVE_NORMAL.with(|cell| cell.set(false));
    let (channel, message, burst) = unsafe { (*(*args).channel, *(*args).message, (*args).burst) };
    if !unmark(channel, message) {
        return original(client, args, caller);
    }
    let normal = unsafe {
        *burst = 0;
        let normal = original(client, args, caller);
        *burst = 1;
        normal
    };
    REMOVE_NORMAL.with(|cell| cell.set(normal));
    normal
}

extern "C-unwind" fn entry(
    pane: usize,
    channel: u64,
    message: u64,
    emoji: usize,
    burst: usize,
    location: usize,
    add_only: usize,
    cx: usize,
) {
    let original: EntryFn = unsafe { std::mem::transmute(ENTRY_TRAMP.load(Ordering::Acquire)) };
    let mut burst = burst;
    if ON.load(Ordering::Acquire) && burst & 0xff == 0 {
        if add_only & 0xff == 0 {
            mark(channel, message);
        }
        burst = 1;
    }
    original(pane, channel, message, emoji, burst, location, add_only, cx);
}

pub fn ready() -> bool {
    READY.load(Ordering::Acquire)
}

pub fn set(on: bool) {
    ON.store(on, Ordering::Release);
}

pub fn install(image: &Image) -> String {
    let polls = match locate_reaction_polls(image) {
        Ok(polls) => polls,
        Err(error) => return format!("super reactions: {error}"),
    };
    if polls.len() > MOST_POLLS {
        return format!(
            "super reactions: {} reaction futures, expected at most {MOST_POLLS}",
            polls.len()
        );
    }
    let mut status = Vec::new();
    match locate_burst_entry(image, &polls) {
        Ok(found) => {
            #[cfg(target_arch = "x86_64")]
            unsafe {
                match Hook::install(found.has_reacted, has_reacted as *const () as usize, &CHECK_TRAMP) {
                    Ok(hook) => {
                        std::mem::forget(hook);
                    }
                    Err(error) => {
                        status.push(format!("super reactions: has-reacted hook failed: {error}"));
                    }
                }
                match Hook::install(found.entry, entry as *const () as usize, &ENTRY_TRAMP) {
                    Ok(hook) => {
                        std::mem::forget(hook);
                    }
                    Err(error) => {
                        status.push(format!("super reactions: pane entry hook failed: {error}"));
                    }
                }
            }
        }
        Err(error) => status.push(format!("super reactions: {error}")),
    }
    #[cfg(target_arch = "x86_64")]
    {
        let mut hooked = 0;
        for (index, poll) in polls.iter().enumerate() {
            POLL_STATES[index].store(poll.state as isize, Ordering::Release);
            POLL_BURSTS[index].store(poll.burst as isize, Ordering::Release);
            match unsafe {
                Hook::install(
                    poll.poll,
                    POLL_DETOURS[index] as *const () as usize,
                    &POLL_TRAMPS[index],
                )
            } {
                Ok(hook) => {
                    std::mem::forget(hook);
                    hooked += 1;
                }
                Err(error) => status.push(format!("super reactions: poll hook failed: {error}")),
            }
        }
        if hooked > 0 {
            READY.store(true, Ordering::Release);
        }
        status.push(format!("super reactions: hooked {hooked} reaction futures"));
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = polls;
        status.push("super reactions: arm64 is not supported yet".to_owned());
    }
    status.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Offset, Pins};

    #[test]
    fn locates_the_super_reactions() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let polls = locate_reaction_polls(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "super_reactions");
            for (index, poll) in polls.iter().enumerate() {
                pins.pin(&format!("poll.{index}"), Some(Address(poll.poll - image.base)));
                pins.pin(&format!("state_{index}_offset"), Some(Offset(poll.state as usize)));
                pins.pin(&format!("burst_{index}_offset"), Some(Offset(poll.burst as usize)));
            }
            let found = locate_burst_entry(&image, &polls).unwrap_or_else(|error| panic!("{variable}: {error}"));
            pins.pin("entry", Some(Address(found.entry - image.base)));
            pins.pin("has_reacted", Some(Address(found.has_reacted - image.base)));
        }
    }
}
