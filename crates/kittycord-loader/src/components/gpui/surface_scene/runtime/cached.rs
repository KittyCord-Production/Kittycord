use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{Affine, Hook, Image, OPERATION_SIZE, PAINT, PaintScope, RawClip, SITES, Sites, paint_for};

use crate::components::gpui::{
    surface_animation,
    surface_cache_accesses::{Accesses, ReplayAccesses},
    surface_transform::belongs_to_replay,
};

type Replay = unsafe extern "C-unwind" fn(*mut u8, usize, usize, *const u8);
type WindowReplay = unsafe extern "C-unwind" fn(usize, usize);
static WINDOW_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static ACCESS_LOG: OnceLock<Accesses> = OnceLock::new();
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone)]
struct Scale {
    operations: Range<usize>,
    owner: Option<Box<[u64]>>,
    accesses: Option<Range<usize>>,
    transform: Affine,
    clips: Vec<(usize, RawClip)>,
}

#[derive(Default)]
struct Pending {
    window: usize,
    scales: Vec<Scale>,
    next_scope: usize,
    clips: HashMap<usize, Vec<(usize, RawClip)>>,
}

struct Rendered {
    buffer: *const u8,
    scales: Vec<Scale>,
}

thread_local! {
    static REPLAY_ACCESSES: RefCell<Option<(usize, ReplayAccesses)>> = const { RefCell::new(None) };
    static PENDING: RefCell<Pending> = RefCell::new(Pending::default());
    static RENDERED: RefCell<HashMap<usize, Rendered>> = RefCell::new(HashMap::new());
}

pub(super) fn install(image: &Image, entry: usize) -> Result<(), String> {
    // SAFETY: the resolver matches the two range arguments and the live
    // Scene pointers in the replay body and its native caller.
    let hook = unsafe { Hook::install(entry, replay as *const () as usize, &ORIGINAL)? };
    std::mem::forget(hook);
    if let Err(error) = install_access_log(image) {
        crate::log(&format!(
            "surface classes: cached paint access ranges unavailable, {error}"
        ));
    }
    Ok(())
}

fn install_access_log(image: &Image) -> Result<(), String> {
    let sites = SITES.get().ok_or("native paint sites unavailable")?;
    let entry = sites.replay.window_reuse;
    let step = sites.replay.next_scene - sites.replay.rendered_scene;
    let accesses = Accesses::paint(image, entry, step).ok_or("native paint access log unavailable")?;
    crate::utils::arguments::forwards(image, entry, 2).map_err(|error| error.describe("GPUI Window::reuse_paint"))?;
    ACCESS_LOG
        .set(accesses)
        .map_err(|_| "native paint access log already initialized")?;
    // SAFETY: the locator verified the native Window and snapshot arguments,
    // and the ABI check confirmed that both can be forwarded.
    let hook = unsafe { Hook::install(entry, window_replay as *const () as usize, &WINDOW_ORIGINAL)? };
    std::mem::forget(hook);
    Ok(())
}

struct RestoreAccesses(Option<(usize, ReplayAccesses)>);

impl Drop for RestoreAccesses {
    fn drop(&mut self) {
        REPLAY_ACCESSES.replace(self.0.take());
    }
}

unsafe extern "C-unwind" fn window_replay(window: usize, range: usize) {
    // SAFETY: the hook publishes the checked native Window::reuse_paint trampoline.
    let original: WindowReplay = unsafe { std::mem::transmute(WINDOW_ORIGINAL.load(Ordering::Acquire)) };
    let accesses = if window != 0 && PENDING.with_borrow(|pending| pending.window == window) {
        // SAFETY: the native call borrows the Window and its snapshot range.
        ACCESS_LOG
            .get()
            .and_then(|log| unsafe { log.begin_replay(window, range) })
    } else {
        None
    };
    let _restore = RestoreAccesses(REPLAY_ACCESSES.replace(accesses.map(|accesses| (window, accesses))));
    unsafe { original(window, range) };
}

struct Restore(Pending);

impl Drop for Restore {
    fn drop(&mut self) {
        PENDING.replace(std::mem::take(&mut self.0));
    }
}

/// Window::draw keeps the two native Scenes live through the frame swap.
pub(in crate::components::gpui) unsafe fn with_draw<T>(window: usize, draw: impl FnOnce() -> T) -> T {
    let Some(sites) = SITES.get() else { return draw() };
    if window == 0 || ORIGINAL.load(Ordering::Acquire) == 0 {
        return draw();
    }
    if !crate::plugin_api::surface_classes::active() {
        RENDERED.with_borrow_mut(|scenes| scenes.remove(&window));
        return draw();
    }
    let _restore = Restore(PENDING.replace(Pending {
        window,
        ..Pending::default()
    }));
    let result = draw();
    let mut scales = PENDING.with_borrow_mut(|pending| std::mem::take(&mut pending.scales));
    // SAFETY: the draw committed the new Scene and still owns the Window.
    let committed = unsafe { Operations::read((window + sites.replay.rendered_scene) as *const u8, sites) };
    let rendered = committed.and_then(|operations| {
        scales.retain(|scale| scale.operations.end <= operations.len);
        (!scales.is_empty()).then_some(Rendered {
            buffer: operations.buffer,
            scales,
        })
    });
    RENDERED.with_borrow_mut(|scenes| {
        if let Some(rendered) = rendered {
            scenes.insert(window, rendered);
        } else {
            scenes.remove(&window);
        }
    });
    result
}

pub(super) struct Scope {
    id: usize,
    window: usize,
    start: usize,
    access_start: Option<usize>,
    owner: Option<Box<[u64]>>,
    transform: Affine,
}

pub(super) unsafe fn begin_scope(window: usize, transform: Affine, sites: &Sites) -> Option<Scope> {
    let id = PENDING.with_borrow_mut(|pending| {
        if pending.window != window {
            return None;
        }
        let id = pending.next_scope;
        pending.next_scope = id.checked_add(1)?;
        Some(id)
    })?;
    // SAFETY: Drawable's paint call borrows the next Scene while this scope lives.
    let operations = unsafe { Operations::read((window + sites.replay.next_scene) as *const u8, sites) }?;
    Some(Scope {
        id,
        window,
        start: operations.len,
        access_start: ACCESS_LOG.get().and_then(|log| unsafe { log.len(window) }),
        owner: unsafe { surface_animation::rendered_views(window) },
        transform,
    })
}

impl Scope {
    pub(super) fn id(&self) -> usize {
        self.id
    }
}

pub(super) fn drawing(window: usize) -> bool {
    PENDING.with_borrow(|pending| pending.window == window)
}

pub(in crate::components::gpui) fn drawing_window() -> Option<usize> {
    PENDING.with_borrow(|pending| (pending.window != 0).then_some(pending.window))
}

pub(super) fn remember_clip(window: usize, scope: usize, index: usize, clip: RawClip) {
    PENDING.with_borrow_mut(|pending| {
        if pending.window == window {
            pending.clips.entry(scope).or_default().push((index, clip));
        }
    });
}

impl Drop for Scope {
    fn drop(&mut self) {
        let mut clips = PENDING.with_borrow_mut(|pending| {
            if pending.window == self.window {
                pending.clips.remove(&self.id).unwrap_or_default()
            } else {
                Vec::new()
            }
        });
        let Some(sites) = SITES.get() else { return };
        // SAFETY: Drawable still owns the Scene. Reread the cursor after paint.
        let Some(operations) =
            (unsafe { Operations::read((self.window + sites.replay.next_scene) as *const u8, sites) })
        else {
            return;
        };
        if self.start < operations.len {
            clips.retain(|(index, _)| (self.start..operations.len).contains(index));
            // SAFETY: the permit covers the same live Window as the Scene read above.
            let accesses = self.access_start.and_then(|start| {
                let end = unsafe { ACCESS_LOG.get()?.len(self.window) }?;
                (start <= end).then_some(start..end)
            });
            PENDING.with_borrow_mut(|pending| {
                if pending.window == self.window {
                    pending.scales.push(Scale {
                        operations: self.start..operations.len,
                        owner: self.owner.take(),
                        accesses,
                        transform: self.transform,
                        clips,
                    });
                }
            });
        }
    }
}

struct Operations {
    len: usize,
    buffer: *const u8,
}

impl Operations {
    unsafe fn read(scene: *const u8, sites: &Sites) -> Option<Self> {
        // SAFETY: the caller owns or borrows this live Scene and the replay
        // locator checked the Vec header and operation stride.
        let header = unsafe { scene.add(sites.replay.operations).cast::<usize>() };
        let (capacity, buffer, len) = unsafe {
            (
                header.read_unaligned(),
                header.add(1).cast::<*const u8>().read_unaligned(),
                header.add(2).read_unaligned(),
            )
        };
        (len <= capacity && capacity <= isize::MAX as usize / OPERATION_SIZE && !buffer.is_null())
            .then_some(Self { len, buffer })
    }
}

struct ReplayScales {
    window: usize,
    edges: Vec<usize>,
    scales: Vec<Scale>,
}

impl ReplayScales {
    fn new(
        window: usize,
        source: Range<usize>,
        scales: &[Scale],
        view: Option<&[u64]>,
        accesses: Option<&ReplayAccesses>,
    ) -> Option<Self> {
        let scales: Vec<_> = scales
            .iter()
            .filter_map(|scale| {
                let evidence = accesses.zip(scale.accesses.as_ref());
                if !belongs_to_replay(
                    &scale.operations,
                    &source,
                    scale.owner.as_deref(),
                    view,
                    evidence.map(|(replay, range)| (range, replay.source())),
                ) {
                    return None;
                }
                let mut scale = scale.clone();
                scale.accesses = evidence.and_then(|(replay, range)| replay.rebase(range));
                Some(scale)
            })
            .collect();
        if scales.is_empty() {
            return None;
        }
        let mut edges = vec![source.start, source.end];
        edges.extend(
            scales
                .iter()
                .flat_map(|scale| [scale.operations.start, scale.operations.end]),
        );
        edges.extend(
            scales
                .iter()
                .flat_map(|scale| scale.clips.iter().flat_map(|(index, _)| [*index, index + 1])),
        );
        edges.sort_unstable();
        edges.dedup();
        Some(Self { window, edges, scales })
    }

    fn transform(&self, start: usize) -> Option<Affine> {
        self.scales
            .iter()
            .filter(|scale| scale.operations.contains(&start))
            .map(|scale| scale.transform)
            .reduce(|child, parent| parent.then(child))
    }

    fn raw_clip(&self, index: usize) -> Option<RawClip> {
        self.scales.iter().find_map(|scale| {
            let found = scale.clips.binary_search_by_key(&index, |(index, _)| *index).ok()?;
            Some(scale.clips[found].1)
        })
    }

    fn output_scales<'a>(&'a self, positions: &'a [usize]) -> impl Iterator<Item = Scale> + 'a {
        self.scales.iter().filter_map(|scale| {
            let start = positions[self.edges.binary_search(&scale.operations.start).ok()?];
            let end = positions[self.edges.binary_search(&scale.operations.end).ok()?];
            (start < end).then_some(Scale {
                operations: start..end,
                owner: scale.owner.clone(),
                accesses: scale.accesses.clone(),
                transform: scale.transform,
                clips: scale
                    .clips
                    .iter()
                    .filter_map(|(index, clip)| {
                        let at = self.edges.binary_search(index).ok()?;
                        // Each exact clip was replayed as a single native operation.
                        // Culling leaves the two output cursors equal.
                        (positions[at + 1].checked_sub(positions[at]) == Some(1)).then_some((positions[at], *clip))
                    })
                    .collect(),
            })
        })
    }
}

unsafe extern "C-unwind" fn replay(scene: *mut u8, start: usize, end: usize, previous: *const u8) {
    // SAFETY: the hook publishes the verified replay trampoline.
    let original: Replay = unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    let Some(sites) = SITES.get() else {
        return unsafe { original(scene, start, end, previous) };
    };
    let window = PENDING.with_borrow(|pending| pending.window);
    if window == 0
        || scene as usize != window + sites.replay.next_scene
        || previous as usize != window + sites.replay.rendered_scene
    {
        return unsafe { original(scene, start, end, previous) };
    }
    let replay_scales = RENDERED.with_borrow(|scenes| {
        let cached = scenes.get(&window)?;
        // SAFETY: the Window still owns the rendered Scene for this replay.
        let operations = unsafe { Operations::read(previous, sites) }?;
        if operations.buffer != cached.buffer || start >= end || end > operations.len {
            return None;
        }
        let view = unsafe { surface_animation::rendered_views(window) };
        REPLAY_ACCESSES.with_borrow(|active| {
            let accesses = active.as_ref().and_then(|(owner, replay)| {
                if *owner != window {
                    return None;
                }
                // SAFETY: the verified Scene pointers belong to this Window.
                let len = unsafe { ACCESS_LOG.get()?.len(window) }?;
                replay.matches_destination(len).then_some(replay)
            });
            ReplayScales::new(window, start..end, &cached.scales, view.as_deref(), accesses)
        })
    });
    let Some(replay_scales) = replay_scales else {
        return unsafe { original(scene, start, end, previous) };
    };
    // SAFETY: endpoints stay within the verified source range. Replay reads
    // the previous Scene and keeps layer state on the same destination Scene
    // across ranges. Every native operation is replayed in its original order.
    unsafe { replay_ranges(scene, previous, sites, replay_scales, original) };
}

unsafe fn replay_ranges(scene: *mut u8, previous: *const u8, sites: &Sites, scales: ReplayScales, original: Replay) {
    let mut positions = Vec::with_capacity(scales.edges.len());
    for endpoints in scales.edges.windows(2) {
        let (start, end) = (endpoints[0], endpoints[1]);
        // SAFETY: the launcher keeps the destination Scene live across replay.
        positions.push(unsafe { Operations::read(scene, sites) }.map(|operations| operations.len));
        let _paint = scales
            .transform(start)
            .and_then(|transform| unsafe { paint_for(scales.window, transform, sites, false) })
            .map(|mut paint| {
                paint.replay_clip = scales.raw_clip(start);
                PaintScope {
                    previous: PAINT.replace(Some(paint)),
                    _cached: None,
                    _viewport: None,
                }
            });
        unsafe { original(scene, start, end, previous) };
    }
    positions.push(unsafe { Operations::read(scene, sites) }.map(|operations| operations.len));
    let Some(positions) = positions.into_iter().collect::<Option<Vec<_>>>() else {
        return;
    };
    PENDING.with_borrow_mut(|pending| {
        if pending.window == scales.window {
            pending.scales.extend(scales.output_scales(&positions));
        }
    });
}

#[test]
fn surface_transform_replays_cached_paint_in_order_and_rebases_culled_operations() {
    let inner = Affine {
        scale: [0.5, 1.0],
        offset: [20.0, 0.0],
    };
    let outer = Affine {
        scale: [0.5, 1.0],
        offset: [60.0, 0.0],
    };
    let scopes = [
        Scale {
            operations: 5..7,
            owner: None,
            accesses: None,
            transform: inner,
            clips: Vec::new(),
        },
        Scale {
            operations: 3..9,
            owner: None,
            accesses: None,
            transform: outer,
            clips: Vec::new(),
        },
        Scale {
            operations: 2..10,
            owner: None,
            accesses: None,
            transform: outer,
            clips: Vec::new(),
        },
    ];
    let replay = ReplayScales::new(1, 2..10, &scopes, None, None).unwrap();
    assert_eq!(replay.edges, [2, 3, 5, 7, 9, 10]);
    assert!(replay.transform(2).is_none());
    assert_eq!(
        replay
            .transform(3)
            .and_then(|transform| transform.bounds([40.0, 10.0, 20.0, 30.0])),
        Some([80.0, 10.0, 10.0, 30.0])
    );
    assert_eq!(
        replay
            .transform(5)
            .and_then(|transform| transform.bounds([40.0, 10.0, 20.0, 30.0])),
        Some([80.0, 10.0, 5.0, 30.0])
    );
    assert!(replay.transform(9).is_none());
    let ranges: Vec<_> = replay
        .output_scales(&[20, 21, 23, 23, 24, 25])
        .map(|scale| scale.operations)
        .collect();
    assert_eq!(ranges.as_slice(), std::slice::from_ref(&(21..24)));
}

#[test]
fn surface_transform_replays_coincident_ranges_only_from_nested_native_views() {
    let scale = |views: &[u64], offset| Scale {
        operations: 2..4,
        owner: Some(views.into()),
        accesses: None,
        transform: Affine {
            scale: [1.0, 1.0],
            offset: [offset, 0.0],
        },
        clips: Vec::new(),
    };
    let scopes = [scale(&[5, 10, 12], 25.0), scale(&[5, 10], 50.0), scale(&[5], 80.0)];
    let replay = ReplayScales::new(1, 2..4, &scopes, Some(&[5, 10]), None).unwrap();
    assert_eq!(replay.transform(2).unwrap().offset, [25.0, 0.0]);
    assert_eq!(replay.output_scales(&[14, 16]).count(), 1);
    assert!(ReplayScales::new(1, 2..4, &scopes, Some(&[5, 11]), None).is_none());
}

#[test]
fn surface_transform_replays_raw_clips_and_drops_the_clips_of_culled_primitives() {
    use super::{ClipBoundary, Paint};

    let source = [0.0, 0.0, 100.0, 80.0];
    let raw = RawClip {
        raw: [-10.0, 10.0, 50.0, 30.0],
        source,
        original: [0.0, 10.0, 40.0, 30.0],
        device_scale: 1.0,
    };
    let transform = Affine {
        scale: [-1.0, 1.0],
        offset: [70.0, 0.0],
    };
    let scope = Scale {
        operations: 3..8,
        owner: None,
        accesses: None,
        transform,
        clips: vec![(4, raw), (5, raw)],
    };
    let replay = ReplayScales::new(1, 2..10, &[scope], None, None).unwrap();
    assert_eq!(replay.edges, [2, 3, 4, 5, 6, 8, 10]);
    assert_eq!(replay.raw_clip(3), None);
    let clip = replay.raw_clip(4).unwrap();
    let boundary = ClipBoundary::fixed([-100.0, -10.0, 300.0, 100.0]).through(
        source,
        Affine {
            scale: [1.0; 2],
            offset: [50.0, 0.0],
        },
        None,
    );
    let paint = Paint {
        scene: 0,
        transform,
        device_scale: 1.0,
        clip: Some(boundary),
        own_mask: None,
        capture: None,
        replay_clip: Some(clip),
    };
    assert_eq!(
        clip.project(raw.original, boundary, paint),
        Some([50.0, 10.0, 30.0, 30.0])
    );
    assert_eq!(clip.project([0.0, 10.0, 20.0, 30.0], boundary, paint), None);
    assert_eq!(
        clip.project(raw.original, ClipBoundary::fixed([0.0, 0.0, 60.0, 80.0]), paint),
        None,
    );
    let scales: Vec<_> = replay.output_scales(&[20, 21, 22, 23, 23, 25, 27]).collect();
    assert_eq!(scales[0].operations, 21..25);
    assert_eq!(scales[0].clips, [(22, raw)]);
    let second = ReplayScales::new(1, 20..27, &scales, None, None).unwrap();
    assert_eq!(second.raw_clip(22), Some(raw));
    assert_eq!(second.raw_clip(23), None);
}
