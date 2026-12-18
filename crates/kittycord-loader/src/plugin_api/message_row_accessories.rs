#[cfg(all(test, windows, target_arch = "x86_64"))]
use iced_x86::{InstructionInfoFactory, OpAccess};

use iced_x86::{Code, Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};

use crate::utils::{
    arguments,
    image::{Callees, Image, Survivors, choose},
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
    let (sticker_index, _) = choose(
        code.iter()
            .enumerate()
            .filter(|(_, ins)| {
                ins.code() == Code::Call_rel32_64 && sticker_renderers.contains(&(ins.near_branch_target() as usize))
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
    let (start, end) = image
        .function_bounds(builder.target)
        .ok_or("accessory builder bounds missing")?;
    let code = instructions(image, start, end - start).ok_or("accessory builder unreadable")?;
    let frame = code
        .iter()
        .position(|ins| {
            ins.code() == Code::Lea_r64_m
                && ins.op0_register() == Register::RBP
                && ins.memory_base() == Register::RSP
                && ins.memory_index() == Register::None
        })
        .ok_or("accessory builder has no stack frame")?;
    let mut stack_adjustment = 0i64;
    for ins in &code[..frame] {
        if ins.mnemonic() == Mnemonic::Push {
            stack_adjustment += 8;
        }
        if ins.mnemonic() == Mnemonic::Sub && ins.op0_register() == Register::RSP {
            stack_adjustment += ins.immediate(1) as i64;
        }
    }
    // Win64's first stack argument follows the return address and the four register homes.
    let sticker_offset = stack_adjustment - code[frame].memory_displacement64() as i64 + 0x28;
    if sticker_offset <= 0 {
        return Err("sticker argument lies outside the native stack frame".into());
    }
    choose(
        code.windows(2)
            .filter_map(|pair| {
                let [load, call] = pair else { return None };
                if load.code() != Code::Mov_r64_rm64
                    || load.op0_register() != Register::R8
                    || load.memory_base() != Register::RBP
                    || load.memory_index() != Register::None
                    || load.memory_displacement64() != sticker_offset as u64
                    || call.code() != Code::Call_rel32_64
                {
                    return None;
                }
                Some(NativeStickerLabel {
                    call_site: call.ip() as usize,
                    target: call.near_branch_target() as usize,
                })
            })
            .collect::<Vec<_>>(),
        Survivors::One,
        |candidate| {
            let (start, end) = image
                .function_bounds(candidate.target)
                .ok_or("sticker label consumer bounds missing")?;
            let consumer = instructions(image, start, end - start).ok_or("sticker label consumer unreadable")?;
            if !consumer.iter().take(20).any(|ins| {
                ins.mnemonic() == Mnemonic::Cmp
                    && ins.op0_kind() == OpKind::Memory
                    && ins.memory_base() == Register::R8
                    && ins.memory_index() == Register::None
                    && ins.memory_displacement64() == 0
                    && matches!(ins.op1_kind(), OpKind::Immediate8to64 | OpKind::Immediate32to64)
                    && ins.immediate(1) == u64::MAX
            }) {
                return Err("sticker label consumer does not check its optional string".into());
            }
            arguments::forwards(image, candidate.target, 3)
                .map_err(|refusal| refusal.describe("sticker label consumer"))?;
            Ok(candidate)
        },
    )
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

    let abi = arguments::abi(image).map_err(|error| error.describe("native accessory collection"))?;
    let mut candidates = Vec::new();
    for (start, end) in image.functions_at_column(b"discord-desktop-chat/src/ui/accessories.rs", 35) {
        if abi == Abi::Arm64 {
            candidates.extend(arm64_accessory_collection(image, start, end));
            continue;
        }
        let Some(code) = instructions(image, start, end - start) else {
            continue;
        };
        if abi == Abi::SysV {
            candidates.extend(sysv_accessory_collection(image, start, &code));
            continue;
        }
        let load = |ins: &Instruction, base, offset| {
            ins.code() == Code::Mov_r64_rm64
                && ins.memory_base() == base
                && ins.memory_index() == Register::None
                && ins.memory_displacement64() == offset
        };
        // The compiler spills the callback's capture argument before looking
        // up the renderers. Both output accesses must reload that same spill.
        for (index, first) in code.windows(3).enumerate() {
            let [capture, body, visible] = first else {
                continue;
            };
            if capture.op0_register() != Register::RAX
                || !load(capture, Register::RBP, capture.memory_displacement64())
                || !load(body, Register::RAX, 0)
                || !load(visible, Register::RAX, size_of::<usize>() as u64)
            {
                continue;
            }
            let spill = capture.memory_displacement64();
            if !code.iter().any(|ins| {
                ins.code() == Code::Mov_rm64_r64
                    && ins.op1_register() == Register::RDX
                    && ins.memory_base() == Register::RBP
                    && ins.memory_index() == Register::None
                    && ins.memory_displacement64() == spill
            }) {
                continue;
            }
            let first_end = index + first.len();
            let region = &code[first_end..code.len().min(first_end + 36)];
            let Some(alternate_index) = region.windows(2).position(|pair| {
                pair[0].op0_register() == Register::RAX
                    && load(&pair[0], Register::RBP, spill)
                    && load(&pair[1], Register::RAX, 2 * size_of::<usize>() as u64)
            }) else {
                continue;
            };
            let alternate = &region[alternate_index + 1];
            let output_call = |block: &[Instruction], output| {
                block.windows(3).find_map(|parts| {
                    let [parent, vector, dispatch] = parts else {
                        return None;
                    };
                    let register_argument = |ins: &Instruction, to, from| {
                        matches!(ins.code(), Code::Mov_rm64_r64 | Code::Mov_r64_rm64)
                            && ins.op0_register() == to
                            && ins.op1_kind() == OpKind::Register
                            && ins.op1_register() == from
                    };
                    (register_argument(parent, Register::RCX, body.op0_register())
                        && register_argument(vector, Register::RDX, output))
                    .then(|| win64_dispatch_slot(image, dispatch))
                    .flatten()
                })
            };
            let Some(first_call) = output_call(&region[..alternate_index], visible.op0_register()) else {
                continue;
            };
            if output_call(&region[alternate_index + 2..], alternate.op0_register()) != Some(first_call) {
                continue;
            }
            let body_message = accessory_body_message_field(image, &code, Register::RCX).or_else(|| {
                let fields: Vec<usize> = image
                    .callees(start, Callees::DIRECT)
                    .into_iter()
                    .filter_map(|callee| {
                        let (callee_start, callee_end) = image.function_bounds(callee)?;
                        let code = instructions(image, callee_start, callee_end - callee_start)?;
                        accessory_body_message_field(image, &code, Register::RCX)
                    })
                    .collect();
                let first = *fields.first()?;
                fields.iter().all(|&field| field == first).then_some(first)
            });
            let Some(body_message) = body_message else {
                continue;
            };
            candidates.push(NativeAccessoryCollection {
                dispatch: start,
                visible: visible.memory_displacement64() as usize,
                alternate: alternate.memory_displacement64() as usize,
                body_message,
            });
        }
    }
    choose(candidates, Survivors::Agree, |candidate| {
        arguments::forwards(image, candidate.dispatch, 2)
            .map_err(|error| error.describe("native accessory collection"))?;
        Ok(candidate)
    })
    .named("native timeline accessory collection")
}

fn sysv_accessory_collection(image: &Image, start: usize, code: &[Instruction]) -> Option<NativeAccessoryCollection> {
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
    let body_message = accessory_body_message_field(image, code, Register::RDI)?;
    Some(NativeAccessoryCollection {
        dispatch: start,
        visible,
        alternate,
        body_message,
    })
}

fn arm64_accessory_collection(image: &Image, start: usize, end: usize) -> Option<NativeAccessoryCollection> {
    use crate::utils::arm64::{Addressing, Ins, decode};

    let decode_range = |address, len| {
        Some(
            image
                .read(address, len)?
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
                .map(|(index, &bytes)| decode(u32::from_le_bytes(bytes), address + index * 4))
                .collect::<Vec<_>>(),
        )
    };
    let code = decode_range(start, end - start)?;
    let capture = code.iter().take(16).find_map(|ins| match *ins {
        Ins::MovReg { rd, rm: 1 } if (19..=28).contains(&rd) => Some(rd),
        _ => None,
    })?;
    let mut loaded = std::collections::HashMap::<u8, std::collections::HashSet<i64>>::new();
    for ins in &code {
        let (rt, second, offset) = match *ins {
            Ins::Load {
                rt,
                rn,
                offset,
                size: 8,
                mode: Addressing::Offset,
                simd: false,
            } if rn == capture => (rt, None, offset),
            Ins::LoadPair {
                rt,
                rt2,
                rn,
                offset,
                size: 8,
                mode: Addressing::Offset,
                simd: false,
            } if rn == capture => (rt, Some(rt2), offset),
            _ => continue,
        };
        loaded.entry(rt).or_default().insert(offset);
        if let Some(rt2) = second {
            loaded.entry(rt2).or_default().insert(offset + 8);
        }
    }
    let field = |register| {
        let offsets = loaded.get(&register)?;
        offsets.iter().copied().next().filter(|_| offsets.len() == 1)
    };
    let outputs: std::collections::HashSet<_> = code
        .windows(4)
        .filter_map(|parts| match *parts {
            [
                Ins::Load {
                    rt,
                    offset: 16,
                    size: 8,
                    mode: Addressing::PostIndex,
                    simd: false,
                    ..
                },
                Ins::MovReg { rd: 0, rm: parent },
                Ins::MovReg { rd: 1, rm: vector },
                Ins::Blr(callback),
            ] if rt == callback && field(parent) == Some(0) => field(vector),
            _ => None,
        })
        .collect();
    let (visible, alternate) = (size_of::<usize>(), 2 * size_of::<usize>());
    (outputs.contains(&(visible as i64)) && outputs.contains(&(alternate as i64))).then_some(())?;

    // The preview renderer wraps the optional message in a tagged payload.
    // The other default callback uses a different field and a different payload.
    let mut fields = code.windows(2).filter_map(|parts| {
        let [
            Ins::Adrp { rd, page },
            Ins::Add {
                rd: dst,
                rn,
                imm,
                flags: false,
            },
        ] = *parts
        else {
            return None;
        };
        if rd != dst || rd != rn {
            return None;
        }
        let target = page.checked_add_signed(imm as isize)?;
        let (from, to) = image
            .function_bounds(target)
            .filter(|&(from, to)| from == target && to - from <= 0x90)?;
        let callback = decode_range(from, to - from)?;
        callback.windows(5).find_map(|instructions| match *instructions {
            [
                Ins::Load {
                    rt,
                    rn: 0,
                    offset,
                    size: 8,
                    mode: Addressing::PreIndex,
                    simd: false,
                },
                Ins::Add {
                    rd: 31,
                    rn,
                    imm: 0,
                    flags: true,
                },
                Ins::Csel {
                    rd,
                    rn: 31,
                    rm: 0,
                    cond: 0,
                },
                Ins::Mov { rd: tag, imm: 1 },
                Ins::StorePair {
                    rt: stored_tag,
                    rt2,
                    rn: 31,
                    offset: 0,
                    size: 8,
                    ..
                },
            ] if offset > 0 && rt == rn && rt == rd && rt == rt2 && tag == stored_tag => Some(offset as usize),
            _ => None,
        })
    });
    let body_message = fields.next()?;
    fields
        .all(|field| field == body_message)
        .then_some(NativeAccessoryCollection {
            dispatch: start,
            visible,
            alternate,
            body_message,
        })
}

fn accessory_body_message_field(image: &Image, code: &[Instruction], body: Register) -> Option<usize> {
    use crate::utils::image::Slots;

    let mut fields = code
        .iter()
        .filter(|ins| ins.is_ip_rel_memory_operand())
        .filter_map(|ins| {
            let address = ins.ip_rel_memory_address() as usize;
            let target = match ins.code() {
                Code::Lea_r64_m => address,
                Code::Mov_r64_rm64 if body == Register::RDI => image.slot(address, Slots::InImage)?,
                _ => return None,
            };
            let (start, end) = image.function_bounds(target)?;
            if start != target || end - start > 0x90 {
                return None;
            }
            let callback = instructions(image, start, end - start)?;
            callback.windows(4).find_map(|parts| {
                let [load, advance, test, null] = parts else {
                    return None;
                };
                let field = load.memory_displacement64();
                let pointer = load.op0_register();
                (load.code() == Code::Mov_r64_rm64
                    && (body != Register::RCX || pointer == Register::RDX)
                    && load.memory_base() == body
                    && load.memory_index() == Register::None
                    && field > 0
                    && advance.mnemonic() == Mnemonic::Add
                    && advance.op0_register() == body
                    && matches!(advance.op1_kind(), OpKind::Immediate8to64 | OpKind::Immediate32to64)
                    && advance.immediate(1) == field
                    && test.code() == Code::Test_rm64_r64
                    && test.op0_register() == pointer
                    && test.op1_register() == pointer
                    && null.mnemonic() == Mnemonic::Cmove
                    && null.op0_register() == body
                    && null.op1_register() == pointer)
                    .then_some(field as usize)
            })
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
        assert_eq!(collection.body_message, 0x78, "{fixture}");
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
    use crate::utils::image::Callees;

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
        let Some(code) = instructions(image, start, end - start) else {
            continue;
        };
        let calls = image.callees(wrapper, Callees::DIRECT);
        let [make_unique, append] = calls.as_slice() else {
            continue;
        };
        if !leyline_makes_box_unique(image, *make_unique) {
            continue;
        }
        for sequence in code.windows(5) {
            let [tag, node, _, receiver, call] = sequence else {
                continue;
            };
            if tag.code() != Code::Mov_rm32_imm32
                || tag.memory_base() != Register::RDX
                || tag.memory_index() != Register::None
                || tag.memory_displacement64() != 0
                || tag.immediate32() != 0
                || node.code() != Code::Mov_rm64_r64
                || node.memory_base() != Register::RDX
                || node.memory_index() != Register::None
                || node.memory_displacement64() != 8
                || !matches!(receiver.code(), Code::Mov_r64_rm64 | Code::Mov_rm64_r64)
                || receiver.op0_register() != Register::RCX
                || receiver.op1_register() != Register::RAX
            {
                continue;
            }
            if call.code() == Code::Call_rel32_64
                && call.near_branch_target() as usize == *append
                && let Some(layout) = leyline_append_layout(image, *make_unique, *append)
            {
                candidates.push(layout);
            }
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
    let (start, end) = image.function_bounds(append).filter(|&(start, _)| start == append)?;
    let code = instructions(image, start, end - start)?;
    let fields = code.windows(5).find_map(|parts| {
        let [parent, len_addr, len_or_cap, cutoff, heap_len] = parts else {
            return None;
        };
        let node = parent.op0_register();
        let field = |ins: &Instruction, base| ins.memory_base() == base && ins.memory_index() == Register::None;
        (matches!(parent.code(), Code::Mov_r64_rm64 | Code::Mov_rm64_r64)
            && parent.op1_register() == Register::RCX
            && parent.op0_kind() == OpKind::Register
            && len_addr.code() == Code::Lea_r64_m
            && field(len_addr, Register::RCX)
            && len_or_cap.code() == Code::Mov_r64_rm64
            && field(len_or_cap, Register::RCX)
            && len_or_cap.memory_displacement64() == len_addr.memory_displacement64()
            && cutoff.mnemonic() == Mnemonic::Cmp
            && cutoff.op0_register() == len_or_cap.op0_register()
            && cutoff.op1_kind() == OpKind::Immediate8to64
            && cutoff.immediate8to64() == 2
            && heap_len.code() == Code::Mov_r64_rm64
            && field(heap_len, Register::RCX))
        .then_some((node, len_addr.memory_displacement64(), heap_len.memory_displacement64()))
    })?;
    let (node, inline_len_or_capacity, heap_len) = fields;
    let inline_child = heap_len.checked_sub(8)?;
    if inline_len_or_capacity.checked_sub(inline_child)? != 32 {
        return None;
    }

    // A spilled child is stored at heap_ptr + len * 32. A fresh inline
    // child occupies the same 32 bytes that hold the heap pointer and length.
    let inline_base = code.iter().any(|ins| {
        ins.code() == Code::Lea_r64_m
            && ins.memory_base() == node
            && ins.memory_index() == Register::None
            && ins.memory_displacement64() == inline_child
    });
    let stride = code
        .iter()
        .any(|ins| ins.code() == Code::Shl_rm64_imm8 && ins.op0_kind() == OpKind::Register && ins.immediate8() == 5);
    let copies_child = code.windows(2).any(|parts| {
        parts.iter().zip([0, 16]).all(|(ins, offset)| {
            ins.mnemonic() == Mnemonic::Movups
                && ins.op1_kind() == OpKind::Memory
                && ins.memory_base() == Register::RDX
                && ins.memory_index() == Register::None
                && ins.memory_displacement64() == offset
        })
    });
    (inline_base && stride && copies_child).then_some(LeylineChildren {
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
        if word(2) != Some(align_of::<usize>()) || word(0).and_then(|drop| image.function_start(drop)).is_none() {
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
    use crate::utils::arm64::{Addressing, Ins, decode};
    use crate::utils::image::{Callees, Slots};

    let pushes_child = |target: usize| {
        pushes.contains(&target)
            || image
                .callees(target, Callees::CALLS)
                .iter()
                .take(2)
                .any(|callee| pushes.contains(callee))
    };

    let sites = image.lea_refs(table).into_iter().filter_map(|site| {
        let (start, end) = image.function_bounds(site)?;
        if image.arm64 {
            let from = site.checked_sub(8)?.max(start);
            let code: Vec<_> = image
                .read(from, (end - from).min(96))?
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
                .map(|(index, &bytes)| decode(u32::from_le_bytes(bytes), from + index * 4))
                .collect();
            let tag = match code.as_slice() {
                [
                    Ins::Mov { rd: tag, imm },
                    Ins::Store {
                        rt: tag_src,
                        rn: 31,
                        offset,
                        size: 4,
                        mode: Addressing::Offset,
                        simd: false,
                    },
                    Ins::Adrp { rd: table_reg, page },
                    Ins::Add {
                        rd,
                        rn,
                        imm: table_offset,
                        flags: false,
                    },
                    Ins::StorePair {
                        rt: 0,
                        rt2,
                        rn: 31,
                        offset: child,
                        size: 8,
                        mode: Addressing::Offset,
                        simd: false,
                    },
                    ..,
                ] if tag == tag_src
                    && table_reg == rd
                    && table_reg == rn
                    && table_reg == rt2
                    && offset.checked_add(8) == Some(*child)
                    && page.checked_add_signed(*table_offset as isize) == Some(table)
                    && code[5..]
                        .iter()
                        .any(|ins| matches!(*ins, Ins::Bl(target) if pushes_child(target))) =>
                {
                    u32::try_from(*imm).ok()
                }
                _ => None,
            };
            let before = start.max(site.saturating_sub(0x90));
            let preceding: Vec<_> = image
                .read(before, site - before)?
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
                .map(|(i, &bytes)| decode(u32::from_le_bytes(bytes), before + i * 4))
                .collect();
            let allocate = preceding.windows(4).rev().find_map(|seq| match *seq {
                [
                    Ins::Mov { rd: 0, imm },
                    Ins::Mov { rd: 1, imm: 8 },
                    Ins::Bl(allocate),
                    Ins::Cbz {
                        rt: 0, nonzero: false, ..
                    },
                ] if imm == size as u64 => Some(allocate),
                _ => None,
            });
            return Some((tag, allocate));
        }
        let code = instructions(image, start, end - start)?;
        let index = code.iter().position(|ins| ins.ip() as usize == site)?;
        let tag = code.get(index.saturating_sub(2)..index + 2).and_then(|parts| {
            let [tag, entity, load, store] = parts else {
                return None;
            };
            let field = |ins: &Instruction, offset| {
                ins.memory_base() == tag.memory_base()
                    && ins.memory_index() == Register::None
                    && ins.memory_displacement64() == tag.memory_displacement64().wrapping_add(offset)
            };
            (tag.code() == Code::Mov_rm32_imm32
                && field(tag, 0)
                && entity.code() == Code::Mov_rm64_r64
                && field(entity, 8)
                && load.code() == Code::Lea_r64_m
                && load.is_ip_rel_memory_operand()
                && load.ip_rel_memory_address() as usize == table
                && store.code() == Code::Mov_rm64_r64
                && field(store, 16)
                && store.op1_register() == load.op0_register()
                && code[index + 2..].iter().take(12).any(|ins| {
                    ins.mnemonic() == Mnemonic::Call
                        && image.branch_target(ins, Slots::InImage).is_some_and(pushes_child)
                }))
            .then(|| tag.immediate32())
        });
        let allocate = code[..index].windows(5).rev().take(40).find_map(|seq| {
            let [bytes, align, call, test, branch] = seq else {
                return None;
            };
            (bytes.code() == Code::Mov_r32_imm32
                && bytes.op0_register() == Register::EDI
                && bytes.immediate32() as usize == size
                && align.code() == Code::Mov_r32_imm32
                && align.op0_register() == Register::ESI
                && align.immediate32() == 8
                && call.mnemonic() == Mnemonic::Call
                && test.code() == Code::Test_rm64_r64
                && test.op0_register() == Register::RAX
                && test.op1_register() == Register::RAX
                && branch.mnemonic() == Mnemonic::Je)
                .then(|| image.branch_target(call, Slots::InImage))
                .flatten()
        });
        Some((tag, allocate))
    });
    let (tags, allocates): (Vec<_>, Vec<_>) = sites.unzip();
    let mut tags = tags.into_iter().flatten();
    let mut allocates = allocates.into_iter().flatten();
    let (tag, allocate) = (tags.next()?, allocates.next()?);
    (tags.all(|other| other == tag) && allocates.all(|other| other == allocate)).then_some((tag, allocate))
}

fn locate_leyline_native_view(
    image: &Image,
    children: &LeylineChildren,
) -> Result<(LeylineNativeView, usize, usize), String> {
    use crate::utils::image::Slots;
    use std::collections::HashSet;

    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    for site in image.call_refs(children.append) {
        let Some((start, end)) = image.function_bounds(site) else {
            continue;
        };
        if end - start > 0x280 || !seen.insert(start) {
            continue;
        }
        let Some(code) = instructions(image, start, end - start) else {
            continue;
        };
        for (index, call) in code.iter().enumerate() {
            if call.code() != Code::Call_rel32_64 || call.near_branch_target() as usize != children.append {
                continue;
            }

            let prefix = &code[..index];
            let Some((tag_index, [tag, _, vtable_store])) = prefix
                .windows(3)
                .enumerate()
                .rev()
                .take(12)
                .find(|(_, parts)| {
                    let [tag, pointer, vtable] = parts else { return false };
                    let field = |ins: &Instruction, offset| {
                        ins.memory_base() == Register::RBP
                            && ins.memory_index() == Register::None
                            && ins.memory_displacement64() == tag.memory_displacement64().wrapping_add(offset)
                    };
                    tag.code() == Code::Mov_rm32_imm32
                        && field(tag, 0)
                        && pointer.code() == Code::Mov_rm64_r64
                        && field(pointer, 8)
                        && vtable.code() == Code::Mov_rm64_r64
                        && field(vtable, 16)
                })
                .and_then(|(offset, parts)| Some((offset, <&[Instruction; 3]>::try_from(parts).ok()?)))
            else {
                continue;
            };

            // Native renderer children have a strong reference and an erased
            // trait table. Follow the table used to initialize the child.
            let register = vtable_store.op1_register();
            let Some(table) = prefix[..tag_index]
                .iter()
                .rev()
                .take(28)
                .find(|ins| {
                    ins.code() == Code::Lea_r64_m && ins.op0_register() == register && ins.is_ip_rel_memory_operand()
                })
                .map(|ins| ins.ip_rel_memory_address() as usize)
            else {
                continue;
            };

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
            let Some(allocate) = prefix.windows(3).rev().take(64).find_map(|parts| {
                let [size, align, call] = parts else { return None };
                (size.code() == Code::Mov_r32_imm32
                    && size.op0_register() == Register::ECX
                    && size.immediate32() as usize == allocation_size
                    && align.code() == Code::Mov_r32_imm32
                    && align.op0_register() == Register::EDX
                    && align.immediate32() as usize == align_of::<usize>()
                    && call.mnemonic() == Mnemonic::Call)
                    .then(|| image.branch_target(call, Slots::InImage))
                    .flatten()
            }) else {
                continue;
            };
            if !prefix[..tag_index].iter().rev().take(7).any(|ins| {
                ins.code() == Code::Call_rel32_64 && leyline_makes_box_unique(image, ins.near_branch_target() as usize)
            }) {
                continue;
            }

            for (method_index, &method) in methods.iter().enumerate() {
                if let Some(callback_offset) = leyline_render_callback_offset(image, method) {
                    candidates.push((
                        LeylineNativeView {
                            child_tag: tag.immediate32(),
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
    use crate::utils::arguments::Abi;

    let (start, end) = image.function_bounds(method).filter(|&(start, _)| start == method)?;
    if image.arm64 {
        return arm64_render_callback_offset(image, start, end);
    }
    let (result, view) = match arguments::abi(image).ok()? {
        Abi::Win64 => (Register::RCX, Register::RDX),
        Abi::SysV => (Register::RDI, Register::RSI),
        Abi::Arm64 => return None,
    };
    let code = instructions(image, start, end - start)?;
    for (i, instruction) in code.iter().enumerate().take(28) {
        if instruction.code() != Code::Mov_r64_rm64
            || instruction.memory_base() != view
            || instruction.memory_index() != Register::None
            || !matches!(
                instruction.op0_register(),
                Register::RBP
                    | Register::RBX
                    | Register::RSI
                    | Register::RDI
                    | Register::R12
                    | Register::R13
                    | Register::R14
                    | Register::R15
            )
        {
            continue;
        }
        let callback = instruction.op0_register();
        let no_renderer = code[i + 1..].windows(2).take(32).find_map(|pair| {
            let [test, branch] = pair else { return None };
            (test.code() == Code::Test_rm64_r64
                && test.op0_register() == callback
                && test.op1_register() == callback
                && matches!(branch.code(), Code::Je_rel8_64 | Code::Je_rel32_64))
            .then(|| branch.near_branch_target())
        })?;
        let out = code[..i]
            .iter()
            .rev()
            .find(|ins| {
                matches!(ins.code(), Code::Mov_r64_rm64 | Code::Mov_rm64_r64)
                    && ins.op0_kind() == OpKind::Register
                    && ins.op1_kind() == OpKind::Register
                    && ins.op1_register() == result
            })?
            .op0_register();
        let empty = code.iter().find(|ins| ins.ip() == no_renderer)?;
        if empty.code() != Code::Mov_rm64_imm32
            || empty.memory_base() != out
            || empty.memory_index() != Register::None
            || empty.memory_displacement64() != 0
            || empty.immediate(1) != 0
        {
            continue;
        }
        let direct = code[i + 1..].iter().take(36).any(|ins| {
            ins.code() == Code::Call_rm64 && ins.op0_kind() == OpKind::Register && ins.op0_register() == callback
        });
        let guarded = code[i + 1..].windows(2).take(36).any(|parts| {
            let [method, dispatch] = parts else { return false };
            matches!(method.code(), Code::Mov_rm64_r64 | Code::Mov_r64_rm64)
                && method.op0_register() == Register::RAX
                && method.op1_register() == callback
                && dispatch.code() == Code::Call_rm64
                && dispatch.is_ip_rel_memory_operand()
        });
        if direct || guarded {
            return Some(instruction.memory_displacement64() as usize);
        }
    }
    None
}

fn arm64_render_callback_offset(image: &Image, start: usize, end: usize) -> Option<usize> {
    use crate::utils::arm64::{Addressing, Ins, decode};

    let code: Vec<_> = image
        .read(start, end - start)?
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .map(|(index, &bytes)| decode(u32::from_le_bytes(bytes), start + index * 4))
        .collect();
    // The concrete view arrives in x0 and GPUI's result storage in x8.
    let out = code.iter().take(16).find_map(|ins| match *ins {
        Ins::MovReg { rd, rm: 8 } if (19..=28).contains(&rd) => Some(rd),
        _ => None,
    })?;
    for (index, ins) in code.iter().enumerate().take(20) {
        let Ins::Load {
            rt,
            rn: 0,
            offset,
            size: 8,
            mode: Addressing::Offset,
            simd: false,
        } = *ins
        else {
            continue;
        };
        let Some(empty) = code[index + 1..].iter().take(14).find_map(|ins| match *ins {
            Ins::Cbz {
                rt: tested,
                nonzero: false,
                target,
            } if tested == rt => Some(target),
            _ => None,
        }) else {
            continue;
        };
        let Some(empty_index) = empty
            .checked_sub(start)
            .map(|bytes| bytes / 4)
            .filter(|index| *index < code.len())
        else {
            continue;
        };
        if empty_index > index
            && code[index + 1..empty_index].contains(&Ins::Blr(rt))
            && matches!(code[empty_index], Ins::Store { rt: 31, rn, offset: 0, size: 8, simd: false, .. } if rn == out)
        {
            return usize::try_from(offset).ok();
        }
    }
    None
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
