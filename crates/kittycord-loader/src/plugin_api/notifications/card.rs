use std::collections::VecDeque;
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind};
use serde_json::json;

use crate::api::settings_model;
use crate::components::gpui::{self, Div, Gpui};
use crate::components::plugin_modal::parse_color;
use crate::utils::flow::{self, Holder, Value};
use crate::utils::image::{Image, Survivors};
use crate::utils::ops::Op;

pub const CLICK_EVENT: &str = "equicord:notification-click";
pub const CLOSE_EVENT: &str = "equicord:notification-close";

const WAITING: usize = 64;
const TICK: Duration = Duration::from_millis(50);
const DEFAULT_TIMEOUT: u64 = 5000;
// The title bar row ends where the caption buttons start.
pub const CAPTIONS: f32 = if cfg!(windows) { 117.0 } else { 0.0 };
const WIDTH: f32 = 380.0;

// An animated image keeps its view redrawing while Phoenix is idle.
const FRAMES: &[u8] = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\0\0\0!\xff\x0bNETSCAPE2.0\x03\x01\0\0\0\
!\xf9\x04\x01\x05\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0\
!\xf9\x04\x01\x05\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";

const SURFACE: [f32; 4] = [0.65, 0.05, 0.14, 1.0];
const TEXT: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const BODY: [f32; 4] = [0.0, 0.0, 0.86, 1.0];
const BRAND: [f32; 4] = [0.653, 0.85, 0.65, 1.0];

#[derive(Clone, Copy, PartialEq)]
pub enum Click {
    Plugin,
    Log,
    Restart,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Toast {
    pub corner: Corner,
    pub opacity: f32,
    pub timeout: Option<Duration>,
    pub limit: usize,
}

#[derive(Clone)]
pub struct Card {
    pub id: u64,
    pub title: String,
    pub body: String,
    pub icon: Option<&'static str>,
    pub image: Option<(&'static str, f32)>,
    pub color: Option<String>,
    pub permanent: bool,
    pub dismiss_on_click: bool,
    pub click: Click,
    pub toast: Option<Toast>,
}

struct State {
    cards: VecDeque<Card>,
    toasts: Vec<(Card, Duration)>,
    elapsed: Duration,
    drawn: bool,
    missed: usize,
    ticking: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    cards: VecDeque::new(),
    toasts: Vec::new(),
    elapsed: Duration::ZERO,
    drawn: false,
    missed: 0,
    ticking: false,
});
// The title bar is a cached view of its own, which a workspace redraw does not reach.
static TITLE_VIEW: AtomicU64 = AtomicU64::new(0);
static HOVERED: AtomicBool = AtomicBool::new(false);
static TOAST_HOVERED: AtomicU64 = AtomicU64::new(0);
static REDRAW_QUEUED: AtomicBool = AtomicBool::new(false);

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|err| err.into_inner())
}

#[cfg(windows)]
pub fn focused() -> bool {
    unsafe extern "system" {
        fn GetForegroundWindow() -> *mut c_void;
        fn GetWindowThreadProcessId(window: *mut c_void, process: *mut u32) -> u32;
    }
    let mut process = 0;
    // SAFETY: GetForegroundWindow may return null, which GetWindowThreadProcessId tolerates.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut process) };
    process == std::process::id()
}

#[cfg(not(windows))]
static WINDOW_FOCUSED: AtomicBool = AtomicBool::new(true);

#[cfg(not(windows))]
pub fn note_focus(focused: bool) {
    WINDOW_FOCUSED.store(focused, Ordering::Relaxed);
}

#[cfg(not(windows))]
pub fn focused() -> bool {
    WINDOW_FOCUSED.load(Ordering::Relaxed)
}

fn timeout() -> Duration {
    let millis = settings_model::value("notifications.timeout").and_then(|v| v.as_u64());
    Duration::from_millis(millis.unwrap_or(DEFAULT_TIMEOUT))
}

fn emit(event: &str, id: u64) {
    crate::bridge::dispatch_event(event, json!({ "id": id }));
}

pub fn push(card: Card) {
    let mut state = state();
    let mut dropped = Vec::new();
    if let Some(toast) = card.toast {
        state.toasts.push((card, Duration::ZERO));
        let beside = |card: &Card| card.toast.is_some_and(|other| other.corner == toast.corner);
        let mut over = state
            .toasts
            .iter()
            .filter(|(card, _)| beside(card))
            .count()
            .saturating_sub(toast.limit);
        state.toasts.retain(|(card, _)| {
            if over == 0 || !beside(card) {
                return true;
            }
            over -= 1;
            dropped.push(card.clone());
            false
        });
    } else {
        state.cards.push_back(card);
        dropped.extend((state.cards.len() > WAITING).then(|| state.cards.remove(1)).flatten());
    }
    tick(&mut state);
    drop(state);
    for card in dropped {
        emit(CLOSE_EVENT, card.id);
    }
    redraw();
    super::wake();
}

pub fn miss() {
    let mut state = state();
    state.missed += 1;
    tick(&mut state);
}

fn close(id: u64) -> Option<Card> {
    let mut state = state();
    if let Some(at) = state.toasts.iter().position(|(card, _)| card.id == id) {
        let (card, _) = state.toasts.remove(at);
        drop(state);
        emit(CLOSE_EVENT, id);
        redraw();
        return Some(card);
    }
    if state.cards.front()?.id != id {
        return None;
    }
    let card = state.cards.pop_front()?;
    state.elapsed = Duration::ZERO;
    state.drawn = false;
    HOVERED.store(false, Ordering::Relaxed);
    if !focused() {
        state.missed += 1;
        tick(&mut state);
    }
    drop(state);
    emit(CLOSE_EVENT, card.id);
    redraw();
    Some(card)
}

pub fn redraw() {
    if REDRAW_QUEUED.swap(true, Ordering::AcqRel) {
        return;
    }
    let queued = super::on_app(|app| {
        REDRAW_QUEUED.store(false, Ordering::Release);
        Gpui::notify_current_view(app);
        Gpui::notify_view(app, TITLE_VIEW.load(Ordering::Relaxed));
    });
    if queued.is_err() {
        REDRAW_QUEUED.store(false, Ordering::Release);
    }
}

pub fn capture_title_view(window: *mut c_void) {
    // Popouts draw this title bar too.
    if window as usize != Gpui::main_window() {
        return;
    }
    let view = Gpui::rendered_view_id(window);
    if view != 0 {
        TITLE_VIEW.store(view, Ordering::Relaxed);
    }
}

fn tick(state: &mut State) {
    if state.ticking || cfg!(test) {
        return;
    }
    state.ticking = true;
    std::thread::spawn(|| {
        let mut last = Instant::now();
        loop {
            std::thread::sleep(TICK);
            let passed = last.elapsed();
            last = Instant::now();
            let mut state = self::state();
            let hovered = TOAST_HOVERED.load(Ordering::Relaxed);
            let mut expired = Vec::new();
            state.toasts.retain_mut(|(card, elapsed)| {
                let limit = card.toast.and_then(|toast| toast.timeout).unwrap_or_else(timeout);
                if card.id == hovered {
                    *elapsed = Duration::ZERO;
                    return true;
                }
                if card.permanent || limit.is_zero() {
                    return true;
                }
                *elapsed += passed;
                if *elapsed < limit {
                    return true;
                }
                expired.push(card.id);
                false
            });
            if !state.toasts.is_empty() || !expired.is_empty() {
                drop(state);
                for id in expired {
                    emit(CLOSE_EVENT, id);
                }
                redraw();
                state = self::state();
            }
            if state.missed > 0 && focused() {
                let missed = std::mem::take(&mut state.missed);
                drop(state);
                let style = settings_model::value("notifications.useNative");
                if settings_model::get_or("notifications.missed", true)
                    && !timeout().is_zero()
                    && style.as_ref().and_then(|v| v.as_str()) == Some("never")
                {
                    push(Card {
                        id: super::next_id(),
                        title: "WHILE YOU WERE AWAY".to_owned(),
                        body: format!("{missed} notifications received"),
                        icon: None,
                        image: None,
                        color: None,
                        permanent: false,
                        dismiss_on_click: true,
                        click: Click::Log,
                        toast: None,
                    });
                }
                continue;
            }
            let Some(card) = state.cards.front() else {
                if state.missed == 0 && state.toasts.is_empty() {
                    state.ticking = false;
                    return;
                }
                continue;
            };
            let (id, permanent) = (card.id, card.permanent);
            let limit = timeout();
            if !state.drawn || permanent || limit.is_zero() || HOVERED.load(Ordering::Relaxed) {
                drop(state);
                redraw();
                continue;
            }
            state.elapsed += passed;
            let expired = state.elapsed >= limit;
            drop(state);
            if expired {
                close(id);
            } else {
                redraw();
            }
        }
    });
}

fn on_click(id: [u64; 2], _app: *mut c_void) {
    let state = state();
    let toast = state.toasts.iter().map(|(card, _)| card).find(|card| card.id == id[0]);
    let Some(card) = state.cards.front().filter(|card| card.id == id[0]).or(toast).cloned() else {
        return;
    };
    drop(state);
    match card.click {
        Click::Plugin => emit(CLICK_EVENT, card.id),
        Click::Log => crate::components::settings::tabs::equicord::open_notification_log(),
        Click::Restart => crate::patches::relaunch::request(),
    }
    if card.dismiss_on_click {
        close(card.id);
    }
}

fn on_dismiss(id: &str, _app: *mut c_void) {
    if let Ok(id) = id.parse() {
        close(id);
    }
}

fn on_hover(_hovered: bool, _app: *mut c_void) {
    redraw();
}

fn on_toast_hover(_id: u64, _hovered: bool, _app: *mut c_void) {
    redraw();
}

static VIEWPORT: AtomicUsize = AtomicUsize::new(0);

// Window::viewport_size, the first width and height pair the window overlays read.
pub fn locate_viewport(image: &Image) -> Result<usize, String> {
    let function = image
        .choose_in_file(
            &[b"components/window_overlays.rs"],
            20,
            Survivors::One,
            |(function, _)| Ok(function),
        )
        .named("window overlays")?;
    let (start, end) = image
        .function_bounds(function)
        .ok_or("window overlays have no bounds")?;
    let bytes = image.read(start, end - start).ok_or("window overlays are not mapped")?;
    let loads: Vec<(usize, usize)> = if image.arm64 {
        let mut loads = Vec::new();
        flow::walk::<()>(image, start, end, |ins, state| {
            if let Op::Load {
                dst,
                pair,
                mem,
                size: 4,
            } = ins.op
                && dst.0 >= 32
                && let Value::Loaded {
                    from: Holder::Argument(1),
                    offset,
                    ..
                } = state.load(mem, 0, 4)
                && offset > 0x1000
            {
                loads.push((1, offset as usize));
                if pair.is_some() {
                    loads.push((1, offset as usize + 4));
                }
            }
            ControlFlow::Continue(())
        });
        loads
    } else {
        Decoder::with_ip(64, bytes, start as u64, DecoderOptions::NONE)
            .into_iter()
            .filter(|ins| ins.mnemonic() == Mnemonic::Movss && ins.op1_kind() == OpKind::Memory)
            .map(|ins| (ins.memory_base() as usize, ins.memory_displacement64() as usize))
            .collect()
    };
    loads
        .windows(2)
        .find(|pair| pair[0].0 == pair[1].0 && pair[0].1 > 0x1000 && pair[1].1 == pair[0].1 + 4)
        .map(|pair| pair[0].1)
        .ok_or_else(|| "window size loads not found".to_owned())
}

pub fn install(image: &Image) -> String {
    match locate_viewport(image) {
        Ok(at) => {
            VIEWPORT.store(at, Ordering::Relaxed);
            format!("window size at {at:#x}")
        }
        Err(err) => format!("notification position: {err}"),
    }
}

pub fn window_size() -> Option<[f32; 2]> {
    let window = Gpui::main_window() as *const u8;
    let at = VIEWPORT.load(Ordering::Relaxed);
    if window.is_null() || at == 0 {
        return None;
    }
    // SAFETY: the main window is live on this thread and holds its viewport size at the located offset.
    let size = unsafe { window.add(at).cast::<[f32; 2]>().read_unaligned() };
    size.iter()
        .all(|along| (100.0..100_000.0).contains(along))
        .then(|| size.map(|along| along / crate::components::gpui::zoom()))
}

pub(crate) fn animation_tick(g: &Gpui, id: u64) -> Div {
    static ANIMATE: std::sync::Once = std::sync::Once::new();
    ANIMATE.call_once(|| crate::components::artwork::add("equicord/notification/frames.gif", FRAMES));
    g.animated_cover_image("equicord/notification/frames.gif", 1.0, 0.0, id)
}

fn frame(g: &Gpui, card: &Card, elapsed: Duration) -> Div {
    let mut content = g.stack(8.0);
    let header = g.style(g.flex(g.div()), |style| {
        style.px::<2>(style.layout.gap, 8.0);
        style.put(style.layout.justify_content, 6u8);
    });
    let title = g.style(g.text(&card.title, 16.0, 600.0, TEXT), |style| {
        style.flex_shrink(1.0);
        style.px::<1>(style.layout.min_size, 0.0);
    });
    let header = g.child(header, title);
    let cross = g.hover_icon("icons/XSmall.svg", 20.0, [0.0, 0.0, 0.7, 1.0], TEXT);
    let cross = g.attach_left_click_ids(cross, [card.id, 0], |id, _| {
        close(id[0]);
    });
    content = g.child(content, g.child(header, cross));
    if !card.body.is_empty() {
        content = g.child(content, g.text(&card.body, 14.0, 0.0, BODY));
    }
    let content = g.style(content, |style| {
        style.flex_grow(1.0);
        style.flex_shrink(1.0);
        style.px::<1>(style.layout.min_size, 0.0);
    });

    let mut row = g.style(g.flex(g.div()), |style| {
        style.px::<4>(style.layout.padding, 20.0);
        style.px::<2>(style.layout.gap, 20.0);
    });
    if let Some(icon) = card.icon {
        row = g.child(row, g.raster_image(icon, 64.0, 6.0));
    }
    let mut body = g.child(g.stack(0.0), g.child(row, content));
    if let Some((image, aspect)) = card.image {
        body = g.child(body, g.wide_image(image, WIDTH, WIDTH * aspect));
    }
    let limit = card.toast.and_then(|toast| toast.timeout).unwrap_or_else(timeout);
    if !card.permanent && !limit.is_zero() {
        let left = 1.0 - (elapsed.as_secs_f32() / limit.as_secs_f32()).min(1.0);
        let color = parse_color(card.color.as_deref(), BRAND);
        let bar = g.style(g.div(), |style| {
            style.width(left);
            style.px::<1>(style.layout.size + 8, 4.0);
            style.background(color);
        });
        body = g.child(body, bar);
    }
    let body = g.attach_left_click_ids(body, [card.id, 0], on_click);
    let frames = animation_tick(g, card.id);

    let frame = g.style(g.stack(0.0), |style| {
        style.px::<1>(style.layout.size, WIDTH);
        style.px::<4>(style.layout.corner_radii, 6.0);
        style.border();
        style.background(SURFACE);
        if let Some(toast) = card.toast {
            style.put(style.layout.opacity, 1u32);
            style.put(style.layout.opacity + 4, toast.opacity);
        }
    });
    let frame = g.block_mouse(g.child(g.child(frame, body), frames));
    let frame = match card.toast {
        Some(_) => g.attach_hover_id(frame, card.id, &TOAST_HOVERED, on_toast_hover),
        None => g.attach_hover_state(frame, &HOVERED, on_hover),
    };
    g.attach_right_click_owned(frame, &card.id.to_string(), on_dismiss)
}

pub fn overlay() -> Vec<[u64; 4]> {
    if !gpui::is_ready() {
        return Vec::new();
    }
    let (card, toasts) = {
        let mut state = state();
        let card = state.cards.front().cloned().map(|card| (card, state.elapsed));
        state.drawn |= card.is_some();
        (card, state.toasts.clone())
    };
    let g = Gpui;
    let bottom =
        settings_model::value("notifications.position").is_none_or(|position| position.as_str() != Some("top-right"));
    let queued = if bottom { Corner::BottomRight } else { Corner::TopRight };
    let mut columns = Vec::new();
    columns.extend(crate::plugin_api::notices::banner::overlay());
    for corner in [
        Corner::TopLeft,
        Corner::TopRight,
        Corner::BottomLeft,
        Corner::BottomRight,
    ] {
        let top = matches!(corner, Corner::TopLeft | Corner::TopRight);
        let mut frames: Vec<Div> = card
            .iter()
            .filter(|_| corner == queued)
            .chain(
                toasts
                    .iter()
                    .filter(|(card, _)| card.toast.is_some_and(|toast| toast.corner == corner)),
            )
            .map(|(card, elapsed)| frame(&g, card, *elapsed))
            .collect();
        if frames.is_empty() {
            continue;
        }
        if top {
            frames.reverse();
        }
        let height = window_size().filter(|_| !top).map(|[_, height]| height);
        let column = g.style(g.stack(12.0), |style| {
            style.put(style.layout.position, 1u8);
            style.px::<1>(style.layout.inset, 0.0);
            if matches!(corner, Corner::TopLeft | Corner::BottomLeft) {
                style.px::<1>(style.layout.inset + 24, 0.0);
            } else {
                style.px::<1>(style.layout.inset + 8, -CAPTIONS);
            }
            style.px::<1>(style.layout.size, WIDTH + 32.0);
            style.px::<4>(style.layout.padding, 16.0);
            if let Some(height) = height {
                style.px::<1>(style.layout.size + 8, height);
                style.put(style.layout.justify_content, 3u8);
            } else {
                style.px::<1>(style.layout.padding, 48.0);
            }
        });
        columns.extend(g.deferred(frames.into_iter().fold(column, |column, frame| g.child(column, frame))));
    }
    columns
}

#[cfg(test)]
pub fn drain() -> Vec<Card> {
    let mut state = state();
    let toasts: Vec<Card> = state.toasts.drain(..).map(|(card, _)| card).collect();
    state.cards.drain(..).chain(toasts).collect()
}

#[cfg(test)]
mod tests {
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Offset, Pins};

    #[test]
    fn locates_the_window_size() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let at = super::locate_viewport(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            Pins::open(&image, "notification_card").pin("viewport_offset", Some(Offset(at)));
        }
    }
}
