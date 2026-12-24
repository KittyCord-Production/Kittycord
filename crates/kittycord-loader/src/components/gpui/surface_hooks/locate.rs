use std::collections::BTreeSet;
use std::ops::ControlFlow;

use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};

use super::super::surface_resolver::{drawable_x64 as drawable, element_id as id_field};
pub(super) use super::super::surface_style_layout::ComputedFields;
use super::super::{Basics, surface_hover::PointerHits};
use crate::utils::flow::{self, Holder, Root, Value};
use crate::utils::image::Image;
use crate::utils::ops::{Op, Operand, Reg, Target};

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
        let Some((start, end)) = image.function_bounds(site) else {
            continue;
        };
        let flag = flow::walk(image, start, end, |insn, state| {
            if insn.at == site {
                return ControlFlow::Break(state.argument(2));
            }
            ControlFlow::Continue(())
        });
        normal |= flag == Some(Value::Constant(0));
        forced |= flag == Some(Value::Constant(1));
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
    let (start, end) = image.function_bounds(layout).filter(|&(start, _)| start == layout)?;
    // The Drawable owns the Div after its arena reference. Request layout loads
    // the Interactivity pointer from this Div before cloning its ElementId.
    let (mut padded, mut loads) = (false, Vec::new());
    flow::walk::<()>(image, start, end, |insn, state| {
        match insn.op {
            Op::Call(_) => padded |= state.argument(2) == Value::Constant(size_of::<super::super::Div>() as u64),
            Op::Compare {
                lhs: Operand::Mem(mem),
                rhs: Operand::Imm(0xff),
            } => {
                if let Value::Loaded {
                    from:
                        Holder::Loaded {
                            from: Root::Argument(0),
                            offset,
                        },
                    offset: field,
                    size: 1,
                } = state.load(mem, 0, 1)
                    && field as usize == id_field
                {
                    loads.push(offset as usize);
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });
    let [offset] = loads[..] else { return None };
    (padded && offset == size_of::<super::super::Div>() + div_field).then_some((layout, offset))
}

// Plain and stateful Divs both pass this closure the Div, its children and, fifth, the App.
pub(super) fn div_layout(image: &Image, layout: usize, div: usize, children: usize) -> Option<usize> {
    let (start, end) = image.function_bounds(layout).filter(|&(start, _)| start == layout)?;
    let mut found = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        let address_of = |at, displacement: usize| match state.pointee(Value::Stack(at)) {
            Value::Offset { offset, .. } => offset == displacement as i64,
            _ => false,
        };
        if let Op::Call(Target::Direct(f)) = insn.op
            && let Value::Stack(captures) = state.argument(2)
            && address_of(captures, div)
            && address_of(captures + 8, div + children)
            && state.pointee(Value::Stack(captures + 0x20)) == Value::Argument(2)
        {
            found.push(f);
        }
        ControlFlow::Continue(())
    });
    let (&first, rest) = found.split_first()?;
    rest.iter().all(|&other| other == first).then_some(first)
}

pub(super) fn prepaint(image: &Image, into_any: usize) -> Option<usize> {
    let prepaint = drawable(image, into_any)?.prepaint;
    let (start, end) = image
        .function_bounds(prepaint)
        .filter(|&(start, _)| start == prepaint)?;
    // Element::prepaint receives final scroll-adjusted Bounds<Pixels> by
    // reference as its fifth Win64 argument. Check the vector spill and all
    // four stack arguments in the same call block in Drawable<Div>.
    let (mut stored, mut candidates) = (BTreeSet::new(), Vec::new());
    flow::walk::<()>(image, start, end, |insn, state| {
        match insn.op {
            Op::Store { mem, size, .. } => {
                if let Value::Stack(at) = state.address(mem, 0) {
                    stored.insert((at, size));
                }
            }
            Op::Call(target) => {
                let Value::Stack(sp) = state.value(Reg::SP) else {
                    stored.clear();
                    return ControlFlow::Continue(());
                };
                if let Target::Direct(f) = target
                    && [0x20, 0x28, 0x30, 0x38]
                        .iter()
                        .all(|offset| stored.iter().any(|&(at, _)| at == sp + offset))
                    && let Value::Stack(bounds) = state.argument(4)
                    && stored.contains(&(bounds, 16))
                    && image
                        .column_refs(b"elements\\div.rs", 33)
                        .into_iter()
                        .any(|site| image.function_start(site) == Some(f))
                {
                    candidates.push(f);
                }
                stored.clear();
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });
    candidates.pop().filter(|_| candidates.is_empty())
}

fn component_stack(image: &Image, layout: usize) -> Option<usize> {
    let (start, end) = image.function_bounds(layout)?;
    let mut candidates = BTreeSet::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Call(_) = insn.op
            && state.argument(2) == Value::Argument(1)
            && let Some(wrapper) = super::super::locate::callee(image, insn)
            && let Some((start, end)) = image.function_bounds(wrapper)
        {
            flow::walk::<()>(image, start, end.min(start + 128), |call, state| {
                if let Op::Call(_) = call.op
                    && let Value::Offset {
                        from: Holder::Argument(2),
                        offset,
                    } = state.argument(0)
                    && state.argument(1) == Value::Argument(1)
                    && let Ok(field) = usize::try_from(offset)
                    && let Some(push) = super::super::locate::callee(image, call)
                    && let Some(code) = body(image, push)
                {
                    let mut reads = BTreeSet::new();
                    flow::walk::<()>(
                        image,
                        push,
                        code.last().map_or(push, |last| last.next_ip() as usize),
                        |insn, state| {
                            if let Op::Load { mem, size: 8, .. } = insn.op
                                && let Value::Loaded {
                                    from: Holder::Argument(0),
                                    offset,
                                    ..
                                } = state.load(mem, 0, 8)
                            {
                                reads.insert(offset);
                            }
                            ControlFlow::Continue(())
                        },
                    );
                    let capacity = [0, 8, 32 * 40].iter().all(|at| reads.contains(at));
                    let inline = code.iter().any(|i| {
                        i.mnemonic() == Mnemonic::Cmp
                            && i.op1_kind() == OpKind::Immediate8to64
                            && i.immediate8to64() == 32
                    });
                    let stride = code.iter().any(|i| {
                        i.mnemonic() == Mnemonic::Lea
                            && i.memory_index_scale() == 4
                            && i.memory_base() == i.memory_index()
                    });
                    let last = code.iter().any(|i| {
                        i.mnemonic() == Mnemonic::Mov
                            && i.op0_kind() == OpKind::Memory
                            && i.memory_index_scale() == 8
                            && i.memory_displacement64() == 32
                    });
                    if capacity
                        && inline
                        && stride
                        && last
                        && body(image, layout).is_some_and(|code| {
                            code.iter()
                                .any(|i| i.memory_displacement64() == (field + 32 * 40) as u64)
                        })
                    {
                        candidates.insert(field);
                    }
                }
                ControlFlow::Continue(())
            });
        }
        ControlFlow::Continue(())
    });
    candidates.pop_first().filter(|_| candidates.is_empty())
}

pub(super) struct StyleSites {
    pub(super) components: Option<usize>,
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
        components: request_layout.and_then(|(layout, _)| component_stack(image, layout)),
        translation,
        resolver,
        id_field,
        div_field,
        request_layout,
        paint,
        pointer_hits: PointerHits::locate_native(image, resolver),
        style,
        style_refinement,
        refinement_background: layout.background,
    })
}
