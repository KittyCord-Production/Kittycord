use std::collections::{BTreeSet, HashMap};

use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};

use crate::utils::arm64::{self, Ins};
use crate::utils::image::{Arm64Jumps, Arm64Rule, Callees, Follow, Image, Own};
use crate::utils::ops::{self, Op, Target};

pub(super) const BL_CALLS: Callees = Callees {
    arm64: Arm64Rule {
        jumps: Arm64Jumps::Skipped,
        ..Callees::CALLS.arm64
    },
    ..Callees::CALLS
};

pub(super) const OUTSIDE_CALLS: Callees = Callees {
    own: Own::Dropped(Follow::Nothing),
    ..Callees::CALLS
};

pub(super) const OUTSIDE_DIRECT_AND_SLOT_CALLS: Callees = Callees {
    own: Own::Dropped(Follow::Nothing),
    ..Callees::DIRECT_AND_SLOT_CALLS
};

pub const FEW_CALLERS_SITES_MAX: u32 = 1024;

pub(super) fn read_u32(image: &Image, addr: usize) -> Option<u32> {
    Some(u32::from_le_bytes(image.read(addr, 4)?.try_into().ok()?))
}

pub(crate) fn functions_referencing(image: &Image, needle: &[u8]) -> BTreeSet<usize> {
    image
        .find(needle)
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_start(site))
        .collect()
}

pub(super) fn literal_loads(image: &Image, needle: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    for hit in image.find(needle) {
        let mut loads: Vec<(usize, usize)> = image.lea_refs(hit).into_iter().map(|site| (site, hit)).collect();
        if loads.is_empty() {
            for addr in hit.saturating_sub(512)..hit {
                for site in image.lea_refs(addr) {
                    loads.push((site, addr));
                }
            }
        }
        if let Some(closest) = loads.iter().map(|&(_, target)| target).max() {
            out.extend(
                loads
                    .into_iter()
                    .filter(|&(_, target)| target == closest)
                    .map(|(site, _)| site),
            );
        }
    }
    out
}

pub(super) fn literal_functions(image: &Image, needle: &[u8]) -> BTreeSet<usize> {
    literal_loads(image, needle)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect()
}

pub(super) fn through_outlined(image: &Image, target: usize) -> Option<usize> {
    if !image.arm64 {
        return Some(target);
    }
    let (start, end) = image.function_bounds(target)?;
    if start != target || end - start > 48 * 4 {
        return Some(target);
    }
    let steps = ops::code(image, start, end);
    let Some(end_at) = steps
        .iter()
        .position(|step| matches!(step.op, Op::Jump(_) | Op::Return | Op::Call(_) | Op::Branch(_)))
    else {
        return Some(target);
    };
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

/// Find every `ADRP + ADD` materialized address inside `[start, end)`.
pub(super) fn adrp_add_targets(image: &Image, start: usize, end: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut pc = start;
    while pc + 8 <= end {
        if let (Some(w0), Some(w1)) = (read_u32(image, pc), read_u32(image, pc + 4))
            && let (Ins::Adrp { rd, page }, Ins::Add { rn, imm, .. }) =
                (arm64::decode(w0, pc), arm64::decode(w1, pc + 4))
            && rd == rn
            && imm >= 0
        {
            out.push((pc, page.wrapping_add(imm as usize)));
        }
        pc += 4;
    }
    out
}

pub(super) fn x86_code(image: &Image, start: usize, end: usize) -> Vec<Instruction> {
    let Some(bytes) = end.checked_sub(start).and_then(|len| image.read(start, len)) else {
        return Vec::new();
    };
    Decoder::with_ip(64, bytes, start as u64, DecoderOptions::NONE)
        .into_iter()
        .collect()
}

pub(super) fn box_pool_make_mut(image: &Image) -> Option<(usize, Vec<usize>)> {
    image
        .functions_at_column(b"leyline/src/box_pool.rs", 47)
        .into_iter()
        .map(|(start, _)| (start, image.callers(start)))
        .max_by_key(|(start, callers)| (callers.len(), *start))
}

pub(super) fn box_pool_click_field(image: &Image, callers: &[usize]) -> Result<usize, Vec<(usize, usize)>> {
    let mut fields: HashMap<usize, usize> = HashMap::new();
    for &site in callers {
        let field = if image.arm64 {
            arm_click_field(image, site)
        } else {
            x86_click_field(image, site)
        };
        if let Some(field) = field {
            *fields.entry(field).or_default() += 1;
        }
    }
    let mut counted: Vec<(usize, usize)> = fields.into_iter().map(|(field, count)| (count, field)).collect();
    counted.sort_unstable();
    match counted[..] {
        [.., (second, _), (first, field)] if first > 2 * second => Ok(field),
        [(first, field)] if first > 2 => Ok(field),
        _ => Err(counted),
    }
}

fn arm_click_field(image: &Image, site: usize) -> Option<usize> {
    let words: Vec<Ins> = (site..site + 0x60)
        .step_by(4)
        .filter_map(|pc| Some(arm64::decode(read_u32(image, pc)?, pc)))
        .collect();
    words
        .iter()
        .skip(1)
        .take(3)
        .find_map(|ins| match *ins {
            Ins::Load {
                rn: 0,
                offset,
                size: 8,
                simd: false,
                ..
            } if offset > 0 => Some(offset as usize),
            _ => None,
        })
        .filter(|&field| {
            words.iter().any(
                |ins| matches!(*ins, Ins::Store { offset, size: 8, simd: false, .. } if offset as usize == field + 8),
            )
        })
}

fn x86_click_field(image: &Image, site: usize) -> Option<usize> {
    let bytes = image.read(site, 0x60)?;
    let decode = || Decoder::with_ip(64, bytes, site as u64, DecoderOptions::NONE).into_iter();
    let field = decode().skip(1).take(4).find_map(|next| {
        (next.mnemonic() == Mnemonic::Mov
            && next.op1_kind() == OpKind::Memory
            && next.memory_base() == Register::RAX
            && next.memory_index() == Register::None
            && next.memory_displacement64() > 0)
            .then(|| next.memory_displacement64() as usize)
    })?;
    let mut code = decode();
    let mut previous = code.next()?;
    code.any(|next| {
        let first = std::mem::replace(&mut previous, next);
        first.mnemonic() == Mnemonic::Lea
            && first.is_ip_rel_memory_operand()
            && next.mnemonic() == Mnemonic::Mov
            && next.op0_kind() == OpKind::Memory
            && next.op1_register() == first.op0_register()
            && next.memory_displacement64() as usize == field + 8
    })
    .then_some(field)
}

/// Follow up to 3 unconditional tail-jump thunks.
pub(super) fn follow_tail_branches(image: &Image, mut func: usize) -> usize {
    for _ in 0..3 {
        let Some((start, end)) = image.function_bounds(func) else {
            break;
        };
        // Only follow pure thunk functions (very small body ending in a jump).
        match last_external_b(image, func) {
            Some(next) if end - start <= 0x20 => func = next,
            _ => break,
        }
    }
    func
}

pub(super) fn x86_body(image: &Image, func: usize) -> Option<((usize, usize), Vec<Instruction>)> {
    let (start, end) = image.function_bounds(func)?;
    Some(((start, end), x86_code(image, start, end)))
}

pub(super) fn x86_has_immediate(ins: &Instruction, value: u64) -> bool {
    (0..ins.op_count()).any(|op| {
        matches!(
            ins.op_kind(op),
            OpKind::Immediate8
                | OpKind::Immediate16
                | OpKind::Immediate32
                | OpKind::Immediate64
                | OpKind::Immediate8to16
                | OpKind::Immediate8to32
                | OpKind::Immediate8to64
                | OpKind::Immediate32to64
        ) && ins.immediate(op) == value
    })
}

pub(super) fn x86_entry(image: &Image, target: usize, arguments: usize) -> Result<usize, String> {
    if !image.arm64 {
        crate::utils::arguments::forwards(image, target, arguments)
            .map_err(|refusal| refusal.describe("hook target"))?;
    }
    Ok(target)
}

pub(super) const FMOV_S0_1_0: u32 = 0x1e2e_1000;

pub(super) fn unique_caller_of(image: &Image, func: usize, label: &str) -> Result<usize, String> {
    let mut callers: Vec<usize> = image
        .call_refs(func)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    callers.sort_unstable();
    callers.dedup();
    match callers[..] {
        [only] => Ok(only),
        _ => Err(format!("{label} not unique ({} matches)", callers.len())),
    }
}

pub(super) fn unique_caller(image: &Image, func: usize, label: &str) -> Result<usize, String> {
    if image.arm64 || !image.call_refs(func).is_empty() {
        return unique_caller_of(image, func, label);
    }
    let callers: BTreeSet<usize> = image
        .callers(func)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    match callers.into_iter().collect::<Vec<_>>()[..] {
        [only] => Ok(only),
        ref all => Err(format!("{label} not unique ({} matches)", all.len())),
    }
}

#[derive(Debug, Clone, Copy)]
pub struct LivePatchTarget {
    pub site: usize,
    pub orig_word: u32,
    pub enabled_word: u32,
}

pub(super) fn external_callees_of(image: &Image, func: usize) -> Vec<usize> {
    let mut out = image.callees(func, Callees::OUTSIDE_DIRECT);
    out.sort_unstable();
    out.dedup();
    out
}

pub(super) fn last_external_b(image: &Image, func: usize) -> Option<usize> {
    let (s, e) = image.function_bounds(func)?;
    ops::code(image, s, e).into_iter().rev().find_map(|insn| match insn.op {
        Op::Jump(Target::Direct(target)) if !(s..e).contains(&target) => Some(target),
        _ => None,
    })
}
