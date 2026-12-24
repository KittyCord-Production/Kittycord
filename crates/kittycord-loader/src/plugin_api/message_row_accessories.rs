#[cfg(all(test, windows, target_arch = "x86_64"))]
use iced_x86::{InstructionInfoFactory, OpAccess};

use iced_x86::{Code, Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};

use crate::utils::{
    arguments,
    image::{Image, Survivors, choose},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(all(test, windows, target_arch = "x86_64"))]
pub(super) struct NativeAccessoryBuilder {
    pub target: usize,
    pub arguments: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(all(test, windows, target_arch = "x86_64"))]
pub(super) struct NativeStickerLabel {
    pub call_site: usize,
    pub target: usize,
}

fn instructions(image: &Image, start: usize, size: usize) -> Option<Vec<Instruction>> {
    let bytes = image.read(start, size)?;
    Some(
        Decoder::with_ip(64, bytes, start as u64, DecoderOptions::NONE)
            .into_iter()
            .collect(),
    )
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
fn pe_guard_dispatch_slot(image: &Image) -> Option<usize> {
    // Windows replaces the default JMP RAX target when it loads a CFG image.
    // The PE32+ load-config directory still names the dispatch pointer slot.
    let u32_at = |at| {
        image
            .read(at, 4)
            .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
    };
    let pe = image.base.checked_add(u32_at(image.base + 0x3c)? as usize)?;
    if image.read(pe, 4)? != b"PE\0\0" || image.read(pe + 24, 2)? != [0x0b, 0x02] {
        return None;
    }
    let directory = pe + 24 + 112 + 10 * 8;
    let rva = u32_at(directory)? as usize;
    if rva == 0 || u32_at(directory + 4)? < 0x80 {
        return None;
    }
    let config = image.base.checked_add(rva)?;
    if u32_at(config)? < 0x80 {
        return None;
    }
    let pointer = image.read(config + 0x78, 8)?;
    let slot = usize::from_le_bytes(pointer.try_into().ok()?);
    image.read(slot, 8)?;
    Some(slot)
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
fn win64_dispatch_slot(image: &Image, call: &Instruction) -> Option<usize> {
    if call.code() != Code::Call_rm64 || !call.is_ip_rel_memory_operand() {
        return None;
    }
    let slot = call.ip_rel_memory_address() as usize;
    if pe_guard_dispatch_slot(image) == Some(slot) {
        return Some(slot);
    }
    let pointer = image.read(slot, size_of::<usize>())?;
    let target = usize::from_le_bytes(pointer.try_into().ok()?);
    let code = instructions(image, target, 2)?;
    matches!(code.as_slice(), [jump] if jump.mnemonic() == Mnemonic::Jmp && jump.op0_register() == Register::RAX)
        .then_some(slot)
}

fn functions_for_literal(image: &Image, literal: &[u8]) -> Vec<usize> {
    image
        .find(literal)
        .into_iter()
        .flat_map(|address| image.lea_refs(address))
        .filter_map(|reference| image.function_start(reference))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(all(test, windows, target_arch = "x86_64"))]
struct CallbackLayout {
    table_slot: usize,
    descriptor_offset: usize,
    arguments: usize,
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
fn render_callback_layout(image: &Image, row: usize) -> Result<CallbackLayout, String> {
    let (start, end) = image
        .function_bounds(row)
        .ok_or("message row render has no function bounds")?;
    let code = instructions(image, start, end - start).ok_or("message row render is unreadable")?;
    let sticker_renderers = functions_for_literal(image, b"ERROR_LOADING_STICKER");
    let direct = code.iter().any(|ins| {
        ins.code() == Code::Call_rel32_64 && sticker_renderers.contains(&(ins.near_branch_target() as usize))
    });
    let (sticker_index, _) = choose(
        code.iter()
            .enumerate()
            .filter(|(_, ins)| {
                if ins.code() != Code::Call_rel32_64 {
                    return false;
                }
                let target = ins.near_branch_target() as usize;
                if direct {
                    return sticker_renderers.contains(&target);
                }
                image
                    .callees(target, crate::utils::image::Callees::DIRECT)
                    .iter()
                    .any(|callee| sticker_renderers.contains(callee))
            })
            .collect::<Vec<_>>(),
        Survivors::One,
        Ok,
    )
    .named("message row sticker renderer call")?;
    let (dispatch_index, _) = code
        .iter()
        .enumerate()
        .skip(sticker_index + 1)
        .take(48)
        .find(|(_, ins)| ins.mnemonic() == Mnemonic::Call)
        .filter(|(_, ins)| win64_dispatch_slot(image, ins).is_some())
        .ok_or("sticker list is not passed to a native render callback")?;
    let callback_reg = code
        .get(dispatch_index - 1)
        .filter(|ins| {
            matches!(ins.code(), Code::Mov_r64_rm64 | Code::Mov_rm64_r64)
                && ins.op0_register() == Register::RAX
                && ins.op1_kind() == OpKind::Register
                && matches!(
                    ins.op1_register(),
                    Register::RDI
                        | Register::RSI
                        | Register::RBX
                        | Register::R12
                        | Register::R13
                        | Register::R14
                        | Register::R15
                )
        })
        .ok_or("accessory callback is not held in a saved register")?
        .op1_register();
    let mut info = InstructionInfoFactory::new();
    let table_load = (0..dispatch_index - 1)
        .rev()
        .take(220)
        .find(|&i| {
            info.info(&code[i]).used_registers().iter().any(|used| {
                used.register().full_register() == callback_reg
                    && matches!(
                        used.access(),
                        OpAccess::Write | OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite
                    )
            })
        })
        .ok_or("accessory callback table load not found")?;
    let load_at = |ins: &Instruction, destination: Register| {
        ins.code() == Code::Mov_r64_rm64
            && ins.op0_register() == destination
            && ins.memory_index() == Register::None
            && !ins.is_ip_rel_memory_operand()
    };
    let callback = &code[table_load];
    let descriptor = table_load
        .checked_sub(1)
        .and_then(|i| code.get(i))
        .filter(|ins| load_at(ins, callback.memory_base()))
        .filter(|_| load_at(callback, callback_reg))
        .ok_or("accessory callback is not loaded from the render descriptor")?;
    let arguments = code[sticker_index + 1..dispatch_index]
        .iter()
        .filter(|ins| {
            ins.op0_kind() == OpKind::Memory
                && ins.memory_base() == Register::RSP
                && ins.memory_index() == Register::None
                && (0x20..0x80).contains(&ins.memory_displacement64())
        })
        .map(|ins| (ins.memory_displacement64() as usize + ins.memory_size().size()).div_ceil(8))
        .max()
        .ok_or("accessory callback stack arguments not found")?;
    Ok(CallbackLayout {
        table_slot: callback.memory_displacement64() as usize,
        descriptor_offset: descriptor.memory_displacement64() as usize,
        arguments,
    })
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
pub(super) fn locate(image: &Image, row: usize) -> Result<NativeAccessoryBuilder, String> {
    let layout = render_callback_layout(image, row)?;
    let target = choose(
        functions_for_literal(image, b"ChatPendingUpload")
            .into_iter()
            .filter(|&function| {
                image.pointer_refs(function).into_iter().any(|slot| {
                    let Some(table) = slot.checked_sub(layout.table_slot) else {
                        return false;
                    };
                    image.lea_refs(table).into_iter().any(|site| {
                        let Some(code) = instructions(image, site, 32) else {
                            return false;
                        };
                        matches!(code.as_slice(), [address, store, ..] if
                            address.code() == Code::Lea_r64_m
                            && store.code() == Code::Mov_rm64_r64
                            && store.op1_register() == address.op0_register()
                            && store.memory_index() == Register::None
                            && store.memory_displacement64() as usize == layout.descriptor_offset
                            && !store.is_ip_rel_memory_operand())
                    })
                })
            })
            .collect::<Vec<_>>(),
        Survivors::Agree,
        Ok,
    )
    .named("native message accessory builder")?;
    arguments::forwards(image, target, layout.arguments)
        .map_err(|error| error.describe("native message accessory builder"))?;
    Ok(NativeAccessoryBuilder {
        target,
        arguments: layout.arguments,
    })
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
pub(super) fn locate_sticker_label(
    image: &Image,
    builder: NativeAccessoryBuilder,
) -> Result<NativeStickerLabel, String> {
    use crate::utils::flow::{self, Holder, Value};
    use crate::utils::ops::{Op, Target};
    use std::ops::ControlFlow;

    let (start, end) = image
        .function_bounds(builder.target)
        .ok_or("accessory builder bounds missing")?;
    let mut calls = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Call(Target::Direct(target)) = insn.op
            && state.argument(2) == Value::Argument(4)
        {
            calls.push(NativeStickerLabel {
                call_site: insn.at,
                target,
            });
        }
        ControlFlow::Continue(())
    });
    choose(calls, Survivors::One, |candidate| {
        let (start, end) = image
            .function_bounds(candidate.target)
            .ok_or("sticker label consumer bounds missing")?;
        let checks = flow::walk(image, start, end, |insn, state| match insn.op {
            Op::Compare { lhs, rhs }
                if state.operand(lhs)
                    == (Value::Loaded {
                        from: Holder::Argument(2),
                        offset: 0,
                        size: 8,
                    })
                    && state.operand(rhs) == Value::Constant(u64::MAX) =>
            {
                ControlFlow::Break(())
            }
            _ => ControlFlow::Continue(()),
        });
        if checks.is_none() {
            return Err("sticker label consumer does not check its optional string".into());
        }
        arguments::forwards(image, candidate.target, 3)
            .map_err(|refusal| refusal.describe("sticker label consumer"))?;
        Ok(candidate)
    })
    .named("native sticker accessibility label call")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NativeAccessoryCollection {
    dispatch: usize,
    visible: usize,
    alternate: usize,
    body_message: usize,
}

/// Locate the dispatcher that fills the ordered accessory vectors before
/// building the regular timeline row. The two callback loops share the same
/// message body and pass different output vectors to each registered renderer.
fn locate_native_accessory_collection(image: &Image) -> Result<NativeAccessoryCollection, String> {
    use crate::utils::arguments::Abi;
    use crate::utils::flow::{self, Holder, Value};
    use crate::utils::ops::{Op, Target};
    use std::ops::ControlFlow;

    let abi = arguments::abi(image).map_err(|error| error.describe("native accessory collection"))?;
    let mut candidates = Vec::new();
    for (start, end) in image.functions_at_column(b"discord-desktop-chat/src/ui/accessories.rs", 35) {
        if abi == Abi::SysV {
            let Some(code) = instructions(image, start, end - start) else {
                continue;
            };
            candidates.extend(sysv_accessory_collection(image, start, end, &code));
            continue;
        }
        let mut outputs = Vec::new();
        flow::walk::<()>(image, start, end, |insn, state| {
            if matches!(insn.op, Op::Call(target) if !matches!(target, Target::Direct(_)))
                && state.argument(0)
                    == (Value::Loaded {
                        from: Holder::Argument(1),
                        offset: 0,
                        size: 8,
                    })
                && let Value::Loaded {
                    from: Holder::Argument(1),
                    offset,
                    size: 8,
                } = state.argument(1)
            {
                outputs.push(offset);
            }
            ControlFlow::Continue(())
        });
        let (visible, alternate) = (size_of::<usize>(), 2 * size_of::<usize>());
        if !outputs.contains(&(visible as i64)) || !outputs.contains(&(alternate as i64)) {
            continue;
        }
        let Some(body_message) = accessory_body_message_field(image, start, end) else {
            continue;
        };
        candidates.push(NativeAccessoryCollection {
            dispatch: start,
            visible,
            alternate,
            body_message,
        });
    }
    choose(candidates, Survivors::Agree, |candidate| {
        arguments::forwards(image, candidate.dispatch, 2)
            .map_err(|error| error.describe("native accessory collection"))?;
        Ok(candidate)
    })
    .named("native timeline accessory collection")
}

fn sysv_accessory_collection(
    image: &Image,
    start: usize,
    end: usize,
    code: &[Instruction],
) -> Option<NativeAccessoryCollection> {
    let spill = code.iter().take(16).find(|ins| {
        ins.code() == Code::Mov_rm64_r64
            && matches!(ins.memory_base(), Register::RSP | Register::RBP)
            && ins.op1_register() == Register::RSI
    })?;
    let (base, spill) = (spill.memory_base(), spill.memory_displacement64());
    let captured = |offset| {
        code.windows(2).enumerate().filter_map(move |(index, pair)| {
            let [load, field] = pair else { return None };
            (load.code() == Code::Mov_r64_rm64
                && load.memory_base() == base
                && load.memory_displacement64() == spill
                && field.code() == Code::Mov_r64_rm64
                && field.memory_base() == load.op0_register()
                && field.memory_index() == Register::None
                && field.memory_displacement64() == offset)
                .then_some((index + 2, field.op0_register()))
        })
    };
    let receives = |body, offset, after| {
        captured(offset)
            .filter(|&(index, _)| index >= after && index - after <= 24)
            .any(|(index, output)| {
                code[index..code.len().min(index + 8)].windows(4).any(|parts| {
                    let [parent, vector, callback, step] = parts else {
                        return false;
                    };
                    let move_arg = |ins: &Instruction, dst, src| {
                        matches!(ins.code(), Code::Mov_rm64_r64 | Code::Mov_r64_rm64)
                            && ins.op0_register() == dst
                            && ins.op1_register() == src
                    };
                    move_arg(parent, Register::RDI, body)
                        && move_arg(vector, Register::RSI, output)
                        && callback.code() == Code::Call_rm64
                        && callback.memory_index() != Register::None
                        && step.mnemonic() == Mnemonic::Add
                        && step.op0_register() == callback.memory_index()
                        && step.op1_kind() == OpKind::Immediate8to64
                        && step.immediate(1) == 16
                })
            })
    };
    let (visible, alternate) = (size_of::<usize>(), 2 * size_of::<usize>());
    captured(0)
        .any(|(index, body)| receives(body, visible as u64, index) && receives(body, alternate as u64, index))
        .then_some(())?;
    let body_message = accessory_body_message_field(image, start, end)?;
    Some(NativeAccessoryCollection {
        dispatch: start,
        visible,
        alternate,
        body_message,
    })
}

fn accessory_body_message_field(image: &Image, start: usize, end: usize) -> Option<usize> {
    use crate::utils::flow::{self, Holder, Value};
    use crate::utils::image::Slots;
    use crate::utils::ops::{Cond, Op};
    use std::ops::ControlFlow;

    let mut fields = flow::references(image, start, end)
        .into_iter()
        .flat_map(|(_, at)| [Some(at), image.slot(at, Slots::InImage)])
        .flatten()
        .filter_map(|target| {
            let (start, end) = image
                .function_bounds(target)
                .filter(|&(start, end)| start == target && end - start <= 0x90)?;
            let mut field = None;
            flow::walk(image, start, end, |insn, state| {
                match insn.op {
                    Op::Select { yes, no, .. } => {
                        if let Some(test) = state.test(insn)
                            && let Value::Loaded {
                                from: Holder::Argument(0),
                                offset,
                                size: 8,
                            } = test.lhs
                            && offset > 0
                            && test.rhs == Value::Constant(0)
                            && test.cond == Cond::Equal
                            && [Value::Constant(0), test.lhs].contains(&state.operand(yes))
                            && state.operand(no)
                                == (Value::Offset {
                                    from: Holder::Argument(0),
                                    offset,
                                })
                        {
                            field = Some(offset as usize);
                        }
                    }
                    Op::Call(_) => {
                        return ControlFlow::Break(
                            field.filter(|_| state.pointee(state.argument(1)) == Value::Constant(0)),
                        );
                    }
                    _ => {}
                }
                ControlFlow::Continue(())
            })
            .flatten()
        });
    let field = fields.next()?;
    fields.all(|other| other == field).then_some(field)
}

#[test]
fn native_timeline_collects_visible_and_alternate_accessories_separately() {
    for fixture in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(fixture) else {
            continue;
        };
        let collection =
            locate_native_accessory_collection(&image).unwrap_or_else(|error| panic!("{fixture}: {error}"));
        assert_eq!(collection.visible, size_of::<usize>(), "{fixture}");
        assert_eq!(collection.alternate, 2 * size_of::<usize>(), "{fixture}");
        assert!(matches!(collection.body_message, 0x70 | 0x78 | 0x80), "{fixture}");
    }
}

/// Find the Drawable that owns the normal message body. Phoenix caches the
/// lowered body separately from the outer row, so walking the row Div alone
/// cannot describe its native accessory children.
#[cfg(test)]
fn locate_lowered_message_body(image: &Image) -> Result<(usize, usize), String> {
    use crate::utils::image::Callees;

    let body_functions = functions_for_literal(image, b"discord_desktop_message_row::chat::row_body::Lowered");
    let mut candidates = Vec::new();
    for constructor in body_functions
        .iter()
        .flat_map(|&owner| image.callees(owner, Callees::DIRECT))
    {
        let Some((start, end)) = image
            .function_bounds(constructor)
            .filter(|&(start, _)| start == constructor)
        else {
            continue;
        };
        let Some(code) = instructions(image, start, end - start) else {
            continue;
        };
        for sequence in code.windows(3) {
            let [address, table_store, state_store] = sequence else {
                continue;
            };
            // The AnyElement return value stores the erased trait table and
            // initializes its trailing state word before returning to Phoenix.
            if address.code() != Code::Lea_r64_m
                || !address.is_ip_rel_memory_operand()
                || table_store.code() != Code::Mov_rm64_r64
                || table_store.op0_kind() != OpKind::Memory
                || table_store.op1_register() != address.op0_register()
                || table_store.is_ip_rel_memory_operand()
                || table_store.memory_index() != Register::None
                || table_store.memory_displacement64() != 2 * size_of::<usize>() as u64
                || state_store.code() != Code::Mov_rm64_imm32
                || state_store.memory_base() != table_store.memory_base()
                || state_store.memory_index() != Register::None
                || state_store.memory_displacement64() != 3 * size_of::<usize>() as u64
                || state_store.immediate(1) != 0
            {
                continue;
            }
            let table = address.ip_rel_memory_address() as usize;
            let Some(layout_slot) = image.read(table + 4 * size_of::<usize>(), size_of::<usize>()) else {
                continue;
            };
            let entry = usize::from_le_bytes(layout_slot.try_into().unwrap());
            let Some(jump) = instructions(image, entry, 5).and_then(|code| code.into_iter().next()) else {
                continue;
            };
            if jump.code() != Code::Jmp_rel32_64 {
                continue;
            }
            let layout = jump.near_branch_target() as usize;
            if image
                .callees(layout, Callees::DIRECT)
                .iter()
                .any(|callee| body_functions.contains(callee))
            {
                candidates.push((table, layout));
            }
        }
    }
    choose(candidates, Survivors::Agree, Ok).named("native Lowered message body")
}

#[test]
fn normal_timeline_lowers_message_body_through_its_own_drawable() {
    let Some((_memory, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_PE") else {
        return;
    };
    let (vtable, layout) = locate_lowered_message_body(&image).expect("native Lowered message body");
    assert!(image.function_bounds(layout).is_some());
    let size = image
        .read_uint(vtable + size_of::<usize>(), size_of::<usize>())
        .expect("Lowered message body size");
    crate::utils::pins::Pins::open(&image, "message_lowered_body").pin("size", crate::utils::pins::Size(size));
}

#[derive(Debug, PartialEq, Eq)]
struct LeylineChildren {
    make_unique: usize,
    append: usize,
    inline_child: usize,
    heap_len: usize,
    inline_len_or_capacity: usize,
}

fn locate_leyline_children(image: &Image) -> Result<LeylineChildren, String> {
    use crate::utils::flow::{self, Value};
    use crate::utils::image::Callees;
    use crate::utils::ops::{Op, Target};
    use std::ops::ControlFlow;

    let attachment = functions_for_literal(image, b"clip-message-notice");
    let mosaic = functions_for_literal(image, b"mosaic");
    let embed = functions_for_literal(image, b"embed-frame");
    let embed_calls: std::collections::HashSet<_> = embed
        .into_iter()
        .flat_map(|owner| image.callees(owner, Callees::DIRECT))
        .collect();
    let mut wrappers = Vec::new();
    for owner in attachment.into_iter().filter(|owner| mosaic.contains(owner)) {
        wrappers.extend(
            image
                .callees(owner, Callees::DIRECT)
                .into_iter()
                .filter(|target| embed_calls.contains(target)),
        );
    }

    let mut candidates = Vec::new();
    for wrapper in wrappers {
        let Some((start, end)) = image.function_bounds(wrapper).filter(|&(start, _)| start == wrapper) else {
            continue;
        };
        let calls = image.callees(wrapper, Callees::DIRECT);
        let [make_unique, append] = calls.as_slice() else {
            continue;
        };
        if !leyline_makes_box_unique(image, *make_unique) {
            continue;
        }
        let appends = flow::walk(image, start, end, |insn, state| {
            if insn.op == Op::Call(Target::Direct(*append))
                && state.argument(0) == Value::Returned(Some(*make_unique))
                && let Value::Stack(child) = state.argument(1)
                && state.pointee(Value::Stack(child)) == Value::Constant(0)
            {
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        });
        if appends.is_some()
            && let Some(layout) = leyline_append_layout(image, *make_unique, *append)
        {
            candidates.push(layout);
        }
    }
    choose(candidates, Survivors::Agree, Ok).named("Leyline media and embed child list")
}

fn leyline_makes_box_unique(image: &Image, target: usize) -> bool {
    let entry = instructions(image, target, 5)
        .and_then(|code| code.first().copied())
        .filter(|ins| ins.code() == Code::Jmp_rel32_64)
        .map_or(target, |thunk| thunk.near_branch_target() as usize);
    let Some((start, end)) = image.function_bounds(entry).filter(|&(start, _)| start == entry) else {
        return false;
    };
    let Some(code) = instructions(image, start, end - start) else {
        return false;
    };

    // The host requires both reference counts to be one, then returns the Box
    // after the two count words. Shared boxes take a separate copy path.
    code.windows(3).any(|parts| {
        let [weak, shared, strong] = parts else { return false };
        let count_is_one = |ins: &Instruction, offset| {
            ins.code() == Code::Cmp_rm64_imm8
                && ins.memory_base() == weak.memory_base()
                && ins.memory_index() == Register::None
                && ins.memory_displacement64() == offset
                && ins.immediate8() == 1
        };
        count_is_one(weak, 8) && shared.mnemonic() == Mnemonic::Jne && count_is_one(strong, 0)
    }) && code
        .iter()
        .any(|ins| ins.code() == Code::Add_rm64_imm8 && ins.op0_register() == Register::RAX && ins.immediate8() == 16)
}

fn leyline_append_layout(image: &Image, make_unique: usize, append: usize) -> Option<LeylineChildren> {
    use crate::utils::flow::{self, Holder, Value};
    use crate::utils::ops::Op;
    use std::ops::ControlFlow;

    let (start, end) = image.function_bounds(append).filter(|&(start, _)| start == append)?;
    let (mut cutoffs, mut fields, mut addresses, mut copies, mut stride) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), false);
    flow::walk::<()>(image, start, end, |insn, state| {
        match insn.op {
            Op::Compare { lhs, rhs } if state.operand(rhs) == Value::Constant(2) => {
                if let Value::Loaded {
                    from: Holder::Argument(0),
                    offset,
                    size: 8,
                } = state.operand(lhs)
                {
                    cutoffs.push(offset);
                }
            }
            Op::Load { mem, size, .. } => match state.load(mem, 0, size) {
                Value::Loaded {
                    from: Holder::Argument(0),
                    offset,
                    size: 8,
                } => fields.push(offset),
                Value::Loaded {
                    from: Holder::Argument(1),
                    offset,
                    size: 16,
                } => copies.push(offset),
                _ => {}
            },
            Op::Add { src, imm, .. } if state.value(src) == Value::Argument(0) => addresses.push(imm),
            Op::ShiftLeft { by: 5, .. } => stride = true,
            _ => {}
        }
        ControlFlow::Continue(())
    });

    // A spilled child is stored at heap_ptr + len * 32. A fresh inline
    // child occupies the same 32 bytes that hold the heap pointer and length.
    let inline_len_or_capacity = cutoffs.into_iter().find(|offset| addresses.contains(offset))?;
    let inline_child = inline_len_or_capacity.checked_sub(32)?;
    let heap_len = inline_child + 8;
    (fields.contains(&inline_len_or_capacity)
        && fields.contains(&heap_len)
        && addresses.contains(&inline_child)
        && stride
        && copies.contains(&0)
        && copies.contains(&16))
    .then_some(LeylineChildren {
        make_unique,
        append,
        inline_child: inline_child as usize,
        heap_len: heap_len as usize,
        inline_len_or_capacity: inline_len_or_capacity as usize,
    })
}

#[test]
fn media_and_embeds_use_the_same_leyline_child_list() {
    let Some((_memory, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_PE") else {
        return;
    };
    let layout = locate_leyline_children(&image).expect("native child list used by both media and embeds");
    assert_eq!(layout.heap_len, layout.inline_child + 8);
    assert_eq!(layout.inline_len_or_capacity, layout.inline_child + 32);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LeylineNativeView {
    child_tag: u32,
    allocation_size: usize,
    render_slot: usize,
    callback_offset: usize,
}

fn locate_typed_leyline_view(image: &Image, push: usize) -> Result<(LeylineNativeView, usize, usize), String> {
    use crate::utils::image::Callees;

    const EVENT_SLOT: usize = 6;
    const RENDER_SLOT: usize = 7;
    let mut methods = functions_for_literal(image, b"leyline::date_input::DateInputView");
    methods.sort_unstable();
    methods.dedup();
    let pushes: Vec<_> = image.callees(push, Callees::CALLS).into_iter().take(2).collect();
    let tables = methods
        .into_iter()
        .flat_map(|method| image.pointer_refs(method))
        .filter_map(|entry| entry.checked_sub(EVENT_SLOT * size_of::<usize>()));
    choose(tables, Survivors::Agree, |table| {
        let word = |slot| image.read_uint(table + slot * size_of::<usize>(), size_of::<usize>());
        let size = word(1)
            .filter(|&size| size == 5 * size_of::<usize>())
            .ok_or("erased Leyline payload size")?;
        if word(2) != Some(align_of::<usize>())
            || !word(0).is_some_and(|drop| {
                image.function_start(drop).is_some()
                    || (image.arm64 && image.read(drop, 4).is_some_and(|bytes| {
                        use crate::utils::arm64::{decode, Ins};
                        matches!(decode(u32::from_le_bytes(bytes.try_into().unwrap()), drop), Ins::B(entry) if image.function_start(entry) == Some(entry))
                    }))
            })
        {
            return Err("erased Leyline view destructor or alignment".to_owned());
        }
        let callback_offset = word(RENDER_SLOT)
            .and_then(|render| leyline_render_callback_offset(image, render))
            .ok_or("erased Leyline view does not have an optional render callback")?;
        let allocation_size = size + 2 * size_of::<usize>();
        let (child_tag, allocate) = typed_child_constructor(image, table, &pushes, allocation_size)
            .ok_or("erased Leyline child tag or allocator not found")?;
        Ok((
            LeylineNativeView {
                child_tag,
                allocation_size,
                render_slot: RENDER_SLOT,
                callback_offset,
            },
            table,
            allocate,
        ))
    })
    .named("typed Leyline native view")
}

fn typed_child_constructor(image: &Image, table: usize, pushes: &[usize], size: usize) -> Option<(u32, usize)> {
    use crate::utils::flow::{self, Value};
    use crate::utils::image::{Callees, Slots};
    use crate::utils::ops::{Op, Target};
    use std::ops::ControlFlow;

    let pushes_child = |target: usize| {
        pushes.contains(&target)
            || image
                .callees(target, Callees::CALLS)
                .iter()
                .take(2)
                .any(|callee| pushes.contains(callee))
    };

    let (mut tags, mut allocates) = (Vec::new(), Vec::new());
    for site in image.lea_refs(table) {
        let Some((start, end)) = image.function_bounds(site) else {
            continue;
        };
        let mut allocate = None;
        flow::walk::<()>(image, start, end, |insn, state| {
            let Op::Call(target) = insn.op else {
                return ControlFlow::Continue(());
            };
            let callee = match target {
                Target::Direct(at) => Some(at),
                Target::Slot(slot) => image.slot(slot, Slots::InImage),
                _ => None,
            };
            if insn.at < site
                && state.argument(0) == Value::Constant(size as u64)
                && state.argument(1) == Value::Constant(8)
            {
                allocate = callee.or(allocate);
            }
            if callee.is_some_and(pushes_child)
                && let Value::Stack(child) = state.argument(1)
                && state.pointee(Value::Stack(child + 16)) == Value::Address(table)
                && let Value::Constant(tag) = state.pointee(Value::Stack(child))
                && let Ok(tag) = u32::try_from(tag)
            {
                tags.push(tag);
            }
            ControlFlow::Continue(())
        });
        allocates.extend(allocate);
    }
    let (tag, allocate) = (*tags.first()?, *allocates.first()?);
    (tags.iter().all(|&other| other == tag) && allocates.iter().all(|&other| other == allocate))
        .then_some((tag, allocate))
}

fn locate_leyline_native_view(
    image: &Image,
    children: &LeylineChildren,
) -> Result<(LeylineNativeView, usize, usize), String> {
    use crate::utils::flow::{self, Value};
    use crate::utils::image::Slots;
    use crate::utils::ops::{Op, Target};
    use std::collections::HashSet;
    use std::ops::ControlFlow;

    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    for site in image.call_refs(children.append) {
        let Some((start, end)) = image.function_bounds(site) else {
            continue;
        };
        if end - start > 0x280 || !seen.insert(start) {
            continue;
        }
        let (mut sized, mut appended) = (Vec::new(), Vec::new());
        flow::walk::<()>(image, start, end, |insn, state| {
            let Op::Call(target) = insn.op else {
                return ControlFlow::Continue(());
            };
            let callee = match target {
                Target::Direct(at) => Some(at),
                Target::Slot(slot) => image.slot(slot, Slots::InImage),
                _ => None,
            };
            if let (Value::Constant(size), Value::Constant(8)) = (state.argument(0), state.argument(1)) {
                sized.extend(callee.map(|callee| (size as usize, callee)));
            }
            if callee == Some(children.append)
                && let Value::Returned(Some(unique)) = state.argument(0)
                && leyline_makes_box_unique(image, unique)
                && let Value::Stack(child) = state.argument(1)
                && let Value::Constant(tag) = state.pointee(Value::Stack(child))
                && let Ok(tag) = u32::try_from(tag)
                && let Value::Returned(Some(allocate)) = state.pointee(Value::Stack(child + 8))
                && let Value::Address(table) = state.pointee(Value::Stack(child + 16))
            {
                appended.push((tag, allocate, table));
            }
            ControlFlow::Continue(())
        });

        // Native renderer children have a strong reference and an erased
        // trait table. Follow the table used to initialize the child.
        for (child_tag, allocate, table) in appended {
            let Some(raw) = image.read(table, 10 * size_of::<usize>()) else {
                continue;
            };
            let words: Vec<_> = raw
                .as_chunks::<{ size_of::<usize>() }>()
                .0
                .iter()
                .map(|word| usize::from_le_bytes(*word))
                .collect();
            let [drop, payload_size, alignment, methods @ ..] = words.as_slice() else {
                continue;
            };
            if *alignment != 8 || *payload_size != 40 || image.function_bounds(*drop).is_none() {
                continue;
            }
            let allocation_size = payload_size + 2 * size_of::<usize>();
            if !sized.contains(&(allocation_size, allocate)) {
                continue;
            }

            for (method_index, &method) in methods.iter().enumerate() {
                if let Some(callback_offset) = leyline_render_callback_offset(image, method) {
                    candidates.push((
                        LeylineNativeView {
                            child_tag,
                            allocation_size,
                            render_slot: method_index + 3,
                            callback_offset,
                        },
                        table,
                        allocate,
                    ));
                }
            }
        }
    }
    let (layout, allocate) = choose(
        candidates
            .iter()
            .map(|&(layout, _, allocate)| (layout, allocate))
            .collect::<Vec<_>>(),
        Survivors::Agree,
        Ok,
    )
    .named("Leyline erased GPUI view")?;
    Ok((layout, candidates[0].1, allocate))
}

fn leyline_render_callback_offset(image: &Image, method: usize) -> Option<usize> {
    use crate::utils::flow::{self, Holder, Value};
    use crate::utils::ops::{Cond, Op, Reg, Target};

    let (start, end) = image.function_bounds(method).filter(|&(start, _)| start == method)?;
    // A null callback writes None to the result, else it is called directly or through the guard dispatch in rax.
    let callback = |value| match value {
        Value::Loaded {
            from: Holder::Argument(0),
            offset,
            size: 8,
        } => Some(offset),
        _ => None,
    };
    let (mut tested, mut empty, mut called) = (Vec::new(), Vec::new(), Vec::new());
    let mut watching = None;
    flow::walk_with_output(image, start, end, |insn, state| {
        if let Some(&(_, offset)) = tested.iter().find(|&&(target, _)| target == insn.at) {
            watching = Some(offset);
        }
        match insn.op {
            Op::Branch(target) => {
                if let Some(test) = state.test(insn)
                    && test.cond == Cond::Equal
                    && test.rhs == Value::Constant(0)
                    && let Some(offset) = callback(test.lhs)
                {
                    tested.push((target, offset));
                }
            }
            Op::Store { src, mem, size, .. } => {
                if let Some(offset) = watching.take()
                    && size == 8
                    && state.operand(src) == Value::Constant(0)
                    && mem.accessed() == 0
                    && mem.base.is_some_and(|base| state.value(base) == Value::Output)
                {
                    empty.push(offset);
                }
            }
            Op::Call(target) => {
                watching = None;
                let through = match target {
                    Target::Register(reg) => state.value(reg),
                    Target::Slot(_) => state.value(Reg(0)),
                    _ => Value::Unknown,
                };
                called.extend(callback(through));
            }
            _ => {}
        }
        std::ops::ControlFlow::<()>::Continue(())
    });
    empty.retain(|offset| called.contains(offset));
    empty.dedup();
    match empty[..] {
        [offset] => usize::try_from(offset).ok(),
        _ => None,
    }
}

#[test]
fn leyline_can_host_an_erased_gpui_view_in_its_child_list() {
    let Some((_memory, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_PE") else {
        return;
    };
    let children = locate_leyline_children(&image).expect("native attachment and embed child list");
    let (adapter, _, _) =
        locate_leyline_native_view(&image, &children).expect("native view child with an erased renderer");
    assert_eq!(adapter.child_tag, 4);
    assert_eq!(adapter.allocation_size, 56);
    assert_eq!(adapter.render_slot, 7);
    assert_eq!(adapter.callback_offset, 32);
}

#[test]
fn unix_message_accessories_use_the_host_box_and_erased_view() {
    for fixture in ["KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(fixture) else {
            continue;
        };
        let (_, push) = crate::patches::better_activities::locate_element_builders(&image)
            .unwrap_or_else(|error| panic!("{fixture}: {error}"));
        let (view, _, _) = locate_typed_leyline_view(&image, push).unwrap_or_else(|error| panic!("{fixture}: {error}"));
        assert_eq!(view.child_tag, 4, "{fixture}");
        assert_eq!(view.allocation_size, 56, "{fixture}");
        assert_eq!(view.render_slot, 7, "{fixture}");
        assert_eq!(view.callback_offset, 32, "{fixture}");
    }
}

#[path = "message_native_accessory_runtime.rs"]
pub(crate) mod runtime;

pub(super) fn install(image: &Image) -> Result<(), String> {
    runtime::install(image)
}

pub(super) fn during_row<T>(
    row: *const u8,
    render: impl FnOnce() -> T,
) -> (T, Option<std::rc::Rc<std::cell::Cell<usize>>>) {
    runtime::during_row(row, render)
}
