pub(super) mod clip;
#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) use runtime::placement_fill;
mod raw_mask;
mod retention;
mod runtime;
mod sprite;

static REM: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

pub(super) unsafe fn css_zoom() -> Option<f32> {
    let entry = *REM.get()?;
    let window = runtime::drawing_window()?;
    // SAFETY: the locator checked the Window rem-size getter and draw holds the Window.
    let rem = unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(usize) -> f32>(entry)(window) };
    (rem.is_finite() && rem > 0.).then_some(rem / 16.)
}
pub(super) use runtime::{
    begin_frame, enter_paint, install_scaling, observe_style, remember_placement, scaling_ready, use_viewport,
    viewport_size, with_native_draw,
};

use iced_x86::{Instruction, Mnemonic, OpKind};
use std::collections::BTreeSet;
#[cfg(test)]
use std::ops::Range;

use super::{locate, surface_resolver::x64_function};
use crate::utils::{
    arm64::Ins,
    image::{Callees, Image},
};

struct Replay {
    entry: usize,
    operations: usize,
    operation_size: usize,
    rendered_scene: usize,
    next_scene: usize,
    window_reuse: usize,
}

impl Replay {
    fn locate(image: &Image) -> Option<Self> {
        let scenes = locate::gpui_functions_at_column(image, "scene.rs", 54);
        let bounds = locate::gpui_functions_at_column(image, "window.rs", 56);
        let mut found = None;
        for (window_reuse, end) in locate::gpui_functions_at_column(image, "window.rs", 17) {
            if bounds.binary_search(&(window_reuse, end)).is_err() {
                continue;
            }
            let candidates = match scenes.as_slice() {
                [] => image
                    .callees(window_reuse, Callees::CALLS)
                    .into_iter()
                    .collect::<BTreeSet<_>>(),
                &[(entry, _)] => BTreeSet::from([entry]),
                _ => return None,
            };
            for entry in candidates {
                let offsets = if image.arm64 {
                    arm64_window_scene(image, window_reuse, end, entry)
                } else {
                    x64_window_scene(image, window_reuse, entry)
                };
                let Some((next_scene, rendered_scene)) = offsets else {
                    continue;
                };
                let layout = if scenes.is_empty() {
                    compact_operations(image, entry)
                } else if image.arm64 {
                    arm64_operations(image, entry, scenes[0].1)
                } else {
                    x64_operations(image, entry)
                };
                let Some((operations, operation_size)) = layout else {
                    continue;
                };
                if found.is_some() {
                    return None;
                }
                found = Some(Self {
                    entry,
                    operations,
                    operation_size,
                    rendered_scene,
                    next_scene,
                    window_reuse,
                });
            }
        }
        found
    }

    /// Reads the next frame's paint cursor. A nested Drawable can bracket its
    /// native paint call with two cursors to find precisely what it appended.
    #[cfg(test)]
    unsafe fn paint_cursor(&self, window: *const u8) -> Option<usize> {
        if window.is_null() {
            return None;
        }
        // SAFETY: the caller borrows Window during paint, and the locator
        // verifies both the Scene field and the operation Vec header.
        let (capacity, length) = unsafe {
            let header = window.add(self.next_scene + self.operations).cast::<usize>();
            (header.read_unaligned(), header.add(2).read_unaligned())
        };
        (length <= capacity && capacity <= isize::MAX as usize / self.operation_size).then_some(length)
    }

    #[cfg(test)]
    unsafe fn appended(&self, window: *const u8, start: usize) -> Option<Range<usize>> {
        // SAFETY: this is the same Window and paint frame as the initial cursor.
        let end = unsafe { self.paint_cursor(window)? };
        (start <= end).then_some(start..end)
    }
}

fn x64_window_scene(image: &Image, start: usize, replay: usize) -> Option<(usize, usize)> {
    let code = x64_function(image, start)?;
    let (args, _) = locate::abi(image);
    let mut calls = code
        .iter()
        .enumerate()
        .filter(|(_, ins)| locate::call_target(image, ins) == Some(replay));
    let (call, _) = calls.next()?;
    if calls.next().is_some() {
        return None;
    }
    let setup = &code[call.checked_sub(2)?..call];
    let saved = |index, argument| {
        let ins: &Instruction = setup.get(index)?;
        (ins.mnemonic() == Mnemonic::Mov && ins.op0_register() == argument && ins.op1_kind() == OpKind::Register)
            .then(|| ins.op1_register())
    };
    let next = saved(0, args[0])?;
    let previous = saved(1, args[3])?;
    let mut prefix = code[..call - 2].iter().rev().take(44);
    let next_address = prefix.clone().find(|ins| {
        ins.mnemonic() == Mnemonic::Lea && ins.op0_register() == next && ins.memory_index() == iced_x86::Register::None
    })?;
    let window = next_address.memory_base();
    let offset = next_address.memory_displacement64() as usize;
    let previous_address = prefix.find(|ins| {
        ins.op0_register() == previous
            && ((ins.mnemonic() == Mnemonic::Lea
                && ins.memory_base() == window
                && ins.memory_index() == iced_x86::Register::None)
                || (ins.mnemonic() == Mnemonic::Add
                    && window == previous
                    && matches!(ins.op1_kind(), OpKind::Immediate8to64 | OpKind::Immediate32to64)))
    })?;
    let rendered = if previous_address.mnemonic() == Mnemonic::Lea {
        previous_address.memory_displacement64() as usize
    } else {
        previous_address.immediate(1) as usize
    };
    (offset > rendered && previous_address.ip() != next_address.ip()).then_some((offset, rendered))
}

fn arm64_window_scene(image: &Image, start: usize, end: usize, replay: usize) -> Option<(usize, usize)> {
    let code = locate::decode_arm64(image, start, end.checked_sub(start)?).ok()?;
    let mut scenes = code.windows(3).enumerate().filter_map(|(index, pair)| {
        let [
            (_, add),
            (
                _,
                Ins::Add {
                    rd: 3,
                    rn: previous,
                    imm: rendered,
                    flags: false,
                },
            ),
            (pc, Ins::Bl(target)),
        ] = *pair
        else {
            return None;
        };
        if locate::unwrap_arm64_call(image, pc, target) != Some(replay) {
            return None;
        }
        let next = match add {
            Ins::Add {
                rd: 0,
                rn,
                imm,
                flags: false,
            } if rn == previous => usize::try_from(imm).ok()?,
            Ins::AddReg {
                rd: 0,
                rn,
                rm,
                sub: false,
                flags: false,
                extended: false,
            } if rn == previous => code[..index].iter().rev().take(24).find_map(|&(_, ins)| match ins {
                Ins::Mov { rd, imm } if rd == rm => usize::try_from(imm).ok(),
                _ => None,
            })?,
            _ => return None,
        };
        let rendered = usize::try_from(rendered).ok()?;
        (next > rendered).then_some((next, rendered))
    });
    scenes.next().filter(|_| scenes.next().is_none())
}

fn compact_operations(image: &Image, entry: usize) -> Option<(usize, usize)> {
    let mut layouts = BTreeSet::new();
    if image.arm64 {
        let (_, end) = image.function_bounds(entry)?;
        let body = locate::decode_arm64(image, entry, end - entry).ok()?;
        for (i, tail) in body.windows(4).enumerate() {
            let [
                (
                    _,
                    Ins::Add {
                        rd,
                        rn,
                        imm: 1,
                        flags: false,
                    },
                ),
                (
                    _,
                    Ins::Store {
                        rt,
                        rn: scene,
                        offset: length,
                        size: 8,
                        simd: false,
                        ..
                    },
                ),
                (_, Ins::Add { imm: decrement, .. }),
                (_, Ins::Add { imm: stride, .. }),
            ] = *tail
            else {
                continue;
            };
            if rd != rn || rt != rd || stride < 16 || stride % 16 != 0 || decrement != -stride {
                continue;
            }
            let prefix = &body[i.saturating_sub(32)..i];
            let Some((at, data)) = prefix.iter().enumerate().rev().find_map(|(at, &(_, ins))| match ins {
                Ins::Load {
                    rt,
                    rn,
                    offset,
                    size: 8,
                    simd: false,
                    ..
                } if rn == scene && offset + 8 == length => Some((at, rt)),
                _ => None,
            }) else {
                continue;
            };
            let stores: BTreeSet<_> = prefix[at + 1..]
                .iter()
                .filter_map(|&(_, ins)| match ins {
                    Ins::Store {
                        rn,
                        offset,
                        size: 16,
                        simd: true,
                        ..
                    } if rn == data => Some(offset),
                    _ => None,
                })
                .collect();
            if stores.iter().copied().eq((0..stride).step_by(16)) {
                layouts.insert((usize::try_from(length - 16).ok()?, stride as usize));
            }
        }
    } else {
        let body = x64_function(image, entry)?;
        let ([out, _, size, ..], _) = locate::abi(image);
        for window in body.windows(7) {
            let [pointer, copy_size, _, call, increment, length, step] = window else {
                continue;
            };
            if pointer.mnemonic() != Mnemonic::Add
                || pointer.op0_register() != out
                || pointer.op1_kind() != OpKind::Memory
                || copy_size.mnemonic() != Mnemonic::Mov
                || copy_size.op0_register().full_register() != size
                || copy_size.op1_kind() != OpKind::Immediate32
                || call.mnemonic() != Mnemonic::Call
                || increment.mnemonic() != Mnemonic::Inc
                || length.mnemonic() != Mnemonic::Mov
                || length.op0_kind() != OpKind::Memory
                || length.memory_base() != pointer.memory_base()
                || length.memory_displacement64() != pointer.memory_displacement64().checked_add(8)?
                || length.op1_register() != increment.op0_register()
                || step.mnemonic() != Mnemonic::Add
                || step.op1_kind() != OpKind::Immediate32to64
                || step.immediate32to64() != -i64::from(copy_size.immediate32())
            {
                continue;
            }
            layouts.insert((
                (pointer.memory_displacement64() as usize).checked_sub(8)?,
                copy_size.immediate32() as usize,
            ));
        }
    }
    let layout = layouts.pop_first()?;
    (layouts.is_empty() && layout.1 == 160).then_some(layout)
}

fn x64_operations(image: &Image, entry: usize) -> Option<(usize, usize)> {
    let body = x64_function(image, entry)?;
    let ([_, start, end, previous_scene], _) = locate::abi(image);
    let length_load = body.iter().take(40).find(|ins| {
        ins.mnemonic() == Mnemonic::Mov
            && ins.op1_kind() == OpKind::Memory
            && ins.memory_base() == previous_scene
            && ins.memory_size().size() == size_of::<usize>()
    })?;
    let length = length_load.memory_displacement64() as usize;
    // Each range endpoint stays in its argument register or a copy of it.
    let held = |arg| {
        let copy = body.iter().take(32).find_map(|ins| {
            (ins.mnemonic() == Mnemonic::Mov && ins.op0_register().is_gpr64() && ins.op1_register() == arg)
                .then_some(ins.op0_register())
        });
        move |register| register == arg || Some(register) == copy
    };
    let (is_start, is_end) = (held(start), held(end));
    let size = length_load.op0_register();
    if !body.windows(4).take(38).any(|ops| {
        let [ordered, after_end, bounded, before_end] = ops else {
            return false;
        };
        ordered.mnemonic() == Mnemonic::Cmp
            && is_start(ordered.op0_register())
            && is_end(ordered.op1_register())
            && after_end.mnemonic() == Mnemonic::Ja
            && bounded.mnemonic() == Mnemonic::Cmp
            && bounded.op0_register() == size
            && is_end(bounded.op1_register())
            && before_end.mnemonic() == Mnemonic::Jb
            && before_end.near_branch_target() == after_end.near_branch_target()
    }) {
        return None;
    }
    let pointer = length.checked_sub(size_of::<usize>())?;
    if !body.iter().take(48).any(|ins| {
        ins.mnemonic() == Mnemonic::Mov
            && ins.op1_kind() == OpKind::Memory
            && ins.memory_displacement64() as usize == pointer
            && ins.memory_size().size() == size_of::<usize>()
    }) {
        return None;
    }
    // The two range endpoints are scaled by the record size before the loop.
    let mut shifts = body.iter().take(56).filter(|ins| ins.mnemonic() == Mnemonic::Shl);
    let first = shifts.next()?;
    let second = shifts.next()?;
    let ends = |one: &Instruction, other: &Instruction| is_start(one.op0_register()) && is_end(other.op0_register());
    if !(ends(first, second) || ends(second, first))
        || first.op1_kind() != OpKind::Immediate8
        || second.op1_kind() != OpKind::Immediate8
        || first.immediate8() != second.immediate8()
    {
        return None;
    }
    let stride = 1usize.checked_shl(u32::from(first.immediate8()))?;
    has_x64_step(&body, stride).then(|| (pointer - size_of::<usize>(), stride))
}

fn has_x64_step(body: &[iced_x86::Instruction], stride: usize) -> bool {
    body.iter().any(|ins| {
        ins.mnemonic() == Mnemonic::Add
            && ins.op0_kind() == OpKind::Register
            && ins.op1_kind() == OpKind::Immediate32to64
            && ins.immediate32to64() == stride as i64
    })
}

fn arm64_operations(image: &Image, entry: usize, end: usize) -> Option<(usize, usize)> {
    let body = locate::decode_arm64(image, entry, end.checked_sub(entry)?).ok()?;
    if !body.windows(5).take(24).any(|ops| {
        matches!(ops, [
            (_, Ins::Load { rt, rn: 3, size: 8, simd: false, .. }),
            (_, Ins::AddReg { rd: 31, rn: 2, rm: 1, sub: true, flags: true, .. }),
            (_, Ins::BCond { cond: 3, target: reversed }),
            (_, Ins::AddReg { rd: 31, rn: 2, rm: count, sub: true, flags: true, .. }),
            (_, Ins::BCond { cond: 8, target: past_end }),
        ] | [
            (_, Ins::Load { rt, rn: 3, size: 8, simd: false, .. }),
            (_, Ins::AddReg { rd: 31, rn: 1, rm: 2, sub: true, flags: true, .. }),
            (_, Ins::BCond { cond: 8, target: reversed }),
            (_, Ins::AddReg { rd: 31, rn: count, rm: 2, sub: true, flags: true, .. }),
            (_, Ins::BCond { cond: 3, target: past_end }),
        ] if rt == count && reversed == past_end)
    }) {
        return None;
    }
    let mut fields = body.iter().take(32).filter_map(|(_, ins)| match ins {
        Ins::Load {
            rn: 3,
            offset,
            size: 8,
            simd: false,
            ..
        } => usize::try_from(*offset).ok(),
        _ => None,
    });
    let length = fields.next()?;
    let pointer = fields.next()?;
    if length.checked_sub(pointer)? != size_of::<usize>() {
        return None;
    }
    // Replay advances the source cursor, then reads the next enum tag.
    let mut steps = BTreeSet::new();
    for (at, &(_, ins)) in body.iter().enumerate() {
        match (ins, body.get(at + 1..at + 3)) {
            (
                Ins::MovReg { rd: cursor, rm: start },
                Some(
                    &[
                        (
                            _,
                            Ins::Add {
                                rd,
                                rn,
                                imm,
                                flags: false,
                            },
                        ),
                        (
                            _,
                            Ins::Load {
                                rn: tag_base,
                                offset: 0,
                                size: 8,
                                simd: false,
                                ..
                            },
                        ),
                    ],
                ),
            ) if cursor == tag_base && rd == start && rn == start => {
                steps.extend(usize::try_from(imm));
            }
            (
                Ins::Add {
                    rd,
                    rn,
                    imm,
                    flags: false,
                },
                _,
            ) if rd == rn
                && body.iter().skip(at + 1).take(4).any(
                    |&(_, next)| matches!(next, Ins::LoadIndexed { rn: base, size: 8, simd: false, .. } if base == rd),
                ) =>
            {
                steps.extend(usize::try_from(imm));
            }
            _ => {}
        }
    }
    let stride = steps.pop_first()?;
    steps.is_empty().then(|| (pointer - size_of::<usize>(), stride))
}

#[test]
fn surface_transform_locates_the_native_scene_replay_and_paint_records() {
    use crate::utils::pins::{Offset, Pins, Size};
    for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
            continue;
        };
        let replay = Replay::locate(&image).unwrap_or_else(|| panic!("{variable}: scene replay was not resolved"));
        assert_eq!(image.function_start(replay.entry), Some(replay.entry));
        let mut pins = Pins::open(&image, "surface.scene");
        pins.address("replay", replay.entry);
        pins.address("reuse_paint", replay.window_reuse);
        pins.pin("operations_offset", Offset(replay.operations));
        pins.pin("operation_size", Size(replay.operation_size));
        pins.pin("rendered_scene_offset", Offset(replay.rendered_scene));
        pins.pin("next_scene_offset", Offset(replay.next_scene));
        let step = replay.next_scene - replay.rendered_scene;
        assert!(
            super::surface_cache_accesses::Accesses::paint(&image, replay.window_reuse, step).is_some(),
            "{variable}: native paint access log was not resolved",
        );
        if let Err(error) = crate::utils::arguments::forwards(&image, replay.window_reuse, 2) {
            panic!("{variable}: {}", error.describe("Window::reuse_paint"));
        }
        let header = (replay.next_scene + replay.operations) / size_of::<usize>();
        let mut window = vec![0usize; header + 3];
        window[header] = 10;
        window[header + 2] = 2;
        let raw = window.as_mut_ptr();
        // SAFETY: the synthetic Window has the validated header and is exclusively owned.
        let start = unsafe { replay.paint_cursor(raw.cast()) }.unwrap();
        window[header + 2] = 5;
        assert_eq!(unsafe { replay.appended(raw.cast(), start) }, Some(2..5));
        window[header + 2] = 11;
        assert_eq!(unsafe { replay.appended(raw.cast(), start) }, None);
    }
}

// GPUI's native matrices are row-major and operate in physical pixels.
// A CSS offset is resolved in logical pixels, so only its translation
// needs the window's device scale before composing with a sprite matrix.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
struct NativeMatrix {
    rotation_scale: [[f32; 2]; 2],
    translation: [f32; 2],
}

impl NativeMatrix {
    fn after(self, transform: super::surface_transform::Affine, device_scale: f32) -> Option<Self> {
        if !device_scale.is_finite() || device_scale <= 0.0 {
            return None;
        }
        let rotation_scale = std::array::from_fn(|axis| self.rotation_scale[axis].map(|v| v * transform.scale[axis]));
        let translation = std::array::from_fn(|axis| {
            self.translation[axis].mul_add(transform.scale[axis], transform.offset[axis] * device_scale)
        });
        rotation_scale
            .iter()
            .flatten()
            .copied()
            .chain(translation)
            .all(f32::is_finite)
            .then_some(Self {
                rotation_scale,
                translation,
            })
    }
}

#[cfg(test)]
fn clipped_bounds(
    transform: super::surface_transform::Affine,
    logical_bounds: [f32; 4],
    local_clip: Option<[f32; 4]>,
    ancestor_clip: [f32; 4],
) -> Option<[f32; 4]> {
    let bounds = transform.bounds(logical_bounds)?;
    let bounds = if let Some(clip) = local_clip {
        intersect(bounds, transform.bounds(clip)?)?
    } else {
        bounds
    };
    // An ancestor clip already lives in the destination coordinate space.
    intersect(bounds, ancestor_clip)
}

#[cfg(test)]
fn intersect(a: [f32; 4], b: [f32; 4]) -> Option<[f32; 4]> {
    if !a.into_iter().chain(b).all(f32::is_finite) {
        return None;
    }
    let x = a[0].max(b[0]);
    let y = a[1].max(b[1]);
    let width = (a[0] + a[2]).min(b[0] + b[2]) - x;
    let height = (a[1] + a[3]).min(b[1] + b[3]) - y;
    (width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0).then_some([x, y, width, height])
}

#[test]
fn surface_transform_matches_native_sprite_and_hitbox_geometry() {
    use super::surface_transform::{Transform, origin};
    let authored = Transform::parse("translateY(-50%) scaleX(.5)").unwrap();
    let right = origin("right center").unwrap();
    let transform = authored.at([100.0, 20.0, 40.0, 12.0], right).unwrap();

    // A native sprite that already has a quarter-turn keeps that rotation.
    let sprite = NativeMatrix {
        rotation_scale: [[0.0, -1.0], [1.0, 0.0]],
        translation: [4.0, 10.0],
    };
    let expected = NativeMatrix {
        rotation_scale: [[0.0, -0.5], [1.0, 0.0]],
        translation: [142.0, -2.0],
    };
    assert_eq!(sprite.after(transform, 2.0), Some(expected));
    assert_eq!(sprite.after(transform, 0.0), None);

    let child = [108.0, 22.0, 24.0, 8.0];
    let child_clip = [114.0, 22.0, 18.0, 7.0];
    let viewport = [130.0, 15.0, 50.0, 25.0];
    assert_eq!(
        clipped_bounds(transform, child, Some(child_clip), viewport),
        Some([130.0, 16.0, 6.0, 7.0])
    );
    assert_eq!(
        clipped_bounds(transform, child, None, viewport),
        Some([130.0, 16.0, 6.0, 8.0])
    );

    let collapsed = Transform::parse("translateY(-50%) scaleX(0)")
        .unwrap()
        .at([100.0, 20.0, 40.0, 12.0], right)
        .unwrap();
    assert_eq!(clipped_bounds(collapsed, child, None, viewport), None);
}
