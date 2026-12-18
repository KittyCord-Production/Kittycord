use std::cell::Cell;
use std::time::{Duration, Instant};

use super::{surface_animation, surface_css, surface_hover::PointerHits, surface_refs};
use crate::plugin_api::surface_classes::{
    self, ElementId, MouseData, PREVENT_DEFAULT, PointerTarget, PointerTargets, STOP_PROPAGATION, SurfaceEvent,
};

#[derive(Debug)]
#[cfg_attr(test, derive(Default))]
pub(super) struct MouseEventLayout {
    pub(super) down_button: usize,
    pub(super) move_button: usize,
    #[cfg(all(windows, target_arch = "x86_64"))]
    pub(super) window_position: Option<usize>,
    pub(super) control: MouseControl,
}

#[derive(Debug, Default)]
pub(super) struct MouseControl {
    pub entry: usize,
    pub(super) prevent: usize,
    pub(super) propagate: usize,
}

impl MouseControl {
    pub(super) unsafe fn default_prevented(&self, window: usize) -> u8 {
        // SAFETY: the callback owns the live Window and locate verified its flag.
        if unsafe { (window as *const u8).add(self.prevent).read() } != 0 {
            PREVENT_DEFAULT
        } else {
            0
        }
    }

    pub(super) unsafe fn apply(&self, window: usize, app: usize, flags: u8) {
        // SAFETY: the capture callback has exclusive access to these live
        // native flags for the duration of the dispatch.
        unsafe {
            if flags & PREVENT_DEFAULT != 0 {
                (window as *mut u8).add(self.prevent).write(1);
            }
            if flags & STOP_PROPAGATION != 0 {
                (app as *mut u8).add(self.propagate).write(0);
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum MouseInput {
    Down,
    Move,
    Exit,
}

impl MouseEventLayout {
    pub(super) unsafe fn read(&self, event: *const u8, kind: MouseInput) -> MouseData {
        let down = matches!(kind, MouseInput::Down);
        let button_at = if down { self.down_button } else { self.move_button };
        // SAFETY: the GPUI listener receives the typed payload validated by locate.
        let (position, native_button, keys, detail) = unsafe {
            (
                event.cast::<[f32; 2]>().read_unaligned(),
                event.add(button_at).read(),
                event.add(button_at + 1).cast::<[u8; 4]>().read_unaligned(),
                if down {
                    event.add(size_of::<[f32; 2]>()).cast::<usize>().read_unaligned()
                } else {
                    0
                },
            )
        };
        let modifiers = u8::from(keys[0] == 1)
            | (u8::from(keys[1] == 1) << 1)
            | (u8::from(keys[2] == 1) << 2)
            | (u8::from(keys[3] == 1) << 3);
        // GPUI encodes Navigate(Back/Forward) before Left, Right and Middle.
        let (button, buttons) = match native_button {
            0 => (3, 8),
            1 => (4, 16),
            2 => (0, 1),
            3 => (2, 2),
            4 => (1, 4),
            _ => (0, 0), // MouseMove/MouseExit with no button held.
        };
        MouseData {
            position,
            button: if down { button } else { 0 },
            buttons,
            detail: detail as u32,
            modifiers,
        }
    }
}

const CAPTURE_LIMIT: Duration = Duration::from_millis(8);

thread_local! {
    static DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
    static ROUTES: Cell<(u8, u8)> = const { Cell::new((0, 0)) };
}

struct DispatchScope(Option<Instant>, (u8, u8));

impl Drop for DispatchScope {
    fn drop(&mut self) {
        DEADLINE.set(self.0);
        ROUTES.set(self.1);
    }
}

/// The caller keeps the native Window live throughout dispatch.
pub(super) unsafe fn with_dispatch(window: usize, hits: Option<&PointerHits>, dispatch: impl FnOnce()) {
    // All surface listeners in one GPUI dispatch share a wait budget.
    let _scope = surface_classes::has_mouse().then(|| {
        DispatchScope(
            DEADLINE.replace(Some(Instant::now() + CAPTURE_LIMIT)),
            ROUTES.replace((0, 0)),
        )
    });
    let Some(hits) = hits.filter(|_| window != 0 && surface_classes::active() && surface_css::needs_hover()) else {
        dispatch();
        return;
    };

    // GPUI replaces the hovered hitboxes during mouse dispatch.
    let before = surface_refs::hovered_style_targets(window, unsafe { hits.hovered_ids(window) });
    dispatch();
    if before != surface_refs::hovered_style_targets(window, unsafe { hits.hovered_ids(window) }) {
        // SAFETY: mouse dispatch still owns this Window.
        if !unsafe { surface_animation::request_frame(window) } {
            surface_classes::redraw();
        }
    }
}

pub(super) fn listener_capture(mount: Option<(u64, &'static str)>) -> ([usize; 3], u8) {
    let (capture, direct) = mount.map_or(([0; 3], 0), |(element, surface)| {
        (
            [element as usize, surface.as_ptr() as usize, surface.len()],
            surface_classes::event_mask(surface),
        )
    });
    (capture, direct | surface_refs::suppressed_capture_mask())
}

fn capture_path(target: Option<&PointerTarget>) -> Vec<(u64, &'static str)> {
    let Some(target) = target else { return Vec::new() };
    let mut path: Vec<_> = std::iter::once(target)
        .chain(target.ancestors())
        .filter_map(|node| {
            if let ElementId::Surface(id) = node.id {
                Some((id, node.surface))
            } else {
                None
            }
        })
        .collect();
    path.reverse();
    path
}

struct CaptureEvent {
    mount: (u64, &'static str),
    event: SurfaceEvent,
    targets: PointerTargets,
}

fn routed_events(route: surface_refs::CaptureRoute, kind: MouseInput, point: [f32; 2]) -> Vec<CaptureEvent> {
    let next = capture_path(route.target.as_ref());
    if matches!(kind, MouseInput::Down) {
        return next
            .into_iter()
            .map(|mount| CaptureEvent {
                mount,
                event: SurfaceEvent::Down,
                targets: PointerTargets {
                    target: route.target.clone(),
                    related: None,
                },
            })
            .collect();
    }

    let previous = capture_path(route.previous.as_ref());
    let mut leaving = Vec::new();
    let mut entering = Vec::new();
    for mount in previous {
        let next_hover = next.contains(&mount).then(|| surface_refs::Hover {
            point,
            target: route.target.clone(),
        });
        let (changed, old) = surface_refs::update_hover(mount.0, next_hover);
        if changed && old.is_some() {
            leaving.push(CaptureEvent {
                mount,
                event: SurfaceEvent::Out,
                targets: PointerTargets {
                    target: old.and_then(|hover| hover.target),
                    related: route.target.clone(),
                },
            });
        }
        if changed && next.contains(&mount) {
            entering.push(mount);
        }
    }
    for mount in next {
        if matches!(kind, MouseInput::Move) && surface_classes::event_mask(mount.1) & SurfaceEvent::Move.mask() != 0 {
            leaving.push(CaptureEvent {
                mount,
                event: SurfaceEvent::Move,
                targets: PointerTargets {
                    target: route.target.clone(),
                    related: None,
                },
            });
        }
        let hover = surface_refs::Hover {
            point,
            target: route.target.clone(),
        };
        let (changed, _) = surface_refs::update_hover(mount.0, Some(hover));
        if (changed || entering.contains(&mount)) && !matches!(kind, MouseInput::Exit) {
            leaving.push(CaptureEvent {
                mount,
                event: SurfaceEvent::Over,
                targets: PointerTargets {
                    target: route.target.clone(),
                    related: route.previous.clone(),
                },
            });
        }
    }
    leaving
}

unsafe fn route_capture(
    layout: &MouseEventLayout,
    hits: impl Iterator<Item = usize>,
    mut input: MouseData,
    kind: MouseInput,
    window: usize,
    app: usize,
) -> bool {
    if DEADLINE.get().is_none() {
        return false;
    }
    let bit = match kind {
        MouseInput::Down => 1,
        MouseInput::Move => 2,
        MouseInput::Exit => 4,
    };
    let (checked, routed) = ROUTES.get();
    if checked & bit != 0 {
        return routed & bit != 0;
    }
    let route = surface_refs::capture_route(window, hits, !matches!(kind, MouseInput::Down));
    let Some(route) = route else {
        ROUTES.set((checked | bit, routed));
        return false;
    };
    ROUTES.set((checked | bit, routed | bit));
    if !input.position.iter().all(|coordinate| coordinate.is_finite()) {
        input.position = capture_path(route.previous.as_ref())
            .into_iter()
            .find_map(|(id, _)| surface_refs::hover_position(id))
            .unwrap_or_default();
    }
    let mut stopped = 0;
    for CaptureEvent {
        mount: (id, surface),
        event,
        targets,
    } in routed_events(route, kind, input.position)
    {
        if stopped & event.mask() == 0 && unsafe { deliver(layout, surface, id, event, input, targets, window, app) } {
            stopped |= event.mask();
        }
    }
    true
}

pub(super) unsafe fn mouse_exit(
    layout: &MouseEventLayout,
    capture: *const [usize; 3],
    event: *const u8,
    phase: u8,
    window: usize,
    app: usize,
) {
    if phase != 1 || capture.is_null() || event.is_null() {
        return;
    }
    // SAFETY: the native mouse-exit listener owns this payload and Window.
    let input = unsafe { layout.read(event, MouseInput::Exit) };
    if unsafe { route_capture(layout, std::iter::empty(), input, MouseInput::Exit, window, app) }
        || unsafe { (*capture)[0] == 0 }
    {
        return;
    }
    // SAFETY: the callback owns the capture installed by attach.
    let (id, surface) = unsafe { captured_element(capture) };
    if let Some(previous) = surface_refs::leave_hover(id) {
        // SAFETY: the exit listener receives the live GPUI MouseExitEvent.
        let mut input = input;
        if !input.position.iter().all(|coordinate| coordinate.is_finite()) {
            input.position = previous.point;
        }
        let targets = PointerTargets {
            target: previous.target,
            related: None,
        };
        unsafe { deliver(layout, surface, id, SurfaceEvent::Out, input, targets, window, app) };
    }
}

unsafe fn captured_element(capture: *const [usize; 3]) -> (u64, &'static str) {
    // SAFETY: attach captured a three-word capture with the pointer and length
    // of a static Rust string.
    let [id, text, len] = unsafe { *capture };
    let surface = unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(text as *const u8, len)) };
    (id as u64, surface)
}

#[expect(
    clippy::too_many_arguments,
    reason = "Forwards the native listener arguments and hitbox context"
)]
pub(super) unsafe fn dispatch(
    layout: &MouseEventLayout,
    hits: &PointerHits,
    capture: *const [usize; 3],
    event: *const u8,
    phase: u8,
    hitbox: usize,
    window: usize,
    app: usize,
    kind: MouseInput,
) {
    if phase != 1 || capture.is_null() || event.is_null() {
        return;
    }
    // SAFETY: the callback owns its capture and the dispatcher supplies a live
    // GPUI pointer event, Hitbox, and Window.
    let input = unsafe { layout.read(event, kind) };
    if !input.position.iter().all(|coordinate| coordinate.is_finite()) {
        return;
    }
    if unsafe { route_capture(layout, hits.hovered_ids(window), input, kind, window, app) }
        || unsafe { (*capture)[0] == 0 }
    {
        return;
    }
    let (id, surface) = unsafe { captured_element(capture) };
    let movement = matches!(kind, MouseInput::Move);
    // SAFETY: resolve GPUI's front-to-back list while the native event holds
    // the Window. Snapshots own their data before the synchronous bridge call.
    let (target, within_surface) = surface_refs::pointer_target(window, unsafe { hits.hovered_ids(window) }, id);
    let hovered = if target.is_some() {
        within_surface
    } else {
        // A custom GPUI element may have a hitbox without a Div snapshot.
        // SAFETY: the source callback owns this Window and surface Hitbox.
        unsafe { hits.is_hovered(window, hitbox) }
    };
    if movement {
        if hovered && surface_classes::event_mask(surface) & SurfaceEvent::Move.mask() != 0 {
            let targets = PointerTargets {
                target: target.clone(),
                related: None,
            };
            unsafe { deliver(layout, surface, id, SurfaceEvent::Move, input, targets, window, app) };
        }
        let next = hovered.then(|| surface_refs::Hover {
            point: input.position,
            target: target.clone(),
        });
        let (changed, old) = surface_refs::update_hover(id, next);
        if !changed {
            return;
        }
        if let Some(previous) = &old {
            let targets = PointerTargets {
                target: previous.target.clone(),
                related: target.clone(),
            };
            unsafe { deliver(layout, surface, id, SurfaceEvent::Out, input, targets, window, app) };
        }
        if hovered {
            let targets = PointerTargets {
                target,
                related: old.and_then(|previous| previous.target),
            };
            unsafe { deliver(layout, surface, id, SurfaceEvent::Over, input, targets, window, app) };
        }
    } else if hovered {
        let targets = PointerTargets { target, related: None };
        unsafe { deliver(layout, surface, id, SurfaceEvent::Down, input, targets, window, app) };
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Keeps the native event and its dispatch context together at the boundary"
)]
unsafe fn deliver(
    layout: &MouseEventLayout,
    surface: &'static str,
    id: u64,
    event: SurfaceEvent,
    input: MouseData,
    mut targets: PointerTargets,
    window: usize,
    app: usize,
) -> bool {
    let Some(deadline) = DEADLINE.get() else { return false };
    let mask = surface_classes::event_mask(surface);
    let boundary = match event {
        SurfaceEvent::Over => Some(SurfaceEvent::Enter),
        SurfaceEvent::Out => Some(SurfaceEvent::Leave),
        _ => None,
    }
    .filter(|event| mask & event.mask() != 0)
    .filter(|_| {
        let mount = ElementId::Surface(id);
        !targets
            .related
            .as_ref()
            .is_some_and(|related| related.id == mount || related.ancestors().any(|ancestor| ancestor.id == mount))
    });
    let mut events = [Some(event).filter(|event| mask & event.mask() != 0), boundary]
        .into_iter()
        .flatten()
        .peekable();
    while let Some(event) = events.next() {
        let snapshot = if events.peek().is_some() {
            targets.clone()
        } else {
            std::mem::take(&mut targets)
        };
        // SAFETY: the native callback owns Window and App until capture returns.
        let initial = unsafe { layout.control.default_prevented(window) };
        let flags = crate::bridge::surface_pointer(surface, id, event, input, snapshot, initial, deadline);
        unsafe { layout.control.apply(window, app, flags) };
        if flags & STOP_PROPAGATION != 0 {
            return true;
        }
    }
    false
}

#[repr(C)]
pub(super) struct Listeners {
    pub(super) capacity: usize,
    pub(super) pointer: *mut [usize; 2],
    pub(super) length: usize,
}

pub(super) unsafe fn append(
    grow: usize,
    interactivity: *mut u8,
    field: usize,
    capture: [usize; 3],
    vtable: &'static super::CallbackVtable,
    allocate: usize,
) {
    // SAFETY: the native Div drain verified the vector layout and its
    // callbacks' host allocation rules. The caller owns this live Div.
    let list = unsafe { &mut *interactivity.add(field).cast::<Listeners>() };
    let vtable = vtable as *const _ as usize;
    if list.length > list.capacity || (list.length != 0 && list.pointer.is_null()) {
        return;
    }
    // SAFETY: length and pointer describe entries owned by this vector.
    if (0..list.length).any(|index| unsafe { (*list.pointer.add(index))[1] == vtable }) {
        return;
    }
    if list.length == list.capacity {
        // SAFETY: native growth uses the same two-word elements and takes
        // a pointer to the RawVec at the beginning of this Vec.
        let grow: unsafe extern "C-unwind" fn(*mut Listeners) = unsafe { std::mem::transmute(grow) };
        unsafe { grow(list) };
    }
    if list.length >= list.capacity || list.pointer.is_null() {
        return;
    }
    // SAFETY: use Phoenix's allocator for the capture the native Box owns.
    let allocate: unsafe extern "C-unwind" fn(usize, usize) -> *mut [usize; 3] =
        unsafe { std::mem::transmute(allocate) };
    let state = unsafe { allocate(size_of::<[usize; 3]>(), align_of::<[usize; 3]>()) };
    if !state.is_null() {
        // SAFETY: the host allocated the capture and reserved this slot.
        unsafe {
            state.write(capture);
            list.pointer.add(list.length).write([state as usize, vtable]);
        }
        list.length += 1;
    }
}

#[test]
fn surface_pointer_capture_routes_through_disabled_ancestors_in_order() {
    use super::surface_refs::CaptureRoute;
    use std::sync::Arc;

    let mounted = |id, surface, suppresses_hitbox, parent| PointerTarget {
        id: ElementId::Surface(id),
        native_id: surface_classes::native_id(surface).unwrap().into(),
        surface,
        suppresses_hitbox,
        hover_actor: false,
        bounds: [0.0; 4],
        parent,
    };
    let ancestor = Arc::new(mounted(701, "base", false, None));
    let hidden = Arc::new(mounted(702, "sidebar", true, Some(ancestor.clone())));
    let restored = mounted(703, "channelList", false, Some(hidden));
    let elsewhere = mounted(704, "headerBar", false, Some(ancestor));
    let point = [1.0, 2.0];
    let route = || CaptureRoute {
        target: Some(restored.clone()),
        previous: None,
    };
    let describe = |events: Vec<CaptureEvent>| {
        events
            .into_iter()
            .map(|event| (event.mount.0, event.event.mask()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        describe(routed_events(route(), MouseInput::Down, point)),
        [
            (701, SurfaceEvent::Down.mask()),
            (702, SurfaceEvent::Down.mask()),
            (703, SurfaceEvent::Down.mask()),
        ]
    );
    assert_eq!(
        describe(routed_events(route(), MouseInput::Move, point)),
        [
            (701, SurfaceEvent::Over.mask()),
            (702, SurfaceEvent::Over.mask()),
            (703, SurfaceEvent::Over.mask()),
        ]
    );
    let unchanged = CaptureRoute {
        target: Some(restored.clone()),
        previous: Some(restored.clone()),
    };
    assert!(routed_events(unchanged, MouseInput::Move, point).is_empty());
    let changed = CaptureRoute {
        target: Some(elsewhere.clone()),
        previous: Some(restored.clone()),
    };
    let events = routed_events(changed, MouseInput::Move, point);
    assert_eq!(events[1].targets.target.as_ref().unwrap().id, restored.id);
    assert_eq!(events[1].targets.related.as_ref().unwrap().id, elsewhere.id);
    assert_eq!(
        describe(events),
        [
            (701, SurfaceEvent::Out.mask()),
            (702, SurfaceEvent::Out.mask()),
            (703, SurfaceEvent::Out.mask()),
            (701, SurfaceEvent::Over.mask()),
            (704, SurfaceEvent::Over.mask()),
        ]
    );
    assert!(surface_refs::leave_hover(702).is_none());
    assert!(surface_refs::leave_hover(703).is_none());
    let exit = CaptureRoute {
        target: None,
        previous: Some(elsewhere),
    };
    assert_eq!(
        describe(routed_events(exit, MouseInput::Exit, point)),
        [(701, SurfaceEvent::Out.mask()), (704, SurfaceEvent::Out.mask()),]
    );
}
