use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::MaybeUninit;
use std::ops::Range;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{Image, Records, lookup};
use crate::components::gpui::{
    surface_animation,
    surface_cache_accesses::{Accesses, ReplayAccesses},
    surface_scene::clip::{ClipBoundary, MaskStack},
    surface_transform::{Affine, belongs_to_replay},
};
use crate::utils::hook::Hook;

mod insert;

const BOUNDS: usize = size_of::<usize>();
const CLIP: usize = BOUNDS + size_of::<[f32; 4]>();
const STRIDE: usize = 48;
type HitTest = unsafe extern "C-unwind" fn(*mut u8, *const u8, f32, f32);
type Transforms = HashMap<usize, HitTransform>;

struct HitTransform {
    geometry: Affine,
    clips: Vec<HitClip>,
}
struct HitClip {
    boundary: ClipBoundary,
    transform: Affine,
    raw: Option<[f32; 4]>,
}

impl HitClip {
    fn project(&self, clip: [f32; 4]) -> [f32; 4] {
        let exact = self
            .raw
            .and_then(|raw| self.boundary.project_raw(raw, clip, self.transform, f32::EPSILON));
        exact
            .or_else(|| self.boundary.project(clip, self.transform, f32::EPSILON))
            .unwrap_or(clip)
    }
}

type ReusePrepaint = unsafe extern "C-unwind" fn(usize, usize, usize, usize, usize) -> usize;

struct Sites {
    records: Records,
    next: usize,
    frame_size: usize,
    range_end: usize,
    hitboxes: usize,
    masks: Option<MaskStack>,
    accesses: Option<Accesses>,
}

impl Sites {
    fn resolve(image: &Image, next: usize, masks: Option<MaskStack>) -> Result<Self, String> {
        let records = Records::resolve(image)?;
        let frame_size = next.checked_sub(records.rendered).ok_or("invalid next frame offset")?;
        let hitboxes = records
            .storage
            .checked_sub(records.rendered)
            .ok_or("invalid hitbox offset")?;
        if records.stride != STRIDE
            || hitboxes + size_of::<usize>() * 2 > frame_size
            || lookup::next_frame(image, records.lookup) != Some(next)
        {
            return Err("native next frame hit testing unavailable".into());
        }
        let accesses = Accesses::prepaint(image, records.reuse_prepaint, frame_size);
        let range_end = accesses.map_or(0x50, Accesses::snapshot_size);
        if range_end < size_of::<usize>()
            || !lookup::verifies_cached_hitboxes(image, records.reuse_prepaint, next + hitboxes, range_end)
        {
            return Err("native hitbox cache range unavailable".into());
        }
        Ok(Self {
            records,
            next,
            frame_size,
            range_end,
            hitboxes,
            masks,
            accesses,
        })
    }
}

static SITES: OnceLock<Sites> = OnceLock::new();
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static REUSE_PREPAINT: AtomicUsize = AtomicUsize::new(0);
static INSERT: AtomicUsize = AtomicUsize::new(0);

#[repr(C)]
struct NativeHitbox([MaybeUninit<u64>; STRIDE / size_of::<u64>()]);

type Insert = unsafe extern "C-unwind" fn(usize, *const [f32; 4], usize) -> NativeHitbox;

struct ActiveMask {
    window: usize,
    interactivity: usize,
    bounds: [f32; 4],
    initial_depth: usize,
    raw: Option<[f32; 4]>,
    hits: HashMap<usize, [f32; 4]>,
}

struct ScopedScale {
    hits: Range<usize>,
    accesses: Option<Range<usize>>,
    owner: Option<Box<[u64]>>,
    transform: Affine,
    clip: Option<ClipBoundary>,
    raw_clips: HashMap<usize, [f32; 4]>,
}

#[derive(Default)]
struct Pending {
    window: usize,
    transforms: Transforms,
    scales: Vec<ScopedScale>,
}

struct Rendered {
    buffer: *const u8,
    transforms: Transforms,
    scales: Vec<ScopedScale>,
}

thread_local! {
    static ACTIVE_MASK: RefCell<Option<ActiveMask>> = const { RefCell::new(None) };
    static PENDING: RefCell<Pending> = RefCell::new(Pending::default());
    static RENDERED: RefCell<HashMap<usize, Rendered>> = RefCell::new(HashMap::new());
}

pub(in crate::components::gpui) fn install(
    image: &Image,
    next: usize,
    masks: Option<MaskStack>,
    exact_masks: bool,
) -> Result<(), String> {
    let sites = Sites::resolve(image, next, masks)?;
    if sites.accesses.is_none() {
        crate::log("surface classes: cached prepaint access ranges unavailable");
    }
    let entry = sites.records.lookup;
    let reuse = sites.records.reuse_prepaint;
    let hitboxes = sites.hitboxes + next;
    SITES.set(sites).map_err(|_| "GPUI hit testing already initialized")?;
    // SAFETY: the mouse and draw callers agree on the explicit output,
    // borrowed Frame, and two scalar position inputs.
    let hook = unsafe { Hook::install(entry, hit_test as *const () as usize, &ORIGINAL)? };
    std::mem::forget(hook);
    if let Err(error) = install_reuse(image, reuse) {
        crate::log(&format!("surface classes: cached hit transforms unavailable, {error}"));
    }
    if let Some(masks) = masks.filter(|_| exact_masks)
        && let Err(error) = install_insert(image, hitboxes, masks)
    {
        crate::log(&format!("surface classes: native hitbox overflow unavailable, {error}"));
    }
    Ok(())
}

fn install_reuse(image: &Image, entry: usize) -> Result<(), String> {
    crate::utils::arguments::forwards(image, entry, 5)
        .map_err(|error| error.describe("GPUI Window::reuse_prepaint"))?;
    // SAFETY: argument validation and the cached hitbox loop locate the
    // native replay entry. The replacement forwards every argument.
    let hook = unsafe { Hook::install(entry, reuse_prepaint as *const () as usize, &REUSE_PREPAINT)? };
    std::mem::forget(hook);
    Ok(())
}

fn install_insert(image: &Image, hitboxes: usize, masks: MaskStack) -> Result<(), String> {
    let entry = insert::locate(image, hitboxes, masks.pointer()).ok_or("native hitbox insertion unavailable")?;
    // SAFETY: the locator verifies the bounds pointer, containing Window,
    // behavior field and 48-byte indirect result in the native producer.
    let hook = unsafe { Hook::install(entry, insert_hitbox as *const () as usize, &INSERT)? };
    std::mem::forget(hook);
    Ok(())
}

pub(in crate::components::gpui) fn remember_overflow(
    window: usize,
    interactivity: usize,
    calculate: impl FnOnce(&[f32; 4]) -> Option<[f32; 4]>,
) {
    ACTIVE_MASK.with_borrow_mut(|mask| {
        if let Some(mask) = mask
            .as_mut()
            .filter(|mask| mask.window == window && mask.interactivity == interactivity)
        {
            mask.raw = calculate(&mask.bounds);
        }
    });
}

unsafe extern "C-unwind" fn insert_hitbox(window: usize, bounds: *const [f32; 4], behavior: usize) -> NativeHitbox {
    // SAFETY: Hook::install publishes the validated native trampoline.
    let original: Insert = unsafe { std::mem::transmute(INSERT.load(Ordering::Acquire)) };
    let before = ACTIVE_MASK.with_borrow(|active| {
        let active = active.as_ref().filter(|mask| mask.window == window)?;
        let raw = active.raw?;
        let sites = SITES.get()?;
        // SAFETY: the native insert call still borrows the associated Window.
        let (depth, mask) = unsafe { sites.masks?.current_with_depth(window) }?;
        if depth.checked_sub(active.initial_depth) != Some(1) {
            return None;
        }
        let frame = (window + sites.next) as *const u8;
        let hits = unsafe { Hitboxes::read(frame, sites.hitboxes) }?;
        Some((sites, frame, hits.len, active.interactivity, raw, mask))
    });
    let result = unsafe { original(window, bounds, behavior) };
    let Some((sites, frame, start, interactivity, raw, mask)) = before else {
        return result;
    };
    // SAFETY: insertion returned while Window and its next frame are live.
    let Some(hits) = (unsafe { Hitboxes::read(frame, sites.hitboxes) }) else {
        return result;
    };
    if hits.len.checked_sub(start) != Some(1) {
        return result;
    }
    // SAFETY: the producer initialized the native ID and appended its hitbox.
    let returned = unsafe { result.0[0].assume_init() } as usize;
    let clip = unsafe {
        hits.buffer
            .add(start * STRIDE + CLIP)
            .cast::<[f32; 4]>()
            .read_unaligned()
    };
    if hits.ids(start).next() == Some(returned) && clip == mask {
        ACTIVE_MASK.with_borrow_mut(|active| {
            if let Some(mask) = active
                .as_mut()
                .filter(|mask| mask.window == window && mask.interactivity == interactivity)
            {
                mask.hits.insert(returned, raw);
            }
        });
    }
    result
}

struct DrawScope(Pending);

/// The native draw entry borrows the GPUI Window until it commits its frame.
pub(in crate::components::gpui) unsafe fn with_draw<T>(window: usize, draw: impl FnOnce() -> T) -> T {
    if window == 0 || ORIGINAL.load(Ordering::Acquire) == 0 {
        return draw();
    }
    let Some(sites) = SITES.get() else { return draw() };
    if !crate::plugin_api::surface_classes::active() {
        RENDERED.with_borrow_mut(|windows| windows.remove(&(window + sites.records.rendered)));
        return draw();
    }
    let scope = DrawScope(PENDING.replace(Pending {
        window,
        ..Pending::default()
    }));
    let result = draw();
    // SAFETY: the draw just committed and the caller still owns the Window.
    unsafe { scope.commit(window, sites) };
    result
}

impl DrawScope {
    unsafe fn commit(&self, window: usize, sites: &Sites) {
        let (mut transforms, scales) = PENDING.with_borrow_mut(|pending| {
            (
                std::mem::take(&mut pending.transforms),
                std::mem::take(&mut pending.scales),
            )
        });
        // SAFETY: Window::draw returned and the caller still borrows the Window.
        let rendered = unsafe { Hitboxes::read((window + sites.records.rendered) as *const u8, sites.hitboxes) }
            .filter(|_| !transforms.is_empty())
            .and_then(|hits| {
                let mut live = Transforms::new();
                for id in hits.ids(0) {
                    if let Some(transform) = transforms.remove(&id) {
                        live.insert(id, transform);
                    }
                }
                (!live.is_empty()).then_some(Rendered {
                    buffer: hits.buffer,
                    transforms: live,
                    scales,
                })
            });
        RENDERED.with_borrow_mut(|windows| {
            let frame = window + sites.records.rendered;
            if let Some(rendered) = rendered {
                windows.insert(frame, rendered);
            } else {
                windows.remove(&frame);
            }
        });
    }
}

impl Drop for DrawScope {
    fn drop(&mut self) {
        PENDING.replace(std::mem::take(&mut self.0));
    }
}

pub(in crate::components::gpui) struct Prepaint {
    window: usize,
    start: usize,
    access_start: Option<usize>,
    owner: Option<Box<[u64]>>,
    transform: Affine,
    clip: Option<ClipBoundary>,
    previous_mask: Option<Option<ActiveMask>>,
}

pub(in crate::components::gpui) unsafe fn prepaint(
    window: usize,
    interactivity: usize,
    bounds: [f32; 4],
    transform: Affine,
) -> Option<Prepaint> {
    if !PENDING.with_borrow(|pending| pending.window == window) {
        return None;
    }
    let sites = SITES.get()?;
    // SAFETY: the Drawable owns the live next frame throughout native prepaint.
    let hits = unsafe { Hitboxes::read((window + sites.next) as *const u8, sites.hitboxes) }?;
    let inherited = sites
        .masks
        .and_then(|masks| unsafe { masks.current_with_depth(window) });
    let clip = inherited.map(|(_, bounds)| ClipBoundary::fixed(bounds));
    let previous_mask = (INSERT.load(Ordering::Acquire) != 0).then(|| {
        let mask = inherited.map(|(initial_depth, _)| ActiveMask {
            window,
            interactivity,
            bounds,
            initial_depth,
            raw: None,
            hits: HashMap::new(),
        });
        ACTIVE_MASK.replace(mask)
    });
    Some(Prepaint {
        window,
        start: hits.len,
        access_start: sites.accesses.and_then(|accesses| unsafe { accesses.len(window) }),
        owner: unsafe { surface_animation::rendered_views(window) },
        transform,
        clip,
        previous_mask,
    })
}

impl Drop for Prepaint {
    fn drop(&mut self) {
        let raw_clips = self
            .previous_mask
            .take()
            .and_then(|previous| ACTIVE_MASK.replace(previous))
            .map_or_else(HashMap::new, |active| active.hits);
        let Some(sites) = SITES.get() else { return };
        // SAFETY: the scope ends while Drawable prepaint still owns Window.
        // Reread the header because appending descendants can move the buffer.
        let Some(hits) = (unsafe { Hitboxes::read((self.window + sites.next) as *const u8, sites.hitboxes) }) else {
            return;
        };
        PENDING.with_borrow_mut(|pending| {
            if pending.window == self.window {
                pending.add_scale(
                    &hits,
                    ScopedScale {
                        hits: self.start..hits.len,
                        accesses: self.access_start.and_then(|start| {
                            let end = unsafe { sites.accesses?.len(self.window) }?;
                            (start <= end).then_some(start..end)
                        }),
                        owner: self.owner.take(),
                        transform: self.transform,
                        clip: self.clip,
                        raw_clips,
                    },
                );
            }
        });
    }
}

impl Pending {
    fn add_scale(&mut self, hits: &Hitboxes, scale: ScopedScale) {
        if scale.hits.is_empty() {
            return;
        }
        for id in hits.ids(scale.hits.start).take(scale.hits.len()) {
            let entry = self
                .transforms
                .entry(id)
                .and_modify(|child| child.geometry = scale.transform.then(child.geometry))
                .or_insert_with(|| HitTransform {
                    geometry: scale.transform,
                    clips: Vec::new(),
                });
            entry.clips.extend(scale.clip.map(|boundary| HitClip {
                boundary,
                transform: scale.transform,
                raw: scale.raw_clips.get(&id).copied(),
            }));
        }
        self.scales.push(scale);
    }
}

unsafe extern "C-unwind" fn reuse_prepaint(
    out: usize,
    window: usize,
    range: usize,
    context: usize,
    app: usize,
) -> usize {
    // SAFETY: the native replay hook stores the validated trampoline.
    let original: ReusePrepaint = unsafe { std::mem::transmute(REUSE_PREPAINT.load(Ordering::Acquire)) };
    let before = SITES
        .get()
        .filter(|_| range != 0 && PENDING.with_borrow(|pending| pending.window == window))
        .and_then(|sites| {
            // SAFETY: the native replay keeps this range live through the
            // call. Both indices and the next vector were validated.
            unsafe {
                let range = range as *const u8;
                let start = range.cast::<usize>().read_unaligned();
                let end = range.add(sites.range_end).cast::<usize>().read_unaligned();
                let hits = Hitboxes::read((window + sites.next) as *const u8, sites.hitboxes)?;
                let accesses = sites
                    .accesses
                    .and_then(|accesses| accesses.begin_replay(window, range as usize));
                (start < end).then_some((sites, hits.len, start..end, accesses))
            }
        });
    let result = unsafe { original(out, window, range, context, app) };
    if let Some((sites, start, source, accesses)) = before {
        // SAFETY: GPUI still owns the Window and has finished copying hitboxes.
        unsafe { inherit_replayed_scales(window, start, source, accesses, sites) };
    }
    result
}

unsafe fn inherit_replayed_scales(
    window: usize,
    start: usize,
    source: Range<usize>,
    accesses: Option<ReplayAccesses>,
    sites: &Sites,
) {
    let old_frame = window + sites.records.rendered;
    RENDERED.with_borrow(|windows| {
        let Some(older) = windows.get(&old_frame) else { return };
        let previous = unsafe { Hitboxes::read(old_frame as *const u8, sites.hitboxes) };
        let next = unsafe { Hitboxes::read((window + sites.next) as *const u8, sites.hitboxes) };
        let (Some(previous), Some(next)) = (previous, next) else {
            return;
        };
        if previous.buffer != older.buffer
            || source.end > previous.len
            || next.len.checked_sub(start) != Some(source.len())
            || !previous.ids(source.start).take(source.len()).eq(next.ids(start))
        {
            return;
        }
        // SAFETY: the replay runs inside the Window's current native view.
        let view = unsafe { surface_animation::rendered_views(window) };
        let accesses = accesses.filter(|replay| {
            sites
                .accesses
                .and_then(|accesses| unsafe { accesses.len(window) })
                .is_some_and(|end| replay.matches_destination(end))
        });
        PENDING.with_borrow_mut(|pending| {
            for scale in &older.scales {
                let evidence = accesses.as_ref().zip(scale.accesses.as_ref());
                if let Some(hits) = replayed_descendant(
                    &source,
                    start,
                    &scale.hits,
                    scale.owner.as_deref(),
                    view.as_deref(),
                    evidence.map(|(replay, scope)| (scope, replay.source())),
                ) {
                    pending.add_scale(
                        &next,
                        ScopedScale {
                            hits,
                            accesses: evidence.and_then(|(replay, scope)| replay.rebase(scope)),
                            owner: scale.owner.clone(),
                            transform: scale.transform,
                            clip: scale.clip,
                            raw_clips: scale.raw_clips.clone(),
                        },
                    );
                }
            }
        });
    });
}

fn replayed_descendant(
    source: &Range<usize>,
    start: usize,
    child: &Range<usize>,
    owner: Option<&[u64]>,
    view: Option<&[u64]>,
    accesses: Option<(&Range<usize>, &Range<usize>)>,
) -> Option<Range<usize>> {
    belongs_to_replay(child, source, owner, view, accesses)
        .then(|| start + (child.start - source.start)..start + (child.end - source.start))
}

struct Hitboxes {
    buffer: *const u8,
    len: usize,
}

impl Hitboxes {
    unsafe fn read(frame: *const u8, offset: usize) -> Option<Self> {
        // SAFETY: native lookup verified the Frame and the Vec layout. The
        // caller keeps the frame alive for the duration of the snapshot.
        let header = unsafe { frame.add(offset).cast::<usize>() };
        let (capacity, buffer, len) = unsafe {
            (
                header.sub(1).read_unaligned(),
                header.cast::<*const u8>().read_unaligned(),
                header.add(1).read_unaligned(),
            )
        };
        (len <= capacity && capacity <= isize::MAX as usize / STRIDE && !buffer.is_null())
            .then_some(Self { buffer, len })
    }

    fn ids(&self, start: usize) -> impl Iterator<Item = usize> + '_ {
        // SAFETY: the caller still borrows the frame. Every native record
        // starts with the HitboxId checked by the locator.
        (start..self.len).map(|index| unsafe { self.buffer.add(index * STRIDE).cast::<usize>().read_unaligned() })
    }
}

struct Projection {
    frame: Vec<MaybeUninit<u128>>,
    _hitboxes: Vec<MaybeUninit<u128>>,
}

unsafe fn project(frame: *const u8, sites: &Sites, hits: &Hitboxes, transforms: &Transforms) -> Option<Projection> {
    let projected: Vec<_> = hits
        .ids(0)
        .enumerate()
        .filter_map(|(index, id)| {
            let transform = transforms.get(&id)?;
            let offset = index * STRIDE + BOUNDS;
            // SAFETY: the native copy and hit test use this initialized rectangle.
            let bounds = unsafe { hits.buffer.add(offset).cast::<[f32; 4]>().read_unaligned() };
            let rect = transform.geometry.bounds(bounds)?;
            let clip = unsafe {
                hits.buffer
                    .add(index * STRIDE + CLIP)
                    .cast::<[f32; 4]>()
                    .read_unaligned()
            };
            let clip = transform
                .clips
                .iter()
                .fold(clip, |current, scope| scope.project(current));
            Some((index, rect, clip))
        })
        .collect();
    if projected.is_empty() {
        return None;
    }
    let mut hitboxes = vec![MaybeUninit::<u128>::uninit(); (hits.len * STRIDE).div_ceil(16)];
    let mut shadow = vec![MaybeUninit::<u128>::uninit(); sites.frame_size.div_ceil(16)];
    // SAFETY: the two native frames are adjacent and the locator verified both
    // addresses. Copy padding as raw storage. Share read-only native data for
    // this lookup and substitute only the hitbox Vec. Neither scratch buffer
    // owns native objects or runs their destructors.
    unsafe {
        let data = hitboxes.as_mut_ptr().cast::<u8>();
        data.copy_from_nonoverlapping(hits.buffer, hits.len * STRIDE);
        for (index, bounds, clip) in projected {
            let record = data.add(index * STRIDE);
            record.add(BOUNDS).cast::<[f32; 4]>().write_unaligned(bounds);
            record.add(CLIP).cast::<[f32; 4]>().write_unaligned(clip);
        }
        let frame_copy = shadow.as_mut_ptr().cast::<u8>();
        frame_copy.copy_from_nonoverlapping(frame, sites.frame_size);
        let header = frame_copy.add(sites.hitboxes).cast::<usize>();
        header.sub(1).write_unaligned(hits.len);
        header.cast::<*const u8>().write_unaligned(data);
    }
    Some(Projection {
        frame: shadow,
        _hitboxes: hitboxes,
    })
}

unsafe extern "C-unwind" fn hit_test(out: *mut u8, frame: *const u8, x: f32, y: f32) {
    // SAFETY: the installer published the trampoline before the redirect.
    let original: HitTest = unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    let projection = SITES
        .get()
        .filter(|_| crate::plugin_api::surface_classes::active())
        .and_then(|sites| {
            let addr = frame as usize;
            PENDING.with_borrow(|pending| {
                if pending.window.checked_add(sites.next) == Some(addr) && !pending.transforms.is_empty() {
                    let hits = unsafe { Hitboxes::read(frame, sites.hitboxes) }?;
                    return unsafe { project(frame, sites, &hits, &pending.transforms) };
                }
                RENDERED.with_borrow(|windows| {
                    let rendered = windows.get(&addr)?;
                    let hits = unsafe { Hitboxes::read(frame, sites.hitboxes) }?;
                    if hits.buffer != rendered.buffer {
                        return None;
                    }
                    unsafe { project(frame, sites, &hits, &rendered.transforms) }
                })
            })
        });
    let frame = projection.as_ref().map_or(frame, |copy| copy.frame.as_ptr().cast());
    // SAFETY: the native routine reads the Frame while the scratch storage
    // and the original live Frame are both valid. The output still belongs to GPUI.
    unsafe { original(out, frame, x, y) };
}

#[test]
fn surface_transform_replays_cached_descendants_under_the_current_ancestor() {
    let source = 4..10;
    let start = 16;
    let replay = |child, owner, view, accesses| replayed_descendant(&source, start, child, owner, view, accesses);
    assert_eq!(replay(&(5..8), None, None, None), Some(17..20));
    assert_eq!(replay(&(4..9), None, None, None), Some(16..21));
    assert_eq!(replay(&(3..10), None, None, None), None);
    assert_eq!(replay(&source, None, None, None), None);
    assert_eq!(replay(&(8..11), None, None, None), None);
    assert_eq!(replay(&source, Some(&[4, 8, 11]), Some(&[4, 8]), None), Some(16..22));
    assert_eq!(replay(&source, Some(&[4]), Some(&[4, 8]), None), None);
    assert_eq!(replay(&source, Some(&[3, 8, 11]), Some(&[4, 8]), None), None);
    assert_eq!(
        replay(&source, Some(&[4, 8]), Some(&[4, 8]), Some((&(14..18), &(13..18)))),
        Some(16..22)
    );
    assert_eq!(
        replay(&(3..11), Some(&[4, 8]), Some(&[4, 8]), Some((&(14..18), &(13..18)))),
        None
    );
    assert_eq!(replay(&(4..9), None, None, Some((&(12..18), &(13..18)))), None);
    assert_eq!(
        replay(&source, Some(&[4, 8]), Some(&[4, 8]), Some((&(13..18), &(13..18)))),
        None
    );
}

#[test]
fn surface_transform_projects_bounds_and_clip_in_the_native_hit_test_copy() {
    for fixture in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
        let Some((_fixture, image)) = crate::utils::image::testing::load(fixture) else {
            continue;
        };
        let records = Records::resolve(&image).unwrap_or_else(|error| panic!("{fixture}: {error}"));
        let next =
            lookup::next_frame(&image, records.lookup).unwrap_or_else(|| panic!("{fixture}: next frame unavailable"));
        let sites = Sites::resolve(&image, next, None).unwrap_or_else(|error| panic!("{fixture}: {error}"));
        assert!(
            sites.accesses.is_some(),
            "{fixture}: native element-state access log unavailable"
        );
        crate::utils::arguments::forwards(&image, sites.records.reuse_prepaint, 5)
            .unwrap_or_else(|error| panic!("{fixture}: {}", error.describe("GPUI Window::reuse_prepaint")));
        let masks = MaskStack::resolve(&image).unwrap_or_else(|| panic!("{fixture}: content mask stack unavailable"));
        let insertion = insert::locate(&image, sites.hitboxes + sites.next, masks.pointer())
            .unwrap_or_else(|| panic!("{fixture}: native hitbox insertion unavailable"));
        crate::utils::pins::Pins::open(&image, "surface.hitbox").address("insertion", insertion);
        let mut frame = vec![0u128; sites.frame_size.div_ceil(16)];
        let mut hitboxes = [0u128; 6];
        let records = hitboxes.as_mut_ptr().cast::<u8>();
        let header = unsafe { frame.as_mut_ptr().cast::<u8>().add(sites.hitboxes).cast::<usize>() };
        let bounds = [20.0f32, 30.0, 40.0, 50.0];
        let clip = [0.0f32, 0.0, 40.0, 120.0];
        unsafe {
            header.sub(1).write_unaligned(2);
            header.cast::<*const u8>().write_unaligned(records);
            header.add(1).write_unaligned(2);
            records.cast::<usize>().write_unaligned(7);
            records.add(STRIDE).cast::<usize>().write_unaligned(8);
            records.add(BOUNDS).cast::<[f32; 4]>().write_unaligned(bounds);
            records
                .add(BOUNDS + size_of::<[f32; 4]>())
                .cast::<[f32; 4]>()
                .write_unaligned(clip);
        }
        let frame = frame.as_ptr().cast();
        let hits = unsafe { Hitboxes::read(frame, sites.hitboxes) }.unwrap();
        let mut pending = Pending::default();
        pending.add_scale(
            &hits,
            ScopedScale {
                hits: 0..1,
                accesses: None,
                owner: None,
                transform: Affine {
                    scale: [-0.5, 1.0],
                    offset: [50.0, 0.0],
                },
                clip: Some(ClipBoundary::fixed([0.0, 0.0, 100.0, 120.0])),
                raw_clips: HashMap::from([(7, [-10.0, 0.0, 50.0, 140.0])]),
            },
        );
        let shadow = unsafe { project(frame, &sites, &hits, &pending.transforms) }.unwrap();
        let copy = unsafe { Hitboxes::read(shadow.frame.as_ptr().cast(), sites.hitboxes) }.unwrap();
        assert_eq!(copy.ids(0).collect::<Vec<_>>(), [7, 8]);
        assert_eq!(
            unsafe { copy.buffer.add(BOUNDS).cast::<[f32; 4]>().read_unaligned() },
            [20.0, 30.0, 20.0, 50.0]
        );
        assert_eq!(
            unsafe { records.add(BOUNDS).cast::<[f32; 4]>().read_unaligned() },
            bounds
        );
        assert_eq!(
            unsafe {
                copy.buffer
                    .add(BOUNDS + size_of::<[f32; 4]>())
                    .cast::<[f32; 4]>()
                    .read_unaligned()
            },
            [30.0, 0.0, 25.0, 120.0]
        );
        assert_eq!(unsafe { records.add(CLIP).cast::<[f32; 4]>().read_unaligned() }, clip);
        assert_eq!(
            unsafe { std::slice::from_raw_parts(copy.buffer.add(STRIDE), STRIDE) },
            unsafe { std::slice::from_raw_parts(records.add(STRIDE), STRIDE) }
        );
    }
}
