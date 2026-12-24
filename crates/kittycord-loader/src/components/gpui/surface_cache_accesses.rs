use std::ops::Range;

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::{locate, surface_resolver::x64_function};
use crate::utils::{
    arm64::{Addressing, Ins},
    image::Image,
};

const SLOT: usize = size_of::<usize>();
const ACCESS_STRIDE: usize = 40;

#[derive(Clone, Copy)]
pub(super) struct Accesses {
    rendered: usize,
    next: usize,
    field: usize,
    end: usize,
}

impl Accesses {
    pub(super) fn prepaint(image: &Image, entry: usize, frame_step: usize) -> Option<Self> {
        let (rendered, field, end) = if image.arm64 {
            let (start, end) = image.function_bounds(entry)?;
            let code = locate::decode_arm64(image, start, end.checked_sub(start)?).ok()?;
            arm_accesses(&code, 1, 2, frame_step)?
        } else {
            let code = x64_function(image, entry)?;
            let ([_, window, range, ..], _) = locate::abi(image);
            x64_accesses(&code, window, range, frame_step)?
        };
        Some(Self {
            rendered,
            next: rendered.checked_add(frame_step)?,
            field,
            end,
        })
    }

    pub(super) fn snapshot_size(self) -> usize {
        self.end - self.field
    }

    pub(super) fn paint(image: &Image, entry: usize, frame_step: usize) -> Option<Self> {
        let (rendered, field, end) = if image.arm64 {
            let (start, end) = image.function_bounds(entry)?;
            let code = locate::decode_arm64(image, start, end.checked_sub(start)?).ok()?;
            arm_paint_accesses(&code, frame_step)?
        } else {
            let code = x64_function(image, entry)?;
            let ([window, range, ..], _) = locate::abi(image);
            x64_accesses(&code, window, range, frame_step)?
        };
        Some(Self {
            rendered,
            next: rendered.checked_add(frame_step)?,
            field,
            end,
        })
    }

    pub(super) unsafe fn len(self, window: usize) -> Option<usize> {
        // SAFETY: the caller borrows the live Window during native drawing.
        unsafe { access_len(window, self.next) }
    }

    pub(super) unsafe fn begin_replay(self, window: usize, range: usize) -> Option<ReplayAccesses> {
        // SAFETY: the validated replay caller borrows both Window and the
        // two snapshots that hold this access-log range.
        unsafe {
            let range = range as *const u8;
            let start = range.add(self.field).cast::<usize>().read_unaligned();
            let end = range.add(self.end).cast::<usize>().read_unaligned();
            (start <= end && end <= access_len(window, self.rendered)?).then_some(ReplayAccesses {
                source: start..end,
                destination: self.len(window)?,
            })
        }
    }
}

unsafe fn access_len(window: usize, offset: usize) -> Option<usize> {
    if window == 0 {
        return None;
    }
    // SAFETY: the locator verified the two Vec fields in the replay body.
    let length = unsafe { ((window + offset) as *const usize).read_unaligned() };
    let cap = unsafe { ((window + offset - 2 * SLOT) as *const usize).read_unaligned() };
    (length <= cap && cap <= isize::MAX as usize / ACCESS_STRIDE).then_some(length)
}

#[derive(Clone)]
pub(super) struct ReplayAccesses {
    source: Range<usize>,
    destination: usize,
}

impl ReplayAccesses {
    pub(super) fn matches_destination(&self, len: usize) -> bool {
        len.checked_sub(self.destination) == Some(self.source.len())
    }

    pub(super) fn rebase(&self, range: &Range<usize>) -> Option<Range<usize>> {
        if range.start > range.end || range.start < self.source.start || range.end > self.source.end {
            return None;
        }
        Some(
            self.destination.checked_add(range.start - self.source.start)?
                ..self.destination.checked_add(range.end - self.source.start)?,
        )
    }

    pub(super) fn source(&self) -> &Range<usize> {
        &self.source
    }
}

// The range holds two index snapshots, so a log offset lies inside the first.
fn x64_accesses(code: &[Instruction], window: Register, range: Register, step: usize) -> Option<(usize, usize, usize)> {
    let saved = |arg| {
        code.iter().take(24).find_map(|ins| {
            (ins.mnemonic() == Mnemonic::Mov && ins.op0_register().is_gpr64() && ins.op1_register() == arg)
                .then_some(ins.op0_register())
        })
    };
    let window = saved(window).unwrap_or(window);
    let range_slot = code.iter().take(24).find_map(|ins| {
        (ins.mnemonic() == Mnemonic::Mov
            && ins.op0_kind() == OpKind::Memory
            && matches!(ins.memory_base(), Register::RSP | Register::RBP)
            && ins.memory_index() == Register::None
            && ins.op1_register() == range)
            .then_some((ins.memory_base(), ins.memory_displacement64()))
    });
    let range = saved(range).unwrap_or(range);
    let read = |ins: &Instruction, base| {
        (ins.op1_kind() == OpKind::Memory
            && ins.memory_base() == base
            && ins.memory_index() == Register::None
            && ins.memory_size().size() == SLOT)
            .then_some(ins.memory_displacement64() as usize)
    };
    let mut matches = code.windows(6).enumerate().filter_map(|(at, ops)| {
        let [len, copy, sub, reversed, check, past_end] = ops else {
            return None;
        };
        let rendered = read(len, window)?;
        let (loads, pair) = code[..at].windows(2).enumerate().rev().take(24).find(|(_, pair)| {
            pair[0].op0_register() == sub.op1_register()
                && pair[1].op0_register() == copy.op1_register()
                && pair[0].op1_kind() == OpKind::Memory
                && pair[1].op1_kind() == OpKind::Memory
        })?;
        let [from, to] = pair else { return None };
        let base = from.memory_base();
        if base != range
            && !code.get(loads.checked_sub(1)?).is_some_and(|reload| {
                reload.mnemonic() == Mnemonic::Mov
                    && reload.op0_register() == base
                    && reload.op1_kind() == OpKind::Memory
                    && reload.memory_index() == Register::None
                    && Some((reload.memory_base(), reload.memory_displacement64())) == range_slot
            })
        {
            return None;
        }
        let start = from.op0_register();
        let end = to.op0_register();
        let field = read(from, base)?;
        let snapshot = read(to, base)?;
        if from.mnemonic() != Mnemonic::Mov
            || to.mnemonic() != Mnemonic::Mov
            || len.mnemonic() != Mnemonic::Mov
            || snapshot.checked_sub(field)? <= field
            || copy.mnemonic() != Mnemonic::Mov
            || copy.op1_register() != end
            || sub.mnemonic() != Mnemonic::Sub
            || sub.op0_register() != copy.op0_register()
            || sub.op1_register() != start
            || reversed.mnemonic() != Mnemonic::Jb
            || past_end.mnemonic() != Mnemonic::Ja
            || reversed.near_branch_target() != past_end.near_branch_target()
            || check.mnemonic() != Mnemonic::Cmp
            || check.op0_register() != end
            || check.op1_register() != len.op0_register()
        {
            return None;
        }
        let (scale, tail) = code.get(at + ops.len()..)?.split_first()?;
        let cursor = scale.op0_register();
        if scale.mnemonic() != Mnemonic::Lea
            || scale.memory_index() != start
            || scale.memory_index_scale() != 4
            || scale.memory_displacement64() != 0
        {
            return None;
        }
        let tail = if scale.memory_base() == start {
            tail
        } else {
            let (add, tail) = tail.split_first()?;
            if scale.memory_base() != Register::None
                || add.mnemonic() != Mnemonic::Add
                || add.op0_register() != cursor
                || add.op1_register() != start
            {
                return None;
            }
            tail
        };
        let [shift, pointer, tail @ ..] = tail else { return None };
        if shift.mnemonic() != Mnemonic::Shl
            || shift.op0_register() != cursor
            || shift.immediate8() != 3
            || pointer.mnemonic() != Mnemonic::Add
            || pointer.op0_register() != cursor
            || read(pointer, window)?.checked_add(SLOT)? != rendered
        {
            return None;
        }
        let next = rendered.checked_add(step)?;
        if !tail.iter().take(18).any(|ins| read(ins, window) == Some(next)) {
            return None;
        }
        tail.iter()
            .any(|ins| {
                ins.mnemonic() == Mnemonic::Mov
                    && ins.op0_kind() == OpKind::Memory
                    && ins.memory_base() == window
                    && ins.memory_index() == Register::None
                    && ins.memory_displacement64() as usize == next
                    && ins.memory_size().size() == SLOT
            })
            .then_some((rendered, field, snapshot))
    });
    matches.next().filter(|_| matches.next().is_none())
}

fn arm_accesses(code: &[(usize, Ins)], window: u8, range: u8, step: usize) -> Option<(usize, usize, usize)> {
    let window = code.iter().take(18).find_map(|&(_, op)| match op {
        Ins::MovReg { rd: rd @ 19..=28, rm } if rm == window => Some(rd),
        _ => None,
    })?;
    let saved_field = |slot: i64| {
        code.iter().enumerate().take(56).find_map(|(at, &(_, op))| {
            let loaded = match op {
                Ins::Load {
                    rt,
                    rn,
                    offset,
                    size: 8,
                    mode: Addressing::Offset,
                    simd: false,
                } if rn == range => [Some((rt, offset)), None],
                Ins::LoadPair {
                    rt,
                    rt2,
                    rn,
                    offset,
                    size: 8,
                    mode: Addressing::Offset,
                    simd: false,
                } if rn == range => [Some((rt, offset)), Some((rt2, offset + SLOT as i64))],
                _ => return None,
            };
            loaded.into_iter().flatten().find_map(|(src, offset)| {
                code[at + 1..]
                    .iter()
                    .take(3)
                    .any(|&(_, op)| {
                        matches!(op, Ins::Store { rt, rn: 31, offset: stored, size: 8, mode: Addressing::Offset, simd: false }
                            if rt == src && stored == slot)
                    })
                    .then(|| usize::try_from(offset).ok())?
            })
        })
    };
    let copies: Vec<u8> = code
        .iter()
        .take(18)
        .filter_map(|&(_, op)| match op {
            Ins::MovReg { rd: rd @ 19..=28, rm } if rm == range => Some(rd),
            _ => None,
        })
        .collect();
    let mut matches = code.windows(5).enumerate().filter_map(|(at, ops)| {
        let [
            (
                _,
                Ins::AddReg {
                    rn: last,
                    rm: first,
                    sub: true,
                    flags: true,
                    ..
                },
            ),
            (
                _,
                Ins::BCond {
                    cond: 3,
                    target: reversed,
                },
            ),
            (
                _,
                Ins::AddReg {
                    rd: 31,
                    rn: end_check,
                    rm: length,
                    sub: true,
                    flags: true,
                    ..
                },
            ),
            (
                _,
                Ins::BCond {
                    cond: 8,
                    target: past_end,
                },
            ),
            (
                _,
                Ins::Load {
                    rn: base,
                    offset: pointer,
                    size: 8,
                    mode: Addressing::Offset,
                    simd: false,
                    ..
                },
            ),
        ] = *ops
        else {
            return None;
        };
        let before = &code[at.saturating_sub(4)..at];
        let rendered = before.iter().find_map(|&(_, op)| match op {
            Ins::Load {
                rt,
                rn,
                offset,
                size: 8,
                mode: Addressing::Offset,
                simd: false,
            } if rt == length && rn == window => Some(offset),
            _ => None,
        })?;
        let snapshot = |register| {
            code[at.saturating_sub(24)..at]
                .iter()
                .rev()
                .find_map(|&(_, op)| match op {
                    Ins::Load {
                        rt,
                        rn,
                        offset,
                        size: 8,
                        mode: Addressing::Offset,
                        simd: false,
                    } if rt == register && copies.contains(&rn) => usize::try_from(offset).ok(),
                    _ => None,
                })
        };
        let spilled = before.iter().find_map(|&(_, op)| match op {
            Ins::LoadPair {
                rt,
                rt2,
                rn: 31,
                offset,
                size: 8,
                mode: Addressing::Offset,
                simd: false,
            } if rt == last && rt2 == first => Some((saved_field(offset + SLOT as i64)?, saved_field(offset)?)),
            _ => None,
        });
        let (field, snapshot) = spilled.or_else(|| Some((snapshot(first)?, snapshot(last)?)))?;
        if snapshot.checked_sub(field)? <= field
            || last != end_check
            || reversed != past_end
            || base != window
            || pointer.checked_add(SLOT as i64) != Some(rendered)
        {
            return None;
        }
        let rendered = usize::try_from(rendered).ok()?;
        let next = rendered.checked_add(step)?;
        let tail = &code[at + 5..];
        if !arm_divides_by_stride(tail)
            || !tail.iter().take(18).any(|&(_, op)| {
                matches!(op,
            Ins::Load { rn, offset, size: 8, mode: Addressing::Offset, simd: false, .. }
            if rn == window && offset as usize == next)
            })
        {
            return None;
        }
        tail.iter()
            .take(128)
            .any(|&(_, op)| {
                matches!(op,
            Ins::Store { rn, offset, size: 8, mode: Addressing::Offset, simd: false, .. }
            if rn == window && offset as usize == next)
            })
            .then_some((rendered, field, snapshot))
    });
    matches.next().filter(|_| matches.next().is_none())
}

fn arm_paint_accesses(code: &[(usize, Ins)], step: usize) -> Option<(usize, usize, usize)> {
    let saved = |arg| {
        code.iter().take(26).find_map(|&(_, op)| match op {
            Ins::MovReg { rd: rd @ 19..=28, rm } if rm == arg => Some(rd),
            _ => None,
        })
    };
    let window = saved(0)?;
    let range = saved(1)?;
    let read = |op, base| match op {
        Ins::Load {
            rt,
            rn,
            offset,
            size: 8,
            mode: Addressing::Offset,
            simd: false,
        } if rn == base => Some((rt, usize::try_from(offset).ok()?)),
        _ => None,
    };
    let mut matches = code.windows(5).enumerate().filter_map(|(at, ops)| {
        let [
            (_, len),
            (
                _,
                Ins::AddReg {
                    rn: last,
                    rm: first,
                    sub: true,
                    flags: true,
                    ..
                },
            ),
            _,
            (_, branch),
            (_, pointer),
        ] = *ops
        else {
            return None;
        };
        let (begin, end) = code[..at].windows(2).rev().take(24).find_map(|pair| {
            let (start_reg, begin) = read(pair[0].1, range)?;
            let (end_reg, end) = read(pair[1].1, range)?;
            (start_reg == first && end_reg == last).then_some((begin, end))
        })?;
        let (_, rendered) = read(len, window)?;
        let (_, data) = read(pointer, window)?;
        if end.checked_sub(begin)? <= begin
            || data.checked_add(SLOT)? != rendered
            || !matches!(branch, Ins::BCond { cond: 8, .. })
        {
            return None;
        }
        let next = rendered.checked_add(step)?;
        let tail = &code[at + 5..];
        if !arm_divides_by_stride(tail)
            || !tail
                .iter()
                .take(12)
                .any(|&(_, op)| read(op, window).is_some_and(|(_, offset)| offset == next))
        {
            return None;
        }
        tail.iter()
            .take(48)
            .any(|&(_, op)| {
                matches!(op,
            Ins::Store { rn, offset, size: 8, mode: Addressing::Offset, simd: false, .. }
            if rn == window && offset as usize == next)
            })
            .then_some((rendered, begin, end))
    });
    matches.next().filter(|_| matches.next().is_none())
}

// Dividing the byte span by the stride multiplies by the inverse of its odd part.
fn arm_divides_by_stride(code: &[(usize, Ins)]) -> bool {
    let odd = (ACCESS_STRIDE >> ACCESS_STRIDE.trailing_zeros()) as u64;
    code.windows(2).take(8).any(|ops| {
        matches!(*ops, [(_, Ins::Mov { rd, imm }), (_, Ins::Movk { rd: patched, imm: low, shift: 0 })]
            if rd == patched && (imm & !0xffff | u64::from(low)).wrapping_mul(odd) == 1)
    })
}

#[test]
fn surface_cache_accesses_rebase_only_contained_native_ranges() {
    let replay = ReplayAccesses {
        source: 5..10,
        destination: 15,
    };
    assert!(replay.matches_destination(20));
    assert!(!replay.matches_destination(21));
    assert_eq!(replay.rebase(&(5..10)), Some(15..20));
    assert_eq!(replay.rebase(&(6..10)), Some(16..20));
    assert_eq!(replay.rebase(&(4..7)), None);
    assert_eq!(replay.rebase(&(8..11)), None);
}
