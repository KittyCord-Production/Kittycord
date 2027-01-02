use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use serde_json::json;

use crate::utils::arguments::{self, Abi};
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::{self, Op, Operand, Reg};

static FOUND: OnceLock<Speaking> = OnceLock::new();
static TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
static SPEAKING: Mutex<(usize, Vec<(String, u32)>)> = Mutex::new((0, Vec::new()));

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Speaking {
    handler: usize,
    kind: u64,
    user_id: usize,
    flags: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Held {
    Event(i64),
    At(usize),
}

struct Switch {
    niche: i64,
    event: Value,
    cases: Vec<usize>,
    event_regs: u64,
}

struct Arm {
    loads: Vec<(i64, u8)>,
    call: Option<[Option<Held>; 6]>,
}

fn switch(image: &Image, start: usize, end: usize) -> Option<Switch> {
    let (mut niche, mut read) = (None, None);
    let (table, size, signed, base, shift, event, event_regs) = flow::walk(image, start, end, |insn, state| {
        match insn.op {
            Op::Add { src, imm, .. } if imm < 0 => {
                if let Value::Loaded {
                    from,
                    offset: 0,
                    size: 8,
                } = state.value(src)
                {
                    let event = match from {
                        Holder::Argument(n) => Value::Argument(n),
                        Holder::Register(reg) => state.value(reg),
                        Holder::Loaded { from, offset } => Value::Loaded {
                            from: from.into(),
                            offset,
                            size: 8,
                        },
                        _ => Value::Unknown,
                    };
                    niche = Some((-imm, event));
                }
            }
            Op::LoadIndexed {
                dst,
                base: Some(table),
                shift,
                size,
                signed,
                ..
            } if shift == size.trailing_zeros() as u8 => {
                if let Value::Address(table) = state.value(table) {
                    read = Some((dst, table, size, signed));
                }
            }
            Op::Index {
                base: Some(base),
                index,
                shift,
                offset: 0,
                ..
            } if let Some((dst, table, size, signed)) = read
                && let Some(other) = [(index, base, true), (base, index, shift == 0)]
                    .into_iter()
                    .find_map(|(read, other, scaled)| (read == dst && scaled).then_some(other))
                && let Value::Address(base) = state.value(other)
                && let Some((_, event)) = niche
                && event != Value::Unknown =>
            {
                let event_regs = (0..Reg::COUNT as u8)
                    .filter(|&reg| state.value(Reg(reg)) == event)
                    .fold(0, |mask, reg| mask | Reg(reg).bit());
                return ControlFlow::Break((table, usize::from(size), signed, base, shift, event, event_regs));
            }
            _ => {}
        }
        ControlFlow::Continue(())
    })?;
    let cases = (0..256)
        .map_while(|kind| image.read_uint(table + kind * size, size))
        .map(|entry| match signed {
            true => (entry << (64 - 8 * size)) as isize >> (64 - 8 * size),
            false => entry as isize,
        })
        .map(|entry| base.wrapping_add_signed(entry << shift))
        .take_while(|target| (start..end).contains(target))
        .collect();
    Some(Switch {
        niche: niche?.0,
        event,
        cases,
        event_regs,
    })
}

// `flow` starts a jump table arm from the state after the last call above it and drops offsets from a loaded
// pointer, so an arm is followed here from the registers that held the event at the jump.
fn arm(image: &Image, abi: Abi, case: usize, event_regs: u64) -> Arm {
    let mut regs = [None; Reg::COUNT];
    for (reg, held) in regs.iter_mut().enumerate() {
        if event_regs & Reg(reg as u8).bit() != 0 {
            *held = Some(Held::Event(0));
        }
    }
    let mut slots = Vec::new();
    let mut loads = Vec::new();
    for insn in ops::code(image, case, case + 0x100) {
        let set = match insn.op {
            Op::Call(_) => {
                let registers = flow::argument_registers(abi);
                let home = if abi == Abi::Win64 { 0x20 } else { 0 };
                let args = std::array::from_fn(|n| match registers.get(n) {
                    Some(reg) => regs[reg.0 as usize],
                    None => {
                        let at = home + 8 * (n - registers.len()) as i64;
                        slots.iter().find(|&&(slot, _)| slot == at).and_then(|&(_, held)| held)
                    }
                });
                return Arm {
                    loads,
                    call: Some(args),
                };
            }
            Op::Branch(_) | Op::Jump(_) | Op::Return | Op::Trap => return Arm { loads, call: None },
            Op::Address { dst, target } | Op::Page { dst, page: target } => Some((dst, Some(Held::At(target)))),
            Op::Add { dst, src, imm } => Some((
                dst,
                regs[src.0 as usize].map(|held| match held {
                    Held::Event(offset) => Held::Event(offset + imm),
                    Held::At(at) => Held::At(at.wrapping_add_signed(imm as isize)),
                }),
            )),
            Op::Move { dst, src } => Some((dst, regs[src.0 as usize])),
            Op::Load { pair, mem, size, .. } => {
                if let Some(Held::Event(offset)) = mem.base.and_then(|base| regs[base.0 as usize]) {
                    loads.push((offset + mem.accessed(), size));
                    if pair.is_some() {
                        loads.push((offset + mem.accessed() + i64::from(size), size));
                    }
                }
                None
            }
            Op::Store {
                src: Operand::Reg(src),
                mem,
                ..
            } if mem.base == Some(Reg::SP) => {
                slots.retain(|&(slot, _)| slot != mem.accessed());
                slots.push((mem.accessed(), regs[src.0 as usize]));
                None
            }
            _ => None,
        };
        for (reg, held) in regs.iter_mut().enumerate() {
            if insn.writes & Reg(reg as u8).bit() != 0 {
                *held = None;
            }
        }
        if let Some((dst, held)) = set {
            regs[dst.0 as usize] = held;
        }
    }
    Arm { loads, call: None }
}

// The engine event's Debug impl names Speaking's fields in one literal and passes user_id, then flags, to the
// formatter. The handler switches on the same discriminant, and its Speaking arm reads the flags and the user id's
// length first.
pub fn locate(image: &Image) -> Result<Speaking, String> {
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("speaking"))?;
    let literal = b"Speaking user_id flags voice_db";
    let mut debugs: Vec<(usize, usize, usize)> = image
        .find(literal)
        .into_iter()
        .flat_map(|at| image.lea_refs(at).into_iter().map(move |site| (at, site)))
        .filter_map(|(at, site)| image.function_bounds(site).map(|(start, end)| (at, start, end)))
        .collect();
    debugs.sort_unstable();
    debugs.dedup();
    let [(spec, start, end)] = debugs[..] else {
        return Err(format!(
            "{} functions format the Speaking event, expected 1",
            debugs.len()
        ));
    };
    let debug = switch(image, start, end).ok_or("the event Debug impl has no switch on the event kind")?;
    let fields: Vec<(usize, i64, i64)> = debug
        .cases
        .iter()
        .enumerate()
        .filter_map(|(index, &case)| {
            let [
                _,
                Some(Held::At(at)),
                _,
                Some(Held::Event(user_id)),
                _,
                Some(Held::Event(flags)),
            ] = arm(image, abi, case, debug.event_regs).call?
            else {
                return None;
            };
            (at == spec).then_some((index, user_id, flags))
        })
        .collect();
    let [(index, user_id, flags)] = fields[..] else {
        return Err(format!(
            "{} arms of the event Debug impl format Speaking, expected 1",
            fields.len()
        ));
    };

    let mut handlers: Vec<(usize, u8)> = image
        .functions_in_file(b"voice/src/call/engine_event.rs")
        .into_iter()
        .filter_map(|(start, end)| {
            let handler = switch(image, start, end)?;
            let &case = handler.cases.get(index)?;
            let Value::Argument(event) = handler.event else {
                return None;
            };
            let loads = arm(image, abi, case, handler.event_regs).loads;
            (handler.niche == debug.niche && loads.contains(&(flags, 4)) && loads.contains(&(user_id + 16, 8)))
                .then_some((start, event))
        })
        .collect();
    handlers.dedup();
    let [(handler, event)] = handlers[..] else {
        return Err(format!(
            "{} engine event handlers read Speaking, expected 1",
            handlers.len()
        ));
    };
    let expected = if image.arm64 { 1 } else { 2 };
    if event != expected {
        return Err(format!("the engine event handler takes the event as argument {event}"));
    }
    if !image.arm64 {
        arguments::forwards(image, handler, 3).map_err(|refusal| refusal.describe("engine event handler"))?;
    }
    Ok(Speaking {
        handler,
        kind: (index as i64 + debug.niche) as u64,
        user_id: user_id as usize,
        flags: flags as usize,
    })
}

extern "C" fn seen(call: usize, event: *const u8) {
    let Some(found) = FOUND.get() else { return };
    // SAFETY: `event` is the engine event the handler was given. Its first word is the kind, and a Speaking event
    // holds the user id String, laid out as capacity, pointer and length, and the u32 flags at the located offsets.
    let (id, flags) = unsafe {
        if event.cast::<u64>().read() != found.kind {
            return;
        }
        let user = event.add(found.user_id).cast::<usize>();
        let (ptr, len) = (user.add(1).read() as *const u8, user.add(2).read());
        if ptr.is_null() || !(1..=20).contains(&len) {
            return;
        }
        (
            std::slice::from_raw_parts(ptr, len),
            event.add(found.flags).cast::<u32>().read(),
        )
    };
    let Ok(id) = std::str::from_utf8(id) else { return };
    if !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return;
    }
    let mut speaking = SPEAKING.lock().unwrap_or_else(|error| error.into_inner());
    if speaking.0 != call {
        *speaking = (call, Vec::new());
    }
    let users = &mut speaking.1;
    let before = users.iter().position(|(user, _)| user == id);
    if before.map_or(0, |at| users[at].1) == flags {
        return;
    }
    match (before, flags) {
        (Some(at), 0) => {
            users.swap_remove(at);
        }
        (Some(at), _) => users[at].1 = flags,
        (None, _) => users.push((id.to_owned(), flags)),
    }
    drop(speaking);
    crate::bridge::dispatch_event("equicord:speaking", json!({ "userId": id, "speakingFlags": flags }));
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn detour(out: usize, call: usize, event: *const u8) -> usize {
    seen(call, event);
    // SAFETY: set before the entry is patched, and the handler takes its output, the call and the event.
    let original: extern "C-unwind" fn(usize, usize, *const u8) -> usize =
        unsafe { std::mem::transmute(TRAMPOLINE.load(Ordering::Acquire)) };
    original(out, call, event)
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_speaking_entry();
}

// The handler returns through x8 and takes the call in x0 and the event in x1.
#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {eq_speaking_entry}",
    ".p2align 2",
    "{eq_speaking_entry}:",
    "    stp x29, x30, [sp, #-96]!",
    "    mov x29, sp",
    "    stp x0, x1, [sp, #16]",
    "    stp x2, x3, [sp, #32]",
    "    stp x4, x5, [sp, #48]",
    "    stp x6, x7, [sp, #64]",
    "    str x8, [sp, #80]",
    "    bl {seen}",
    "    ldp x0, x1, [sp, #16]",
    "    ldp x2, x3, [sp, #32]",
    "    ldp x4, x5, [sp, #48]",
    "    ldp x6, x7, [sp, #64]",
    "    ldr x8, [sp, #80]",
    "    ldp x29, x30, [sp], #96",
    crate::utils::arm64::load_trampoline!("{tramp}"),
    "    br x16",
    seen = sym seen,
    tramp = sym TRAMPOLINE,
    eq_speaking_entry = sym eq_speaking_entry,
);

pub fn install(image: &Image) -> String {
    let found = match locate(image) {
        Ok(found) => found,
        Err(error) => return format!("speaking: {error}"),
    };
    let _ = FOUND.set(found);
    #[cfg(target_arch = "aarch64")]
    let detour = eq_speaking_entry as *const () as usize;
    #[cfg(target_arch = "x86_64")]
    let detour = detour as *const () as usize;
    // SAFETY: the target is the engine event handler, and the detour forwards its arguments and return slot.
    if let Err(error) = unsafe { Hook::install(found.handler, detour, &TRAMPOLINE) } {
        return format!("speaking: hook failed: {error}");
    }
    format!(
        "speaking: hooked the engine event handler at {:#x}",
        found.handler - image.base
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_speaking() {
        use crate::utils::pins::{Address, Id, Offset, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let found = locate(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "speaking");
            pins.pin("handler", Some(Address(found.handler - image.base)));
            pins.pin("kind", Some(Id(found.kind as usize)));
            pins.pin("user_id_offset", Some(Offset(found.user_id)));
            pins.pin("flags_offset", Some(Offset(found.flags)));
        }
    }
}
