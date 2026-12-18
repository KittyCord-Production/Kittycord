use std::collections::BTreeSet;

use iced_x86::{
    Decoder, DecoderOptions, FlowControl, Instruction, InstructionInfoFactory, Mnemonic, OpAccess, OpKind, Register,
};

use super::locate::{self, Basics};
use crate::utils::arm64::{self, Addressing, Ins};
use crate::utils::image::Image;

pub(super) struct StyleResolver {
    pub(super) entry: usize,
    pub(super) refine: usize,
    pub(super) div_interactivity: usize,
}

pub(super) fn div_style_access(image: &Image, style_mut: usize) -> Option<(usize, usize)> {
    if image.arm64 {
        arm64_accessor(image, style_mut)
    } else {
        x64_accessor(image, style_mut)
    }
    .filter(|&(offset, _)| offset <= size_of::<super::Div>() - size_of::<usize>())
}

pub(super) fn locate(image: &Image, basics: &Basics) -> Result<StyleResolver, &'static str> {
    let (div_interactivity, style) =
        div_style_access(image, basics.style_mut).ok_or("GPUI Div Interactivity layout unavailable")?;

    // The resolver is called during both phases. Their GPUI source locations
    // survive stripping across all desktop targets.
    let owners = |column| {
        image
            .functions_at_column("elements/div.rs".as_bytes(), column)
            .into_iter()
            .collect::<BTreeSet<_>>()
    };
    let prepaint = owners(18);
    let paint = owners(48);
    let mut candidates = prepaint.intersection(&paint).filter_map(|&(entry, end)| {
        let refine = if image.arm64 {
            arm64_refinement(image, entry, end, style)?
        } else {
            x64_refinement(image, entry, end, style)?
        };
        (image.function_start(refine) == Some(refine)).then_some(StyleResolver {
            entry,
            refine,
            div_interactivity,
        })
    });
    candidates
        .next()
        .filter(|_| candidates.next().is_none())
        .ok_or("GPUI computed style resolver or refinement unavailable")
}

pub(super) fn x64_function(image: &Image, address: usize) -> Option<Vec<Instruction>> {
    let (start, end) = image.function_bounds(address)?;
    if start != address {
        return None;
    }
    x64_code(image, start, end)
}

fn drawable_slot(image: &Image, table: usize, slot: usize) -> Option<usize> {
    let bytes = image.read(table.checked_add(slot.checked_mul(8)?)?, 8)?;
    Some(usize::from_le_bytes(bytes.try_into().ok()?))
}

pub(super) fn drawable_method_x64(image: &Image, table: usize, slot: usize) -> Option<usize> {
    let entry = drawable_slot(image, table, slot)?;
    let ins = Decoder::with_ip(64, image.read(entry, 15)?, entry as u64, DecoderOptions::NONE).decode();
    if ins.mnemonic() == Mnemonic::Jmp {
        locate::branch_target(image, &ins)
    } else {
        (image.function_start(entry) == Some(entry)).then_some(entry)
    }
}

pub(super) struct DrawableMethods {
    pub(super) layout: usize,
    pub(super) prepaint: usize,
    pub(super) paint: Option<usize>,
}

pub(super) fn drawable_x64(image: &Image, into_any: usize) -> Option<DrawableMethods> {
    // The actual Drawable<Div> vtable written into AnyElement identifies both
    // monomorphized methods. Check each against its GPUI source location.
    let conversion = x64_function(image, into_any)?;
    let mut tables = conversion.windows(2).filter_map(|p| {
        let [load, store] = p else { return None };
        if load.mnemonic() != Mnemonic::Lea
            || !load.is_ip_rel_memory_operand()
            || store.mnemonic() != Mnemonic::Mov
            || store.op0_kind() != OpKind::Memory
            || store.op1_register() != load.op0_register()
            || store.memory_displacement64() != 16
        {
            return None;
        }
        let table = load.ip_rel_memory_address() as usize;
        let layout = drawable_method_x64(image, table, 4)?;
        let prepaint = drawable_method_x64(image, table, 5)?;
        drawable_methods_match(image, layout, prepaint).then(|| DrawableMethods {
            layout,
            prepaint,
            paint: drawable_method_x64(image, table, 6),
        })
    });
    let methods = tables.next()?;
    tables.next().is_none().then_some(methods)
}

fn drawable_methods_match(image: &Image, layout: usize, prepaint: usize) -> bool {
    let owns_location = |function, path: &str, column| {
        image
            .column_refs(path.as_bytes(), column)
            .into_iter()
            .any(|site| image.function_start(site) == Some(function))
    };
    owns_location(prepaint, "element.rs", 18)
        && (owns_location(layout, "element.rs", 18) || owns_location(layout, "arena.rs", 14))
}

// Both Drawable phases clone the optional ElementId before they push it on the
// window stack. Require agreement on the field and the cloning function.
pub(super) fn element_id(image: &Image, into_any: usize) -> Option<usize> {
    if image.arm64 {
        return element_id_arm64(image, into_any);
    }
    let DrawableMethods { layout, prepaint, .. } = drawable_x64(image, into_any)?;
    let clone_input = locate::abi(image).0[1];
    let fields = |routine| {
        let mut result = std::collections::BTreeSet::new();
        let code = x64_function(image, routine)?;
        for (n, cmp) in code.iter().enumerate() {
            if cmp.mnemonic() != Mnemonic::Cmp
                || cmp.op0_kind() != OpKind::Memory
                || cmp.op1_kind() != OpKind::Immediate8
                || cmp.immediate8() != 255
            {
                continue;
            }
            let field = cmp.memory_displacement64() as usize;
            let Some(follow) = code.get(n + 1..n + 7) else { continue };
            if follow[0].mnemonic() != Mnemonic::Je {
                continue;
            }
            let address = &follow[1];
            let same = match address.mnemonic() {
                Mnemonic::Lea => {
                    address.memory_base() == cmp.memory_base() && address.memory_displacement64() as usize == field
                }
                Mnemonic::Add => {
                    cmp.memory_base() == clone_input
                        && address.op1_kind() == OpKind::Immediate32to64
                        && address.immediate32to64() as usize == field
                }
                _ => false,
            };
            if !same || address.op0_register() != clone_input {
                continue;
            }
            if let Some(clone) = follow.iter().skip(2).find_map(|ins| locate::call_target(image, ins)) {
                result.insert((field, clone));
            }
        }
        Some(result)
    };
    let a = fields(layout)?;
    let b = fields(prepaint)?;
    let mut shared = a.intersection(&b);
    let &(field, _) = shared.next()?;
    shared.next().is_none().then_some(field)
}

fn element_id_arm64(image: &Image, into_any: usize) -> Option<usize> {
    let DrawableMethods { layout, prepaint, .. } = drawable_arm64(image, into_any)?;
    let a = arm64_element_id_fields(image, layout)?;
    let b = arm64_element_id_fields(image, prepaint)?;
    let mut shared = a.intersection(&b);
    let &(field, _) = shared.next()?;
    shared.next().is_none().then_some(field)
}

fn drawable_arm64(image: &Image, into_any: usize) -> Option<DrawableMethods> {
    let (_, end) = image.function_bounds(into_any)?;
    let code = locate::decode_arm64(image, into_any, end.checked_sub(into_any)?).ok()?;
    let out = code.iter().take(16).find_map(|&(_, ins)| match ins {
        Ins::MovReg { rd, rm: 8 } => Some(rd),
        _ => None,
    })?;
    let mut candidates = code.windows(3).filter_map(|ops| {
        let [
            (_, Ins::Adrp { rd, page }),
            (
                _,
                Ins::Add {
                    rd: table,
                    rn,
                    imm,
                    flags: false,
                },
            ),
            (
                _,
                Ins::StorePair {
                    rt,
                    rt2: 31,
                    rn: dest,
                    offset: 16,
                    size: 8,
                    mode: Addressing::Offset,
                    simd: false,
                },
            ),
        ] = *ops
        else {
            return None;
        };
        if rd != rn || rt != table || dest != out {
            return None;
        }
        let table = page.checked_add(usize::try_from(imm).ok()?)?;
        let method = |slot| {
            let entry = drawable_slot(image, table, slot)?;
            match locate::decode_arm64(image, entry, 4).ok()?.as_slice() {
                [(_, Ins::B(function))] => Some(*function),
                _ => (image.function_start(entry) == Some(entry)).then_some(entry),
            }
        };
        let layout = method(4)?;
        let prepaint = method(5)?;
        drawable_methods_match(image, layout, prepaint).then(|| DrawableMethods {
            layout,
            prepaint,
            paint: method(6),
        })
    });
    candidates.next().filter(|_| candidates.next().is_none())
}

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
pub(super) struct AncestrySites {
    pub(super) layout: usize,
    pub(super) prepaint: usize,
    pub(super) paint: usize,
    pub(super) interactivity: usize,
}

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
pub(super) fn ancestry(
    image: &Image,
    into_any: usize,
    element_id: usize,
    div_field: usize,
) -> Result<AncestrySites, String> {
    let methods = if image.arm64 {
        drawable_arm64(image, into_any)
    } else {
        drawable_x64(image, into_any)
    };
    let DrawableMethods {
        layout,
        prepaint,
        paint,
    } = methods.ok_or("GPUI Drawable<Div> vtable unavailable")?;
    let paint = paint.ok_or("GPUI Drawable<Div>::paint unavailable")?;
    if paint == layout || paint == prepaint || image.function_start(paint) != Some(paint) {
        return Err("GPUI Drawable<Div>::paint entry is invalid".into());
    }
    let offset = |method| {
        if image.arm64 {
            arm64_interactivity(image, method, element_id)
        } else {
            x64_interactivity(image, method, element_id)
        }
    };
    let interactivity = offset(layout)
        .filter(|&field| field >= div_field && field < size_of::<super::Div>() * 2)
        .filter(|&field| offset(prepaint) == Some(field))
        .ok_or("GPUI Drawable<Div> phases must agree on their Interactivity field")?;
    for (method, name) in [(layout, "request_layout"), (prepaint, "prepaint"), (paint, "paint")] {
        crate::utils::arguments::forwards(image, method, 3).map_err(|error| error.describe(name))?;
    }
    Ok(AncestrySites {
        layout,
        prepaint,
        paint,
        interactivity,
    })
}

#[cfg(any(test, windows, target_os = "linux", target_os = "macos"))]
pub(super) fn x64_interactivity(image: &Image, method: usize, element_id: usize) -> Option<usize> {
    let code = x64_function(image, method)?;
    let receiver = locate::abi(image).0[0];
    let mut fields = code.windows(2).filter_map(|ops| {
        let [load, tag] = ops else { return None };
        let owner = load.memory_base();
        (load.mnemonic() == Mnemonic::Mov
            && load.op1_kind() == OpKind::Memory
            && load.memory_size().size() == size_of::<usize>()
            && load.memory_index() == Register::None
            && tag.mnemonic() == Mnemonic::Cmp
            && tag.op0_kind() == OpKind::Memory
            && tag.memory_base() == load.op0_register()
            && tag.memory_displacement64() as usize == element_id
            && tag.op1_kind() == OpKind::Immediate8
            && tag.immediate8() == u8::MAX
            && code.iter().take(18).any(|ins| {
                ins.mnemonic() == Mnemonic::Mov && ins.op0_register() == owner && ins.op1_register() == receiver
            }))
        .then_some(load.memory_displacement64() as usize)
    });
    fields.next().filter(|_| fields.next().is_none())
}

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
fn arm64_interactivity(image: &Image, method: usize, element_id: usize) -> Option<usize> {
    use crate::utils::flow::{self, Holder, Value};
    use crate::utils::ops::{Mem, Op, Operand};
    use std::ops::ControlFlow;
    let (_, end) = image.function_bounds(method)?;
    let mut fields = BTreeSet::new();
    let mut tag = None;
    flow::walk::<()>(image, method, end, |insn, state| {
        if let (
            Some((loaded, field)),
            Op::Compare {
                lhs,
                rhs: Operand::Imm(255),
            },
        ) = (tag, insn.op)
            && lhs == Operand::Reg(loaded)
        {
            fields.insert(field);
        }
        tag = match insn.op {
            Op::Load {
                dst,
                pair: None,
                mem:
                    Mem {
                        base: Some(base),
                        offset,
                        mode: Addressing::Offset,
                    },
                size: 1,
            } if usize::try_from(offset).ok() == Some(element_id) => match state.value(base) {
                Value::Loaded {
                    from: Holder::Argument(0),
                    offset: field,
                    size: 8,
                } => usize::try_from(field).ok().map(|field| (dst, field)),
                _ => None,
            },
            _ => None,
        };
        ControlFlow::Continue(())
    });
    let field = fields.pop_first()?;
    fields.is_empty().then_some(field)
}

fn arm64_element_id_fields(image: &Image, routine: usize) -> Option<BTreeSet<(usize, usize)>> {
    let (_, end) = image.function_bounds(routine)?;
    let code = locate::decode_arm64(image, routine, end.checked_sub(routine)?).ok()?;
    Some(
        code.windows(6)
            .filter_map(|ops| {
                let [
                    (
                        _,
                        Ins::Load {
                            rt,
                            rn: inter,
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
                            rn: tag,
                            imm: -255,
                            flags: true,
                        },
                    ),
                    (_, Ins::BCond { cond: 0, target }),
                    (_, Ins::Add { rd: 0, .. }),
                    (
                        _,
                        Ins::Add {
                            rd: 1,
                            rn,
                            imm,
                            flags: false,
                        },
                    ),
                    (call, Ins::Bl(clone)),
                ] = *ops
                else {
                    return None;
                };
                (rt == tag && rn == inter && offset == imm && target > call)
                    .then(|| Some((usize::try_from(offset).ok()?, clone)))?
            })
            .collect(),
    )
}

fn x64_accessor(image: &Image, start: usize) -> Option<(usize, usize)> {
    let (_, end) = image.function_bounds(start)?;
    let code = x64_code(image, start, end)?;
    let div = locate::abi(image).0[0];
    let mut matches = code.windows(2).filter_map(|pair| {
        let [inter, style] = pair else { return None };
        Some((
            x64_load(inter, Register::RAX, div)?,
            x64_load(style, Register::RAX, Register::RAX)?,
        ))
    });
    matches.next().filter(|_| matches.next().is_none())
}

fn x64_refinement(image: &Image, start: usize, end: usize, style: usize) -> Option<usize> {
    let code = x64_code(image, start, end)?;
    let (args, _) = locate::abi(image);
    let input = args[1];
    let mut info = InstructionInfoFactory::new();
    let mut receivers = vec![input];
    let mut loads = BTreeSet::new();
    for (index, ins) in code.iter().enumerate() {
        if receivers
            .iter()
            .any(|&receiver| x64_load(ins, input, receiver) == Some(style))
        {
            loads.insert(index);
        }
        let copied = ins.mnemonic() == Mnemonic::Mov
            && ins.op0_kind() == OpKind::Register
            && ins.op0_register().size() == size_of::<usize>()
            && ins.op1_kind() == OpKind::Register
            && receivers.contains(&ins.op1_register());
        let written: Vec<_> = info
            .info(ins)
            .used_registers()
            .iter()
            .filter(|used| {
                matches!(
                    used.access(),
                    OpAccess::Write | OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite
                )
            })
            .map(|used| used.register().full_register())
            .collect();
        receivers.retain(|receiver| !written.contains(receiver));
        if ins.flow_control() == FlowControl::Call {
            receivers.retain(|&receiver| {
                matches!(
                    receiver,
                    Register::RBX | Register::RBP | Register::R12 | Register::R13 | Register::R14 | Register::R15
                ) || args[0] == Register::RCX && matches!(receiver, Register::RSI | Register::RDI)
            });
        }
        if copied {
            receivers.push(ins.op0_register());
        }
    }
    let calls: Vec<_> = code
        .iter()
        .enumerate()
        .filter_map(|(index, ins)| Some((index, locate::call_target(image, ins)?)))
        .collect();
    let mut candidates = BTreeSet::new();
    for &(at, target) in &calls {
        if (at.saturating_sub(4)..at).any(|index| loads.contains(&index))
            && calls.iter().filter(|&&(_, callee)| callee == target).count() >= 4
        {
            candidates.insert(target);
        }
    }
    candidates.pop_first().filter(|_| candidates.is_empty())
}

fn x64_code(image: &Image, start: usize, end: usize) -> Option<Vec<Instruction>> {
    Some(
        Decoder::with_ip(
            64,
            image.read(start, end.checked_sub(start)?)?,
            start as u64,
            DecoderOptions::NONE,
        )
        .into_iter()
        .collect(),
    )
}

fn x64_load(ins: &Instruction, to: Register, from: Register) -> Option<usize> {
    (ins.mnemonic() == Mnemonic::Mov
        && ins.op0_register() == to
        && ins.op1_kind() == OpKind::Memory
        && ins.memory_base() == from
        && ins.memory_index() == Register::None)
        .then_some(ins.memory_displacement64() as usize)
}

fn arm64_accessor(image: &Image, start: usize) -> Option<(usize, usize)> {
    let code = locate::decode_arm64(image, start, 0x40).ok()?;
    let ret = code.iter().position(|&(_, ins)| matches!(ins, Ins::Ret))?;
    let [
        ..,
        (
            _,
            Ins::Load {
                rt: 0,
                rn: holder,
                offset: style,
                size: 8,
                mode: Addressing::Offset,
                simd: false,
            },
        ),
    ] = code[..ret]
    else {
        return None;
    };
    let (rn, interactivity) = code[..ret - 1].iter().rev().find_map(|&(_, ins)| match ins {
        Ins::Load {
            rt,
            rn,
            offset,
            size,
            mode,
            simd,
        } if rt == holder => Some((rn, (size == 8 && mode == Addressing::Offset && !simd).then_some(offset))),
        Ins::LoadPair {
            rt,
            rt2,
            rn,
            offset,
            size,
            mode,
            simd,
        } if rt == holder || rt2 == holder => Some((
            rn,
            (size == 8 && mode == Addressing::Offset && !simd).then_some(offset + if rt2 == holder { 8 } else { 0 }),
        )),
        Ins::MovReg { rd, .. } | Ins::Add { rd, .. } if rd == holder => Some((rd, None)),
        _ => None,
    })?;
    if rn != 0 {
        return None;
    }
    Some((usize::try_from(interactivity?).ok()?, usize::try_from(style).ok()?))
}

fn arm64_refinement(image: &Image, start: usize, end: usize, style: usize) -> Option<usize> {
    let code = locate::decode_arm64(image, start, end.checked_sub(start)?).ok()?;
    let mut candidates = BTreeSet::new();
    for pair in code.windows(3) {
        let [
            (
                load,
                Ins::Load {
                    rt: 1,
                    rn,
                    offset,
                    size: 8,
                    mode: Addressing::Offset,
                    simd: false,
                },
            ),
            (
                _,
                Ins::Add {
                    rd: 0,
                    rn: 31,
                    flags: false,
                    ..
                },
            ),
            (_, Ins::Bl(target)),
        ] = *pair
        else {
            continue;
        };
        if usize::try_from(offset).ok() == Some(style)
            && (code
                .iter()
                .take(20)
                .any(|&(_, ins)| ins == (Ins::MovReg { rd: rn, rm: 0 }))
                || rn == 0
                    && code.iter().take_while(|&&(pc, _)| pc < load).all(|&(pc, ins)| {
                        !matches!(ins, Ins::Bl(_) | Ins::Blr(_))
                            && image
                                .read(pc, 4)
                                .and_then(|word| word.try_into().ok())
                                .is_some_and(|word| {
                                    let word = u32::from_le_bytes(word);
                                    word & 0x0E00_0000 == 0x0E00_0000 || !arm64::writes_gpr(word, 0)
                                })
                    }))
            && code.iter().filter(|&&(_, ins)| ins == Ins::Bl(target)).count() >= 4
        {
            candidates.insert(target);
        }
    }
    candidates.pop_first().filter(|_| candidates.is_empty())
}

#[test]
fn locates_native_surface_resolver_on_desktop_images() {
    for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
            continue;
        };
        let basics = locate::basics(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
        let resolver = locate(&image, &basics).unwrap_or_else(|error| panic!("{variable}: {error}"));
        assert_ne!(resolver.entry, resolver.refine, "{variable}");
        assert_ne!(resolver.div_interactivity, 0, "{variable}");
        assert!(
            element_id(&image, basics.into_any).is_some(),
            "{variable}: the Drawable layout and prepaint methods must agree on the native ElementId"
        );
        let layout = locate::Layout::resolve(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
        let fields = super::surface_style_layout::ComputedFields::locate(&image, resolver.refine, &layout)
            .unwrap_or_else(|| panic!("{variable}: native Style copy fields unavailable"));
        assert!(fields.display.is_some(), "{variable}: display");
        assert!(fields.position.is_some(), "{variable}: position");
        assert!(fields.sizes[0].is_some(), "{variable}: width");
        assert!(fields.inset.iter().all(Option::is_some), "{variable}: four inset edges");
    }
}
