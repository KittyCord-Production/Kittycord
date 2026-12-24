//! Native Windows layout, paint and input hooks for SurfaceClasses.

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::Ordering;

use super::surface_style::{self as style, Length};
use super::surface_style_layout::ComputedFields;
use super::{BASICS, CONTROLS, Div, Gpui, surface_css, surface_refs};
use crate::utils::{hook::Hook, image::Image};

mod header_cache;
mod locate;
mod panel_mount;
mod sidebar_width_probe;
pub(super) mod surface_focus;
pub(super) mod surface_input;
mod surface_mouse_event;
pub(super) mod surface_targets;
mod window;

pub(super) use sidebar_width_probe::native_title_progress;
pub(super) use sidebar_width_probe::{
    account_dock_fill, account_indicator, account_reveal, account_width, sample_account_reveal,
};

pub(crate) fn sample_composer_actions(row: &Div, expanded: bool) -> Option<(f32, Option<f32>)> {
    let sites = SURFACE_STYLE.get()?;
    // SAFETY: the native builder owns this live Div and prepaint verified the same field.
    let identity = unsafe {
        (row as *const Div)
            .cast::<u8>()
            .add(sites.div_field)
            .cast::<usize>()
            .read_unaligned()
    };
    if identity == 0 {
        return None;
    }
    sidebar_width_probe::sample_composer_reveal(identity, expanded)
}

pub(crate) fn reset_composer_actions() {
    sidebar_width_probe::reset_composer();
}

pub(crate) fn track_composer_hover(wrapper: &Div) -> bool {
    let Some(sites) = SURFACE_STYLE.get() else { return false };
    if sites.pointer_hits.is_none() || !surface_input::can_read_window_pointer() {
        return false;
    }
    // SAFETY: the new wrapper is a live native Div with the validated Interactivity field.
    let identity = unsafe {
        (wrapper as *const Div)
            .cast::<u8>()
            .add(sites.div_field)
            .cast::<usize>()
            .read_unaligned()
    };
    sidebar_width_probe::track_composer_wrapper(identity)
}

pub(super) fn uses_native_collapse_layout(id: &str) -> bool {
    sidebar_width_probe::uses_native_width(id) || (id == "channel-header" && header_cache::available())
}

pub(super) fn collapse_reveal_hovered(surface: &str) -> bool {
    sidebar_width_probe::draw_reveal_hovered(surface)
}

pub(super) fn collapse_width_opacity(id: &str) -> Option<f32> {
    sidebar_width_probe::motion_opacity(id)
}

pub(super) fn patch_account_box(image: &Image, site: usize, target: usize, replacement: usize) -> Result<(), String> {
    let patch = panel_mount::Patch::plan(image, site, target, replacement)?;
    // SAFETY: plan checked the original five-byte direct call and prepared its relay.
    unsafe { patch.apply() }
        .then_some(())
        .ok_or("native account host call patch failed".into())
}

pub(super) unsafe fn is_account_host(div: *const Div) -> bool {
    if div.is_null() {
        return false;
    }
    SURFACE_STYLE.get().is_some_and(|sites| {
        // SAFETY: the caller borrows the input Div up to native boxing.
        let interactivity = unsafe {
            div.cast::<u8>()
                .add(sites.div_field)
                .cast::<*const u8>()
                .read_unaligned()
        };
        !interactivity.is_null()
            && unsafe { with_id(interactivity.add(sites.id_field), |name, _| name == "user-panels-host") }
    })
}
struct Trampoline<F>(std::sync::atomic::AtomicUsize, std::marker::PhantomData<F>);

impl<F: Copy> Trampoline<F> {
    const fn new() -> Self {
        assert!(size_of::<F>() == size_of::<usize>());
        Self(std::sync::atomic::AtomicUsize::new(0), std::marker::PhantomData)
    }

    fn has_trampoline(&self) -> bool {
        self.0.load(Ordering::Acquire) != 0
    }

    unsafe fn original(&self) -> F {
        let address = self.0.load(Ordering::Acquire);
        // SAFETY: the slot holds the installed trampoline with the declared ABI.
        unsafe { std::mem::transmute_copy(&address) }
    }
}

fn string_refs(image: &Image, text: &[u8]) -> Vec<usize> {
    image
        .find(text)
        .into_iter()
        .flat_map(|address| image.lea_refs(address))
        .collect()
}

type Hwnd = usize;
type Draw = unsafe fn(usize, Hwnd, bool) -> Option<isize>;
type Prepaint =
    unsafe extern "C-unwind" fn(*mut u8, *mut u8, usize, usize, *const [f32; 4], usize, usize, usize) -> *mut u8;
type PaintElement = unsafe extern "C-unwind" fn(*mut u8, usize, usize);
type RequestLayout = unsafe extern "C-unwind" fn(*mut u8, usize, usize) -> usize;
type DivLayout = unsafe extern "C-unwind" fn(usize, *const u8, *const *mut u8) -> usize;
type Resolve = unsafe extern "C-unwind" fn(*mut u8, *const u8, usize, usize, usize, usize) -> *mut u8;
static DRAW: Trampoline<Draw> = Trampoline::new();
static REDRAW: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static SURFACE_WINDOW: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static PREPAINT: Trampoline<Prepaint> = Trampoline::new();
static REQUEST_LAYOUT: Trampoline<RequestLayout> = Trampoline::new();
static PAINT_ELEMENT: Trampoline<PaintElement> = Trampoline::new();
static TRANSLATE_PREPAINT: Trampoline<PaintElement> = Trampoline::new();
static RESOLVE: Trampoline<Resolve> = Trampoline::new();
static DIV_LAYOUT: Trampoline<DivLayout> = Trampoline::new();
static SURFACE_STYLE: OnceLock<locate::StyleSites> = OnceLock::new();
static IMAGE: OnceLock<Image> = OnceLock::new();

pub(crate) fn install_surface_styles(image: &Image) -> Result<(), String> {
    if BASICS.get().is_none() {
        super::locate::install(image)?;
    }
    let basics = BASICS.get().ok_or("GPUI builders unavailable")?;
    let sites = locate::surface_style(image, basics)?;
    let resolver = sites.resolver;
    let paint = locate::prepaint(image, basics.into_any).ok_or("GPUI Div prepaint unavailable")?;
    let layout = sites.request_layout.map(|(target, _)| target);
    let paint_element = sites.paint;
    let translation = sites
        .translation
        .as_ref()
        .map(|(entry, _, _)| *entry)
        .map_err(|&error| error);
    IMAGE
        .set(Image::host().ok_or("Phoenix host image unavailable")?)
        .map_err(|_| "host already initialized")?;
    SURFACE_STYLE
        .set(sites)
        .map_err(|_| "surface style already initialized")?;
    // SAFETY: the locators validated both Div function boundaries and their call conventions.
    let mut hooks = vec![
        (resolver, resolve_style as *const () as usize, &RESOLVE.0),
        (paint, prepaint as *const () as usize, &PREPAINT.0),
    ];
    if let Some(layout) = layout {
        hooks.push((layout, request_layout as *const () as usize, &REQUEST_LAYOUT.0));
    }
    unsafe { Hook::install_all(&hooks) }.map_err(|(_, error)| error)?;
    let pictures = super::surface_layers::prepare_children(image).and_then(|()| {
        let sites = SURFACE_STYLE.get().ok_or("surface style unavailable")?;
        let (layout, offset) = sites.request_layout.ok_or("GPUI Drawable<Div> layout unavailable")?;
        let target = locate::div_layout(image, layout, offset - sites.div_field, basics.children)
            .ok_or("GPUI Div layout closure unavailable")?;
        crate::utils::arguments::forwards(image, target, 3)
            .map_err(|error| error.describe("GPUI Div layout closure"))?;
        // SAFETY: the locator matched the call that hands the Div, its children and the App to this closure.
        unsafe { Hook::install(target, div_layout as *const () as usize, &DIV_LAYOUT.0) }.map(std::mem::forget)
    });
    if let Err(error) = pictures {
        crate::log(&format!("surface classes: background images unavailable, {error}"));
    }
    if let Err(error) = header_cache::install(image) {
        crate::log(&format!("CollapsibleUI: {error}"));
    }
    if let Err(error) = sidebar_width_probe::install(image) {
        crate::log(&format!("CollapsibleUI: {error}"));
    }
    if let Err(error) = sidebar_width_probe::install_member_width(image) {
        crate::log(&format!("CollapsibleUI: {error}"));
    }
    if layout.is_some()
        && let Some(sites) = SURFACE_STYLE.get()
        && let Err(error) = super::surface_grid::install(image, &sites.style)
    {
        crate::log(&format!("surface classes: grid templates unavailable, {error}"));
    }
    if let Some(target) = paint_element {
        if let Some(sites) = SURFACE_STYLE.get().filter(|sites| {
            translation.is_ok()
                && sites
                    .translation
                    .as_ref()
                    .is_ok_and(|(_, _, stack)| stack.has_percentage_bounds())
        }) && let Err(error) = super::surface_scene::install_scaling(image, &sites.style)
        {
            crate::log(&format!("surface classes: sprite scaling unavailable, {error}"));
        }
        // SAFETY: the Drawable<Div> vtable and argument audit validated the paint method.
        let hook = unsafe { Hook::install(target, paint_drawable as *const () as usize, &PAINT_ELEMENT.0) };
        if let Err(error) = hook {
            crate::log(&format!("surface classes: paint ancestry unavailable, {error}"));
        }
    } else {
        crate::log("surface classes: Drawable<Div>::paint unavailable");
    }
    match translation {
        Ok(target) => {
            // SAFETY: both the Drawable prepaint ABI and Window's offset stack were verified.
            if let Err(error) =
                unsafe { Hook::install(target, translate_prepaint as *const () as usize, &TRANSLATE_PREPAINT.0) }
            {
                crate::log(&format!("surface classes: translation unavailable, {error}"));
            }
        }
        Err(error) => crate::log(&format!("surface classes: translation unavailable, {error}")),
    }
    super::surface_animation::prepare(image);
    if let Err(error) = surface_input::prepare(image) {
        crate::log(&format!("surface classes: pointer callbacks unavailable, {error}"));
    }
    if let Err(error) = surface_targets::prepare(image) {
        crate::log(&format!(
            "surface classes: descendant pointer targets unavailable, {error}"
        ));
    }
    if let Err(error) = surface_focus::install(image) {
        crate::log(&format!("surface classes: focus callbacks unavailable, {error}"));
    }
    Ok(())
}

pub(crate) fn surface_styles_ready() -> bool {
    RESOLVE.has_trampoline() && PREPAINT.has_trampoline() && DRAW.has_trampoline()
}

pub(crate) fn guild_menu_requested() {
    surface_refs::request_guild_menu(SURFACE_WINDOW.load(Ordering::Acquire));
}

pub(crate) fn redraw_surfaces() {
    request_draw(SURFACE_WINDOW.load(Ordering::Acquire));
}

pub(crate) fn install_draw(image: &Image) -> String {
    let Some(draw) = locate::draw(image) else {
        return "window redraw: GPUI workspace draw unavailable".into();
    };
    // SAFETY: the locator checks the native draw argument and return ABI.
    match unsafe { Hook::install(draw, draw_window as *const () as usize, &DRAW.0) } {
        Ok(_) => "window redraw: ready".into(),
        Err(error) => format!("window redraw: {error}"),
    }
}

pub(crate) fn request_active_draw() -> bool {
    // SAFETY: GetActiveWindow returns this UI thread's active HWND, or zero.
    request_draw(unsafe { window::GetActiveWindow() })
}

fn request_draw(hwnd: Hwnd) -> bool {
    if hwnd == 0 || !DRAW.has_trampoline() {
        return false;
    }
    if REDRAW.swap(hwnd, Ordering::Relaxed) == hwnd {
        return true;
    }
    if window::redraw(hwnd) {
        true
    } else {
        let _ = REDRAW.compare_exchange(hwnd, 0, Ordering::Relaxed, Ordering::Relaxed);
        false
    }
}

unsafe fn draw_window(platform: usize, hwnd: Hwnd, force: bool) -> Option<isize> {
    // SAFETY: the wrapper forwards the live native draw call with its original ABI.
    surface_refs::draw(hwnd, surface_focus::available(), false, || unsafe {
        draw_window_inner(platform, hwnd, force)
    })
}

unsafe fn draw_window_inner(platform: usize, hwnd: Hwnd, force: bool) -> Option<isize> {
    // SAFETY: draw keeps Phoenix's Windows Rust scalar-pair return ABI.
    let original = unsafe { DRAW.original() };
    if hwnd != 0 {
        SURFACE_WINDOW.store(hwnd, Ordering::Release);
    }
    let requested = hwnd != 0
        && REDRAW
            .compare_exchange(hwnd, 0, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok();
    let force = force || requested;
    // SAFETY: the call retains the native draw ABI.
    unsafe { original(platform, hwnd, force) }
}

unsafe extern "C-unwind" fn request_layout(drawable: *mut u8, window: usize, app: usize) -> usize {
    // SAFETY: the verified Drawable vtable points directly to this Win64 layout method.
    let original = unsafe { REQUEST_LAYOUT.original() };
    let identity = SURFACE_STYLE
        .get()
        .and_then(|sites| sites.request_layout)
        .filter(|_| !drawable.is_null())
        .map_or(0, |(_, offset)| {
            // SAFETY: the hooked layout method owns the verified Drawable field.
            unsafe { drawable.add(offset).cast::<usize>().read_unaligned() }
        });
    let _grid = super::surface_grid::enter_layout(identity);
    let _scope = SURFACE_STYLE.get().and_then(|sites| {
        let (_, offset) = sites.request_layout?;
        if drawable.is_null() || !surface_css::needs_ancestry() {
            return None;
        }
        // SAFETY: the layout locator verified this Drawable's live Div Interactivity field.
        unsafe { css_ancestor(drawable, offset, sites, window) }
    });
    unsafe { original(drawable, window, app) }
}

unsafe extern "C-unwind" fn div_layout(window: usize, id: *const u8, captures: *const *mut u8) -> usize {
    if !captures.is_null()
        && let Some(sites) = SURFACE_STYLE.get()
    {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: the closure captures the live Div first and the App fifth, as the locator checked.
            unsafe {
                let div = captures.read();
                if div.is_null() {
                    return;
                }
                let inter = div.add(sites.div_field).cast::<*const u8>().read_unaligned();
                if !inter.is_null()
                    && (surface_css::has_child_rules()
                        || surface_css::has_pictures()
                        || matches!(*inter.add(sites.id_field), 2 | 5))
                {
                    let app = captures.add(4).read() as usize;
                    with_id(inter.add(sites.id_field), |name, key| {
                        if matches!(name, "badge-directory-content" | "badge-detail-scroller") && super::is_ready() {
                            crate::plugin_api::badges::row::append_directory(div.cast(), app, name, key);
                        }
                        if surface_css::has_child_rules()
                            && let Some(field) = super::surface_layers::prepared_children()
                        {
                            super::surface_layers::style_children(
                                div.cast(),
                                sites.div_field,
                                field,
                                inter as usize,
                                app,
                            );
                        }
                        if surface_css::has_pictures() {
                            super::surface_picture::add(div.cast(), sites.div_field, name, app);
                        }
                    });
                }
            }
        }));
    }
    // SAFETY: forward the native arguments unchanged.
    unsafe { DIV_LAYOUT.original()(window, id, captures) }
}

struct PlacementFill {
    slot: *mut std::mem::MaybeUninit<u8>,
    original: [std::mem::MaybeUninit<u8>; 72],
}

impl Drop for PlacementFill {
    fn drop(&mut self) {
        // SAFETY: the native paint or prepaint call still owns this refinement.
        unsafe {
            self.slot
                .copy_from_nonoverlapping(self.original.as_ptr(), self.original.len())
        };
    }
}

unsafe fn placement_fill(sites: &locate::StyleSites, window: usize, identity: usize) -> Option<PlacementFill> {
    // Div can skip background painting before resolving its computed style.
    // Give that check the same fill that SurfaceClasses resolved in prepaint.
    let color = super::surface_scene::placement_fill(window, identity)?;
    let layout = &CONTROLS.get()?.builders.layout;
    if layout.background != sites.refinement_background {
        return None;
    }
    // SAFETY: the host accessor verified the refinement pointer in this live Interactivity.
    let refinement = unsafe {
        (identity as *const u8)
            .add(sites.style_refinement?)
            .cast::<*mut u8>()
            .read_unaligned()
    };
    if refinement.is_null() {
        return None;
    }
    // SAFETY: the native background builder writes this 72-byte refinement field.
    let slot = unsafe { refinement.add(layout.background) }.cast::<std::mem::MaybeUninit<u8>>();
    let mut fill = PlacementFill {
        slot,
        original: [std::mem::MaybeUninit::uninit(); 72],
    };
    unsafe {
        fill.original
            .as_mut_ptr()
            .copy_from_nonoverlapping(slot, fill.original.len())
    };
    super::locate::Style {
        ptr: refinement,
        layout,
    }
    .background(color);
    Some(fill)
}

unsafe extern "C-unwind" fn paint_drawable(drawable: *mut u8, window: usize, app: usize) {
    let _paint = SURFACE_STYLE.get().and_then(|sites| {
        let (_, field) = sites.request_layout?;
        if drawable.is_null() || window == 0 {
            return None;
        }
        // SAFETY: this is the same verified Drawable field used by layout.
        let identity = unsafe { drawable.add(field).cast::<usize>().read_unaligned() };
        unsafe {
            Some((
                super::surface_scene::enter_paint(window, identity),
                placement_fill(sites, window, identity),
            ))
        }
    });
    let _scope = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let sites = SURFACE_STYLE.get()?;
        let (_, offset) = sites.request_layout?;
        if drawable.is_null() || !surface_css::needs_ancestry() {
            return None;
        }
        // SAFETY: paint and layout belong to the same validated Drawable<Div> vtable.
        unsafe { css_ancestor(drawable, offset, sites, window) }
    }))
    .ok()
    .flatten();
    // SAFETY: the installed trampoline is the validated native paint method.
    let original = unsafe { PAINT_ELEMENT.original() };
    // SAFETY: forward the live arguments unchanged.
    unsafe { original(drawable, window, app) };
}

unsafe extern "C-unwind" fn translate_prepaint(drawable: *mut u8, window: usize, app: usize) {
    let _scopes = SURFACE_STYLE.get().and_then(|sites| {
        let (_, field, stack) = sites.translation.as_ref().ok()?;
        let ancestry = (surface_css::needs_ancestry() && !drawable.is_null())
            .then(|| unsafe { css_ancestor(drawable, *field, sites, window) })
            .flatten();
        // SAFETY: the hook checked both live native objects and the vector layout.
        let offset = unsafe {
            stack.for_element(
                drawable,
                window,
                app,
                *field,
                sites.id_field,
                IMAGE.get(),
                sites.pointer_hits.as_ref(),
            )
        };
        let fill = (!drawable.is_null())
            .then(|| unsafe {
                let identity = drawable.add(*field).cast::<usize>().read_unaligned();
                placement_fill(sites, window, identity)
            })
            .flatten();
        Some((ancestry, offset, fill))
    });
    // SAFETY: the hook publishes the validated Drawable::prepaint trampoline.
    let original = unsafe { TRANSLATE_PREPAINT.original() };
    unsafe { original(drawable, window, app) };
}

unsafe fn css_ancestor(
    element: *const u8,
    div_field: usize,
    sites: &locate::StyleSites,
    window: usize,
) -> Option<surface_css::ElementScope> {
    // SAFETY: both offsets were located for the caller's live Drawable or Div.
    let inter = unsafe { element.add(div_field).cast::<*const u8>().read_unaligned() };
    if inter.is_null() {
        return None;
    }
    let div = element.wrapping_add(div_field.checked_sub(sites.div_field)?);
    let drawable = sites
        .request_layout
        .and_then(|(_, offset)| (element as usize + div_field).checked_sub(offset))
        .unwrap_or_default();
    let mut components = Vec::new();
    if surface_css::needs_components()
        && window != 0
        && let Some(field) = sites.components
        && let Some(image) = IMAGE.get()
    {
        // SAFETY: the window push and pop agree on a SmallVec of 32 inline 40-byte ElementIds.
        unsafe {
            let storage = (window as *const u8).add(field);
            let capacity = storage.add(32 * 40).cast::<usize>().read_unaligned();
            let (entries, count) = if capacity <= 32 {
                (storage, capacity)
            } else {
                (
                    storage.cast::<*const u8>().read_unaligned(),
                    storage.add(8).cast::<usize>().read_unaligned(),
                )
            };
            if !entries.is_null() && count <= capacity.min(256) {
                for i in 0..count {
                    let entry = entries.add(i * 40);
                    let text = match entry.read() {
                        2 => entry.add(8),
                        5 => entry.add(16),
                        _ => continue,
                    };
                    if text.read() == crate::api::STATIC_TAG
                        && let Some(name) = super::surface_identity::read_shared_text(&*text.cast(), 512, Some(image))
                        && name.contains("::")
                    {
                        components.push(name);
                    }
                }
            }
        }
    }
    // SAFETY: the parent layout or paint call keeps the Div and its Interactivity alive.
    Some(unsafe {
        with_id(inter.add(sites.id_field), |name, _| {
            surface_css::enter(inter as usize, name, drawable, &components, || {
                super::surface_layers::prepared_children()
                    .map(|field| super::surface_layers::child_positions(div.cast_mut().cast(), field))
                    .unwrap_or_default()
            })
        })
    })
}

unsafe extern "C-unwind" fn prepaint(
    out: *mut u8,
    div: *mut u8,
    global: usize,
    inspector: usize,
    bounds: *const [f32; 4],
    state: usize,
    window: usize,
    app: usize,
) -> *mut u8 {
    // SAFETY: the locator checks this call in Drawable<Div>::prepaint.
    let original = unsafe { PREPAINT.original() };
    let _scope = SURFACE_STYLE.get().and_then(|sites| {
        if div.is_null() || !surface_css::needs_ancestry() {
            return None;
        }
        // SAFETY: this call passes the live Div checked by the prepaint locator.
        unsafe { css_ancestor(div, sites.div_field, sites, window) }
    });
    let mut mount_scope = None;
    let mut focus_scope = None;
    let mut targets = None;
    if surface_refs::collecting()
        && !div.is_null()
        && !bounds.is_null()
        && let Some(sites) = SURFACE_STYLE.get()
    {
        // SAFETY: these are live arguments of the validated Div prepaint call.
        unsafe {
            let inter = div.add(sites.div_field).cast::<*const u8>().read_unaligned();
            if !inter.is_null() {
                with_id(inter.add(sites.id_field), |name, key| {
                    header_cache::observe(name);
                    let overlay = match name {
                        "overlay-dialog" => Some(surface_refs::OverlayKind::Dialog),
                        "search-popout-listbox" => Some(surface_refs::OverlayKind::SearchFilters),
                        _ => None,
                    };
                    if let Some(kind) = overlay {
                        surface_refs::observe_overlay(kind, key, Gpui::rendered_view_id(window as *mut c_void));
                    }
                    let bounds = bounds.read_unaligned();
                    sidebar_width_probe::observe_composer_width(window, inter as usize, bounds[2]);
                    let composer = sidebar_width_probe::observe_composer_bounds(window, inter as usize, bounds);
                    mount_scope = surface_refs::observe(name, key, bounds);
                    let mount = mount_scope.as_ref().map(|scope| scope.element);
                    surface_input::attach(inter.cast_mut(), mount);
                    if let Some((element, surface)) = mount {
                        focus_scope = surface_refs::enter_focus_surface(element, surface);
                    }
                    let target = mount.or_else(|| composer.then(surface_refs::composer_focus_root));
                    targets = surface_refs::enter_target(window, inter as usize, name, key, bounds, target);
                });
            }
        }
    }
    let _mount_scope = mount_scope;
    let _focus_scope = focus_scope;
    let mut paint = || {
        // SAFETY: forward the native arguments and inspect the result only
        // after the original has finished writing it.
        let result = unsafe { original(out, div, global, inspector, bounds, state, window, app) };
        if let Some(scope) = targets.take() {
            scope.finish(unsafe { surface_targets::hitbox(result) });
        }
        result
    };
    paint()
}

unsafe fn with_id<R>(id: *const u8, read: impl FnOnce(&str, Option<u64>) -> R) -> R {
    // SAFETY: the caller supplies the verified ElementId for this callback.
    unsafe { super::surface_identity::with_id(id, IMAGE.get(), read) }
}

unsafe extern "C-unwind" fn resolve_style(
    out: *mut u8,
    inter: *const u8,
    hit: usize,
    state: usize,
    window: usize,
    app: usize,
) -> *mut u8 {
    // SAFETY: the resolver locator verified this refinement's call and output path.
    let original = unsafe { RESOLVE.original() };
    let result = unsafe { original(out, inter, hit, state, window, app) };
    if result != out || out.is_null() || inter.is_null() {
        return result;
    }
    let surfaces_active = crate::plugin_api::surface_classes::active();
    if !surfaces_active {
        return result;
    }
    if let Some(sites) = SURFACE_STYLE.get().filter(|_| surfaces_active) {
        // SAFETY: this live Interactivity supplied the ID and the resolver initialized out.
        unsafe {
            with_id(inter.add(sites.id_field), |name, key| {
                let title_style =
                    matches!(name, "app-title" | "window-controls").then(|| layout_constraints(out, &sites.style));
                let title_motion = title_style.and_then(|(sizes, _)| {
                    let caption_height = match (name, sizes[1]) {
                        ("window-controls", Some(super::surface_style::Length::Pixels(height))) => Some(height),
                        _ => None,
                    };
                    sidebar_width_probe::sample_title_reveal(window, caption_height)
                });
                if name == "user-panels" {
                    // The row's native fill is transparent. Its dock supplies the backing color.
                    sidebar_width_probe::observe_account_dock_fill(window, style::solid_background(out, &sites.style));
                }
                let hovered = window != 0
                    && surface_css::needs_hover()
                    && sites.pointer_hits.as_ref().is_some_and(|hits| {
                        if hit != 0 {
                            hits.is_hovered(window, hit)
                        } else if crate::plugin_api::surface_classes::surface_name(name).is_some() {
                            // Layout can resolve a surface before it has this frame's hitbox.
                            surface_refs::hovered_on_previous_frame(window, name, key, hits.hovered_ids(window))
                        } else {
                            false
                        }
                    });
                let state = surface_css::State {
                    hovered,
                    focus_within: surface_refs::focus_within(window, inter as usize, name, key),
                    ..Default::default()
                };
                surface_refs::render_providers(name);
                surface_css::apply_native(out, &sites.style, window, app, inter as usize, name, key, state);
                if name == "channel-header" {
                    header_cache::apply_motion(out, &sites.style, window);
                }
                if let Some(opacity) = sidebar_width_probe::motion_opacity(name) {
                    if name == "side-panel-members" {
                        for property in ["overflow-x", "overflow-y"] {
                            if let Some(value) = style::parse(property, "hidden") {
                                style::apply(out, &sites.style, property, value);
                            }
                        }
                        if opacity == 0.0
                            && let Some(fill) = style::parse("background-color", "#80848e28")
                        {
                            style::apply(out, &sites.style, "background-color", fill);
                        }
                    } else {
                        style::apply(out, &sites.style, "opacity", style::Value::Scalar(1, opacity));
                    }
                }
                if let Some((progress, height)) = title_motion {
                    let full_width_title = name == "app-title"
                        && title_style.is_some_and(|(sizes, flex)| {
                            matches!(sizes[0], Some(super::surface_style::Length::Fraction(width)) if width == 1.0)
                                && flex[1] == Some(0.0)
                        });
                    if full_width_title || name == "window-controls" {
                        let opacity = progress.clamp(0.0, 1.0);
                        style::apply(out, &sites.style, "opacity", style::Value::Scalar(1, opacity));
                        if progress != 1.0 {
                            if full_width_title {
                                for property in ["height", "min-height", "max-height"] {
                                    style::apply(out, &sites.style, property, style::Value::Scalar(0, height));
                                }
                            } else {
                                // Keep the native overlay mounted through reversals. Its closed
                                // geometry is empty, and its hitboxes follow the same sample.
                                let caption_height = if opacity == 0.0 { 0.0 } else { height };
                                style::apply(out, &sites.style, "max-height", style::Value::Scalar(0, caption_height));
                            }
                            for property in ["overflow-x", "overflow-y"] {
                                if let Some(value) = style::parse(property, "hidden") {
                                    style::apply(out, &sites.style, property, value);
                                }
                            }
                        }
                    }
                } else if name == "window-controls" {
                    let title = crate::plugin_api::surface_classes::data("titleBar");
                    if title.contains_key("data-vc-collapsible-ui-title-bar")
                        && !title.contains_key("data-vc-collapsible-ui-interaction-expanded")
                    {
                        // The caption buttons mount as a separate native overlay.
                        if let Some(value) = style::parse("display", "none") {
                            style::apply(out, &sites.style, "display", value);
                        }
                    }
                }
            });
        }
    }
    // SAFETY: the resolver returned an initialized native Style.
    unsafe { super::surface_scene::observe_style(window, inter as usize, out) };
    result
}

unsafe fn layout_constraints(out: *const u8, fields: &ComputedFields) -> ([Option<Length>; 7], [Option<f32>; 2]) {
    // SAFETY: the resolver initialized these verified fields in the native Style.
    let sizes = fields
        .sizes
        .map(|at| at.and_then(|at| unsafe { Length::read(out.add(at)) }));
    let flex = fields.flex_factors.map(|at| {
        at.and_then(|at| {
            let value = unsafe { out.add(at).cast::<f32>().read_unaligned() };
            value.is_finite().then_some(value)
        })
    });
    (sizes, flex)
}
#[test]
fn locates_the_surface_style_hooks_on_phoenix() {
    let Some((_memory, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_PE") else {
        return;
    };
    let basics = super::locate::basics(&image).expect("native GPUI builders");
    let _controls = super::controls(&image, &basics).expect("native GPUI controls for surface listeners");
    let pointer = surface_input::locate(&image).expect("native pointer listener vectors and growth");
    assert!(pointer.down < pointer.up && pointer.up < pointer.movement && pointer.movement < pointer.exit);
    assert_eq!(
        super::prepare_dismiss(&image, basics.into_any).map(|dismiss| dismiss.0),
        Ok(pointer.up)
    );
    assert_eq!(super::MENU_MOVEMENT.get(), Some(&pointer.movement));
    assert!(
        pointer.window_position_available(),
        "Window::mouse_position unavailable"
    );
    let _targets = surface_targets::locate(&image).expect("native Div hitbox state");
    let _focus = surface_focus::locate(&image).expect("native focus registration and rendered focus");
    let sites = locate::surface_style(&image, &basics).expect("native surface style resolver");
    assert!(sites.components.is_some(), "GPUI component stack unavailable");
    let paint = locate::prepaint(&image, basics.into_any).expect("native surface geometry");
    let (_, _, stack) = sites
        .translation
        .as_ref()
        .unwrap_or_else(|error| panic!("Windows: {error}"));
    assert!(stack.has_percentage_bounds(), "Windows: GPUI layout size unavailable");
    let (layout, _) = sites.request_layout.expect("native surface layout");
    sites
        .pointer_hits
        .as_ref()
        .expect("native hitbox lookup")
        .assert_hit_order();
    let draw = locate::draw(&image).expect("native surface redraw");
    let (layout_entry, interactivity) = sites.request_layout.expect("native surface layout");
    let closure = locate::div_layout(&image, layout_entry, interactivity - sites.div_field, basics.children)
        .expect("native Div layout closure");
    assert!(crate::utils::arguments::forwards(&image, closure, 3).is_ok());
    assert!(![layout_entry, sites.resolver, draw].contains(&closure));
    assert!(sites.paint.is_some(), "Drawable<Div>::paint ancestry hook");
    assert!(style::field("opacity", &sites.style).is_some());
    assert!(style::field("display", &sites.style).is_some());
    assert!(style::field("position", &sites.style).is_some());
    for property in [
        "flex-basis",
        "flex-grow",
        "flex-shrink",
        "row-gap",
        "column-gap",
        "padding-top",
        "padding-bottom",
        "overflow-x",
        "overflow-y",
    ] {
        assert!(
            style::field(property, &sites.style).is_some(),
            "Windows: native {property} unavailable"
        );
    }
    assert_ne!(sites.resolver, draw);
    assert_ne!(sites.resolver, paint);
    assert_ne!(sites.resolver, layout);
}
