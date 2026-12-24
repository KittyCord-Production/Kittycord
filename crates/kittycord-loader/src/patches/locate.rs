use std::collections::{BTreeSet, HashMap};
use std::ops::ControlFlow;

use iced_x86::{Decoder, DecoderOptions, Instruction, OpKind};

use crate::utils::flow::{self, Holder, Value};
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

pub(super) fn box_pool_click_field(
    image: &Image,
    make_mut: usize,
    callers: &[usize],
) -> Result<usize, Vec<(usize, usize)>> {
    let mut fields: HashMap<usize, usize> = HashMap::new();
    for &site in callers {
        let mut field = None;
        let mut mutable = if image.arm64 { None } else { Some(make_mut) };
        // Linux can load the message's vtable before the call.
        let start = if image.arm64 {
            site
        } else {
            image.function_start(site).unwrap_or(site)
        };
        let stored = flow::walk(image, start, site + 0x60, |insn, state| {
            if insn.at < site {
                return ControlFlow::Continue(());
            }
            if let Op::Call(Target::Direct(callee)) = insn.op
                && image.arm64
                && state.argument(0) == Value::Returned(Some(make_mut))
            {
                mutable = Some(callee);
            }
            let (Op::Load { mem, size, .. } | Op::Store { mem, size, .. }) = insn.op else {
                return ControlFlow::Continue(());
            };
            match (insn.op, field) {
                (Op::Load { pair: None, .. }, None) => {
                    if let Value::Loaded {
                        from: Holder::Returned(Some(callee)),
                        offset,
                        ..
                    } = state.load(mem, 0, size)
                        && Some(callee) == mutable
                    {
                        field = Some(offset);
                    }
                }
                (Op::Store { src, size: 8, .. }, Some(field))
                    if field > 0
                        && mem.accessed() == field + 8
                        && (image.arm64 || matches!(state.operand(src), Value::Address(_))) =>
                {
                    return ControlFlow::Break(field as usize);
                }
                _ => {}
            }
            ControlFlow::Continue(())
        });
        if let Some(field) = stored {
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

/// Follow up to 3 unconditional tail-jump thunks.
pub(crate) fn follow_tail_branches(image: &Image, mut func: usize) -> usize {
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
