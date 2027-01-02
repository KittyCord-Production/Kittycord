use core::ffi::c_void;
use core::mem::transmute;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::modal::RENDER_WINDOW;
use super::{
    BASICS, BUTTON_FOR_CALLBACK, CONTROLS, CallbackVtable, DISMISS, DIV_VTABLE, Div, GROUP, Gpui, HOVER, OVERLAY,
    ScrollOffset, SharedString, Style, drop_owned_arg, zoom,
};
use crate::utils::leaked_text;

use super::menu_navigation::{self, Item};

#[derive(Clone, Copy)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum MenuMark {
    None,
    Submenu,
    Checkbox(bool),
    Radio(bool),
}
type MenuAction = fn(&'static str);
// The Equicord reference menus use #28282d with a #35353b outline.
pub(crate) const MENU_SURFACE: [f32; 4] = [2.0 / 3.0, 0.05882, 42.5 / 255.0, 1.0];
const MENU_OUTLINE: [f32; 4] = [2.0 / 3.0, 0.05357, 56.0 / 255.0, 1.0];
#[cfg(windows)]
static MENU_MODAL_CALLBACK: CallbackVtable = CallbackVtable::new(open_menu_modal as *const c_void);
static SUBMENU_HOVER: CallbackVtable = CallbackVtable::new(submenu_hover as *const c_void);

fn menu_border(style: &Style, color: [f32; 4]) {
    style.put(style.layout.border_color, 1u32);
    style.put(style.layout.border_color + 4, color);
}
#[cfg(windows)]
fn modal_action(title: &'static str, content: super::modal::Content) -> ([usize; 3], &'static CallbackVtable) {
    (
        [content as usize, title.as_ptr() as usize, title.len()],
        &MENU_MODAL_CALLBACK,
    )
}

#[cfg(windows)]
unsafe extern "C-unwind" fn open_menu_modal(
    action: *const [usize; 3],
    _event: *const c_void,
    _window: *mut c_void,
    app: *mut c_void,
) {
    // SAFETY: modal_action stores the content function and the static title in this capture.
    let (content, title) = unsafe {
        let [content, pointer, len] = *action;
        (
            transmute::<usize, super::modal::Content>(content),
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(pointer as *const u8, len)),
        )
    };
    super::modal::open_view_modal(app, title, content);
}

unsafe extern "C-unwind" fn submenu_hover(
    action: *const [usize; 3],
    event: *const [f32; 2],
    phase: u8,
    hitbox: *const u8,
    window: *mut c_void,
    app: *mut c_void,
) {
    if phase != 1 {
        return;
    }
    // SAFETY: native mouse movement provides event coordinates and the hitbox bounds and clip.
    let ([x, y], bounds) = unsafe { (*event, hitbox.add(8).cast::<[[f32; 4]; 2]>().read_unaligned()) };
    if bounds
        .into_iter()
        .all(|[left, top, width, height]| x >= left && x < left + width && y >= top && y < top + height)
    {
        menu_navigation::mouse_navigation();
        // SAFETY: both listeners use the native Captured button action ABI.
        unsafe { super::on_button_for(action, event.cast(), window, app) };
    }
}
const TEXT: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const MUTED: [f32; 4] = [0.0, 0.0, 0.86, 1.0];
const FIELD: [f32; 4] = [0.65, 0.08, 0.52, 0.08];
const BORDER: [f32; 4] = [0.65, 0.05, 0.65, 0.18];
const MENU: [f32; 4] = [0.66, 0.06, 0.17, 1.0];
const PLACEHOLDER: [f32; 4] = [0.0, 0.0, 0.6, 1.0];
const BRAND: [f32; 4] = [0.653, 0.86, 0.65, 1.0];
const HIGHLIGHT: [f32; 4] = [0.65, 0.05, 0.65, 0.1];
const THUMB: [f32; 4] = [0.0, 0.0, 1.0, 0.25];
const CHECK: &str = "icons/CheckmarkLargeBold.svg";
const OPTION: f32 = 32.0;
const LIST: f32 = 180.0;
const CENTER: u8 = 4;
const SPACE_BETWEEN: u8 = 6;
const GROW: u64 = (0x3f80_0000 << 32) | 1;

// The position, click count and modifiers of the last press captured by a click listener.
pub static LAST_PRESS: Mutex<Option<([f32; 2], u32, u8)>> = Mutex::new(None);
// Selects whose option list is open, by id.
static OPEN: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
static SELECT_CALLBACK: CallbackVtable = CallbackVtable::new(on_select as *const c_void);
static DISMISS_CALLBACK: CallbackVtable = CallbackVtable::new(on_dismiss as *const c_void);
static TOGGLE_CALLBACK: CallbackVtable = CallbackVtable::new(on_toggle as *const c_void);
static RIGHT_CLICK_CALLBACK: CallbackVtable = CallbackVtable::new(on_button_event::<3> as *const c_void);
static OWNED_RIGHT_CLICK_CALLBACK: CallbackVtable = CallbackVtable {
    drop: drop_owned_arg,
    ..RIGHT_CLICK_CALLBACK
};
static MIDDLE_CLICK_CALLBACK: CallbackVtable = CallbackVtable::new(on_button_event::<4> as *const c_void);
static RELEASE_CALLBACK: CallbackVtable = CallbackVtable::new(on_release as *const c_void);
static ANY_CLICK_CALLBACK: CallbackVtable = CallbackVtable::new(on_button_event::<ANY_BUTTON> as *const c_void);
const ANY_BUTTON: u8 = u8::MAX;
static LEFT_CLICK_CALLBACK: CallbackVtable = CallbackVtable::new(on_left_click_event as *const c_void);
static OWNED_LEFT_CLICK_CALLBACK: CallbackVtable = CallbackVtable {
    drop: drop_owned_arg,
    ..LEFT_CLICK_CALLBACK
};
static MESSAGE_CLICK_CALLBACK: CallbackVtable = CallbackVtable::new(on_id_click_event::<true> as *const c_void);
static ID_CLICK_CALLBACK: CallbackVtable = CallbackVtable::new(on_id_click_event::<false> as *const c_void);
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
static SEEK_CLICK_CALLBACK: CallbackVtable = CallbackVtable::new(on_seek_click_event as *const c_void);
static HOVER_MOVE_CALLBACK: CallbackVtable = CallbackVtable::new(on_hover_move_event as *const c_void);
static SLIDE_DOWN_CALLBACK: CallbackVtable = CallbackVtable {
    drop: drop_owned_arg,
    size: size_of::<[usize; 4]>(),
    ..CallbackVtable::new(on_slide_down as *const c_void)
};
static SLIDE_MOVE_CALLBACK: CallbackVtable = CallbackVtable {
    drop: drop_owned_arg,
    size: size_of::<[usize; 4]>(),
    ..CallbackVtable::new(on_slide_move as *const c_void)
};
static SLIDE_UP_CALLBACK: CallbackVtable = CallbackVtable::new(on_slide_up as *const c_void);
static DIALOG_CALLBACK: CallbackVtable = CallbackVtable::new(on_dialog_press as *const c_void);
static DIALOG_TOOK: AtomicBool = AtomicBool::new(false);
// The handler, argument, track `[left, width]`, next call, held back fraction and view of the slider being dragged.
type Sliding = (usize, String, [f32; 2], Instant, Option<f32>, u64);
static SLIDING: Mutex<Option<Sliding>> = Mutex::new(None);
// Windows paints only once no input is queued, so a slow handler on every move holds the frames back until release.
const SLIDE_GAP: Duration = Duration::from_millis(16);
const SLIDER_THUMB: &str = "equicord-slider-thumb";
static HOVER_ID_CALLBACK: CallbackVtable = CallbackVtable::new(on_hover_id_event as *const c_void);
static OVERLAY_DISMISS_CALLBACK: CallbackVtable = CallbackVtable::new(on_overlay_dismiss as *const c_void);
// The Rc<RefCell<Point<Pixels>>> scroll offset of open lists. It keeps one strong count of
// its own so gpui never frees it.
static SCROLL: AtomicUsize = AtomicUsize::new(0);
// Independent per-id Rc<RefCell<Point<Pixels>>> scroll handles for scrollable modal panes.
static SCROLL_BOXES: Mutex<BTreeMap<&'static str, usize>> = Mutex::new(BTreeMap::new());
// The EntityId of the view that rendered the last open select.
static VIEW: AtomicU64 = AtomicU64::new(0);
// The EntityId of the view that rendered `UserPanels` (bottom-left account bar).
static USER_PANELS_VIEW: AtomicU64 = AtomicU64::new(0);
static RAIL_VIEW: AtomicU64 = AtomicU64::new(0);
static MAIN_WINDOW: AtomicUsize = AtomicUsize::new(0);

fn redraw(app: *mut c_void) {
    let (Some(&(_, _, _, notify)), view) = (DISMISS.get(), VIEW.load(Ordering::Relaxed)) else {
        return;
    };
    if view == 0 {
        return;
    }
    // SAFETY: App::notify takes the app and the EntityId's two u32 halves.
    unsafe {
        let notify: extern "C" fn(*mut c_void, u32, u32) = transmute(notify);
        notify(app, view as u32, (view >> 32) as u32);
    }
}

unsafe extern "C-unwind" fn on_dismiss(
    _listener: *const [usize; 3],
    event: *const [f32; 2],
    _phase: u8,
    hitbox: *const u8,
    _window: *mut c_void,
    app: *mut c_void,
) {
    // SAFETY: MouseDownEvent starts with its position, and the Hitbox has its bounds after its id.
    let ([x, y], [left, top, width, height]) = unsafe { (*event, hitbox.add(8).cast::<[f32; 4]>().read_unaligned()) };
    // The list hangs 44px below the top of its field, and both count as inside.
    if (left..=left + width).contains(&x) && (top - 44.0 * zoom()..=top + height).contains(&y) {
        return;
    }
    OPEN.lock().unwrap_or_else(|err| err.into_inner()).clear();
    redraw(app);
}

#[cfg_attr(
    not(any(all(any(windows, target_os = "linux"), target_arch = "x86_64"), target_os = "macos")),
    allow(unused_variables)
)]
unsafe fn remember_press(event: *const [f32; 2], phase: u8, hitbox: *const u8) {
    #[cfg(any(all(any(windows, target_os = "linux"), target_arch = "x86_64"), target_os = "macos"))]
    if phase != 0 {
        #[cfg(all(windows, target_arch = "x86_64"))]
        let layout = super::surface_hooks::surface_input::POINTER
            .get()
            .map(|sites| &sites.event);
        #[cfg(not(windows))]
        let layout = super::surface_native_input::sites().map(|sites| &sites.event);
        // SAFETY: MouseDownEvent starts with its position `[x, y]`, and Hitbox has `[left, top, width, height]` at +8.
        let ([x, y], [left, top, width, height]) =
            unsafe { (*event, hitbox.add(8).cast::<[f32; 4]>().read_unaligned()) };
        if let Some(layout) = layout
            && (left..=left + width).contains(&x)
            && (top..=top + height).contains(&y)
        {
            // SAFETY: the up listeners get the button, modifiers and click count where the located MouseDownEvent
            // keeps them, the button checks below read the same byte.
            let press = unsafe { layout.read(event.cast(), super::mouse_layout::MouseInput::Down) };
            *LAST_PRESS.lock().unwrap_or_else(|err| err.into_inner()) =
                Some((press.position, press.detail, press.modifiers));
        }
    }
}

unsafe extern "C-unwind" fn on_release(
    listener: *const [usize; 3],
    _event: *const [f32; 2],
    _phase: u8,
    _hitbox: *const u8,
    _window: *mut c_void,
    app: *mut c_void,
) {
    let [handler, _, _] = unsafe { *listener };
    let release: fn(*mut c_void) = unsafe { transmute(handler) };
    release(app);
}

unsafe extern "C-unwind" fn on_button_event<const BUTTON: u8>(
    listener: *const [usize; 3],
    event: *const [f32; 2],
    phase: u8,
    hitbox: *const u8,
    _window: *mut c_void,
    app: *mut c_void,
) {
    // SAFETY: gpui passes the MouseDownEvent and the Hitbox of the listening element.
    unsafe { remember_press(event, phase, hitbox) };
    // Only handle bubble phase (0) so we don't fire twice.
    if under_dialog(phase) {
        return;
    }
    #[cfg(target_os = "macos")]
    if BUTTON != ANY_BUTTON
        && !(if BUTTON == 3 {
            crate::patches::macos_appkit::is_recent_right_click()
        } else {
            crate::patches::macos_appkit::is_recent_middle_click()
        })
    {
        return;
    }
    // SAFETY: MouseDownEvent keeps its MouseButton at +0x10. Right is 3 and Middle 4 after the two Navigate values.
    #[cfg(not(target_os = "macos"))]
    if BUTTON != ANY_BUTTON && unsafe { event.cast::<u8>().add(0x10).read() } != BUTTON {
        return;
    }
    // SAFETY: MouseDownEvent starts with its position `[x, y]`, and Hitbox has `[left, top, width, height]` at +8.
    let ([x, y], [left, top, width, height]) = unsafe { (*event, hitbox.add(8).cast::<[f32; 4]>().read_unaligned()) };
    if !(left..=left + width).contains(&x) || !(top..=top + height).contains(&y) {
        return;
    }
    // SAFETY: `listener` holds `[handler_fn, arg_ptr, arg_len]` and the arg lives as long as the listener. A
    // handler that takes a `&'static str` only gets one from `RIGHT_CLICK_CALLBACK` or `MIDDLE_CLICK_CALLBACK`.
    let (handler, arg) = unsafe {
        let [handler, ptr, len] = *listener;
        (
            transmute::<usize, fn(&str, *mut c_void)>(handler),
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(ptr as *const u8, len)),
        )
    };
    handler(arg, app);
}

// A dialog's listener runs after those of its children and before those of everything painted under it, and marks
// the press. Each listener underneath clears the mark while the press is captured, so none is left from an earlier one.
fn under_dialog(phase: u8) -> bool {
    if phase != 0 {
        DIALOG_TOOK.store(false, Ordering::Relaxed);
        return true;
    }
    DIALOG_TOOK.load(Ordering::Relaxed)
}

unsafe extern "C-unwind" fn on_dialog_press(
    _listener: *const [usize; 3],
    _event: *const [f32; 2],
    phase: u8,
    _hitbox: *const u8,
    _window: *mut c_void,
    _app: *mut c_void,
) {
    if phase == 0 {
        DIALOG_TOOK.store(true, Ordering::Relaxed);
    }
}

// The mouse down, up, move and exit listener Vecs. DISMISS's mouse_down is the second drain, the up Vec on Windows.
fn pointer_vectors() -> Option<[usize; 4]> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    return super::surface_hooks::surface_input::POINTER
        .get()
        .map(|sites| [sites.down, sites.up, sites.movement, sites.exit]);
    #[cfg(any(all(target_os = "linux", target_arch = "x86_64"), target_os = "macos"))]
    return super::surface_native_input::sites().map(|sites| {
        let listeners = &sites.listeners;
        [listeners.down, listeners.up, listeners.movement, listeners.exit]
    });
    #[cfg(not(any(all(any(windows, target_os = "linux"), target_arch = "x86_64"), target_os = "macos")))]
    None
}

unsafe fn is_left_press_inside(event: *const [f32; 2], phase: u8, hitbox: *const u8) -> bool {
    if under_dialog(phase) {
        return false;
    }
    #[cfg(target_os = "macos")]
    if crate::patches::macos_appkit::is_recent_right_click() || crate::patches::macos_appkit::is_recent_middle_click() {
        return false;
    }
    // SAFETY: MouseDownEvent keeps its MouseButton at +0x10, where Left is 2.
    #[cfg(not(target_os = "macos"))]
    if unsafe { event.cast::<u8>().add(0x10).read() } != 2 {
        return false;
    }
    // SAFETY: MouseDownEvent starts with `[x, y]`, and Hitbox has `[left, top, width, height]` at +8.
    let ([x, y], [left, top, width, height]) = unsafe { (*event, hitbox.add(8).cast::<[f32; 4]>().read_unaligned()) };
    (left..=left + width).contains(&x) && (top..=top + height).contains(&y)
}

unsafe extern "C-unwind" fn on_left_click_event(
    listener: *const [usize; 3],
    event: *const [f32; 2],
    phase: u8,
    hitbox: *const u8,
    _window: *mut c_void,
    app: *mut c_void,
) {
    // SAFETY: gpui passes the MouseDownEvent and the Hitbox of the listening element.
    if !unsafe { is_left_press_inside(event, phase, hitbox) } {
        return;
    }
    // SAFETY: `listener` holds `[handler_fn, arg_ptr, arg_len]` and the arg lives as long as the listener. A
    // handler that takes a `&'static str` only gets one from `LEFT_CLICK_CALLBACK`.
    let (handler, arg) = unsafe {
        let [handler, ptr, len] = *listener;
        (
            transmute::<usize, fn(&str, *mut c_void)>(handler),
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(ptr as *const u8, len)),
        )
    };
    handler(arg, app);
}

unsafe extern "C-unwind" fn on_id_click_event<const MESSAGE: bool>(
    listener: *const [usize; 3],
    event: *const [f32; 2],
    phase: u8,
    hitbox: *const u8,
    _window: *mut c_void,
    app: *mut c_void,
) {
    // SAFETY: gpui passes the MouseDownEvent and the Hitbox of the listening element.
    if !unsafe {
        remember_press(event, phase, hitbox);
        is_left_press_inside(event, phase, hitbox)
    } {
        return;
    }
    // SAFETY: `listener` holds `[handler_fn, first_id, second_id]`.
    let [handler, first, second] = unsafe { *listener };
    if MESSAGE {
        let flags = crate::plugin_api::message_decorations::on_message_click([first as u64, second as u64]);
        #[cfg(all(windows, target_arch = "x86_64"))]
        let layout = super::surface_hooks::surface_input::POINTER
            .get()
            .map(|sites| &sites.event);
        #[cfg(any(all(target_os = "linux", target_arch = "x86_64"), target_os = "macos"))]
        let layout = super::surface_native_input::sites().map(|sites| &sites.event);
        #[cfg(any(all(any(windows, target_os = "linux"), target_arch = "x86_64"), target_os = "macos"))]
        if flags != 0
            && let Some(layout) = layout
        {
            unsafe { layout.control.apply(_window as usize, app as usize, flags) };
        }
        return;
    }
    // SAFETY: `attach_left_click_ids` stores a `fn([u64; 2], *mut c_void)` in the first word.
    let handler = unsafe { transmute::<usize, fn([u64; 2], *mut c_void)>(handler) };
    handler([first as u64, second as u64], app);
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
unsafe extern "C-unwind" fn on_seek_click_event(
    listener: *const [usize; 3],
    event: *const [f32; 2],
    phase: u8,
    hitbox: *const u8,
    _window: *mut c_void,
    app: *mut c_void,
) {
    // SAFETY: gpui passes the MouseDownEvent and the Hitbox of the listening element.
    if !unsafe { is_left_press_inside(event, phase, hitbox) } {
        return;
    }
    // SAFETY: MouseDownEvent starts with `[x, y]`, and Hitbox has `[left, top, width, height]` at +8.
    let ([x, _], [left, _, width, _]) = unsafe { (*event, hitbox.add(8).cast::<[f32; 4]>().read_unaligned()) };
    if width <= 0.0 {
        return;
    }
    let pct = ((x - left) / width).clamp(0.0, 1.0);
    // SAFETY: `listener[0]` holds `fn(f32, *mut c_void)`.
    let handler: fn(f32, *mut c_void) = unsafe { transmute((*listener)[0]) };
    handler(pct, app);
}

unsafe extern "C-unwind" fn on_slide_down(
    listener: *const [usize; 4],
    event: *const [f32; 2],
    phase: u8,
    hitbox: *const u8,
    _window: *mut c_void,
    app: *mut c_void,
) {
    // SAFETY: gpui passes the MouseDownEvent and the Hitbox of the listening element.
    if !unsafe { is_left_press_inside(event, phase, hitbox) } {
        return;
    }
    // SAFETY: `attach_slider` fills the listener with the handler, a text it owns and the view that drew it.
    let (handler, arg, view) = unsafe {
        let [handler, ptr, len, view] = *listener;
        (
            handler,
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(ptr as *const u8, len)),
            view as u64,
        )
    };
    // SAFETY: MouseDownEvent starts with `[x, y]`, and Hitbox has `[left, top, width, height]` at +8.
    let ([x, _], [left, _, width, _]) = unsafe { (*event, hitbox.add(8).cast::<[f32; 4]>().read_unaligned()) };
    if width > 0.0 {
        // SAFETY: `attach_slider` stores a `fn(&str, f32, *mut c_void)` in the first word.
        let handler: fn(&str, f32, *mut c_void) = unsafe { transmute(handler) };
        handler(arg, ((x - left) / width).clamp(0.0, 1.0), app);
        Gpui::notify_view(app, view);
    }
    *SLIDING.lock().unwrap_or_else(|err| err.into_inner()) = Some((
        handler,
        arg.to_owned(),
        [left, width],
        Instant::now() + SLIDE_GAP,
        None,
        view,
    ));
}

unsafe extern "C-unwind" fn on_slide_move(
    listener: *const [usize; 4],
    event: *const [f32; 2],
    phase: u8,
    hitbox: *const u8,
    window: *mut c_void,
    app: *mut c_void,
) {
    if phase != 0 {
        return;
    }
    // SAFETY: `attach_slider` fills the listener with the handler, a text it owns and the view that drew it.
    let (handler, arg, view) = unsafe {
        let [handler, ptr, len, view] = *listener;
        (
            handler,
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(ptr as *const u8, len)),
            view as u64,
        )
    };
    // SAFETY: MouseMoveEvent starts with `[x, y]`, and Hitbox has `[left, top, width, height]` at +8.
    let ([x, _], [left, _, width, _]) = unsafe { (*event, hitbox.add(8).cast::<[f32; 4]>().read_unaligned()) };
    let mut sliding = SLIDING.lock().unwrap_or_else(|err| err.into_inner());
    let Some((.., next, held, _)) = sliding
        .as_mut()
        .filter(|(sliding, text, track, ..)| *sliding == handler && text == arg && *track == [left, width])
    else {
        return;
    };
    // SAFETY: MouseMoveEvent keeps its pressed button at +8, where Left is 2.
    if unsafe { event.cast::<u8>().add(8).read() } != 2 {
        drop(sliding);
        // SAFETY: the release callback reads only `app`.
        unsafe { on_slide_up(listener.cast(), event, phase, hitbox, window, app) };
        return;
    }
    if width <= 0.0 {
        return;
    }
    let fraction = ((x - left) / width).clamp(0.0, 1.0);
    if Instant::now() < *next {
        *held = Some(fraction);
        return;
    }
    drop(sliding);
    // SAFETY: `attach_slider` stores a `fn(&str, f32, *mut c_void)` in the first word.
    let handler: fn(&str, f32, *mut c_void) = unsafe { transmute(handler) };
    handler(arg, fraction, app);
    Gpui::notify_view(app, view);
    if let Some((.., next, held, _)) = SLIDING.lock().unwrap_or_else(|err| err.into_inner()).as_mut() {
        (*next, *held) = (Instant::now() + SLIDE_GAP, None);
    }
}

unsafe extern "C-unwind" fn on_slide_up(
    _listener: *const [usize; 3],
    _event: *const [f32; 2],
    _phase: u8,
    _hitbox: *const u8,
    _window: *mut c_void,
    app: *mut c_void,
) {
    let Some((handler, arg, .., held, view)) = SLIDING.lock().unwrap_or_else(|err| err.into_inner()).take() else {
        return;
    };
    if let Some(fraction) = held {
        // SAFETY: `attach_slider` stores a `fn(&str, f32, *mut c_void)` in the first word.
        let handler: fn(&str, f32, *mut c_void) = unsafe { transmute(handler) };
        handler(&arg, fraction, app);
    }
    Gpui::notify_view(app, view);
}

pub fn slider_value(markers: &[f64], stick: bool, fraction: f32) -> Option<f64> {
    let (&min, &max) = (markers.first()?, markers.last()?);
    let value = min + f64::from(fraction) * (max - min);
    if stick {
        return markers
            .iter()
            .copied()
            .min_by(|a, b| (a - value).abs().total_cmp(&(b - value).abs()));
    }
    let digits = ((max - min).abs() / 100.0).log10().floor();
    if !digits.is_finite() {
        return Some(min);
    }
    let scale = 10f64.powi(digits.abs() as i32);
    Some(if digits < 0.0 {
        (value * scale).round() / scale
    } else {
        (value / scale).round() * scale
    })
}

unsafe extern "C-unwind" fn on_hover_move_event(
    listener: *const [usize; 3],
    event: *const [f32; 2],
    phase: u8,
    hitbox: *const u8,
    _window: *mut c_void,
    app: *mut c_void,
) {
    if phase != 0 {
        return;
    }
    // SAFETY: MouseMoveEvent starts with `[x, y]`, and Hitbox has `[left, top, width, height]` at +8.
    let ([x, y], [left, top, width, height]) = unsafe { (*event, hitbox.add(8).cast::<[f32; 4]>().read_unaligned()) };
    let inside = width > 0.0 && height > 0.0 && (left..=left + width).contains(&x) && (top..=top + height).contains(&y);
    // SAFETY: `listener` holds `[flag_ptr, on_change_fn, 0]`.
    let (flag, on_change) = unsafe {
        let [flag_ptr, handler, _] = *listener;
        (
            &*(flag_ptr as *const AtomicBool),
            transmute::<usize, fn(bool, *mut c_void)>(handler),
        )
    };
    if flag.swap(inside, Ordering::AcqRel) != inside {
        on_change(inside, app);
    }
}

unsafe extern "C-unwind" fn on_hover_id_event(
    listener: *const [usize; 3],
    event: *const [f32; 2],
    phase: u8,
    hitbox: *const u8,
    _window: *mut c_void,
    app: *mut c_void,
) {
    if phase != 0 {
        return;
    }
    // SAFETY: MouseMoveEvent starts with `[x, y]`, and Hitbox has `[left, top, width, height]` at +8.
    let ([x, y], [left, top, width, height]) = unsafe { (*event, hitbox.add(8).cast::<[f32; 4]>().read_unaligned()) };
    let inside = width > 0.0 && height > 0.0 && (left..=left + width).contains(&x) && (top..=top + height).contains(&y);
    // SAFETY: `listener` holds `[target_id, current_ptr, on_change_fn]`.
    let (target_id, current, on_change) = unsafe {
        let [id, cur_ptr, handler] = *listener;
        (
            id as u64,
            &*(cur_ptr as *const AtomicU64),
            transmute::<usize, fn(u64, bool, *mut c_void)>(handler),
        )
    };
    if inside {
        if current.swap(target_id, Ordering::AcqRel) != target_id {
            on_change(target_id, true, app);
        }
    } else if current
        .compare_exchange(target_id, 0, Ordering::AcqRel, Ordering::Relaxed)
        .is_ok()
    {
        on_change(target_id, false, app);
    }
}

unsafe extern "C-unwind" fn on_overlay_dismiss(
    listener: *const [usize; 3],
    event: *const [f32; 2],
    phase: u8,
    hitbox: *const u8,
    _window: *mut c_void,
    app: *mut c_void,
) {
    // SAFETY: the listener captures the handler and optional trigger dimensions.
    let [dismiss, trigger_size, trigger_top] = unsafe { *listener };
    let trigger_size = f32::from_bits(trigger_size as u32);
    // Anchored pickers see outside presses before the underlying controls consume them.
    let capture = trigger_size > 0.0;
    if phase != u8::from(capture) {
        return;
    }
    // SAFETY: MouseDownEvent starts with its position, and the Hitbox has its bounds at +8.
    let ([x, y], [left, top, width, height]) = unsafe { (*event, hitbox.add(8).cast::<[f32; 4]>().read_unaligned()) };
    if (left..=left + width).contains(&x) && (top..=top + height).contains(&y) {
        return;
    }
    // The menu can reserve its right-aligned trigger for the trigger's own click handler.
    let trigger_top = f32::from_bits(trigger_top as u32);
    let right = left + width;
    let top = if trigger_top < 0.0 {
        top + trigger_top
    } else {
        top + height + trigger_top
    };
    if trigger_size > 0.0 && (right - trigger_size..right).contains(&x) && (top..top + trigger_size).contains(&y) {
        return;
    }
    // SAFETY: `listener[0]` holds `fn(*mut c_void)`.
    let dismiss: fn(*mut c_void) = unsafe { transmute(dismiss) };
    dismiss(app);
}

unsafe extern "C-unwind" fn on_select(
    action: *const [usize; 3],
    _event: *const c_void,
    _window: *mut c_void,
    app: *mut c_void,
) {
    // SAFETY: our GPUI closure captures a choose handler (0 for the select itself) and its &'static str.
    let (choose, arg) = unsafe {
        let [choose, arg, len] = *action;
        (
            choose,
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(arg as *const u8, len)),
        )
    };
    let mut open = OPEN.lock().unwrap_or_else(|err| err.into_inner());
    if choose == 0 {
        if !open.remove(arg) {
            open.insert(arg);
            let scroll = SCROLL.load(Ordering::Relaxed) as *mut u8;
            if !scroll.is_null() {
                // SAFETY: SCROLL holds a strong count on the box, and only the main thread touches it.
                unsafe { ScrollOffset::new(scroll).reset() };
            }
        }
        drop(open);
        redraw(app);
        return;
    }
    open.clear();
    drop(open);
    // SAFETY: option buttons capture a fn(&'static str).
    let choose: fn(&'static str) = unsafe { transmute(choose) };
    choose(arg);
    redraw(app);
}

unsafe extern "C-unwind" fn on_toggle(
    action: *const [usize; 3],
    _event: *const c_void,
    _window: *mut c_void,
    app: *mut c_void,
) {
    // SAFETY: option buttons capture a fn(&'static str) and its &'static str.
    let (toggle, arg): (fn(&'static str), &'static str) = unsafe {
        let [toggle, arg, len] = *action;
        (
            transmute::<usize, fn(&'static str)>(toggle),
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(arg as *const u8, len)),
        )
    };
    toggle(arg);
    redraw(app);
}

pub struct Choice<'a> {
    pub label: &'a str,
    pub value: &'static str,
    pub icon: Option<&'static str>,
}

use super::MENU_MOVEMENT;

impl Gpui {
    pub(crate) fn menu_row(
        &self,
        id: &'static str,
        label: &str,
        mark: MenuMark,
        selected: bool,
        click: MenuAction,
    ) -> Div {
        let action = [click as usize, id.as_ptr() as usize, id.len()];
        let has_submenu = matches!(mark, MenuMark::Submenu);
        let focused = menu_navigation::record(Item {
            id,
            click: Some((action, &BUTTON_FOR_CALLBACK)),
            enter: has_submenu.then_some((click, id)),
        });
        let mut row = self.menu_surface(label, &mark, selected || focused);
        if has_submenu && !selected {
            self.menu_hover(&mut row, action);
        }
        self.pressable(row, id, action, &BUTTON_FOR_CALLBACK)
    }

    #[cfg(windows)]
    pub(crate) fn menu_modal_row(
        &self,
        id: &'static str,
        label: &'static str,
        title: &'static str,
        content: super::modal::Content,
        submenu: Option<(bool, MenuAction)>,
    ) -> Div {
        let mark = if submenu.is_some() {
            MenuMark::Submenu
        } else {
            MenuMark::None
        };
        let click = Some(modal_action(title, content));
        let focused = menu_navigation::record(Item {
            id,
            click,
            enter: submenu.map(|(_, enter)| (enter, label)),
        });
        let selected = submenu.is_some_and(|(selected, _)| selected);
        let mut row = self.menu_surface(label, &mark, selected || focused);
        if let Some((false, enter)) = submenu {
            self.menu_hover(&mut row, [enter as usize, label.as_ptr() as usize, label.len()]);
        }
        match click {
            Some((action, callback)) => self.pressable(row, id, action, callback),
            None => row,
        }
    }

    pub(crate) fn disabled_menu_row(&self, label: &str, mark: MenuMark) -> Div {
        self.style(self.menu_surface(label, &mark, false), |style| {
            style.put(style.layout.opacity, 1u32);
            style.put(style.layout.opacity + 4, 0.5f32);
        })
    }

    pub(crate) fn menu_panel(&self, width: f32) -> Div {
        self.style(self.card(0.0, 6.0, MENU_SURFACE, true), |style| {
            style.px::<1>(style.layout.size, width);
            menu_border(&style, MENU_OUTLINE);
        })
    }

    fn menu_hover(&self, row: &mut Div, action: [usize; 3]) {
        if let Some(&movement) = MENU_MOVEMENT.get() {
            // SAFETY: menu rows are fresh Divs with an empty native movement listener list.
            unsafe { row.add_mouse_listener(movement, action, &SUBMENU_HOVER) };
        }
    }

    fn menu_surface(&self, label: &str, mark: &MenuMark, selected: bool) -> Div {
        // The original menu's selected fill is #35353b at full opacity.
        const SELECTED: [f32; 4] = [2.0 / 3.0, 0.05357, 56.0 / 255.0, 1.0];
        const MARK_BORDER: [f32; 4] = [2.0 / 3.0, 0.02, 113.0 / 255.0, 1.0];
        let row = self.style(self.flex(self.div()), |style| {
            style.put(style.layout.align_items, CENTER);
            style.put(style.layout.justify_content, SPACE_BETWEEN);
            style.px::<1>(style.layout.size + 8, 32.0);
            style.put(style.layout.flex_shrink, 1u64);
            style.px::<1>(style.layout.padding + 8, 8.0);
            style.px::<1>(style.layout.padding + 24, 8.0);
            style.px::<4>(style.layout.corner_radii, 4.0);
            if selected {
                style.background(SELECTED);
            }
        });
        let text = self.style(self.text(label, 12.5, 500.0, TEXT), |style| {
            style.flex_shrink(1.0);
            style.px::<1>(style.layout.min_size, 0.0);
            style.put(style.layout.overflow, [2u8; 2]);
            style.put(style.layout.white_space, 1u8);
            style.put(style.layout.text_overflow, 0u64);
            style.put(style.layout.text_overflow + 8, SharedString::new("\u{2026}"));
        });
        let mut row = self.child(row, text);
        let mark = match *mark {
            MenuMark::None => None,
            MenuMark::Submenu => Some(self.hover_icon("icons/ChevronSmallRight.svg", 14.0, MUTED, TEXT)),
            MenuMark::Radio(checked) => {
                let circle = self.style(self.div(), |style| {
                    style.px::<2>(style.layout.size, 16.0);
                    style.px::<4>(style.layout.corner_radii, 8.0);
                    style.px::<4>(style.layout.border_widths, if checked { 4.0 } else { 1.0 });
                    menu_border(&style, if checked { BRAND } else { MARK_BORDER });
                });
                Some(circle)
            }
            MenuMark::Checkbox(checked) => {
                let square = self.style(self.div(), |style| {
                    style.px::<2>(style.layout.size, 16.0);
                    style.px::<4>(style.layout.corner_radii, 4.0);
                    style.px::<4>(style.layout.border_widths, 1.0);
                    menu_border(&style, if checked { BRAND } else { MARK_BORDER });
                    if checked {
                        style.background(BRAND);
                    }
                });
                Some(if checked {
                    self.svg_layer(square, CHECK, |style| {
                        style.px::<4>(style.layout.inset, 2.0);
                        style.px::<2>(style.layout.size, 9.0);
                    })
                } else {
                    square
                })
            }
        };
        if let Some(mark) = mark {
            row = self.child(row, self.style(mark, |style| style.flex_shrink(0.0)));
        }
        self.hover_background(row, SELECTED)
    }

    #[cfg(windows)]
    pub(crate) fn on_menu_hover(&self, mut row: Div, id: &'static str, hover: MenuAction) -> Div {
        self.menu_hover(&mut row, [hover as usize, id.as_ptr() as usize, id.len()]);
        row
    }

    // Makes content clickable with a transparent Mana button over it. A run of em spaces
    // makes the button wider than any row, and content clips it.
    fn pressable(&self, content: Div, id: &'static str, action: [usize; 3], vtable: &'static CallbackVtable) -> Div {
        static WIDE: OnceLock<&'static str> = OnceLock::new();
        let wide = WIDE.get_or_init(|| String::leak("\u{2003}".repeat(64)));
        let button = self.any_button(self.flex(self.div()), id, wide, 1, action, vtable);
        let layer = self.style(button, |style| {
            style.put(style.layout.align_items, CENTER);
            style.put(style.layout.position, 1u8);
            style.px::<4>(style.layout.inset, 0.0);
            style.put(style.layout.overflow, [2u8; 2]);
            style.put(style.layout.opacity, 1u32);
            style.put(style.layout.opacity + 4, 0.0f32);
        });
        let content = self.style(content, |style| style.put(style.layout.overflow, [2u8; 2]));
        self.child(content, layer)
    }

    // Text that wraps between words. Each link is a (text, arg) part whose arg goes to click,
    // and it doubles as the element ID.
    pub fn rich_text(
        &self,
        parts: &[(&str, Option<&'static str>)],
        size: f32,
        link: [f32; 4],
        click: fn(&'static str),
    ) -> Div {
        let mut flow = self.style(self.flex(self.div()), |style| {
            style.put(style.layout.flex_wrap, 1u8);
            style.px::<1>(style.layout.gap, 4.0);
            style.px::<1>(style.layout.gap + 8, 2.0);
            style.px::<1>(style.layout.flex_basis, 0.0);
            style.put(style.layout.flex_grow, GROW);
        });
        for &(text, arg) in parts {
            let Some(arg) = arg else {
                for word in text.split_whitespace() {
                    flow = self.child(flow, self.text(word, size, 0.0, TEXT));
                }
                continue;
            };
            let word = self.text(text, size, 0.0, link);
            let action = [click as usize, arg.as_ptr() as usize, arg.len()];
            flow = self.child(flow, self.pressable(word, arg, action, &BUTTON_FOR_CALLBACK));
        }
        flow
    }

    // A rounded box tinted and outlined in color, with an svg icon such as
    // "icons/CircleInformation.svg" before the content.
    pub fn notice(&self, icon: &'static str, color: [f32; 4], content: Div) -> Div {
        let [h, s, l, _] = color;
        let notice = self.style(self.flex(self.div()), |style| {
            style.px::<2>(style.layout.gap, 8.0);
            style.px::<4>(style.layout.padding, 12.0);
            style.px::<4>(style.layout.corner_radii, 8.0);
            style.px::<4>(style.layout.border_widths, 1.0);
            style.put(style.layout.border_color, 1u32);
            style.put(style.layout.border_color + 4, [h, s, l, 0.6]);
            style.background([h, s, l, 0.1]);
        });
        let icon = self.style(self.hover_icon(icon, 20.0, color, color), |style| {
            style.put(style.layout.flex_shrink, 1u64);
        });
        self.child(self.child(notice, icon), content)
    }

    pub fn heading(&self, title: super::SharedString, text: super::SharedString) -> Div {
        let block = self.child(self.stack(4.0), self.text_shared(title, 16.0, 500.0, TEXT));
        self.child(block, self.text_shared(text, 14.0, 0.0, MUTED))
    }

    // A dropdown: the chosen option in a field, and the options below it while open.
    // choose gets the picked option's value. Values double as element IDs.
    pub fn select(
        &self,
        id: &'static str,
        choices: &[Choice],
        value: &str,
        disabled: bool,
        choose: fn(&'static str),
    ) -> Div {
        self.dropdown(id, choices, &[value], None, disabled, choose)
    }

    // A dropdown with a checkbox per option. toggle flips one value and the list stays open.
    pub fn select_many(
        &self,
        id: &'static str,
        choices: &[Choice],
        values: &[&str],
        placeholder: &'static str,
        toggle: fn(&'static str),
    ) -> Div {
        self.dropdown(id, choices, values, Some(placeholder), false, toggle)
    }

    fn dropdown(
        &self,
        id: &'static str,
        choices: &[Choice],
        values: &[&str],
        placeholder: Option<&'static str>,
        disabled: bool,
        choose: fn(&'static str),
    ) -> Div {
        let open = !disabled && OPEN.lock().unwrap_or_else(|err| err.into_inner()).contains(id);
        let row = |choice: Option<&Choice>, text: Div, height: f32| {
            let row = self.style(self.flex(self.div()), |style| {
                style.put(style.layout.align_items, CENTER);
                style.put(style.layout.justify_content, SPACE_BETWEEN);
                style.px::<1>(style.layout.size + 8, height);
                style.px::<1>(style.layout.padding + 8, 12.0);
                style.px::<1>(style.layout.padding + 24, 12.0);
                style.px::<4>(style.layout.corner_radii, 4.0);
            });
            let mut label = self.style(self.flex(self.div()), |style| {
                style.put(style.layout.align_items, CENTER);
                style.px::<2>(style.layout.gap, 8.0);
            });
            if let Some(icon) = choice.and_then(|choice| choice.icon) {
                let icon = match icon.starts_with("icons/") {
                    true => {
                        let box_div = self.style(self.flex(self.div()), |style| {
                            style.px::<2>(style.layout.size, 20.0);
                            style.put(style.layout.align_items, CENTER);
                            style.put(style.layout.justify_content, CENTER);
                            style.put(style.layout.flex_shrink, 1u64);
                        });
                        self.child(box_div, self.hover_icon(icon, 16.0, MUTED, MUTED))
                    }
                    false => self.rounded_image(icon, 20.0),
                };
                label = self.child(label, icon);
            }
            self.child(row, self.child(label, text))
        };
        let current: Vec<&Choice> = choices.iter().filter(|choice| values.contains(&choice.value)).collect();
        let text = match (placeholder, &current[..]) {
            (Some(placeholder), []) => self.text(placeholder, 14.0, 0.0, PLACEHOLDER),
            (Some(_), picked) => {
                let joined = picked.iter().map(|choice| choice.label).collect::<Vec<_>>().join(", ");
                self.text(&joined, 14.0, 0.0, TEXT)
            }
            (None, picked) => self.text(picked.first().map_or("None", |choice| choice.label), 14.0, 0.0, TEXT),
        };
        let chevron = if open {
            "icons/ChevronSmallUp.svg"
        } else {
            "icons/ChevronSmallDown.svg"
        };
        let shown = current.first().copied().filter(|_| placeholder.is_none());
        let field = self.child(row(shown, text, 40.0), self.hover_icon(chevron, 18.0, MUTED, MUTED));
        let field = self.style(field, |style| {
            style.px::<4>(style.layout.corner_radii, 8.0);
            style.px::<4>(style.layout.border_widths, 1.0);
            style.put(style.layout.border_color, 1u32);
            style.put(style.layout.border_color + 4, if open { BRAND } else { BORDER });
            style.background(FIELD);
            if disabled {
                style.put(style.layout.opacity, 1u32);
                style.put(style.layout.opacity + 4, 0.5f32);
            }
        });
        let field = match disabled {
            true => field,
            false => self.pressable(field, id, [0, id.as_ptr() as usize, id.len()], &SELECT_CALLBACK),
        };
        let mut select = self.child(self.stack(4.0), field);
        if !open {
            return select;
        }
        let mut list = self.style(self.stack(0.0), |style| {
            style.px::<4>(style.layout.padding, 4.0);
            style.px::<4>(style.layout.corner_radii, 8.0);
            style.border();
            style.background(MENU);
        });
        for choice in choices {
            let picked = values.contains(&choice.value);
            let text = self.text(choice.label, 14.0, 0.0, TEXT);
            let mut option = self.style(row(Some(choice), text, OPTION), |style| {
                style.put(style.layout.flex_shrink, 1u64);
            });
            if placeholder.is_some() {
                let mut checkbox = self.style(self.flex(self.div()), |style| {
                    style.put(style.layout.align_items, CENTER);
                    style.put(style.layout.justify_content, CENTER);
                    style.put(style.layout.flex_shrink, 1u64);
                    style.px::<2>(style.layout.size, 18.0);
                    style.px::<4>(style.layout.corner_radii, 4.0);
                    style.px::<4>(style.layout.border_widths, 1.0);
                    style.put(style.layout.border_color, 1u32);
                    style.put(style.layout.border_color + 4, if picked { BRAND } else { PLACEHOLDER });
                    if picked {
                        style.background(BRAND);
                    }
                });
                if picked {
                    checkbox = self.child(checkbox, self.hover_icon(CHECK, 14.0, TEXT, TEXT));
                }
                option = self.child(option, checkbox);
            } else if picked {
                option = self.child(option, self.hover_icon(CHECK, 16.0, TEXT, TEXT));
            }
            if let (Some(&(default, offset, _, _, size)), Some(&(_, interactivity))) = (HOVER.get(), OVERLAY.get()) {
                // SAFETY: the Div boxes its Interactivity, and gpui owns the Box<StyleRefinement> and
                // frees it with the element.
                unsafe {
                    let controls = &CONTROLS.get().unwrap().builders;
                    let allocate: extern "C" fn(usize, usize) -> *mut u8 = transmute(controls.allocate);
                    let refinement = allocate(size, 8);
                    #[cfg(not(target_arch = "aarch64"))]
                    {
                        let default: extern "C" fn(*mut u8) = transmute(default);
                        default(refinement);
                    }
                    #[cfg(target_arch = "aarch64")]
                    crate::utils::arm64::call_sret(default, refinement, [0; 8]);
                    Style {
                        ptr: refinement,
                        layout: &controls.layout,
                    }
                    .background(HIGHLIGHT);
                    let boxed = option
                        .0
                        .as_mut_ptr()
                        .add(interactivity)
                        .cast::<*mut u8>()
                        .read_unaligned();
                    boxed.add(offset).cast::<*mut u8>().write_unaligned(refinement);
                }
            }
            let vtable = match placeholder {
                Some(_) => &TOGGLE_CALLBACK,
                None => &SELECT_CALLBACK,
            };
            let action = [choose as usize, choice.value.as_ptr() as usize, choice.value.len()];
            list = self.child(list, self.pressable(option, choice.value, action, vtable));
        }
        let (Some(&(_, _, behaviour, scroll, _)), Some(&(deferred, interactivity))) = (HOVER.get(), OVERLAY.get())
        else {
            return self.child(select, list);
        };
        let occlude = |mut div: Div| {
            // SAFETY: the Div boxes its Interactivity at this offset, and 1 is HitboxBehavior::BlockMouse.
            unsafe {
                let interactivity = div.0.as_mut_ptr().add(interactivity).cast::<*mut u8>().read_unaligned();
                interactivity.add(behaviour).write(1);
            }
            div
        };
        let layer = self.style(self.stack(0.0), |style| {
            style.put(style.layout.position, 1u8);
            style.px::<1>(style.layout.inset, 44.0);
            style.px::<1>(style.layout.inset + 8, 0.0);
            style.px::<1>(style.layout.inset + 24, 0.0);
        });
        let mut list = occlude(list);
        if let Some(&(mouse_down, _, [views, depth], _)) = DISMISS.get() {
            // SAFETY: the render window's view stack is a Vec of u64 EntityIds. A fresh Div has an
            // empty listener Vec (cap, ptr, len), and gpui frees the boxed listener and its buffer
            // with the allocator they came from.
            unsafe {
                let window = RENDER_WINDOW.load(Ordering::Relaxed) as *const u8;
                if !window.is_null() {
                    let depth = window.add(depth).cast::<usize>().read_unaligned();
                    if depth > 0 {
                        let views = window.add(views).cast::<*const u64>().read_unaligned();
                        VIEW.store(views.add(depth - 1).read_unaligned(), Ordering::Relaxed);
                    }
                }
                let allocate: extern "C" fn(usize, usize) -> *mut [usize; 3] =
                    transmute(CONTROLS.get().unwrap().builders.allocate);
                let listener = allocate(size_of::<[usize; 3]>(), align_of::<usize>());
                listener.write([0; 3]);
                let boxed = allocate(size_of::<[usize; 2]>(), align_of::<usize>()).cast::<[usize; 2]>();
                boxed.write([listener as usize, &DISMISS_CALLBACK as *const CallbackVtable as usize]);
                let interactivity = list
                    .0
                    .as_mut_ptr()
                    .add(interactivity)
                    .cast::<*mut u8>()
                    .read_unaligned();
                interactivity
                    .add(mouse_down)
                    .cast::<[usize; 3]>()
                    .write_unaligned([1, boxed as usize, 1]);
            }
        }
        let mut thumb = None;
        if let Some(field) = scroll {
            list = self.style(list, |style| {
                style.px::<1>(style.layout.max_size + 8, LIST);
                style.put(style.layout.overflow, [2u8, 3u8]);
            });
            // SAFETY: SCROLL keeps a strong count on the box, so it stays live. A Div without an
            // element_id keeps the scroll_offset we give it, and drops the strong count we add for it.
            let offset = unsafe {
                let mut rc = SCROLL.load(Ordering::Relaxed) as *mut usize;
                if rc.is_null() {
                    let allocate: extern "C" fn(usize, usize) -> *mut usize =
                        transmute(CONTROLS.get().unwrap().builders.allocate);
                    rc = allocate(size_of::<[usize; 4]>(), align_of::<usize>());
                    ScrollOffset::new(rc.cast()).init();
                    SCROLL.store(rc as usize, Ordering::Relaxed);
                }
                ScrollOffset::new(rc.cast()).retain();
                let interactivity = list
                    .0
                    .as_mut_ptr()
                    .add(interactivity)
                    .cast::<*mut u8>()
                    .read_unaligned();
                interactivity.add(field).cast::<*mut usize>().write_unaligned(rc);
                ScrollOffset::new(rc.cast()).y() / zoom()
            };
            let content = 8.0 + OPTION * choices.len() as f32;
            if content > LIST {
                let track = LIST - 8.0;
                let height = (track * LIST / content).max(20.0);
                let top = 4.0 + (-offset).clamp(0.0, content - LIST) / (content - LIST) * (track - height);
                thumb = Some(self.style(self.div(), |style| {
                    style.put(style.layout.position, 1u8);
                    style.px::<1>(style.layout.inset, top);
                    style.px::<1>(style.layout.inset + 8, 3.0);
                    style.px::<1>(style.layout.size, 4.0);
                    style.px::<1>(style.layout.size + 8, height);
                    style.px::<4>(style.layout.corner_radii, 2.0);
                    style.background(THUMB);
                }));
            }
        }
        let mut layer = self.child(layer, list);
        if let Some(thumb) = thumb {
            layer = self.child(layer, thumb);
        }
        let mut child = [0u64; 5];
        let mut element = [0u64; 4];
        self.into_any(layer, child.as_mut_ptr().cast());
        // Deferred draws paint sorted by priority, and Mana layers defer with usize::MAX.
        child[4] = usize::MAX as u64;
        // SAFETY: Deferred is the child AnyElement and a priority, and its into_any moves it into
        // an AnyElement that the Div's children own.
        unsafe {
            #[cfg(not(target_arch = "aarch64"))]
            {
                let into_any: extern "C" fn(*mut u64, *mut u64) = transmute(deferred);
                into_any(element.as_mut_ptr(), child.as_mut_ptr());
            }
            #[cfg(target_arch = "aarch64")]
            crate::utils::arm64::call_sret(
                deferred,
                element.as_mut_ptr().cast(),
                [child.as_mut_ptr() as usize, 0, 0, 0, 0, 0, 0, 0],
            );
            let push: extern "C" fn(*mut u8, *mut u64) = transmute(BASICS.get().unwrap().push);
            push(
                select.0.as_mut_ptr().add(BASICS.get().unwrap().children),
                element.as_mut_ptr(),
            );
        }
        select
    }

    /// Attach a native GPUI vertical scroll container with an independent per-`id` scroll offset
    /// (powered by GPUI's `Interactivity::scroll_offset` + `overflow: [Hidden, Scroll]`).
    #[cfg(all(windows, target_arch = "x86_64"))]
    pub(crate) fn tracks_scroll_offsets(&self) -> bool {
        matches!(HOVER.get(), Some((_, _, _, Some(_), _))) && OVERLAY.get().is_some()
    }

    #[cfg(windows)]
    pub(crate) fn menu_scroll(&self, content: Div, key: &'static str, height: f32) -> Div {
        self.scroll_box(key, Some(height), None, None, false, content)
    }

    #[cfg(windows)]
    pub(crate) fn reset_menu_scroll(&self, key: &'static str) {
        self.menu_offset(key, |offset| *offset = 0.0);
    }

    #[cfg(windows)]
    fn menu_offset<R>(&self, key: &'static str, update: impl FnOnce(&mut f32) -> R) -> Option<R> {
        let handles = SCROLL_BOXES.lock().unwrap_or_else(|error| error.into_inner());
        let &address = handles.get(key)?;
        // SAFETY: the map owns the scroll ref, and the menu callback runs on the GPUI thread.
        unsafe {
            let mut offset = ScrollOffset::new(address as *mut u8);
            if offset.borrow() != 0 {
                return None;
            }
            Some(update(offset.y_mut()))
        }
    }

    pub(crate) fn scroll_x<R>(&self, key: &'static str, update: impl FnOnce(&mut f32) -> R) -> Option<R> {
        let handles = SCROLL_BOXES.lock().unwrap_or_else(|error| error.into_inner());
        let &address = handles.get(key)?;
        // SAFETY: the map owns the scroll ref, and renders and clicks run on the GPUI thread.
        unsafe {
            let mut offset = ScrollOffset::new(address as *mut u8);
            if offset.borrow() != 0 {
                return None;
            }
            Some(update(offset.x_mut()))
        }
    }

    #[cfg(windows)]
    pub(crate) fn menu_scroll_offset(&self, key: &'static str) -> f32 {
        self.menu_offset(key, |offset| *offset / zoom()).unwrap_or(0.0)
    }

    #[cfg(windows)]
    pub(crate) fn reveal_menu_row(&self, key: &'static str, height: f32, row: f32, index: usize) {
        let (height, row) = (height * zoom(), row * zoom());
        self.menu_offset(key, |offset| {
            let top = row * index as f32;
            if top < -*offset {
                *offset = -top;
            } else if top + row > height - *offset {
                *offset = height - top - row;
            }
        });
    }

    pub fn scroll_box(
        &self,
        id: &'static str,
        height: Option<f32>,
        max_height: Option<f32>,
        width: Option<f32>,
        grow: bool,
        mut content: Div,
    ) -> Div {
        content = self.style(content, |style| {
            if let Some(h) = height {
                style.px::<1>(style.layout.size + 8, h);
            }
            if let Some(mh) = max_height {
                style.px::<1>(style.layout.max_size + 8, mh);
            }
            if let Some(w) = width {
                style.px::<1>(style.layout.size, w);
                style.flex_shrink(0.0);
            }
            if grow {
                style.flex_grow(1.0);
                style.px::<1>(style.layout.min_size, 0.0);
            }
            style.put(style.layout.overflow, [2u8, 3u8]);
        });
        let (Some(&(_, _, _, Some(field), _)), Some(&(_, interactivity_off))) = (HOVER.get(), OVERLAY.get()) else {
            return content;
        };
        let Some(controls) = CONTROLS.get() else {
            return content;
        };
        // SAFETY: we retain +1 strong ref in `SCROLL_BOXES` and add +1 for each rendered Div (which GPUI
        // decrements on drop).
        unsafe {
            let mut map = SCROLL_BOXES.lock().unwrap_or_else(|e| e.into_inner());
            let rc = *map.entry(id).or_insert_with(|| {
                let allocate: extern "C" fn(usize, usize) -> *mut usize = transmute(controls.builders.allocate);
                let ptr = allocate(size_of::<[usize; 4]>(), align_of::<usize>());
                ScrollOffset::new(ptr.cast()).init();
                ptr as usize
            }) as *mut usize;
            if !rc.is_null() {
                ScrollOffset::new(rc.cast()).retain();
                let interactivity = content
                    .0
                    .as_mut_ptr()
                    .add(interactivity_off)
                    .cast::<*mut u8>()
                    .read_unaligned();
                interactivity.add(field).cast::<*mut usize>().write_unaligned(rc);
            }
        }
        content
    }

    /// Reset all modal `scroll_box` vertical offsets back to the top (called when opening a new modal).
    pub fn reset_scroll_boxes() {
        let map = SCROLL_BOXES.lock().unwrap_or_else(|e| e.into_inner());
        for &ptr in map.values() {
            let rc = ptr as *mut u8;
            if !rc.is_null() {
                // SAFETY: the map holds a strong count on the box, and only the GPUI thread touches it.
                unsafe { ScrollOffset::new(rc).reset() };
            }
        }
    }

    /// Attach a native GPUI right-click listener to `div` (using `mouse_up_listeners` + AppKit right-click tracking).
    pub fn attach_right_click(&self, div: Div, arg: &'static str, handler: fn(&'static str, *mut c_void)) -> Div {
        self.attach_mouse_up(
            div,
            || [handler as usize, arg.as_ptr() as usize, arg.len()],
            &RIGHT_CLICK_CALLBACK,
        )
    }

    pub fn attach_right_click_owned(&self, div: Div, arg: &str, handler: fn(&str, *mut c_void)) -> Div {
        self.attach_mouse_up(
            div,
            || {
                let [arg, len] = leaked_text::leak(arg);
                [handler as usize, arg, len]
            },
            &OWNED_RIGHT_CLICK_CALLBACK,
        )
    }

    pub fn attach_middle_click(&self, div: Div, arg: &'static str, handler: fn(&'static str, *mut c_void)) -> Div {
        self.attach_mouse_up(
            div,
            || [handler as usize, arg.as_ptr() as usize, arg.len()],
            &MIDDLE_CLICK_CALLBACK,
        )
    }

    /// Wraps a dialog's content so a press on the dialog, or beside it, does not reach what is painted under it.
    pub fn block_presses_behind(&self, body: Div) -> Div {
        let div = self.attach_mouse_up(self.child(self.stack(0.0), body), || [0; 3], &DIALOG_CALLBACK);
        let Some([down, ..]) = pointer_vectors() else {
            return div;
        };
        self.attach_listener(div, down, [0; 3], &DIALOG_CALLBACK)
    }

    /// Attach a lightweight native GPUI left-click listener to `div` (no heavy Mana Button allocation).
    pub fn attach_left_click(&self, div: Div, arg: &'static str, handler: fn(&'static str, *mut c_void)) -> Div {
        self.attach_mouse_up(
            div,
            || [handler as usize, arg.as_ptr() as usize, arg.len()],
            &LEFT_CLICK_CALLBACK,
        )
    }

    pub fn attach_press(
        &self,
        div: Div,
        arg: &'static str,
        press: fn(&'static str, *mut c_void),
        release: fn(*mut c_void),
    ) -> Div {
        let Some([down, up, ..]) = pointer_vectors() else {
            return div;
        };
        let div = self.attach_listener(
            div,
            down,
            [press as usize, arg.as_ptr() as usize, arg.len()],
            &ANY_CLICK_CALLBACK,
        );
        self.attach_listener(div, up, [release as usize, 0, 0], &RELEASE_CALLBACK)
    }

    pub fn attach_left_click_owned(&self, div: Div, arg: &str, handler: fn(&str, *mut c_void)) -> Div {
        self.attach_mouse_up(
            div,
            || {
                let [arg, len] = leaked_text::leak(arg);
                [handler as usize, arg, len]
            },
            &OWNED_LEFT_CLICK_CALLBACK,
        )
    }

    pub fn attach_message_click(&self, div: Div, ids: [u64; 2]) -> Div {
        self.attach_mouse_up(div, || [0, ids[0] as usize, ids[1] as usize], &MESSAGE_CLICK_CALLBACK)
    }

    /// Attach a left-click listener that hands `handler` two ids.
    pub fn attach_left_click_ids(&self, div: Div, ids: [u64; 2], handler: fn([u64; 2], *mut c_void)) -> Div {
        self.attach_mouse_up(
            div,
            || [handler as usize, ids[0] as usize, ids[1] as usize],
            &ID_CLICK_CALLBACK,
        )
    }

    fn attach_mouse_up(&self, div: Div, words: impl FnOnce() -> [usize; 3], callback: &'static CallbackVtable) -> Div {
        let Some([_, up, ..]) = pointer_vectors() else {
            return div;
        };
        self.attach_listener(div, up, words(), callback)
    }

    /// Attach a pixel-accurate seek bar click listener to `div` (passes normalized `[0.0, 1.0]` X fraction).
    #[cfg_attr(target_arch = "aarch64", allow(dead_code))]
    pub fn attach_seek_bar(&self, div: Div, handler: fn(f32, *mut c_void)) -> Div {
        self.attach_mouse_up(div, || [handler as usize, 0, 0], &SEEK_CLICK_CALLBACK)
    }

    /// Call `handler` with `arg` and the X fraction of a left press on `div`, and of every move until the button is
    /// released.
    pub fn attach_slider(&self, div: Div, arg: &str, handler: fn(&str, f32, *mut c_void)) -> Div {
        let Some([down, up, movement, _]) = pointer_vectors() else {
            return div;
        };
        let view = Self::active_render_view_id() as usize;
        let words = || {
            let [arg, len] = leaked_text::leak(arg);
            [handler as usize, arg, len, view]
        };
        let div = self.attach_listener(div, down, words(), &SLIDE_DOWN_CALLBACK);
        let div = self.attach_listener(div, up, [0; 3], &SLIDE_UP_CALLBACK);
        self.attach_listener(div, movement, words(), &SLIDE_MOVE_CALLBACK)
    }

    fn attach_listener<const N: usize>(
        &self,
        mut div: Div,
        field: usize,
        words: [usize; N],
        callback: &'static CallbackVtable,
    ) -> Div {
        let Some(&(_, interactivity_off)) = OVERLAY.get() else {
            return div;
        };
        // SAFETY: a fresh Div has empty listener Vecs, and gpui frees the boxed listener and its buffer with the host
        // allocator. Every mouse listener takes the same six arguments.
        unsafe {
            let allocate: extern "C" fn(usize, usize) -> *mut [usize; N] =
                transmute(CONTROLS.get().unwrap().builders.allocate);
            let listener = allocate(size_of::<[usize; N]>(), align_of::<usize>());
            listener.write(words);
            let boxed = allocate(size_of::<[usize; 2]>(), align_of::<usize>()).cast::<[usize; 2]>();
            boxed.write([listener as usize, callback as *const CallbackVtable as usize]);
            let interactivity = div
                .0
                .as_mut_ptr()
                .add(interactivity_off)
                .cast::<*mut u8>()
                .read_unaligned();
            interactivity
                .add(field)
                .cast::<[usize; 3]>()
                .write_unaligned([1, boxed as usize, 1]);
        }
        div
    }

    pub fn slider<S: AsRef<str>>(
        &self,
        value: f32,
        marks: &[(f32, S)],
        disabled: bool,
        shown: &str,
        arg: &str,
        handler: fn(&str, f32, *mut c_void),
    ) -> Div {
        let (Some(&(min, _)), Some(&(max, _))) = (marks.first(), marks.last()) else {
            return self.div();
        };
        let at = |value: f32| {
            if max == min {
                0.0
            } else {
                ((value - min) / (max - min)).clamp(0.0, 1.0)
            }
        };
        let percent = |fraction: f32| (u64::from(fraction.to_bits()) << 32) | 2;
        // A zero-width box at `fraction` of the width, so its child is centred on that point.
        let pin = |fraction: f32, child: Div| {
            let pin = self.style(self.flex(self.div()), |style| {
                style.put(style.layout.position, 1u8);
                style.px::<1>(style.layout.inset, 0.0);
                style.put(style.layout.inset + 24, percent(fraction));
                style.px::<1>(style.layout.size, 0.0);
                style.put(style.layout.size + 8, percent(1.0));
                style.put(style.layout.align_items, CENTER);
                style.put(style.layout.justify_content, CENTER);
            });
            let child = self.style(child, |style| style.flex_shrink(0.0));
            self.child(pin, child)
        };
        let bar = |width: f32, color: [f32; 4]| {
            self.style(self.div(), |style| {
                style.put(style.layout.position, 1u8);
                style.px::<1>(style.layout.inset, 7.0);
                style.px::<1>(style.layout.inset + 24, 0.0);
                style.width(width);
                style.px::<1>(style.layout.size + 8, 6.0);
                style.px::<4>(style.layout.corner_radii, 3.0);
                style.background(color);
            })
        };
        let block = |width: f32, height: f32, radius: f32, color: [f32; 4]| {
            self.style(self.div(), |style| {
                style.px::<1>(style.layout.size, width);
                style.px::<1>(style.layout.size + 8, height);
                style.px::<4>(style.layout.corner_radii, radius);
                style.background(color);
            })
        };
        let mut labels = self.style(self.div(), |style| style.px::<1>(style.layout.size + 8, 16.0));
        let mut track = self.style(self.div(), |style| style.px::<1>(style.layout.size + 8, 20.0));
        track = self.child(track, bar(1.0, [0.0, 0.0, 0.35, 1.0]));
        let fill = if disabled { [0.0, 0.0, 0.45, 1.0] } else { BRAND };
        track = self.child(track, bar(at(value), fill));
        for (mark, label) in marks {
            let text = self.style(self.text(label.as_ref(), 12.0, 0.0, MUTED), |style| {
                style.put(style.layout.white_space, 1u8);
            });
            labels = self.child(labels, pin(at(*mark), text));
            track = self.child(track, pin(at(*mark), block(2.0, 16.0, 1.0, [0.0, 0.0, 0.55, 1.0])));
        }
        let mut thumb = block(16.0, 16.0, 8.0, if disabled { MUTED } else { TEXT });
        if !disabled {
            let dragging = SLIDING
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .as_ref()
                .is_some_and(|(sliding, text, ..)| *sliding == handler as usize && text == arg);
            let bubble = self.style(self.text(shown, 12.0, 600.0, TEXT), |style| {
                style.put(style.layout.white_space, 1u8);
                style.px::<4>(style.layout.padding, 4.0);
                style.px::<1>(style.layout.padding + 8, 8.0);
                style.px::<1>(style.layout.padding + 24, 8.0);
                style.px::<4>(style.layout.corner_radii, 4.0);
                style.background([0.63, 0.08, 0.07, 1.0]);
                style.border_with_color(MENU_OUTLINE);
            });
            let mut tip = self.style(pin(0.5, bubble), |style| {
                style.px::<1>(style.layout.inset, -30.0);
                style.px::<1>(style.layout.size + 8, 24.0);
                if !dragging {
                    style.put(style.layout.opacity, 1u32);
                    style.put(style.layout.opacity + 4, 0.0f32);
                }
            });
            if !dragging {
                tip = self.group_hover(tip, SLIDER_THUMB, |style| {
                    style.put(style.layout.opacity, 1u32);
                    style.put(style.layout.opacity + 4, 1.0f32);
                });
            }
            thumb = self.child(self.group(thumb, SLIDER_THUMB), tip);
        }
        track = self.child(track, pin(at(value), thumb));
        if !disabled {
            // CursorStyle::PointingHand
            track = self.style(track, |style| style.put(style.layout.mouse_cursor, 5u8));
            track = self.attach_slider(track, arg, handler);
        }
        let slider = self.style(self.stack(4.0), |style| {
            style.width(1.0);
            style.px::<1>(style.layout.padding + 8, 8.0);
            style.px::<1>(style.layout.padding + 24, 8.0);
        });
        self.child(self.child(slider, labels), track)
    }

    /// Track live pointer enter/leave across the full bounds of `div` into `state` via GPUI's
    /// mouse move and exit listeners, invoking `on_change` ONLY when `state` flips between `false` and `true`.
    pub fn attach_hover_state(&self, div: Div, state: &'static AtomicBool, on_change: fn(bool, *mut c_void)) -> Div {
        let Some([.., movement, exit]) = pointer_vectors() else {
            return div;
        };
        let words = [state as *const AtomicBool as usize, on_change as usize, 0];
        let div = self.attach_listener(div, movement, words, &HOVER_MOVE_CALLBACK);
        self.attach_listener(div, exit, words, &HOVER_MOVE_CALLBACK)
    }

    /// Track live pointer enter/leave across a keyed item (such as a `MessageRow`) into a shared
    /// `AtomicU64` (`current`), setting it to `target_id` on enter and clearing it back to `0` on
    /// leave only when `current` still equals `target_id`.
    pub fn attach_hover_id(
        &self,
        div: Div,
        target_id: u64,
        current: &'static AtomicU64,
        on_change: fn(u64, bool, *mut c_void),
    ) -> Div {
        let Some([.., movement, exit]) = pointer_vectors() else {
            return div;
        };
        let words = [
            target_id as usize,
            current as *const AtomicU64 as usize,
            on_change as usize,
        ];
        let div = self.attach_listener(div, movement, words, &HOVER_ID_CALLBACK);
        self.attach_listener(div, exit, words, &HOVER_ID_CALLBACK)
    }

    /// Add a hover-only background highlight refinement to `div`.
    pub fn hover_background(&self, mut div: Div, color: [f32; 4]) -> Div {
        let (Some(&(default, offset, _, _, size)), Some(&(_, interactivity_off))) = (HOVER.get(), OVERLAY.get()) else {
            return div;
        };
        // SAFETY: allocates a host-owned `Box<StyleRefinement>` initialized via `StyleRefinement::default`
        // and stores it in `Interactivity.hover_style` (`Option<Box<StyleRefinement>>`).
        unsafe {
            let controls = &CONTROLS.get().unwrap().builders;
            let allocate: extern "C" fn(usize, usize) -> *mut u8 = transmute(controls.allocate);
            let refinement = allocate(size, 8);
            #[cfg(not(target_arch = "aarch64"))]
            {
                let default: extern "C" fn(*mut u8) = transmute(default);
                default(refinement);
            }
            #[cfg(target_arch = "aarch64")]
            crate::utils::arm64::call_sret(default, refinement, [0; 8]);
            let style = Style {
                ptr: refinement,
                layout: &controls.layout,
            };
            style.background(color);
            let interactivity = div
                .0
                .as_mut_ptr()
                .add(interactivity_off)
                .cast::<*mut u8>()
                .read_unaligned();
            interactivity.add(offset).cast::<*mut u8>().write_unaligned(refinement);
        }
        div
    }

    /// Name `div`'s group, for `group_hover` on its children.
    pub fn group(&self, mut div: Div, name: &'static str) -> Div {
        let (Some(&(group, _)), Some(&(_, interactivity_off))) = (GROUP.get(), OVERLAY.get()) else {
            return div;
        };
        // SAFETY: stores a static `SharedString` in `Interactivity.group` (`Option<SharedString>`), which owns
        // nothing to drop.
        unsafe {
            let interactivity = div
                .0
                .as_mut_ptr()
                .add(interactivity_off)
                .cast::<*mut u8>()
                .read_unaligned();
            interactivity
                .add(group)
                .cast::<SharedString>()
                .write_unaligned(SharedString::new(name));
        }
        div
    }

    /// Apply `refine` to `div` while the pointer is over the div named `name` by `group`.
    pub fn group_hover(&self, mut div: Div, name: &'static str, refine: impl FnOnce(Style)) -> Div {
        let (Some(&(default, _, _, _, size)), Some(&(_, group_hover)), Some(&(_, interactivity_off))) =
            (HOVER.get(), GROUP.get(), OVERLAY.get())
        else {
            return div;
        };
        // SAFETY: allocates a host-owned `Box<StyleRefinement>` initialized via `StyleRefinement::default` and
        // stores it with a static `SharedString` in `Interactivity.group_hover_style` (`Option<GroupStyle>`).
        unsafe {
            let controls = &CONTROLS.get().unwrap().builders;
            let allocate: extern "C" fn(usize, usize) -> *mut u8 = transmute(controls.allocate);
            let refinement = allocate(size, 8);
            #[cfg(not(target_arch = "aarch64"))]
            {
                let default: extern "C" fn(*mut u8) = transmute(default);
                default(refinement);
            }
            #[cfg(target_arch = "aarch64")]
            crate::utils::arm64::call_sret(default, refinement, [0; 8]);
            refine(Style {
                ptr: refinement,
                layout: &controls.layout,
            });
            let group_style = div
                .0
                .as_mut_ptr()
                .add(interactivity_off)
                .cast::<*mut u8>()
                .read_unaligned()
                .add(group_hover);
            group_style
                .cast::<SharedString>()
                .write_unaligned(SharedString::new(name));
            group_style
                .add(size_of::<SharedString>())
                .cast::<*mut u8>()
                .write_unaligned(refinement);
        }
        div
    }

    /// Add a hover-only opacity refinement to `div` (used by `MusicControls` `hoverControls`).
    #[allow(dead_code)]
    pub fn hover_opacity(&self, mut div: Div, hover_alpha: f32) -> Div {
        let (Some(&(default, offset, _, _, size)), Some(&(_, interactivity_off))) = (HOVER.get(), OVERLAY.get()) else {
            return div;
        };
        // SAFETY: allocates a host-owned `Box<StyleRefinement>` initialized via `StyleRefinement::default`
        // and stores it in `Interactivity.hover_style` (`Option<Box<StyleRefinement>>`).
        unsafe {
            let controls = &CONTROLS.get().unwrap().builders;
            let allocate: extern "C" fn(usize, usize) -> *mut u8 = transmute(controls.allocate);
            let refinement = allocate(size, 8);
            #[cfg(not(target_arch = "aarch64"))]
            {
                let default: extern "C" fn(*mut u8) = transmute(default);
                default(refinement);
            }
            #[cfg(target_arch = "aarch64")]
            crate::utils::arm64::call_sret(default, refinement, [0; 8]);
            let style = Style {
                ptr: refinement,
                layout: &controls.layout,
            };
            style.put(style.layout.opacity, 1u32);
            style.put(style.layout.opacity + 4, hover_alpha);
            let interactivity = div
                .0
                .as_mut_ptr()
                .add(interactivity_off)
                .cast::<*mut u8>()
                .read_unaligned();
            interactivity.add(offset).cast::<*mut u8>().write_unaligned(refinement);
        }
        div
    }

    /// Resolve the live `*mut u8` (`*mut gpui::Div`) inside a boxed `Drawable<Div>` `AnyElement`
    /// without wrapping or disturbing its own layout/positioning.
    #[cfg_attr(target_arch = "aarch64", allow(dead_code))]
    unsafe fn any_div_ptr(&self, target_any: [u64; 4]) -> Option<*mut u8> {
        const HOST_DIV_SIZE: usize = size_of::<Div>();
        let raw = target_any[1] as *mut u8;
        let vt = target_any[2] as *const usize;
        if target_any[0] == 0 || raw.is_null() || vt.is_null() {
            return None;
        }
        let expected_vt = DIV_VTABLE.load(Ordering::Acquire);
        if expected_vt == 0 || (vt as usize) != expected_vt {
            return None;
        }
        // Vtable slot `+1` (`+8` bytes) is `size_of::<Drawable<Div>>()` (e.g. `0x110`), and
        // `Div` (`0x88` bytes) sits at the tail right after `Option<PrepaintState>`.
        let drawable_size = vt.add(1).read();
        if !(HOST_DIV_SIZE..=0x400).contains(&drawable_size) {
            return None;
        }
        Some(raw.add(drawable_size - HOST_DIV_SIZE))
    }

    /// Push `child` directly into the `children` Vec of an existing `Drawable<Div>` `AnyElement`
    /// (preserving the original `Div`'s exact native style, size, and positioning).
    #[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
    #[cfg_attr(target_arch = "aarch64", allow(dead_code))]
    pub fn append_to_any_div(&self, target_any: [u64; 4], child: impl FnOnce() -> Div) -> bool {
        let Some(basics) = BASICS.get() else {
            return false;
        };
        // SAFETY: `target_any` is verified to be a `Drawable<Div>` via `DIV_VTABLE`;
        // we only append an `AnyElement` to its `children` Vec and ensure `overflow` is visible.
        unsafe {
            let Some(div_ptr) = self.any_div_ptr(target_any) else {
                return false;
            };
            let style_mut: extern "C" fn(*mut u8) -> *mut u8 = transmute(basics.style_mut);
            let style_ptr = style_mut(div_ptr);
            if style_ptr.is_null() {
                return false;
            }
            let style = Style {
                ptr: style_ptr,
                layout: &CONTROLS.get().unwrap().builders.layout,
            };
            style.put(style.layout.overflow, [0u8; 2]); // Visible so above-dock cards aren't clipped
            let mut elem = [0u64; 4];
            self.into_any(child(), elem.as_mut_ptr().cast());
            let push: extern "C" fn(*mut u8, *mut u64) = transmute(basics.push);
            push(div_ptr.add(basics.children), elem.as_mut_ptr());
            true
        }
    }

    /// Set `HitboxBehavior::BlockMouse` on `div` so mouse events on floating cards don't pass
    /// through to sidebar/list items rendered underneath.
    pub fn block_mouse(&self, mut div: Div) -> Div {
        let (Some(&(_, _, behaviour, _, _)), Some(&(_, interactivity_off))) = (HOVER.get(), OVERLAY.get()) else {
            return div;
        };
        // SAFETY: `Interactivity` sits at `interactivity_off`, and `1` is `HitboxBehavior::BlockMouse`.
        unsafe {
            let interactivity = div
                .0
                .as_mut_ptr()
                .add(interactivity_off)
                .cast::<*mut u8>()
                .read_unaligned();
            interactivity.add(behaviour).write(1);
        }
        div
    }

    /// Attach `layer` as a top-priority `Deferred` floating overlay child of `parent` with
    /// `HitboxBehavior::BlockMouse` and an optional outside-click dismiss callback.
    #[allow(dead_code)]
    pub fn deferred_overlay(&self, parent: Div, layer: Div, dismiss: Option<fn(*mut c_void)>) -> Div {
        self.deferred_anchored_overlay(parent, layer, dismiss, 0.0, 0.0)
    }

    /// `trigger_top` is relative to the overlay top when negative and its bottom otherwise.
    pub(crate) fn deferred_anchored_overlay(
        &self,
        parent: Div,
        mut layer: Div,
        dismiss: Option<fn(*mut c_void)>,
        trigger_size: f32,
        trigger_top: f32,
    ) -> Div {
        let (Some(&(_, _, behaviour, _, _)), Some(&(deferred, interactivity_off))) = (HOVER.get(), OVERLAY.get())
        else {
            return self.child(parent, layer);
        };
        // SAFETY: `Interactivity` sits at `interactivity_off`, and `1` is `HitboxBehavior::BlockMouse`.
        unsafe {
            let interactivity = layer
                .0
                .as_mut_ptr()
                .add(interactivity_off)
                .cast::<*mut u8>()
                .read_unaligned();
            interactivity.add(behaviour).write(1);
            if let (Some(dismiss_fn), Some(&(mouse_down, _, _, _))) = (dismiss, DISMISS.get()) {
                let allocate: extern "C" fn(usize, usize) -> *mut [usize; 3] =
                    transmute(CONTROLS.get().unwrap().builders.allocate);
                let listener = allocate(size_of::<[usize; 3]>(), align_of::<usize>());
                listener.write([
                    dismiss_fn as usize,
                    (trigger_size * zoom()).to_bits() as usize,
                    (trigger_top * zoom()).to_bits() as usize,
                ]);
                let boxed = allocate(size_of::<[usize; 2]>(), align_of::<usize>()).cast::<[usize; 2]>();
                boxed.write([
                    listener as usize,
                    &OVERLAY_DISMISS_CALLBACK as *const CallbackVtable as usize,
                ]);
                interactivity
                    .add(mouse_down)
                    .cast::<[usize; 3]>()
                    .write_unaligned([1, boxed as usize, 1]);
            }
        }
        let mut child = [0; 4];
        self.into_any(layer, child.as_mut_ptr().cast());
        // SAFETY: into_any initialized the native child and Deferred owns it.
        let element = unsafe { super::box_deferred(deferred, child, usize::MAX) };
        self.push_any(parent, element)
    }

    pub fn deferred(&self, layer: Div) -> Option<[u64; 4]> {
        let &(deferred, _) = OVERLAY.get()?;
        let mut child = [0u64; 5];
        let mut element = [0u64; 4];
        self.into_any(layer, child.as_mut_ptr().cast());
        child[4] = usize::MAX as u64;
        // SAFETY: Deferred wraps the child AnyElement + usize::MAX priority into an AnyElement pushed to parent.
        unsafe {
            #[cfg(not(target_arch = "aarch64"))]
            {
                let into_any: extern "C" fn(*mut u64, *mut u64) = transmute(deferred);
                into_any(element.as_mut_ptr(), child.as_mut_ptr());
            }
            #[cfg(target_arch = "aarch64")]
            crate::utils::arm64::call_sret(
                deferred,
                element.as_mut_ptr().cast(),
                [child.as_mut_ptr() as usize, 0, 0, 0, 0, 0, 0, 0],
            );
        }
        Some(element)
    }

    /// Record the active GPUI view `EntityId` while `UserPanels` is rendering so clicks on
    /// `MusicControls` / `GameActivityToggle` immediately re-render the bottom-left dock.
    #[cfg_attr(target_arch = "aarch64", allow(dead_code))]
    pub fn capture_user_panels_view(window: *mut c_void) {
        if window.is_null() {
            return;
        }
        let Some(&(_, _, [views, depth], _)) = DISMISS.get() else {
            return;
        };
        let win = window as *const u8;
        // SAFETY: `window` is the live `&mut Window` during `UserPanels::render`; reading its
        // rendered-views stack top mirrors `select()`'s view capture.
        unsafe {
            let d = win.add(depth).cast::<usize>().read_unaligned();
            if d > 0 {
                let v = win.add(views).cast::<*const u64>().read_unaligned();
                let id = v.add(d - 1).read_unaligned();
                if id != 0 {
                    USER_PANELS_VIEW.store(id, Ordering::Relaxed);
                }
            }
        }
    }

    /// Mark GPUI as actively inside a render/update pass (prevents main-queue timer re-entrancy).
    #[cfg_attr(target_arch = "aarch64", allow(dead_code))]
    pub fn enter_render_guard() {
        super::modal::enter_gpui_busy();
    }

    #[cfg_attr(target_arch = "aarch64", allow(dead_code))]
    pub fn leave_render_guard() {
        super::modal::leave_gpui_busy();
    }

    /// Trigger a full `App::update_entity` + `App::notify` + `App::flush_effects` redraw of
    /// `UserPanels` from a top-level main-queue callback (safe when GPUI is idle between frames).
    #[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
    pub fn trigger_user_panels_redraw(app: *mut c_void) {
        super::modal::trigger_user_panels_redraw(app);
    }

    pub fn main_window() -> usize {
        MAIN_WINDOW.load(Ordering::Relaxed)
    }

    pub fn capture_rail_view(window: *mut c_void) {
        MAIN_WINDOW.store(window as usize, Ordering::Relaxed);
        let view = Self::rendered_view_id(window);
        if view != 0 {
            RAIL_VIEW.store(view, Ordering::Relaxed);
        }
    }

    pub(crate) fn rendered_view_id(window: *mut c_void) -> u64 {
        let Some(&(_, _, [views, depth], _)) = DISMISS.get() else {
            return 0;
        };
        if window.is_null() {
            return 0;
        }
        let window = window.cast::<u8>();
        // SAFETY: caller provides the live GPUI Window on its render thread.
        unsafe {
            let len = window.add(depth).cast::<usize>().read_unaligned();
            if len == 0 {
                return 0;
            }
            window
                .add(views)
                .cast::<*const u64>()
                .read_unaligned()
                .add(len - 1)
                .read_unaligned()
        }
    }

    pub(crate) fn active_render_view_id() -> u64 {
        Self::rendered_view_id(RENDER_WINDOW.load(Ordering::Relaxed) as *mut c_void)
    }

    pub(crate) fn notify_view(app: *mut c_void, view: u64) {
        let Some(&(_, _, _, notify)) = DISMISS.get() else {
            return;
        };
        if !app.is_null() && view != 0 {
            // SAFETY: notify takes the live app and the two halves of the EntityId.
            let notify: extern "C" fn(*mut c_void, u32, u32) = unsafe { transmute(notify) };
            notify(app, view as u32, (view >> 32) as u32);
        }
    }

    /// Trigger a GPUI redraw on the active rendered view (if available), `UserPanels`, the guild rail and workspace.
    pub fn notify_current_view(app: *mut c_void) {
        if app.is_null() {
            return;
        }
        let Some(&(_, _, [views, depth], notify)) = DISMISS.get() else {
            return;
        };
        let window = RENDER_WINDOW.load(Ordering::Relaxed) as *const u8;
        let view = if !window.is_null() {
            // SAFETY: reads the active rendered view stack on the main thread if present.
            unsafe {
                let d = window.add(depth).cast::<usize>().read_unaligned();
                if d > 0 {
                    let v = window.add(views).cast::<*const u64>().read_unaligned();
                    v.add(d - 1).read_unaligned()
                } else {
                    0
                }
            }
        } else {
            0
        };
        let panels = USER_PANELS_VIEW.load(Ordering::Relaxed);
        let ws = super::modal::workspace_id();
        let rail = RAIL_VIEW.load(Ordering::Relaxed);
        let settings = super::modal::settings_view_id();
        // SAFETY: App::notify takes (app, entity_id_lo, entity_id_hi).
        unsafe {
            let notify: extern "C" fn(*mut c_void, u32, u32) = transmute(notify);
            if panels != 0 {
                notify(app, panels as u32, (panels >> 32) as u32);
            }
            if ws != 0 && ws != panels {
                notify(app, ws as u32, (ws >> 32) as u32);
            }
            if rail != 0 {
                notify(app, rail as u32, (rail >> 32) as u32);
            }
            if settings != 0 && settings != ws && settings != panels && settings != rail {
                notify(app, settings as u32, (settings >> 32) as u32);
            }
            if view != 0 && view != panels && view != ws && view != rail && view != settings {
                notify(app, view as u32, (view >> 32) as u32);
            }
        }
    }

    pub fn notify_entity(app: *mut c_void, entity: u64) {
        if app.is_null() || entity == 0 {
            return;
        }
        let Some(&(_, _, _, notify)) = DISMISS.get() else {
            return;
        };
        // SAFETY: App::notify takes (app, entity_id_lo, entity_id_hi).
        unsafe {
            let notify: extern "C" fn(*mut c_void, u32, u32) = transmute(notify);
            notify(app, entity as u32, (entity >> 32) as u32);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static CLICKED: Mutex<String> = Mutex::new(String::new());

    fn record(arg: &str, _: *mut c_void) {
        *CLICKED.lock().unwrap() = arg.to_owned();
    }

    #[test]
    fn owned_left_click_hands_its_copy_to_the_handler_and_frees_it() {
        let arg = String::from("message_accessory\x1fmessageTranslate\x1fmessage-translate-1\x1f3");
        let [text, len] = leaked_text::leak(&arg);
        leaked_text::take_freed();
        let mut listener = [record as fn(&str, *mut c_void) as usize, text, len];
        drop(arg);
        // A MouseDownEvent at (10, 10) whose MouseButton, in the byte at +0x10, is Left (2).
        let event = [10.0f32, 10.0, 0.0, 0.0, f32::from_le_bytes([2, 0, 0, 0]), 0.0];
        let mut hitbox = [0u8; 24];
        hitbox[8..].copy_from_slice(&[0.0f32, 0.0, 20.0, 20.0].map(f32::to_ne_bytes).concat());
        // SAFETY: the vtable's call and drop take this listener, which `leaked_text::leak` filled, and an event inside the
        // hitbox. The drop runs once, as Phoenix does when it drops the listener.
        unsafe {
            let call: unsafe extern "C-unwind" fn(
                *const [usize; 3],
                *const [f32; 2],
                u8,
                *const u8,
                *mut c_void,
                *mut c_void,
            ) = transmute(OWNED_LEFT_CLICK_CALLBACK.call);
            call(
                &listener,
                event.as_ptr().cast(),
                0,
                hitbox.as_ptr(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
            );
            (OWNED_LEFT_CLICK_CALLBACK.drop)((&raw mut listener).cast());
        }
        assert_eq!(
            *CLICKED.lock().unwrap(),
            "message_accessory\x1fmessageTranslate\x1fmessage-translate-1\x1f3"
        );
        assert_eq!(leaked_text::take_freed(), [[text, len]]);
    }

    #[test]
    fn a_press_a_dialog_took_does_not_reach_what_is_under_it() {
        let listener = [record as fn(&str, *mut c_void) as usize, "card".as_ptr() as usize, 4];
        // A left press at (10, 10), inside the card.
        let event = [10.0f32, 10.0, 0.0, 0.0, f32::from_le_bytes([2, 0, 0, 0]), 0.0];
        let mut hitbox = [0u8; 24];
        hitbox[8..].copy_from_slice(&[0.0f32, 0.0, 20.0, 20.0].map(f32::to_ne_bytes).concat());
        let dispatch = |vtable: &CallbackVtable, phase: u8| {
            // SAFETY: both callbacks have this signature, and the listener and event outlive the call.
            unsafe {
                let call: unsafe extern "C-unwind" fn(
                    *const [usize; 3],
                    *const [f32; 2],
                    u8,
                    *const u8,
                    *mut c_void,
                    *mut c_void,
                ) = transmute(vtable.call);
                call(
                    &listener,
                    event.as_ptr().cast(),
                    phase,
                    hitbox.as_ptr(),
                    core::ptr::null_mut(),
                    core::ptr::null_mut(),
                );
            }
        };
        let _phases = DIALOG_PHASES.lock().unwrap_or_else(|err| err.into_inner());
        for (dialog, heard) in [(true, ""), (false, "card")] {
            CLICKED.lock().unwrap().clear();
            dispatch(&LEFT_CLICK_CALLBACK, 1);
            if dialog {
                dispatch(&DIALOG_CALLBACK, 0);
            }
            dispatch(&LEFT_CLICK_CALLBACK, 0);
            assert_eq!(*CLICKED.lock().unwrap(), heard);
        }
    }

    static SLID: Mutex<Vec<(String, f32)>> = Mutex::new(Vec::new());
    // Both tests set and clear the one dialog mark.
    static DIALOG_PHASES: Mutex<()> = Mutex::new(());

    fn slide(arg: &str, fraction: f32, _: *mut c_void) {
        SLID.lock().unwrap().push((arg.to_owned(), fraction));
    }

    #[test]
    fn a_drag_moves_only_the_slider_it_started_on_until_the_button_is_released() {
        let listener = |arg: &'static str| {
            [
                slide as fn(&str, f32, *mut c_void) as usize,
                arg.as_ptr() as usize,
                arg.len(),
                0,
            ]
        };
        // Presses, releases and moves on a 20 wide hitbox at `left`. The pressed MouseButton is at +0x10 and the held
        // one of a move at +8, where Left is 2 and 5 is none.
        let call = |vtable: &CallbackVtable, listener: [usize; 4], x: f32, left: f32, held: u8, phase: u8| {
            let event = [
                x,
                10.0,
                f32::from_le_bytes([held, 0, 0, 0]),
                0.0,
                f32::from_le_bytes([2, 0, 0, 0]),
                0.0,
            ];
            let mut hitbox = [0u8; 24];
            hitbox[8..].copy_from_slice(&[left, 0.0, 20.0, 20.0].map(f32::to_ne_bytes).concat());
            // SAFETY: every slider callback has this signature, and the listener and event outlive the call.
            unsafe {
                let call: unsafe extern "C-unwind" fn(
                    *const [usize; 4],
                    *const [f32; 2],
                    u8,
                    *const u8,
                    *mut c_void,
                    *mut c_void,
                ) = transmute(vtable.call);
                call(
                    &listener,
                    event.as_ptr().cast(),
                    phase,
                    hitbox.as_ptr(),
                    core::ptr::null_mut(),
                    core::ptr::null_mut(),
                );
            }
        };
        // GPUI hands every mouse event to the down, up and move listeners in the capture phase, then in the bubble one.
        let dispatch = |vtable: &CallbackVtable, listener: [usize; 4], x: f32, left: f32, held: u8| {
            call(vtable, listener, x, left, held, 1);
            call(vtable, listener, x, left, held, 0);
        };
        let _phases = DIALOG_PHASES.lock().unwrap_or_else(|err| err.into_inner());
        let (volume, speed) = (listener("volume"), listener("speed"));
        dispatch(&SLIDE_DOWN_CALLBACK, volume, 5.0, 0.0, 2);
        dispatch(&SLIDE_MOVE_CALLBACK, speed, 15.0, 0.0, 2);
        // The same slider drawn again elsewhere, as under a modal that shows it too.
        dispatch(&SLIDE_MOVE_CALLBACK, volume, 115.0, 100.0, 2);
        // A held move right after a call waits, so a burst of moves leaves Windows room to paint.
        dispatch(&SLIDE_MOVE_CALLBACK, volume, 15.0, 0.0, 2);
        assert_eq!(SLID.lock().unwrap().len(), 1);
        std::thread::sleep(SLIDE_GAP);
        dispatch(&SLIDE_MOVE_CALLBACK, volume, 20.0, 0.0, 2);
        dispatch(&SLIDE_MOVE_CALLBACK, volume, 15.0, 0.0, 2);
        // A move with the button up ends a drag whose release never arrived, at its last held position.
        dispatch(&SLIDE_MOVE_CALLBACK, volume, 10.0, 0.0, 5);
        dispatch(&SLIDE_MOVE_CALLBACK, volume, 5.0, 0.0, 2);
        dispatch(&SLIDE_DOWN_CALLBACK, volume, 10.0, 0.0, 2);
        dispatch(&SLIDE_MOVE_CALLBACK, volume, 5.0, 0.0, 2);
        dispatch(&SLIDE_UP_CALLBACK, [0; 4], 10.0, 0.0, 5);
        dispatch(&SLIDE_MOVE_CALLBACK, volume, 5.0, 0.0, 2);
        // A press on a dialog drawn over the slider does not start a drag.
        call(&SLIDE_DOWN_CALLBACK, volume, 10.0, 0.0, 2, 1);
        call(&DIALOG_CALLBACK, [0; 4], 10.0, 0.0, 2, 0);
        call(&SLIDE_DOWN_CALLBACK, volume, 10.0, 0.0, 2, 0);
        dispatch(&SLIDE_MOVE_CALLBACK, volume, 5.0, 0.0, 2);
        assert_eq!(
            *SLID.lock().unwrap(),
            [0.25, 1.0, 0.75, 0.5, 0.25].map(|fraction| ("volume".to_owned(), fraction))
        );
    }

    #[test]
    fn a_slider_takes_the_nearest_marker_when_it_sticks_and_rounds_to_its_range_when_it_does_not() {
        assert_eq!(slider_value(&[0.0, 50.0, 100.0], true, 0.3), Some(50.0));
        assert_eq!(slider_value(&[0.0, 1.0, 5.0, 10.0], true, 0.22), Some(1.0));
        assert_eq!(slider_value(&[0.0, 1.0], false, 0.333), Some(0.33));
        assert_eq!(slider_value(&[1.0, 2.0, 30.0, 60.0], false, 0.0424), Some(3.5));
        assert_eq!(slider_value(&[0.0, 50.0, 100.0], false, 0.473), Some(47.0));
        assert_eq!(slider_value(&[0.0, 20000.0], false, 0.123), Some(2500.0));
        assert_eq!(slider_value(&[5.0], false, 0.7), Some(5.0));
        assert_eq!(slider_value(&[], true, 0.5), None);
    }
}
