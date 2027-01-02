use std::collections::BTreeSet;
use std::ops::ControlFlow;

use super::locate::Layout;
use crate::utils::flow::{self, Holder, State, Value};
use crate::utils::image::Image;
use crate::utils::ops::{self, Cond, Insn, Op};

#[derive(Clone, Copy)]
pub(super) struct ComputedFields {
    pub(super) foreground: Option<usize>,
    pub(super) background: usize,
    pub(super) border_color: usize,
    pub(super) opacity: usize,
    pub(super) font_size: Option<usize>,
    pub(super) font_weight: Option<usize>,
    pub(super) display: Option<usize>,
    pub(super) position: Option<usize>,
    pub(super) sizes: [Option<usize>; 7],
    pub(super) inset: [Option<usize>; 4],
    pub(super) margin: [Option<usize>; 4],
    pub(super) flex_direction: Option<usize>,
    pub(super) align_self: Option<usize>,
    pub(super) padding: [Option<usize>; 4],
    pub(super) gap: [Option<usize>; 2],
    pub(super) borders: [Option<usize>; 4],
    pub(super) radii: [Option<usize>; 4],
    pub(super) flex_factors: [Option<usize>; 2],
    pub(super) flex_wrap: Option<usize>,
    pub(super) overflow: [Option<usize>; 2],
    pub(super) alignment: [Option<usize>; 2],
    pub(super) box_shadow: Option<Shadows>,
}

#[derive(Clone, Copy)]
pub(super) struct Shadows {
    pub(super) offset: usize,
    pub(super) allocate: usize,
    pub(super) release: usize,
}

const SHADOW_SIZE: u64 = size_of::<super::surface_style::NativeShadow>() as u64;
const SHADOW_ALIGN: u64 = align_of::<super::surface_style::NativeShadow>() as u64;

impl ComputedFields {
    pub(super) fn locate(image: &Image, refine: usize, layout: &Layout) -> Option<Self> {
        let (start, end) = image.function_bounds(refine)?;
        let (mut tested, mut calls, mut shadowed) = (BTreeSet::new(), Vec::new(), false);
        let copied = copies(image, start, end, |insn, state| {
            if let Some(test) = state.test(insn)
                && let Value::Loaded {
                    from: Holder::Argument(1),
                    offset,
                    size: 1,
                } = test.lhs
                && let Value::Constant(constant) = test.rhs
                && matches!(test.cond, Cond::Equal | Cond::NotEqual)
            {
                tested.insert((offset, constant));
            }
            if let Op::Call(_) = insn.op {
                calls.push((super::real_target(image, insn), [0, 1, 2].map(|n| state.argument(n))));
            }
            shadowed |= layout.box_shadow.is_some_and(|field| {
                insn.mem.is_some_and(|mem| {
                    state.address(mem, 0)
                        == Value::Offset {
                            from: Holder::Argument(1),
                            offset: field as i64,
                        }
                })
            });
        });
        let mapped = |field| copied_offset(&copied, field);
        let enum_byte = |field: usize, empty: u8| {
            if !tested.contains(&(field as i64, u64::from(empty))) {
                return None;
            }
            let mut offsets: BTreeSet<_> = copied
                .iter()
                .filter(|&&(from, _, size)| from == field && size == 1)
                .map(|&(_, to, _)| to)
                .collect();
            offsets.pop_first().filter(|_| offsets.is_empty())
        };
        let mut text: BTreeSet<_> = calls
            .iter()
            .filter(|(_, arguments)| arguments[..2] == [Value::Argument(0), Value::Argument(1)])
            .filter_map(|&(helper, _)| {
                let helper = helper?;
                let (start, end) = image.function_bounds(helper).filter(|&(start, _)| start == helper)?;
                let copies = copies(image, start, end, |_, _| {});
                let payload = |offset| copied_offset(&copies, offset + 4)?.checked_sub(4);
                Some((
                    Some(payload(layout.text_color)?),
                    payload(layout.font_size),
                    payload(layout.font_weight),
                ))
            })
            .collect();
        let text = text.pop_first().filter(|_| text.is_empty()).unwrap_or_default();
        let mut fields = Self::from_copies(layout, mapped, enum_byte, text)?;
        // Style::refine drops the Style's Vec<BoxShadow> with the element layout and
        // clones the refinement's through a helper that allocates after an empty shim.
        let mut shadows: BTreeSet<_> = calls
            .iter()
            .enumerate()
            .filter(|_| shadowed)
            .filter_map(|(index, &(release, arguments))| {
                let [
                    Value::Offset {
                        from: Holder::Argument(0),
                        offset,
                    },
                    Value::Constant(SHADOW_ALIGN),
                    Value::Constant(SHADOW_SIZE),
                ] = arguments
                else {
                    return None;
                };
                let clone = calls[..index].iter().rev().find_map(|&(target, _)| target)?;
                let (start, end) = image.function_bounds(clone).filter(|&(start, _)| start == clone)?;
                let &[shim, allocate, ..] = super::locate::direct_calls(image, start, end - start, true)
                    .ok()?
                    .as_slice()
                else {
                    return None;
                };
                let empty = ops::code(image, shim, shim + 4)
                    .first()
                    .is_some_and(|insn| insn.op == Op::Return);
                empty.then_some((usize::try_from(offset).ok()?, allocate, release?))
            })
            .collect();
        fields.box_shadow = shadows
            .pop_first()
            .filter(|_| shadows.is_empty())
            .map(|(offset, allocate, release)| Shadows {
                offset,
                allocate,
                release,
            });
        Some(fields)
    }

    pub(super) fn refinement(layout: &Layout) -> Option<Self> {
        let mut fields = Self::from_copies(
            layout,
            Some,
            |field, _| Some(field),
            (
                Some(layout.text_color),
                Some(layout.font_size),
                Some(layout.font_weight),
            ),
        )?;
        fields.flex_factors = [None; 2];
        Some(fields)
    }

    fn from_copies(
        layout: &Layout,
        mapped: impl Fn(usize) -> Option<usize>,
        enum_byte: impl Fn(usize, u8) -> Option<usize>,
        (foreground, font_size, font_weight): (Option<usize>, Option<usize>, Option<usize>),
    ) -> Option<Self> {
        let background = mapped(layout.background)?;
        if mapped(layout.background + 16)? != background + 16 {
            return None;
        }
        let length = |field| mapped(field).or_else(|| mapped(field + 4)?.checked_sub(4));
        Some(Self {
            foreground,
            background,
            border_color: mapped(layout.border_color + 4)?.checked_sub(4)?,
            opacity: mapped(layout.opacity + 4)?.checked_sub(4)?,
            font_size,
            font_weight,
            display: enum_byte(layout.display, u8::MAX),
            position: enum_byte(layout.position, 2),
            sizes: [
                layout.size,
                layout.size + 8,
                layout.min_size,
                layout.min_size + 8,
                layout.max_size,
                layout.max_size + 8,
                layout.flex_basis,
            ]
            .map(length),
            inset: std::array::from_fn(|i| length(layout.inset + i * 8)),
            margin: std::array::from_fn(|i| length(layout.margin? + i * 8)),
            flex_direction: layout.flex_direction.and_then(|field| enum_byte(field, u8::MAX)),
            align_self: layout.align_self.and_then(|field| enum_byte(field, u8::MAX)),
            padding: std::array::from_fn(|i| length(layout.padding + i * 8)),
            gap: [layout.gap, layout.gap + 8].map(length),
            borders: std::array::from_fn(|i| mapped(layout.border_widths + i * 8 + 4)?.checked_sub(4)),
            radii: std::array::from_fn(|i| mapped(layout.corner_radii + i * 8 + 4)?.checked_sub(4)),
            flex_factors: [layout.flex_grow, layout.flex_shrink].map(|at| mapped(at + 4)),
            flex_wrap: enum_byte(layout.flex_wrap, u8::MAX),
            overflow: [layout.overflow, layout.overflow + 1].map(|at| enum_byte(at, u8::MAX)),
            alignment: [layout.align_items, layout.justify_content].map(|at| enum_byte(at, u8::MAX)),
            box_shadow: None,
        })
    }
}

fn copies(image: &Image, start: usize, end: usize, mut visit: impl FnMut(&Insn, &State)) -> Vec<(usize, usize, usize)> {
    let mut found = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        visit(insn, state);
        let Op::Store { src, pair, mem, size } = insn.op else {
            return ControlFlow::Continue(());
        };
        let written = std::iter::once((state.operand(src), 0)).chain(pair.map(|pair| (state.value(pair), size)));
        for (value, extra) in written {
            let to = match state.address(mem, i64::from(extra)) {
                Value::Argument(0) => 0,
                Value::Offset {
                    from: Holder::Argument(0),
                    offset,
                } => offset,
                _ => continue,
            };
            if let Value::Loaded {
                from: Holder::Argument(1),
                offset: from,
                size: loaded,
            } = value
                && loaded == size
                && let (Ok(from), Ok(to)) = (usize::try_from(from), usize::try_from(to))
            {
                found.push((from, to, usize::from(size)));
            }
        }
        ControlFlow::Continue(())
    });
    found
}

fn copied_offset(copies: &[(usize, usize, usize)], field: usize) -> Option<usize> {
    let mut destinations: BTreeSet<_> = copies
        .iter()
        .filter_map(|&(from, to, size)| {
            let delta = field.checked_sub(from)?;
            (delta < size).then_some(to + delta)
        })
        .collect();
    destinations.pop_first().filter(|_| destinations.is_empty())
}

#[test]
fn locates_the_native_layout_fields_and_box_shadow_vector() {
    use super::locate::{abi, decode_arm64};
    use super::surface_resolver::x64_function;
    use super::surface_style::NativeShadow;
    use crate::utils::arm64::Ins;
    use iced_x86::{Mnemonic, OpKind};
    use std::mem::offset_of;
    for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
            continue;
        };
        let basics = super::locate::basics(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
        let resolver =
            super::surface_resolver::locate(&image, &basics).unwrap_or_else(|error| panic!("{variable}: {error}"));
        let layout = Layout::resolve(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
        let fields = ComputedFields::locate(&image, resolver.refine, &layout).expect("computed fields");
        for name in [
            "margin-top",
            "margin-right",
            "margin-bottom",
            "margin-left",
            "flex-direction",
            "align-self",
        ] {
            assert!(
                super::surface_style::field(name, &fields).is_some(),
                "{variable}: {name} unavailable"
            );
        }
        let shadows = fields
            .box_shadow
            .unwrap_or_else(|| panic!("{variable}: native box shadow vector unavailable"));
        assert_ne!(shadows.allocate, shadows.release, "{variable}");

        let name = image.find(b"BoxShadow color offset");
        let [formatter] = name[..] else {
            panic!("{variable}: BoxShadow formatter name");
        };
        let mut sites = image
            .lea_refs(formatter)
            .into_iter()
            .filter_map(|site| image.function_bounds(site));
        let (start, end) = sites.next().expect("BoxShadow formatter");
        assert!(sites.next().is_none(), "{variable}: one BoxShadow formatter");
        let fields: BTreeSet<usize> = if image.arm64 {
            let code = decode_arm64(&image, start, end - start).unwrap();
            let this = code.iter().find_map(|&(_, ins)| match ins {
                Ins::Load {
                    rt,
                    rn: 0,
                    offset: 0,
                    size: 8,
                    ..
                } => Some(rt),
                _ => None,
            });
            code.iter()
                .filter_map(|&(_, ins)| match ins {
                    Ins::Add {
                        rn, imm, flags: false, ..
                    } if Some(rn) == this => usize::try_from(imm).ok(),
                    _ => None,
                })
                .collect()
        } else {
            let code = x64_function(&image, start).unwrap();
            let this = code.iter().find_map(|ins| {
                (ins.mnemonic() == Mnemonic::Mov
                    && ins.op1_kind() == OpKind::Memory
                    && ins.memory_base() == abi(&image).0[0]
                    && ins.memory_displacement64() == 0)
                    .then(|| ins.op0_register())
            });
            code.iter()
                .filter(|ins| ins.mnemonic() == Mnemonic::Lea && Some(ins.memory_base()) == this)
                .map(|ins| ins.memory_displacement64() as usize)
                .collect()
        };
        assert_eq!(
            fields,
            BTreeSet::from([
                offset_of!(NativeShadow, offset),
                offset_of!(NativeShadow, blur),
                offset_of!(NativeShadow, spread),
                offset_of!(NativeShadow, inset),
            ]),
            "{variable}: BoxShadow fields"
        );

        let mut pins = crate::utils::pins::Pins::open(&image, "surface.box_shadow");
        pins.pin("refinement_offset", layout.box_shadow.map(crate::utils::pins::Offset));
        pins.pin("style_offset", crate::utils::pins::Offset(shadows.offset));
        pins.address("allocate", shadows.allocate);
        pins.address("release", shadows.release);
    }
}
