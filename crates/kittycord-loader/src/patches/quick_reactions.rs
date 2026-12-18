use std::sync::atomic::{AtomicUsize, Ordering};

use crate::utils::arguments::{self, Abi};
use crate::utils::flow;
use crate::utils::image::{Image, Slots};
use crate::utils::ops::{self, Insn, Op, Operand, Reg, Target};

pub const SHIPPED: u8 = 3;
pub const MOST: u8 = 20;
const REACH: usize = 10;

static TAKE: AtomicUsize = AtomicUsize::new(0);

fn through_outlined(image: &Image, target: usize) -> Option<usize> {
    if !image.arm64 {
        return Some(target);
    }
    let (start, end) = image.function_bounds(target)?;
    if start != target || end - start > 48 * 4 {
        return Some(target);
    }
    let steps = ops::code(image, start, end);
    let end_at = steps
        .iter()
        .position(|step| matches!(step.op, Op::Jump(_) | Op::Return | Op::Call(_) | Op::Branch(_)))?;
    if steps
        .iter()
        .take(end_at)
        .any(|step| matches!(step.op, Op::Move { dst, src } if dst.0 == 29 && src.0 == 31))
    {
        return Some(target);
    }
    match steps[end_at].op {
        Op::Jump(Target::Direct(tail)) if tail != target => Some(tail),
        Op::Return => None,
        _ => Some(target),
    }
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

fn slot_zero(abi: Abi) -> Option<Reg> {
    let registers = flow::argument_registers(abi);
    if abi == Abi::Arm64 {
        registers.first().copied()
    } else {
        registers.get(1).copied()
    }
}

fn read_count(arm64: bool, code: [u8; 4]) -> Option<u8> {
    if !arm64 {
        return (code[1..] == [0, 0, 0]).then_some(code[0]);
    }
    let word = u32::from_le_bytes(code);
    if word & 0x7FE0_0000 != 0x5280_0000 {
        return None;
    }
    u8::try_from((word >> 5) & 0xFFFF).ok()
}

fn with_count(arm64: bool, code: [u8; 4], count: u8) -> [u8; 4] {
    if !arm64 {
        return u32::from(count).to_le_bytes();
    }
    let word = u32::from_le_bytes(code) & !(0xFFFF << 5);
    (word | u32::from(count) << 5).to_le_bytes()
}

fn store_field(step: &Insn, base: Reg, offset: i64) -> bool {
    matches!(step.op, Op::Store { mem, .. } if mem.base == Some(base) && mem.offset == offset)
}

fn take_store(abi: Abi, steps: &[Insn], at: usize) -> Option<usize> {
    let three = u64::from(SHIPPED);
    let (store, code) = match steps[at].op {
        Op::Store {
            src: Operand::Imm(value),
            ..
        } if value == three as i64 => (at, steps[at].at + steps[at].len.checked_sub(4)?),
        Op::Immediate { dst, value } if value == three => {
            let stored = steps[at + 1..].iter().position(|step| match step.op {
                Op::Store {
                    src: Operand::Reg(from),
                    ..
                } => from == dst,
                Op::Store { pair: Some(pair), .. } => pair == dst,
                _ => false,
            })?;
            if steps[at + 1..at + 1 + stored]
                .iter()
                .any(|step| step.writes & dst.bit() != 0)
            {
                return None;
            }
            (at + 1 + stored, steps[at].at)
        }
        _ => return None,
    };
    let (base, field) = match steps[store].op {
        Op::Store {
            mem,
            pair: None,
            size: 8,
            ..
        } => (mem.base?, mem.offset),
        Op::Store {
            mem,
            pair: Some(_),
            size: 8,
            ..
        } => (mem.base?, mem.offset + 8),
        _ => return None,
    };
    let call = store + steps[store..].iter().position(|step| matches!(step.op, Op::Call(_)))?;
    if steps[store + 1..call].iter().any(|step| step.writes & base.bit() != 0) {
        return None;
    }
    let arg = slot_zero(abi)?;
    let start = if base == arg {
        0
    } else {
        let last = steps[..call].iter().rev().find(|step| step.writes & arg.bit() != 0)?;
        match last.op {
            Op::Add { dst, src, imm } if dst == arg && src == base => imm,
            _ => return None,
        }
    };
    if field <= start {
        return None;
    }
    let mut laid_out = steps[at..store].iter().any(|step| store_field(step, base, start));
    for step in steps[..at].iter().rev() {
        let offset = match step.op {
            Op::Store { mem, .. } if mem.base == Some(base) => mem.offset,
            _ => break,
        };
        if offset < start || offset >= field {
            return None;
        }
        laid_out |= offset == start;
    }
    laid_out.then_some(code)
}

fn take_site(image: &Image, abi: Abi, func: usize) -> Option<usize> {
    let (start, end) = image.function_bounds(func)?;
    if start != func {
        return None;
    }
    let steps = ops::code(image, start, end);
    let tests = steps
        .windows(2)
        .filter(|pair| {
            matches!(
                pair[0].op,
                Op::Compare {
                    lhs: Operand::Imm(3),
                    ..
                } | Op::Compare {
                    rhs: Operand::Imm(3),
                    ..
                }
            ) && matches!(pair[1].op, Op::Branch(_))
        })
        .count();
    if tests != 1 {
        return None;
    }
    let takes: Vec<usize> = (0..steps.len())
        .filter_map(|at| {
            let lo = at.saturating_sub(REACH);
            let hi = (at + REACH).min(steps.len());
            take_store(abi, &steps[lo..hi], at - lo)
        })
        .collect();
    let [take] = takes[..] else {
        return None;
    };
    let code: [u8; 4] = image.read(take, 4)?.try_into().ok()?;
    (read_count(image.arm64, code) == Some(SHIPPED)).then_some(take)
}

pub fn locate_quick_reactions(image: &Image) -> Result<usize, String> {
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("quick reactions"))?;
    let takes = |callees: Vec<usize>| -> Vec<usize> {
        let mut callees = callees;
        callees.sort_unstable();
        callees.dedup();
        callees
            .into_iter()
            .filter_map(|callee| take_site(image, abi, callee))
            .collect()
    };
    let source = |file: &[u8]| -> Vec<usize> {
        image
            .functions_in_file(file)
            .into_iter()
            .map(|(start, _)| start)
            .collect()
    };
    let direct = takes(
        source(b"chat/list.rs")
            .into_iter()
            .flat_map(|start| callees(image, start))
            .collect(),
    );
    if !direct.is_empty() {
        return single(direct, "quick reaction take");
    }
    let deeper = takes(
        source(b"chat/state.rs")
            .into_iter()
            .flat_map(|start| callees(image, start))
            .flat_map(|callee| callees(image, callee))
            .collect(),
    );
    if !deeper.is_empty() {
        return single(deeper, "quick reaction take");
    }
    let modal = takes(
        source(b"chat/modal.rs")
            .into_iter()
            .flat_map(|start| callees(image, start))
            .collect(),
    );
    single(modal, "quick reaction take")
}

fn single(mut values: Vec<usize>, what: &str) -> Result<usize, String> {
    let count = values.len();
    match count {
        1 => Ok(values.remove(0)),
        _ => Err(format!("{what} not unique ({count} matches)")),
    }
}

pub fn ready() -> bool {
    TAKE.load(Ordering::Acquire) != 0
}

pub fn set(count: Option<u8>) -> bool {
    let at = TAKE.load(Ordering::Acquire);
    if at == 0 {
        return false;
    }
    let wanted = count.unwrap_or(SHIPPED).clamp(1, MOST);
    let code = unsafe { std::ptr::read_unaligned(at as *const [u8; 4]) };
    let Some(held) = read_count(cfg!(target_arch = "aarch64"), code).filter(|held| (1..=MOST).contains(held)) else {
        crate::log(&format!("quick reactions: {at:#x} no longer holds a take count"));
        return false;
    };
    if held == wanted {
        return true;
    }
    if !unsafe { crate::utils::sys::write_code(at, &with_count(cfg!(target_arch = "aarch64"), code, wanted)) } {
        crate::log(&format!("quick reactions: could not write {at:#x}"));
        return false;
    }
    true
}

pub fn install(image: &Image) -> String {
    match locate_quick_reactions(image) {
        Ok(at) => {
            TAKE.store(at, Ordering::Release);
            format!("quick reactions: patched the take at {:#x}", at - image.base)
        }
        Err(error) => format!("quick reactions: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Pins};

    #[test]
    fn locates_the_quick_reaction_take() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let found = locate_quick_reactions(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "quick_reactions");
            pins.pin("take", Some(Address(found - image.base)));
        }
    }
}
