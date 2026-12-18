use iced_x86::{Code, Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};

use crate::plugins::{Dev, Plugin};
use crate::utils::arm64::{self, Addressing, Ins};
use crate::utils::image::{Image, Survivors, choose};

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
const ARG: Register = Register::RCX;
#[cfg(windows)]
const WINDOW: usize = 0x800;
#[cfg(target_os = "linux")]
const ARG: Register = Register::RDI;
#[cfg(target_os = "linux")]
const WINDOW: usize = 0x120;
#[cfg(target_os = "macos")]
const ARG: Register = Register::RDI;
#[cfg(target_os = "macos")]
const WINDOW: usize = 0x400;

pub fn disable(image: &Image) -> String {
    let (state, never) = match locate(image, ARG) {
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
fn locate(image: &Image, arg: Register) -> Result<(usize, Vec<u8>), String> {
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
        let code: Vec<Instruction> = Decoder::with_ip(
            64,
            image.read(target, end - target).unwrap_or_default(),
            target as u64,
            DecoderOptions::NONE,
        )
        .into_iter()
        .collect();
        let immediates: Vec<u64> = code
            .iter()
            .flat_map(|ins| (0..ins.op_count()).filter_map(move |op| ins.try_immediate(op).ok()))
            .collect();
        let zeroes = |ins: &Instruction| {
            ins.mnemonic() == Mnemonic::Xor
                && (ins.op0_register(), ins.op1_register()) == (Register::EAX, Register::EAX)
        };
        let checks = |ins: &Instruction| {
            matches!(ins.mnemonic(), Mnemonic::Cmp | Mnemonic::Test)
                || (ins.op0_kind() == OpKind::NearBranch64 && !matches!(ins.mnemonic(), Mnemonic::Jmp | Mnemonic::Call))
        };
        let never = code
            .windows(3)
            .enumerate()
            .find_map(|(at, tail)| {
                let [store, mov, ret] = tail else {
                    return None;
                };
                let returns_zero = store.code() == Code::Mov_rm32_r32
                    && (store.memory_base(), store.memory_index(), store.memory_displacement64())
                        == (arg, Register::None, 0)
                    && store.op1_register() == Register::EAX
                    && mov.mnemonic() == Mnemonic::Mov
                    && (mov.op0_register(), mov.op1_register()) == (Register::RAX, arg)
                    && ret.code() == Code::Retnq;
                if !returns_zero {
                    return None;
                }
                let xor = code[..at]
                    .iter()
                    .rev()
                    .find(|ins| !checks(ins))
                    .filter(|ins| zeroes(ins))
                    .or_else(|| {
                        code.iter().enumerate().find_map(|(i, ins)| {
                            (zeroes(ins)
                                && code[i + 1..]
                                    .iter()
                                    .take_while(|ins| checks(ins))
                                    .any(|ins| ins.near_branch_target() == store.ip()))
                            .then_some(ins)
                        })
                    })?;
                let mut bytes = image.read(xor.ip() as usize, xor.len())?.to_vec();
                bytes.extend(image.read(store.ip() as usize, (ret.next_ip() - store.ip()) as usize)?);
                Some(bytes)
            })
            .ok_or("no zeroing tail")?;
        if immediates.contains(&EXPIRY) && immediates.contains(&NAG) {
            Ok((target, never))
        } else {
            Err("expiry constants missing".to_owned())
        }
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
        let bytes = image.read(start, end - start).ok_or("unreadable function")?;
        let mut regs = [0u64; 32];
        let mut seen = Vec::new();
        let mut decoded = Vec::with_capacity(bytes.len() / 4);
        for (i, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
            let at = start + i * 4;
            let word = u32::from_le_bytes(*chunk);
            let ins = arm64::decode(word, at);
            match ins {
                Ins::Mov { rd, imm } if rd < 31 => {
                    regs[rd as usize] = imm;
                    seen.push(imm);
                }
                Ins::Movk { rd, imm, shift } if rd < 31 => {
                    let r = rd as usize;
                    regs[r] = (regs[r] & !(0xffffu64 << shift)) | (u64::from(imm) << shift);
                    seen.push(regs[r]);
                }
                _ => {}
            }
            decoded.push((at, word, ins));
        }
        if !seen.contains(&EXPIRY) || !seen.contains(&NAG) {
            return Err("expiry constants missing".to_owned());
        }
        // Look for the no-expiry return tail: either `str wzr, [x8]; ret` (sret), `str wzr, [x0]; ret`,
        // or `mov w0, #0; ret` (register return).
        let never = decoded
            .windows(2)
            .find_map(|pair| match (pair[0], pair[1]) {
                (
                    (
                        _,
                        w0,
                        Ins::Store {
                            rt: 31,
                            rn: 8 | 0,
                            offset: 0,
                            size: 4 | 8,
                            mode: Addressing::Offset,
                            simd: false,
                        },
                    ),
                    (_, w1, Ins::Ret),
                ) => Some([w0.to_le_bytes(), w1.to_le_bytes()].concat()),
                ((_, w0, Ins::Mov { rd: 0, imm: 0 }), (_, w1, Ins::Ret)) => {
                    Some([w0.to_le_bytes(), w1.to_le_bytes()].concat())
                }
                _ => None,
            })
            .ok_or("no zeroing tail")?;
        Ok((target, never))
    })
    .named("build expiry: locator")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::Pins;

    #[test]
    fn locates_the_expiry_state() {
        for (variable, arg) in [
            ("KITTYCORD_TEST_PE", Register::RCX),
            ("KITTYCORD_TEST_ELF", Register::RDI),
            ("KITTYCORD_TEST_MACHO", Register::RDI),
        ] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let (at, never) = locate(&image, arg).unwrap_or_else(|refusal| panic!("{variable}: {refusal}"));
            assert_eq!(never.len(), 8, "{variable}");
            Pins::open(&image, "build_expiry").address("state", at);
        }
    }
}
