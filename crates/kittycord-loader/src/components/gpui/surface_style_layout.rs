use std::collections::BTreeSet;

use iced_x86::{FlowControl, Instruction, InstructionInfoFactory, Mnemonic, OpAccess, OpKind, Register};

use super::locate::{Layout, abi, call_target, decode_arm64};
use super::surface_resolver::x64_function;
use crate::utils::arm64::{Addressing, Ins, writes_gpr};
use crate::utils::image::Image;

#[derive(Clone, Copy)]
pub(super) struct ComputedFields {
    pub(super) foreground: Option<usize>,
    pub(super) background: usize,
    pub(super) border_color: usize,
    pub(super) opacity: usize,
    pub(super) font_size: Option<usize>,
    pub(super) font_weight: Option<usize>,
    pub(super) display: Option<usize>,
    pub(super) position: Option<usize>,
    pub(super) sizes: [Option<usize>; 7],
    pub(super) inset: [Option<usize>; 4],
    pub(super) padding: [Option<usize>; 4],
    pub(super) gap: [Option<usize>; 2],
    pub(super) borders: [Option<usize>; 4],
    pub(super) radii: [Option<usize>; 4],
    pub(super) flex_factors: [Option<usize>; 2],
    pub(super) flex_wrap: Option<usize>,
    pub(super) overflow: [Option<usize>; 2],
    pub(super) alignment: [Option<usize>; 2],
}

impl ComputedFields {
    pub(super) fn locate(image: &Image, refine: usize, layout: &Layout) -> Option<Self> {
        if image.arm64 {
            return Self::locate_arm64(image, refine, layout);
        }
        let code = x64_function(image, refine)?;
        // The host copies the CSS value from its refinement into the resolved Style.
        // Identify both base registers from the host ABI, then follow only
        // unchanged scalar/vector loads through a single basic block to their stores.
        let saved = |arg| {
            code.iter()
                .take(14)
                .find(|i| i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.op1_register() == arg)
                .map(|i| i.op0_register())
        };
        let [out_arg, in_arg, ..] = abi(image).0;
        let input = saved(in_arg)?;
        let output = saved(out_arg)?;
        let mut info = InstructionInfoFactory::new();
        let incoming_input = code
            .iter()
            .take_while(|ins| {
                ins.flow_control() == FlowControl::Next
                    && !info.info(ins).used_registers().iter().any(|register| {
                        register.register().full_register() == in_arg
                            && matches!(
                                register.access(),
                                OpAccess::Write | OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite
                            )
                    })
            })
            .count();
        // Optional enum bytes are copied only when they differ from the
        // field's empty tag. Follow the checked byte through that exact store.
        let enum_byte = |field: usize, empty: u8| {
            let mut matches: BTreeSet<_> = code
                .windows(4)
                .enumerate()
                .filter_map(|(index, ops)| {
                    let [load, compare, branch, next] = ops else {
                        return None;
                    };
                    if load.mnemonic() != Mnemonic::Movzx
                        || load.op0_register() != Register::EAX
                        || load.op1_kind() != OpKind::Memory
                        || load.memory_size().size() != 1
                        || (load.memory_base() != input && !(index < incoming_input && load.memory_base() == in_arg))
                        || load.memory_index() != Register::None
                        || load.memory_displacement64() as usize != field
                        || compare.mnemonic() != Mnemonic::Cmp
                        || compare.op0_register() != Register::AL
                        || compare.op1_kind() != OpKind::Immediate8
                        || compare.immediate8() != empty
                    {
                        return None;
                    }
                    let store = match branch.mnemonic() {
                        Mnemonic::Je if branch.near_branch_target() == next.next_ip() => next,
                        Mnemonic::Jne => {
                            let at = code
                                .binary_search_by_key(&branch.near_branch_target(), Instruction::ip)
                                .ok()?;
                            &code[at]
                        }
                        _ => return None,
                    };
                    (store.mnemonic() == Mnemonic::Mov
                        && store.op0_kind() == OpKind::Memory
                        && store.memory_base() == output
                        && store.memory_index() == Register::None
                        && store.op1_register() == Register::AL)
                        .then(|| store.memory_displacement64() as usize)
                })
                .collect();
            let offset = matches.pop_first()?;
            matches.is_empty().then_some(offset)
        };
        let mapped = |field: usize| {
            let mut dest = BTreeSet::new();
            for (idx, ins) in code.iter().enumerate() {
                if !matches!(ins.mnemonic(), Mnemonic::Mov | Mnemonic::Movss | Mnemonic::Movups)
                    || ins.op0_kind() != OpKind::Register
                    || ins.op1_kind() != OpKind::Memory
                    || ins.memory_base() != input
                    || ins.memory_displacement64() as usize != field
                {
                    continue;
                }
                let reg = ins.op0_register();
                for use_ in code.iter().skip(idx + 1).take(10) {
                    if !matches!(use_.mnemonic(), Mnemonic::Mov | Mnemonic::Movss | Mnemonic::Movups) {
                        break;
                    }
                    if use_.op0_kind() == OpKind::Register && use_.op0_register() == reg {
                        break;
                    }
                    if use_.op0_kind() == OpKind::Memory
                        && use_.memory_base() == output
                        && use_.op1_register() == reg
                        && use_.memory_size() == ins.memory_size()
                    {
                        dest.insert(use_.memory_displacement64() as usize);
                        break;
                    }
                }
            }
            (dest.len() == 1).then(|| *dest.first().unwrap())
        };

        let text = text_fields(image, &code, input, output, layout).unwrap_or_default();
        Self::from_copies(layout, mapped, enum_byte, text)
    }

    fn from_copies(
        layout: &Layout,
        mapped: impl Fn(usize) -> Option<usize>,
        enum_byte: impl Fn(usize, u8) -> Option<usize>,
        (foreground, font_size, font_weight): (Option<usize>, Option<usize>, Option<usize>),
    ) -> Option<Self> {
        let background = mapped(layout.background)?;
        if mapped(layout.background + 16)? != background + 16 {
            return None;
        }
        let length = |field| mapped(field).or_else(|| mapped(field + 4)?.checked_sub(4));
        Some(Self {
            foreground,
            background,
            border_color: mapped(layout.border_color + 4)?.checked_sub(4)?,
            opacity: mapped(layout.opacity + 4)?.checked_sub(4)?,
            font_size,
            font_weight,
            display: enum_byte(layout.display, u8::MAX),
            position: enum_byte(layout.position, 2),
            sizes: [
                layout.size,
                layout.size + 8,
                layout.min_size,
                layout.min_size + 8,
                layout.max_size,
                layout.max_size + 8,
                layout.flex_basis,
            ]
            .map(length),
            inset: std::array::from_fn(|i| length(layout.inset + i * 8)),
            padding: std::array::from_fn(|i| length(layout.padding + i * 8)),
            gap: [layout.gap, layout.gap + 8].map(length),
            borders: std::array::from_fn(|i| mapped(layout.border_widths + i * 8 + 4)?.checked_sub(4)),
            radii: std::array::from_fn(|i| mapped(layout.corner_radii + i * 8 + 4)?.checked_sub(4)),
            flex_factors: [layout.flex_grow, layout.flex_shrink].map(|at| mapped(at + 4)),
            flex_wrap: enum_byte(layout.flex_wrap, u8::MAX),
            overflow: [layout.overflow, layout.overflow + 1].map(|at| enum_byte(at, u8::MAX)),
            alignment: [layout.align_items, layout.justify_content].map(|at| enum_byte(at, u8::MAX)),
        })
    }

    fn locate_arm64(image: &Image, refine: usize, layout: &Layout) -> Option<Self> {
        let (start, end) = image.function_bounds(refine)?;
        let code = decode_arm64(image, start, end.checked_sub(start)?).ok()?;
        let input = arm64_saved(&code, 1)?;
        let output = arm64_saved(&code, 0)?;
        let incoming = code
            .iter()
            .take_while(|&&(pc, _)| image.try_read_i32(pc).is_some_and(|word| !writes_gpr(word as u32, 1)))
            .count();
        let copies = arm64_copies(image, &code, input, output);
        let mapped = |field| copied_offset(&copies, field);
        let enum_byte = |field, empty: u8| {
            let mut offsets: BTreeSet<_> = code
                .windows(4)
                .enumerate()
                .filter_map(|(index, ops)| {
                    let [
                        (
                            _,
                            Ins::Load {
                                rt,
                                rn,
                                offset,
                                size: 1,
                                mode: Addressing::Offset,
                                simd: false,
                            },
                        ),
                        (
                            _,
                            Ins::Add {
                                rd: 31,
                                rn: compared,
                                imm,
                                flags: true,
                            },
                        ),
                        (_, Ins::BCond { cond, target }),
                        next,
                    ] = *ops
                    else {
                        return None;
                    };
                    let store = match cond {
                        0 if target == next.0 + 4 => next.1,
                        1 => code[code.binary_search_by_key(&target, |&(pc, _)| pc).ok()?].1,
                        _ => return None,
                    };
                    let Ins::Store {
                        rt: value,
                        rn: dest,
                        offset: field_out,
                        size: 1,
                        mode: Addressing::Offset,
                        simd: false,
                    } = store
                    else {
                        return None;
                    };
                    (usize::try_from(offset).ok() == Some(field)
                        && (rn == input || rn == 1 && index < incoming)
                        && rt == compared
                        && compared == value
                        && dest == output
                        && imm == -i64::from(empty))
                    .then(|| usize::try_from(field_out).ok())?
                })
                .collect();
            offsets.pop_first().filter(|_| offsets.is_empty())
        };
        let text = arm64_text_fields(image, &code, input, output, layout).unwrap_or_default();
        Self::from_copies(layout, mapped, enum_byte, text)
    }
}

fn arm64_saved(code: &[(usize, Ins)], argument: u8) -> Option<u8> {
    code.iter().take(14).find_map(|&(_, ins)| match ins {
        Ins::MovReg { rd, rm } if rm == argument => Some(rd),
        _ => None,
    })
}

fn copied_offset(copies: &[(usize, usize, usize)], field: usize) -> Option<usize> {
    let mut destinations: BTreeSet<_> = copies
        .iter()
        .filter_map(|&(from, to, size)| {
            let delta = field.checked_sub(from)?;
            (delta < size).then_some(to + delta)
        })
        .collect();
    destinations.pop_first().filter(|_| destinations.is_empty())
}

fn arm64_text_fields(
    image: &Image,
    code: &[(usize, Ins)],
    input: u8,
    output: u8,
    layout: &Layout,
) -> Option<(Option<usize>, Option<usize>, Option<usize>)> {
    // The text helper takes the same Style and StyleRefinement pointers.
    // Require all three named payload copies in the same helper.
    let mut matches: BTreeSet<_> = code
        .windows(3)
        .filter_map(|ops| {
            let [
                (_, Ins::MovReg { rd: 0, rm: dst }),
                (_, Ins::MovReg { rd: 1, rm: src }),
                (_, Ins::Bl(helper)),
            ] = *ops
            else {
                return None;
            };
            if dst != output || src != input {
                return None;
            }
            let (start, end) = image.function_bounds(helper)?;
            if start != helper {
                return None;
            }
            let body = decode_arm64(image, start, end.checked_sub(start)?).ok()?;
            let copies = arm64_copies(image, &body, arm64_saved(&body, 1)?, arm64_saved(&body, 0)?);
            let payload = |offset| copied_offset(&copies, offset + 4)?.checked_sub(4);
            Some((
                Some(payload(layout.text_color)?),
                Some(payload(layout.font_size)?),
                Some(payload(layout.font_weight)?),
            ))
        })
        .collect();
    matches.pop_first().filter(|_| matches.is_empty())
}

fn arm64_copies(image: &Image, code: &[(usize, Ins)], input: u8, output: u8) -> Vec<(usize, usize, usize)> {
    // A colour copy can address the payload with ADD before loading it.
    // Accept only a nearby definition in this instruction block.
    let address = |index: usize, register, base, displacement| {
        if register == base {
            return usize::try_from(displacement).ok();
        }
        for &(pc, ins) in code[index.saturating_sub(6)..index].iter().rev() {
            match ins {
                Ins::Add {
                    rd,
                    rn,
                    imm,
                    flags: false,
                } if rd == register && rn == base => {
                    return usize::try_from(imm.checked_add(displacement)?).ok();
                }
                Ins::Bl(_) | Ins::B(_) | Ins::BCond { .. } | Ins::Cbz { .. } | Ins::Tbz { .. } => break,
                _ if writes_gpr(image.try_read_i32(pc)? as u32, register) => break,
                _ => {}
            }
        }
        None
    };
    code.windows(2)
        .enumerate()
        .filter_map(|(index, ops)| match *ops {
            [
                (
                    _,
                    Ins::Load {
                        rt,
                        rn,
                        offset,
                        size,
                        mode: Addressing::Offset,
                        simd,
                    },
                ),
                (
                    _,
                    Ins::Store {
                        rt: value,
                        rn: dest,
                        offset: to,
                        size: written,
                        mode: Addressing::Offset,
                        simd: float,
                    },
                ),
            ] if rt == value && size == written && simd == float => Some((
                address(index, rn, input, offset)?,
                address(index + 1, dest, output, to)?,
                size as usize,
            )),
            [
                (
                    _,
                    Ins::LoadPair {
                        rt,
                        rt2,
                        rn,
                        offset,
                        size,
                        mode: Addressing::Offset,
                        simd,
                    },
                ),
                (
                    _,
                    Ins::StorePair {
                        rt: a,
                        rt2: b,
                        rn: dest,
                        offset: to,
                        size: written,
                        mode: Addressing::Offset,
                        simd: float,
                    },
                ),
            ] if rt == a && rt2 == b && rn == input && dest == output && size == written && simd == float => Some((
                usize::try_from(offset).ok()?,
                usize::try_from(to).ok()?,
                2 * size as usize,
            )),
            [
                (
                    _,
                    Ins::Load {
                        rt,
                        rn,
                        offset,
                        size: 4,
                        mode: Addressing::Offset,
                        simd: true,
                    },
                ),
                (_, next),
            ] if rn == input => {
                let (tag_index, tag_register) = match next {
                    Ins::Mov { rd, imm: 1 } => (index + 2, Some(rd)),
                    Ins::Store { .. } => (index + 1, None),
                    _ => return None,
                };
                let (
                    _,
                    Ins::Store {
                        rt: written_tag,
                        rn: tag_dest,
                        offset: tag,
                        size: 4,
                        mode: Addressing::Offset,
                        simd: false,
                    },
                ) = *code.get(tag_index)?
                else {
                    return None;
                };
                if tag_dest != output || tag_register.is_some_and(|reg| reg != written_tag) {
                    return None;
                }
                let (
                    _,
                    Ins::Store {
                        rt: value,
                        rn: dest,
                        offset: to,
                        size: 4,
                        mode: Addressing::Offset,
                        simd: true,
                    },
                ) = *code.get(tag_index + 1)?
                else {
                    return None;
                };
                (value == rt && dest == output && to == tag + 4)
                    .then(|| Some((usize::try_from(offset).ok()?, usize::try_from(to).ok()?, 4)))?
            }
            _ => None,
        })
        .collect()
}
fn text_fields(
    image: &Image,
    code: &[iced_x86::Instruction],
    input: iced_x86::Register,
    output: iced_x86::Register,
    layout: &Layout,
) -> Option<(Option<usize>, Option<usize>, Option<usize>)> {
    let colour = layout.text_color;
    let [out_arg, in_arg, ..] = abi(image).0;
    let mut fields = BTreeSet::new();
    for args in code.windows(3) {
        let [dst, src, call] = args else { continue };
        if dst.mnemonic() != Mnemonic::Mov
            || dst.op0_register() != out_arg
            || dst.op1_register() != output
            || src.mnemonic() != Mnemonic::Mov
            || src.op0_register() != in_arg
            || src.op1_register() != input
        {
            continue;
        }
        let Some(body) = call_target(image, call).and_then(|entry| x64_function(image, entry)) else {
            continue;
        };
        for ops in body.windows(7).take(24) {
            let [src, dst, test, skip, tag, load, store] = ops else {
                continue;
            };
            if src.mnemonic() == Mnemonic::Mov
                && src.op1_register() == in_arg
                && dst.mnemonic() == Mnemonic::Mov
                && dst.op1_register() == out_arg
                && test.mnemonic() == Mnemonic::Cmp
                && test.memory_base() == in_arg
                && test.memory_displacement64() as usize == colour
                && test.op1_kind() == OpKind::Immediate8to32
                && test.immediate8to32() == 1
                && skip.mnemonic() == Mnemonic::Jne
                && skip.near_branch_target() == store.next_ip()
                && tag.mnemonic() == Mnemonic::Mov
                && tag.memory_base() == dst.op0_register()
                && tag.op1_kind() == OpKind::Immediate32
                && tag.immediate32() == 1
                && load.mnemonic() == Mnemonic::Movups
                && load.memory_base() == src.op0_register()
                && load.memory_displacement64() as usize == colour + 4
                && store.mnemonic() == Mnemonic::Movups
                && store.memory_base() == dst.op0_register()
                && store.op1_register() == load.op0_register()
                && store.memory_displacement64() == tag.memory_displacement64() + 4
                && [test, tag, load, store]
                    .iter()
                    .all(|i| i.memory_index() == Register::None)
            {
                let scalar = |offset, is_size| {
                    body.windows(4).find_map(|ops| {
                        let [skip, load, tag, store] = ops else { return None };
                        if skip.mnemonic() != if is_size { Mnemonic::Je } else { Mnemonic::Jne }
                            || skip.near_branch_target() != store.next_ip()
                            || load.mnemonic() != Mnemonic::Movss
                            || load.memory_base() != src.op0_register()
                            || load.memory_displacement64() as usize != offset + 4
                            || tag.mnemonic() != Mnemonic::Mov
                            || tag.memory_base() != dst.op0_register()
                            || store.mnemonic() != Mnemonic::Movss
                            || store.memory_base() != dst.op0_register()
                            || store.op1_register() != load.op0_register()
                            || store.memory_displacement64() != tag.memory_displacement64() + 4
                            || [load, tag, store].iter().any(|i| i.memory_index() != Register::None)
                        {
                            return None;
                        }
                        let check = body.iter().position(|ins| ins.next_ip() == skip.ip())?;
                        let comparison = body.get(check)?;
                        if comparison.mnemonic() != Mnemonic::Cmp || comparison.op1_kind() != OpKind::Immediate8to32 {
                            return None;
                        }
                        let valid = if is_size {
                            let discr = body.get(check.checked_sub(1)?)?;
                            comparison.immediate8to32() == 2
                                && discr.mnemonic() == Mnemonic::Mov
                                && discr.memory_base() == src.op0_register()
                                && discr.memory_displacement64() as usize == offset
                                && discr.op0_register() == comparison.op0_register()
                                && tag.op1_register() == comparison.op0_register()
                        } else {
                            comparison.immediate8to32() == 1
                                && comparison.memory_base() == src.op0_register()
                                && comparison.memory_displacement64() as usize == offset
                                && tag.op1_kind() == OpKind::Immediate32
                                && tag.immediate32() == 1
                        };
                        valid.then_some(tag.memory_displacement64() as usize)
                    })
                };
                fields.insert((
                    Some(tag.memory_displacement64() as usize),
                    scalar(layout.font_size, true),
                    scalar(layout.font_weight, false),
                ));
            }
        }
    }
    (fields.len() == 1).then(|| *fields.first().unwrap())
}
