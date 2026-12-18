use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Instant,
};

use iced_x86::{Mnemonic, OpKind, Register};

use super::super::{
    locate, surface_animation,
    surface_resolver::x64_function,
    surface_transition::{Animated, Curve, Timing},
};
use crate::utils::image::Image;

type SetWidth = unsafe extern "C-unwind" fn(*mut u8, *mut u8, f32) -> *mut u8;
static ORIGINAL: OnceLock<SetWidth> = OnceLock::new();
static WORKSPACE_WIDTHS: AtomicBool = AtomicBool::new(false);
static MEMBER_WIDTH: AtomicUsize = AtomicUsize::new(0);
const PEEK_WIDTH: f32 = 12.0;
// Leave a usable target inside the platform's window resize edge.
const MEMBER_PEEK_WIDTH: f32 = 24.0;

thread_local! {
    static DRAW: Cell<Option<Frame>> = const { Cell::new(None) };
    static WIDTHS: Cell<[[f32; 2]; 2]> = const { Cell::new([[0.0; 2]; 2]) };
    static WINDOWS: RefCell<HashMap<usize, WindowWidths>> = RefCell::new(HashMap::new());
}

#[derive(Clone, Copy)]
struct Frame {
    window: usize,
    time: Instant,
    animate: bool,
    scheduled_views: [Option<u64>; 6],
    account_dock_fill: Option<[f32; 4]>,
    account_reveal: Option<f32>,
    title_reveal: Option<(f32, f32)>,
    composer_row: usize,
    composer_wrapper: usize,
}

#[derive(Clone, Copy)]
enum Panel {
    Rail,
    Channels,
    Members,
}

#[derive(Default)]
struct WindowWidths {
    panels: [Option<WidthMotion>; 3],
    indicator: Option<[f32; 2]>,
    account_width: Option<f32>,
    account_reveal: ToggleMotion,
    title: TitleMotion,
    composer_reveal: ToggleMotion,
    composer_width: Option<f32>,
    composer_bounds: Option<[f32; 4]>,
    reveal_hover: [bool; REVEAL_SURFACES.len()],
}

#[derive(Default)]
struct TitleMotion {
    caption_height: Option<f32>,
    reveal: ToggleMotion,
}

#[derive(Default)]
struct ToggleMotion {
    reveal: Option<Animated<f32>>,
    start_after_draw: bool,
}

impl ToggleMotion {
    fn sample(&mut self, frame: Frame, expanded: bool) -> (f32, bool) {
        let target = if expanded { 1.0 } else { 0.0 };
        if !frame.animate {
            *self = Self::default();
            return (target, false);
        }
        let reveal = self.reveal.get_or_insert_with(|| Animated::new(target, frame.time));
        let changed = target != reveal.target();
        let sample = reveal.update(frame.time, target, collapse_timing(!expanded), |start, end, p| {
            start + (end - start) * p
        });
        self.start_after_draw |= changed && sample.1;
        sample
    }

    fn finish_frame(&mut self, now: Instant) {
        if std::mem::take(&mut self.start_after_draw)
            && let Some(reveal) = &mut self.reveal
        {
            reveal.start_at(now);
        }
    }
}

struct WidthMotion {
    animated: Animated<f32>,
    natural: f32,
    collapsed: bool,
    running: bool,
    opacity: f32,
    hover_width: f32,
    start_after_draw: bool,
}

pub(super) struct FrameScope(Option<Frame>);

impl Drop for FrameScope {
    fn drop(&mut self) {
        if let Some(frame) = DRAW.replace(self.0.take()) {
            WINDOWS.with_borrow_mut(|windows| {
                if let Some(state) = windows.get_mut(&frame.window) {
                    let now = Instant::now();
                    for panel in state.panels.iter_mut().flatten() {
                        if std::mem::take(&mut panel.start_after_draw) {
                            panel.animated.start_at(now);
                        }
                    }
                    state.account_reveal.finish_frame(now);
                    state.title.reveal.finish_frame(now);
                    state.composer_reveal.finish_frame(now);
                }
            });
        }
    }
}

pub(super) unsafe fn begin_frame(window: usize, app: usize) -> FrameScope {
    // SAFETY: Window::draw owns the native App for this frame.
    let animate = !unsafe { surface_animation::reduce_motion(app) };
    FrameScope(DRAW.replace(Some(Frame {
        window,
        time: Instant::now(),
        animate,
        scheduled_views: [None; 6],
        account_dock_fill: None,
        account_reveal: None,
        title_reveal: None,
        composer_row: 0,
        composer_wrapper: 0,
    })))
}

const REVEAL_SURFACES: [(&str, &str); 5] = [
    ("guildBar", "data-vc-collapsible-ui-guild-bar"),
    ("sidebar", "data-vc-collapsible-ui-channel-list"),
    ("titleBar", "data-vc-collapsible-ui-title-bar"),
    ("headerBar", "data-vc-collapsible-ui-header-bar"),
    ("membersList", "data-vc-collapsible-ui-members-list"),
];

pub(in crate::components::gpui) fn reveal_hovered(window: usize, surface: &str) -> bool {
    let Some(index) = REVEAL_SURFACES.iter().position(|(name, _)| *name == surface) else {
        return false;
    };
    WINDOWS.with_borrow(|windows| windows.get(&window).is_some_and(|state| state.reveal_hover[index]))
}

pub(super) fn draw_reveal_hovered(surface: &str) -> bool {
    DRAW.get().is_some_and(|frame| reveal_hovered(frame.window, surface))
}

pub(super) fn update_reveal_hover(window: usize, point: Option<[f32; 2]>) -> bool {
    if !crate::plugin_api::surface_classes::active() {
        return false;
    }
    let next = REVEAL_SURFACES.map(|(surface, attribute)| {
        let width = if surface == "sidebar" && uses_native_width("sidebar-nav") {
            if !crate::plugin_api::surface_classes::data(surface).contains_key(attribute) {
                return false;
            }
            Some(WINDOWS.with_borrow(|windows| {
                windows
                    .get(&window)
                    .and_then(|state| state.panels[Panel::Channels as usize].as_ref())
                    .map_or(PEEK_WIDTH, |motion| motion.hover_width)
            }))
        } else {
            None
        };
        point.is_some_and(|point| super::super::surface_refs::surface_at_pointer(window, surface, point, width))
    });
    let previous = WINDOWS.with_borrow_mut(|windows| {
        windows
            .get_mut(&window)
            .map(|state| std::mem::replace(&mut state.reveal_hover, next))
    });
    previous.is_some_and(|previous| {
        REVEAL_SURFACES.iter().enumerate().any(|(index, (surface, attribute))| {
            previous[index] != next[index] && crate::plugin_api::surface_classes::data(surface).contains_key(*attribute)
        })
    })
}

pub(super) fn sample_title_reveal(window: usize, caption_height: Option<f32>) -> Option<(f32, f32)> {
    let frame = DRAW.get().filter(|frame| frame.window == window)?;
    let data = crate::plugin_api::surface_classes::data("titleBar");
    let enabled = data.contains_key("data-vc-collapsible-ui-title-bar");
    let expanded =
        data.contains_key("data-vc-collapsible-ui-interaction-expanded") || reveal_hovered(window, "titleBar");
    let strip_height: f32 = if data.contains_key("data-vc-collapsible-ui-title-drag-strip") {
        18.0
    } else {
        14.0
    };
    let mut running = false;
    let sample = WINDOWS.with_borrow_mut(|windows| {
        let title = &mut windows.entry(window).or_default().title;
        if let Some(height) = caption_height.filter(|height| *height > 0.0) {
            title.caption_height = Some(height);
        }
        if !enabled {
            title.reveal = ToggleMotion::default();
            return None;
        }
        let natural = title.caption_height?;
        let progress = if let Some((progress, _)) = frame.title_reveal {
            progress
        } else {
            let (progress, active) = title.reveal.sample(frame, expanded);
            running = active;
            progress
        };
        let strip = strip_height.min(natural);
        Some((progress, strip + (natural - strip) * progress))
    });
    DRAW.set(Some(Frame {
        title_reveal: sample,
        ..frame
    }));
    schedule_motion_frame(running);
    sample
}

pub(in crate::components::gpui) fn native_title_progress() -> Option<f32> {
    DRAW.get()?.title_reveal.map(|(progress, _)| progress)
}

pub(super) fn sample_composer_reveal(row: usize, expanded: bool) -> Option<(f32, Option<f32>)> {
    let frame = DRAW.get()?;
    DRAW.set(Some(Frame {
        composer_row: row,
        ..frame
    }));
    let (progress, running, width) = WINDOWS.with_borrow_mut(|windows| {
        let state = windows.entry(frame.window).or_default();
        let (progress, running) = state.composer_reveal.sample(frame, expanded);
        (progress, running, state.composer_width)
    });
    schedule_motion_frame(running);
    Some((progress, width))
}

pub(super) fn observe_composer_width(window: usize, identity: usize, width: f32) {
    if identity == 0
        || !width.is_finite()
        || width <= 0.0
        || !DRAW
            .get()
            .is_some_and(|frame| frame.window == window && frame.composer_row == identity)
    {
        return;
    }
    WINDOWS.with_borrow_mut(|windows| windows.entry(window).or_default().composer_width = Some(width));
}

pub(super) fn track_composer_wrapper(identity: usize) -> bool {
    let Some(frame) = DRAW.get().filter(|_| identity != 0) else {
        return false;
    };
    DRAW.set(Some(Frame {
        composer_wrapper: identity,
        ..frame
    }));
    true
}

pub(super) fn observe_composer_bounds(window: usize, identity: usize, bounds: [f32; 4]) -> bool {
    if identity != 0
        && DRAW
            .get()
            .is_some_and(|frame| frame.window == window && frame.composer_wrapper == identity)
    {
        let bounds = bounds.into_iter().all(f32::is_finite).then_some(bounds);
        WINDOWS.with_borrow_mut(|windows| windows.entry(window).or_default().composer_bounds = bounds);
        crate::plugin_api::chat_buttons::remember_action_view(super::Gpui::rendered_view_id(
            window as *mut std::ffi::c_void,
        ));
        return true;
    }
    false
}

pub(super) fn composer_bounds(window: usize) -> Option<[f32; 4]> {
    WINDOWS.with_borrow(|windows| windows.get(&window)?.composer_bounds)
}

pub(super) fn reset_composer() {
    if let Some(frame) = DRAW.get() {
        WINDOWS.with_borrow_mut(|windows| {
            if let Some(state) = windows.get_mut(&frame.window) {
                state.composer_reveal = ToggleMotion::default();
                state.composer_width = None;
                state.composer_bounds = None;
            }
        });
    }
}

pub(super) fn observe_account_dock_fill(window: usize, fill: Option<[f32; 4]>) {
    if let Some(frame) = DRAW.get().filter(|frame| frame.window == window) {
        DRAW.set(Some(Frame {
            account_dock_fill: fill.filter(|color| color[3] == 1.0),
            ..frame
        }));
    }
}

pub(in crate::components::gpui) fn account_dock_fill() -> Option<[f32; 4]> {
    DRAW.get()?.account_dock_fill
}

pub(in crate::components::gpui) fn account_reveal() -> Option<f32> {
    DRAW.get()?.account_reveal
}

pub(in crate::components::gpui) fn sample_account_reveal(enabled: bool, expanded: bool) {
    let Some(frame) = DRAW.get() else { return };
    let (value, running) = WINDOWS.with_borrow_mut(|windows| {
        let state = windows.entry(frame.window).or_default();
        if !enabled {
            state.account_reveal = ToggleMotion::default();
            return (0.0, false);
        }
        state.account_reveal.sample(frame, expanded)
    });
    DRAW.set(Some(Frame {
        account_reveal: (enabled && (expanded || running)).then_some(value),
        ..frame
    }));
    schedule_motion_frame(running);
}

pub(in crate::components::gpui) fn account_indicator() -> Option<[f32; 2]> {
    let frame = DRAW.get()?;
    WINDOWS.with_borrow(|windows| windows.get(&frame.window)?.indicator)
}

pub(in crate::components::gpui) fn account_width() -> Option<f32> {
    let frame = DRAW.get()?;
    WINDOWS.with_borrow(|windows| windows.get(&frame.window)?.account_width)
}

pub(super) fn motion_opacity(id: &str) -> Option<f32> {
    let panel = match id {
        "rail-nav" => Panel::Rail,
        "sidebar-nav" => Panel::Channels,
        "side-panel-members" | "member-list-aside" => Panel::Members,
        _ => return None,
    };
    let frame = DRAW.get()?;
    WINDOWS.with_borrow(|windows| {
        let motion = windows.get(&frame.window)?.panels[panel as usize].as_ref()?;
        (motion.running || motion.collapsed).then_some(motion.opacity)
    })
}

pub(in crate::components::gpui) fn uses_native_width(id: &str) -> bool {
    match id {
        "rail-nav" | "sidebar-nav" => WORKSPACE_WIDTHS.load(Ordering::Acquire),
        "side-panel-members" => MEMBER_WIDTH.load(Ordering::Acquire) != 0,
        _ => false,
    }
}

pub(super) fn install(image: &Image) -> Result<(), String> {
    let size = locate::Layout::resolve(image)?.size;
    let [splitter] = super::string_refs(image, b"channel-sidebar-resize")[..] else {
        return Err("sidebar splitter marker unavailable".into());
    };
    let (start, end) = image
        .function_bounds(splitter)
        .ok_or("workspace renderer unavailable")?;
    let [body] = super::string_refs(image, b"app-body")
        .into_iter()
        .filter(|site| (splitter..end).contains(site))
        .collect::<Vec<_>>()[..]
    else {
        return Err("workspace body marker unavailable".into());
    };
    let code = x64_function(image, start).ok_or("workspace renderer unreadable")?;
    let matches_width = |target| {
        let Some((entry, end)) = image.function_bounds(target) else {
            return false;
        };
        if entry != target || end - entry > 64 {
            return false;
        }
        let Some(code) = x64_function(image, target) else {
            return false;
        };
        code.windows(3).any(|ops| {
            let [load, shift, store] = ops else { return false };
            load.mnemonic() == Mnemonic::Movd
                && load.op1_register() == Register::XMM2
                && shift.mnemonic() == Mnemonic::Shl
                && shift.op1_kind() == OpKind::Immediate8
                && shift.immediate8() == 32
                && load.op0_register().full_register() == shift.op0_register()
                && store.mnemonic() == Mnemonic::Mov
                && store.op0_kind() == OpKind::Memory
                && store.memory_base() == Register::RDX
                && store.memory_index() == Register::None
                && store.memory_displacement64() as usize == size
                && store.op1_register() == shift.op0_register()
        })
    };
    let calls: Vec<_> = code
        .iter()
        .filter_map(|ins| {
            let site = ins.ip() as usize;
            if !(splitter..body).contains(&site) || ins.op0_kind() != OpKind::NearBranch64 {
                return None;
            }
            let target = locate::call_target(image, ins)?;
            matches_width(target).then_some((site, target))
        })
        .collect();
    let &(_, target) = calls.first().ok_or("workspace width calls unavailable")?;
    if calls.len() != 3 || calls.iter().any(|&(_, other)| other != target) {
        return Err("workspace width calls did not agree".into());
    }
    let replacements = [
        rail_width as *const (),
        channel_width as *const (),
        combined_width as *const (),
    ];
    let patches = calls
        .into_iter()
        .zip(replacements)
        .map(|((site, target), replacement)| super::panel_mount::Patch::plan(image, site, target, replacement as usize))
        .collect::<Result<Vec<_>, _>>()?;
    // SAFETY: the verifier checked the width input and style write ABI.
    ORIGINAL
        .set(unsafe { std::mem::transmute::<usize, SetWidth>(target) })
        .map_err(|_| "workspace width probe already installed")?;
    for (index, patch) in patches.iter().enumerate() {
        if !unsafe { patch.apply() } {
            for prior in &patches[..index] {
                unsafe { prior.restore() };
            }
            return Err("workspace width probe could not patch its calls".into());
        }
    }
    WORKSPACE_WIDTHS.store(true, Ordering::Release);
    crate::log("CollapsibleUI: workspace sidebar layout installed");
    Ok(())
}

unsafe extern "C-unwind" fn rail_width(out: *mut u8, style: *mut u8, width: f32) -> *mut u8 {
    let desired = panel_width(
        Panel::Rail,
        "guildBar",
        "data-vc-collapsible-ui-guild-bar",
        width,
        PEEK_WIDTH,
    );
    WIDTHS.set([[width, desired], [0.0; 2]]);
    // SAFETY: the caller gave the original builder these native arguments.
    unsafe { ORIGINAL.get().unwrap()(out, style, desired) }
}

fn panel_width(panel: Panel, surface: &str, attribute: &str, width: f32, peek: f32) -> f32 {
    let props = crate::plugin_api::surface_classes::data(surface);
    let enabled = props.contains_key(attribute);
    let frame = DRAW.get();
    // A row's hitbox can disappear when its hover controls replace it.
    // The panel stays open while the pointer is still inside its laid-out strip.
    let reveal_hovered = frame.is_some_and(|frame| reveal_hovered(frame.window, surface));
    let interaction = if surface == "sidebar" {
        "data-vc-collapsible-ui-sidebar-focus"
    } else {
        "data-vc-collapsible-ui-interaction-expanded"
    };
    let collapsed = enabled
        && !props.contains_key(interaction)
        && !reveal_hovered
        && !super::super::surface_css::account_reopens_sidebar(&props)
        && !match surface {
            "guildBar" => super::super::surface_refs::guild_menu_pinned(),
            "sidebar" => super::super::surface_refs::channel_popup_pinned(),
            "membersList" => super::super::surface_refs::member_popup_pinned(),
            _ => false,
        };
    let target = if collapsed { width.min(peek) } else { width };
    let Some(frame) = frame else { return target };
    let (value, running) = WINDOWS.with_borrow_mut(|windows| {
        let motion = &mut windows.entry(frame.window).or_default().panels[panel as usize];
        if !enabled || !width.is_finite() {
            *motion = None;
            return (target, false);
        }
        let motion = motion.get_or_insert_with(|| WidthMotion {
            animated: Animated::new(target, frame.time),
            natural: width,
            collapsed,
            running: false,
            opacity: 1.0,
            hover_width: width.min(peek),
            start_after_draw: false,
        });
        // Native resizes should follow the divider immediately. Only a change
        // in collapse state starts a motion.
        if motion.natural != width && motion.collapsed == collapsed {
            motion.animated = Animated::new(target, frame.time);
        }
        motion.natural = width;
        let changed = motion.collapsed != collapsed;
        motion.collapsed = collapsed;
        let mut timing = collapse_timing(collapsed);
        timing.applies = frame.animate;
        let (value, running) = motion
            .animated
            .update(frame.time, target, timing, |start, end, progress| {
                start + (end - start) * progress
            });
        motion.running = running;
        let value = value.max(width.min(peek));
        motion.hover_width = if collapsed { width.min(peek) } else { value };
        // Retain a clear hover strip until there is room to reveal the row.
        let visible = (value - peek) / (width - peek).max(1.0);
        motion.opacity = ((visible - 0.12) / 0.48).clamp(0.0, 1.0);
        motion.start_after_draw |= running && changed;
        (value, running)
    });
    schedule_motion_frame(running);
    value
}

fn collapse_timing(collapsed: bool) -> Timing {
    Timing {
        applies: true,
        duration: if collapsed { 0.200 } else { 0.225 },
        delay: 0.0,
        curve: if collapsed {
            Curve([0.28, 0.08, 0.28, 1.0])
        } else {
            Curve([0.28, 0.24, 0.38, 1.03])
        },
    }
}

fn schedule_motion_frame(running: bool) {
    let Some(mut frame) = DRAW.get().filter(|_| running) else {
        return;
    };
    // A native frame request invalidates the current rendered view. A different
    // view in the same Window can be animating and needs its own request.
    let view = super::Gpui::rendered_view_id(frame.window as *mut std::ffi::c_void);
    if frame.scheduled_views.contains(&Some(view)) {
        return;
    }
    if let Some(slot) = frame.scheduled_views.iter_mut().find(|slot| slot.is_none()) {
        *slot = Some(view);
        DRAW.set(Some(frame));
    }
    // SAFETY: sampling only runs within the live native draw scope.
    if !unsafe { surface_animation::request_frame(frame.window) } {
        crate::plugin_api::surface_classes::redraw();
    }
}

pub(super) fn install_member_width(image: &Image) -> Result<(), String> {
    let refs = super::string_refs(image, b"member-list-aside");
    let renders: std::collections::BTreeSet<_> =
        refs.into_iter().filter_map(|site| image.function_start(site)).collect();
    let [render] = renders.into_iter().collect::<Vec<_>>()[..] else {
        return Err("member list width owner unavailable".into());
    };
    let code = x64_function(image, render).ok_or("member list renderer unreadable")?;
    let mut helpers = code.windows(9).filter_map(|ops| {
        let [read, _, save, _, _, scale, _, add, multiply] = ops else {
            return None;
        };
        let target = locate::call_target(image, read)?;
        let register = save.op0_register();
        if save.mnemonic() != Mnemonic::Movdqa
            || save.op1_register() != Register::XMM0
            || locate::call_target(image, scale).is_none()
            || add.mnemonic() != Mnemonic::Addss
            || add.op0_register() != register
            || multiply.mnemonic() != Mnemonic::Mulss
            || multiply.op0_register() != register
            || multiply.op1_register() != Register::XMM0
        {
            return None;
        }
        let helper = x64_function(image, target)?;
        (helper.len() < 20
            && helper.iter().any(|ins| {
                ins.mnemonic() == Mnemonic::Movss
                    && ins.op0_register() == Register::XMM0
                    && ins.op1_kind() == OpKind::Memory
                    && ins.memory_index() == Register::RAX
                    && ins.memory_index_scale() == 4
            }))
        .then_some(target)
    });
    let target = helpers
        .next()
        .filter(|_| helpers.next().is_none())
        .ok_or("member width helper unavailable")?;
    crate::utils::arguments::forwards(image, target, 0).map_err(|error| error.describe("member width helper"))?;
    // SAFETY: the member list calls this helper with no arguments and consumes the f32 return.
    let hook = unsafe { crate::utils::hook::Hook::install(target, member_width as *const () as usize, &MEMBER_WIDTH)? };
    std::mem::forget(hook);
    crate::log("CollapsibleUI: native member width installed");
    Ok(())
}

extern "C-unwind" fn member_width() -> f32 {
    let target = MEMBER_WIDTH.load(Ordering::Acquire);
    // SAFETY: Hook::install records the verified helper trampoline before redirecting it.
    let original: extern "C-unwind" fn() -> f32 = unsafe { std::mem::transmute(target) };
    // Phoenix adds its native one-pixel divider before scaling.
    panel_width(
        Panel::Members,
        "membersList",
        "data-vc-collapsible-ui-members-list",
        original(),
        MEMBER_PEEK_WIDTH,
    )
}

unsafe extern "C-unwind" fn channel_width(out: *mut u8, style: *mut u8, width: f32) -> *mut u8 {
    let desired = panel_width(
        Panel::Channels,
        "sidebar",
        "data-vc-collapsible-ui-channel-list",
        width,
        PEEK_WIDTH,
    );
    WIDTHS.set([WIDTHS.get()[0], [width, desired]]);
    // SAFETY: the native builder retains normal ownership of the refinement.
    unsafe { ORIGINAL.get().unwrap()(out, style, desired) }
}

unsafe extern "C-unwind" fn combined_width(out: *mut u8, style: *mut u8, width: f32) -> *mut u8 {
    let [[native_rail, rail], [native_channels, channels]] = WIDTHS.replace([[0.0; 2]; 2]);
    // The combined width includes both sections and a native divider.
    let divider = width - native_rail - native_channels;
    let valid = native_rail > PEEK_WIDTH && native_channels > PEEK_WIDTH && (0.0..=4.0).contains(&divider);
    let desired = if valid { rail + channels + divider } else { width };
    if let Some(frame) = DRAW.get() {
        WINDOWS.with_borrow_mut(|windows| {
            let state = windows.entry(frame.window).or_default();
            state.account_width = valid.then_some(width - 12.0);
            state.indicator = valid.then(|| {
                let expansion = ((rail - PEEK_WIDTH) / (native_rail - PEEK_WIDTH))
                    .max((channels - PEEK_WIDTH) / (native_channels - PEEK_WIDTH))
                    .clamp(0.0, 1.0);
                let dot_padding = PEEK_WIDTH * 2.0 + divider - 8.0;
                let padding = dot_padding + (12.0 - dot_padding) * expansion;
                [padding / 2.0, desired - padding]
            });
        });
    }
    // SAFETY: the original builder receives the same style and a pixel width.
    unsafe { ORIGINAL.get().unwrap()(out, style, desired) }
}
