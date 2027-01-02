use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;

use iced_x86::{FlowControl, Instruction, Mnemonic, OpKind, Register};

use super::super::surface_pointer::{MouseControl, MouseEventLayout};
use super::locate::{body, target};
use crate::utils::flow::{self, Value};
use crate::utils::image::Image;
use crate::utils::ops::{Mem, Op};

pub(super) fn locate(image: &Image) -> Option<MouseEventLayout> {
    // Window::dispatch_event copies MouseDown, MouseUp, MousePressure, MouseMove
    // and MouseExit into typed events with consecutive tags, each in the block
    // that copies its fields.
    let dispatch = crate::patches::middle_click_tweaks::locate_dispatch_event(image).ok()?;
    let code = body(image, dispatch)?;
    let (control, window) = locate_control(image, &code)?;
    let mut cases = BTreeMap::new();
    for (at, tag) in code.iter().enumerate() {
        if tag.mnemonic() != Mnemonic::Mov
            || tag.op0_kind() != OpKind::Memory
            || tag.op1_kind() != OpKind::Immediate32
            || tag.memory_size().size() != 4
            || !matches!(tag.memory_base(), Register::RBP | Register::RSP)
        {
            continue;
        }
        let first = at.saturating_sub(24);
        let start = code[first..at]
            .iter()
            .rposition(|ins| ins.flow_control() != FlowControl::Next)
            .map_or(first, |branch| first + branch + 1);
        if modifiers_offset(&code[start..at]).is_some() {
            cases
                .entry((tag.memory_base(), tag.memory_displacement64(), tag.immediate32()))
                .or_insert_with(Vec::new)
                .push(&code[start..at]);
        }
    }
    let mut layouts = cases.keys().filter_map(|&(base, field, tag)| {
        let case = |offset| match cases.get(&(base, field, tag.checked_add(offset)?))?[..] {
            [case] => Some(case),
            _ => None,
        };
        let (down, down_slot) = mouse_fields(case(0)?, window)?;
        let (up, up_slot) = mouse_fields(case(1)?, window)?;
        let (movement, movement_slot) = mouse_fields(case(3)?, window)?;
        let exit = modifiers_offset(case(4)?)?;
        // Down/Up copy a count following the Point. Move/Exit share a layout
        // with a one-byte Option<MouseButton> between the Point and Modifiers.
        let point = size_of::<[f32; 2]>();
        (down == up && down == point + size_of::<usize>() + 1 && movement == point + 1 && exit == movement + 4).then(
            || {
                (
                    down - 1,
                    movement - 1,
                    movement_slot.filter(|slot| down_slot == Some(*slot) && up_slot == Some(*slot)),
                )
            },
        )
    });
    let (down_button, move_button, window_position) = layouts.next()?;
    if layouts.next().is_some() {
        return None;
    }
    Some(MouseEventLayout {
        down_button,
        move_button,
        window_position,
        control,
    })
}

fn byte_flag(ins: &Instruction, operation: Mnemonic, value: u8) -> Option<usize> {
    (ins.mnemonic() == operation
        && ins.op0_kind() == OpKind::Memory
        && ins.op1_kind() == OpKind::Immediate8
        && ins.immediate8() == value
        && ins.memory_size().size() == 1
        && ins.memory_index() == Register::None
        && !matches!(
            ins.memory_base(),
            Register::None | Register::RSP | Register::RBP | Register::RIP
        ))
    .then(|| ins.memory_displacement64() as usize)
}

fn locate_control(image: &Image, code: &[Instruction]) -> Option<(MouseControl, Register)> {
    let (first, last) = (code.first()?, code.last()?);
    let mut app_loads = BTreeSet::new();
    let mut app_stores = BTreeSet::new();
    flow::walk::<()>(image, first.ip() as usize, last.next_ip() as usize, |insn, state| {
        if let Op::Load { mem, size: 8, .. } = insn.op
            && state.load(mem, 0, 8) == Value::Argument(2)
        {
            app_loads.insert(insn.at as u64);
        }
        if let Op::Store {
            mem: Mem { base: Some(base), .. },
            size: 1,
            ..
        } = insn.op
            && state.value(base) == Value::Argument(2)
        {
            app_stores.insert(insn.at as u64);
        }
        ControlFlow::Continue(())
    });
    // Window::dispatch_event resets App::propagate_event and then
    // Window::default_prevented before entering the typed input cases.
    let mut sites = code.windows(2).enumerate().filter_map(|(i, pair)| {
        let propagate = byte_flag(&pair[0], Mnemonic::Mov, 1)?;
        let prevent = byte_flag(&pair[1], Mnemonic::Mov, 0)?;
        let app = pair[0].memory_base();
        let window = pair[1].memory_base();
        let reload = code[..i]
            .iter()
            .rev()
            .find(|ins| ins.mnemonic() != Mnemonic::Lea || ins.op0_register() == app);
        let restored = reload.is_some_and(|ins| ins.op0_register() == app && app_loads.contains(&ins.ip()));
        if app == window || !(app_stores.contains(&pair[0].ip()) || restored) {
            return None;
        }
        let mut matches = code[i + 2..].windows(5).filter_map(|call| {
            let [win, event, context, next, after] = call else {
                return None;
            };
            if win.mnemonic() != Mnemonic::Mov
                || win.op0_register() != Register::RCX
                || win.op1_register() != window
                || event.mnemonic() != Mnemonic::Mov
                || event.op0_register() != Register::RDX
                || context.mnemonic() != Mnemonic::Mov
                || context.op0_register() != Register::R9
                || context.op1_register() != app
            {
                return None;
            }
            let invoke = if next.mnemonic() == Mnemonic::Mov
                && next.op0_register().full_register() == app
                && next.op1_register().is_gpr()
            {
                after
            } else {
                next
            };
            let entry = target(invoke)?;
            let mouse = body(image, entry)?;
            let context = mouse
                .iter()
                .take(25)
                .find(|ins| {
                    ins.mnemonic() == Mnemonic::Mov
                        && ins.op1_register() == Register::R9
                        && ins.op0_register().is_gpr64()
                })?
                .op0_register();
            // Both dispatch phases check the flag immediately after calling a native listener.
            let checks = mouse
                .windows(3)
                .filter(|sequence| {
                    sequence[0].mnemonic() == Mnemonic::Call
                        && sequence[0].op0_kind() == OpKind::Memory
                        && sequence[1].mnemonic() == Mnemonic::Nop
                        && byte_flag(&sequence[2], Mnemonic::Cmp, 0) == Some(propagate)
                        && sequence[2].memory_base() == context
                })
                .count();
            (checks == 2).then_some(entry)
        });
        let entry = matches.next()?;
        let reads_default = code[i + 2..]
            .iter()
            .any(|ins| byte_flag(ins, Mnemonic::Cmp, 0) == Some(prevent));
        (matches.next().is_none() && reads_default).then_some((
            MouseControl {
                entry,
                prevent,
                propagate,
            },
            window,
        ))
    });
    let site = sites.next()?;
    sites.next().is_none().then_some(site)
}

fn mouse_fields(case: &[Instruction], window: Register) -> Option<(usize, Option<usize>)> {
    let mods = modifiers_offset(case)?;
    // The position is the eight-byte field copied into Window::mouse_position.
    let (position, slot) = case.windows(2).find_map(|instructions| {
        let [read, store] = instructions else { return None };
        (read.mnemonic() == Mnemonic::Movq
            && read.op1_kind() == OpKind::Memory
            && store.mnemonic() == Mnemonic::Movq
            && store.op0_kind() == OpKind::Memory
            && store.op1_register() == read.op0_register())
        .then(|| {
            let slot = (store.memory_base() == window && store.memory_index() == Register::None)
                .then_some(store.memory_displacement64() as usize);
            (read.memory_displacement64() as usize, slot)
        })
    })?;
    Some((mods.checked_sub(position)?, slot))
}

fn modifiers_offset(case: &[Instruction]) -> Option<usize> {
    case.windows(4).find_map(|instructions| {
        let [one, one_store, other, other_store] = instructions else {
            return None;
        };
        // Window assigns the five bools together, as a byte and the other
        // four bytes in either order. Match both copies and their common bases.
        let (last, last_store, first, first_store) = if one.mnemonic() == Mnemonic::Movzx {
            (one, one_store, other, other_store)
        } else {
            (other, other_store, one, one_store)
        };
        let source = first.memory_displacement64() as usize;
        (last.mnemonic() == Mnemonic::Movzx
            && last.op1_kind() == OpKind::Memory
            && first.mnemonic() == Mnemonic::Mov
            && first.op1_kind() == OpKind::Memory
            && last.memory_base() == first.memory_base()
            && last.memory_displacement64() as usize == source + 4
            && last_store.mnemonic() == Mnemonic::Mov
            && first_store.mnemonic() == Mnemonic::Mov
            && last_store.op0_kind() == OpKind::Memory
            && first_store.op0_kind() == OpKind::Memory
            && last_store.memory_base() == first_store.memory_base()
            && last_store.memory_displacement64() == first_store.memory_displacement64() + 4
            && last_store.memory_size().size() == 1
            && first_store.memory_size().size() == 4
            && last.op0_register().full_register() == last_store.op1_register().full_register()
            && first.op0_register() == first_store.op1_register())
        .then_some(source)
    })
}

#[test]
fn locates_the_mouse_button_fields() {
    use crate::utils::pins::{Address, Offset, Pins};
    let Some((_memory, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_PE") else {
        return;
    };
    let layout = locate(&image).expect("layout");
    let mut pins = Pins::open(&image, "surface.mouse");
    pins.pin("dispatch", Address(layout.control.entry - image.base));
    pins.pin("prevent_default_offset", Offset(layout.control.prevent));
    pins.pin("propagate_offset", Offset(layout.control.propagate));
    pins.pin("down_button_offset", Offset(layout.down_button));
    pins.pin("move_button_offset", Offset(layout.move_button));
    pins.pin("window_position_offset", layout.window_position.map(Offset));
}
