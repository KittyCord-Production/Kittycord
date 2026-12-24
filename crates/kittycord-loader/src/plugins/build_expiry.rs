use std::ops::ControlFlow;

use iced_x86::{Code, Decoder, DecoderOptions};

use crate::plugins::{Dev, Plugin};
use crate::utils::flow::{self, Value};
use crate::utils::image::{Image, Survivors, choose};
use crate::utils::ops::{Flags, Op, Operand, Reg};

pub static PLUGIN: Plugin = define_plugin! {
    name: "NoBuildExpiry",
    description: "Keep using this Discord build after it expires.",
    authors: &[Dev { name: "thororen", id: 848339671629299742 }],
    tags: &["Utility"],
    restart_needed: true,
    required: true,
};

const EXPIRY: u64 = 0x4819_0800;
const NAG: u64 = 0x240C_8400;
#[cfg(windows)]
const WINDOW: usize = 0x800;
#[cfg(target_os = "linux")]
const WINDOW: usize = 0x120;
#[cfg(target_os = "macos")]
const WINDOW: usize = 0x400;

pub fn disable(image: &Image) -> String {
    let (state, never) = match locate(image) {
        Ok(found) => found,
        Err(error) => return error,
    };
    // SAFETY: the unique candidate is a function called next to the build_expiry.rs
    // column 49 function, and gets its own position-independent no-expiry tail as its entry.
    if unsafe { image.write(state, &never) } {
        format!("build expiry: disabled at {state:#x}")
    } else {
        format!("build expiry: could not patch {state:#x}")
    }
}

// The expiry state fn shares its callers with a build_expiry.rs fn, on Linux through the GOT.
fn locate(image: &Image) -> Result<(usize, Vec<u8>), String> {
    if image.arm64 {
        return locate_arm64(image);
    }
    let functions = image.functions_in_file(b"build_expiry.rs");
    let mut targets = Vec::new();
    for caller in functions.iter().flat_map(|&(start, _)| image.callers(start)) {
        let Some((start, end)) = image.function_bounds(caller) else {
            continue;
        };
        let Some(bytes) = image.read(start, end - start) else {
            continue;
        };
        for ins in Decoder::with_ip(64, bytes, start as u64, DecoderOptions::NONE) {
            match ins.code() {
                Code::Call_rel32_64 => targets.push(ins.near_branch_target() as usize),
                Code::Call_rm64 if ins.is_ip_rel_memory_operand() => {
                    if let Some(slot) = image.read(ins.ip_rel_memory_address() as usize, 8) {
                        targets.push(usize::from_le_bytes(slot.try_into().unwrap()));
                    }
                }
                _ => {}
            }
        }
    }
    targets.sort_unstable();
    targets.dedup();
    // Leaf functions have no unwind entry, so their window stops at the next callee.
    choose(targets.iter().enumerate(), Survivors::One, |(i, &target)| {
        let next = targets.get(i + 1).copied().unwrap_or(usize::MAX);
        let end = image
            .function_bounds(target)
            .map_or(target.saturating_add(WINDOW).min(next), |(_, end)| end);
        Ok((target, never(image, target, end)?))
    })
    .named("build expiry: locator")
}

fn locate_arm64(image: &Image) -> Result<(usize, Vec<u8>), String> {
    let functions = image.functions_in_file(b"build_expiry.rs");
    let mut targets = Vec::new();
    for caller in functions.iter().flat_map(|&(start, _)| image.call_refs(start)) {
        let Some((start, end)) = image.function_bounds(caller) else {
            continue;
        };
        for (_, target) in image.calls_in(start, end) {
            if image.function_bounds(target).is_some_and(|(from, _)| from == target) {
                targets.push(target);
            }
        }
    }
    targets.sort_unstable();
    targets.dedup();
    choose(targets.iter().copied(), Survivors::One, |target| {
        let (start, end) = image
            .function_bounds(target)
            .filter(|&(from, _)| from == target)
            .ok_or("no function bounds")?;
        Ok((target, never(image, start, end)?))
    })
    .named("build expiry: locator")
}

fn never(image: &Image, start: usize, end: usize) -> Result<Vec<u8>, String> {
    let mut seen = Vec::new();
    let mut zeroed = None;
    let mut zero_targets = Vec::new();
    let mut tail = None;
    let mut never = None;
    flow::walk_with_output::<()>(image, start, end, |insn, state| {
        let read = (0..Reg::COUNT as u8).map(Reg).filter(|reg| insn.reads & reg.bit() != 0);
        seen.extend(read.map(|reg| state.value(reg)));
        if let Flags::Compared(compared) = insn.flags {
            seen.push(state.operand(compared.rhs));
        }
        match insn.op {
            Op::Add { imm, .. } => {
                seen.push(Value::Constant(imm as u64));
                tail = None;
            }
            Op::Immediate { dst, value: 0 } => {
                zeroed = image.read(insn.at, insn.len).map(|bytes| (dst, bytes));
                tail = (image.arm64 && dst == Reg(0)).then_some((&[][..], insn.at));
            }
            Op::Branch(target) => {
                if zeroed.is_some_and(|(zero, _)| state.value(zero) == Value::Constant(0)) {
                    zero_targets.push(target);
                }
                tail = None;
            }
            Op::Store {
                src,
                pair: None,
                mem,
                size: 4 | 8,
            } if (state.operand(src) == Value::Constant(0) || zero_targets.contains(&insn.at))
                && matches!(state.address(mem, 0), Value::Output | Value::Argument(0)) =>
            {
                tail = match src {
                    Operand::Reg(reg) if reg != Reg::ZERO => zeroed
                        .filter(|&(zero, _)| zero == reg)
                        .map(|(_, zeroing)| (zeroing, insn.at)),
                    _ => Some((&[][..], insn.at)),
                };
            }
            Op::Move { dst: Reg(0), src } if state.value(src) == Value::Output => {}
            Op::Return => {
                if let Some((zeroing, store)) = tail.take()
                    && never.is_none()
                    && let Some(rest) = image.read(store, insn.next() - store)
                {
                    never = Some([zeroing, rest].concat());
                }
            }
            _ => tail = None,
        }
        ControlFlow::Continue(())
    });
    if !seen.contains(&Value::Constant(EXPIRY)) || !seen.contains(&Value::Constant(NAG)) {
        return Err("expiry constants missing".to_owned());
    }
    never.ok_or_else(|| "no zeroing tail".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::Pins;

    #[test]
    fn locates_the_expiry_state() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let (at, never) = locate(&image).unwrap_or_else(|refusal| panic!("{variable}: {refusal}"));
            assert_eq!(never.len(), 8, "{variable}");
            Pins::open(&image, "build_expiry").address("state", at);
        }
    }
}
