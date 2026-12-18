use std::collections::BTreeSet;
use std::mem::MaybeUninit;

use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction, Mnemonic, OpKind, Register};

use super::{Image, Ins, locate, x64_function};
use crate::components::gpui::surface_style_layout::ComputedFields;
use crate::utils::arm64::Addressing;

#[repr(C)]
struct NativeMask {
    present: u32,
    bounds: MaybeUninit<[f32; 4]>,
}

#[derive(Clone, Copy)]
pub(super) struct OverflowMask {
    entry: usize,
    rem: usize,
}

impl OverflowMask {
    pub(super) fn locate(image: &Image, style: &ComputedFields) -> Option<Self> {
        let [Some(x), Some(y)] = style.overflow else {
            return None;
        };
        let mut entries = painted_callees(image)?.into_iter().filter(|&entry| {
            if image.arm64 {
                arm_returns_mask(image, entry, x, y, style.border_color)
            } else {
                x64_returns_mask(image, entry, x, y, style.border_color)
            }
        });
        let entry = entries.next()?;
        entries.next().is_none().then_some(())?;
        Some(Self {
            entry,
            rem: rem_size(image)?,
        })
    }

    pub(super) unsafe fn for_window(self, window: usize, style: *const u8, bounds: &[f32; 4]) -> Option<[f32; 4]> {
        if window == 0 || style.is_null() {
            return None;
        }
        // SAFETY: the caller borrows the native Window and the resolver checked the rem-size leaf.
        let rem_size: unsafe extern "C" fn(usize) -> f32 = unsafe { std::mem::transmute(self.rem) };
        unsafe { self.calculate(style, bounds, rem_size(window)) }
    }

    /// The caller borrows the resolved GPUI Style, with bounds in logical pixels.
    pub(super) unsafe fn calculate(self, style: *const u8, bounds: &[f32; 4], rem: f32) -> Option<[f32; 4]> {
        if !rem.is_finite() || rem <= 0.0 || !bounds.iter().all(|value| value.is_finite()) {
            return None;
        }
        // SAFETY: the native leaf was verified to receive these two pointers
        // and a scalar rem size, and to return the 20-byte tagged rectangle.
        let get_mask: unsafe extern "C" fn(*const u8, *const [f32; 4], f32) -> NativeMask =
            unsafe { std::mem::transmute(self.entry) };
        let mask = unsafe { get_mask(style, bounds, rem) };
        if mask.present != 1 {
            return None;
        }
        // SAFETY: the leaf initializes the rectangle on the Some path.
        let bounds = unsafe { mask.bounds.assume_init() };
        bounds.iter().all(|value| value.is_finite()).then_some(bounds)
    }
}

fn painted_callees(image: &Image) -> Option<BTreeSet<usize>> {
    let mut callees = BTreeSet::new();
    for column in [21, 50] {
        for (start, end) in image.functions_at_column(b"eased_paint.rs", column) {
            if image.arm64 {
                let code = locate::decode_arm64(image, start, end.checked_sub(start)?).ok()?;
                callees.extend(code.into_iter().filter_map(|(pc, op)| match op {
                    Ins::Bl(entry) => locate::unwrap_arm64_call(image, pc, entry),
                    _ => None,
                }));
            } else {
                callees.extend(
                    x64_function(image, start)?
                        .iter()
                        .filter_map(|call| locate::call_target(image, call)),
                );
            }
        }
    }
    Some(callees)
}

pub(super) fn rem_size(image: &Image) -> Option<usize> {
    let mut rems = painted_callees(image)?.into_iter().filter(|&entry| {
        if image.arm64 {
            arm_rem_size(image, entry)
        } else {
            x64_rem_size(image, entry)
        }
    });
    let rem = rems.next()?;
    rems.next().is_none().then_some(rem)
}

fn x64_returns_mask(image: &Image, entry: usize, x: usize, y: usize, border: usize) -> bool {
    let Some(code) = x64_function(image, entry) else {
        return false;
    };
    if code.len() > 150
        || code
            .iter()
            .any(|ins| matches!(ins.flow_control(), FlowControl::Call | FlowControl::IndirectCall))
    {
        return false;
    }
    let ([output, style, bounds, ..], _) = locate::abi(image);
    let read = |ins: &Instruction, base, offset, size| {
        ins.memory_base() == base
            && ins.memory_index() == Register::None
            && ins.memory_displacement64() == offset as u64
            && ins.memory_size().size() == size
    };
    let has = |offset, base, size| code.iter().any(|ins| read(ins, base, offset, size));
    let writes = |offset, op| {
        code.iter()
            .any(|ins| ins.mnemonic() == op && ins.op0_kind() == OpKind::Memory && read(ins, Register::RAX, offset, 4))
    };
    code.iter().take(8).any(|ins| {
        ins.mnemonic() == Mnemonic::Mov && ins.op0_register() == Register::RAX && ins.op1_register() == output
    }) && code.windows(2).take(15).any(|pair| {
        pair.iter().all(|ins| ins.mnemonic() == Mnemonic::Movzx)
            && read(&pair[0], style, x, 1)
            && read(&pair[1], style, y, 1)
    }) && has(border, style, 1)
        && [0, 4, 8, 12].into_iter().all(|offset| has(offset, bounds, 4))
        && writes(0, Mnemonic::Mov)
        && [4, 8, 12, 16].into_iter().all(|offset| writes(offset, Mnemonic::Movss))
}

fn arm_returns_mask(image: &Image, entry: usize, x: usize, y: usize, border: usize) -> bool {
    let Some((start, end)) = image.function_bounds(entry) else {
        return false;
    };
    if start != entry || end - start > 600 {
        return false;
    }
    let Ok(code) = locate::decode_arm64(image, start, end - start) else {
        return false;
    };
    let style_byte = |op, field| {
        matches!(op, Ins::Load {
        rn: 0, offset, size: 1, simd: false, mode: Addressing::Offset, ..
    } if offset == field as i64)
    };
    let reads_bounds = |op, at| {
        matches!(op, Ins::LoadPair {
        rn: 1, offset, size: 4, simd: true, mode: Addressing::Offset, ..
    } if offset == at)
    };
    // The rectangular mask branches straight to the element bounds. The
    // same caller also computes a rounded mask and reads corner radii first.
    let starts_at_bounds = code.windows(5).take(8).any(|ops| {
        let [
            (
                _,
                Ins::Cbz {
                    nonzero: true, target, ..
                },
            ),
            (
                _,
                Ins::Store {
                    rt: 31,
                    rn: 8,
                    offset: 0,
                    size: 4,
                    simd: false,
                    ..
                },
            ),
            (_, Ins::Ret),
            (first, bounds),
            (_, size),
        ] = *ops
        else {
            return false;
        };
        target == first && reads_bounds(bounds, 0) && reads_bounds(size, 8)
    });
    let result = |at| {
        code.iter().any(|&(_, op)| {
            matches!(op, Ins::StorePair {
        rn: 8, offset, size: 4, simd: true, mode: Addressing::Offset, ..
    } if offset == at)
        })
    };
    code.windows(2)
        .take(8)
        .any(|pair| style_byte(pair[0].1, x) && style_byte(pair[1].1, y))
        && code.iter().any(|&(_, op)| {
            matches!(op, Ins::Load {
            rn: 0, offset, size: 4, simd: false, mode: Addressing::Offset, ..
        } if offset == border as i64)
        })
        && starts_at_bounds
        && result(4)
        && result(12)
        && code.iter().any(|&(_, op)| {
            matches!(
                op,
                Ins::Store {
                    rn: 8,
                    offset: 0,
                    size: 4,
                    simd: false,
                    mode: Addressing::Offset,
                    ..
                }
            )
        })
        && !code.iter().any(|&(_, op)| matches!(op, Ins::Bl(_) | Ins::Blr(_)))
}

// Window::rem_size reads the top of an eight-float SmallVec of overrides or the base rem size.
fn x64_rem_size(image: &Image, entry: usize) -> bool {
    // Win64 leaf functions can omit unwind records. The direct call target
    // comes from the rooted caller, and this routine ends at the first ret.
    let Some(code) = x64_leaf(image, entry) else {
        return false;
    };
    let arg = locate::abi(image).0[0];
    let Some(stack) = code
        .first()
        .and_then(|ins| (ins.memory_displacement64() as usize).checked_sub(32))
    else {
        return false;
    };
    let has_field = |op, offset| {
        code.iter().any(|ins| {
            ins.mnemonic() == op
                && ins.op1_kind() == OpKind::Memory
                && ins.memory_base() == arg
                && ins.memory_index() == Register::None
                && ins.memory_displacement64() as usize == offset
        })
    };
    code.first().is_some_and(|ins| {
        ins.mnemonic() == Mnemonic::Mov
            && ins.memory_base() == arg
            && ins.memory_displacement64() as usize == stack + 32
    }) && has_field(Mnemonic::Mov, stack + 32)
        && has_field(Mnemonic::Mov, stack + 8)
        && has_field(Mnemonic::Lea, stack)
        && code.iter().any(|ins| {
            ins.mnemonic() == Mnemonic::Add && ins.op0_register() == arg && ins.op1_kind() == OpKind::Immediate32to64
        })
        && code.windows(4).any(|ops| {
            let [top, select, load, ret] = ops else { return false };
            top.mnemonic() == Mnemonic::Lea
                && top.memory_index_scale() == size_of::<f32>() as u32
                && top.memory_displacement64() as i64 == -4
                && select.mnemonic() == Mnemonic::Cmove
                && select.op0_register() == top.op0_register()
                && select.op1_register() == arg
                && load.mnemonic() == Mnemonic::Movss
                && load.op0_register() == Register::XMM0
                && load.memory_base() == top.op0_register()
                && ret.mnemonic() == Mnemonic::Ret
        })
}

fn x64_leaf(image: &Image, entry: usize) -> Option<Vec<Instruction>> {
    let region = image.code()?;
    let data = region.read(entry, 96)?;
    let code: Vec<_> = Decoder::with_ip(64, data, entry as u64, DecoderOptions::NONE)
        .into_iter()
        .scan(false, |done, ins| {
            if *done {
                return None;
            }
            *done = ins.mnemonic() == Mnemonic::Ret;
            Some(ins)
        })
        .collect();
    let last = code.last()?;
    let range = entry as u64..last.next_ip();
    (last.mnemonic() == Mnemonic::Ret
        && code.iter().all(|ins| match ins.flow_control() {
            FlowControl::Next | FlowControl::Return => true,
            FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch => {
                range.contains(&ins.near_branch_target())
            }
            _ => false,
        }))
    .then_some(code)
}

fn arm_rem_size(image: &Image, entry: usize) -> bool {
    let Some((start, end)) = image.function_bounds(entry) else {
        return false;
    };
    if start != entry || end - start > 100 {
        return false;
    }
    let Ok(code) = locate::decode_arm64(image, start, end - start) else {
        return false;
    };
    let has_field = |field| {
        code.iter().any(|&(_, op)| {
            matches!(op, Ins::Load {
        rn: 0, offset, size: 8, simd: false, mode: Addressing::Offset, ..
    } if offset == field as i64)
        })
    };
    let stack = code.iter().find_map(|&(_, op)| match op {
        Ins::Load {
            rn: 0,
            offset,
            size: 8,
            simd: false,
            mode: Addressing::Offset,
            ..
        } => usize::try_from(offset).ok()?.checked_sub(32),
        _ => None,
    });
    stack.is_some_and(|stack| has_field(stack) && has_field(stack + 8) && has_field(stack + 32))
        && code.iter().any(|&(_, op)| {
            matches!(
                op,
                Ins::Load {
                    rt: 0,
                    offset: 0,
                    size: 4,
                    simd: true,
                    mode: Addressing::Offset,
                    ..
                }
            )
        })
        && code.windows(2).any(|pair| {
            matches!(pair, [
            (_, Ins::Mov { rd, .. }),
            (_, Ins::LoadIndexed { rt: 1, rn: 0, rm, size: 4, simd: true, .. } | Ins::AddReg { rn: 0, rm, sub: false, .. })
        ] if rd == rm)
        })
}

#[test]
fn surface_transform_locates_the_native_overflow_mask() {
    for fixture in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(fixture) else {
            continue;
        };
        let basics = locate::basics(&image).expect("GPUI basics");
        let resolver = crate::components::gpui::surface_resolver::locate(&image, &basics).expect("GPUI style resolver");
        let layout = locate::Layout::resolve(&image).expect("GPUI style layout");
        let style = ComputedFields::locate(&image, resolver.refine, &layout).expect("GPUI computed style");
        let routine = OverflowMask::locate(&image, &style)
            .unwrap_or_else(|| panic!("{fixture}: could not resolve Style::overflow_mask"));
        let mut pins = crate::utils::pins::Pins::open(&image, "surface.overflow_mask");
        pins.address("entry", routine.entry);
        pins.address("remainder", routine.rem);
        #[cfg(all(windows, target_arch = "x86_64"))]
        if fixture == "KITTYCORD_TEST_PE" {
            exercise_native_mask(&image, routine, &style);
        }
    }
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
fn exercise_native_mask(image: &Image, routine: OverflowMask, fields: &ComputedFields) {
    fn copy_leaf(image: &Image, start: usize, code: &[Instruction]) -> usize {
        let end = code.last().unwrap().next_ip() as usize;
        let body = image.read(start, end - start).unwrap();
        assert!(code.iter().all(|ins| {
            !ins.is_ip_rel_memory_operand()
                && (ins.op0_kind() != OpKind::NearBranch64
                    || (start..end).contains(&(ins.near_branch_target() as usize)))
        }));
        let mapped = crate::utils::sys::alloc_exec(body.len());
        assert_ne!(mapped, 0);
        // SAFETY: every branch remains in the copy and the leaf uses no relative data.
        unsafe { std::ptr::copy_nonoverlapping(body.as_ptr(), mapped as *mut u8, body.len()) };
        mapped
    }

    let rem_field = x64_leaf(image, routine.rem)
        .unwrap()
        .iter()
        .find(|ins| ins.mnemonic() == Mnemonic::Add && ins.op1_kind() == OpKind::Immediate32to64)
        .unwrap()
        .immediate32to64() as usize;
    let routine = OverflowMask {
        entry: copy_leaf(image, routine.entry, &x64_function(image, routine.entry).unwrap()),
        rem: copy_leaf(image, routine.rem, &x64_leaf(image, routine.rem).unwrap()),
    };
    let mut window = vec![0u64; rem_field.div_ceil(8) + 1];
    // SAFETY: the synthetic Window has an empty override stack and its base
    // rem value at the same offset used by the checked native routine.
    unsafe { (window.as_mut_ptr().cast::<u8>().add(rem_field).cast::<f32>()).write_unaligned(16.0) };
    let window = window.as_ptr() as usize;

    let [x, y] = fields.overflow.map(Option::unwrap);
    let end = fields.borders.iter().flatten().map(|border| border + 8);
    let end = end.chain([x + 1, y + 1, fields.border_color + 20]).max().unwrap();
    let mut style = vec![0u8; end];
    let rect = [10.0, 20.0, 120.0, 80.0];
    assert_eq!(unsafe { routine.for_window(window, style.as_ptr(), &rect) }, None);
    style[x] = 1;
    style[y] = 1;
    assert_eq!(unsafe { routine.for_window(window, style.as_ptr(), &rect) }, Some(rect));
    style[fields.border_color] = 1;
    style[fields.border_color + 16..fields.border_color + 20].copy_from_slice(&1.0f32.to_ne_bytes());
    let left = fields.borders[3].unwrap();
    style[left] = 1;
    style[left + 4..left + 8].copy_from_slice(&0.5f32.to_ne_bytes());
    assert_eq!(
        unsafe { routine.for_window(window, style.as_ptr(), &rect) },
        Some([18.0, 20.0, 112.0, 80.0]),
    );
}
