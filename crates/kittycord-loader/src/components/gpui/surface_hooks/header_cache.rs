use std::{
    cell::{Cell, RefCell},
    collections::{BTreeSet, HashMap},
    sync::OnceLock,
    time::Instant,
};

use iced_x86::{Mnemonic, OpKind, Register};

use super::Trampoline;
use crate::components::gpui::{
    surface_animation,
    surface_resolver::x64_function,
    surface_style::{self, Length, Value},
    surface_style_layout::ComputedFields,
    surface_transition::{Animated, Curve, Timing},
};
use crate::utils::{hook::Hook, image::Image};

type Request = unsafe extern "C-unwind" fn(usize, *mut u8, usize, usize, usize, usize) -> usize;
type Prepaint = unsafe extern "C-unwind" fn(usize, *mut u8, usize, usize, usize, usize, usize, usize) -> usize;
static REQUEST: Trampoline<Request> = Trampoline::new();
static PREPAINT: Trampoline<Prepaint> = Trampoline::new();
static ENTITY: OnceLock<usize> = OnceLock::new();
static STYLE: OnceLock<usize> = OnceLock::new();
static HEIGHT: OnceLock<usize> = OnceLock::new();
const COLLAPSED_HEIGHT: f32 = 14.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ViewKey {
    window: usize,
    entity: u64,
}

struct HeaderView {
    entity: u64,
    height: Option<Animated<f32>>,
    motion: Option<HeaderMotion>,
    start_after_draw: bool,
}

#[derive(Clone, Copy)]
struct HeaderMotion {
    height: f32,
    opacity: f32,
    running: bool,
}

thread_local! {
    static CURRENT: Cell<Option<ViewKey>> = const { Cell::new(None) };
    static HEADERS: RefCell<HashMap<usize, HeaderView>> = RefCell::new(HashMap::new());
}

pub(super) fn available() -> bool {
    REQUEST.has_trampoline()
}

struct Scope(Option<ViewKey>);

impl Drop for Scope {
    fn drop(&mut self) {
        CURRENT.set(self.0);
    }
}

fn collapsed(window: usize) -> bool {
    let data = crate::plugin_api::surface_classes::data("headerBar");
    data.contains_key("data-vc-collapsible-ui-header-bar")
        && !data.contains_key("data-vc-collapsible-ui-interaction-expanded")
        && !super::sidebar_width_probe::reveal_hovered(window, "headerBar")
        && !crate::plugin_api::collapsible_menu::toolbar_open()
        && !super::super::surface_refs::header_popup_pinned()
}

pub(super) fn observe(name: &str) {
    if name != "channel-header" {
        return;
    }
    let Some(ViewKey { window, entity }) = CURRENT.get() else {
        return;
    };
    let changed = HEADERS.with_borrow_mut(|headers| {
        if headers.get(&window).is_some_and(|header| header.entity == entity) {
            return false;
        }
        headers.insert(
            window,
            HeaderView {
                entity,
                height: None,
                motion: None,
                start_after_draw: false,
            },
        );
        true
    });
    if changed && collapsed(window) {
        // This view has already reserved its size for the current draw. Native
        // layout can use the newly identified header during the following draw.
        crate::plugin_api::surface_classes::redraw();
    }
}

pub(super) fn install(image: &Image) -> Result<(), String> {
    let candidates: BTreeSet<_> = super::string_refs(image, b"gpui::view::AnyView")
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    let mut observed = Vec::new();
    for entry in candidates {
        let Some(code) = x64_function(image, entry) else {
            continue;
        };
        let Some(field) = code.windows(2).find_map(|pair| {
            let [load, test] = pair else { return None };
            (load.mnemonic() == Mnemonic::Mov
                && load.op0_kind() == OpKind::Register
                && load.op1_kind() == OpKind::Memory
                && load.memory_base() == Register::RDX
                && load.memory_index() == Register::None
                && load.memory_size().size() == 4
                && test.mnemonic() == Mnemonic::Test
                && test.op0_register() == load.op0_register()
                && test.op1_register() == load.op0_register())
            .then(|| load.memory_displacement64() as usize)
        }) else {
            continue;
        };
        // Cached AnyView has an optional style before the entity fields.
        let style = code.windows(4).find_map(|pair| {
            let [address, zero, compare, select] = pair else {
                return None;
            };
            if address.mnemonic() != Mnemonic::Lea
                || zero.mnemonic() != Mnemonic::Xor
                || compare.mnemonic() != Mnemonic::Cmp
                || select.mnemonic() != Mnemonic::Cmovne
                || address.memory_base() != compare.memory_base()
                || address.memory_displacement64() != compare.memory_displacement64()
                || compare.op0_kind() != OpKind::Memory
                || compare.memory_size().size() != 4
                || compare.op1_kind() != OpKind::Immediate8to32
                || compare.immediate8() != 2
                || select.op1_register() != address.op0_register()
                || select.op0_register() != zero.op0_register().full_register()
            {
                return None;
            }
            let offset = address.memory_displacement64() as usize;
            (offset + 0x278 < field).then_some(offset)
        });
        if crate::utils::arguments::forwards(image, entry, if style.is_some() { 6 } else { 8 }).is_ok() {
            observed.push((entry, field, style));
        }
    }
    let [
        (request, request_entity, Some(style)),
        (prepaint, prepaint_entity, None),
    ] = observed.as_slice()
    else {
        return Err(format!("cached AnyView candidates {observed:?}"));
    };
    if request_entity != prepaint_entity {
        return Err("cached AnyView entity fields disagree".into());
    }
    let height = crate::components::gpui::locate::Layout::resolve(image)?.size + size_of::<u64>();
    if *style + height + size_of::<u64>() >= *request_entity {
        return Err("cached AnyView style height is out of bounds".into());
    }
    let _ = ENTITY.set(*request_entity);
    let _ = STYLE.set(*style);
    let _ = HEIGHT.set(height);
    // SAFETY: both functions validated their ABI and the same native entity offset.
    unsafe {
        Hook::install_all(&[
            (*request, request_view as *const () as usize, &REQUEST.0),
            (*prepaint, prepaint_view as *const () as usize, &PREPAINT.0),
        ])
    }
    .map_err(|(_, error)| error)?;
    crate::log("CollapsibleUI: cached Header Bar layout installed");
    Ok(())
}

unsafe fn view_key(view: *mut u8, window: usize) -> Option<ViewKey> {
    if view.is_null() || window == 0 {
        return None;
    }
    // SAFETY: the native AnyView functions borrow a live view and read its entity key and generation here.
    let entity = unsafe { view.add(*ENTITY.get()?).cast::<u64>().read_unaligned() };
    (entity as u32 != 0).then_some(ViewKey { window, entity })
}

unsafe extern "C-unwind" fn prepaint_view(
    out: usize,
    view: *mut u8,
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    window: usize,
    app: usize,
) -> usize {
    // SAFETY: the detour retains the native borrow for its entire prepaint scope.
    let key = unsafe { view_key(view, window).filter(|_| native_height(view).is_some()) };
    // A replayed header can also be observed inside an enclosing AnyView.
    // Only a view with a native height to animate can own the header layout.
    let _scope = Scope(CURRENT.replace(key));
    // SAFETY: this is the audited native AnyView prepaint ABI.
    unsafe { PREPAINT.original()(out, view, a, b, c, d, window, app) }
}

struct HeightOverride {
    slot: *mut f32,
    original: f32,
}

impl Drop for HeightOverride {
    fn drop(&mut self) {
        // SAFETY: the request still owns the borrowed native view.
        unsafe { self.slot.write_unaligned(self.original) };
    }
}

pub(super) unsafe fn apply_motion(out: *mut u8, fields: &ComputedFields, window: usize) {
    let motion = HEADERS.with_borrow(|headers| headers.get(&window).and_then(|header| header.motion));
    let Some(motion) = motion else { return };
    // SAFETY: the native resolver initialized this style for the matching header.
    unsafe {
        for property in ["height", "min-height", "max-height"] {
            surface_style::apply(out, fields, property, Value::Scalar(0, motion.height));
        }
        for property in ["overflow-x", "overflow-y"] {
            if let Some(hidden) = surface_style::parse(property, "hidden") {
                surface_style::apply(out, fields, property, hidden);
            }
        }
        surface_style::apply(out, fields, "opacity", Value::Scalar(1, motion.opacity));
    }
}

pub(super) fn frame_drawn(window: usize) {
    HEADERS.with_borrow_mut(|headers| {
        if let Some(header) = headers.get_mut(&window)
            && std::mem::take(&mut header.start_after_draw)
            && let Some(height) = &mut header.height
        {
            height.start_at(Instant::now());
        }
    });
}

/// The caller borrows the live AnyView for the native request or prepaint.
unsafe fn native_height(view: *mut u8) -> Option<(*mut f32, f32)> {
    // SAFETY: the AnyView layout locator verified the optional refinement.
    let style = unsafe { view.add(*STYLE.get()?) };
    if unsafe { style.cast::<u32>().read_unaligned() } == 2 {
        return None;
    }
    // SAFETY: Layout located the height in the native refinement, and the locator checked its bounds.
    let height = unsafe { style.add(*HEIGHT.get()?) };
    let Some(Length::Pixels(original)) = (unsafe { Length::read(height) }) else {
        return None;
    };
    // SAFETY: the pixel variant carries an initialized float in this slot.
    let slot = unsafe { height.add(size_of::<u32>()).cast::<f32>() };
    (original.is_finite() && original > 0.0).then_some((slot, original))
}

unsafe fn resolved_height(view: *mut u8, window: usize, app: usize) -> Option<HeightOverride> {
    // SAFETY: this is the live AnyView borrowed by the native layout request.
    let key = unsafe { view_key(view, window) }?;
    if !HEADERS.with_borrow(|headers| headers.get(&window).is_some_and(|header| header.entity == key.entity)) {
        return None;
    }
    // SAFETY: the native request holds the view for the lifetime of the override.
    let (slot, original) = unsafe { native_height(view) }?;
    let collapsed = collapsed(window);
    let minimum = COLLAPSED_HEIGHT.min(original);
    let target = if collapsed { minimum } else { original };
    let now = Instant::now();
    // SAFETY: the layout hook borrows the live App along with the Window.
    let applies = original > minimum && !unsafe { surface_animation::reduce_motion(app) };
    let timing = Timing {
        applies,
        duration: if collapsed { 0.200 } else { 0.225 },
        delay: 0.0,
        curve: if collapsed {
            Curve([0.28, 0.08, 0.28, 1.0])
        } else {
            Curve([0.28, 0.24, 0.38, 1.03])
        },
    };
    let (value, running, finished_close) = HEADERS.with_borrow_mut(|headers| {
        let header = headers.get_mut(&window)?;
        let height = header.height.get_or_insert_with(|| Animated::new(target, now));
        let changed = height.target() != target;
        if header.start_after_draw
            && !changed
            && timing.applies
            && let Some(motion) = header.motion
        {
            return Some((motion.height, true, false));
        }
        let (value, running) = height.update(now, target, timing, |start, end, progress| {
            start + (end - start) * progress
        });
        header.start_after_draw = running && changed;
        let finished_close = collapsed && !running && (changed || header.motion.is_some_and(|motion| motion.running));
        // Keep layout and paint on the same sample through the final frame.
        header.motion = (running || collapsed).then(|| HeaderMotion {
            height: value,
            opacity: if running {
                ((value - minimum) / (original - minimum) * 3.0).clamp(0.0, 1.0)
            } else {
                0.0
            },
            running,
        });
        Some((value, running, finished_close))
    })?;
    if finished_close {
        // The settled layout is known before prepaint. Refresh this view alone
        // so a cached toolbar cannot outlive its last visible sample.
        super::Gpui::notify_view(app as *mut std::ffi::c_void, key.entity);
    }
    // Sample layout and paint together even when the first layout call has no
    // rendered view on the GPUI stack yet.
    if running && !unsafe { surface_animation::request_frame(window) } {
        crate::plugin_api::surface_classes::redraw();
    }
    if value == original {
        return None;
    }
    // SAFETY: native_height checked and returned the live pixel slot.
    unsafe { slot.write_unaligned(value) };
    Some(HeightOverride { slot, original })
}

unsafe extern "C-unwind" fn request_view(
    out: usize,
    view: *mut u8,
    a: usize,
    b: usize,
    window: usize,
    app: usize,
) -> usize {
    // SAFETY: the audited request ABI borrows the native view through this call.
    let _height = unsafe { resolved_height(view, window, app) };
    unsafe { REQUEST.original()(out, view, a, b, window, app) }
}
