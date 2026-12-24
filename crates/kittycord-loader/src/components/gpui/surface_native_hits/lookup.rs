use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use std::collections::BTreeSet;
use std::ops::ControlFlow;

use super::{Addressing, Image, Ins, arm_function, locate, x64_function, x64_load};
use crate::utils::flow::{self, Holder, Value};
use crate::utils::ops::Op;

pub(super) fn find(image: &Image, storage: usize) -> Option<(usize, usize)> {
    // Platform input reaches the common mouse dispatcher. That dispatcher
    // loads the current pointer coordinates and passes the rendered Frame to
    // the hit-test routine.
    let input = crate::patches::middle_click_tweaks::locate_dispatch_event(image).ok()?;
    let mut lookups = if image.arm64 {
        arm_callees(image, input)?
            .into_iter()
            .filter_map(|dispatch| arm_lookup(image, dispatch, storage))
            .collect::<BTreeSet<_>>()
    } else {
        x64_function(image, input)?
            .iter()
            .filter_map(|ins| locate::call_target(image, ins))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter_map(|dispatch| x64_lookup(image, dispatch, storage))
            .collect::<BTreeSet<_>>()
    };
    let lookup = lookups.pop_first()?;
    lookups.is_empty().then_some(lookup)
}

fn x64_lookup(image: &Image, dispatch: usize, storage: usize) -> Option<(usize, usize)> {
    let ([window_arg, second, ..], _) = locate::abi(image);
    let windows = window_arg == Register::RCX;
    let frame_arg = second;
    let (horizontal, vertical) = if windows {
        (Register::XMM2, Register::XMM3)
    } else {
        (Register::XMM0, Register::XMM1)
    };
    let code = x64_function(image, dispatch)?;
    let window = code.iter().take(20).find_map(|ins| {
        (ins.mnemonic() == Mnemonic::Mov && ins.op0_register().is_gpr64() && ins.op1_register() == window_arg)
            .then_some(ins.op0_register())
    })?;
    let mut entries = code.windows(5).take(42).filter_map(|ops| {
        let [frame, x, y, output, call] = ops else { return None };
        let out_ok = match output.mnemonic() {
            Mnemonic::Mov => matches!(output.op1_register(), Register::RBP | Register::RSP),
            Mnemonic::Lea => matches!(output.memory_base(), Register::RBP | Register::RSP),
            _ => false,
        };
        let x_field = x64_load(x, window, size_of::<f32>())?;
        let y_field = x64_load(y, window, size_of::<f32>())?;
        if !out_ok
            || output.op0_register() != window_arg
            || frame.mnemonic() != Mnemonic::Lea
            || frame.op0_register() != frame_arg
            || frame.memory_base() != window
            || frame.memory_index() != Register::None
            || x.mnemonic() != Mnemonic::Movss
            || y.mnemonic() != Mnemonic::Movss
            || x.op0_register() != horizontal
            || y.op0_register() != vertical
            || x_field.checked_add(size_of::<f32>()) != Some(y_field)
        {
            return None;
        }
        let entry = locate::call_target(image, call)?;
        let lookup = x64_function(image, entry)?;
        let frame_offset = frame.memory_displacement64() as usize;
        let pointer = storage.checked_sub(frame_offset)?;
        let length = pointer.checked_add(size_of::<usize>())?;
        let end = lookup.iter().take(45).next_back()?.next_ip() as usize;
        flow::walk(image, entry, end, |ins, state| {
            if let Op::Load { mem, size: 8, .. } = ins.op
                && let Value::Loaded {
                    from: Holder::Argument(1),
                    offset,
                    size: 8,
                } = state.load(mem, 0, 8)
                && offset == length as i64
            {
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        })?;
        x64_hitbox_fields(&lookup, pointer).then_some((entry, frame_offset))
    });
    entries.next().filter(|_| entries.next().is_none())
}

fn x64_hitbox_fields(code: &[Instruction], pointer: usize) -> bool {
    let vectors: Vec<_> = code
        .iter()
        .filter(|ins| {
            matches!(ins.mnemonic(), Mnemonic::Add | Mnemonic::Mov)
                && x64_load(ins, ins.memory_base(), size_of::<usize>()) == Some(pointer)
        })
        .map(Instruction::op0_register)
        .collect();
    let fields: Vec<_> = code
        .iter()
        .enumerate()
        .filter_map(|(at, ins)| {
            if ins.op1_kind() == OpKind::Memory {
                return Some((at, ins.memory_base(), ins.memory_index(), ins.memory_displacement64()));
            }
            let lea = code[..at].last()?;
            (ins.mnemonic() == Mnemonic::Add
                && ins.op1_kind() == OpKind::Immediate8to64
                && lea.mnemonic() == Mnemonic::Lea
                && lea.op0_register() == ins.op0_register()
                && lea.memory_displacement64() == 0)
                .then(|| (at, lea.memory_base(), lea.memory_index(), ins.immediate8to64() as u64))
        })
        .filter(|(_, base, ..)| vectors.contains(base))
        .collect();
    fields.iter().any(|&(at, base, index, field)| {
        field == 8
            && fields.iter().any(|&(next, other, by, field)| {
                field == 24 && other == base && by == index && (at..at + 6).contains(&next)
            })
    })
}

fn arm_callees(image: &Image, input: usize) -> Option<BTreeSet<usize>> {
    Some(
        arm_function(image, input)?
            .into_iter()
            .filter_map(|(pc, ins)| match ins {
                Ins::Bl(target) => locate::unwrap_arm64_call(image, pc, target),
                _ => None,
            })
            .collect(),
    )
}

fn arm_lookup(image: &Image, dispatch: usize, storage: usize) -> Option<(usize, usize)> {
    let code = arm_function(image, dispatch)?;
    let window = code.iter().take(15).find_map(|&(_, ins)| match ins {
        Ins::MovReg {
            rd: rd @ 19..=28,
            rm: 0,
        } => Some(rd),
        _ => None,
    })?;
    let mut entries = code.windows(5).take(38).filter_map(|ops| {
        let [
            (_, first),
            (_, second),
            (
                _,
                Ins::Add {
                    rd: 0,
                    rn: 31,
                    flags: false,
                    ..
                },
            ),
            (
                _,
                Ins::Add {
                    rd: 1,
                    rn: frame,
                    imm: frame_offset,
                    flags: false,
                },
            ),
            (pc, Ins::Bl(target)),
        ] = *ops
        else {
            return None;
        };
        let coordinates = match (first, second) {
            (
                _,
                Ins::LoadPair {
                    rt: 0,
                    rt2: 1,
                    size: 4,
                    mode: Addressing::Offset,
                    simd: true,
                    ..
                },
            ) => true,
            (
                Ins::Load {
                    rt: 0,
                    rn: x,
                    offset: x_field,
                    size: 4,
                    mode: Addressing::Offset,
                    simd: true,
                },
                Ins::Load {
                    rt: 1,
                    rn: y,
                    offset: y_field,
                    size: 4,
                    mode: Addressing::Offset,
                    simd: true,
                },
            ) => x == y && x_field.checked_add(4) == Some(y_field),
            _ => false,
        };
        if frame != window || !coordinates {
            return None;
        }
        let entry = locate::unwrap_arm64_call(image, pc, target)?;
        let lookup = arm_function(image, entry)?;
        let frame_offset = usize::try_from(frame_offset).ok()?;
        let pointer = storage.checked_sub(frame_offset)? as i64;
        let length = pointer.checked_add(size_of::<usize>() as i64)?;
        let reads = |ins: Ins, base, field| {
            matches!(ins, Ins::Load { rn, offset, size: 8, mode: Addressing::Offset, simd: false, .. }
                if rn == base && offset == field)
        };
        if !lookup.iter().take(36).any(|&(_, ins)| reads(ins, 1, length)) {
            return None;
        }
        let frame = lookup.iter().take(24).find_map(|&(_, ins)| match ins {
            Ins::MovReg {
                rd: rd @ 19..=28,
                rm: 1,
            } => Some(rd),
            _ => None,
        })?;
        let same_frame = lookup.iter().any(|&(_, ins)| reads(ins, frame, length))
            && lookup.iter().any(|&(_, ins)| reads(ins, frame, pointer));
        if !same_frame {
            return None;
        }
        lookup
            .iter()
            .enumerate()
            .any(|(at, &(_, bounds))| {
                let (Ins::LoadPair {
                    rn: record,
                    offset: 8,
                    size: 4,
                    mode: Addressing::Offset,
                    simd: false,
                    ..
                }
                | Ins::Add {
                    rn: record,
                    imm: 8,
                    flags: false,
                    ..
                }) = bounds
                else {
                    return false;
                };
                lookup[at + 1..].iter().take(4).any(|&(_, clip)| {
                    matches!(clip, Ins::LoadPair { rn, offset: 24, size: 4, mode: Addressing::Offset, simd: false, .. }
                        | Ins::Add { rn, imm: 24, flags: false, .. } if rn == record)
                })
            })
            .then_some((entry, frame_offset))
    });
    entries.next().filter(|_| entries.next().is_none())
}

pub(super) fn next_frame(image: &Image, entry: usize) -> Option<usize> {
    let draw = image
        .find("window root".as_bytes())
        .into_iter()
        .flat_map(|label| image.lea_refs(label))
        .filter_map(|reference| image.function_start(reference))
        .collect::<BTreeSet<_>>();
    let mut frames = draw.into_iter().filter_map(|draw| {
        if image.arm64 {
            let code = arm_function(image, draw)?;
            code.iter().enumerate().find_map(|(call, &(pc, ins))| {
                if !matches!(ins, Ins::Bl(target) if locate::unwrap_arm64_call(image, pc, target) == Some(entry)) {
                    return None;
                }
                let setup = &code[call.saturating_sub(12)..call];
                setup.iter().enumerate().rev().find_map(|(at, &(_, ins))| match ins {
                    Ins::AddReg {
                        rd: 1,
                        rm,
                        sub: false,
                        flags: false,
                        extended: false,
                        ..
                    } => setup[..at].iter().rev().find_map(|&(_, op)| match op {
                        Ins::Mov { rd, imm } if rd == rm => usize::try_from(imm).ok(),
                        _ => None,
                    }),
                    Ins::Add {
                        rd: 1,
                        imm,
                        flags: false,
                        ..
                    } => usize::try_from(imm).ok(),
                    _ => None,
                })
            })
        } else {
            let code = x64_function(image, draw)?;
            let ([_, frame, ..], _) = locate::abi(image);
            code.iter().enumerate().find_map(|(call, ins)| {
                if locate::call_target(image, ins) != Some(entry) {
                    return None;
                }
                code[call.saturating_sub(14)..call].iter().rev().find_map(|ins| {
                    (ins.mnemonic() == Mnemonic::Lea
                        && ins.op0_register() == frame
                        && ins.memory_index() == Register::None)
                        .then_some(ins.memory_displacement64() as usize)
                })
            })
        }
    });
    let next = frames.next()?;
    frames.next().is_none().then_some(next)
}

fn observes_arm_cache_range(code: &[(usize, Ins)], end_offset: usize) -> bool {
    // GPUI takes the two indices from the start and end snapshots, then
    // subtracts them to count the hitboxes it is about to copy.
    let copies: Vec<u8> = code
        .iter()
        .take(32)
        .filter_map(|&(_, op)| match op {
            Ins::MovReg {
                rd: rd @ 19..=28,
                rm: 2,
            } => Some(rd),
            _ => None,
        })
        .collect();
    let loaded = |field: usize| -> Vec<u8> {
        code.iter()
            .enumerate()
            .filter_map(|(at, &(_, op))| match op {
                Ins::LoadPair {
                    rt,
                    rn,
                    offset,
                    size: 8,
                    mode: Addressing::Offset,
                    simd: false,
                    ..
                }
                | Ins::Load {
                    rt,
                    rn,
                    offset,
                    size: 8,
                    mode: Addressing::Offset,
                    simd: false,
                } if (rn == 2 && at < 32 || copies.contains(&rn)) && offset as usize == field => Some(rt),
                _ => None,
            })
            .collect()
    };
    let (start, end) = (loaded(0), loaded(end_offset));
    code.iter().any(|&(_, op)| {
        matches!(op, Ins::AddReg { rn, rm, sub: true, flags: true, .. }
        if end.contains(&rn) && start.contains(&rm))
    })
}

fn observes_x64_cache_range(code: &[Instruction], range_arg: Register, end_offset: usize) -> bool {
    let Some(range) = code.iter().take(24).find_map(|ins| {
        (ins.mnemonic() == Mnemonic::Mov && ins.op0_register().is_gpr64() && ins.op1_register() == range_arg)
            .then_some(ins.op0_register())
    }) else {
        return false;
    };
    code.windows(3).any(|ops| {
        let [start, end, state] = ops else { return false };
        start.mnemonic() == Mnemonic::Mov
            && end.mnemonic() == Mnemonic::Mov
            && state.mnemonic() == Mnemonic::Mov
            && x64_load(start, range, 8) == Some(0)
            && x64_load(end, range, 8) == Some(end_offset)
            && x64_load(state, range, 4) == Some(end_offset - 8)
    })
}

pub(super) fn verifies_cached_hitboxes(image: &Image, entry: usize, next_pointer: usize, end_offset: usize) -> bool {
    // The cache appends hitboxes to the next Frame's vector. Verify the
    // destination pointer and the length write on that same Window.
    let next_length = next_pointer + size_of::<usize>();
    if image.arm64 {
        let Some(code) = arm_function(image, entry) else {
            return false;
        };
        if !observes_arm_cache_range(&code, end_offset) {
            return false;
        }
        let Some(window) = code.iter().take(20).find_map(|&(_, ins)| match ins {
            Ins::MovReg {
                rd: rd @ 19..=28,
                rm: 1,
            } => Some(rd),
            _ => None,
        }) else {
            return false;
        };
        let matches = |op, offset| {
            matches!(op,
            Ins::Load { rn, offset: at, mode: Addressing::Offset, size: 8, simd: false, .. }
            if rn == window && at as usize == offset)
        };
        code.iter().enumerate().any(|(index, &(_, op))| {
            matches(op, next_length)
                && code[index..].iter().take(14).any(|&(_, op)| matches(op, next_pointer))
                && code[index..].iter().take(38).any(|&(_, op)| {
                    matches!(op,
                    Ins::Store { rn, offset, mode: Addressing::Offset, size: 8, simd: false, .. }
                    if rn == window && offset as usize == next_length)
                })
        })
    } else {
        let Some(code) = x64_function(image, entry) else {
            return false;
        };
        let ([_, window_arg, range_arg, ..], _) = locate::abi(image);
        if !observes_x64_cache_range(&code, range_arg, end_offset) {
            return false;
        }
        let Some(window) = code.iter().take(24).find_map(|ins| {
            (ins.mnemonic() == Mnemonic::Mov && ins.op0_register().is_gpr64() && ins.op1_register() == window_arg)
                .then_some(ins.op0_register())
        }) else {
            return false;
        };
        let load = |ins: &Instruction, offset| {
            ins.mnemonic() == Mnemonic::Mov && x64_load(ins, window, size_of::<usize>()) == Some(offset)
        };
        code.iter().enumerate().any(|(index, ins)| {
            load(ins, next_length)
                && code[index..].iter().take(16).any(|ins| load(ins, next_pointer))
                && code[index..].iter().take(72).any(|ins| {
                    ins.mnemonic() == Mnemonic::Mov
                        && ins.op0_kind() == iced_x86::OpKind::Memory
                        && ins.memory_base() == window
                        && ins.memory_index() == Register::None
                        && ins.memory_size().size() == size_of::<usize>()
                        && ins.memory_displacement64() as usize == next_length
                })
        })
    }
}
