use std::collections::BTreeSet;

use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};

use super::super::surface_resolver::{drawable_x64 as drawable, element_id as id_field};
pub(super) use super::super::surface_style_layout::ComputedFields;
use super::super::{Basics, surface_hover::PointerHits};
use crate::utils::image::Image;

pub(super) fn body(image: &Image, addr: usize) -> Option<Vec<iced_x86::Instruction>> {
    let (start, end) = image.function_bounds(addr)?;
    if addr != start {
        return None;
    }
    Some(
        Decoder::with_ip(64, image.read(start, end - start)?, start as u64, DecoderOptions::NONE)
            .into_iter()
            .collect(),
    )
}

pub(super) fn target(ins: &iced_x86::Instruction) -> Option<usize> {
    (ins.mnemonic() == Mnemonic::Call && ins.op0_kind() == OpKind::NearBranch64)
        .then(|| ins.near_branch_target() as usize)
}

pub(super) fn draw(image: &Image) -> Option<usize> {
    let owners = |path: &[u8], column| {
        image
            .locations_at_column(path, column)
            .into_iter()
            .flat_map(|location| image.lea_refs(location))
            .filter_map(|reference| image.function_start(reference))
            .collect::<BTreeSet<_>>()
    };
    let events: BTreeSet<_> = [
        &b"gpui-pre-windows/src\\events.rs"[..],
        b"gpui_platform_windows/src\\events.rs",
    ]
    .into_iter()
    .flat_map(|file| owners(file, 13).into_iter().chain(owners(file, 56)))
    .collect();
    let idle = owners(b"events\\discord_idle_frames.rs", 56);
    let mut matches = events
        .intersection(&idle)
        .copied()
        .filter(|&draw| is_window_draw(image, draw));
    matches.next().filter(|_| matches.next().is_none())
}

fn is_window_draw(image: &Image, draw: usize) -> bool {
    // GPUI's regular Windows paint handler calls draw_window(hwnd, false).
    // Its forced draw calls exactly the same routine with true. Check both call
    // shapes, the bool argument and the scalar-pair return on this Rust host.
    let mut normal = false;
    let mut forced = false;
    for site in image.call_refs(draw) {
        let Some(code) = image.function_start(site).and_then(|f| body(image, f)) else {
            continue;
        };
        let Some(i) = code.iter().position(|i| i.ip() as usize == site) else {
            continue;
        };
        let Some([this, hwnd, flag]) = i.checked_sub(3).map(|n| &code[n..i]) else {
            continue;
        };
        if this.mnemonic() != Mnemonic::Mov
            || this.op0_register() != Register::RCX
            || hwnd.mnemonic() != Mnemonic::Mov
            || hwnd.op0_register() != Register::RDX
        {
            continue;
        }
        normal |= flag.mnemonic() == Mnemonic::Xor
            && flag.op0_register() == Register::R8D
            && flag.op1_register() == Register::R8D;
        forced |= flag.mnemonic() == Mnemonic::Mov
            && flag.op0_register() == Register::R8L
            && flag.op1_kind() == OpKind::Immediate8
            && flag.immediate8() == 1;
    }
    let Some(code) = body(image, draw) else { return false };
    let ret = code.iter().enumerate().any(|(at, zero)| {
        if zero.mnemonic() != Mnemonic::Xor
            || zero.op0_register() != Register::EDX
            || zero.op1_register() != Register::EDX
        {
            return false;
        }
        let Some(value) = at.checked_sub(1).and_then(|index| code.get(index)) else {
            return false;
        };
        if returns_one_in(value, Register::EAX) {
            return true;
        }
        // The compiler can carry the return tag in a local register until
        // the common epilogue copies it into RAX.
        value.mnemonic() == Mnemonic::Mov
            && value.op0_register() == Register::RAX
            && value.op1_kind() == OpKind::Register
            && at
                .checked_sub(2)
                .is_some_and(|index| returns_one_in(&code[index], value.op1_register().full_register32()))
    });
    normal && forced && ret
}

fn returns_one_in(ins: &iced_x86::Instruction, register: Register) -> bool {
    ins.mnemonic() == Mnemonic::Mov
        && ins.op0_register() == register
        && ins.op1_kind() == OpKind::Immediate32
        && ins.immediate32() == 1
}

fn request_layout(image: &Image, into_any: usize, div_field: usize, id_field: usize) -> Option<(usize, usize)> {
    let layout = drawable(image, into_any)?.layout;
    let code = body(image, layout)?;
    let native_padding = code
        .iter()
        .take(24)
        .find(|i| {
            i.mnemonic() == Mnemonic::Mov
                && i.op0_register() == Register::R8D
                && i.op1_kind() == OpKind::Immediate32
                && i.immediate32() as usize == size_of::<super::super::Div>()
        })?
        .immediate32() as usize;
    // The Drawable owns the Div after its arena reference. Request layout loads
    // the Interactivity pointer from this Div before cloning its ElementId.
    let mut loads = code.windows(2).filter_map(|pair| {
        let [load, check] = pair else { return None };
        let object = load.memory_base();
        if load.mnemonic() != Mnemonic::Mov
            || load.op0_register() != Register::RDX
            || load.op1_kind() != OpKind::Memory
            || check.mnemonic() != Mnemonic::Cmp
            || check.memory_base() != Register::RDX
            || check.memory_displacement64() as usize != id_field
            || check.immediate8() != u8::MAX
            || !code.iter().take(24).any(|ins| {
                ins.mnemonic() == Mnemonic::Mov && ins.op0_register() == object && ins.op1_register() == Register::RCX
            })
        {
            return None;
        }
        let offset = load.memory_displacement64() as usize;
        (offset == native_padding + div_field).then_some(offset)
    });
    let offset = loads.next()?;
    loads.next().is_none().then_some((layout, offset))
}

// Plain and stateful Divs both pass this closure the Div, its children and, fifth, the App.
pub(super) fn div_layout(image: &Image, layout: usize, div: usize, children: usize) -> Option<usize> {
    let code = body(image, layout)?;
    let app = code
        .iter()
        .take(16)
        .find(|i| {
            i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.op1_register() == Register::R8
        })?
        .op0_register();
    let mut found = code.iter().enumerate().filter_map(|(at, call)| {
        let f = target(call)?;
        let before = &code[at.saturating_sub(24)..at];
        let captures = before.iter().rev().find(|i| {
            i.mnemonic() == Mnemonic::Lea && i.op0_register() == Register::R8 && i.memory_index() == Register::None
        })?;
        let (frame, slot) = (captures.memory_base(), captures.memory_displacement64());
        let stored = |offset: u64| {
            before.iter().rev().find_map(|i| {
                (i.mnemonic() == Mnemonic::Mov
                    && i.op0_kind() == OpKind::Memory
                    && i.memory_base() == frame
                    && i.memory_displacement64() == slot + offset
                    && i.op1_kind() == OpKind::Register)
                    .then(|| i.op1_register())
            })
        };
        let address_of = |register: Register, displacement: usize| {
            before.iter().any(|i| {
                i.mnemonic() == Mnemonic::Lea
                    && i.op0_register() == register
                    && i.memory_base() != frame
                    && i.memory_displacement64() == displacement as u64
            })
        };
        (address_of(stored(0)?, div) && address_of(stored(8)?, div + children) && stored(0x20)? == app).then_some(f)
    });
    let first = found.next()?;
    found.all(|other| other == first).then_some(first)
}

pub(super) fn prepaint(image: &Image, into_any: usize) -> Option<usize> {
    let prepaint = drawable(image, into_any)?.prepaint;
    let paint = body(image, prepaint)?;
    // Element::prepaint receives final scroll-adjusted Bounds<Pixels> by
    // reference as its fifth Win64 argument. Check the vector spill and all
    // four stack arguments in the same call block in Drawable<Div>.
    let mut candidates = paint.iter().enumerate().filter_map(|(at, ins)| {
        let f = target(ins)?;
        let args = &paint[at.saturating_sub(15)..at];
        if ![0x20, 0x28, 0x30, 0x38].iter().all(|offset| {
            args.iter().any(|i| {
                i.mnemonic() == Mnemonic::Mov
                    && i.op0_kind() == OpKind::Memory
                    && i.memory_base() == Register::RSP
                    && i.memory_displacement64() == *offset
            })
        }) {
            return None;
        }
        let fifth = args.windows(2).find(|p| {
            p[0].mnemonic() == Mnemonic::Lea
                && p[0].memory_base() == Register::RBP
                && p[1].op1_register() == p[0].op0_register()
                && p[1].memory_base() == Register::RSP
                && p[1].memory_displacement64() == 0x20
        })?;
        let vector = args.iter().any(|i| {
            matches!(i.mnemonic(), Mnemonic::Movups | Mnemonic::Movaps)
                && i.op0_kind() == OpKind::Memory
                && i.memory_base() == Register::RBP
                && i.memory_displacement64() == fifth[0].memory_displacement64()
        });
        (vector
            && image
                .column_refs(b"elements\\div.rs", 33)
                .into_iter()
                .any(|site| image.function_start(site) == Some(f)))
        .then_some(f)
    });
    candidates.next().filter(|_| candidates.next().is_none())
}

pub(super) struct StyleSites {
    pub(super) resolver: usize,
    pub(super) id_field: usize,
    pub(super) div_field: usize,
    pub(super) request_layout: Option<(usize, usize)>,
    pub(super) paint: Option<usize>,
    pub(super) translation: Result<(usize, usize, super::super::surface_offset::OffsetStack), &'static str>,
    pub(super) pointer_hits: Option<PointerHits>,
    pub(super) style: ComputedFields,
    pub(super) style_refinement: Option<usize>,
    pub(super) refinement_background: usize,
}

pub(super) fn surface_style(image: &Image, basics: &Basics) -> Result<StyleSites, String> {
    let id_field = id_field(image, basics.into_any).ok_or("GPUI ElementId layout unavailable")?;
    let shared = super::super::surface_resolver::locate(image, basics)?;
    let resolver = shared.entry;
    let div_field = shared.div_interactivity;
    let layout = super::super::locate::Layout::resolve(image)?;
    let style_refinement = super::super::surface_resolver::div_style_access(image, basics.style_mut)
        .filter(|&(div, _)| div == div_field)
        .map(|(_, refinement)| refinement);
    let style =
        ComputedFields::locate(image, shared.refine, &layout).ok_or("GPUI computed Style fields unavailable")?;
    let request_layout = request_layout(image, basics.into_any, div_field, id_field);
    let paint = request_layout
        .and_then(|_| drawable(image, basics.into_any)?.paint)
        .filter(|&paint| crate::utils::arguments::forwards(image, paint, 3).is_ok());
    let translation = (|| {
        let methods = drawable(image, basics.into_any).ok_or("GPUI Drawable<Div> unavailable")?;
        let (_, field) = request_layout.ok_or("GPUI Drawable<Div> layout unavailable")?;
        if super::super::surface_resolver::x64_interactivity(image, methods.prepaint, id_field) != Some(field) {
            return Err("GPUI Drawable<Div> prepaint Interactivity disagrees");
        }
        crate::utils::arguments::forwards(image, methods.prepaint, 3)
            .map_err(|_| "GPUI Drawable<Div> prepaint ABI unavailable")?;
        let stack = super::super::surface_offset::OffsetStack::resolve(image, methods.prepaint)?;
        Ok((methods.prepaint, field, stack))
    })();
    Ok(StyleSites {
        translation,
        resolver,
        id_field,
        div_field,
        request_layout,
        paint,
        pointer_hits: body(image, resolver).and_then(|code| PointerHits::locate_win64(&code)),
        style,
        style_refinement,
        refinement_background: layout.background,
    })
}
