use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};

use super::locate::{functions_referencing, x86_code};
use crate::utils::arguments::{self, Abi};
use crate::utils::flow;
use crate::utils::image::Image;
use crate::utils::ops::{self, Op, Reg, Target};

struct StoredPatch {
    site: usize,
    original: Vec<u8>,
    patched: Vec<u8>,
}

static AUTO_PAUSE: Mutex<Option<StoredPatch>> = Mutex::new(None);
static IDLE: Mutex<Option<StoredPatch>> = Mutex::new(None);
static AUTO_READY: AtomicBool = AtomicBool::new(false);
static IDLE_READY: AtomicBool = AtomicBool::new(false);
static AUTO_ON: AtomicBool = AtomicBool::new(false);
static IDLE_ON: AtomicBool = AtomicBool::new(false);

fn single<T>(mut values: Vec<T>, what: &str) -> Result<T, String> {
    let count = values.len();
    match values.len() {
        1 => Ok(values.remove(0)),
        _ => Err(format!("{what} not unique ({count} matches)")),
    }
}

fn takes_slot(op: Op, base: Reg, offset: i64) -> bool {
    match op {
        Op::Add { src, imm, .. } => src == base && imm == offset,
        Op::Load { mem, .. } => mem.base == Some(base) && mem.offset == offset,
        Op::Move { src, .. } => src == base && offset == 0,
        _ => false,
    }
}

pub fn locate_auto_pause(image: &Image) -> Result<usize, String> {
    const REACH: usize = 3;
    if image.arm64 {
        return Err("arm64 not supported yet".to_owned());
    }
    let hits: Vec<usize> = functions_referencing(image, b"spotify: playback auto paused")
        .into_iter()
        .collect();
    let [func] = hits[..] else {
        return Err(format!("spotify auto pause not unique ({} matches)", hits.len()));
    };
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("spotify auto pause"))?;
    let this = flow::argument_registers(abi)[0];
    let sites = image.call_refs(func);
    if sites.is_empty() {
        return Err(format!("spotify auto pause at {func:#x} has no callers"));
    }
    for site in sites {
        let (start, end) = image
            .function_bounds(site)
            .ok_or_else(|| format!("spotify auto pause call {site:#x} is outside a function"))?;
        let steps = ops::code(image, start, end);
        let at = steps
            .iter()
            .position(|step| step.at == site)
            .ok_or_else(|| format!("spotify auto pause call {site:#x} does not decode"))?;
        let (reg, base, offset) = match at.checked_sub(1).map(|previous| steps[previous].op) {
            Some(Op::Add { dst, src, imm }) => (dst, src, imm),
            Some(Op::Move { dst, src }) if src == Reg::SP => (dst, src, 0),
            _ => {
                return Err(format!("spotify auto pause call {site:#x} passes no local's address"));
            }
        };
        let kept = steps[at + 1..]
            .iter()
            .take(REACH)
            .any(|step| takes_slot(step.op, base, offset));
        if reg != this || !kept {
            return Err(format!("spotify auto pause call {site:#x} gives its argument away"));
        }
    }
    Ok(func)
}

fn calls_of(image: &Image, start: usize, end: usize) -> Vec<usize> {
    ops::code(image, start, end)
        .into_iter()
        .filter_map(|insn| match insn.op {
            Op::Call(Target::Direct(target)) => Some(target),
            _ => None,
        })
        .collect()
}

fn func_bounds(image: &Image, start: usize) -> Option<(usize, usize)> {
    let bounds = image.function_bounds(start)?;
    (bounds.0 == start).then_some(bounds)
}

fn presence_builders(image: &Image) -> Vec<usize> {
    let mut parents: Vec<usize> = image
        .functions_in_file(b"ops/presence.rs")
        .into_iter()
        .flat_map(|(start, end)| calls_of(image, start, end))
        .collect();
    parents.sort_unstable();
    parents.dedup();
    parents = parents
        .into_iter()
        .filter_map(|start| func_bounds(image, start))
        .filter(|&(start, end)| end - start <= 64)
        .flat_map(|(start, end)| calls_of(image, start, end))
        .collect();
    let mut builders: Vec<usize> = parents
        .into_iter()
        .filter_map(|start| func_bounds(image, start))
        .flat_map(|(start, end)| calls_of(image, start, end))
        .collect();
    builders.sort_unstable();
    builders.dedup();
    builders
}

fn frame_below_return(image: &Image, start: usize) -> Option<(u64, Option<u64>)> {
    let code = image.read(start, 12 * 15)?;
    let mut decoder = Decoder::with_ip(64, code, start as u64, DecoderOptions::NONE);
    let mut pushed = 0u64;
    for _ in 0..12 {
        let insn = decoder.decode();
        if insn.is_invalid() {
            return None;
        }
        match (insn.mnemonic(), insn.op0_kind(), insn.op1_kind()) {
            (Mnemonic::Push, OpKind::Register, _) => pushed += 8,
            (Mnemonic::Sub, OpKind::Register, OpKind::Immediate8to64 | OpKind::Immediate32to64)
                if insn.op0_register() == Register::RSP =>
            {
                let frame = pushed + insn.immediate(1);
                let next = decoder.decode();
                let rbp = (!next.is_invalid()
                    && next.mnemonic() == Mnemonic::Lea
                    && next.op0_kind() == OpKind::Register
                    && next.op0_register() == Register::RBP
                    && next.op1_kind() == OpKind::Memory
                    && next.memory_base() == Register::RSP
                    && next.memory_index() == Register::None)
                    .then_some(next.memory_displacement64());
                return Some((frame, rbp));
            }
            _ => return None,
        }
    }
    None
}

fn reads_idle_state(before: &[Instruction], state: Register) -> bool {
    let state_regs = |insn: &Instruction, candidates: &[Register]| {
        insn.mnemonic() == Mnemonic::Mov
            && insn.op0_kind() == OpKind::Register
            && insn.op1_kind() == OpKind::Register
            && candidates.contains(&insn.op1_register())
            && insn.op0_register().is_gpr64()
    };
    let mut states = vec![state];
    for insn in before {
        if state_regs(insn, &states) && !states.contains(&insn.op0_register()) {
            states.push(insn.op0_register());
        }
    }
    let memory_at = |insn: &Instruction, at: u64, sizes: &[usize]| {
        insn.op0_kind() == OpKind::Memory
            && states.contains(&insn.memory_base())
            && insn.memory_index() == Register::None
            && insn.memory_displacement64() == at
            && sizes.contains(&insn.memory_size().size())
    };
    let reads_idle = before.iter().any(|insn| {
        (insn.mnemonic() == Mnemonic::Cmp
            && insn.op0_kind() == OpKind::Memory
            && matches!(
                insn.op1_kind(),
                OpKind::Immediate8 | OpKind::Immediate8to32 | OpKind::Immediate32 | OpKind::Immediate32to64
            )
            && insn.immediate(1) == 0
            && memory_at(insn, 0, &[1, 4]))
            || (matches!(
                insn.mnemonic(),
                Mnemonic::Mov | Mnemonic::Movzx | Mnemonic::Movsx | Mnemonic::Movsxd
            ) && insn.op0_kind() == OpKind::Register
                && insn.op1_kind() == OpKind::Memory
                && states.contains(&insn.memory_base())
                && insn.memory_index() == Register::None
                && insn.memory_displacement64() == 0
                && [1, 4].contains(&insn.memory_size().size()))
    });
    let loads_since = before.iter().any(|insn| {
        matches!(
            insn.mnemonic(),
            Mnemonic::Mov | Mnemonic::Movzx | Mnemonic::Movsx | Mnemonic::Movsxd
        ) && insn.op0_kind() == OpKind::Register
            && insn.op1_kind() == OpKind::Memory
            && states.contains(&insn.memory_base())
            && insn.memory_index() == Register::None
            && insn.memory_displacement64() == 8
            && insn.memory_size().size() == 8
    });
    reads_idle && loads_since
}

pub fn locate_idle_activity(image: &Image) -> Result<usize, String> {
    const WIN64_SIXTH: u64 = 0x30;
    if image.arm64 {
        return Err("arm64 not supported yet".to_owned());
    }
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("spotify idle flag"))?;
    let (win64, state) = match abi {
        Abi::Win64 => (true, Register::RDX),
        Abi::SysV => (false, Register::RSI),
        Abi::Arm64 => return Err("arm64 not supported yet".to_owned()),
    };
    let mut sites = Vec::new();
    for start in presence_builders(image) {
        let Some((fs, fe)) = func_bounds(image, start) else {
            continue;
        };
        let shown_at = if win64 {
            let Some((frame, rbp)) = frame_below_return(image, start) else {
                continue;
            };
            let at = frame + WIN64_SIXTH;
            Some((at, rbp))
        } else {
            None
        };
        let insns = x86_code(image, fs, fe);
        for i in 0..insns.len().saturating_sub(2) {
            let Some([test, set, and]) = insns.get(i..i + 3) else {
                continue;
            };
            if test.mnemonic() != Mnemonic::Test
                || test.op0_kind() != OpKind::Register
                || test.op1_kind() != OpKind::Register
                || test.op0_register() != test.op1_register()
                || !test.op0_register().is_gpr64()
                || test.len() != 3
            {
                continue;
            }
            if set.mnemonic() != Mnemonic::Sete
                || set.op0_kind() != OpKind::Register
                || !set.op0_register().is_gpr8()
                || set.len() != 3
            {
                continue;
            }
            if and.mnemonic() != Mnemonic::And
                || and.op0_kind() != OpKind::Register
                || !and.op0_register().is_gpr8()
                || and.op0_register() != set.op0_register()
            {
                continue;
            }
            let valid = if win64 {
                and.op1_kind() == OpKind::Memory
                    && and.memory_index() == Register::None
                    && and.memory_size().size() == 1
                    && shown_at.is_some_and(|(at, rbp)| match and.memory_base() {
                        Register::RSP => and.memory_displacement64() == at,
                        Register::RBP => {
                            rbp.is_some_and(|offset| at.checked_sub(offset) == Some(and.memory_displacement64()))
                        }
                        _ => false,
                    })
            } else {
                and.op1_kind() == OpKind::Register && and.op1_register().full_register() == Register::R9
            };
            if !valid || !reads_idle_state(&insns[..i], state) {
                continue;
            }
            let at = test.ip() as usize + 1;
            if image.read(at, 1) == Some(&[0x85]) {
                sites.push(at);
            }
        }
    }
    sites.sort_unstable();
    sites.dedup();
    single(sites, "spotify idle flag")
}

pub fn ready_auto_pause() -> bool {
    AUTO_READY.load(Ordering::Acquire)
}

pub fn ready_idle() -> bool {
    IDLE_READY.load(Ordering::Acquire)
}

pub fn set_auto_pause(on: bool) {
    if AUTO_ON.swap(on, Ordering::AcqRel) == on {
        return;
    }
    toggle(&AUTO_PAUSE, on, "spotify auto pause");
}

pub fn set_idle(on: bool) {
    if IDLE_ON.swap(on, Ordering::AcqRel) == on {
        return;
    }
    toggle(&IDLE, on, "spotify idle activity");
}

fn toggle(slot: &Mutex<Option<StoredPatch>>, on: bool, what: &str) {
    let (site, bytes) = {
        let stored = slot.lock().unwrap_or_else(|error| error.into_inner());
        let Some(patch) = stored.as_ref() else {
            return;
        };
        (
            patch.site,
            if on {
                patch.patched.clone()
            } else {
                patch.original.clone()
            },
        )
    };
    if !unsafe { crate::utils::sys::write_code(site, &bytes) } {
        crate::log(&format!("{what}: could not write {site:#x}"));
    }
}

pub fn install(image: &Image) -> Vec<String> {
    let mut status = Vec::new();
    match locate_auto_pause(image) {
        Ok(site) => match read_original(image, site, 1) {
            Ok(original) => {
                *AUTO_PAUSE.lock().unwrap_or_else(|error| error.into_inner()) = Some(StoredPatch {
                    site,
                    original,
                    patched: vec![0xC3],
                });
                AUTO_READY.store(true, Ordering::Release);
                status.push(format!("spotify auto pause: patched at {:#x}", site - image.base));
            }
            Err(error) => status.push(format!("spotify auto pause: {error}")),
        },
        Err(error) => status.push(format!("spotify auto pause: {error}")),
    }
    match locate_idle_activity(image) {
        Ok(site) => match read_original(image, site, 1) {
            Ok(original) => {
                *IDLE.lock().unwrap_or_else(|error| error.into_inner()) = Some(StoredPatch {
                    site,
                    original,
                    patched: vec![0x39],
                });
                IDLE_READY.store(true, Ordering::Release);
                status.push(format!("spotify idle activity: patched at {:#x}", site - image.base));
            }
            Err(error) => status.push(format!("spotify idle activity: {error}")),
        },
        Err(error) => status.push(format!("spotify idle activity: {error}")),
    }
    status
}

fn read_original(image: &Image, site: usize, len: usize) -> Result<Vec<u8>, String> {
    image
        .read(site, len)
        .map(<[u8]>::to_vec)
        .ok_or_else(|| format!("{site:#x} is outside the image"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Pins};

    #[test]
    fn locates_the_spotify_auto_pause() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let site = locate_auto_pause(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "spotify_auto_pause");
            pins.pin("target", Some(Address(site - image.base)));
        }
    }

    #[test]
    fn locates_the_spotify_idle_flag() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let site = locate_idle_activity(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "spotify_idle");
            pins.pin("flag", Some(Address(site - image.base)));
        }
    }
}
