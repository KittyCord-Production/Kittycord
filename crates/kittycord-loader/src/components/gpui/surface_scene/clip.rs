use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use std::collections::BTreeSet;

use super::{Image, locate, x64_function};
use crate::utils::arm64::{Addressing, Ins};

const RECTANGLE: usize = size_of::<[f32; 4]>();

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::components::gpui) struct MaskStack {
    pointer: usize,
    viewport: usize,
}

impl MaskStack {
    pub(in crate::components::gpui) fn pointer(self) -> usize {
        self.pointer
    }

    pub(super) unsafe fn viewport_size(self, window: usize) -> Option<[f32; 2]> {
        // SAFETY: the caller borrows the live Window and locate verified the viewport field.
        let size = unsafe { ((window + self.viewport) as *const [f32; 2]).read_unaligned() };
        size.iter()
            .all(|value| value.is_finite() && *value > 0.0)
            .then_some(size)
    }

    pub(in crate::components::gpui) fn resolve(image: &Image) -> Option<Self> {
        let roots = image
            .find("window root".as_bytes())
            .into_iter()
            .flat_map(|label| image.lea_refs(label))
            .filter_map(|reference| image.function_start(reference));
        let windows = ["gpui-pre/src/window.rs", "gpui/src/window.rs"]
            .into_iter()
            .flat_map(|file| image.functions_in_file(file.as_bytes()))
            .map(|(start, _)| start);
        let mut entries = BTreeSet::new();
        for entry in roots.chain(windows) {
            entries.insert(entry);
            entries.extend(image.callees(entry, crate::utils::image::Callees::CALLS));
        }
        let mut masks = BTreeSet::new();
        for entry in entries {
            if image.arm64 {
                let Some((start, end)) = image.function_bounds(entry) else {
                    continue;
                };
                let Ok(body) = locate::decode_arm64(image, start, end - start) else {
                    continue;
                };
                masks.extend(arm_masks(image, &body));
            } else if let Some(body) = x64_function(image, entry) {
                masks.extend(x64_masks(&body));
            }
        }
        let mask = masks.pop_first()?;
        masks.is_empty().then_some(mask)
    }

    pub(in crate::components::gpui) unsafe fn current_with_depth(self, window: usize) -> Option<(usize, [f32; 4])> {
        // SAFETY: the caller still borrows Window for prepaint or paint.
        let stack = unsafe { self.stack(window) };
        let len = stack.len;
        if len == 0 {
            // SAFETY: the same native Window owns the viewport field.
            let [width, height] = unsafe { self.viewport_size(window) }?;
            return Some((0, [0.0, 0.0, width, height]));
        }
        // SAFETY: top validates the live native vector before yielding a slot.
        let mask = unsafe { stack.top()?.read_unaligned() };
        mask.into_iter().all(f32::is_finite).then_some((len, mask))
    }

    unsafe fn stack(self, window: usize) -> NativeStack {
        // SAFETY: locate verified this Window field and the caller borrows it.
        unsafe { self.header(window).read_unaligned() }
    }

    fn header(self, window: usize) -> *const NativeStack {
        (window + self.pointer - size_of::<usize>()) as *const NativeStack
    }

    pub(super) unsafe fn use_viewport(self, window: usize, clip: Option<[f32; 4]>) -> Option<ViewportScope> {
        // SAFETY: this phase borrows Window until the returned scope is dropped.
        let [width, height] = unsafe { self.viewport_size(window) }?;
        let header = self.header(window);
        let stack = unsafe { header.read_unaligned() };
        let bounds = if let Some([left, top, clip_width, clip_height]) = clip {
            let x = left.clamp(0.0, width);
            let y = top.clamp(0.0, height);
            [
                x,
                y,
                (left + clip_width).clamp(x, width) - x,
                (top + clip_height).clamp(y, height) - y,
            ]
        } else {
            [0.0, 0.0, width, height]
        };
        if let Some(top) = stack.top() {
            // SAFETY: top is initialized. Descendants can still intersect this clip.
            let previous = unsafe { top.replace(bounds) };
            return Some(ViewportScope {
                header,
                depth: stack.len,
                previous: Some(previous),
            });
        }
        if clip.is_some() && stack.len == 0 && stack.valid_storage() && stack.capacity != 0 {
            // A deferred layer can start without a pushed mask. Use the spare slot
            // already allocated by GPUI and remove it when this layer finishes.
            unsafe {
                stack.data.write(bounds);
                std::ptr::addr_of_mut!((*header.cast_mut()).len).write(1);
            }
            return Some(ViewportScope {
                header,
                depth: 1,
                previous: None,
            });
        }
        None
    }
}

#[repr(C)]
struct NativeStack {
    capacity: usize,
    data: *mut [f32; 4],
    len: usize,
}

impl NativeStack {
    fn valid_storage(&self) -> bool {
        self.len <= self.capacity
            && self.capacity <= isize::MAX as usize / RECTANGLE
            && !self.data.is_null()
            && self.data.is_aligned()
    }

    fn top(&self) -> Option<*mut [f32; 4]> {
        if self.len == 0 || !self.valid_storage() {
            return None;
        }
        // SAFETY: the checked length and capacity establish an initialized slot.
        Some(unsafe { self.data.add(self.len - 1) })
    }
}

pub(in crate::components::gpui) struct ViewportScope {
    header: *const NativeStack,
    depth: usize,
    previous: Option<[f32; 4]>,
}

impl Drop for ViewportScope {
    fn drop(&mut self) {
        // SAFETY: the native phase still owns Window. Re-read its vector
        // because drawing a descendant can move the backing allocation.
        let stack = unsafe { self.header.read_unaligned() };
        if stack.len == self.depth
            && let Some(top) = stack.top()
        {
            // SAFETY: this is the same live stack entry after descendant drawing.
            unsafe {
                if let Some(previous) = self.previous {
                    top.write(previous);
                } else {
                    std::ptr::addr_of_mut!((*self.header.cast_mut()).len).write(0);
                }
            }
        }
    }
}

fn x64_masks(code: &[Instruction]) -> impl Iterator<Item = MaskStack> + '_ {
    code.windows(4).enumerate().filter_map(|(at, ops)| {
        let [length, test, empty, pointer] = ops else {
            return None;
        };
        let window = pointer.memory_base();
        let data = pointer.op0_register();
        let count = length.op0_register();
        let offset = pointer.memory_displacement64() as usize;
        if length.mnemonic() != Mnemonic::Mov
            || pointer.mnemonic() != Mnemonic::Mov
            || length.op1_kind() != OpKind::Memory
            || pointer.op1_kind() != OpKind::Memory
            || length.memory_index() != Register::None
            || pointer.memory_index() != Register::None
            || length.memory_size().size() != 8
            || pointer.memory_size().size() != 8
            || length.memory_displacement64() as usize != offset.checked_add(8)?
            || test.mnemonic() != Mnemonic::Test
            || test.op0_register() != count
            || test.op1_register() != count
            || empty.mnemonic() != Mnemonic::Je
        {
            return None;
        }
        let tail = code.get(at + 4..)?;
        let (index, cursor) = tail.iter().take(3).enumerate().find_map(|(index, ins)| {
            let reg = ins.op0_register();
            if ins.mnemonic() != Mnemonic::Shl || ins.op1_kind() != OpKind::Immediate8 || ins.immediate8() != 4 {
                return None;
            }
            (reg == count
                || (index == 1
                    && tail[0].mnemonic() == Mnemonic::Mov
                    && tail[0].op0_register() == reg
                    && tail[0].op1_register() == count))
                .then_some((index, reg))
        })?;
        let origin = tail.get(index + 1)?;
        if !matches!(origin.mnemonic(), Mnemonic::Movq | Mnemonic::Movsd)
            || origin.op1_kind() != OpKind::Memory
            || origin.memory_base() != data
            || origin.memory_index() != cursor
            || origin.memory_index_scale() != 1
            || origin.memory_displacement64() as i64 != -(RECTANGLE as i64)
        {
            return None;
        }
        let fallback = code.iter().position(|ins| ins.ip() == empty.near_branch_target())?;
        let viewport = code.get(fallback..fallback + 4)?.windows(2).find_map(|ops| {
            let [x, y] = ops else { return None };
            let x_offset = x.memory_displacement64() as usize;
            (x.mnemonic() == Mnemonic::Lea
                && y.mnemonic() == Mnemonic::Lea
                && x.memory_base() == window
                && y.memory_base() == window
                && x.memory_index() == Register::None
                && y.memory_index() == Register::None
                && x_offset.checked_add(4) == Some(y.memory_displacement64() as usize))
            .then_some(x_offset)
        })?;
        Some(MaskStack {
            pointer: offset,
            viewport,
        })
    })
}

// The top mask is read past an emptiness check, either load first. An empty
// stack falls back to the viewport size, two adjacent Window floats.
fn arm_masks<'a>(image: &'a Image, code: &'a [(usize, Ins)]) -> impl Iterator<Item = MaskStack> + 'a {
    code.iter().enumerate().filter_map(|(at, &(pc, op))| {
        let Ins::AddReg {
            rd: address,
            rn: data,
            rm: count,
            sub: false,
            flags: false,
            extended: false,
        } = op
        else {
            return None;
        };
        let word = u32::from_le_bytes(image.read(pc, 4)?.try_into().ok()?);
        if (word >> 10) & 63 != 4 {
            return None;
        }
        let setup = &code[at.saturating_sub(6)..at];
        let field = |register| {
            setup.iter().rev().find_map(|&(_, ins)| match ins {
                Ins::Load {
                    rt,
                    rn,
                    offset,
                    size: 8,
                    mode: Addressing::Offset,
                    simd: false,
                } if rt == register => Some((rn, offset)),
                _ => None,
            })
        };
        let ((window, pointer), (base, len)) = (field(data)?, field(count)?);
        let empty = setup.iter().find_map(|&(_, ins)| match ins {
            Ins::Cbz {
                rt,
                nonzero: false,
                target,
            } if rt == count => Some(target),
            _ => None,
        })?;
        let copied = |from, to| {
            code[..at]
                .iter()
                .any(|&(_, ins)| ins == Ins::MovReg { rd: to, rm: from })
        };
        if !(window == base || copied(window, base) || copied(base, window)) || pointer.checked_add(8) != Some(len) {
            return None;
        }
        if !code[at + 1..].iter().take(5).any(|&(_, op)| {
            matches!(op,
            Ins::Load { rn, offset: -16, size: 8, mode: Addressing::Offset, simd: true, .. } if rn == address)
        }) {
            return None;
        }
        let fallback = code.binary_search_by_key(&empty, |(pc, _)| *pc).ok()?;
        let mut base = window;
        let mut page = 0;
        let mut fields = Vec::new();
        for ops in code[fallback..].windows(2).take(8) {
            match (ops[0].1, ops[1].1) {
                (
                    Ins::Mov { rd: offset, imm },
                    Ins::AddReg {
                        rd, rn, rm, sub: false, ..
                    },
                ) if rn == window && rm == offset && rd == offset => fields.push(i64::try_from(imm).ok()?),
                (
                    Ins::Add {
                        rd,
                        rn,
                        imm,
                        flags: false,
                    },
                    _,
                ) if rn == window && imm >= 4096 && imm % 4096 == 0 => {
                    base = rd;
                    page = imm;
                }
                (
                    Ins::Add {
                        rn, imm, flags: false, ..
                    },
                    _,
                ) if rn == base => fields.push(page + imm),
                _ => {}
            }
        }
        let viewport = *fields.iter().find(|&&x| fields.contains(&(x + 4)))?;
        Some(MaskStack {
            pointer: usize::try_from(pointer).ok()?,
            viewport: usize::try_from(viewport).ok()?,
        })
    })
}

#[derive(Clone, Copy)]
pub(in crate::components::gpui) struct ClipBoundary {
    source: [f32; 4],
    destination: [f32; 4],
}

impl ClipBoundary {
    pub(in crate::components::gpui) fn fixed(bounds: [f32; 4]) -> Self {
        Self {
            source: bounds,
            destination: bounds,
        }
    }

    pub(super) fn through(
        self,
        clip: [f32; 4],
        transform: super::super::surface_transform::Affine,
        raw: Option<[f32; 4]>,
    ) -> Self {
        let exact = raw.and_then(|raw| self.project_raw(raw, clip, transform, f32::EPSILON));
        Self {
            source: clip,
            destination: exact
                .or_else(|| self.project(clip, transform, f32::EPSILON))
                .unwrap_or(clip),
        }
    }

    pub(in crate::components::gpui) fn project_raw(
        self,
        raw: [f32; 4],
        effective: [f32; 4],
        transform: super::super::surface_transform::Affine,
        tolerance: f32,
    ) -> Option<[f32; 4]> {
        if raw[2] < 0.0 || raw[3] < 0.0 || raw.into_iter().chain(effective).any(|value| !value.is_finite()) {
            return None;
        }
        let logical_clip = intersection(raw, self.source);
        if logical_clip
            .into_iter()
            .zip(effective)
            .any(|(expected, actual)| (expected - actual).abs() > tolerance)
        {
            return None;
        }
        Some(intersection(transform.bounds(raw)?, self.destination))
    }

    pub(super) fn source(self) -> [f32; 4] {
        self.source
    }

    pub(super) fn physical(self, scale: f32) -> Self {
        Self {
            source: self.source.map(|value| value * scale),
            destination: self.destination.map(|value| value * scale),
        }
    }

    pub(in crate::components::gpui) fn project(
        self,
        clip: [f32; 4],
        transform: super::super::surface_transform::Affine,
        tolerance: f32,
    ) -> Option<[f32; 4]> {
        let transformed = transform.bounds(clip)?;
        let mut result = clip;
        for axis in 0..2 {
            let source_start = self.source[axis];
            let source_end = source_start + self.source[axis + 2];
            let dest_start = self.destination[axis];
            let dest_end = dest_start + self.destination[axis + 2];
            let start = clip[axis];
            let end = start + clip[axis + 2];
            let mapped_start = transformed[axis];
            let mapped_end = mapped_start + transformed[axis + 2];
            let starts_at_ancestor = (start - source_start).abs() <= tolerance;
            let ends_at_ancestor = (end - source_end).abs() <= tolerance;
            let local_start = start > source_start + tolerance;
            let local_end = end < source_end - tolerance;

            let scale = transform.scale[axis];
            let margin = scale.abs() * tolerance;
            // A clipped edge can move farther outside the ancestor. In that
            // case the ancestor still supplies that edge, and the known local
            // edge can move even though the original rectangle was truncated.
            let start_stays_clipped = if scale >= 0.0 {
                mapped_start + margin <= dest_start
            } else {
                mapped_end - margin >= dest_end
            };
            let end_stays_clipped = if scale >= 0.0 {
                mapped_end - margin >= dest_end
            } else {
                mapped_start + margin <= dest_start
            };
            let (left, right) = if starts_at_ancestor && ends_at_ancestor {
                (dest_start, dest_end)
            } else if (local_start && local_end)
                || (starts_at_ancestor && local_end && start_stays_clipped)
                || (local_start && ends_at_ancestor && end_stays_clipped)
            {
                (mapped_start, mapped_end)
            } else {
                (start, end)
            };
            result[axis] = left.max(dest_start);
            result[axis + 2] = (right.min(dest_end) - result[axis]).max(0.0);
        }
        result.into_iter().all(f32::is_finite).then_some(result)
    }
}

fn intersection(first: [f32; 4], second: [f32; 4]) -> [f32; 4] {
    let mut result = first;
    for axis in 0..2 {
        let end = (first[axis] + first[axis + 2]).min(second[axis] + second[axis + 2]);
        result[axis] = first[axis].max(second[axis]);
        result[axis + 2] = (end - result[axis]).max(0.0);
    }
    result
}

#[test]
fn surface_transform_projects_a_raw_overflow_edge_that_moves_back_inside_the_viewport() {
    use super::super::surface_transform::Affine;
    let boundary = ClipBoundary::fixed([0.0, 0.0, 100.0, 80.0]);
    let transform = Affine {
        scale: [-1.0, 1.0],
        offset: [50.0, 0.0],
    };
    let raw = [-10.0, 10.0, 50.0, 30.0];
    assert_eq!(
        boundary.project_raw(raw, [0.0, 10.0, 40.0, 30.0], transform, 0.0),
        Some([10.0, 10.0, 50.0, 30.0]),
    );
    assert_eq!(boundary.project_raw(raw, [0.0, 10.0, 20.0, 30.0], transform, 0.0), None);
}

#[test]
fn surface_transform_projects_local_clip_and_keeps_the_viewport_fixed() {
    use super::super::surface_transform::Affine;
    let viewport = [0.0, 0.0, 100.0, 80.0];
    let boundary = ClipBoundary::fixed(viewport);
    let scale = Affine {
        scale: [-0.5, 1.0],
        offset: [80.0, 0.0],
    };
    assert_eq!(boundary.project(viewport, scale, 0.0), Some(viewport));
    assert_eq!(
        boundary.project([20.0, 0.0, 40.0, 80.0], scale, 0.0),
        Some([50.0, 0.0, 20.0, 80.0])
    );
    assert_eq!(
        boundary.project([0.0, 12.0, 40.0, 20.0], scale, 0.0),
        Some([0.0, 12.0, 40.0, 20.0])
    );
    let child = boundary.through([20.0, 0.0, 40.0, 80.0], scale, None);
    assert_eq!(
        child.project([20.0, 0.0, 40.0, 80.0], scale, 0.0),
        Some([50.0, 0.0, 20.0, 80.0])
    );
}

#[test]
fn surface_transform_moves_the_known_edge_when_the_other_edge_stays_clipped() {
    use super::super::surface_transform::Affine;

    let viewport = [0.0, 0.0, 100.0, 80.0];
    let boundary = ClipBoundary::fixed(viewport);
    let left_clip = [0.0, 0.0, 40.0, 80.0];
    let right_clip = [60.0, 0.0, 40.0, 80.0];
    for (clip, scale, offset, expected) in [
        (left_clip, 1.0, -10.0, [0.0, 0.0, 30.0, 80.0]),
        (right_clip, 1.0, 10.0, [70.0, 0.0, 30.0, 80.0]),
        (left_clip, -0.5, 110.0, [90.0, 0.0, 10.0, 80.0]),
        (right_clip, -0.5, 49.0, [0.0, 0.0, 19.0, 80.0]),
    ] {
        let transform = Affine {
            scale: [scale, 1.0],
            offset: [offset, 0.0],
        };
        assert_eq!(boundary.project(clip, transform, 1.0), Some(expected));
    }
}

#[test]
fn surface_fixed_clip_restores_the_parent_after_the_native_stack_moves() {
    #[repr(C)]
    struct Window {
        masks: NativeStack,
        viewport: [f32; 2],
    }

    let parent = [7.0, 8.0, 10.0, 13.0];
    let viewport = [0.0, 0.0, 100.0, 200.0];
    let overflow = [20.0, 30.0, 40.0, 50.0];
    let mut inline = [parent];
    let mut window = Window {
        masks: NativeStack {
            capacity: inline.len(),
            data: inline.as_mut_ptr(),
            len: 1,
        },
        viewport: [100.0, 200.0],
    };
    let masks = MaskStack {
        pointer: size_of::<usize>(),
        viewport: size_of::<NativeStack>(),
    };
    let raw = std::ptr::addr_of_mut!(window) as usize;
    let scope = unsafe { masks.use_viewport(raw, None) }.unwrap();
    assert_eq!(unsafe { masks.current_with_depth(raw) }, Some((1, viewport)));

    // Simulate native overflow and reallocation during descendant drawing.
    let mut grown = vec![inline[0], overflow];
    let header = std::ptr::addr_of_mut!(window.masks);
    // SAFETY: the synthetic Window and its backing buffer outlive this scope.
    unsafe {
        header.write(NativeStack {
            capacity: grown.len(),
            data: grown.as_mut_ptr(),
            len: 2,
        })
    };
    assert_eq!(unsafe { masks.current_with_depth(raw) }, Some((2, overflow)));
    // SAFETY: native paint pops its own frame before returning.
    unsafe { (*header).len -= 1 };
    drop(scope);

    assert_eq!(unsafe { masks.current_with_depth(raw) }, Some((1, parent)));
    assert_eq!(grown, [parent, overflow]);

    // A deferred paint starts at depth zero but can retain native storage.
    unsafe { (*header).len = 0 };
    let scope = unsafe { masks.use_viewport(raw, Some([90.0, 185.0, 25.0, 30.0])) }.unwrap();
    assert_eq!(
        unsafe { masks.current_with_depth(raw) },
        Some((1, [90.0, 185.0, 10.0, 15.0]))
    );
    drop(scope);
    assert_eq!(unsafe { masks.current_with_depth(raw) }, Some((0, viewport)));
}

#[test]
fn surface_transform_locates_native_content_masks_and_viewport() {
    use crate::utils::pins::{Offset, Pins};
    for fixture in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(fixture) else {
            continue;
        };
        let masks = MaskStack::resolve(&image).unwrap_or_else(|| panic!("{fixture}: content mask"));
        let mut pins = Pins::open(&image, "surface.content_mask");
        pins.pin("stack_offset", Offset(masks.pointer));
        pins.pin("viewport_offset", Offset(masks.viewport));
        let mut window = vec![0usize; masks.viewport / 8 + 1];
        let raw = window.as_mut_ptr().cast::<u8>();
        let mask = [7.0f32, 8.0, 10.0, 13.0];
        unsafe {
            raw.add(masks.viewport)
                .cast::<[f32; 2]>()
                .write_unaligned([100.0, 200.0]);
        }
        assert_eq!(
            unsafe { masks.current_with_depth(raw as usize) },
            Some((0, [0.0, 0.0, 100.0, 200.0]))
        );
        window[masks.pointer / 8 - 1] = 1;
        window[masks.pointer / 8] = mask.as_ptr() as usize;
        window[masks.pointer / 8 + 1] = 1;
        assert_eq!(unsafe { masks.current_with_depth(raw as usize) }, Some((1, mask)));
    }
}
