use super::surface_hover::PointerHits;
use super::surface_resolver::AncestrySites;
use super::surface_style_layout::ComputedFields;
use crate::utils::image::Image;

struct Sites {
    children: Option<usize>,
    resolver: usize,
    element_id: usize,
    div_interactivity: usize,
    fields: ComputedFields,
    ancestry: Result<AncestrySites, String>,
    pointer_hits: Option<PointerHits>,
    geometry: Result<super::surface_geometry::Sites, String>,
    offset_stack: Result<super::surface_offset::OffsetStack, &'static str>,
    focus: Result<super::surface_native_focus::Sites, String>,
    hits: Option<super::surface_native_hits::Layout>,
    pointer: Result<super::surface_native_input::Sites, String>,
}

fn locate(image: &Image) -> Result<Sites, String> {
    let forwarded = match (image.arm64, image.read(image.base, 4)) {
        (false, Some(b"\x7fELF")) => 6,
        (true, Some(b"\xcf\xfa\xed\xfe")) => {
            // x0–x7 remain arguments. The assembly entry saves x8 separately.
            8
        }
        _ => return Err("expected a Linux x64 or macOS arm64 GPUI image".to_owned()),
    };
    let basics = super::locate::basics(image)?;
    let resolver = super::surface_resolver::locate(image, &basics)?;
    let element_id =
        super::surface_resolver::element_id(image, basics.into_any).ok_or("GPUI ElementId layout unavailable")?;
    let layout = super::locate::Layout::resolve(image)?;
    let fields =
        ComputedFields::locate(image, resolver.refine, &layout).ok_or("GPUI resolved Style layout unavailable")?;
    crate::utils::arguments::forwards(image, resolver.entry, forwarded)
        .map_err(|error| error.describe("GPUI style resolver"))?;
    if image.arm64 {
        let (_, end) = image
            .function_bounds(resolver.entry)
            .ok_or("GPUI resolver body unavailable")?;
        let code = super::locate::decode_arm64(image, resolver.entry, end - resolver.entry)?;
        use crate::utils::arm64::{Addressing, Ins};
        let reload = code
            .iter()
            .take(18)
            .find_map(|&(_, ins)| match ins {
                Ins::MovReg { rd, rm: 8 } => Some(Ins::MovReg { rd: 0, rm: rd }),
                Ins::Store {
                    rt: 8,
                    rn: 31,
                    offset,
                    size: 8,
                    mode: Addressing::Offset,
                    simd: false,
                } => Some(Ins::Load {
                    rt: 0,
                    rn: 31,
                    offset,
                    size: 8,
                    mode: Addressing::Offset,
                    simd: false,
                }),
                _ => None,
            })
            .ok_or("GPUI indirect Style return unavailable")?;
        if !code.windows(4).any(|ops| {
            let [
                (
                    _,
                    Ins::Add {
                        rd: 1,
                        rn: 31,
                        flags: false,
                        ..
                    },
                ),
                (_, out),
                (_, Ins::Mov { rd: 2, imm }),
                (_, Ins::Bl(_)),
            ] = *ops
            else {
                return false;
            };
            out == reload && usize::try_from(imm).is_ok_and(|size| size > fields.opacity + 8)
        }) {
            return Err("GPUI Style return copy unavailable".into());
        }
    }
    let ancestry = super::surface_resolver::ancestry(image, basics.into_any, element_id, resolver.div_interactivity);
    let geometry = ancestry
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|drawable| super::surface_geometry::locate(image, drawable, resolver.div_interactivity));
    let focus = geometry.as_ref().map_err(Clone::clone).and_then(|geometry| {
        let focus = super::surface_native_focus::resolve(image, geometry.draw)?;
        crate::utils::arguments::forwards(image, focus.draw, 2).map_err(|error| error.describe("GPUI frame commit"))?;
        Ok(focus)
    });
    let offset_stack = ancestry
        .as_ref()
        .map_err(|_| "GPUI Div ancestry unavailable")
        .and_then(|drawable| super::surface_offset::OffsetStack::resolve(image, drawable.prepaint));
    Ok(Sites {
        children: super::surface_layers::children_field(image, &basics).ok(),
        offset_stack,
        resolver: resolver.entry,
        element_id,
        div_interactivity: resolver.div_interactivity,
        fields,
        pointer_hits: PointerHits::locate_native(image, resolver.entry),
        ancestry,
        geometry,
        focus,
        hits: super::surface_native_hits::Layout::resolve(image).ok(),
        pointer: super::surface_native_input::Sites::resolve(image),
    })
}

// This path is shared by the installed resolver and the offline image tests.
unsafe fn apply_style(
    sites: &Sites,
    image: Option<&Image>,
    out: *mut u8,
    inter: *const u8,
    window: usize,
    app: usize,
    hovered: bool,
) {
    if out.is_null() || inter.is_null() {
        return;
    }
    // SAFETY: the native resolver returned its initialized Style and still
    // borrows Interactivity. The locator verified both native layouts.
    unsafe {
        super::surface_identity::with_id(inter.add(sites.element_id), image, |name, key| {
            let state = super::surface_css::State {
                hovered,
                focus_within: super::surface_refs::focus_within(window, inter as usize, name, key),
                ..Default::default()
            };
            super::surface_refs::render_providers(name);
            super::surface_css::apply_native(out, &sites.fields, window, app, inter as usize, name, key, state);
        });
    }
}

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
#[cfg_attr(windows, allow(dead_code))]
mod runtime {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::super::{surface_css, surface_refs};
    use super::{Image, Sites};
    use crate::utils::hook::Hook;

    static SITES: OnceLock<Sites> = OnceLock::new();
    static IMAGE: OnceLock<Image> = OnceLock::new();
    static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
    static LAYOUT: AtomicUsize = AtomicUsize::new(0);
    static PREPAINT: AtomicUsize = AtomicUsize::new(0);
    static PAINT: AtomicUsize = AtomicUsize::new(0);
    static DRAW_WINDOW: AtomicUsize = AtomicUsize::new(0);
    static DIV_PREPAINT: AtomicUsize = AtomicUsize::new(0);
    static REGISTER_FOCUS: AtomicUsize = AtomicUsize::new(0);

    pub(crate) fn install(image: &Image) -> Result<(), String> {
        let sites = super::locate(image)?;
        let resolver = sites.resolver;
        if let Err(error) = &sites.offset_stack {
            crate::log(&format!("surface classes: translation unavailable, {error}"));
        }
        crate::log("surface classes: background images unavailable, the Div layout closure is located on Windows only");
        if sites.pointer_hits.is_none() {
            crate::log("surface classes: GPUI pointer hit lookup unavailable");
        }
        let live = Image::host().ok_or("Phoenix host image unavailable")?;
        IMAGE.set(live).map_err(|_| "GPUI image already set")?;
        SITES.set(sites).map_err(|_| "GPUI resolver already set")?;
        let sites = SITES.get().ok_or("GPUI resolver unavailable")?;
        #[cfg(target_arch = "x86_64")]
        let entry = resolve_style as *const () as usize;
        #[cfg(target_arch = "aarch64")]
        let entry = eq_surface_style_entry as *const () as usize;
        // SAFETY: locate verified the resolver and its native ABI.
        // Hook publishes ORIGINAL before redirecting callers.
        let hook = unsafe { Hook::install(resolver, entry, &ORIGINAL)? };
        std::mem::forget(hook);
        match install_ancestry(sites) {
            Ok(()) => {
                if sites
                    .offset_stack
                    .as_ref()
                    .is_ok_and(|stack| stack.has_percentage_bounds())
                    && let Err(error) = super::super::surface_scene::install_scaling(image, &sites.fields)
                {
                    crate::log(&format!("surface classes: sprite scaling unavailable, {error}"));
                }
                if let Err(error) = super::super::surface_grid::install(image, &sites.fields) {
                    crate::log(&format!("surface classes: grid templates unavailable, {error}"));
                }
            }
            Err(error) => crate::log(&format!("surface classes: ancestor selectors unavailable, {error}")),
        }
        match install_geometry(sites) {
            Ok(()) => {
                super::super::surface_animation::prepare(image);
                if let Err(error) = install_pointer(sites) {
                    crate::log(&format!("surface classes: mouse callbacks unavailable, {error}"));
                }
                if let Err(error) = install_focus(sites) {
                    crate::log(&format!("surface classes: focus callbacks unavailable, {error}"));
                }
            }
            Err(error) => crate::log(&format!("surface classes: ref geometry unavailable, {error}")),
        }
        Ok(())
    }

    pub(crate) fn available() -> bool {
        ORIGINAL.load(Ordering::Acquire) != 0
            && DIV_PREPAINT.load(Ordering::Acquire) != 0
            && DRAW_WINDOW.load(Ordering::Acquire) != 0
    }

    fn install_ancestry(sites: &Sites) -> Result<(), String> {
        let ancestry = sites.ancestry.as_ref().map_err(Clone::clone)?;
        let hooks = [
            (ancestry.layout, request_layout as *const () as usize, &LAYOUT),
            (ancestry.prepaint, prepaint as *const () as usize, &PREPAINT),
            (ancestry.paint, paint as *const () as usize, &PAINT),
        ];
        // SAFETY: the installer verified the three Drawable methods and is still in startup.
        unsafe { Hook::install_all(&hooks) }.map_err(|(_, error)| error)
    }

    fn install_geometry(sites: &Sites) -> Result<(), String> {
        let geometry = sites.geometry.as_ref().map_err(Clone::clone)?;
        let draw = sites
            .focus
            .as_ref()
            .map_or((geometry.draw, draw_roots as *const () as usize), |focus| {
                (focus.draw, draw_frame as *const () as usize)
            });
        #[cfg(target_arch = "x86_64")]
        let geometry_entry = div_prepaint as *const () as usize;
        #[cfg(target_arch = "aarch64")]
        let geometry_entry = eq_surface_prepaint_entry as *const () as usize;
        // SAFETY: the locator verified GPUI's draw and Div prepaint calling conventions.
        unsafe {
            Hook::install_all(&[
                (draw.0, draw.1, &DRAW_WINDOW),
                (geometry.prepaint, geometry_entry, &DIV_PREPAINT),
            ])
        }
        .map_err(|(_, error)| error)
    }

    unsafe extern "C-unwind" fn draw_roots(window: usize, app: usize) {
        type Draw = unsafe extern "C-unwind" fn(usize, usize);
        // SAFETY: the trampoline holds the validated GPUI Window::draw method.
        let original: Draw = unsafe { std::mem::transmute(DRAW_WINDOW.load(Ordering::Acquire)) };
        // SAFETY: forward the original live Window and App.
        surface_refs::draw(window, false, false, || unsafe {
            super::super::surface_scene::with_native_draw(window, || {
                super::super::surface_native_hits::transform::with_draw(window, || {
                    super::super::render_with_app(app as *mut _, || original(window, app))
                })
            })
        });
        crate::components::theme_engine::window_drawn();
    }

    fn install_pointer(sites: &'static Sites) -> Result<(), String> {
        if sites.hits.is_none() || sites.focus.is_err() {
            return Err("GPUI rendered hitbox tracking unavailable".into());
        }
        let pointer = sites.pointer.as_ref().map_err(Clone::clone)?;
        let hit_query = sites
            .pointer_hits
            .as_ref()
            .ok_or("GPUI pointer hit lookup unavailable")?;
        super::super::surface_native_input::install(pointer, hit_query)
    }

    fn install_focus(sites: &Sites) -> Result<(), String> {
        let focus = sites.focus.as_ref().map_err(Clone::clone)?;
        // SAFETY: the locator verified the native registration and its handle argument.
        let hook = unsafe {
            Hook::install(
                focus.registration,
                if focus.tree_offset.is_some() {
                    register_tree_focus as *const () as usize
                } else {
                    register_focus as *const () as usize
                },
                &REGISTER_FOCUS,
            )?
        };
        std::mem::forget(hook);
        Ok(())
    }

    unsafe extern "C-unwind" fn draw_frame(window: usize, app: usize) -> usize {
        type Draw = unsafe extern "C-unwind" fn(usize, usize) -> usize;
        // SAFETY: the trampoline holds GPUI's verified frame commit and arena-token return.
        let original: Draw = unsafe { std::mem::transmute(DRAW_WINDOW.load(Ordering::Acquire)) };
        let hits = SITES.get().and_then(|sites| sites.hits.as_ref());
        surface_refs::draw(
            window,
            REGISTER_FOCUS.load(Ordering::Acquire) != 0,
            hits.is_some(),
            || {
                let tracks_focus = surface_refs::begin_focus(window);
                let tracks_targets = hits.is_some() && surface_refs::begin_target_frame(window);
                // SAFETY: the original receives the same live Window and App.
                let token = unsafe {
                    super::super::surface_scene::with_native_draw(window, || {
                        super::super::surface_native_hits::transform::with_draw(window, || {
                            super::super::render_with_app(app as *mut _, || original(window, app))
                        })
                    })
                };
                crate::components::theme_engine::window_drawn();
                if let Some(hits) = hits.filter(|_| tracks_targets) {
                    // SAFETY: the current draw owns the rendered GPUI frame.
                    if let Some(ids) = unsafe { hits.live_ids(window) } {
                        surface_refs::preserve_targets(ids.map(|id| (id, None)));
                    }
                }
                if tracks_focus && let Some(sites) = SITES.get().and_then(|sites| sites.focus.as_ref().ok()) {
                    // SAFETY: GPUI's draw just committed its frame and still owns Window.
                    surface_refs::finish_focus(unsafe { sites.rendered_focus(window) });
                }
                token
            },
        )
    }

    unsafe extern "C-unwind" fn register_tree_focus(tree: usize, generation: u32, key: u32) {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            if let Some(offset) = SITES.get().and_then(|sites| sites.focus.as_ref().ok()?.tree_offset)
                && let Some(window) = tree.checked_sub(offset)
                && surface_refs::collecting_focus(window)
            {
                surface_refs::register_focus([generation, key]);
            }
        }));
        // SAFETY: the verified tree method takes the two focus words in separate registers.
        unsafe {
            let original: unsafe extern "C-unwind" fn(usize, u32, u32) =
                std::mem::transmute(REGISTER_FOCUS.load(Ordering::Acquire));
            original(tree, generation, key);
        }
    }

    unsafe extern "C-unwind" fn register_focus(window: usize, handle: *const [u32; 2], app: usize) {
        type Register = unsafe extern "C-unwind" fn(usize, *const [u32; 2], usize);
        if !handle.is_null() && surface_refs::collecting_focus(window) {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                // SAFETY: registration reads the live handle's two-word key before invoking GPUI.
                surface_refs::register_focus(unsafe { handle.read_unaligned() });
            }));
        }
        // SAFETY: the installer published the verified registration trampoline.
        let original: Register = unsafe { std::mem::transmute(REGISTER_FOCUS.load(Ordering::Acquire)) };
        // SAFETY: forward the same native arguments.
        unsafe { original(window, handle, app) };
    }

    type BoundsScope = (
        Option<surface_refs::MountScope>,
        Option<surface_refs::FocusScope>,
        Option<surface_refs::TargetScope>,
    );

    unsafe fn observe_bounds(div: *const u8, bounds: *const [f32; 4], window: usize) -> Option<BoundsScope> {
        if div.is_null() || bounds.is_null() || !surface_refs::collecting() {
            return None;
        }
        let sites = SITES.get()?;
        let geometry = sites.geometry.as_ref().ok()?;
        catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: the native call borrows the Div and its rendered bounds for this phase.
            unsafe {
                let inter = div.add(geometry.div_field).cast::<*const u8>().read_unaligned();
                if inter.is_null() {
                    return None;
                }
                let bounds = bounds.read_unaligned();
                super::super::surface_identity::with_id(inter.add(sites.element_id), IMAGE.get(), |id, key| {
                    let mount = surface_refs::observe(id, key, bounds);
                    let mounted = mount.as_ref().map(|scope| scope.element);
                    super::super::surface_native_input::attach(inter.cast_mut(), mounted);
                    let focus = mounted.and_then(|(id, surface)| surface_refs::enter_focus_surface(id, surface));
                    let target = surface_refs::enter_target(window, inter as usize, id, key, bounds, mounted);
                    Some((mount, focus, target))
                })
            }
        }))
        .ok()
        .flatten()
    }

    unsafe fn finish_bounds(scope: Option<BoundsScope>, result: *const u8) {
        if let Some((_mount, _focus, Some(target))) = scope {
            // SAFETY: native Div prepaint has initialized the result for paint.
            target.finish(
                SITES
                    .get()
                    .and_then(|sites| sites.hits.as_ref())
                    .and_then(|hits| unsafe { hits.hitbox(result) }),
            );
        }
    }

    #[cfg(target_arch = "x86_64")]
    unsafe extern "C-unwind" fn div_prepaint(
        out: *mut u8,
        div: *const u8,
        global: usize,
        inspector: usize,
        bounds: *const [f32; 4],
        state: usize,
        window: usize,
        app: usize,
    ) -> *mut u8 {
        type Prepaint = unsafe extern "C-unwind" fn(
            *mut u8,
            *const u8,
            usize,
            usize,
            *const [f32; 4],
            usize,
            usize,
            usize,
        ) -> *mut u8;
        // SAFETY: the verified caller transfers the bounds by reference.
        let scope = unsafe { observe_bounds(div, bounds, window) };
        // SAFETY: the atomic contains the validated native prepaint trampoline.
        let original: Prepaint = unsafe { std::mem::transmute(DIV_PREPAINT.load(Ordering::Acquire)) };
        // SAFETY: forward each live argument and the native output storage.
        let result = unsafe { original(out, div, global, inspector, bounds, state, window, app) };
        unsafe { finish_bounds(scope, out) };
        result
    }

    #[cfg(target_arch = "aarch64")]
    unsafe extern "C-unwind" fn div_prepaint_arm64(
        div: *const u8,
        global: usize,
        inspector: usize,
        bounds: *const [f32; 4],
        state: usize,
        window: usize,
        app: usize,
        x7: usize,
        out: *mut u8,
    ) -> crate::utils::arm64::Pair {
        // SAFETY: the verified caller transfers the bounds by reference.
        let scope = unsafe { observe_bounds(div, bounds, window) };
        let original = DIV_PREPAINT.load(Ordering::Acquire);
        // SAFETY: the assembly entry preserved the native inputs and indirect return storage.
        let result = unsafe {
            crate::utils::arm64::call_sret(
                original,
                out,
                [div as usize, global, inspector, bounds as usize, state, window, app, x7],
            )
        };
        unsafe { finish_bounds(scope, out) };
        result
    }

    unsafe fn ancestry_scope(drawable: *mut u8, layout_app: Option<usize>) -> Option<surface_css::ElementScope> {
        let track = surface_css::needs_ancestry();
        if drawable.is_null() || (layout_app.is_none() && !track) {
            return None;
        }
        let sites = SITES.get()?;
        let ancestry = sites.ancestry.as_ref().ok()?;
        catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: each caller owns this live Drawable<Div>. Both phases
            // agreed on the field and use this ElementId before calling Div.
            unsafe {
                let inter = drawable
                    .add(ancestry.interactivity)
                    .cast::<*const u8>()
                    .read_unaligned();
                if inter.is_null() {
                    return None;
                }
                let id = inter.add(sites.element_id);
                if !track && !matches!(id.read(), 2 | 5) {
                    return None;
                }
                super::super::surface_identity::with_id(id, IMAGE.get(), |id, key| {
                    if matches!(id, "badge-directory-content" | "badge-detail-scroller")
                        && let Some(app) = layout_app
                        && super::super::is_ready()
                    {
                        let div = drawable.add(ancestry.interactivity - sites.div_interactivity);
                        crate::plugin_api::badges::row::append_directory(div.cast(), app, id, key);
                    }
                    let scope = track.then(|| {
                        surface_css::enter(inter as usize, id, drawable as usize, &[], || {
                            sites
                                .children
                                .map(|field| {
                                    let div = drawable.add(ancestry.interactivity - sites.div_interactivity);
                                    super::super::surface_layers::child_positions(div.cast(), field)
                                })
                                .unwrap_or_default()
                        })
                    });
                    if surface_css::has_child_rules()
                        && let (Some(app), Some(field)) = (layout_app, sites.children)
                    {
                        let div = drawable.add(ancestry.interactivity - sites.div_interactivity);
                        super::super::surface_layers::style_children(
                            div.cast(),
                            sites.div_interactivity,
                            field,
                            inter as usize,
                            app,
                        );
                    }
                    scope
                })
            }
        }))
        .ok()
        .flatten()
    }

    unsafe extern "C-unwind" fn request_layout(drawable: *mut u8, window: usize, app: usize) -> usize {
        type Layout = unsafe extern "C-unwind" fn(*mut u8, usize, usize) -> usize;
        let identity = SITES
            .get()
            .and_then(|sites| sites.ancestry.as_ref().ok())
            .filter(|_| !drawable.is_null())
            .map_or(0, |ancestry| {
                // SAFETY: this native layout method owns the verified Drawable field.
                unsafe { drawable.add(ancestry.interactivity).cast::<usize>().read_unaligned() }
            });
        let _grid = super::super::surface_grid::enter_layout(identity);
        // SAFETY: the hooked native method received a live Drawable<Div>.
        let _scope = unsafe { ancestry_scope(drawable, Some(app)) };
        // SAFETY: the validated Drawable layout method returns its native LayoutId.
        let original: Layout = unsafe { std::mem::transmute(LAYOUT.load(Ordering::Acquire)) };
        // SAFETY: these unchanged arguments belong to the native call.
        unsafe { original(drawable, window, app) }
    }

    type DrawPhase = unsafe extern "C-unwind" fn(*mut u8, usize, usize);

    unsafe extern "C-unwind" fn prepaint(drawable: *mut u8, window: usize, app: usize) {
        // SAFETY: the hooked native method received a live Drawable<Div>.
        let _scope = unsafe { ancestry_scope(drawable, None) };
        let _offset = SITES.get().and_then(|sites| {
            let stack = sites.offset_stack.as_ref().ok()?;
            let ancestry = sites.ancestry.as_ref().ok()?;
            // SAFETY: both the Drawable and the Window belong to this native prepaint.
            unsafe {
                stack.for_element(
                    drawable,
                    window,
                    app,
                    ancestry.interactivity,
                    sites.element_id,
                    IMAGE.get(),
                    sites.pointer_hits.as_ref(),
                )
            }
        });
        // SAFETY: the trampoline is the verified Drawable prepaint method.
        let original: DrawPhase = unsafe { std::mem::transmute(PREPAINT.load(Ordering::Acquire)) };
        // SAFETY: these unchanged arguments belong to the native call.
        unsafe { original(drawable, window, app) };
    }

    unsafe extern "C-unwind" fn paint(drawable: *mut u8, window: usize, app: usize) {
        let _paint = SITES.get().and_then(|sites| {
            let ancestry = sites.ancestry.as_ref().ok()?;
            if drawable.is_null() || window == 0 {
                return None;
            }
            // SAFETY: the Drawable vtable verifies this offset and owns Window throughout paint.
            let identity = unsafe { drawable.add(ancestry.interactivity).cast::<usize>().read_unaligned() };
            unsafe { super::super::surface_scene::enter_paint(window, identity) }
        });
        // SAFETY: the hooked native method received a live Drawable<Div>.
        let _scope = unsafe { ancestry_scope(drawable, None) };
        // SAFETY: the trampoline is the verified Drawable paint method.
        let original: DrawPhase = unsafe { std::mem::transmute(PAINT.load(Ordering::Acquire)) };
        // SAFETY: these unchanged arguments belong to the native call.
        unsafe { original(drawable, window, app) };
    }

    pub(crate) fn redraw() {
        if ORIGINAL.load(Ordering::Acquire) != 0 {
            let _ = crate::plugin_api::notifications::on_app(super::super::Gpui::notify_current_view);
        }
    }

    #[cfg(target_arch = "x86_64")]
    unsafe extern "C-unwind" fn resolve_style(
        out: *mut u8,
        inter: *const u8,
        hit: usize,
        state: usize,
        window: usize,
        app: usize,
    ) -> *mut u8 {
        type Resolver = unsafe extern "C-unwind" fn(*mut u8, *const u8, usize, usize, usize, usize) -> *mut u8;
        // SAFETY: the installer publishes the verified native trampoline first.
        let original: Resolver = unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
        // SAFETY: forward the arguments unchanged under the native SysV ABI.
        let result = unsafe { original(out, inter, hit, state, window, app) };
        if result == out {
            // SAFETY: GPUI still owns both arguments and initialized out.
            unsafe { apply_result(out, inter, window, hit, app) };
        }
        result
    }

    // AAPCS64 passes the Style return buffer in x8. Save it as the ninth
    // argument while forwarding x0–x7. The frame describes the saved LR for
    // unwinding through the original native call.
    #[cfg(target_arch = "aarch64")]
    macro_rules! sret_entry {
        ($entry:literal, $callback:ident) => {
    core::arch::global_asm!(
        concat!(".globl ", $entry),
        ".p2align 2",
        concat!($entry, ":"),
        ".cfi_startproc",
        "stp x29, x30, [sp, #-16]!",
        ".cfi_def_cfa_offset 16",
        ".cfi_offset x29, -16",
        ".cfi_offset x30, -8",
        "mov x29, sp",
        ".cfi_def_cfa_register x29",
        "sub sp, sp, #16",
        "str x8, [sp]",
        "bl {resolve}",
        "add sp, sp, #16",
        "ldp x29, x30, [sp], #16",
        ".cfi_def_cfa sp, 0",
        ".cfi_restore x29",
        ".cfi_restore x30",
        "ret",
        ".cfi_endproc",
        resolve = sym $callback,
    );

        };
    }

    #[cfg(target_arch = "aarch64")]
    sret_entry!("_eq_surface_style_entry", resolve_style_arm64);
    #[cfg(target_arch = "aarch64")]
    sret_entry!("_eq_surface_prepaint_entry", div_prepaint_arm64);

    #[cfg(target_arch = "aarch64")]
    unsafe extern "C" {
        fn eq_surface_style_entry();
        fn eq_surface_prepaint_entry();
    }

    #[cfg(target_arch = "aarch64")]
    unsafe extern "C-unwind" fn resolve_style_arm64(
        inter: *const u8,
        hit: usize,
        state: usize,
        window: usize,
        app: usize,
        x5: usize,
        x6: usize,
        x7: usize,
        out: *mut u8,
    ) -> crate::utils::arm64::Pair {
        let original = ORIGINAL.load(Ordering::Acquire);
        // SAFETY: the entry preserved all argument registers and the host
        // return buffer. The locator confirmed the Style copy to that buffer.
        let result = unsafe {
            crate::utils::arm64::call_sret(original, out, [inter as usize, hit, state, window, app, x5, x6, x7])
        };
        // SAFETY: the original Style resolver initialized out on return.
        unsafe { apply_result(out, inter, window, hit, app) };
        result
    }

    unsafe fn apply_result(out: *mut u8, inter: *const u8, window: usize, hit: usize, app: usize) {
        if !crate::plugin_api::surface_classes::active() {
            return;
        }
        if let Some(sites) = SITES.get() {
            // Keep Equicord panics inside the detour. The native call itself
            // retains its own unwind behavior.
            let _ = catch_unwind(AssertUnwindSafe(|| {
                // SAFETY: the native call still owns the live Window and optional Hitbox.
                let hovered = surface_css::needs_hover()
                    && sites
                        .pointer_hits
                        .as_ref()
                        .is_some_and(|hits| unsafe { hits.is_hovered(window, hit) });
                // SAFETY: the caller owns the initialized Style and live Interactivity.
                unsafe {
                    super::apply_style(sites, IMAGE.get(), out, inter, window, app, hovered);
                    super::super::surface_scene::observe_style(window, inter as usize, out);
                }
            }));
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use runtime::{available, install, redraw};

#[test]
fn linux_surface_inline_styles_follow_the_canary_native_layout() {
    assert_provider_styles("KITTYCORD_TEST_ELF", "sidebar", "TestLinuxSurfaceInline");
}

#[test]
fn macos_surface_inline_styles_follow_the_canary_native_layout() {
    assert_provider_styles("KITTYCORD_TEST_MACHO", "userArea", "TestMacSurfaceInline");
}

#[cfg(test)]
fn assert_provider_styles(variable: &str, surface: &str, owner: &str) {
    use crate::plugin_api::surface_classes::{data, native_id, publish, release};

    let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
        return;
    };
    let sites = locate(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
    assert_ne!(sites.resolver, 0);
    sites
        .pointer_hits
        .as_ref()
        .unwrap_or_else(|| panic!("{variable}: native pointer hit lookup unavailable"))
        .assert_hit_order();
    let ancestry = sites
        .ancestry
        .as_ref()
        .unwrap_or_else(|error| panic!("{variable}: {error}"));
    assert_ne!(ancestry.layout, ancestry.paint);
    assert_ne!(ancestry.prepaint, ancestry.paint);
    let div_prepaint = sites
        .geometry
        .as_ref()
        .unwrap_or_else(|error| panic!("{variable}: {error}"));
    assert_ne!(div_prepaint.prepaint, ancestry.prepaint);
    let focus = super::surface_native_focus::resolve(&image, div_prepaint.draw)
        .unwrap_or_else(|error| panic!("{variable}: {error}"));
    assert_ne!(focus.draw, div_prepaint.draw);
    assert_ne!(focus.registration, focus.draw);
    focus.assert_rendered_state();
    let validated = sites
        .focus
        .as_ref()
        .unwrap_or_else(|error| panic!("{variable}: {error}"));
    assert_eq!(validated.registration, focus.registration);
    assert_ne!(div_prepaint.draw, div_prepaint.prepaint);
    super::surface_native_hits::Layout::resolve(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
    let stack = sites
        .offset_stack
        .as_ref()
        .unwrap_or_else(|error| panic!("{variable}: {error}"));
    assert!(
        stack.has_percentage_bounds(),
        "{variable}: GPUI layout size unavailable"
    );
    let pointer = sites
        .pointer
        .as_ref()
        .unwrap_or_else(|error| panic!("{variable}: {error}"));
    let listeners = &pointer.listeners;
    assert!(listeners.down < listeners.up && listeners.up < listeners.movement && listeners.movement < listeners.exit);
    assert!(image.function_start(listeners.grow).is_some());
    let control = &pointer.event.control;
    assert_ne!(control.prevent, control.propagate);
    assert!(image.function_start(control.entry).is_some());

    let display = sites.fields.display.expect("resolved display");
    let left = sites.fields.inset[3].expect("resolved left inset");
    let mut style = [0u8; 1024];
    let weight = image.arm64.then(|| {
        assert!(sites.fields.foreground.is_some(), "resolved foreground");
        assert!(sites.fields.font_size.is_some(), "resolved font size");
        let field = sites.fields.font_weight.expect("resolved font weight");
        assert!(field + 8 <= style.len());
        field
    });
    let mut interactivity = vec![0; sites.element_id + 32];
    let id = &mut interactivity[sites.element_id..];
    id[0] = 2;
    let name = native_id(surface).unwrap();
    id[8] = name.len() as u8;
    id[9..9 + name.len()].copy_from_slice(name.as_bytes());
    for (provider, value) in [(1, "-2px"), (2, "8px")] {
        let mut props = serde_json::json!({
            "style": {
                "display": "grid",
                "inset": "4px",
                "left": value,
                "flex": "2 3 var(--basis)",
                "overflow": "hidden visible",
                "--basis": "12px",
                "gap": "5px 9px",
                "paddingBlock": "6px 7px",
            },
            "data-native-inline": value
        });
        if weight.is_some() {
            props["style"]["fontWeight"] = serde_json::json!(700);
        }
        publish(owner, surface, provider, &props.to_string()).unwrap();
    }
    assert_eq!(data(surface)["data-native-inline"], "8px");
    assert!(left + 8 <= style.len());
    // SAFETY: the test creates the verified inline ElementId representation and
    // bounds the native style field used by the provider.
    unsafe {
        apply_style(
            &sites,
            Some(&image),
            style.as_mut_ptr(),
            interactivity.as_ptr(),
            0,
            0,
            false,
        )
    };
    release(owner);
    for (name, expected) in [
        ("right", 4.0),
        ("flex-basis", 12.0),
        ("row-gap", 5.0),
        ("column-gap", 9.0),
        ("padding-top", 6.0),
        ("padding-bottom", 7.0),
    ] {
        let field = super::surface_style::field(name, &sites.fields)
            .unwrap_or_else(|| panic!("{variable}: native {name} unavailable"));
        assert_eq!(
            u32::from_le_bytes(style[field..field + 4].try_into().unwrap()),
            0,
            "{name}"
        );
        assert_eq!(
            f32::from_le_bytes(style[field + 4..field + 8].try_into().unwrap()),
            expected,
            "{name}"
        );
    }
    for (name, expected) in [("flex-grow", 2.0), ("flex-shrink", 3.0)] {
        let field = super::surface_style::field(name, &sites.fields)
            .unwrap_or_else(|| panic!("{variable}: native {name} unavailable"));
        assert_eq!(
            f32::from_le_bytes(style[field..field + 4].try_into().unwrap()),
            expected,
            "{name}"
        );
    }
    for (name, expected) in [("overflow-x", 2), ("overflow-y", 0)] {
        let field = super::surface_style::field(name, &sites.fields)
            .unwrap_or_else(|| panic!("{variable}: native {name} unavailable"));
        assert_eq!(style[field], expected, "{name}");
    }
    assert_eq!(style[display], 2);
    assert_eq!(u32::from_le_bytes(style[left..left + 4].try_into().unwrap()), 0);
    assert_eq!(f32::from_le_bytes(style[left + 4..left + 8].try_into().unwrap()), 8.0);
    if let Some(weight) = weight {
        assert_eq!(u32::from_le_bytes(style[weight..weight + 4].try_into().unwrap()), 1);
        assert_eq!(
            f32::from_le_bytes(style[weight + 4..weight + 8].try_into().unwrap()),
            700.0
        );
    }
}
