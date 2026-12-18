use std::collections::BTreeSet;

use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};

use super::super::{Addressing, Image, Ins, arm_function, locate, x64_function, x64_load};

pub(super) fn locate(image: &Image, hitboxes: usize, mask: usize) -> Option<usize> {
    // Pointer cover and Drawable prepaint use the same native hitbox producer.
    let owners: BTreeSet<_> = image
        .functions_at_column(b"pointer_cover.rs", 31)
        .into_iter()
        .chain(locate::gpui_functions_at_column(image, "element.rs", 18))
        .collect();
    let candidates: BTreeSet<_> = owners
        .into_iter()
        .flat_map(|(start, end)| {
            if image.arm64 {
                image
                    .calls_in(start, end)
                    .into_iter()
                    .map(|(_, target)| target)
                    .collect::<Vec<_>>()
            } else {
                x64_function(image, start)
                    .into_iter()
                    .flatten()
                    .filter_map(|op| locate::call_target(image, &op))
                    .collect()
            }
        })
        .collect();
    let mut code = Vec::new();
    let mut targets = candidates.into_iter().filter(|&entry| {
        if image.arm64 {
            arm_insert(image, entry, hitboxes, mask)
        } else {
            x64_insert(image, entry, hitboxes, mask, &mut code)
        }
    });
    targets.next().filter(|_| targets.next().is_none())
}

fn x64_insert(image: &Image, entry: usize, hitboxes: usize, mask: usize, code: &mut Vec<Instruction>) -> bool {
    let ([out, window, bounds, ..], _) = locate::abi(image);
    let Some((start, end)) = image.function_bounds(entry).filter(|&(start, _)| start == entry) else {
        return false;
    };
    let Some(bytes) = image.read(start, end - start) else {
        return false;
    };
    let mut decoder = Decoder::with_ip(64, bytes, start as u64, DecoderOptions::NONE).into_iter();
    code.clear();
    code.extend(decoder.by_ref().take(38));
    let saved = |arg| {
        code.iter().take(18).find_map(|op| {
            (op.mnemonic() == Mnemonic::Mov && op.op0_register().is_gpr64() && op.op1_register() == arg)
                .then_some(op.op0_register())
        })
    };
    let (Some(out), Some(owner)) = (saved(out), saved(window)) else {
        return false;
    };
    let from_window = |op: &Instruction, at| x64_load(op, owner, 8) == Some(at) || x64_load(op, window, 8) == Some(at);
    if !code.iter().any(|op| from_window(op, mask + 8)) || !code.iter().any(|op| from_window(op, mask)) {
        return false;
    }
    let bounds = [bounds, saved(bounds).unwrap_or(bounds)];
    code.extend(decoder);
    let output = |op: &Instruction, field, size| {
        op.op0_kind() == OpKind::Memory
            && op.memory_base() == out
            && op.memory_index() == Register::None
            && op.memory_displacement64() as usize == field
            && op.memory_size().size() == size
    };
    let record = code.iter().enumerate().find_map(|(at, id)| {
        if id.mnemonic() != Mnemonic::Mov || !output(id, 0, 8) {
            return None;
        }
        let span = code.get(at..at + 10)?;
        let cursor = span
            .iter()
            .find(|op| op.mnemonic() == Mnemonic::Mov && x64_load(op, owner, 8) == Some(hitboxes + 8))?;
        let load = span.iter().find(|op| {
            op.mnemonic() == Mnemonic::Movups && bounds.iter().any(|&bounds| x64_load(op, bounds, 16) == Some(0))
        })?;
        (span.iter().any(|rect| {
            rect.mnemonic() == Mnemonic::Movups && output(rect, 8, 16) && rect.op1_register() == load.op0_register()
        }) && span.iter().any(|clip| {
            clip.op0_kind() == OpKind::Memory
                && clip.memory_base() == out
                && clip.memory_index() == Register::None
                && clip.memory_displacement64() == 24
        }) && span
            .iter()
            .any(|behavior| behavior.mnemonic() == Mnemonic::Mov && output(behavior, 40, 1)))
        .then(|| (id.op1_register(), cursor.op0_register()))
    });
    let Some((id, cursor)) = record else { return false };
    code.iter().enumerate().any(|(at, data)| {
        if data.mnemonic() != Mnemonic::Mov || x64_load(data, owner, 8) != Some(hitboxes) {
            return false;
        }
        let Some(span) = code.get(at..at + 12) else {
            return false;
        };
        let Some(triple) = span.iter().find(|op| {
            op.mnemonic() == Mnemonic::Lea
                && op.memory_base() == cursor
                && op.memory_index() == cursor
                && op.memory_index_scale() == 2
        }) else {
            return false;
        };
        let index = triple.op0_register();
        let field = |op: &Instruction, at| {
            op.op0_kind() == OpKind::Memory
                && op.memory_base() == data.op0_register()
                && op.memory_index() == index
                && op.memory_displacement64() as usize == at
        };
        span.iter()
            .any(|shift| shift.mnemonic() == Mnemonic::Shl && shift.op0_register() == index && shift.immediate8() == 4)
            && span
                .iter()
                .any(|write| write.mnemonic() == Mnemonic::Mov && field(write, 0) && write.op1_register() == id)
            && span
                .iter()
                .any(|rect| rect.mnemonic() == Mnemonic::Movups && field(rect, 8))
            && span.iter().any(|clip| field(clip, 24))
            && span.iter().any(|tag| tag.mnemonic() == Mnemonic::Mov && field(tag, 40))
            && span.iter().any(|len| {
                len.mnemonic() == Mnemonic::Mov
                    && len.op0_kind() == OpKind::Memory
                    && len.memory_base() == owner
                    && len.memory_displacement64() as usize == hitboxes + 8
                    && span.iter().any(|advance| {
                        advance.mnemonic() == Mnemonic::Lea
                            && advance.memory_base() == cursor
                            && advance.memory_displacement64() == 1
                            && advance.op0_register() == len.op1_register()
                    })
            })
    })
}

fn arm_insert(image: &Image, entry: usize, hitboxes: usize, mask: usize) -> bool {
    let Some(code) = arm_function(image, entry) else {
        return false;
    };
    let Some(window) = code.iter().take(12).find_map(|&(_, op)| match op {
        Ins::MovReg { rd, rm: 0 } => Some(rd),
        _ => None,
    }) else {
        return false;
    };
    let read = |op, field| {
        matches!(op, Ins::Load {
        rn, offset, size: 8, simd: false, mode: Addressing::Offset, ..
    } if offset == field as i64 && (rn == 0 || rn == window))
    };
    let head = || code.iter().take(24);
    if !head().any(|&(_, op)| read(op, mask)) || !head().any(|&(_, op)| read(op, mask + 8)) {
        return false;
    }
    let written = |base: u8, from: &[(usize, Ins)]| {
        let field = |wanted: i64, width: u8| {
            from.iter().find_map(|&(_, op)| match op {
                Ins::Store {
                    rt,
                    rn,
                    offset,
                    size,
                    simd: false,
                    ..
                } if rn == base && offset == wanted && size == width => Some(rt),
                _ => None,
            })
        };
        Some((field(0, 8)?, field(40, 1)?))
    };
    let Some((id, behavior)) = written(8, &code) else {
        return false;
    };
    code.iter().enumerate().any(|(at, &(_, data))| {
        let after = &code[at + 1..(at + 13).min(code.len())];
        read(data, hitboxes)
            && after
                .iter()
                .take(2)
                .any(|&(_, op)| matches!(op, Ins::Mov { imm, .. } if imm == super::STRIDE as u64))
            && after
                .iter()
                .find_map(|&(_, op)| match op {
                    Ins::Store {
                        rt,
                        rn,
                        offset: 0,
                        size: 8,
                        simd: false,
                        ..
                    } if rt == id => Some(rn),
                    _ => None,
                })
                .is_some_and(|record| written(record, after) == Some((id, behavior)))
            && after.iter().any(|&(_, op)| {
                matches!(op, Ins::Store { rn, offset, size: 8, simd: false, .. }
                    if rn == window && offset == hitboxes as i64 + 8)
            })
    })
}
