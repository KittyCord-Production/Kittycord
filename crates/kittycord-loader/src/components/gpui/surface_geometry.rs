use super::locate;
use super::surface_resolver::AncestrySites;
use crate::utils::arm64::{Addressing, Ins};
use crate::utils::image::Image;
use iced_x86::{Instruction, Mnemonic, OpKind, Register};

pub(super) struct Sites {
    pub(super) draw: usize,
    pub(super) prepaint: usize,
    pub(super) div_field: usize,
}

pub(super) fn locate(image: &Image, drawable: &AncestrySites, div_field: usize) -> Result<Sites, String> {
    Ok(Sites {
        draw: draw(image)?,
        prepaint: prepaint(image, drawable, div_field)?,
        div_field,
    })
}

fn draw(image: &Image) -> Result<usize, String> {
    let entries = image
        .find("window root".as_bytes())
        .into_iter()
        .flat_map(|label| image.lea_refs(label))
        .filter_map(|reference| image.function_start(reference))
        .collect::<std::collections::BTreeSet<_>>();
    let [entry] = entries
        .into_iter()
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| "GPUI window root draw is unavailable or ambiguous")?;
    crate::utils::arguments::forwards(image, entry, 2).map_err(|error| error.describe("GPUI Window::draw"))?;
    Ok(entry)
}

fn prepaint(image: &Image, drawable: &AncestrySites, div_field: usize) -> Result<usize, String> {
    let div = drawable
        .interactivity
        .checked_sub(div_field)
        .ok_or("GPUI embedded Div unavailable")?;
    let entry = if image.arm64 {
        arm64_prepaint(image, drawable.prepaint, div)
    } else {
        sysv_prepaint(image, drawable.prepaint)
    }
    .ok_or("GPUI Div prepaint bounds argument unavailable")?;
    crate::utils::arguments::forwards(image, entry, 8).map_err(|error| error.describe("GPUI Div prepaint"))?;
    Ok(entry)
}

fn sysv_prepaint(image: &Image, drawable: usize) -> Option<usize> {
    let body = super::surface_resolver::x64_function(image, drawable)?;
    let mut entries = body.windows(10).filter_map(|ops| {
        let [copy, spill, ret, bounds, state, div, app, window, call, restore] = ops else {
            return None;
        };
        let stack_address = |ins: &Instruction, register| {
            ins.mnemonic() == Mnemonic::Lea && ins.memory_base() == Register::RSP && ins.op0_register() == register
        };
        // GPUI copies the four coordinates into the stack slot passed as
        // argument five. Window and App occupy the two outgoing stack slots.
        if copy.mnemonic() != Mnemonic::Movups
            || copy.memory_base() != Register::RSP
            || spill.mnemonic() != Mnemonic::Movaps
            || spill.memory_base() != Register::RSP
            || spill.op0_kind() != OpKind::Memory
            || spill.op1_register() != copy.op0_register()
            || !stack_address(ret, Register::RDI)
            || !stack_address(bounds, Register::R8)
            || spill.memory_displacement64() != bounds.memory_displacement64()
            || !stack_address(state, Register::R9)
            || div.mnemonic() != Mnemonic::Mov
            || div.op0_register() != Register::RSI
            || app.mnemonic() != Mnemonic::Push
            || app.memory_base() != Register::RSP
            || window.mnemonic() != Mnemonic::Push
            || window.op0_kind() != OpKind::Register
            || restore.mnemonic() != Mnemonic::Add
            || restore.op0_register() != Register::RSP
            || restore.op1_kind() != OpKind::Immediate8to64
            || restore.immediate8to64() != 2 * 8
        {
            return None;
        }
        let entry = locate::call_target(image, call)?;
        let code = super::surface_resolver::x64_function(image, entry)?;
        code.iter()
            .take(30)
            .any(|ins| ins.mnemonic() == Mnemonic::Mov && ins.op1_register() == Register::R8)
            .then_some(entry)
    });
    entries.next().filter(|_| entries.next().is_none())
}

fn arm64_prepaint(image: &Image, drawable: usize, div: usize) -> Option<usize> {
    let (_, end) = image.function_bounds(drawable)?;
    let code = locate::decode_arm64(image, drawable, end.checked_sub(drawable)?).ok()?;
    let mut entries = code.windows(9).filter_map(|ops| {
        let [
            (
                _,
                Ins::Load {
                    rt: vector,
                    size: 16,
                    simd: true,
                    ..
                },
            ),
            (
                _,
                Ins::Store {
                    rt,
                    rn: 31,
                    offset: spill,
                    size: 16,
                    mode: Addressing::Offset,
                    simd: true,
                },
            ),
            (
                _,
                Ins::Add {
                    rd: 8,
                    rn: 29 | 31,
                    flags: false,
                    ..
                },
            ),
            (
                _,
                Ins::Add {
                    rd: 3,
                    rn: 31,
                    imm: bounds,
                    flags: false,
                },
            ),
            (
                _,
                Ins::Add {
                    rd: 4,
                    rn: 29 | 31,
                    flags: false,
                    ..
                },
            ),
            (_, Ins::MovReg { rd: 0, rm: receiver }),
            (_, Ins::MovReg { rd: 5, rm: window }),
            (_, Ins::MovReg { rd: 6, rm: app }),
            (_, Ins::Bl(entry)),
        ] = *ops
        else {
            return None;
        };
        if rt != vector
            || spill != bounds
            || !code.iter().take(48).any(|&(_, ins)| {
                matches!(ins, Ins::LoadPair { rn, offset, mode: Addressing::PreIndex, size: 8, simd: false, .. }
                | Ins::Load { rn, offset, mode: Addressing::PreIndex, size: 8, simd: false, .. }
                if rn == receiver && usize::try_from(offset).ok() == Some(div))
            })
            || !code
                .iter()
                .take(32)
                .any(|&(_, ins)| ins == (Ins::MovReg { rd: window, rm: 1 }))
            || !code
                .iter()
                .take(32)
                .any(|&(_, ins)| ins == (Ins::MovReg { rd: app, rm: 2 }))
        {
            return None;
        }
        let (start, end) = image.function_bounds(entry)?;
        if start != entry {
            return None;
        }
        let native = locate::decode_arm64(image, entry, end.checked_sub(entry)?).ok()?;
        let saves = |arg| {
            native.iter().take(24).any(|&(_, ins)| match ins {
                Ins::MovReg { rd: 19..=28, rm } => rm == arg,
                Ins::StorePair {
                    rt,
                    rt2,
                    rn: 31,
                    size: 8,
                    mode: Addressing::Offset,
                    simd: false,
                    ..
                } => rt == arg || rt2 == arg,
                _ => false,
            })
        };
        (saves(3) && saves(8)).then_some(entry)
    });
    entries.next().filter(|_| entries.next().is_none())
}
