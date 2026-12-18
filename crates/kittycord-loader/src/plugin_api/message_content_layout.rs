use std::ops::ControlFlow;

use iced_x86::{Code, Decoder, DecoderOptions, InstructionInfoFactory, Mnemonic, OpAccess, OpKind, Register};

use crate::utils::flow::{self, Value};
use crate::utils::ops::{Op, Target};
use crate::utils::{
    arguments,
    image::{Callees, Image, Slots, Survivors, choose},
};

const ARC_DATA: usize = 0x10;

pub(super) fn unix_content(image: &Image, row: usize, id: usize) -> Result<usize, String> {
    use std::collections::HashSet;

    let field = id
        .checked_sub(ARC_DATA + size_of::<[usize; 2]>())
        .ok_or("message content offset out of range")?;
    let prepare = image.functions_at_column(b"discord-desktop-chat-model/src/prepare.rs", 24);
    let children = image.callees(row, Callees::CALLS);
    let descendants: HashSet<_> = children
        .iter()
        .flat_map(|&child| image.callees(child, Callees::CALLS))
        .collect();
    let prepares: Vec<_> = prepare
        .into_iter()
        .map(|(start, _)| start)
        .filter(|start| children.contains(start) || descendants.contains(start))
        .collect();
    if prepares.is_empty() {
        return Err("timeline markup anchors missing".to_owned());
    }

    // The row's markup path passes these two words to a UTF-8 character
    // iterator. The adjacent snowflake alone cannot prove the type.
    let first =
        flow::argument_registers(arguments::abi(image).map_err(|refusal| refusal.describe("message markup"))?)[0];
    let mut tried = HashSet::new();
    for target in prepares
        .into_iter()
        .flat_map(|prepare| image.callees(prepare, Callees::CALLS))
    {
        if !tried.insert(target) {
            continue;
        }
        let Some((start, end)) = image.function_bounds(target).filter(|&(start, _)| start == target) else {
            continue;
        };
        let mut pointer = None;
        let mut consumers = Vec::new();
        flow::walk::<()>(image, start, end, |insn, state| {
            if let Op::Call(callee) = insn.op
                && let Some((register, from)) = pointer
                && register == first
                && state.argument(1)
                    == (Value::Loaded {
                        from,
                        offset: (field + size_of::<usize>()) as i64,
                        size: 8,
                    })
            {
                consumers.extend(match callee {
                    Target::Direct(callee) => Some(callee),
                    Target::Slot(slot) => image.slot(slot, Slots::InImage),
                    _ => None,
                });
            }
            if let Op::Add { dst, src, imm } = insn.op
                && imm == ARC_DATA as i64
                && let Value::Loaded { from, offset, size: 8 } = state.value(src)
                && offset == field as i64
            {
                pointer = Some((dst, from));
            } else if matches!(insn.op, Op::Call(_))
                || pointer.is_some_and(|(register, _)| insn.writes & register.bit() != 0)
            {
                pointer = None;
            }
            ControlFlow::Continue(())
        });
        if consumers.into_iter().any(|consumer| reads_utf8(image, consumer)) {
            return Ok(field + ARC_DATA);
        }
    }
    Err("message markup does not borrow the expected Arc<str> field".to_owned())
}

fn reads_utf8(image: &Image, target: usize) -> bool {
    let Some((from, to)) = image.function_bounds(target).filter(|&(from, _)| from == target) else {
        return false;
    };
    let Some(bytes) = image.read(from, (to - from).min(0x220)) else {
        return false;
    };
    if image.arm64 {
        use crate::utils::arm64::{Ins, decode};
        let code: Vec<_> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .map(|(index, &word)| decode(u32::from_le_bytes(word), from + index * 4))
            .collect();
        let end = code.iter().take(8).find_map(|ins| match *ins {
            Ins::AddReg {
                rd,
                rn: 0,
                rm: 1,
                sub: false,
                flags: false,
                extended: false,
            } => Some(rd),
            _ => None,
        });
        return end.is_some_and(|end| {
            code.iter()
                .any(|ins| matches!(*ins, Ins::AddReg { rd: 31, rn: 0, rm, sub: true, flags: true, .. } if rm == end))
        }) && code.iter().any(|ins| {
            matches!(
                ins,
                Ins::Tbz {
                    bit: 31,
                    nonzero: true,
                    ..
                }
            )
        }) && code.iter().any(|ins| matches!(ins, Ins::And { imm: 0x3f, .. }));
    }
    let code: Vec<_> = Decoder::with_ip(64, bytes, from as u64, DecoderOptions::NONE)
        .into_iter()
        .collect();
    code.first().is_some_and(|ins| {
        ins.mnemonic() == Mnemonic::Add && ins.op0_register() == Register::RSI && ins.op1_register() == Register::RDI
    }) && code.iter().any(|ins| {
        ins.mnemonic() == Mnemonic::Cmp && ins.op0_register() == Register::RDI && ins.op1_register() == Register::RSI
    }) && code.iter().any(|ins| {
        ins.code() == Code::Movzx_r32_rm8 && ins.memory_base() == Register::RDI && ins.memory_displacement64() == 1
    }) && code.iter().any(|ins| {
        ins.mnemonic() == Mnemonic::And && ins.op1_kind() == OpKind::Immediate8to32 && ins.immediate(1) == 0x3f
    })
}

fn unique<T: PartialEq>(candidates: Vec<T>, name: &str) -> Result<T, String> {
    choose(candidates, Survivors::Agree, Ok).named(name)
}

fn string_refs(image: &Image, text: &[u8]) -> Vec<usize> {
    image
        .find(text)
        .into_iter()
        .flat_map(|address| image.lea_refs(address))
        .collect()
}

pub(crate) fn fields(image: &Image) -> Result<(usize, usize), String> {
    let (prepare, end) = unique(
        image.functions_at_column(b"discord-desktop-chat/src/ui/content.rs", 24),
        "message content prepare",
    )?;
    let (builder, builder_end) = unique(
        image.functions_at_column(b"discord-desktop-chat/src/ui/content.rs", 28),
        "message content builder",
    )?;
    let badge_sites = string_refs(image, b"\x10username-badges-\xc0");
    let code = |from, to| {
        image
            .read(from, to - from)
            .map(|bytes| Decoder::with_ip(64, bytes, from as u64, DecoderOptions::NONE))
    };
    let memory_field = |instruction: &iced_x86::Instruction| {
        instruction.memory_index() == Register::None
            && !matches!(instruction.memory_base(), Register::RIP | Register::RSP | Register::RBP)
    };
    // The badge identifier formats the address of the message snowflake. The
    // same label is used in multiple views, so check the field against prepare.
    let mut id_fields = Vec::new();
    for anchor in badge_sites {
        let Some((start, end)) = image.function_bounds(anchor) else {
            continue;
        };
        let Some(instructions) = code(start, end) else { continue };
        let prefix = instructions
            .into_iter()
            .take_while(|ins| (ins.ip() as usize) < anchor)
            .collect::<Vec<_>>();
        id_fields.extend(
            prefix[prefix.len().saturating_sub(16)..]
                .windows(6)
                .filter_map(|sequence| {
                    let [message, field, args, value, formatter, format] = sequence else {
                        return None;
                    };
                    let address = message.op0_register();
                    let slot = args.op0_register();
                    (message.code() == Code::Mov_r64_rm64
                        && message.memory_base() == Register::RBP
                        && field.mnemonic() == Mnemonic::Add
                        && field.op0_register() == address
                        && field.op1_kind() == OpKind::Immediate32to64
                        && args.mnemonic() == Mnemonic::Lea
                        && args.memory_base() == Register::RBP
                        && value.code() == Code::Mov_rm64_r64
                        && value.memory_base() == slot
                        && value.memory_displacement64() == 0
                        && value.op1_register() == address
                        && formatter.mnemonic() == Mnemonic::Lea
                        && formatter.is_ip_rel_memory_operand()
                        && format.code() == Code::Mov_rm64_r64
                        && format.memory_base() == slot
                        && format.memory_displacement64() == 8
                        && format.op1_register() == formatter.op0_register())
                    .then(|| (field.immediate32to64() as usize).checked_sub(ARC_DATA))
                    .flatten()
                }),
        );
    }
    let probe = arguments::stack_probe(image, arguments::Abi::Win64);
    let mut registers = vec![Register::RDX];
    let mut info = InstructionInfoFactory::new();
    let mut channel = None;
    for instruction in code(prepare, end)
        .ok_or("message prepare code unavailable")?
        .into_iter()
    {
        if instruction.code() == Code::Mov_r64_rm64
            && memory_field(&instruction)
            && registers.contains(&instruction.memory_base())
        {
            channel = Some(instruction.memory_displacement64() as usize);
            break;
        }
        if instruction.code() == Code::Call_rel32_64 && probe(instruction.near_branch_target() as usize) {
            continue;
        }
        let copy = matches!(instruction.code(), Code::Mov_r64_rm64 | Code::Mov_rm64_r64)
            && instruction.op0_kind() == OpKind::Register
            && instruction.op1_kind() == OpKind::Register
            && registers.contains(&instruction.op1_register());
        if instruction.mnemonic() == Mnemonic::Call {
            registers.retain(|reg| {
                !matches!(
                    reg,
                    Register::RAX
                        | Register::RCX
                        | Register::RDX
                        | Register::R8
                        | Register::R9
                        | Register::R10
                        | Register::R11
                )
            });
        }
        for used in info.info(&instruction).used_registers() {
            if matches!(
                used.access(),
                OpAccess::Write | OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite
            ) {
                registers.retain(|register| *register != used.register().full_register());
            }
        }
        if copy {
            registers.push(instruction.op0_register());
        }
    }
    let id = channel
        .and_then(|offset| offset.checked_sub(8))
        .filter(|id| id_fields.contains(id))
        .ok_or_else(|| format!("message badge ID fields {id_fields:x?} disagree with channel field {channel:x?}"))?;
    let content = id.checked_sub(16).ok_or("message content offset out of range")?;
    let builder_code: Vec<_> = code(builder, builder_end)
        .ok_or("message builder code unavailable")?
        .into_iter()
        .collect();
    if !builder_code.iter().enumerate().any(|(i, instruction)| {
        if instruction.code() != Code::Lea_r64_m
            || instruction.op0_register() != Register::RCX
            || !memory_field(instruction)
            || instruction.memory_displacement64() as usize != content
        {
            return false;
        }
        // The formatter receives the address of the field, then forms an &str
        // from the Arc's data pointer and its length.
        for next in builder_code.iter().skip(i + 1).take(16) {
            if next.mnemonic() == Mnemonic::Call {
                return next.code() == Code::Call_rel32_64 && reads_arc_str(image, next.near_branch_target() as usize);
            }
            if info.info(next).used_registers().iter().any(|used| {
                used.register().full_register() == Register::RCX
                    && matches!(
                        used.access(),
                        OpAccess::Write | OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite
                    )
            }) {
                break;
            }
        }
        false
    }) {
        return Err("message builder does not pass its content field to an Arc<str> reader".to_owned());
    }
    Ok((id, content))
}

fn reads_arc_str(image: &Image, target: usize) -> bool {
    let Some(bytes) = image.read(target, 32) else {
        return false;
    };
    let code: Vec<_> = Decoder::with_ip(64, bytes, target as u64, DecoderOptions::NONE)
        .into_iter()
        .take_while(|ins| !matches!(ins.mnemonic(), Mnemonic::Ret | Mnemonic::Jmp))
        .collect();
    code.windows(3).any(|parts| {
        let [pointer, length, header] = parts else { return false };
        let load = |ins: &iced_x86::Instruction, offset: u64| {
            ins.code() == Code::Mov_r64_rm64
                && ins.memory_base() == Register::RCX
                && ins.memory_index() == Register::None
                && ins.memory_displacement64() == offset
        };
        if !load(pointer, 0) || !load(length, 8) || length.op0_register() != Register::RDX {
            return false;
        }
        let register = pointer.op0_register();
        (header.mnemonic() == Mnemonic::Add
            && header.op0_register() == register
            && matches!(header.op1_kind(), OpKind::Immediate8to64 | OpKind::Immediate32to64)
            && header.immediate(1) == ARC_DATA as u64)
            || (header.code() == Code::Lea_r64_m
                && header.op0_register() == Register::RCX
                && header.memory_base() == register
                && header.memory_index() == Register::None
                && header.memory_displacement64() == ARC_DATA as u64)
    })
}
#[cfg(all(test, windows, target_arch = "x86_64"))]
#[test]
fn timeline_markup_receives_a_borrowed_message_text_slice() {
    use std::collections::HashSet;

    use crate::utils::image::{Callees, testing};

    let Some((_memory, image)) = testing::load("KITTYCORD_TEST_PE") else {
        return;
    };
    let row = super::message_decorations::locate_message_row_render(&image).expect("timeline message row");
    let (_, content) = fields(&image).expect("message content field");
    let prepare = image.functions_at_column(b"discord-desktop-chat-model/src/prepare.rs", 24);
    let row_children = image.callees(row, Callees::DIRECT);
    let row_grandchildren: HashSet<_> = row_children
        .iter()
        .flat_map(|&target| image.callees(target, Callees::DIRECT))
        .collect();
    let prepare = unique(
        prepare
            .into_iter()
            .map(|(start, _)| start)
            .filter(|start| row_children.contains(start) || row_grandchildren.contains(start))
            .collect(),
        "timeline markup prepare",
    )
    .expect("timeline prepare reachable from the message row");

    let build: HashSet<_> = image
        .functions_in_file(b"discord-desktop-chat-model/src/markup/build.rs")
        .into_iter()
        .map(|(start, _)| start)
        .collect();
    let mut candidates = Vec::new();
    for target in image.callees(prepare, Callees::DIRECT) {
        let Some((start, end)) = image.function_bounds(target).filter(|&(start, _)| start == target) else {
            continue;
        };
        let Some(bytes) = image.read(start, end - start) else {
            continue;
        };
        let code: Vec<_> = Decoder::with_ip(64, bytes, start as u64, DecoderOptions::NONE)
            .into_iter()
            .collect();
        let mut info = InstructionInfoFactory::new();
        let borrow = code.windows(3).enumerate().any(|(index, parts)| {
            let [pointer, length, header] = parts else { return false };
            let record = pointer.memory_base();
            let load = |ins: &iced_x86::Instruction, destination, offset| {
                ins.code() == Code::Mov_r64_rm64
                    && ins.op0_register() == destination
                    && ins.memory_base() == record
                    && ins.memory_index() == Register::None
                    && ins.memory_displacement64() == offset
            };
            if matches!(record, Register::None | Register::RSP | Register::RBP | Register::RIP)
                || !load(pointer, Register::RDX, content as u64)
                || !load(length, Register::R8, (content + 8) as u64)
                || header.mnemonic() != Mnemonic::Add
                || header.op0_register() != Register::RDX
                || !matches!(header.op1_kind(), OpKind::Immediate8to64 | OpKind::Immediate32to64)
                || header.immediate(1) != ARC_DATA as u64
            {
                return false;
            }

            // Advance to the callee while the two Win64 arguments still hold the &str.
            for instruction in code.iter().skip(index + parts.len()).take(8) {
                if instruction.mnemonic() == Mnemonic::Call {
                    return instruction.code() == Code::Call_rel32_64;
                }
                if instruction.flow_control() != iced_x86::FlowControl::Next
                    || info.info(instruction).used_registers().iter().any(|used| {
                        matches!(used.register().full_register(), Register::RDX | Register::R8)
                            && matches!(
                                used.access(),
                                OpAccess::Write | OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite
                            )
                    })
                {
                    break;
                }
            }
            false
        });
        if borrow
            && image
                .callees(target, Callees::DIRECT)
                .into_iter()
                .flat_map(|callee| image.callees(callee, Callees::DIRECT))
                .flat_map(|callee| image.callees(callee, Callees::DIRECT))
                .any(|callee| build.contains(&callee))
        {
            candidates.push(target);
        }
    }
    unique(candidates, "timeline markup builder's text borrow").expect("native markup and message text cross-check");
}
