use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::mem::MaybeUninit;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{
    Image, Ins, NativeMatrix, Replay,
    clip::{ClipBoundary, MaskStack, ViewportScope},
    locate,
    raw_mask::OverflowMask,
    retention::Retention,
    sprite,
};
use crate::components::gpui::{surface_style_layout::ComputedFields, surface_transform::Affine};
use crate::utils::hook::Hook;

mod cached;
mod elements;
pub(in crate::components::gpui) use cached::{drawing_window, with_draw as with_native_draw};

const OPERATION_SIZE: usize = 256;
const MATRIX_SIZE: usize = size_of::<NativeMatrix>();
type PaintBytes = [u8; MATRIX_SIZE];

struct Sites {
    replay: Replay,
    sprites: sprite::SpritePaint,
    elements: elements::Sites,
    scale: usize,
    masks: Option<MaskStack>,
    overflow: Option<OverflowMask>,
    retention: Option<Retention>,
}

static MASKS: OnceLock<Option<MaskStack>> = OnceLock::new();
static SITES: OnceLock<Sites> = OnceLock::new();
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy)]
struct Paint {
    scene: usize,
    transform: Affine,
    device_scale: f32,
    clip: Option<ClipBoundary>,
    own_mask: Option<OwnMask>,
    capture: Option<usize>,
    replay_clip: Option<RawClip>,
}

#[derive(Clone, Copy)]
struct ElementTransform {
    affine: Option<Affine>,
    bounds: [f32; 4],
    fixed: bool,
    #[cfg_attr(not(all(windows, target_arch = "x86_64")), allow(dead_code))]
    fill: Option<[f32; 4]>,
    clip: Option<[f32; 4]>,
}

#[derive(Clone, Copy)]
struct OwnMask {
    interactivity: usize,
    initial_depth: usize,
    bounds: [f32; 4],
    raw: Option<[f32; 4]>,
}

impl OwnMask {
    fn at_depth(self, depth: usize) -> Option<[f32; 4]> {
        if depth.checked_sub(self.initial_depth) == Some(1) {
            self.raw
        } else {
            None
        }
    }
}

type Frame = HashMap<(usize, usize), ElementTransform>;

thread_local! {
    static FRAME: RefCell<Option<Frame>> = const { RefCell::new(None) };
    static PAINT: Cell<Option<Paint>> = const { Cell::new(None) };
}

pub(in crate::components::gpui) struct FrameScope(Option<Frame>);

impl Drop for FrameScope {
    fn drop(&mut self) {
        FRAME.replace(self.0.take());
    }
}

pub(in crate::components::gpui) struct PaintScope {
    previous: Option<Paint>,
    _cached: Option<cached::Scope>,
    _viewport: Option<ViewportScope>,
}

impl Drop for PaintScope {
    fn drop(&mut self) {
        PAINT.set(self.previous.take());
    }
}

pub(in crate::components::gpui) fn scaling_ready() -> bool {
    ORIGINAL.load(Ordering::Acquire) != 0
}

pub(in crate::components::gpui) fn begin_frame() -> Option<FrameScope> {
    scaling_ready().then(|| FrameScope(FRAME.replace(Some(HashMap::new()))))
}

pub(in crate::components::gpui) fn remember_placement(
    window: usize,
    interactivity: usize,
    affine: Option<Affine>,
    bounds: [f32; 4],
    fixed: bool,
    fill: Option<[f32; 4]>,
    clip: Option<[f32; 4]>,
) {
    remember(
        window,
        interactivity,
        ElementTransform {
            affine,
            bounds,
            fixed,
            fill,
            clip,
        },
    );
}
#[cfg(all(windows, target_arch = "x86_64"))]
pub(in crate::components::gpui) fn placement_fill(window: usize, interactivity: usize) -> Option<[f32; 4]> {
    FRAME.with_borrow(|frame| frame.as_ref()?.get(&(window, interactivity))?.fill)
}

fn remember(window: usize, interactivity: usize, transform: ElementTransform) {
    FRAME.with_borrow_mut(|frame| {
        if let Some(frame) = frame {
            frame.insert((window, interactivity), transform);
        }
    });
}

pub(in crate::components::gpui) unsafe fn enter_paint(window: usize, interactivity: usize) -> Option<PaintScope> {
    let sites = SITES.get()?;
    let transform = FRAME.with_borrow(|frame| frame.as_ref()?.get(&(window, interactivity)).copied())?;
    // SAFETY: Drawable paint still borrows the current native Window.
    let viewport = if transform.fixed {
        unsafe { use_viewport(window, transform.clip) }
    } else {
        None
    };
    let affine = transform.affine.unwrap_or(Affine {
        scale: [1.0; 2],
        offset: [0.0; 2],
    });
    // SAFETY: native paint retains the Window until the returned scope drops.
    let mut paint = unsafe { paint_for(window, affine, sites, transform.fixed) }?;
    if sites.overflow.is_some() {
        let initial = sites
            .masks
            .and_then(|masks| unsafe { masks.current_with_depth(window) });
        paint.own_mask = initial.map(|(initial_depth, _)| OwnMask {
            interactivity,
            initial_depth,
            bounds: transform.bounds,
            raw: None,
        });
    }
    // SAFETY: the native scene cache belongs to this live Window.
    let cached = transform
        .affine
        .and_then(|affine| unsafe { cached::begin_scope(window, affine, sites) });
    paint.capture = cached.as_ref().map(cached::Scope::id);
    Some(PaintScope {
        previous: PAINT.replace(Some(paint)),
        _cached: cached,
        _viewport: viewport,
    })
}

unsafe fn paint_for(window: usize, transform: Affine, sites: &Sites, fixed: bool) -> Option<Paint> {
    // SAFETY: both paint entry points borrow Window and the layout wrapper
    // verified the device scale against the live Window.
    let device_scale = unsafe { ((window + sites.scale) as *const f32).read_unaligned() };
    if !device_scale.is_finite() || device_scale <= 0.0 {
        return None;
    }
    let scene = window + sites.replay.next_scene;
    let parent = PAINT.get().filter(|parent| parent.scene == scene);
    // SAFETY: Window is live in both Drawable paint and Scene replay.
    let clip = sites
        .masks
        .and_then(|masks| unsafe { masks.current_with_depth(window) })
        .map(|(depth, clip)| {
            parent
                .filter(|_| !fixed)
                .and_then(|parent| {
                    parent.clip.map(|boundary| {
                        let raw = parent.own_mask.and_then(|own| own.at_depth(depth));
                        boundary.through(clip, parent.transform, raw)
                    })
                })
                .unwrap_or_else(|| ClipBoundary::fixed(clip))
        });
    let transform = parent.map_or(transform, |parent| parent.transform.then(transform));
    Some(Paint {
        scene,
        transform,
        device_scale,
        clip,
        own_mask: None,
        capture: None,
        replay_clip: None,
    })
}

/// The native style resolver still borrows the initialized Style for this Drawable.
pub(in crate::components::gpui) unsafe fn observe_style(window: usize, interactivity: usize, style: *const u8) {
    let Some(sites) = SITES.get() else { return };
    let Some(overflow) = sites.overflow else { return };
    let active = PAINT
        .get()
        .filter(|paint| paint.scene == window + sites.replay.next_scene);
    let Some(mut paint) = active else {
        // SAFETY: the native prepaint style resolver still borrows both objects.
        crate::components::gpui::surface_native_hits::transform::remember_overflow(
            window,
            interactivity,
            |bounds| unsafe { overflow.for_window(window, style, bounds) },
        );
        return;
    };
    let Some(mut own) = paint.own_mask.filter(|own| own.interactivity == interactivity) else {
        return;
    };
    // SAFETY: the resolver still owns both Window and Style during paint.
    own.raw = unsafe { overflow.for_window(window, style, &own.bounds) };
    paint.own_mask = Some(own);
    PAINT.set(Some(paint));
}

pub(in crate::components::gpui) unsafe fn use_viewport(window: usize, clip: Option<[f32; 4]>) -> Option<ViewportScope> {
    if window == 0 || !scaling_ready() {
        return None;
    }
    let masks = MASKS.get().copied().flatten()?;
    // SAFETY: the caller borrows Window for the lifetime of the mask scope.
    unsafe { masks.use_viewport(window, clip) }
}

pub(in crate::components::gpui) unsafe fn viewport_size(window: usize) -> Option<[f32; 2]> {
    if window == 0 {
        return None;
    }
    let masks = MASKS.get().copied().flatten()?;
    // SAFETY: the caller borrows Window during native layout or prepaint.
    unsafe { masks.viewport_size(window) }
}

pub(in crate::components::gpui) fn install_scaling(image: &Image, style: &ComputedFields) -> Result<(), String> {
    if let Some(rem) = super::raw_mask::rem_size(image) {
        let _ = super::REM.set(rem);
    }
    let masks = *MASKS.get_or_init(|| MaskStack::resolve(image));
    let replay = Replay::locate(image).ok_or("native paint replay unavailable")?;
    if replay.operation_size != OPERATION_SIZE {
        return Err(format!(
            "unsupported {}-byte native paint operations",
            replay.operation_size
        ));
    }
    let sprites = sprite::SpritePaint::locate(image, replay.entry).ok_or("native sprite matrix unavailable")?;
    let scale = window_scale(image).ok_or("native Window device scale unavailable")?;
    crate::utils::arguments::forwards(image, sprites.insertion, 2)
        .map_err(|error| error.describe("GPUI sprite insert"))?;
    let insertion = sprites.insertion;
    if masks.is_none() {
        crate::log("surface classes: native content mask stack unavailable");
    }
    let overflow = masks.and_then(|_| OverflowMask::locate(image, style));
    if masks.is_some() && overflow.is_none() {
        crate::log("surface classes: native overflow rectangle unavailable");
    }
    let retention = Retention::locate(image, &replay, &sprites);
    if retention.is_none() {
        crate::log("surface classes: culled paint retention unavailable");
    }
    let next = replay.next_scene;
    let replay_entry = replay.entry;
    SITES
        .set(Sites {
            replay,
            sprites,
            elements: elements::Sites::locate(image, insertion),
            scale,
            masks,
            overflow,
            retention,
        })
        .map_err(|_| "GPUI paint scaler already initialized")?;
    // SAFETY: replay and the clipping helper verified the by-value primitive
    // argument and the native insertion ABI.
    let entry = elements::entry as *const () as usize;
    let hook = unsafe { Hook::install(insertion, entry, &ORIGINAL)? };
    std::mem::forget(hook);
    if let Err(error) = elements::install_quad(image, insertion, scale) {
        crate::log(&format!("surface classes: {error}"));
    }
    if let Err(error) = cached::install(image, replay_entry) {
        crate::log(&format!(
            "surface classes: cached paint transforms unavailable, {error}"
        ));
    }
    if let Err(error) =
        crate::components::gpui::surface_native_hits::transform::install(image, next, masks, overflow.is_some())
    {
        crate::log(&format!("surface classes: scaled hit testing unavailable, {error}"));
    }
    Ok(())
}

#[repr(C, align(16))]
struct Operation([MaybeUninit<u8>; OPERATION_SIZE]);

struct CachedField {
    length: usize,
    tag: u64,
    offset: usize,
    size: usize,
    original: PaintBytes,
    projected: PaintBytes,
}

struct Prepared {
    geometry: CachedField,
    clip: Option<CachedField>,
    capture: Option<(usize, RawClip)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct RawClip {
    raw: [f32; 4],
    source: [f32; 4],
    original: [f32; 4],
    device_scale: f32,
}

impl RawClip {
    fn project(self, original: [f32; 4], boundary: ClipBoundary, paint: Paint) -> Option<[f32; 4]> {
        // The cached operation was produced in the same logical clip and
        // physical pixel space. Keep using the current projected ancestor.
        if self.original != original || self.source != boundary.source() || self.device_scale != paint.device_scale {
            return None;
        }
        let raw = self.raw.map(|coordinate| coordinate * self.device_scale);
        boundary
            .physical(self.device_scale)
            .project_raw(raw, original, physical_transform(paint), 1.0)
    }
}

unsafe fn prepare(scene: *mut u8, operation: *mut u8, copy: &mut Operation, sites: &Sites) -> Option<Prepared> {
    let paint = PAINT.get().filter(|paint| paint.scene == scene as usize)?;
    if operation.is_null() {
        return None;
    }
    // SAFETY: the validated native caller gives insertion an owned primitive.
    let tag = unsafe { operation.cast::<u64>().read_unaligned() };
    let mut original = [0; MATRIX_SIZE];
    let mut projected = [0; MATRIX_SIZE];
    let offset;
    let size;
    let clip_offset;
    match tag {
        6 | 7 => {
            offset = sprite::MATRIX;
            clip_offset = sprite::CLIP;
            size = MATRIX_SIZE;
            // SAFETY: the native sprite clipping routine verified this initialized field.
            let matrix = unsafe { operation.add(offset).cast::<NativeMatrix>().read_unaligned() };
            let matrix = sites
                .sprites
                .project(tag, matrix, paint.transform, paint.device_scale)?;
            unsafe { projected.as_mut_ptr().cast::<NativeMatrix>().write_unaligned(matrix) };
        }
        0 | 1 if sites.sprites.quads => {
            offset = sprite::QUAD_BOUNDS;
            clip_offset = sprite::QUAD_CLIP;
            size = size_of::<[f32; 4]>();
            // SAFETY: the native quad selector verified this initialized rectangle.
            let bounds = unsafe { operation.add(offset).cast::<[f32; 4]>().read_unaligned() };
            let rect = project_quad(bounds, paint)?;
            unsafe { projected.as_mut_ptr().cast::<[f32; 4]>().write_unaligned(rect) };
        }
        _ => return None,
    }
    let header = unsafe { scene.add(sites.replay.operations).cast::<usize>() };
    let length = unsafe { header.add(2).read_unaligned() };
    let copy = copy.0.as_mut_ptr().cast::<u8>();
    // SAFETY: only an initialized paint field is read as bytes. The entire
    // operation may contain native padding, so copy it as raw memory.
    unsafe {
        original
            .as_mut_ptr()
            .copy_from_nonoverlapping(operation.add(offset), size);
        copy.copy_from_nonoverlapping(operation, OPERATION_SIZE);
        copy.add(offset).copy_from_nonoverlapping(projected.as_ptr(), size);
    }
    let mut capture = None;
    let clip = paint.clip.and_then(|boundary| {
        // SAFETY: the native clip selector verifies this initialized rectangle
        // for the same primitive tags as the projected geometry.
        let original_clip = unsafe { operation.add(clip_offset).cast::<[f32; 4]>().read_unaligned() };
        let exact = paint
            .replay_clip
            .and_then(|raw| raw.project(original_clip, boundary, paint))
            .or_else(|| {
                let own = paint.own_mask?;
                let window = paint.scene - sites.replay.next_scene;
                // SAFETY: the Scene still borrows Window's current mask stack.
                let (depth, _) = unsafe { sites.masks?.current_with_depth(window) }?;
                // The native renderer paints the background before pushing its
                // own overflow mask. Deeper masks belong to a descendant.
                let raw = RawClip {
                    raw: own.at_depth(depth)?,
                    source: boundary.source(),
                    original: original_clip,
                    device_scale: paint.device_scale,
                };
                let projected = raw.project(original_clip, boundary, paint)?;
                capture = paint.capture.map(|scope| (scope, raw));
                Some(projected)
            });
        let projected_clip = exact.or_else(|| {
            boundary
                .physical(paint.device_scale)
                .project(original_clip, physical_transform(paint), 1.0)
        })?;
        if original_clip == projected_clip {
            return None;
        }
        let mut original = [0; MATRIX_SIZE];
        let mut projected = [0; MATRIX_SIZE];
        unsafe {
            original.as_mut_ptr().cast::<[f32; 4]>().write_unaligned(original_clip);
            projected
                .as_mut_ptr()
                .cast::<[f32; 4]>()
                .write_unaligned(projected_clip);
            copy.add(clip_offset).cast::<[f32; 4]>().write_unaligned(projected_clip);
        }
        Some(CachedField {
            length,
            tag,
            offset: clip_offset,
            size: size_of::<[f32; 4]>(),
            original,
            projected,
        })
    });
    Some(Prepared {
        geometry: CachedField {
            length,
            tag,
            offset,
            size,
            original,
            projected,
        },
        clip,
        capture,
    })
}

fn physical_transform(paint: Paint) -> Affine {
    Affine {
        scale: paint.transform.scale,
        offset: paint.transform.offset.map(|axis| axis * paint.device_scale),
    }
}

fn project_quad(bounds: [f32; 4], paint: Paint) -> Option<[f32; 4]> {
    physical_transform(paint).bounds(bounds)
}

unsafe fn restore_cached(scene: *mut u8, operations: usize, cached: CachedField) -> bool {
    // SAFETY: insertion returned while the same Scene remained borrowed.
    let header = unsafe { scene.add(operations).cast::<usize>() };
    let capacity = unsafe { header.read_unaligned() };
    let data = unsafe { header.add(1).cast::<*mut u8>().read_unaligned() };
    let len = unsafe { header.add(2).read_unaligned() };
    if len != cached.length.saturating_add(1)
        || len > capacity
        || data.is_null()
        || capacity > isize::MAX as usize / OPERATION_SIZE
    {
        return false;
    }
    let record = unsafe { data.add(cached.length * OPERATION_SIZE) };
    if unsafe { record.cast::<u64>().read_unaligned() } != cached.tag {
        return false;
    }
    // SAFETY: a matching tag validates the same initialized field on the appended record.
    let slot = unsafe { std::slice::from_raw_parts_mut(record.add(cached.offset), cached.size) };
    if slot != &cached.projected[..cached.size] {
        return false;
    }
    // GPUI copies draw data separately. Replay retains the logical value
    // and can project it again for the current surface transform.
    slot.copy_from_slice(&cached.original[..cached.size]);
    true
}

// Newer builds return whether the primitive was inserted, older builds return nothing.
unsafe extern "C-unwind" fn insert(scene: *mut u8, operation: *mut u8, caller: usize) -> usize {
    type Insert = unsafe extern "C-unwind" fn(*mut u8, *mut u8) -> usize;
    let original: Insert = unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    let Some(sites) = SITES.get() else {
        return unsafe { original(scene, operation) };
    };
    let mut colored = Operation([MaybeUninit::uninit(); OPERATION_SIZE]);
    let operation = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: insertion owns the verified operation and the caller identifies its painter.
        unsafe { sites.elements.apply(caller, scene, operation, &mut colored, sites) }
    }))
    .ok()
    .flatten()
    .unwrap_or(operation);
    let mut copy = Operation([MaybeUninit::uninit(); OPERATION_SIZE]);
    let Some(prepared) = (unsafe { prepare(scene, operation, &mut copy, sites) }) else {
        return unsafe { original(scene, operation) };
    };
    let index = prepared.geometry.length;
    let window = scene as usize - sites.replay.next_scene;
    if let Some(retention) = sites.retention.as_ref().filter(|_| cached::drawing(window)) {
        // SAFETY: insertion owns the original operation. The native clipping
        // helper only borrows its projected copy. On cull, move the original
        // to the cache Vec and leave the current draw lists untouched.
        if unsafe {
            retention.retain(
                scene.add(sites.replay.operations).cast(),
                index,
                OPERATION_SIZE,
                operation,
                copy.0.as_ptr().cast(),
            )
        } {
            if let Some((scope, clip)) = prepared.capture {
                cached::remember_clip(window, scope, index, clip);
            }
            return 0;
        }
    }
    // SAFETY: ownership of this native by-value sprite passes to insertion
    // through the copied slot. The loader does not drop either representation.
    unsafe {
        let inserted = original(scene, copy.0.as_mut_ptr().cast());
        let geometry_restored = restore_cached(scene, sites.replay.operations, prepared.geometry);
        let clip_restored = prepared
            .clip
            .is_none_or(|clip| restore_cached(scene, sites.replay.operations, clip));
        if let Some((scope, clip)) = prepared.capture.filter(|_| geometry_restored && clip_restored) {
            cached::remember_clip(window, scope, index, clip);
        }
        inserted
    }
}

// GPUI reads the scale factor right after the rem size, from the same Window.
fn window_scale(image: &Image) -> Option<usize> {
    use crate::utils::image::{Survivors, choose};
    use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};
    let rem = super::raw_mask::rem_size(image)?;
    choose(image.callers(rem), Survivors::Agree, |call| {
        let (start, end) = image.function_bounds(call).ok_or("caller outside a function")?;
        if image.arm64 {
            let body = locate::decode_arm64(image, start, end.checked_sub(start).ok_or("empty caller")?)?;
            let at = body.iter().position(|&(pc, _)| pc == call).ok_or("call not decoded")?;
            let window = body[at.saturating_sub(3)..at]
                .iter()
                .rev()
                .find_map(|&(_, ins)| match ins {
                    Ins::MovReg { rd: 0, rm } => Some(rm),
                    _ => None,
                })
                .ok_or("Window not passed from a register")?;
            let after = body.get(at + 1..).unwrap_or_default();
            after
                .iter()
                .take(8)
                .find_map(|&(_, ins)| match ins {
                    Ins::Load {
                        rn,
                        offset,
                        size: 4,
                        simd: true,
                        ..
                    } if rn == window => usize::try_from(offset).ok(),
                    Ins::Load {
                        rn,
                        offset,
                        size: 4,
                        simd: true,
                        ..
                    } => after.iter().take(8).find_map(|&(_, page)| match page {
                        Ins::Add {
                            rd,
                            rn: base,
                            imm,
                            flags: false,
                        } if rd == rn && base == window => usize::try_from(imm + offset).ok(),
                        _ => None,
                    }),
                    Ins::LoadIndexed {
                        rn,
                        rm,
                        size: 4,
                        simd: true,
                        ..
                    } if rn == window => after.iter().take(8).find_map(|&(_, offset)| match offset {
                        Ins::Mov { rd, imm } if rd == rm => usize::try_from(imm).ok(),
                        _ => None,
                    }),
                    _ => None,
                })
                .ok_or_else(|| "no Window float after the rem size".to_owned())
        } else {
            let bytes = image.read(start, end - start).ok_or("caller not decoded")?;
            let mut decoder = Decoder::with_ip(64, bytes, start as u64, DecoderOptions::NONE);
            let mut preceding = [0; 3];
            while decoder.can_decode() && decoder.ip() < call as u64 {
                preceding.rotate_left(1);
                preceding[2] = decoder.position();
                let _ = decoder.decode();
            }
            if !decoder.can_decode() || decoder.ip() != call as u64 {
                return Err("call not decoded".to_owned());
            }
            let before = &bytes[preceding[0]..decoder.position()];
            let argument = locate::abi(image).0[0];
            let window = Decoder::with_ip(64, before, (start + preceding[0]) as u64, DecoderOptions::NONE)
                .into_iter()
                .filter(|ins| {
                    ins.mnemonic() == Mnemonic::Mov && ins.op0_register() == argument && ins.op1_register().is_gpr64()
                })
                .map(|ins| ins.op1_register())
                .last()
                .filter(|&window| !matches!(window, Register::RSP | Register::RBP))
                .ok_or("Window not passed from a register")?;
            let _ = decoder.decode();
            decoder
                .into_iter()
                .take(8)
                .find_map(|ins| {
                    (matches!(ins.mnemonic(), Mnemonic::Movss | Mnemonic::Movd)
                        && ins.op1_kind() == OpKind::Memory
                        && ins.memory_base() == window
                        && ins.memory_index() == Register::None
                        && ins.memory_size().size() == 4)
                        .then(|| ins.memory_displacement64() as usize)
                })
                .ok_or_else(|| "no Window float after the rem size".to_owned())
        }
    })
    .named("Window scale factor")
    .ok()
}

#[test]
fn surface_transform_locates_device_scale() {
    use crate::utils::pins::{Offset, Pins};
    for fixture in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(fixture) else {
            continue;
        };
        let scale = window_scale(&image).unwrap_or_else(|| panic!("{fixture}: native Window device scale unavailable"));
        Pins::open(&image, "surface.device_scale").pin("window_offset", Offset(scale));
    }
}

#[test]
fn surface_transform_locates_native_paint_retention() {
    for fixture in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(fixture) else {
            continue;
        };
        let replay = Replay::locate(&image).unwrap_or_else(|| panic!("{fixture}: native paint replay unavailable"));
        assert_eq!(
            replay.operation_size, OPERATION_SIZE,
            "{fixture}: unsupported paint record size"
        );
        let sprites = sprite::SpritePaint::locate(&image, replay.entry)
            .unwrap_or_else(|| panic!("{fixture}: native sprite geometry unavailable"));
        assert!(
            Retention::locate(&image, &replay, &sprites).is_some(),
            "{fixture}: native culling and cache reservation unavailable",
        );
        crate::utils::arguments::forwards(&image, sprites.insertion, 2)
            .unwrap_or_else(|error| panic!("{fixture}: {}", error.describe("GPUI sprite insert")));
    }
}

#[test]
fn surface_transform_keeps_cached_sprite_input() {
    let old = [12; MATRIX_SIZE];
    let new = [34; MATRIX_SIZE];
    let mut record = [0u8; OPERATION_SIZE];
    record[..8].copy_from_slice(&6u64.to_ne_bytes());
    record[sprite::MATRIX..sprite::MATRIX + MATRIX_SIZE].copy_from_slice(&new);
    let mut scene = [1usize, record.as_mut_ptr() as usize, 1];
    let cached = CachedField {
        length: 0,
        tag: 6,
        offset: sprite::MATRIX,
        size: MATRIX_SIZE,
        original: old,
        projected: new,
    };
    // SAFETY: scene contains an initialized one-entry Vec header to the test record.
    unsafe { restore_cached(scene.as_mut_ptr().cast(), 0, cached) };
    assert_eq!(record[sprite::MATRIX..sprite::MATRIX + MATRIX_SIZE], old);
}

#[test]
fn surface_transform_projects_native_quad_bounds_at_device_scale() {
    let paint = Paint {
        scene: 0,
        transform: Affine {
            scale: [-0.5, 1.0],
            offset: [210.0, -6.0],
        },
        device_scale: 2.0,
        clip: None,
        own_mask: None,
        capture: None,
        replay_clip: None,
    };
    let bounds = [200.0, 40.0, 80.0, 24.0];
    assert_eq!(project_quad(bounds, paint), Some([280.0, 28.0, 40.0, 24.0]));

    let cached = CachedField {
        length: 0,
        tag: 1,
        offset: sprite::QUAD_BOUNDS,
        size: 16,
        original: [12; MATRIX_SIZE],
        projected: [34; MATRIX_SIZE],
    };
    let mut record = [0u8; OPERATION_SIZE];
    record[..8].copy_from_slice(&1u64.to_ne_bytes());
    record[sprite::QUAD_BOUNDS..sprite::QUAD_BOUNDS + 16].fill(34);
    record[sprite::QUAD_BOUNDS + 16..].fill(91);
    let mut scene = [1usize, record.as_mut_ptr() as usize, 1];
    // SAFETY: the test provides the append record and a matching cache field.
    unsafe { restore_cached(scene.as_mut_ptr().cast(), 0, cached) };
    assert_eq!(record[sprite::QUAD_BOUNDS..sprite::QUAD_BOUNDS + 16], [12; 16]);
    assert!(record[sprite::QUAD_BOUNDS + 16..].iter().all(|&byte| byte == 91));
}
