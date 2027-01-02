use std::collections::BTreeSet;

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::mouse_layout::{MouseControl, MouseEventLayout};
use super::{locate, surface_resolver::x64_function};
use crate::utils::arm64::{Addressing, Ins};
use crate::utils::image::Image;

const SLOT: usize = size_of::<usize>();
const VECTOR: usize = 3 * SLOT;

#[derive(Debug)]
pub(super) struct Listeners {
    pub down: usize,
    pub up: usize,
    pub movement: usize,
    pub exit: usize,
    pub grow: usize,
}

impl Listeners {
    pub(super) fn resolve(image: &Image) -> Result<Self, &'static str> {
        let mut sites = image
            .functions_at_column("elements/div.rs".as_bytes(), 35)
            .into_iter()
            .filter_map(|(entry, _)| {
                if image.arm64 {
                    arm_listeners(image, &arm_body(image, entry)?)
                } else {
                    x64_listeners(image, &x64_function(image, entry)?)
                }
            });
        sites
            .next()
            .filter(|_| sites.next().is_none())
            .ok_or("GPUI Div mouse listener layout unavailable")
    }
}

fn list_fields(
    drains: impl Iterator<Item = (usize, usize, usize)>,
    grow: impl Fn(usize, usize) -> Option<usize>,
) -> Option<Listeners> {
    // The native Div drains the mouse-down, up, pressure, move and exit
    // vectors in sequence. The next drain bounds the exit registration.
    let drains: Vec<_> = drains.take(6).collect();
    let &[
        (down_at, down, location),
        (up_at, up, _),
        _,
        (move_at, movement, _),
        (exit_at, exit, _),
        (next_at, _, _),
    ] = drains.as_slice()
    else {
        return None;
    };
    if !drains
        .iter()
        .enumerate()
        .all(|(index, &(_, field, caller))| field == down + index * VECTOR && caller == location)
    {
        return None;
    }
    let target = grow(down_at, up_at)?;
    (grow(move_at, exit_at) == Some(target) && grow(exit_at, next_at) == Some(target)).then_some(Listeners {
        down,
        up,
        movement,
        exit,
        grow: target,
    })
}

fn x64_listeners(image: &Image, code: &[Instruction]) -> Option<Listeners> {
    let drains = code.windows(6).enumerate().filter_map(|(at, ops)| {
        let [a, b, loc, count, drain, save] = ops else {
            return None;
        };
        let (vector, len) = if a.mnemonic() == Mnemonic::Lea { (a, b) } else { (b, a) };
        let base = vector.memory_base();
        let field = vector.memory_displacement64() as usize;
        (vector.mnemonic() == Mnemonic::Lea
            && len.mnemonic() == Mnemonic::Mov
            && x64_read(len, base) == field.checked_add(2 * SLOT)
            && loc.mnemonic() == Mnemonic::Lea
            && loc.op0_register() == Register::RSI
            && loc.is_ip_rel_memory_operand()
            && count.mnemonic() == Mnemonic::Mov
            && count.op0_register() == Register::RDI
            && count.op1_register() == len.op0_register()
            && drain.mnemonic() == Mnemonic::Call
            && save.mnemonic() == Mnemonic::Mov
            && save.op0_kind() == OpKind::Memory
            && save.memory_base() == base
            && save.memory_displacement64() as usize == field + 2 * SLOT
            && save.op1_register() == Register::RAX)
            .then_some((at, field, loc.ip_rel_memory_address() as usize))
    });
    list_fields(drains, |start, end| {
        sole(code[start + 6..end].iter().filter_map(|ins| {
            let entry = match ins.mnemonic() {
                Mnemonic::Call => locate::call_target(image, ins)?,
                Mnemonic::Mov if ins.op1_kind() == OpKind::Memory && ins.is_ip_rel_memory_operand() => {
                    usize::from_le_bytes(
                        image
                            .read(ins.ip_rel_memory_address() as usize, SLOT)?
                            .try_into()
                            .ok()?,
                    )
                }
                _ => return None,
            };
            x64_grow(image, entry)
        }))
    })
}

fn x64_read(ins: &Instruction, base: Register) -> Option<usize> {
    (ins.op1_kind() == OpKind::Memory
        && ins.memory_base() == base
        && ins.memory_index() == Register::None
        && ins.memory_size().size() == SLOT)
        .then_some(ins.memory_displacement64() as usize)
}

fn x64_grow(image: &Image, entry: usize) -> Option<usize> {
    let code = x64_function(image, entry)?;
    sole(code.windows(10).filter_map(|ops| {
        let [len, cap, skip, argument, grow, data, index, scale, first, second] = ops else {
            return None;
        };
        let window = len.memory_base();
        let length = x64_read(len, window)?;
        let cap_offset = length.checked_sub(2 * SLOT)?;
        let index_reg = index.op0_register();
        let data_reg = data.op0_register();
        (len.mnemonic() == Mnemonic::Mov
            && cap.mnemonic() == Mnemonic::Cmp
            && cap.op0_register() == len.op0_register()
            && x64_read(cap, window) == Some(cap_offset)
            && skip.mnemonic() == Mnemonic::Jne
            && skip.near_branch_target() == data.ip()
            && argument.mnemonic() == Mnemonic::Lea
            && argument.op0_register() == Register::RDI
            && argument.memory_base() == window
            && argument.memory_displacement64() as usize == cap_offset
            && data.mnemonic() == Mnemonic::Mov
            && x64_read(data, window) == Some(cap_offset + SLOT)
            && index.mnemonic() == Mnemonic::Mov
            && index.op1_register() == len.op0_register()
            && scale.mnemonic() == Mnemonic::Shl
            && scale.op0_register() == index_reg
            && scale.immediate8() == 4
            && [first, second].into_iter().zip([0, SLOT]).all(|(write, offset)| {
                write.mnemonic() == Mnemonic::Mov
                    && write.op0_kind() == OpKind::Memory
                    && write.memory_base() == data_reg
                    && write.memory_index() == index_reg
                    && write.memory_displacement64() as usize == offset
                    && write.memory_size().size() == SLOT
            }))
        .then(|| locate::call_target(image, grow))?
    }))
}

fn arm_body(image: &Image, entry: usize) -> Option<Vec<(usize, Ins)>> {
    let (start, end) = image.function_bounds(entry)?;
    (start == entry).then_some(())?;
    locate::decode_arm64(image, start, end.checked_sub(start)?).ok()
}

fn arm_read(ins: Ins, width: u8) -> Option<(u8, u8, i64)> {
    match ins {
        Ins::Load {
            rt,
            rn,
            offset,
            size,
            mode: Addressing::Offset,
            simd: false,
        } if size == width => Some((rt, rn, offset)),
        _ => None,
    }
}

fn arm_listeners(image: &Image, code: &[(usize, Ins)]) -> Option<Listeners> {
    let drains = code.windows(9).enumerate().filter_map(|(at, ops)| {
        let [
            (_, a),
            (_, b),
            (_, Ins::Adrp { rd: 1, page }),
            (
                _,
                Ins::Add {
                    rd: 1,
                    rn: 1,
                    imm: loc,
                    flags: false,
                },
            ),
            (_, Ins::MovReg { rd: 0, rm: count }),
            (_, Ins::Bl(_)),
            ref rest @ ..,
        ] = *ops
        else {
            return None;
        };
        let rest = match rest {
            [(_, Ins::MovReg { rm: 1, .. }), rest @ ..] => rest,
            _ => rest,
        };
        let [
            (
                _,
                Ins::Store {
                    rt: 0,
                    rn: save_base,
                    offset: saved,
                    size: 8,
                    mode: Addressing::Offset,
                    simd: false,
                },
            ),
            (_, read),
            ..,
        ] = *rest
        else {
            return None;
        };
        let (vector, len) = if matches!(a, Ins::Add { .. }) { (a, b) } else { (b, a) };
        let Ins::Add {
            rn: base,
            imm: field,
            flags: false,
            ..
        } = vector
        else {
            return None;
        };
        (arm_read(len, 8) == Some((count, base, field + 16))
            && save_base == base
            && saved == field + 16
            && arm_read(read, 8).is_some_and(|(_, rn, pointer)| rn == base && pointer == field + 8))
        .then(|| Some((at, usize::try_from(field).ok()?, page.checked_add_signed(loc as isize)?)))?
    });
    list_fields(drains, |start, end| {
        sole(code[start + 7..end].iter().filter_map(|&(_, ins)| match ins {
            Ins::Bl(entry) => arm_grow(image, entry),
            _ => None,
        }))
    })
}

fn arm_grow(image: &Image, entry: usize) -> Option<usize> {
    let code = arm_body(image, entry)?;
    sole(code.windows(10).filter_map(|ops| {
        let [(_, len), (_, cap), (_, Ins::AddReg { rd: 31, rn: tested, rm: max, sub: true, flags: true, .. }),
            (_, Ins::BCond { cond: 1, target }), (_, Ins::Mov { rd: offset, imm }),
            (_, Ins::AddReg { rd: 0, rn: receiver, rm: offset_arg, sub: false, flags: false, extended: false }),
            (_, Ins::Bl(grow)), (data_at, data),
            (_, Ins::AddReg { rd: address, rn: pointer, rm: index, sub: false, flags: false, extended: false }), (_, next)] = *ops
        else { return None };
        let (length, window, len) = arm_read(len, 8)?;
        let capacity = i64::try_from(imm).ok()?;
        let (source, base, field) = arm_read(data, 8)?;
        (length == tested && length == index && window == receiver && window == base && pointer == source
            && offset == offset_arg && data_at == target && field == capacity + 8 && len == capacity + 16
            && arm_read(cap, 8) == Some((max, window, capacity))
            && matches!(next, Ins::StorePair { rn, offset: 0, size: 8, mode: Addressing::Offset, simd: false, .. } if rn == address))
            .then_some(grow)
    }))
}

fn sole(values: impl Iterator<Item = usize>) -> Option<usize> {
    let mut values: BTreeSet<_> = values.collect();
    let first = values.pop_first()?;
    values.is_empty().then_some(first)
}

#[derive(Debug)]
struct Control {
    pub dispatch: usize,
    pub prevent_default: usize,
    pub propagate: usize,
}

impl Control {
    fn resolve(image: &Image) -> Result<Self, String> {
        let outer = crate::patches::middle_click_tweaks::locate_dispatch_event(image)?;
        let control = if image.arm64 {
            arm_body(image, outer).and_then(|code| arm_control(image, &code))
        } else {
            x64_function(image, outer).and_then(|code| x64_control(image, &code))
        }
        .ok_or("GPUI mouse dispatch and cancellation flags unavailable")?;
        crate::utils::arguments::forwards(image, control.dispatch, 4)
            .map_err(|error| error.describe("GPUI mouse dispatch"))?;
        Ok(control)
    }
}

fn x64_flag(ins: &Instruction, op: Mnemonic) -> Option<(Register, usize, u8)> {
    (ins.mnemonic() == op
        && ins.op0_kind() == OpKind::Memory
        && ins.op1_kind() == OpKind::Immediate8
        && ins.memory_size().size() == 1
        && ins.memory_index() == Register::None
        && ins.memory_base().is_gpr64()
        && ins.memory_base() != Register::RSP)
        .then_some((
            ins.memory_base(),
            ins.memory_displacement64() as usize,
            ins.immediate8(),
        ))
}

fn x64_control(image: &Image, code: &[Instruction]) -> Option<Control> {
    // The platform input entry resets both App and Window cancellation
    // before unpacking the event into the common mouse dispatcher.
    let mut sites = code.windows(2).enumerate().filter_map(|(at, pair)| {
        let (app, propagate, 1) = x64_flag(&pair[0], Mnemonic::Mov)? else {
            return None;
        };
        let (window, prevent_default, 0) = x64_flag(&pair[1], Mnemonic::Mov)? else {
            return None;
        };
        if app == window
            || !code[at + 2..].iter().any(|ins| {
                x64_flag(ins, Mnemonic::Cmp).is_some_and(|(_, field, value)| field == prevent_default && value == 0)
            })
        {
            return None;
        }
        let dispatch = sole(code[at + 2..].windows(6).filter_map(|ops| {
            let [setup @ .., call] = ops else { return None };
            if !setup.iter().enumerate().any(|(index, payload)| {
                payload.mnemonic() == Mnemonic::Lea
                    && matches!(payload.memory_base(), Register::RSP | Register::RBP)
                    && (payload.op0_register() == Register::RSI
                        || setup[index + 1..].iter().any(|ins| {
                            ins.mnemonic() == Mnemonic::Mov
                                && ins.op0_register() == Register::RSI
                                && ins.op1_register() == payload.op0_register()
                        }))
            }) || !setup
                .iter()
                .any(|receiver| receiver.mnemonic() == Mnemonic::Mov && receiver.op0_register() == Register::RDI)
            {
                return None;
            }
            let entry = locate::call_target(image, call)?;
            let body = x64_function(image, entry)?;
            // Capture and bubble pass their phase to the same FnMut slot.
            // Each checks the live App propagation flag after its listener.
            let has_phase = |phase| {
                body.windows(12).any(|ops| {
                    let call = &ops[7];
                    if call.mnemonic() != Mnemonic::Call
                        || call.op0_kind() != OpKind::Memory
                        || call.memory_displacement64() != 4 * SLOT as u64
                    {
                        return false;
                    }
                    let phase_set = ops[..7].iter().any(|ins| {
                        ins.op0_register() == Register::ECX
                            && (if phase == 1 {
                                ins.mnemonic() == Mnemonic::Mov
                                    && ins.op1_kind() == OpKind::Immediate32
                                    && ins.immediate32() == 1
                            } else {
                                ins.mnemonic() == Mnemonic::Xor && ins.op1_register() == Register::ECX
                            })
                    });
                    let app = ops[..7]
                        .iter()
                        .find(|ins| ins.mnemonic() == Mnemonic::Mov && ins.op0_register() == Register::R9)
                        .map(Instruction::op1_register);
                    phase_set
                        && ops[8..].iter().any(|ins| {
                            (ins.mnemonic() == Mnemonic::Movzx
                                && Some(ins.memory_base()) == app
                                && ins.memory_size().size() == 1
                                && ins.memory_displacement64() == propagate as u64)
                                || x64_flag(ins, Mnemonic::Cmp)
                                    .is_some_and(|(base, field, _)| Some(base) == app && field == propagate)
                        })
                })
            };
            (has_phase(1) && has_phase(0)).then_some(entry)
        }))?;
        Some(Control {
            dispatch,
            prevent_default,
            propagate,
        })
    });
    sites.next().filter(|_| sites.next().is_none())
}

fn arm_byte_store(ins: Ins) -> Option<(u8, u8, i64)> {
    match ins {
        Ins::Store {
            rt,
            rn,
            offset,
            size: 1,
            mode: Addressing::Offset,
            simd: false,
        } => Some((rt, rn, offset)),
        _ => None,
    }
}

fn arm_control(image: &Image, code: &[(usize, Ins)]) -> Option<Control> {
    let window = code.iter().take(24).find_map(|&(_, ins)| match ins {
        Ins::MovReg {
            rd: rd @ 19..=28,
            rm: 0,
        } => Some(rd),
        _ => None,
    })?;
    let mut sites = code.windows(3).enumerate().filter_map(|(at, ops)| {
        let [(_, Ins::Mov { rd: one, imm: 1 }), (_, app_flag), (_, window_flag)] = *ops else {
            return None;
        };
        let (app_flag, window_flag, spill) = if let Some((app, 31, slot)) = arm_read(app_flag, 8) {
            let (base, 31, page) = arm_read(code.get(at + 3)?.1, 8)? else {
                return None;
            };
            if page != slot + 8
                || !code[..at].iter().any(|&(_, ins)| {
                    matches!(ins,
                    Ins::StorePair { rt: 2, rt2: 1, rn: 31, offset, size: 8, mode: Addressing::Offset, simd: false }
                        if offset == slot)
                })
            {
                return None;
            }
            (window_flag, code.get(at + 4)?.1, Some((app, base, slot)))
        } else {
            (app_flag, window_flag, None)
        };
        let (state, app, propagate) = arm_byte_store(app_flag)?;
        let (31, base, prevent) = arm_byte_store(window_flag)? else {
            return None;
        };
        if state != one || app == base || spill.is_some_and(|(a, b, _)| (a, b) != (app, base)) {
            return None;
        }
        let page = if spill.is_some() { 1 } else { base };
        let offset = code[..at].windows(2).find_map(|ops| match *ops {
            [
                (_, Ins::Mov { rd: offset, imm }),
                (
                    _,
                    Ins::AddReg {
                        rd,
                        rn,
                        rm,
                        sub: false,
                        flags: false,
                        extended: false,
                    },
                ),
            ] if rd == page && (rn == 0 || rn == window) && rm == offset => Some(imm),
            _ => None,
        })?;
        let prevent_default = usize::try_from(i64::try_from(offset).ok()?.checked_add(prevent)?).ok()?;
        let propagate = usize::try_from(propagate).ok()?;
        let dispatch = sole(code[at + 3..].windows(4).filter_map(|ops| {
            let [first, second, (_, context), (_, Ins::Bl(entry))] = *ops else {
                return None;
            };
            let receiver = Ins::MovReg { rd: 0, rm: window };
            if second.1 != receiver && !(first.1 == receiver && matches!(second.1, Ins::MovReg { rd: 1, .. })) {
                return None;
            }
            match context {
                Ins::MovReg { rd: 3, rm } if spill.is_none() && rm == app => {}
                Ins::Load {
                    rt: 3,
                    rn: 31,
                    offset,
                    size: 8,
                    simd: false,
                    mode: Addressing::Offset,
                } if spill.is_some_and(|(_, _, slot)| slot == offset)
                    || spill.is_none()
                        && code[..at].iter().any(|&(_, ins)| {
                            matches!(ins,
                            Ins::Store { rt, rn: 31, offset: slot, size: 8, simd: false, mode: Addressing::Offset }
                                if rt == app && slot == offset)
                        }) => {}
                _ => return None,
            }
            let body = arm_body(image, entry)?;
            let saved_app = body.iter().take(24).find_map(|&(_, ins)| match ins {
                Ins::MovReg {
                    rd: rd @ 19..=28,
                    rm: 3,
                } => Some(rd),
                _ => None,
            })?;
            let has_phase = |phase| {
                body.windows(10).any(|ops| {
                    let [
                        (
                            _,
                            Ins::Load {
                                rt: call,
                                rn,
                                offset: 32,
                                size: 8,
                                mode: Addressing::Offset,
                                simd: false,
                            },
                        ),
                        _,
                        _,
                        (_, Ins::Mov { rd: 3, imm }),
                        _,
                        (_, Ins::MovReg { rd: 5, rm: app }),
                        (_, Ins::Blr(target)),
                        ..,
                    ] = *ops
                    else {
                        return false;
                    };
                    rn == call
                        && call == target
                        && imm == phase
                        && app == saved_app
                        && ops[7..].iter().any(|&(_, ins)| {
                            arm_read(ins, 1).is_some_and(|(_, base, at)| base == app && at == propagate as i64)
                        })
                })
            };
            (has_phase(1) && has_phase(0)).then_some(entry)
        }))?;
        Some(Control {
            dispatch,
            prevent_default,
            propagate,
        })
    });
    sites.next().filter(|_| sites.next().is_none())
}

pub(super) struct Sites {
    pub listeners: Listeners,
    pub event: MouseEventLayout,
}

impl Sites {
    pub(super) fn resolve(image: &Image) -> Result<Self, String> {
        let listeners = Listeners::resolve(image)?;
        let control = Control::resolve(image)?;
        let offsets = if image.arm64 {
            arm_body(image, control.dispatch).and_then(|code| arm_buttons(&code))
        } else {
            x64_function(image, control.dispatch).and_then(|code| x64_buttons(&code))
        };
        let (down_button, move_button) = offsets.ok_or("GPUI typed mouse payload layout unavailable")?;
        Ok(Self {
            listeners,
            event: MouseEventLayout {
                down_button,
                move_button,
                #[cfg(all(windows, target_arch = "x86_64"))]
                window_position: None,
                control: MouseControl {
                    entry: control.dispatch,
                    prevent: control.prevent_default,
                    propagate: control.propagate,
                },
            },
        })
    }
}

// GPUI tests the Left button on both the typed MouseDown and MouseMove
// payloads. MouseDown also stores click count between Point and Button.
fn x64_buttons(code: &[Instruction]) -> Option<(usize, usize)> {
    let payload = code
        .iter()
        .take(24)
        .find(|ins| ins.mnemonic() == Mnemonic::Mov && ins.op1_register() == Register::RSI)?
        .op0_register();
    let fields = code
        .iter()
        .filter_map(|ins| {
            let (base, field, 2) = x64_flag(ins, Mnemonic::Cmp)? else {
                return None;
            };
            (base == payload).then_some(field)
        })
        .collect();
    mouse_buttons(fields)
}

fn arm_buttons(code: &[(usize, Ins)]) -> Option<(usize, usize)> {
    let payload = code.iter().take(24).find_map(|&(_, ins)| match ins {
        Ins::MovReg {
            rd: rd @ 19..=28,
            rm: 1,
        } => Some(rd),
        _ => None,
    })?;
    let fields = code
        .windows(2)
        .filter_map(|pair| {
            let (value, base, offset) = arm_read(pair[0].1, 1)?;
            (base == payload
                && matches!(pair[1].1, Ins::Add {
            rd: 31, rn, imm: -2, flags: true,
        } if rn == value))
            .then(|| usize::try_from(offset).ok())?
        })
        .collect();
    mouse_buttons(fields)
}

fn mouse_buttons(fields: BTreeSet<usize>) -> Option<(usize, usize)> {
    let movement = size_of::<[f32; 2]>();
    let down = movement + SLOT;
    (fields.contains(&movement) && fields.contains(&down)).then_some((down, movement))
}

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
pub(super) static INPUT: std::sync::OnceLock<Sites> = std::sync::OnceLock::new();

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
pub(super) use super::surface_native_mouse::{attach, install};

#[cfg(not(windows))]
pub(super) fn sites() -> Option<&'static Sites> {
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    return INPUT.get();
    #[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
    super::surface_native_mouse::INPUT.get().map(|(sites, _)| *sites)
}

#[test]
fn resolves_message_click_listeners() {
    use crate::utils::pins::{Address, Offset, Pins};
    for variable in ["KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
            continue;
        };
        let Sites { listeners, event } = Sites::resolve(&image).unwrap();
        let mut pins = Pins::open(&image, "surface.mouse");
        pins.pin("dispatch", Address(event.control.entry - image.base));
        pins.pin("prevent_default_offset", Offset(event.control.prevent));
        pins.pin("propagate_offset", Offset(event.control.propagate));
        pins.pin("down_button_offset", Offset(event.down_button));
        pins.pin("move_button_offset", Offset(event.move_button));
        pins.pin("down_listeners_offset", Offset(listeners.down));
        pins.pin("up_listeners_offset", Offset(listeners.up));
        pins.pin("move_listeners_offset", Offset(listeners.movement));
        pins.pin("exit_listeners_offset", Offset(listeners.exit));
        pins.pin("grow_listeners", Address(listeners.grow - image.base));
    }
}
