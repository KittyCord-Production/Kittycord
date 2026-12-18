use std::collections::BTreeSet;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::surface_hover::PointerHits;
use super::surface_pointer::{self, MouseControl, MouseEventLayout, MouseInput};
use super::{CallbackVtable, locate, surface_resolver::x64_function};
use crate::plugin_api::surface_classes::SurfaceEvent;
use crate::utils::arm64::{Addressing, Ins};
use crate::utils::hook::Hook;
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
        let dispatch = sole(code[at + 2..].windows(4).filter_map(|ops| {
            let [setup @ .., call] = ops else { return None };
            if !setup.iter().any(|payload| {
                payload.mnemonic() == Mnemonic::Lea
                    && payload.memory_base() == Register::RSP
                    && payload.op0_register() == Register::RSI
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
                body.windows(11).any(|ops| {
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
                            x64_flag(ins, Mnemonic::Cmp)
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
        let (state, app, propagate) = arm_byte_store(app_flag)?;
        let (31, base, prevent) = arm_byte_store(window_flag)? else {
            return None;
        };
        if state != one || app == base {
            return None;
        }
        // Window's high offsets use a preserved page within Window.
        let offset = code[..at].windows(2).find_map(|ops| match *ops {
            [
                (_, Ins::Mov { rd: offset, imm }),
                (
                    _,
                    Ins::AddReg {
                        rd,
                        rn: 0,
                        rm,
                        sub: false,
                        flags: false,
                        extended: false,
                    },
                ),
            ] if rd == base && rm == offset => Some(imm),
            _ => None,
        })?;
        let prevent_default = usize::try_from(i64::try_from(offset).ok()?.checked_add(prevent)?).ok()?;
        let propagate = usize::try_from(propagate).ok()?;
        let dispatch = sole(code[at + 3..].windows(3).filter_map(|ops| {
            let [
                (_, Ins::MovReg { rd: 0, rm: receiver }),
                (_, Ins::MovReg { rd: 3, rm: context }),
                (_, Ins::Bl(entry)),
            ] = *ops
            else {
                return None;
            };
            if receiver != window || context != app {
                return None;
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

pub(super) static INPUT: OnceLock<(&Sites, &PointerHits)> = OnceLock::new();
static MOUSE_DISPATCH: AtomicUsize = AtomicUsize::new(0);

static DOWN: CallbackVtable = CallbackVtable::new(mouse_down as *const c_void);
static MOVE: CallbackVtable = CallbackVtable::new(mouse_move as *const c_void);
static EXIT: CallbackVtable = CallbackVtable::new(mouse_exit as *const c_void);

pub(super) fn install(sites: &'static Sites, hits: &'static PointerHits) -> Result<(), String> {
    INPUT
        .set((sites, hits))
        .map_err(|_| "mouse sites already initialized")?;
    // SAFETY: both dispatch phases validated the Window, erased payload and App arguments.
    let hook = unsafe {
        Hook::install(
            sites.event.control.entry,
            mouse_dispatch as *const () as usize,
            &MOUSE_DISPATCH,
        )?
    };
    std::mem::forget(hook);
    Ok(())
}

unsafe extern "C-unwind" fn mouse_dispatch(window: usize, input: usize, vtable: usize, app: usize) {
    // SAFETY: the hook publishes the original before dispatch can enter the replacement.
    let original: unsafe extern "C-unwind" fn(usize, usize, usize, usize) =
        unsafe { std::mem::transmute(MOUSE_DISPATCH.load(Ordering::Acquire)) };
    let hits = INPUT.get().map(|&(_, hits)| hits);
    unsafe { surface_pointer::with_dispatch(window, hits, || original(window, input, vtable, app)) };
}

pub(super) unsafe fn attach(interactivity: *mut u8, mount: Option<(u64, &'static str)>) {
    let (capture, mask) = surface_pointer::listener_capture(mount);
    if mask & SurfaceEvent::MOUSE_MASK == 0 || MOUSE_DISPATCH.load(Ordering::Acquire) == 0 {
        return;
    }
    let (Some((sites, _)), Some(controls)) = (INPUT.get(), super::CONTROLS.get()) else {
        return;
    };
    let listeners = &sites.listeners;
    let allocate = controls.builders.allocate;
    // SAFETY: prepaint owns the Div and the locator checked all three listener vectors.
    unsafe {
        if mask & SurfaceEvent::Down.mask() != 0 {
            surface_pointer::append(listeners.grow, interactivity, listeners.down, capture, &DOWN, allocate);
        }
        if mask & SurfaceEvent::MOTION_MASK != 0 {
            surface_pointer::append(
                listeners.grow,
                interactivity,
                listeners.movement,
                capture,
                &MOVE,
                allocate,
            );
            surface_pointer::append(listeners.grow, interactivity, listeners.exit, capture, &EXIT, allocate);
        }
    }
}

unsafe extern "C-unwind" fn mouse_down(
    capture: *const [usize; 3],
    event: *const u8,
    phase: u8,
    hitbox: usize,
    window: usize,
    app: usize,
) {
    if let Some((sites, hits)) = INPUT.get() {
        unsafe {
            surface_pointer::dispatch(
                &sites.event,
                hits,
                capture,
                event,
                phase,
                hitbox,
                window,
                app,
                MouseInput::Down,
            )
        };
    }
}

unsafe extern "C-unwind" fn mouse_move(
    capture: *const [usize; 3],
    event: *const u8,
    phase: u8,
    hitbox: usize,
    window: usize,
    app: usize,
) {
    if let Some((sites, hits)) = INPUT.get() {
        unsafe {
            surface_pointer::dispatch(
                &sites.event,
                hits,
                capture,
                event,
                phase,
                hitbox,
                window,
                app,
                MouseInput::Move,
            )
        };
    }
}

unsafe extern "C-unwind" fn mouse_exit(
    capture: *const [usize; 3],
    event: *const u8,
    phase: u8,
    _hitbox: usize,
    window: usize,
    app: usize,
) {
    if let Some((sites, _)) = INPUT.get() {
        unsafe { surface_pointer::mouse_exit(&sites.event, capture, event, phase, window, app) };
    }
}
