use std::collections::BTreeSet;

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::{locate, surface_resolver::x64_function};
use crate::utils::arm64::{Addressing, Ins};
use crate::utils::image::Image;

const SLOT: usize = size_of::<usize>();
const POINT: usize = size_of::<[f32; 2]>();

pub(super) struct OffsetStack {
    field: usize,
    grow: usize,
    bounds: Option<BoundsQuery>,
}

impl OffsetStack {
    pub(super) fn resolve(image: &Image, div_prepaint: usize) -> Result<Self, &'static str> {
        // Identify the offset vector through the same layout-bounds call
        // that prepaint uses to obtain the element's position and dimensions.
        let (field, bounds) = if image.arm64 {
            arm_bounds(
                image,
                &arm_body(image, div_prepaint).ok_or("GPUI Div prepaint body unavailable")?,
            )
        } else {
            x64_bounds(
                image,
                &x64_function(image, div_prepaint).ok_or("GPUI Div prepaint body unavailable")?,
            )
        }
        .ok_or("GPUI Div layout bounds unavailable")?;
        let roots: BTreeSet<_> = image
            .find("window root".as_bytes())
            .into_iter()
            .flat_map(|text| image.lea_refs(text))
            .filter_map(|reference| image.function_start(reference))
            .collect();
        let mut stacks = roots.into_iter().filter_map(|root| {
            let grow = if image.arm64 {
                arm_grow(image, &arm_body(image, root)?, field)?
            } else {
                x64_grow(image, &x64_function(image, root)?, field, locate::abi(image).0[0])?
            };
            Some(Self { field, grow, bounds })
        });
        let stack = stacks
            .next()
            .filter(|_| stacks.next().is_none())
            .ok_or("GPUI element-offset stack unavailable")?;
        crate::utils::arguments::forwards(image, stack.grow, 1)
            .map_err(|_| "GPUI element-offset grow ABI unavailable")?;
        Ok(stack)
    }

    pub(super) fn has_percentage_bounds(&self) -> bool {
        self.bounds.is_some()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Uses the live prepaint arguments and verified Drawable offsets"
    )]
    pub(super) unsafe fn for_element(
        &self,
        drawable: *const u8,
        window: usize,
        app: usize,
        interactivity: usize,
        element_id: usize,
        image: Option<&Image>,
        pointer_hits: Option<&super::surface_hover::PointerHits>,
    ) -> Option<ElementScope> {
        if window == 0 || drawable.is_null() || !super::surface_css::has_placement() {
            return None;
        }
        // SAFETY: both offsets were verified in Drawable<Div>::prepaint.
        let inter = unsafe { drawable.add(interactivity).cast::<*const u8>().read_unaligned() };
        if inter.is_null() {
            return None;
        }
        let (placement, account_indicator, indicator_fill, account_foreground, account_reveal) = unsafe {
            super::surface_identity::with_id(inter.add(element_id), image, |id, key| {
                let hovered = super::surface_css::needs_translation_hover()
                    && pointer_hits.is_some_and(|hits| {
                        super::surface_refs::hovered_on_previous_frame(window, id, key, hits.hovered_ids(window))
                    });
                let state = super::surface_css::State {
                    hovered,
                    focus_within: super::surface_refs::focus_within(window, inter as usize, id, key),
                    ..Default::default()
                };
                #[cfg(all(windows, target_arch = "x86_64"))]
                let (account_indicator, account_foreground, account_reveal) = if id == "account-row" {
                    let data = crate::plugin_api::surface_classes::data("userArea");
                    let pinned = super::surface_layers::account_foreground_available()
                        && super::surface_refs::account_popup_pinned();
                    let reveal = super::surface_hooks::account_reveal();
                    let foreground = super::surface_layers::account_foreground_available()
                        && (data.contains_key("data-vc-collapsible-ui-user-area-detached")
                            || data.contains_key("data-vc-collapsible-ui-account-reveal")
                            || pinned
                            || reveal.is_some());
                    let indicator = (data.contains_key("data-vc-collapsible-ui-user-area")
                        && !data.contains_key("data-vc-collapsible-ui-interaction-expanded")
                        && !foreground)
                        .then(super::surface_hooks::account_indicator)
                        .flatten();
                    let motion = reveal.filter(|progress| *progress != 1.0).and_then(|progress| {
                        let [left, width] = super::surface_hooks::account_indicator()?;
                        (width > 0.0).then_some((progress, left, width))
                    });
                    (indicator, foreground, motion)
                } else {
                    (None, false, None)
                };
                #[cfg(not(all(windows, target_arch = "x86_64")))]
                let (account_indicator, account_foreground, account_reveal) =
                    (None::<[f32; 2]>, false, None::<(f32, f32, f32)>);
                // The two frame layers extend beyond the full profile card on both sides.
                let placement_id = if id == "el"
                    && super::surface_css::profile_overlay(|| self.bounds?.rect(drawable, window).map(|rect| rect[2]))
                {
                    "profile-frame-overlay"
                } else {
                    id
                };
                let placement = super::surface_css::placement(window, app, inter as usize, placement_id, key, state);
                let mut indicator_fill = None;
                if account_indicator.is_some() {
                    super::surface_css::apply(inter as usize, id, state, |property, value| {
                        if property == "background" {
                            indicator_fill = match value {
                                super::surface_style::Value::Color(color) => Some(color),
                                _ => None,
                            };
                        }
                    });
                }
                (
                    placement,
                    account_indicator,
                    indicator_fill,
                    account_foreground,
                    account_reveal,
                )
            })
        };
        if let Some([left, _]) = account_indicator {
            // Keep the strip in the dock's vertical flow so cards above it cannot cover it.
            let mut bounds = unsafe { self.bounds?.rect(drawable, window) }?;
            let offset = [left - bounds[0], 0.0];
            bounds[0] = left;
            super::surface_scene::remember_placement(window, inter as usize, None, bounds, true, indicator_fill, None);
            return Some(ElementScope {
                _hitboxes: None,
                _translation: unsafe { self.enter(window, offset) },
                // SAFETY: native prepaint still owns the live Window.
                _viewport: unsafe { super::surface_scene::use_viewport(window, None) },
                _mouse_block: None,
            });
        }
        let placement = placement?;
        // SAFETY: the current Drawable is about to prepaint. When the
        // translation uses percentages, measure against that same layout ID.
        let mut measured = None;
        let mut offset = placement.transform.translation().offset(|| {
            let bounds = unsafe { self.bounds?.rect(drawable, window) }?;
            measured = Some(bounds);
            Some([bounds[2], bounds[3]])
        })?;
        let fixed_offset = placement.fixed.and_then(|fixed| {
            // SAFETY: prepaint borrows the live Drawable and its Window.
            let viewport = unsafe { super::surface_scene::viewport_size(window) }?;
            let bounds = measured.or_else(|| unsafe { self.bounds?.rect(drawable, window) })?;
            measured = Some(bounds);
            Some(fixed.offset(viewport, bounds))
        });
        let fixed = fixed_offset.is_some_and(|fixed_offset| {
            let combined = [offset[0] + fixed_offset[0], offset[1] + fixed_offset[1]];
            if !combined.iter().all(|value| value.is_finite()) {
                return false;
            }
            offset = combined;
            true
        });
        let clip = account_reveal.and_then(|(progress, indicator_left, indicator_width)| {
            let [left, top, width, height] = measured?;
            // Clear the controls horizontally before they finish fading in.
            let width_progress = (progress / 0.56).clamp(0.0, 1.0);
            let remaining = (height - 8.0).max(0.0) * (1.0 - progress);
            let left = left + offset[0];
            let bottom = top + offset[1] + height;
            // Move with the expanding clip while keeping the native text within
            // the covered part of the row until its opacity can reach zero.
            offset[1] += remaining * 0.55;
            let visible_height = (height - remaining).max(0.0);
            Some([
                indicator_left + (left - indicator_left) * width_progress,
                bottom - visible_height,
                indicator_width + (width - indicator_width) * width_progress,
                visible_height,
            ])
        });
        // SAFETY: native prepaint borrows Window through the end of this scope.
        let viewport = if fixed {
            unsafe { super::surface_scene::use_viewport(window, clip) }
        } else {
            None
        };
        let mut hitboxes = None;
        if super::surface_scene::scaling_ready()
            && (fixed || placement.transform.has_scale())
            && let Some(mut bounds) = measured.or_else(|| unsafe { self.bounds?.rect(drawable, window) })
        {
            bounds[0] += offset[0];
            bounds[1] += offset[1];
            let scale = placement.transform.scale_at(bounds, placement.origin);
            if fixed || scale.is_some() {
                let fill = fixed.then_some(placement.fill).flatten();
                super::surface_scene::remember_placement(window, inter as usize, scale, bounds, fixed, fill, clip);
            }
            if let Some(scale) = scale {
                // SAFETY: the hitbox prepaint scope uses the same live Window.
                hitboxes =
                    unsafe { super::surface_native_hits::transform::prepaint(window, inter as usize, bounds, scale) };
            }
        }
        let translation = unsafe { self.enter(window, offset) };
        let mouse_block = (fixed && account_foreground)
            .then(|| unsafe { MouseBlock::enter(inter.cast_mut()) })
            .flatten();
        Some(ElementScope {
            _hitboxes: hitboxes,
            _translation: translation,
            _viewport: viewport,
            _mouse_block: mouse_block,
        })
    }

    unsafe fn enter(&self, window: usize, offset: [f32; 2]) -> Option<Scope> {
        if window == 0 || offset == [0.0, 0.0] {
            return None;
        }
        // SAFETY: Window::layout_bounds and Window::draw agree on this vector
        // of two-dimensional points. Prepaint still owns the entire Window.
        let stack = unsafe { &mut *((window as *mut u8).add(self.field).cast::<NativeStack>()) };
        if stack.len > stack.capacity || stack.capacity > isize::MAX as usize / POINT || stack.points.is_null() {
            return None;
        }
        let mut point = offset;
        if stack.len != 0 {
            // SAFETY: length and capacity establish the initialized previous top.
            let previous = unsafe { stack.points.add(stack.len - 1).read() };
            point[0] += previous[0];
            point[1] += previous[1];
        }
        if !point.into_iter().all(f32::is_finite) {
            return None;
        }
        if stack.len == stack.capacity {
            // SAFETY: Window::draw passes the beginning of the same RawVec to
            // this native grow routine. Host and loader use the host allocator.
            let grow: unsafe extern "C-unwind" fn(*mut NativeStack) = unsafe { std::mem::transmute(self.grow) };
            unsafe { grow(stack) };
        }
        if stack.len >= stack.capacity || stack.points.is_null() {
            return None;
        }
        // SAFETY: the native vector owns its spare slot.
        unsafe { stack.points.add(stack.len).write(point) };
        stack.len += 1;
        Some(Scope {
            stack,
            pushed: stack.len,
        })
    }
}

#[repr(C)]
struct NativeStack {
    capacity: usize,
    points: *mut [f32; 2],
    len: usize,
}

pub(super) struct ElementScope {
    _hitboxes: Option<super::surface_native_hits::transform::Prepaint>,
    _translation: Option<Scope>,
    _viewport: Option<super::surface_scene::clip::ViewportScope>,
    _mouse_block: Option<MouseBlock>,
}

struct MouseBlock {
    behaviour: *mut u8,
    original: u8,
}

impl MouseBlock {
    unsafe fn enter(interactivity: *mut u8) -> Option<Self> {
        let &(_, _, field, _, _) = super::HOVER.get()?;
        // SAFETY: native Div prepaint owns the located HitboxBehavior field.
        let behaviour = unsafe { interactivity.add(field) };
        let original = unsafe { behaviour.replace(1) };
        Some(Self { behaviour, original })
    }
}

impl Drop for MouseBlock {
    fn drop(&mut self) {
        // SAFETY: the prepaint call still owns this native Interactivity.
        unsafe { self.behaviour.write(self.original) };
    }
}

pub(super) struct Scope {
    stack: *mut NativeStack,
    pushed: usize,
}

impl Drop for Scope {
    fn drop(&mut self) {
        // SAFETY: the native prepaint hook still owns Window. Nested calls
        // may grow the allocation, so only the Vec header is retained.
        unsafe {
            let stack = &mut *self.stack;
            if stack.len == self.pushed {
                stack.len -= 1;
            }
        }
    }
}

fn sole(values: impl Iterator<Item = usize>) -> Option<usize> {
    let mut values: BTreeSet<_> = values.collect();
    let candidate = values.pop_first()?;
    values.is_empty().then_some(candidate)
}

fn x64_read(ins: &Instruction, base: Register) -> Option<usize> {
    (ins.op1_kind() == OpKind::Memory
        && ins.memory_base() == base
        && ins.memory_index() == Register::None
        && ins.memory_size().size() == SLOT)
        .then_some(ins.memory_displacement64() as usize)
}

fn x64_layout_bounds(code: &[Instruction], window_arg: Register) -> Option<usize> {
    let window = code
        .iter()
        .take(22)
        .find(|ins| {
            ins.mnemonic() == Mnemonic::Mov && ins.op1_register() == window_arg && ins.op0_register().is_gpr64()
        })?
        .op0_register();
    sole(code.windows(2).enumerate().filter_map(|(at, ops)| {
        let [len, test] = ops else { return None };
        let length = x64_read(len, window)?;
        let index = len.op0_register();
        if len.mnemonic() != Mnemonic::Mov
            || test.mnemonic() != Mnemonic::Test
            || test.op0_register() != index
            || test.op1_register() != index
        {
            return None;
        }
        let tail = code.get(at + 2..)?;
        let skip = tail.iter().take(3).find(|ins| ins.mnemonic() == Mnemonic::Je)?;
        let (data, coordinate) = tail.windows(2).take(4).find_map(|ops| {
            let [ptr, coordinate] = ops else { return None };
            let data = x64_read(ptr, window)?;
            (ptr.mnemonic() == Mnemonic::Mov
                && coordinate.mnemonic() == Mnemonic::Movsd
                && coordinate.memory_base() == ptr.op0_register()
                && coordinate.memory_index() == index
                && coordinate.memory_index_scale() == POINT as u32
                && coordinate.memory_displacement64() as i64 == -(POINT as i64)
                && skip.near_branch_target() > coordinate.ip()
                && data.checked_add(SLOT) == Some(length))
            .then_some((data, coordinate.op0_register()))
        })?;
        tail.iter()
            .take(17)
            .any(|ins| ins.mnemonic() == Mnemonic::Mulps && ins.op0_register() == coordinate)
            .then(|| data.checked_sub(SLOT))?
    }))
}

#[derive(Clone, Copy)]
struct BoundsQuery {
    entry: usize,
    layout_id: usize,
}

impl BoundsQuery {
    unsafe fn rect(self, drawable: *const u8, window: usize) -> Option<[f32; 4]> {
        // SAFETY: prepaint's phase tag and copied LayoutId were decoded
        // from this Drawable's entry and its normal layout_bounds call.
        let layout_id = unsafe {
            if !matches!(drawable.read(), 1 | 2) {
                return None;
            }
            drawable.add(self.layout_id).cast::<usize>().read_unaligned()
        };
        let mut bounds = [f32::NAN; 4];
        // Query the same layout once before pushing the offset. The native
        // prepaint queries it again with the offset installed.
        #[cfg(target_arch = "x86_64")]
        {
            type NativeBounds = unsafe extern "C-unwind" fn(*mut [f32; 4], usize, usize) -> *mut [f32; 4];
            let native: NativeBounds = unsafe { std::mem::transmute(self.entry) };
            if unsafe { native(&mut bounds, window, layout_id) } != std::ptr::addr_of_mut!(bounds) {
                return None;
            }
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            crate::utils::arm64::call_sret(
                self.entry,
                bounds.as_mut_ptr().cast(),
                [window, layout_id, 0, 0, 0, 0, 0, 0],
            );
        }
        bounds.into_iter().all(f32::is_finite).then_some(bounds)
    }
}

fn x64_bounds(image: &Image, code: &[Instruction]) -> Option<(usize, Option<BoundsQuery>)> {
    let abi = locate::abi(image).0;
    let mut calls = code.iter().take(96).enumerate().filter_map(|(at, ins)| {
        let entry = locate::call_target(image, ins)?;
        let body = x64_function(image, entry)?;
        let field = x64_layout_bounds(&body, abi[1])?;
        Some((at, entry, field, body))
    });
    let (at, entry, field, body) = calls.next()?;
    if calls.next().is_some() {
        return None;
    }
    let layout_id = x64_layout_id(&code[..at], &abi);
    let bounds = layout_id
        .filter(|_| x64_sizes(&body, abi[0]) && crate::utils::arguments::forwards(image, entry, 3).is_ok())
        .map(|layout_id| BoundsQuery { entry, layout_id });
    Some((field, bounds))
}

fn x64_layout_id(code: &[Instruction], abi: &[Register; 4]) -> Option<usize> {
    // Drawable takes its phase by copying it to the stack, then resets the
    // original tag. Follow the copied LayoutId into the third native argument.
    let mut phases = code.windows(6).take(32).enumerate().filter_map(|(at, ops)| {
        let [copy, size, source, call, clear, tag] = ops else {
            return None;
        };
        let base = copy.memory_base();
        let slot = copy.memory_displacement64() as usize;
        let receiver = source.op1_register();
        (copy.mnemonic() == Mnemonic::Lea
            && copy.op0_register() == abi[0]
            && matches!(base, Register::RSP | Register::RBP)
            && size.mnemonic() == Mnemonic::Mov
            && size.op0_register().full_register() == abi[2]
            && size.op1_kind() == OpKind::Immediate32
            && size.immediate32() >= 16
            && source.mnemonic() == Mnemonic::Mov
            && source.op0_register() == abi[1]
            && call.mnemonic() == Mnemonic::Call
            && clear.mnemonic() == Mnemonic::Mov
            && clear.op0_kind() == OpKind::Memory
            && clear.memory_base() == receiver
            && clear.memory_displacement64() == 0
            && clear.op1_kind() == OpKind::Immediate8
            && clear.immediate8() == 0
            && tag.mnemonic() == Mnemonic::Movzx
            && tag.op1_kind() == OpKind::Memory
            && tag.memory_base() == base
            && tag.memory_displacement64() as usize == slot
            && tag.memory_size().size() == 1
            && code[..at].iter().any(|ins| {
                ins.mnemonic() == Mnemonic::Mov && ins.op0_register() == receiver && ins.op1_register() == abi[0]
            }))
        .then_some((at + 6, base, slot, tag.op0_register().full_register()))
    });
    let (at, base, slot, tag) = phases.next()?;
    let tail = &code[at..];
    let guard = tail.iter().take(5).any(|ins| {
        ins.mnemonic() == Mnemonic::Cmp
            && ins.op0_register().full_register() == tag
            && ins.op1_kind() == OpKind::Immediate8
            && ins.immediate8() == 2
    });
    if !guard || !tail.iter().take(6).any(|ins| ins.mnemonic() == Mnemonic::Jae) {
        return None;
    }
    let key = tail.iter().rev().take(4).find_map(|ins| {
        (ins.mnemonic() == Mnemonic::Mov && ins.op0_register() == abi[2]).then_some(ins.op1_register())
    })?;
    tail.iter()
        .rev()
        .find_map(|ins| (ins.mnemonic() == Mnemonic::Mov && ins.op0_register() == key).then(|| x64_read(ins, base)))?
        .and_then(|at| {
            let field = at.wrapping_sub(slot);
            (field == SLOT).then_some(field)
        })
}

fn x64_sizes(code: &[Instruction], out: Register) -> bool {
    let output = code
        .iter()
        .take(22)
        .find(|ins| ins.mnemonic() == Mnemonic::Mov && ins.op1_register() == out && ins.op0_register().is_gpr64())
        .map(Instruction::op0_register);
    code.iter().enumerate().any(|(at, result)| {
        result.mnemonic() == Mnemonic::Mov
            && result.op0_register() == Register::RAX
            && Some(result.op1_register()) == output
            && [(0, Mnemonic::Movss), (4, Mnemonic::Movss), (8, Mnemonic::Movlps)]
                .into_iter()
                .all(|(offset, mnemonic)| {
                    code[at.saturating_sub(5)..at].iter().any(|ins| {
                        ins.mnemonic() == mnemonic
                            && ins.op0_kind() == OpKind::Memory
                            && Some(ins.memory_base()) == output
                            && ins.memory_displacement64() == offset
                    })
                })
    })
}

fn arm_bounds(image: &Image, code: &[(usize, Ins)]) -> Option<(usize, Option<BoundsQuery>)> {
    let mut calls = code.iter().take(96).enumerate().filter_map(|(at, &(_, ins))| {
        let Ins::Bl(entry) = ins else { return None };
        let body = arm_body(image, entry)?;
        let field = arm_layout_bounds(&body)?;
        Some((at, entry, field, body))
    });
    let (at, entry, field, body) = calls.next()?;
    if calls.next().is_some() {
        return None;
    }
    let layout_id = arm_layout_id(&code[..at]);
    let bounds = layout_id
        .filter(|_| arm_sizes(&body) && crate::utils::arguments::forwards(image, entry, 2).is_ok())
        .map(|layout_id| BoundsQuery { entry, layout_id });
    Some((field, bounds))
}

fn arm_layout_id(code: &[(usize, Ins)]) -> Option<usize> {
    let (copy, stack) = code.windows(2).take(32).enumerate().find_map(|(at, ops)| {
        let [
            (
                _,
                Ins::LoadPair {
                    rt,
                    rt2,
                    rn: 0,
                    offset: 0,
                    size: 16,
                    mode: Addressing::Offset,
                    simd: true,
                },
            ),
            (
                _,
                Ins::StorePair {
                    rt: saved,
                    rt2: saved2,
                    rn: 31,
                    offset,
                    size: 16,
                    mode: Addressing::Offset,
                    simd: true,
                },
            ),
        ] = *ops
        else {
            return None;
        };
        (rt == saved && rt2 == saved2).then_some((at, offset))
    })?;
    let tag = code[copy + 2..].windows(5).take(12).position(|ops| {
        matches!(ops, [
            (_, Ins::Store { rt: 31, rn: 0, offset: 0, size: 1, mode: Addressing::Offset, simd: false }),
            (_, Ins::Load { rt, rn: 31, offset, size: 1, mode: Addressing::Offset, simd: false }),
            (_, Ins::Add { rd, rn, imm: -1, flags: false }),
            (_, Ins::Add { rd: 31, rn: tested, imm, flags: true }),
            (_, Ins::BCond { cond, .. })
        ] if rt == rn && rd == tested && *offset==stack && matches!((*imm,*cond),(-1,8)|(-2,2)))
    })?;
    let key = code.iter().rev().take(4).find_map(|&(_, ins)| match ins {
        Ins::MovReg { rd: 1, rm } => Some(rm),
        _ => None,
    })?;
    code[copy + tag + 7..].iter().rev().find_map(|&(_, ins)| {
        let (rt, rn, offset) = arm_read(ins)?;
        (rt == key && rn == 31 && offset == usize::try_from(stack).ok()? + SLOT).then_some(SLOT)
    })
}

fn arm_sizes(code: &[(usize, Ins)]) -> bool {
    let output = code.iter().take(18).find_map(|&(_, ins)| match ins {
        Ins::MovReg {
            rd: rd @ 19..=28,
            rm: 8,
        } => Some(rd),
        _ => None,
    });
    code.iter().any(|&(_, ins)| {
        matches!(ins, Ins::StorePair { rn, offset: 0, size: 8, mode: Addressing::Offset, simd: true, .. } if Some(rn) == output)
    })
}

fn x64_grow(image: &Image, code: &[Instruction], field: usize, arg: Register) -> Option<usize> {
    sole(code.windows(3).enumerate().filter_map(|(at, ops)| {
        let [len, compare, skip] = ops else { return None };
        let window = len.memory_base();
        let index = len.op0_register();
        if len.mnemonic() != Mnemonic::Mov
            || x64_read(len, window) != Some(field + 2 * SLOT)
            || compare.mnemonic() != Mnemonic::Cmp
            || compare.op0_register() != index
            || x64_read(compare, window) != Some(field)
            || skip.mnemonic() != Mnemonic::Jne
        {
            return None;
        }
        let branch_args = &code[at + 3..];
        let [setup, call] = branch_args
            .windows(2)
            .take(3)
            .find(|pair| pair[1].mnemonic() == Mnemonic::Call)?
        else {
            return None;
        };
        let argument = |ins: &Instruction| {
            ins.mnemonic() == Mnemonic::Lea
                && ins.memory_displacement64() as usize == field
                && ins.memory_index() == Register::None
        };
        if setup.op0_register() != arg
            || !(argument(setup)
                || (setup.mnemonic() == Mnemonic::Mov
                    && setup.op1_kind() == OpKind::Memory
                    && code[..at].windows(2).any(|pair| {
                        argument(&pair[0])
                            && pair[1].mnemonic() == Mnemonic::Mov
                            && pair[1].op0_kind() == OpKind::Memory
                            && pair[1].memory_base() == setup.memory_base()
                            && pair[1].memory_displacement64() == setup.memory_displacement64()
                            && pair[0].op0_register() == pair[1].op1_register()
                    })))
        {
            return None;
        }
        let after = code
            .binary_search_by_key(&skip.near_branch_target(), Instruction::ip)
            .ok()?;
        let (pointer, base) = code[after..].iter().take(2).find_map(|ins| {
            (ins.mnemonic() == Mnemonic::Mov && x64_read(ins, ins.memory_base()) == Some(field + SLOT))
                .then_some((ins.op0_register(), ins.memory_base()))
        })?;
        let store = |ins: &Instruction, offset: usize| {
            ins.mnemonic() == Mnemonic::Movss
                && ins.op0_kind() == OpKind::Memory
                && ins.memory_base() == pointer
                && ins.memory_index() == index
                && ins.memory_index_scale() == POINT as u32
                && ins.memory_displacement64() as usize == offset
        };
        let tail = &code[after..];
        let vec_push = tail.windows(2).take(8).any(|ops| {
            let [next, len] = ops else { return false };
            next.mnemonic() == Mnemonic::Inc
                && next.op0_register() == index
                && len.mnemonic() == Mnemonic::Mov
                && len.op0_kind() == OpKind::Memory
                && len.memory_base() == base
                && len.memory_displacement64() as usize == field + 2 * SLOT
                && len.op1_register() == index
        });
        let stores_point = [0, size_of::<f32>()]
            .into_iter()
            .all(|offset| tail.iter().take(6).any(|ins| store(ins, offset)));
        (vec_push && stores_point).then(|| locate::call_target(image, call))?
    }))
}

fn arm_body(image: &Image, entry: usize) -> Option<Vec<(usize, Ins)>> {
    let (start, end) = image.function_bounds(entry)?;
    (start == entry).then_some(())?;
    locate::decode_arm64(image, start, end.checked_sub(start)?).ok()
}

fn arm_read(ins: Ins) -> Option<(u8, u8, usize)> {
    match ins {
        Ins::Load {
            rt,
            rn,
            offset,
            size: 8,
            mode: Addressing::Offset,
            simd: false,
        } => Some((rt, rn, usize::try_from(offset).ok()?)),
        _ => None,
    }
}

fn arm_layout_bounds(code: &[(usize, Ins)]) -> Option<usize> {
    let window = code.iter().take(18).find_map(|&(_, ins)| match ins {
        Ins::MovReg {
            rd: rd @ 19..=28,
            rm: 0,
        } => Some(rd),
        _ => None,
    })?;
    sole(code.iter().enumerate().filter_map(|(at,&(_,len))| {
        let first = arm_read(len)?;
        let at = at + usize::from(matches!(code.get(at+1)?.1, Ins::Cbz {rt,nonzero:false,..} if rt == first.0));
        let [(_,ptr),(_,Ins::AddReg {rd, rn, rm, sub:false,flags:false,extended:false}),(_,last)] = *code.get(at+1..at+4)? else { return None };
        let second = arm_read(ptr)?;
        let ((count, receiver, length), (data, owner, field)) = if first.2 > second.2 {
            (first, second)
        } else {
            (second, first)
        };
        if receiver != window
            || receiver != owner
            || field.checked_add(SLOT) != Some(length)
            || data != rn
            || count != rm

        {
            return None;
        }
        let loaded = match last {
            Ins::Load { rn, offset: -8, size: 8, mode: Addressing::Offset, simd: true, .. } => rn == rd,
            Ins::Add {rd: last,rn: base,imm:-8,flags:false} if last == rd && base == rd => code[at + 4..].iter().take(7).any(|&(_, ins)| {
                matches!(ins, Ins::Load { rn, offset: 0, size: 8, mode: Addressing::Offset, simd: true, .. } if rn == last)
            }),
            _=>false,
        };
        loaded.then(||field.checked_sub(SLOT))?
    }))
}

fn arm_grow(image: &Image, code: &[(usize, Ins)], field: usize) -> Option<usize> {
    sole(code.windows(9).enumerate().filter_map(|(at, ops)| {
        let [
            (_, Ins::BCond { cond: 1, target }),
            (_, Ins::Mov { rd: offset, imm }),
            ..,
        ] = *ops
        else {
            return None;
        };
        let mut body = &code[at + 2..];
        let spill = if let Some((reg, 31, slot)) = arm_read(body.first()?.1) {
            let (other, 31, same) = arm_read(body.get(3)?.1)? else {
                return None;
            };
            if other != reg || slot != same {
                return None;
            }
            body = &body[1..];
            Some((reg, slot))
        } else {
            None
        };
        let [
            (
                _,
                Ins::AddReg {
                    rd: 0,
                    rn: owner,
                    rm: argument,
                    sub: false,
                    flags: false,
                    extended: false,
                },
            ),
            (call, Ins::Bl(grow)),
            (entry, _),
            ..,
        ] = *body
        else {
            return None;
        };
        let [
            (_, ptr),
            (
                _,
                Ins::AddReg {
                    rd: address,
                    rn: data,
                    rm: index,
                    sub: false,
                    flags: false,
                    extended: false,
                },
            ),
            (
                _,
                Ins::StorePair {
                    rn,
                    offset: 0,
                    size: 4,
                    mode: Addressing::Offset,
                    simd: true,
                    ..
                },
            ),
            (
                _,
                Ins::Add {
                    rd: next,
                    rn: current,
                    imm: 1,
                    flags: false,
                },
            ),
            (
                _,
                Ins::Store {
                    rt,
                    rn: window,
                    offset: saved,
                    size: 8,
                    mode: Addressing::Offset,
                    simd: false,
                },
            ),
            ..,
        ] = *body.get(2 + usize::from(spill.is_some())..)?
        else {
            return None;
        };
        let compare = code[at.saturating_sub(3)..at].iter().rposition(|&(_, ins)| {
            matches!(
                ins,
                Ins::AddReg {
                    rd: 31,
                    sub: true,
                    flags: true,
                    ..
                }
            )
        })? + at.saturating_sub(3);
        let [(_, len), (_, cap), (_, Ins::AddReg { rn: count, rm: max, .. })] =
            *code.get(compare.checked_sub(2)?..=compare)?
        else {
            return None;
        };
        let receiver = if let Some((reg, slot)) = spill {
            let (base, 31, from) = arm_read(code.get(compare.checked_sub(3)?)?.1)? else {
                return None;
            };
            if reg != window || from != slot {
                return None;
            }
            base
        } else {
            window
        };
        (arm_read(len) == Some((index, receiver, field + 2 * SLOT))
            && arm_read(cap) == Some((max, receiver, field))
            && arm_read(ptr) == Some((data, window, field + SLOT))
            && target == entry
            && count == index
            && current == index
            && owner == window
            && offset == argument
            && imm == field as u64
            && address == rn
            && next == rt
            && saved == (field + 2 * SLOT) as i64)
            .then(|| locate::unwrap_arm64_call(image, call, grow))?
    }))
}

#[test]
fn surface_translation_uses_the_native_parent_offset_and_restores_it() {
    let mut points = [[10.0, 12.0], [0.0; 2], [0.0; 2]];
    let mut stack = NativeStack {
        capacity: points.len(),
        points: points.as_mut_ptr(),
        len: 1,
    };
    let window = (&mut stack as *mut NativeStack) as usize;
    let layout = OffsetStack {
        field: 0,
        grow: 0,
        bounds: None,
    };
    // SAFETY: the fixture is the verified header and has two spare points.
    unsafe {
        let parent = layout.enter(window, [2.0, -1.0]).unwrap();
        let child = layout.enter(window, [-3.0, 4.0]).unwrap();
        assert_eq!(points, [[10.0, 12.0], [12.0, 11.0], [9.0, 15.0]]);
        assert_eq!(stack.len, 3);
        drop(child);
        assert_eq!(stack.len, 2);
        drop(parent);
        assert_eq!(stack.len, 1);
    }
}
