use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;

use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, Register};

use super::locate::{self, Basics};
use crate::utils::arm64::Ins;
use crate::utils::flow::{self, Holder, Root, Value};
use crate::utils::image::{Image, Slots};
use crate::utils::ops::{Op, Operand, Target};

pub(super) struct StyleResolver {
    pub(super) entry: usize,
    pub(super) refine: usize,
    pub(super) div_interactivity: usize,
}

pub(super) fn div_style_access(image: &Image, style_mut: usize) -> Option<(usize, usize)> {
    let (start, end) = image.function_bounds(style_mut)?;
    let mut found = BTreeSet::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        if matches!(insn.op, Op::Return)
            && let Value::Loaded {
                from:
                    Holder::Loaded {
                        from: Root::Argument(0),
                        offset: interactivity,
                    },
                offset: style,
                size: 8,
            } = state.value(crate::utils::ops::Reg(0))
            && let (Ok(interactivity), Ok(style)) = (usize::try_from(interactivity), usize::try_from(style))
        {
            found.insert((interactivity, style));
        }
        ControlFlow::Continue(())
    });
    let access = found.pop_first().filter(|_| found.is_empty())?;
    (access.0 <= size_of::<super::Div>() - size_of::<usize>()).then_some(access)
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
        let refine = refinement(image, entry, end, style)?;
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
    let mut decoder = Decoder::with_ip(64, image.read(entry, 15)?, entry as u64, DecoderOptions::NONE);
    let mut ins = decoder.decode();
    if ins.mnemonic() == Mnemonic::Push && ins.op0_register() == Register::RBP {
        let frame = decoder.decode();
        let restore = decoder.decode();
        if frame.mnemonic() == Mnemonic::Mov
            && frame.op0_register() == Register::RBP
            && frame.op1_register() == Register::RSP
            && restore.mnemonic() == Mnemonic::Pop
            && restore.op0_register() == Register::RBP
        {
            ins = decoder.decode();
        }
    }
    if ins.mnemonic() == Mnemonic::Jmp {
        locate::branch_target(image, &ins)
    } else {
        (image.function_start(entry) == Some(entry)).then_some(entry)
    }
}

pub(super) fn drawable_method(image: &Image, table: usize, slot: usize) -> Option<usize> {
    if !image.arm64 {
        return drawable_method_x64(image, table, slot);
    }
    let entry = drawable_slot(image, table, slot)?;
    match locate::decode_arm64(image, entry, 4).ok()?.as_slice() {
        [(_, Ins::B(function))] => Some(*function),
        _ => (image.function_start(entry) == Some(entry)).then_some(entry),
    }
}

pub(super) struct DrawableMethods {
    pub(super) layout: usize,
    pub(super) prepaint: usize,
    pub(super) paint: Option<usize>,
}

pub(super) fn drawable_x64(image: &Image, into_any: usize) -> Option<DrawableMethods> {
    // The actual Drawable<Div> vtable written into the returned AnyElement
    // identifies both monomorphized methods. Check each against its GPUI source.
    let (start, end) = image.function_bounds(into_any)?;
    let mut tables = BTreeSet::new();
    flow::walk_with_output::<()>(image, start, end, |insn, state| {
        if let Op::Store { src, size: 8, mem, .. } = insn.op
            && matches!(
                state.address(mem, 0),
                Value::Offset {
                    from: Holder::Output,
                    offset: 16
                }
            )
            && let Value::Address(table) = state.operand(src)
        {
            tables.insert(table);
        }
        ControlFlow::Continue(())
    });
    let mut methods = tables.into_iter().filter_map(|table| {
        let layout = drawable_method(image, table, 4)?;
        let prepaint = drawable_method(image, table, 5)?;
        drawable_methods_match(image, layout, prepaint).then(|| DrawableMethods {
            layout,
            prepaint,
            paint: drawable_method(image, table, 6),
        })
    });
    let found = methods.next()?;
    methods.next().is_none().then_some(found)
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
    let DrawableMethods { layout, prepaint, .. } = drawable_x64(image, into_any)?;
    let a = element_id_fields(image, layout)?;
    let b = element_id_fields(image, prepaint)?;
    let mut shared = a.intersection(&b);
    let &(field, _) = shared.next()?;
    shared.next().is_none().then_some(field)
}

fn element_id_fields(image: &Image, routine: usize) -> Option<BTreeSet<(usize, usize)>> {
    let (start, end) = image.function_bounds(routine)?;
    let mut result = BTreeSet::new();
    let mut tag: Option<(Holder, i64)> = None;
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Compare {
            lhs,
            rhs: Operand::Imm(255),
        } = insn.op
        {
            let byte = match lhs {
                Operand::Reg(reg) => state.value(reg),
                Operand::Mem(mem) => state.load(mem, 0, 1),
                Operand::Imm(_) => Value::Unknown,
            };
            tag = match byte {
                Value::Loaded { from, offset, size: 1 } => Some((from, offset)),
                _ => None,
            };
        }
        if let Op::Call(_) = insn.op
            && let Some((from, offset)) = tag
            && state.argument(1) == (Value::Offset { from, offset })
            && let Some(clone) = locate::callee(image, insn)
            && let Ok(field) = usize::try_from(offset)
        {
            result.insert((field, clone));
        }
        ControlFlow::Continue(())
    });
    Some(result)
}

#[cfg(any(
    test,
    all(windows, target_arch = "aarch64"),
    target_os = "linux",
    target_os = "macos"
))]
pub(super) struct AncestrySites {
    pub(super) layout: usize,
    pub(super) prepaint: usize,
    pub(super) paint: usize,
    pub(super) interactivity: usize,
}

#[cfg(any(
    test,
    all(windows, target_arch = "aarch64"),
    target_os = "linux",
    target_os = "macos"
))]
pub(super) fn ancestry(
    image: &Image,
    into_any: usize,
    element_id: usize,
    div_field: usize,
) -> Result<AncestrySites, String> {
    let DrawableMethods {
        layout,
        prepaint,
        paint,
    } = drawable_x64(image, into_any).ok_or("GPUI Drawable<Div> vtable unavailable")?;
    let paint = paint.ok_or("GPUI Drawable<Div>::paint unavailable")?;
    if paint == layout || paint == prepaint || image.function_start(paint) != Some(paint) {
        return Err("GPUI Drawable<Div>::paint entry is invalid".into());
    }
    let offset = |method| x64_interactivity(image, method, element_id);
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
    let (_, end) = image.function_bounds(method)?;
    let mut fields = BTreeSet::new();
    flow::walk::<()>(image, method, end, |insn, state| {
        if let Op::Compare {
            lhs,
            rhs: Operand::Imm(255),
        } = insn.op
        {
            let tag = match lhs {
                Operand::Reg(reg) => state.value(reg),
                Operand::Mem(mem) => state.load(mem, 0, 1),
                Operand::Imm(_) => Value::Unknown,
            };
            if let Value::Loaded {
                from:
                    Holder::Loaded {
                        from: Root::Argument(0),
                        offset: field,
                    },
                offset,
                size: 1,
            } = tag
                && usize::try_from(offset).ok() == Some(element_id)
                && let Ok(field) = usize::try_from(field)
            {
                fields.insert(field);
            }
        }
        ControlFlow::Continue(())
    });
    let field = fields.pop_first()?;
    fields.is_empty().then_some(field)
}

fn refinement(image: &Image, start: usize, end: usize, style: usize) -> Option<usize> {
    let style = i64::try_from(style).ok()?;
    let mut counts = BTreeMap::new();
    let mut styled = BTreeSet::new();
    flow::walk_with_output::<()>(image, start, end, |insn, state| {
        let target = match insn.op {
            Op::Call(Target::Direct(at)) => Some(at),
            Op::Call(Target::Slot(slot)) if !image.arm64 => image.slot(slot, Slots::InCode),
            _ => None,
        };
        if let Some(target) = target {
            *counts.entry(target).or_insert(0usize) += 1;
            if state.argument(1)
                == (Value::Loaded {
                    from: Holder::Argument(0),
                    offset: style,
                    size: 8,
                })
            {
                styled.insert(target);
            }
        }
        ControlFlow::Continue(())
    });
    let mut candidates = styled.into_iter().filter(|target| counts[target] >= 4);
    let refine = candidates.next()?;
    candidates.next().is_none().then_some(refine)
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

#[test]
fn locates_badge_directory_layout() {
    for fixture in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(fixture) else {
            continue;
        };
        let basics = locate::basics(&image).unwrap_or_else(|e| panic!("{fixture}: {e}"));
        let (field, _) = div_style_access(&image, basics.style_mut).unwrap();
        let id = element_id(&image, basics.into_any).unwrap();
        ancestry(&image, basics.into_any, id, field).unwrap();
    }
}
