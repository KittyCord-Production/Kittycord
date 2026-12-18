#[cfg(all(windows, target_arch = "x86_64"))]
use std::collections::BTreeSet;

#[cfg(any(test, target_arch = "x86_64"))]
use iced_x86::{Instruction, Mnemonic, OpKind, Register};

#[cfg(any(test, target_os = "macos"))]
use super::locate;
#[cfg(any(test, target_os = "macos"))]
use crate::utils::arm64::{Addressing, Ins};
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
use crate::utils::image::Image;

#[derive(Clone, Copy)]
enum CaptureTag {
    #[cfg(any(test, windows, target_os = "linux"))]
    One,
    #[cfg(any(test, target_os = "macos"))]
    Nonzero,
}

pub(super) struct PointerHits {
    storage: usize,
    capacity: usize,
    hoverable: usize,
    capture_tag: usize,
    capture_id: usize,
    capture: CaptureTag,
}

impl PointerHits {
    #[cfg(all(windows, target_arch = "x86_64"))]
    pub(super) fn locate_win64(code: &[Instruction]) -> Option<Self> {
        let prologue = code.get(..20)?;
        let hit_slot = prologue
            .iter()
            .find(|ins| {
                ins.mnemonic() == Mnemonic::Mov
                    && ins.op0_kind() == OpKind::Memory
                    && ins.memory_base() == Register::RBP
                    && ins.op1_register() == Register::R8
            })?
            .memory_displacement64();
        // Track the incoming Win64 stack rather than treating an arbitrary
        // saved register as the resolver's fifth argument (Window).
        let pushes = prologue
            .iter()
            .take_while(|ins| ins.mnemonic() == Mnemonic::Push)
            .count() as u64;
        let stack = prologue.get(pushes as usize)?;
        let base = prologue.get(pushes as usize + 1)?;
        if stack.mnemonic() != Mnemonic::Sub
            || stack.op0_register() != Register::RSP
            || stack.op1_kind() != OpKind::Immediate32to64
            || base.mnemonic() != Mnemonic::Lea
            || base.op0_register() != Register::RBP
            || base.memory_base() != Register::RSP
        {
            return None;
        }
        let window_slot =
            (pushes * 8 + stack.immediate32to64() as u64 + 40).checked_sub(base.memory_displacement64())?;
        let offset = |ins: &Instruction, register| {
            (ins.op1_kind() == OpKind::Memory && ins.memory_base() == register && ins.memory_index() == Register::None)
                .then(|| ins.memory_displacement64() as usize)
        };
        let mut located = BTreeSet::new();
        for instructions in code.windows(8) {
            let window = instructions[4].memory_base();
            let Some((id, capture_tag, capture_id, fallback)) =
                x64_capture(instructions, Register::RBP, hit_slot as usize, window)
            else {
                continue;
            };
            if !code.iter().any(|ins| {
                ins.mnemonic() == Mnemonic::Mov
                    && ins.op0_register() == window
                    && offset(ins, Register::RBP) == Some(window_slot as usize)
            }) {
                continue;
            }
            let Some(index) = code.iter().position(|ins| ins.ip() == fallback) else {
                continue;
            };
            let Some(
                [
                    capacity,
                    prefix,
                    cap_check,
                    inline_branch,
                    heap,
                    len,
                    jump,
                    inline,
                    test,
                    ..,
                ],
            ) = code.get(index..index + 22)
            else {
                continue;
            };
            let (Some(capacity_offset), Some(hoverable), Some(storage)) =
                (offset(capacity, window), offset(prefix, window), offset(heap, window))
            else {
                continue;
            };
            let count = capacity.op0_register();
            let hovered = prefix.op0_register();
            if [capacity, prefix, heap, len]
                .iter()
                .any(|ins| ins.mnemonic() != Mnemonic::Mov)
                || cap_check.mnemonic() != Mnemonic::Cmp
                || cap_check.op0_register() != count
                || cap_check.op1_kind() != OpKind::Immediate8to64
                || cap_check.immediate8to64() != 9
                || inline_branch.mnemonic() != Mnemonic::Jb
                || inline_branch.near_branch_target() != inline.ip()
                || jump.mnemonic() != Mnemonic::Jmp
                || jump.near_branch_target() != test.ip()
                || inline.mnemonic() != Mnemonic::Lea
                || inline.op0_register() != heap.op0_register()
                || offset(inline, window) != Some(storage)
                || offset(len, window) != storage.checked_add(8)
                || len.op0_register() != count
                || Some(capacity_offset) != storage.checked_add(64)
                || Some(hoverable) != capacity_offset.checked_add(8)
                || test.mnemonic() != Mnemonic::Test
                || test.op0_register() != hovered
                || test.op1_register() != hovered
                || !x64_hit_loop(&code[index + 9..index + 22], id, heap.op0_register())
            {
                continue;
            }
            located.insert((storage, capacity_offset, hoverable, capture_tag, capture_id));
        }
        let mut layouts = located.into_iter();
        let (storage, capacity, hoverable, capture_tag, capture_id) = layouts.next()?;
        layouts.next().is_none().then_some(Self {
            storage,
            capacity,
            hoverable,
            capture_tag,
            capture_id,
            capture: CaptureTag::One,
        })
    }

    #[cfg(any(test, target_os = "linux", target_os = "macos"))]
    pub(super) fn locate_native(image: &Image, resolver: usize) -> Option<Self> {
        #[cfg(any(test, target_os = "macos"))]
        if image.arm64 {
            let (_, end) = image.function_bounds(resolver)?;
            let code = locate::decode_arm64(image, resolver, end.checked_sub(resolver)?).ok()?;
            return Self::locate_arm64(image, &code);
        }
        #[cfg(any(test, target_os = "linux"))]
        {
            let code = super::surface_resolver::x64_function(image, resolver)?;
            Self::locate_sysv(&code)
        }
        #[cfg(all(target_os = "macos", not(test)))]
        None
    }

    #[cfg(any(test, target_os = "linux"))]
    fn locate_sysv(code: &[Instruction]) -> Option<Self> {
        let prologue = code.get(..18)?;
        let hit_slot = prologue.iter().find_map(|ins| {
            (ins.mnemonic() == Mnemonic::Mov
                && ins.op0_kind() == OpKind::Memory
                && ins.memory_base() == Register::RSP
                && ins.op1_register() == Register::RDX)
                .then_some(ins.memory_displacement64() as usize)
        })?;
        let window = prologue.iter().find_map(|ins| {
            (ins.mnemonic() == Mnemonic::Mov
                && ins.op1_register() == Register::R8
                && matches!(
                    ins.op0_register(),
                    Register::RBX | Register::RBP | Register::R12 | Register::R13 | Register::R14 | Register::R15
                ))
            .then_some(ins.op0_register())
        })?;

        let mut candidates = code.windows(8).filter_map(|ops| {
            let (id, capture_tag, capture_id, fallback) = x64_capture(ops, Register::RSP, hit_slot, window)?;
            let start = code.iter().position(|ins| ins.ip() == fallback)?;
            let [capacity, prefix, limit, small, heap, length, ..] = code.get(start..start + 22)? else {
                return None;
            };
            let capacity_offset = x64_offset(capacity, window, Mnemonic::Mov)?;
            let hoverable = x64_offset(prefix, window, Mnemonic::Mov)?;
            let storage = x64_offset(heap, window, Mnemonic::Mov)?;
            let inline = code.iter().find(|ins| ins.ip() == small.near_branch_target())?;
            let len_offset = x64_offset(length, window, Mnemonic::Mov)?;
            let count = capacity.op0_register();
            if limit.mnemonic() != Mnemonic::Cmp
                || limit.op0_register() != count
                || limit.op1_kind() != OpKind::Immediate8to64
                || limit.immediate8to64() != 9
                || small.mnemonic() != Mnemonic::Jb
                || x64_offset(inline, window, Mnemonic::Lea) != Some(storage)
                || inline.op0_register() != heap.op0_register()
                || len_offset != storage.checked_add(8)?
                || length.op0_register() != count
                || capacity_offset != storage.checked_add(64)?
                || hoverable != capacity_offset.checked_add(8)?
                || !x64_hit_loop(&code[start + 6..start + 22], id, heap.op0_register())
            {
                return None;
            }
            Some(Self {
                storage,
                capacity: capacity_offset,
                hoverable,
                capture_tag,
                capture_id,
                capture: CaptureTag::One,
            })
        });
        candidates.next().filter(|_| candidates.next().is_none())
    }

    #[cfg(any(test, target_os = "macos"))]
    fn locate_arm64(image: &Image, code: &[(usize, Ins)]) -> Option<Self> {
        let prologue = code.get(..18)?;
        let window = prologue.iter().find_map(|&(_, ins)| match ins {
            Ins::MovReg {
                rd: rd @ 19..=28,
                rm: 3,
            } => Some(rd),
            _ => None,
        })?;
        let hit_slot = prologue.iter().find_map(|&(_, ins)| match ins {
            Ins::Store {
                rt: 1,
                rn: 31,
                offset,
                size: 8,
                mode: Addressing::Offset,
                simd: false,
            }
            | Ins::StorePair {
                rt: 1,
                rn: 31,
                offset,
                size: 8,
                mode: Addressing::Offset,
                simd: false,
                ..
            } => Some(offset),
            Ins::StorePair {
                rt2: 1,
                rn: 31,
                offset,
                size: 8,
                mode: Addressing::Offset,
                simd: false,
                ..
            } => offset.checked_add(8),
            _ => None,
        })?;
        let mut candidates = code.windows(9).filter_map(|ops| {
            let [
                (
                    _,
                    Ins::Load {
                        rt: hit,
                        rn: 31,
                        offset: stack,
                        size: 8,
                        mode: Addressing::Offset,
                        simd: false,
                    },
                ),
                (
                    _,
                    Ins::Cbz {
                        rt: hit_test,
                        nonzero: false,
                        ..
                    },
                ),
                (
                    _,
                    Ins::Load {
                        rt: id,
                        rn: hit_base,
                        offset: 0,
                        size: 8,
                        mode: Addressing::Offset,
                        simd: false,
                    },
                ),
                (_, tag),
                ref rest @ ..,
            ] = *ops
            else {
                return None;
            };
            let (tag, capture_tag) = arm64_read(tag, window)?;
            let rest = match rest {
                [(_, Ins::Cbz { rt, .. }), ..] if *rt == tag => rest,
                [_, rest @ ..] => rest,
                [] => return None,
            };
            let [
                (
                    _,
                    Ins::Cbz {
                        rt: tag_test,
                        nonzero: false,
                        target: fallback,
                    },
                ),
                (_, captured),
                (
                    _,
                    Ins::AddReg {
                        rd: 31,
                        rn: lhs,
                        rm: rhs,
                        sub: true,
                        flags: true,
                        ..
                    },
                ),
                (_, Ins::BCond { cond: 1, target }),
                ..,
            ] = *rest
            else {
                return None;
            };
            let (captured, capture_id) = arm64_read(captured, window)?;
            if hit != hit_test
                || hit != hit_base
                || stack != hit_slot
                || tag != tag_test
                || lhs != captured
                || rhs != id
                || target != fallback
            {
                return None;
            }
            let start = code.iter().position(|&(at, _)| at == fallback)?;
            let (storage, capacity, hoverable) = arm64_hover_list(image, code.get(start..start + 19)?, window, id)?;
            Some(Self {
                storage,
                capacity,
                hoverable,
                capture_tag,
                capture_id,
                capture: CaptureTag::Nonzero,
            })
        });
        candidates.next().filter(|_| candidates.next().is_none())
    }

    #[cfg(test)]
    pub(super) fn assert_hit_order(&self) {
        let mut window = vec![0u8; self.hoverable.max(self.capture_id) + size_of::<usize>()];
        let write = |window: &mut [u8], offset, value: usize| {
            window[offset..offset + size_of::<usize>()].copy_from_slice(&value.to_ne_bytes());
        };
        let collects = |window: &[u8]| {
            // SAFETY: the test populates every field read by the native layout.
            unsafe { self.hovered_ids(window.as_ptr() as usize).collect::<Vec<_>>() }
        };
        assert!(collects(&window).is_empty());

        for (index, id) in [17, 41, 23].into_iter().enumerate() {
            write(&mut window, self.storage + index * size_of::<usize>(), id);
        }
        write(&mut window, self.capacity, 3);
        write(&mut window, self.hoverable, 2);
        assert_eq!(collects(&window), [17, 41]);
        write(&mut window, self.capture_tag, 1);
        write(&mut window, self.capture_id, 121);
        assert_eq!(collects(&window), [121, 17, 41]);

        let heap = [51usize, 47, 109, 22, 34, 5, 9, 10, 42];
        write(&mut window, self.storage, heap.as_ptr() as usize);
        write(&mut window, self.storage + size_of::<usize>(), heap.len());
        write(&mut window, self.capacity, heap.len());
        assert_eq!(collects(&window), [121, 51, 47]);
        let is_hovered = |id: usize| {
            // SAFETY: Hitbox starts with its id and the query only reads that field.
            unsafe { self.is_hovered(window.as_ptr() as usize, &id as *const _ as usize) }
        };
        assert!(is_hovered(121));
        assert!(is_hovered(47));
        assert!(!is_hovered(109));
    }

    pub(super) unsafe fn is_hovered(&self, window: usize, hit: usize) -> bool {
        if window == 0 || hit == 0 {
            return false;
        }
        // SAFETY: the resolver supplies a live Window and Hitbox. The locator
        // proved the capture slot and SmallVec layout from the host lookup.
        unsafe {
            let id = (hit as *const usize).read_unaligned();
            self.hovered_ids(window).any(|candidate| candidate == id)
        }
    }

    pub(super) unsafe fn hovered_ids(&self, window: usize) -> impl Iterator<Item = usize> {
        let window = window as *const u8;
        // SAFETY: the caller supplies the live Window for the duration of the
        // returned iterator. The locator proved the SmallVec and capture slot.
        unsafe {
            let read = |offset| window.add(offset).cast::<usize>().read_unaligned();
            let captured = match self.capture {
                #[cfg(any(test, windows, target_os = "linux"))]
                CaptureTag::One => window.add(self.capture_tag).cast::<u32>().read_unaligned() == 1,
                #[cfg(any(test, target_os = "macos"))]
                CaptureTag::Nonzero => read(self.capture_tag) != 0,
            }
            .then(|| read(self.capture_id));
            let capacity = read(self.capacity);
            let (ids, length) = if capacity <= 8 {
                (window.add(self.storage).cast::<usize>(), capacity)
            } else {
                (read(self.storage) as *const usize, read(self.storage + 8))
            };
            let prefix = read(self.hoverable).min(length);
            let prefix = if !ids.is_null() && length <= capacity && prefix <= 4096 {
                prefix
            } else {
                0
            };
            captured
                .into_iter()
                .chain((0..prefix).map(move |index| ids.add(index).read_unaligned()))
        }
    }
}

#[cfg(any(test, target_arch = "x86_64"))]
fn x64_offset(ins: &Instruction, register: Register, mnemonic: Mnemonic) -> Option<usize> {
    (ins.mnemonic() == mnemonic
        && ins.op1_kind() == OpKind::Memory
        && ins.memory_base() == register
        && ins.memory_index() == Register::None)
        .then_some(ins.memory_displacement64() as usize)
}

#[cfg(any(test, target_arch = "x86_64"))]
fn x64_capture(
    ops: &[Instruction],
    stack: Register,
    hit_slot: usize,
    window: Register,
) -> Option<(Register, usize, usize, u64)> {
    let [load, test, null, hit_id, tag, uncaptured, captured, different] = ops else {
        return None;
    };
    let hit = load.op0_register();
    let id = hit_id.op0_register();
    (x64_offset(load, stack, Mnemonic::Mov) == Some(hit_slot)
        && test.mnemonic() == Mnemonic::Test
        && test.op0_register() == hit
        && test.op1_register() == hit
        && null.mnemonic() == Mnemonic::Je
        && x64_offset(hit_id, hit, Mnemonic::Mov) == Some(0)
        && tag.mnemonic() == Mnemonic::Cmp
        && tag.op0_kind() == OpKind::Memory
        && tag.memory_base() == window
        && tag.memory_size().size() == 4
        && tag.op1_kind() == OpKind::Immediate8to32
        && tag.immediate8to32() == 1
        && uncaptured.mnemonic() == Mnemonic::Jne
        && different.mnemonic() == Mnemonic::Jne
        && uncaptured.near_branch_target() == different.near_branch_target()
        && captured.mnemonic() == Mnemonic::Cmp
        && captured.memory_base() == window
        && captured.op1_register() == id)
        .then_some((
            id,
            tag.memory_displacement64() as usize,
            captured.memory_displacement64() as usize,
            different.near_branch_target(),
        ))
}

#[cfg(any(test, target_arch = "x86_64"))]
fn x64_hit_loop(ops: &[Instruction], id: Register, list: Register) -> bool {
    ops.windows(3).any(|ops| {
        let [compare, matched, step] = ops else { return false };
        compare.mnemonic() == Mnemonic::Cmp
            && compare.op0_register() == id
            && compare.memory_base() == list
            && compare.memory_index() != Register::None
            && matched.mnemonic() == Mnemonic::Je
            && step.mnemonic() == Mnemonic::Add
            && step.op0_register() == compare.memory_index()
            && step.op1_kind() == OpKind::Immediate8to64
            && step.immediate8to64() == 8
    })
}

#[cfg(any(test, target_os = "macos"))]
fn arm64_read(ins: Ins, base: u8) -> Option<(u8, usize)> {
    let Ins::Load {
        rt,
        rn,
        offset,
        size: 8,
        mode: Addressing::Offset,
        simd: false,
    } = ins
    else {
        return None;
    };
    (rn == base).then(|| Some((rt, usize::try_from(offset).ok()?)))?
}

#[cfg(any(test, target_os = "macos"))]
fn arm64_hover_list(image: &Image, code: &[(usize, Ins)], window: u8, id: u8) -> Option<(usize, usize, usize)> {
    // SmallVec chooses inline data and the stored count until the capacity
    // exceeds eight. For an allocation it uses the stored pointer and length.
    let [
        (_, Ins::Mov { rd: inline, imm }),
        (
            _,
            Ins::AddReg {
                rd: list,
                rn,
                rm,
                sub: false,
                flags: false,
                ..
            },
        ),
        (_, capacity),
        (_, heap),
        (_, length),
        (
            _,
            Ins::Add {
                rd: 31,
                rn: count,
                imm: -8,
                flags: true,
            },
        ),
        (
            _,
            Ins::Csel {
                rd: list_result,
                rn: heap_value,
                rm: inline_data,
                cond: 8,
            },
        ),
        (
            _,
            Ins::Csel {
                rd: len_result,
                rn: heap_count,
                rm: inline_count,
                cond: 8,
            },
        ),
        (_, prefix),
        (
            _,
            Ins::Cbz {
                rt: prefix_test,
                nonzero: false,
                ..
            },
        ),
        ref rest @ ..,
    ] = *code
    else {
        return None;
    };
    let (counted, step, rest) = match rest {
        [(_, Ins::Cbz { rt, nonzero: false, .. }), rest @ ..] if *rt == len_result => (len_result, 1, rest),
        [(at, Ins::Other), (_, Ins::Cbz { rt, nonzero: false, .. }), rest @ ..] => {
            // ASM: lsl xd, xn, #3
            let word = image.read_uint(*at, 4)?;
            if word & 0xffc0_0000 != 0xd340_0000
                || word >> 16 & 63 != 61
                || word >> 10 & 63 != 60
                || word >> 5 & 31 != usize::from(len_result)
                || word & 31 != usize::from(*rt)
            {
                return None;
            }
            (*rt, 8, rest)
        }
        _ => return None,
    };
    let (cap, capacity) = arm64_read(capacity, window)?;
    let (heap, storage) = arm64_read(heap, window)?;
    let (len, length) = arm64_read(length, window)?;
    let (prefix, hoverable) = arm64_read(prefix, window)?;
    if rn != window
        || rm != inline
        || list != list_result
        || list != inline_data
        || cap != count
        || cap != inline_count
        || heap != heap_value
        || len != heap_count
        || prefix != prefix_test
        || imm as usize != storage
        || length != storage.checked_add(8)?
        || capacity != storage.checked_add(64)?
        || hoverable != capacity.checked_add(8)?
    {
        return None;
    }
    let matches_hit = rest.windows(3).any(|ops| {
        let [
            (
                _,
                Ins::Load {
                    rt,
                    rn,
                    offset: 8,
                    size: 8,
                    mode: Addressing::PostIndex,
                    simd: false,
                },
            ),
            (
                _,
                Ins::AddReg {
                    rd: 31,
                    rn: lhs,
                    rm: rhs,
                    sub: true,
                    flags: true,
                    ..
                },
            ),
            (_, Ins::BCond { cond: 0, .. }),
        ] = *ops
        else {
            return false;
        };
        rn == list && lhs == id && rhs == rt
    });
    let steps = rest.iter().any(|&(_, ins)| {
        matches!(ins, Ins::Add { rd, rn, imm, flags: false } if rd == counted && rn == counted && imm == -step)
    });
    (matches_hit && steps).then_some((storage, capacity, hoverable))
}
