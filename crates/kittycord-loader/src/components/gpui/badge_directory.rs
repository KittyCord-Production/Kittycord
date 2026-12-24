use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{BASICS, Div, surface_identity, surface_resolver};
use crate::utils::hook::Hook;
use crate::utils::image::Image;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static SITES: OnceLock<(Image, usize, usize, usize)> = OnceLock::new();

pub(super) fn install(image: &Image) -> Result<(), String> {
    let basics = BASICS.get().ok_or("GPUI builders unavailable")?;
    let (field, _) = surface_resolver::div_style_access(image, basics.style_mut).ok_or("Div style unavailable")?;
    let id = surface_resolver::element_id(image, basics.into_any).ok_or("ElementId unavailable")?;
    let sites = surface_resolver::ancestry(image, basics.into_any, id, field)?;
    let live = Image::host().ok_or("Phoenix image unavailable")?;
    SITES
        .set((live, sites.interactivity, sites.interactivity - field, id))
        .map_err(|_| "layout already installed")?;
    let hook = unsafe { Hook::install(sites.layout, layout as *const () as usize, &ORIGINAL)? };
    std::mem::forget(hook);
    Ok(())
}

unsafe extern "C-unwind" fn layout(drawable: *mut u8, window: usize, app: usize) -> usize {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some(&(ref image, interactivity, div, id)) = SITES.get()
            && !drawable.is_null()
            && super::is_ready()
        {
            unsafe {
                let inter = drawable.add(interactivity).cast::<*const u8>().read_unaligned();
                if !inter.is_null() && matches!(*inter.add(id), 2 | 5) {
                    surface_identity::with_id(inter.add(id), Some(image), |name, key| {
                        if matches!(name, "badge-directory-content" | "badge-detail-scroller") {
                            crate::plugin_api::badges::row::append_directory(
                                drawable.add(div).cast::<Div>(),
                                app,
                                name,
                                key,
                            );
                        }
                    });
                }
            }
        }
    }));
    let original: unsafe extern "C-unwind" fn(*mut u8, usize, usize) -> usize =
        unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    unsafe { original(drawable, window, app) }
}
