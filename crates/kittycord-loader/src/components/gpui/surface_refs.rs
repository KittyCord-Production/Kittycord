use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::json;

#[cfg(windows)]
use super::surface_hooks::surface_targets;
use super::surface_target_frame::Frame as TargetFrame;
use crate::plugin_api::surface_classes::{self, ElementId, FocusTarget, PointerTarget, SurfaceEvent};

type FocusId = [u32; 2];
type MountedSurface = (u64, &'static str);

#[derive(Default)]
struct FocusFrame {
    native_window: usize,
    stack: Vec<MountedSurface>,
    paths: HashMap<FocusId, FocusPath>,
    rendered: Option<Option<FocusId>>,
}

struct FocusPath {
    surfaces: Vec<MountedSurface>,
    element: Option<PointerTarget>,
    style_scope: bool,
}

#[derive(Clone, PartialEq)]
struct Element {
    id: u64,
    surface: &'static str,
    key: Option<u64>,
    ordinal: usize,
    bounds: [f32; 4],
    ancestors: Vec<ElementId>,
}

#[derive(Default)]
struct Frame {
    window: usize,
    painted: bool,
    overlays: Vec<Overlay>,
    elements: Vec<Element>,
    mount_stack: Vec<u64>,
    resolved_surfaces: Vec<&'static str>,
    style_targets: HashMap<usize, ElementId>,
    tracks_transitions: bool,
    transition_requests: HashSet<ElementId>,
    provider_budget: Duration,
    focus: Option<FocusFrame>,
    targets: Option<TargetFrame>,
    own: HashSet<usize>,
    generated: HashMap<usize, std::rc::Rc<super::surface_css::GeneratedStyle>>,
    generated_drawables: HashSet<usize>,
}

struct Window {
    id: u64,
    revision: u64,
    guild_menu: Option<PinnedOverlay>,
    panel_popups: [Option<PinnedOverlay>; PopupOwner::ALL.len()],
    #[cfg(all(windows, target_arch = "x86_64"))]
    composer_popup: Option<PinnedOverlay>,
    overlays: Vec<Overlay>,
    elements: Vec<Element>,
    focused: Option<FocusTarget>,
    focus_style_scope: bool,
    focus_path: Vec<MountedSurface>,
    focus_paths: HashMap<FocusId, FocusPath>,
    targets: Option<TargetFrame>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Overlay {
    key: Option<u64>,
    view: u64,
    kind: OverlayKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum OverlayKind {
    Dialog,
    SearchFilters,
    #[cfg(all(windows, target_arch = "x86_64"))]
    ComposerExpression,
}

impl OverlayKind {
    fn can_replay_with_focus(self) -> bool {
        match self {
            Self::Dialog => true,
            Self::SearchFilters => false,
            #[cfg(all(windows, target_arch = "x86_64"))]
            Self::ComposerExpression => true,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct PinnedOverlay {
    overlay: Overlay,
    focus: Option<FocusId>,
}

#[derive(Clone, Copy, PartialEq)]
enum PopupOwner {
    Members,
    Header,
    Account,
    Channels,
}

impl PopupOwner {
    const ALL: [Self; 4] = [Self::Members, Self::Header, Self::Account, Self::Channels];

    #[cfg(windows)]
    fn from_surface(surface: &str) -> Option<Self> {
        match surface {
            "membersList" => Some(Self::Members),
            "headerBar" => Some(Self::Header),
            "userArea" => Some(Self::Account),
            "sidebar" => Some(Self::Channels),
            _ => None,
        }
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    fn popup(self, window: &Window) -> Option<PinnedOverlay> {
        window.panel_popups[self as usize]
    }

    fn accepts(self, overlay: &Overlay) -> bool {
        overlay.kind == OverlayKind::Dialog
            || (matches!(self, Self::Header) && overlay.kind == OverlayKind::SearchFilters)
    }
}

pub(super) struct Hover {
    pub point: [f32; 2],
    pub target: Option<PointerTarget>,
}

thread_local! {
    static CURRENT: RefCell<Option<Frame>> = const { RefCell::new(None) };
    static WINDOWS: RefCell<HashMap<usize, Window>> = RefCell::new(HashMap::new());
    static GUILD_MENU_REQUEST: Cell<Option<usize>> = const { Cell::new(None) };
    static PANEL_POPUP_REQUEST: Cell<Option<(usize, PopupOwner)>> = const { Cell::new(None) };
    static NEXT_WINDOW: Cell<u64> = const { Cell::new(1) };
    static HOVERED: RefCell<HashMap<u64, Hover>> = RefCell::new(HashMap::new());
    #[cfg(windows)]
    static FOCUS_INPUT: Cell<Option<(usize, bool)>> = const { Cell::new(None) };
}
static NEXT_ELEMENT: AtomicU64 = AtomicU64::new(1);

#[cfg(windows)]
pub(super) fn note_focus_input(window: usize, keyboard: bool) {
    FOCUS_INPUT.set(Some((window, keyboard)));
}

fn focus_visible(_window: usize) -> bool {
    #[cfg(windows)]
    return FOCUS_INPUT
        .get()
        .is_none_or(|(window, keyboard)| window != _window || keyboard);
    #[cfg(not(windows))]
    true
}

struct Restore(Option<Frame>);

impl Drop for Restore {
    fn drop(&mut self) {
        CURRENT.replace(self.0.take());
    }
}

pub(super) fn draw<T>(window: usize, focus_available: bool, cache_refs: bool, draw: impl FnOnce() -> T) -> T {
    if window == 0 || !surface_classes::active() {
        return draw();
    }
    let tracks_transitions = super::surface_css::needs_transitions();
    let tracks_focus = focus_available && (surface_classes::has_focus() || super::surface_css::needs_focus());
    #[cfg(windows)]
    let tracks_mouse = surface_classes::has_mouse() && surface_targets::available();
    #[cfg(not(windows))]
    let tracks_mouse = false;
    let restore = Restore(
        CURRENT.replace(Some(Frame {
            window,
            provider_budget: Duration::from_millis(4),
            focus: tracks_focus.then(FocusFrame::default),
            tracks_transitions,
            targets: (tracks_mouse
                || tracks_transitions
                || tracks_focus
                || super::surface_css::needs_hover()
                || super::surface_css::needs_translation_hover()
                || (cache_refs && surface_classes::has_refs()))
            .then(TargetFrame::default),
            ..Frame::default()
        })),
    );
    let _scene_frame = super::surface_scene::begin_frame();
    let result = draw();
    let frame = CURRENT.take();
    drop(restore);
    if let Some(frame) = frame.filter(Frame::ready)
        && publish(window, frame)
    {
        surface_classes::redraw();
    }
    result
}

impl Frame {
    fn ready(&self) -> bool {
        if self.focus.as_ref().is_some_and(|focus| focus.rendered.is_some()) {
            return true;
        }
        self.painted
    }
}

pub(super) fn generated_style(identity: usize) -> Option<std::rc::Rc<super::surface_css::GeneratedStyle>> {
    CURRENT.with_borrow(|current| current.as_ref()?.generated.get(&identity).cloned())
}

pub(super) fn register_generated(identity: usize, drawable: usize, style: super::surface_css::GeneratedStyle) {
    CURRENT.with_borrow_mut(|current| {
        if let Some(frame) = current {
            frame.own.insert(identity);
            frame.generated.insert(identity, std::rc::Rc::new(style));
            frame.generated_drawables.insert(drawable);
        }
    });
}

pub(super) fn is_generated(drawable: usize) -> bool {
    CURRENT.with_borrow(|current| {
        current
            .as_ref()
            .is_some_and(|frame| frame.generated_drawables.contains(&drawable))
    })
}

pub(super) fn css_zoom() -> f32 {
    let Some(window) = CURRENT.with_borrow(|frame| frame.as_ref().map(|f| f.window)) else {
        return 1.0;
    };
    // SAFETY: the frame borrows the Window until draw returns.
    unsafe { super::surface_scene::css_zoom(window) }.unwrap_or_else(super::locate::zoom)
}

pub(super) fn drawing() -> bool {
    CURRENT.with_borrow(Option::is_some)
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn adopt(identity: usize) {
    CURRENT.with_borrow_mut(|current| {
        if let Some(frame) = current {
            frame.own.insert(identity);
        }
    });
}

pub(super) fn is_own(identity: usize) -> bool {
    CURRENT.with_borrow(|current| current.as_ref().is_some_and(|frame| frame.own.contains(&identity)))
}

pub(super) fn collecting() -> bool {
    CURRENT.with_borrow(|current| {
        current.as_ref().is_some_and(|frame| {
            frame.focus.is_some()
                || frame.tracks_transitions
                || surface_classes::has_refs()
                || super::surface_css::needs_hover()
                || super::surface_css::needs_translation_hover()
        })
    })
}

pub(super) fn render_providers(native: &str) {
    let Some(surface) = surface_classes::surface_name(native) else {
        return;
    };
    let budget = CURRENT.with_borrow_mut(|current| {
        let frame = current.as_mut()?;
        if frame.provider_budget.is_zero()
            || frame.resolved_surfaces.contains(&surface)
            || !surface_classes::has_provider(native)
        {
            return None;
        }
        frame.resolved_surfaces.push(surface);
        Some(frame.provider_budget)
    });
    if let Some(budget) = budget {
        // Layout and paint share a budget for time spent waiting on the
        // script engine. GPUI's own layout work does not use it up.
        let start = Instant::now();
        crate::bridge::render_surface(surface, start + budget);
        CURRENT.with_borrow_mut(|current| {
            if let Some(frame) = current.as_mut() {
                frame.provider_budget = budget.saturating_sub(start.elapsed());
            }
        });
    }
}

pub(super) struct TargetScope(bool);

impl TargetScope {
    pub(super) fn finish(mut self, hitbox: Option<usize>) {
        self.0 = false;
        leave_pointer_target(hitbox);
    }
}

impl Drop for TargetScope {
    fn drop(&mut self) {
        if self.0 {
            leave_pointer_target(None);
        }
    }
}

pub(super) fn enter_target(
    window: usize,
    identity: usize,
    name: &str,
    key: Option<u64>,
    bounds: [f32; 4],
    mount: Option<MountedSurface>,
) -> Option<TargetScope> {
    CURRENT.with_borrow_mut(|current| {
        let frame = current.as_mut()?;
        let targets = frame.targets.as_mut()?;
        let scope = targets
            .enter(
                window,
                name,
                key,
                bounds,
                mount,
                super::surface_css::hover_actor(identity),
            )
            .then(|| TargetScope(true));
        if scope.is_some()
            && (frame.tracks_transitions
                || super::surface_css::needs_focus()
                || super::surface_css::needs_pointer_events())
            && let Some(id) = targets.current_id()
        {
            frame.style_targets.insert(identity, id);
        }
        scope
    })
}

pub(super) fn suppress_hitbox(identity: usize) {
    CURRENT.with_borrow_mut(|current| {
        if let Some(frame) = current.as_mut()
            && let (Some(targets), Some(&element)) = (&mut frame.targets, frame.style_targets.get(&identity))
        {
            targets.suppress_hitbox(element);
        }
    });
}

pub(super) fn suppressed_capture_mask() -> u8 {
    if !super::surface_css::needs_pointer_events() {
        return 0;
    }
    CURRENT.with_borrow(|current| {
        current
            .as_ref()
            .and_then(|frame| frame.targets.as_ref())
            .map_or(0, TargetFrame::suppressed_capture_mask)
    })
}

pub(super) struct CaptureRoute {
    pub target: Option<PointerTarget>,
    pub previous: Option<PointerTarget>,
}

fn has_suppressed_capture(target: &PointerTarget) -> bool {
    std::iter::once(target).chain(target.ancestors()).any(|element| {
        matches!(element.id, ElementId::Surface(_))
            && element.suppresses_hitbox
            && surface_classes::event_mask(element.surface) & SurfaceEvent::MOUSE_MASK != 0
    })
}

pub(super) fn capture_route(window: usize, hits: impl Iterator<Item = usize>, movement: bool) -> Option<CaptureRoute> {
    WINDOWS.with_borrow(|windows| {
        let (view, targets) = windows
            .values()
            .filter_map(|view| Some((view, view.targets.as_ref()?)))
            .find(|&(_, targets)| targets.native_window == window)?;
        let target = targets.first_hit(hits);
        let previous = if movement {
            HOVERED.with_borrow(|active| {
                let mut hovered = view
                    .elements
                    .iter()
                    .filter_map(|element| active.get(&element.id)?.target.as_ref());
                if target.is_some_and(has_suppressed_capture) {
                    hovered.next().cloned()
                } else {
                    hovered.find(|target| has_suppressed_capture(target)).cloned()
                }
            })
        } else {
            None
        };
        (previous.is_some() || target.is_some_and(has_suppressed_capture)).then(|| CaptureRoute {
            target: target.cloned(),
            previous,
        })
    })
}

fn leave_pointer_target(hitbox: Option<usize>) {
    CURRENT.with_borrow_mut(|current| {
        if let Some(targets) = current.as_mut().and_then(|frame| frame.targets.as_mut()) {
            targets.leave(hitbox);
        }
    });
}

#[derive(PartialEq)]
pub(super) enum HoveredStyleTargets {
    Hitboxes(Vec<usize>),
    Actors(HashSet<ElementId>),
}

pub(super) fn hovered_style_targets(window: usize, ids: impl Iterator<Item = usize>) -> HoveredStyleTargets {
    if !super::surface_css::hover_requires_attributes() {
        return HoveredStyleTargets::Hitboxes(ids.collect());
    }
    // Native children may have distinct hitboxes while hovering the same
    // decorated element. Only a change in the styled elements needs a redraw.
    WINDOWS.with_borrow(|windows| {
        match windows
            .values()
            .filter_map(|view| view.targets.as_ref())
            .find(|targets| targets.native_window == window)
        {
            Some(targets) => HoveredStyleTargets::Actors(targets.hovered_actors(ids)),
            None => HoveredStyleTargets::Hitboxes(ids.collect()),
        }
    })
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn surface_at_pointer(window: usize, surface: &str, [x, y]: [f32; 2], max_width: Option<f32>) -> bool {
    WINDOWS.with_borrow(|windows| {
        windows.values().any(|view| {
            view.targets
                .as_ref()
                .is_some_and(|targets| targets.native_window == window)
                && view.elements.iter().any(|element| {
                    let [left, top, width, height] = element.bounds;
                    let width = max_width.map_or(width, |cap| width.min(cap));
                    element.surface == surface
                        && width > 0.0
                        && height > 0.0
                        && (left..left + width).contains(&x)
                        && (top..top + height).contains(&y)
                })
        })
    })
}

pub(super) fn pointer_target(
    window: usize,
    ids: impl Iterator<Item = usize>,
    root: u64,
) -> (Option<PointerTarget>, bool) {
    WINDOWS.with_borrow(|windows| {
        windows
            .values()
            .filter_map(|rendered| rendered.targets.as_ref())
            .find(|targets| targets.native_window == window)
            .map_or((None, true), |targets| targets.choose(ids, root))
    })
}

pub(super) fn hovered_on_previous_frame(
    window: usize,
    native: &str,
    key: Option<u64>,
    hits: impl Iterator<Item = usize>,
) -> bool {
    CURRENT.with_borrow(|current| {
        let Some(frame) = current.as_ref() else { return false };
        let Some(targets) = frame.targets.as_ref() else {
            return false;
        };
        if targets.native_window != 0 && targets.native_window != window {
            return false;
        }
        WINDOWS.with_borrow(|windows| {
            let Some(previous) = windows.get(&frame.window) else {
                return false;
            };
            let Some(rendered) = previous
                .targets
                .as_ref()
                .filter(|targets| targets.native_window == window)
            else {
                return false;
            };
            let id = if let Some(surface) = surface_classes::surface_name(native) {
                let ordinal = mount_ordinal(frame, surface, key);
                previous_mount(previous, surface, key, ordinal).map(ElementId::Surface)
            } else {
                targets.next_descendant_id(native, key)
            };
            id.is_some_and(|id| rendered.hit_contains(hits, id))
        })
    })
}

pub(super) fn focus_within(window: usize, identity: usize, native: &str, key: Option<u64>) -> bool {
    if window == 0 || !super::surface_css::needs_focus() {
        return false;
    }
    CURRENT.with_borrow(|current| {
        let Some(frame) = current
            .as_ref()
            .filter(|frame| frame.focus.as_ref().is_some_and(|focus| focus.native_window == window))
        else {
            return false;
        };
        WINDOWS.with_borrow(|windows| {
            let Some(previous) = windows.get(&frame.window) else {
                return false;
            };
            let id = style_target(frame, Some(previous), identity, native, key);
            let Some(id) = id else { return false };
            focused_ids(previous.focused.as_ref()).any(|ancestor| ancestor == id)
        })
    })
}

fn style_target(
    frame: &Frame,
    previous: Option<&Window>,
    identity: usize,
    native: &str,
    key: Option<u64>,
) -> Option<ElementId> {
    frame.style_targets.get(&identity).copied().or_else(|| {
        if let Some(surface) = surface_classes::surface_name(native) {
            // Layout can query before the element has entered prepaint.
            let mut mounts = previous?
                .elements
                .iter()
                .filter(|element| element.surface == surface && element.key == key);
            let mount = mounts.next().filter(|_| mounts.next().is_none())?;
            Some(ElementId::Surface(mount.id))
        } else {
            frame.targets.as_ref()?.next_descendant_id(native, key)
        }
    })
}

pub(super) fn transition_target(window: usize, identity: usize, native: &str, key: Option<u64>) -> Option<ElementId> {
    CURRENT.with_borrow(|current| {
        let frame = current.as_ref().filter(|frame| frame.tracks_transitions)?;
        let targets = frame.targets.as_ref()?;
        if targets.native_window != 0 && targets.native_window != window {
            return None;
        }
        WINDOWS.with_borrow(|windows| style_target(frame, windows.get(&frame.window), identity, native, key))
    })
}

pub(super) fn mark_transition_request(id: ElementId) -> bool {
    CURRENT.with_borrow_mut(|current| {
        current
            .as_mut()
            .is_some_and(|frame| frame.transition_requests.insert(id))
    })
}

pub(super) fn begin_target_frame(window: usize) -> bool {
    CURRENT.with_borrow_mut(|current| {
        let Some(targets) = current.as_mut().and_then(|frame| frame.targets.as_mut()) else {
            return false;
        };
        if targets.native_window != 0 {
            return false;
        }
        targets.native_window = window;
        true
    })
}

#[cfg(windows)]
pub(super) unsafe fn finish_target_frame(window: usize) {
    // SAFETY: the Window draw hook still owns this Window and its rendered
    // frame. All hitboxes are consumed before returning to GPUI.
    let Some(live) = (unsafe { surface_targets::rendered_hits(window) }) else {
        return;
    };
    preserve_targets(live.map(|(id, bounds)| (id, Some(bounds))));
}

pub(super) fn preserve_targets(live: impl Iterator<Item = (usize, Option<[f32; 4]>)>) {
    CURRENT.with_borrow_mut(|current| {
        let Some(frame) = current.as_mut() else { return };
        let Some(targets) = frame.targets.as_mut() else { return };
        frame.painted = true;
        WINDOWS.with_borrow_mut(|windows| {
            let Some(previous) = windows.get_mut(&frame.window) else {
                return;
            };
            let Some(previous_targets) = previous.targets.as_mut() else {
                return;
            };
            for hit in targets.keep_cached_hits(previous_targets, live) {
                if let ElementId::Surface(mount) = hit.target.id
                    && let Some(element) = previous.elements.iter().find(|element| element.id == mount)
                    && !frame.elements.iter().any(|element| element.id == mount)
                {
                    frame.elements.push(Element {
                        bounds: hit.target.bounds,
                        ancestors: {
                            let mut ancestors: Vec<_> = hit.target.ancestors().map(|target| target.id).collect();
                            ancestors.reverse();
                            ancestors
                        },
                        ..element.clone()
                    });
                }
                if let Some(focus) = &mut frame.focus {
                    for key in hit.focus_keys {
                        if let std::collections::hash_map::Entry::Vacant(entry) = focus.paths.entry(key)
                            && let Some(mut path) = previous.focus_paths.remove(&key)
                        {
                            path.element = Some(hit.target.clone());
                            entry.insert(path);
                        }
                    }
                }
            }
        });
    });
}

pub(super) fn begin_focus(window: usize) -> bool {
    CURRENT.with_borrow_mut(|current| {
        let Some(focus) = current.as_mut().and_then(|frame| frame.focus.as_mut()) else {
            return false;
        };
        if focus.native_window != 0 {
            return false;
        }
        focus.native_window = window;
        true
    })
}

pub(super) fn collecting_focus(window: usize) -> bool {
    CURRENT.with_borrow(|current| {
        current.as_ref().is_some_and(|frame| {
            frame.focus.as_ref().is_some_and(|focus| focus.native_window == window)
                && frame.targets.as_ref().is_some_and(TargetFrame::has_target)
        })
    })
}

pub(super) struct FocusScope;

impl Drop for FocusScope {
    fn drop(&mut self) {
        CURRENT.with_borrow_mut(|current| {
            if let Some(focus) = current.as_mut().and_then(|frame| frame.focus.as_mut()) {
                focus.stack.pop();
            }
        });
    }
}

pub(super) fn enter_focus_surface(element: u64, surface: &'static str) -> Option<FocusScope> {
    CURRENT.with_borrow_mut(|current| {
        let focus = current.as_mut()?.focus.as_mut()?;
        if surface_classes::event_mask(surface) & SurfaceEvent::FOCUS_MASK == 0 {
            return None;
        }
        focus.stack.push((element, surface));
        Some(FocusScope)
    })
}

pub(super) fn register_focus(id: FocusId) {
    CURRENT.with_borrow_mut(|current| {
        let Some(frame) = current.as_mut() else { return };
        let Some(focus) = frame.focus.as_mut() else { return };
        let element = frame.targets.as_mut().and_then(|targets| targets.register_focus(id));
        focus.paths.insert(
            id,
            FocusPath {
                surfaces: focus.stack.clone(),
                element,
                style_scope: super::surface_css::focus_scope_has_attributes(),
            },
        );
    });
}

pub(super) fn finish_focus(id: Option<FocusId>) {
    CURRENT.with_borrow_mut(|current| {
        if let Some(focus) = current.as_mut().and_then(|frame| frame.focus.as_mut()) {
            focus.rendered = Some(id);
        }
    });
}

pub(super) struct MountScope {
    pub(super) element: MountedSurface,
}

impl Drop for MountScope {
    fn drop(&mut self) {
        CURRENT.with_borrow_mut(|current| {
            if let Some(frame) = current.as_mut() {
                frame.mount_stack.pop();
            }
        });
    }
}

fn mount_ordinal(frame: &Frame, surface: &str, key: Option<u64>) -> usize {
    frame
        .elements
        .iter()
        .filter(|element| element.surface == surface && element.key == key)
        .count()
}

fn previous_mount(previous: &Window, surface: &str, key: Option<u64>, ordinal: usize) -> Option<u64> {
    previous
        .elements
        .iter()
        .find(|element| element.surface == surface && element.key == key && element.ordinal == ordinal)
        .map(|element| element.id)
}

#[cfg(all(windows, target_arch = "x86_64"))]
/// Whether the native server menu should hold open its originating guild rail.
pub(super) fn guild_menu_pinned() -> bool {
    overlay_pinned(|window| window.guild_menu)
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn member_popup_pinned() -> bool {
    overlay_pinned(|window| PopupOwner::Members.popup(window))
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn header_popup_pinned() -> bool {
    overlay_pinned(|window| PopupOwner::Header.popup(window))
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn account_popup_pinned() -> bool {
    overlay_pinned(|window| PopupOwner::Account.popup(window))
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn channel_popup_pinned() -> bool {
    overlay_pinned(|window| PopupOwner::Channels.popup(window))
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn composer_focus_root() -> MountedSurface {
    // The action wrapper participates in native focus tracking without
    // exposing a SurfaceClasses mount or sending synthetic pointer events.
    (u64::MAX, "chatButtons")
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn composer_controls_open(window: &Window) -> bool {
    window.composer_popup.is_some()
        || window.focused.as_ref().is_some_and(|focus| {
            focus.focus_visible
                && focus
                    .element
                    .as_ref()
                    .is_some_and(|target| target.surface == "chatButtons")
        })
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn composer_controls_pinned() -> bool {
    CURRENT.with_borrow(|frame| {
        frame.as_ref().is_some_and(|frame| {
            WINDOWS.with_borrow(|windows| windows.get(&frame.window).is_some_and(composer_controls_open))
        })
    })
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn overlay_pinned(select: impl FnOnce(&Window) -> Option<PinnedOverlay>) -> bool {
    CURRENT.with_borrow(|frame| {
        frame
            .as_ref()
            .is_some_and(|frame| WINDOWS.with_borrow(|windows| windows.get(&frame.window).and_then(select).is_some()))
    })
}

#[cfg(windows)]
pub(super) fn request_panel_popup(window: usize, keyboard: bool) {
    let owner = WINDOWS.with_borrow(|windows| {
        let (&handle, frame) = windows.iter().find(|(_, frame)| {
            frame
                .targets
                .as_ref()
                .is_some_and(|targets| targets.native_window == window)
        })?;
        let popup = frame.elements.iter().find_map(|element| {
            let popup = PopupOwner::from_surface(element.surface)?;
            let targeted = if keyboard {
                frame.focus_path.iter().any(|&(id, _)| id == element.id)
            } else {
                HOVERED.with_borrow(|active| active.get(&element.id).is_some_and(|hover| hover.target.is_some()))
            };
            targeted.then_some((popup, element.surface))
        })?;
        Some((handle, popup))
    });
    if let Some((handle, (popup, surface))) = owner {
        let props = surface_classes::data(surface);
        if props.contains_key("data-vc-collapsible-ui-enabled") {
            PANEL_POPUP_REQUEST.set(Some((handle, popup)));
        }
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn request_guild_menu(window: usize) {
    let props = surface_classes::data("guildBar");
    if window != 0
        && props.contains_key("data-vc-collapsible-ui-guild-bar")
        && props.contains_key("data-vc-collapsible-ui-interaction-expanded")
    {
        GUILD_MENU_REQUEST.set(Some(window));
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn observe_overlay(kind: OverlayKind, key: Option<u64>, view: u64) {
    CURRENT.with_borrow_mut(|frame| {
        if let Some(frame) = frame.as_mut() {
            frame.overlays.push(Overlay { key, view, kind });
        }
    });
}

pub(super) fn observe(native: &str, key: Option<u64>, bounds: [f32; 4]) -> Option<MountScope> {
    CURRENT.with_borrow_mut(|current| {
        let frame = current.as_mut()?;
        frame.painted = true;
        let surface = surface_classes::surface_name(native)?;
        if frame.elements.len() >= 256 || !bounds.iter().all(|value| value.is_finite()) {
            return None;
        }
        let ordinal = mount_ordinal(frame, surface, key);
        let id = WINDOWS
            .with_borrow(|windows| previous_mount(windows.get(&frame.window)?, surface, key, ordinal))
            .unwrap_or_else(|| NEXT_ELEMENT.fetch_add(1, Ordering::Relaxed));
        let mount_ancestors = || frame.mount_stack.iter().copied().map(ElementId::Surface).collect();
        let ancestors = match &frame.targets {
            Some(targets) if targets.has_target() => targets.ancestor_ids().collect(),
            _ => mount_ancestors(),
        };
        frame.elements.push(Element {
            id,
            surface,
            key,
            ordinal,
            bounds,
            ancestors,
        });
        frame.mount_stack.push(id);
        Some(MountScope { element: (id, surface) })
    })
}

pub(super) fn update_hover(id: u64, next: Option<Hover>) -> (bool, Option<Hover>) {
    HOVERED.with_borrow_mut(|active| {
        let previous = active.remove(&id);
        let stayed = match (&previous, &next) {
            (Some(previous), Some(next)) => {
                previous.target.as_ref().map(|target| &target.id) == next.target.as_ref().map(|target| &target.id)
            }
            (None, None) => true,
            _ => false,
        };
        if let Some(next) = next {
            active.insert(id, next);
        }
        (!stayed, previous)
    })
}

pub(super) fn hover_position(id: u64) -> Option<[f32; 2]> {
    HOVERED.with_borrow(|active| active.get(&id).map(|hover| hover.point))
}

pub(super) fn leave_hover(id: u64) -> Option<Hover> {
    HOVERED.with_borrow_mut(|active| active.remove(&id))
}

#[cfg(windows)]
#[test]
fn surface_window_exit_uses_the_last_position_and_clears_hover() {
    let id = 5;
    let hover = |point| Some(Hover { point, target: None });
    assert!(update_hover(id, hover([15.0, 20.0])).0);
    assert!(!update_hover(id, hover([17.0, 25.0])).0);
    assert_eq!(leave_hover(id).map(|hover| hover.point), Some([17.0, 25.0]));
    assert!(leave_hover(id).is_none());
    assert!(update_hover(id, hover([1.0, 2.0])).0);
    assert!(update_hover(id, None).0);
    assert!(leave_hover(id).is_none());
}

fn focused_ids(focus: Option<&FocusTarget>) -> impl Iterator<Item = ElementId> + '_ {
    let element = focus.and_then(|target| target.element.as_ref());
    element.into_iter().flat_map(|element| {
        std::iter::once(element)
            .chain(element.ancestors())
            .map(|ancestor| ancestor.id)
    })
}

#[test]
fn surface_focus_styles_follow_the_registered_target_without_callback_subscriptions() {
    let root = PointerTarget {
        suppresses_hitbox: false,
        hover_actor: false,
        id: ElementId::Surface(11),
        native_id: "channel-header".into(),
        surface: "headerBar",
        bounds: [0.0; 4],
        parent: None,
    };
    let button = PointerTarget {
        suppresses_hitbox: false,
        hover_actor: false,
        id: ElementId::Descendant(19),
        native_id: "search".into(),
        surface: "headerBar",
        bounds: [0.0; 4],
        parent: Some(std::sync::Arc::new(root)),
    };
    let focused = FocusTarget {
        key: [2, 3],
        element: Some(button),
        focus_visible: true,
    };
    assert!(focused_ids(Some(&focused)).eq([ElementId::Descendant(19), ElementId::Surface(11)]));
    assert!(!focused_ids(Some(&focused)).any(|id| id == ElementId::Surface(12)));
    assert_eq!(focused_ids(None).count(), 0);
}

fn publish(window: usize, frame: Frame) -> bool {
    WINDOWS.with_borrow_mut(|windows| {
        if frame.elements.is_empty() && !windows.contains_key(&window) {
            return false;
        }
        let current = windows.entry(window).or_insert_with(|| Window {
            id: NEXT_WINDOW.with(|next| next.replace(next.get() + 1)),
            revision: 0,
            guild_menu: None,
            panel_popups: [None; PopupOwner::ALL.len()],
            #[cfg(all(windows, target_arch = "x86_64"))]
            composer_popup: None,
            overlays: Vec::new(),
            elements: Vec::new(),
            focused: None,
            focus_style_scope: false,
            focus_path: Vec::new(),
            focus_paths: HashMap::new(),
            targets: None,
        });
        let previous = current.focused.clone();
        let previous_style_scope = current.focus_style_scope;
        let previous_key = previous.as_ref().map(|target| target.key);
        #[cfg(all(windows, target_arch = "x86_64"))]
        let composer_was_open = composer_controls_open(current);
        #[cfg(all(windows, target_arch = "x86_64"))]
        let composer_popup_was_pinned = current.composer_popup.is_some();
        match frame.focus {
            Some(focus) if focus.rendered.is_some() => {
                let focused = focus.rendered.flatten();
                let path = focused.and_then(|key| focus.paths.get(&key));
                let next = focused.map(|key| FocusTarget {
                    key,
                    focus_visible: focus_visible(focus.native_window),
                    element: if let Some(path) = path {
                        path.element.clone()
                    } else {
                        previous
                            .as_ref()
                            .filter(|target| target.key == key)
                            .and_then(|target| target.element.clone())
                    },
                });
                if previous_key != focused {
                    if let Some(target) = &previous {
                        crate::bridge::surface_focus(
                            &current.focus_path,
                            SurfaceEvent::Blur,
                            target.clone(),
                            next.clone(),
                        );
                    }
                    current.focus_path.clear();
                    current.focus_style_scope = false;
                }
                if let Some(path) = path {
                    current.focus_path.clone_from(&path.surfaces);
                    current.focus_style_scope = path.style_scope;
                }
                current.focused = next;
                current.focus_paths = focus.paths;
            }
            Some(_) => {}
            None => {
                current.focused = None;
                current.focus_style_scope = false;
                current.focus_path.clear();
                current.focus_paths.clear();
            }
        }
        let menu_was_pinned = current.guild_menu.is_some();
        let panels_were_pinned = current.panel_popups.map(|popup| popup.is_some());
        if frame.painted {
            let focus = current.focused.as_ref().map(|target| target.key);
            let opened = (GUILD_MENU_REQUEST.get() == Some(window))
                .then(|| {
                    GUILD_MENU_REQUEST.set(None);
                    frame
                        .overlays
                        .iter()
                        .rev()
                        .find(|overlay| overlay.kind == OverlayKind::Dialog)
                        .copied()
                })
                .flatten();
            current.guild_menu = update_overlay(current.guild_menu, opened, &frame.overlays, focus);
            let opened = PANEL_POPUP_REQUEST
                .get()
                .filter(|&(handle, _)| handle == window)
                .and_then(|(_, popup)| {
                    PANEL_POPUP_REQUEST.set(None);
                    frame
                        .overlays
                        .iter()
                        .rev()
                        .find(|overlay| popup.accepts(overlay) && !current.overlays.contains(overlay))
                        .copied()
                        .map(|overlay| (popup, overlay))
                });
            let search_opened = current
                .focus_path
                .iter()
                .any(|&(_, surface)| surface == "headerBar")
                .then(|| {
                    frame
                        .overlays
                        .iter()
                        .rev()
                        .find(|overlay| overlay.kind == OverlayKind::SearchFilters)
                        .copied()
                })
                .flatten();
            for owner in PopupOwner::ALL {
                let new = if owner == PopupOwner::Header && search_opened.is_some() {
                    search_opened
                } else {
                    opened.and_then(|(source, overlay)| (source == owner).then_some(overlay))
                };
                let panel = &mut current.panel_popups[owner as usize];
                *panel = update_overlay(*panel, new, &frame.overlays, focus);
            }
            #[cfg(all(windows, target_arch = "x86_64"))]
            {
                let previous = current.composer_popup;
                let expression = frame
                    .overlays
                    .iter()
                    .rev()
                    .find(|overlay| overlay.kind == OverlayKind::ComposerExpression)
                    .copied();
                current.composer_popup = update_overlay(previous, expression, &frame.overlays, focus);
            }
            current.overlays = frame.overlays;
            publish_geometry(current, frame.elements);
            current.targets = frame.targets;
            current
                .focus_path
                .retain(|&(id, _)| current.elements.iter().any(|element| element.id == id));
        }
        #[cfg(all(windows, target_arch = "x86_64"))]
        if composer_was_open != composer_controls_open(current) {
            crate::plugin_api::chat_buttons::composer_state_changed();
        }
        let focus_changed = super::surface_css::needs_focus()
            && (!super::surface_css::focus_requires_attributes() || previous_style_scope || current.focus_style_scope)
            && focused_ids(previous.as_ref()).ne(focused_ids(current.focused.as_ref()));
        if let Some(target) = current
            .focused
            .as_ref()
            .filter(|target| Some(target.key) != previous_key)
        {
            crate::bridge::surface_focus(&current.focus_path, SurfaceEvent::Focus, target.clone(), previous);
        }
        // Closing the deferred expression picker also exposes cached content
        // outside the composer. Repaint the window once after it is removed.
        #[cfg(all(windows, target_arch = "x86_64"))]
        let composer_popup_closed = composer_popup_was_pinned && current.composer_popup.is_none();
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        let composer_popup_closed = false;
        focus_changed
            || composer_popup_closed
            || menu_was_pinned != current.guild_menu.is_some()
            || panels_were_pinned != current.panel_popups.map(|popup| popup.is_some())
    })
}

fn update_overlay(
    previous: Option<PinnedOverlay>,
    opened: Option<Overlay>,
    overlays: &[Overlay],
    focus: Option<FocusId>,
) -> Option<PinnedOverlay> {
    if let Some(overlay) = opened {
        return Some(PinnedOverlay { overlay, focus });
    }
    let mut previous = previous?;
    if overlays.contains(&previous.overlay) {
        previous.focus = focus;
        return Some(previous);
    }
    // Cached overlays can replay without prepainting their Div. The overlay's
    // native focus survives replay and is released when the overlay closes.
    (previous.overlay.kind.can_replay_with_focus() && focus.is_some() && focus == previous.focus).then_some(previous)
}

fn publish_geometry(current: &mut Window, elements: Vec<Element>) {
    let revision = surface_classes::ref_revision();
    if current.revision == revision && current.elements == elements {
        return;
    }
    let payload: Vec<_> = elements
        .iter()
        .map(|element| {
            json!({
                "id": element.id.to_string(),
                "surface": element.surface,
                "nativeId": surface_classes::native_id(element.surface),
                "bounds": element.bounds,
                "ancestors": element.ancestors.iter().map(ToString::to_string).collect::<Vec<_>>(),
            })
        })
        .collect();
    if crate::bridge::surface_frame(current.id, json!(payload).to_string()) {
        HOVERED.with_borrow_mut(|active| {
            for removed in current
                .elements
                .iter()
                .filter(|previous| !elements.iter().any(|next| next.id == previous.id))
            {
                active.remove(&removed.id);
            }
        });
        current.revision = revision;
        current.elements = elements;
    }
}
