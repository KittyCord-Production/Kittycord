#[cfg(target_arch = "x86_64")]
use std::cell::Cell;
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::{functions_referencing, unique_caller};
use crate::api::settings_model;
use crate::utils::flow::{self, Value};
use crate::utils::hook::Hook;
use crate::utils::image::Image;

static GIF_LOAD_FAVS_TRAMP: AtomicUsize = AtomicUsize::new(0);
static GIF_PICKER_NEW_START: AtomicUsize = AtomicUsize::new(0);
static GIF_PICKER_NEW_END: AtomicUsize = AtomicUsize::new(0);
static GIF_PICKER_MODE_OFF: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_arch = "x86_64")]
static GIF_PICKER_NEW_TRAMP: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, Copy)]
pub struct BetterGifPickerTargets {
    pub load_favorites: usize,
    pub gif_picker_new_start: usize,
    pub gif_picker_new_end: usize,
    pub mode_off: usize,
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn hookable(image: &Image, targets: &BetterGifPickerTargets) -> Result<(), String> {
    if image.arm64 {
        return Ok(());
    }
    crate::utils::arguments::forwards(image, targets.gif_picker_new_start, 5)
        .and(crate::utils::arguments::forwards(image, targets.load_favorites, 4))
        .map_err(|refusal| refusal.describe("BetterGifPicker: hook target"))
}

pub fn locate_better_gif_picker(image: &Image) -> Result<BetterGifPickerTargets, String> {
    let fav_cl = functions_referencing(
        image,
        b"discord_desktop_expressions::chat::gif_picker::GifPicker::load_favorites::{{closure}}",
    );
    if fav_cl.len() != 1 {
        return Err(format!(
            "GifPicker::load_favorites closure not unique ({} matches)",
            fav_cl.len()
        ));
    }
    let fav_spawn = unique_caller(image, *fav_cl.iter().next().unwrap(), "load_favorites spawn")?;
    let load_favorites = unique_caller(image, fav_spawn, "GifPicker::load_favorites")?;

    let fp_cl = functions_referencing(
        image,
        b"discord_desktop_expressions::chat::gif_picker::GifPicker::fetch_front_page::{{closure}}",
    );
    if fp_cl.len() != 1 {
        return Err(format!(
            "GifPicker::fetch_front_page closure not unique ({} matches)",
            fp_cl.len()
        ));
    }
    let fp_spawn = unique_caller(image, *fp_cl.iter().next().unwrap(), "fetch_front_page spawn")?;
    let gif_picker_new = unique_caller(image, fp_spawn, "GifPicker::new")?;
    let Some((gif_picker_new_start, gif_picker_new_end)) = image.function_bounds(gif_picker_new) else {
        return Err("GifPicker::new missing bounds".to_owned());
    };

    // Dynamically recover the `GifPicker` view-mode field offset (`+0x30c`) from
    // `on_search_changed` (a caller of `load_favorites` checking `self.mode == 4` Favorites).
    let mut mode_offs = Vec::new();
    for site in image.call_refs(load_favorites) {
        let Some((cs, ce)) = image.function_bounds(site) else {
            continue;
        };
        if cs == gif_picker_new_start || ce - cs <= 0x20 {
            continue;
        }
        flow::walk::<()>(image, cs, ce, |insn, state| {
            if let Some(test) = state.test(insn)
                && test.rhs == Value::Constant(4)
                && !test.and
                && let Value::Loaded { offset, size: 1, .. } = test.lhs
                && (0x100..=0x800).contains(&offset)
            {
                mode_offs.push(offset as usize);
            }
            ControlFlow::Continue(())
        });
    }
    mode_offs.sort_unstable();
    mode_offs.dedup();
    let [mode_off] = mode_offs[..] else {
        return Err(format!("GifPicker mode_off not unique ({} matches)", mode_offs.len()));
    };

    Ok(BetterGifPickerTargets {
        load_favorites,
        gif_picker_new_start,
        gif_picker_new_end,
        mode_off,
    })
}

/// # Safety
/// The caller supplies a live, exclusively borrowed GifPicker and its located mode field.
pub(crate) unsafe fn set_favorites_mode(view: *mut u8, mode_offset: usize) {
    // SAFETY: the caller validated the view and mode field. The pair matches select_favorites.
    unsafe {
        view.add(mode_offset).write(4);
        view.add(mode_offset + 1).write(1);
    }
}

#[unsafe(no_mangle)]
extern "C" fn eq_gif_load_favs_detour(
    this: *mut u8,
    query: *mut c_void,
    mut track_viewed: u8,
    cx: *mut c_void,
    caller_lr: usize,
) {
    let new_s = GIF_PICKER_NEW_START.load(Ordering::Relaxed);
    let new_e = GIF_PICKER_NEW_END.load(Ordering::Relaxed);
    let mode_off = GIF_PICKER_MODE_OFF.load(Ordering::Relaxed);
    if !this.is_null()
        && mode_off != 0
        && track_viewed == 0
        && caller_lr >= new_s
        && caller_lr < new_e
        && settings_model::get_or("plugins.BetterGifPicker.enabled", false)
    {
        // SAFETY: `this` is a live `&mut GifPicker` inside `GifPicker::new`,
        // `mode_off` was dynamically decoded from `GifPicker::on_search_changed`,
        // and `[4, 1]` matches `GifPicker::select_favorites` (`Favorites` + active flag).
        unsafe { set_favorites_mode(this, mode_off) };
        track_viewed = 1;
    }
    let orig = GIF_LOAD_FAVS_TRAMP.load(Ordering::Acquire);
    let f: extern "C" fn(*mut u8, *mut c_void, u8, *mut c_void) = unsafe { std::mem::transmute(orig) };
    f(this, query, track_viewed, cx);
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_gif_load_favs_entry();
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {eq_gif_load_favs_entry}",
    ".p2align 2",
    "{eq_gif_load_favs_entry}:",
    "    mov x4, x30",
    "    b {eq_gif_load_favs_detour}",
    eq_gif_load_favs_entry = sym eq_gif_load_favs_entry,
    eq_gif_load_favs_detour = sym eq_gif_load_favs_detour,
);

#[cfg(target_arch = "x86_64")]
thread_local! {
    static IN_GIF_PICKER_NEW: Cell<bool> = const { Cell::new(false) };
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn gif_picker_new_detour(a: usize, b: usize, c: usize, d: usize, e: usize) -> usize {
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(usize, usize, usize, usize, usize) -> usize =
        unsafe { std::mem::transmute(GIF_PICKER_NEW_TRAMP.load(Ordering::Acquire)) };
    IN_GIF_PICKER_NEW.set(true);
    let out = original(a, b, c, d, e);
    IN_GIF_PICKER_NEW.set(false);
    out
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn gif_load_favs_detour(this: *mut u8, query: *mut c_void, track_viewed: u8, cx: *mut c_void) {
    let caller = if IN_GIF_PICKER_NEW.get() {
        GIF_PICKER_NEW_START.load(Ordering::Relaxed)
    } else {
        0
    };
    eq_gif_load_favs_detour(this, query, track_viewed, cx, caller);
}

#[cfg(target_arch = "aarch64")]
pub fn install(image: &Image) -> String {
    match locate_better_gif_picker(image) {
        Ok(targets) => {
            GIF_PICKER_NEW_START.store(targets.gif_picker_new_start, Ordering::Release);
            GIF_PICKER_NEW_END.store(targets.gif_picker_new_end, Ordering::Release);
            GIF_PICKER_MODE_OFF.store(targets.mode_off, Ordering::Release);
            match unsafe {
                Hook::install(
                    targets.load_favorites,
                    eq_gif_load_favs_entry as *const () as usize,
                    &GIF_LOAD_FAVS_TRAMP,
                )
            } {
                Ok(h) => {
                    std::mem::forget(h);
                    format!(
                        "BetterGifPicker: hooked load_favorites at {:#x} (new={:#x}..{:#x}, mode=+{:#x})",
                        targets.load_favorites - image.base,
                        targets.gif_picker_new_start - image.base,
                        targets.gif_picker_new_end - image.base,
                        targets.mode_off,
                    )
                }
                Err(e) => format!("BetterGifPicker: hook failed: {e}"),
            }
        }
        Err(e) => format!("BetterGifPicker: {e}"),
    }
}

#[cfg(target_arch = "x86_64")]
pub fn install(image: &Image) -> String {
    match locate_better_gif_picker(image) {
        Ok(t) => match hookable(image, &t) {
            Ok(()) => {
                GIF_PICKER_NEW_START.store(t.gif_picker_new_start, Ordering::Release);
                GIF_PICKER_NEW_END.store(t.gif_picker_new_end, Ordering::Release);
                GIF_PICKER_MODE_OFF.store(t.mode_off, Ordering::Release);
                // SAFETY: both were found from their spawned closures, the detours forward every argument.
                match unsafe {
                    Hook::install_all(&[
                        (
                            t.gif_picker_new_start,
                            gif_picker_new_detour as *const () as usize,
                            &GIF_PICKER_NEW_TRAMP,
                        ),
                        (
                            t.load_favorites,
                            gif_load_favs_detour as *const () as usize,
                            &GIF_LOAD_FAVS_TRAMP,
                        ),
                    ])
                } {
                    Ok(()) => format!(
                        "BetterGifPicker: hooked load_favorites at {:#x} and new at {:#x} (mode=+{:#x})",
                        t.load_favorites - image.base,
                        t.gif_picker_new_start - image.base,
                        t.mode_off,
                    ),
                    Err((idx, e)) => format!("BetterGifPicker: hook {idx} failed: {e}"),
                }
            }
            Err(refusal) => refusal,
        },
        Err(e) => format!("BetterGifPicker: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_x86_sites() {
        use crate::utils::pins::{Address, Offset, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            if image.arm64 {
                continue;
            }
            let at = |address: usize| Address(address - image.base);
            let mut pins = Pins::open(&image, "better_gif_picker");
            let gif = locate_better_gif_picker(&image).ok().filter(|t| {
                use crate::utils::arguments::forwards;
                forwards(&image, t.gif_picker_new_start, 5)
                    .and(forwards(&image, t.load_favorites, 4))
                    .is_ok()
            });
            pins.pin("load_favorites", gif.map(|t| at(t.load_favorites)));
            pins.pin("new", gif.map(|t| at(t.gif_picker_new_start)));
            pins.pin("mode_offset", gif.map(|t| Offset(t.mode_off)));
        }
    }

    #[test]
    fn locates_the_arm64_hooks() {
        use crate::utils::pins::{Address, Offset, Pins};
        let Some((_mem, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_MACHO") else {
            return;
        };
        let at = |address: usize| Address(address - image.base);
        let mut pins = Pins::open(&image, "better_gif_picker");
        let gif_picker = locate_better_gif_picker(&image).expect("BetterGifPicker");
        assert!(gif_picker.load_favorites > image.base);
        assert!(gif_picker.gif_picker_new_end > gif_picker.gif_picker_new_start);
        assert!((0x100..=0x800).contains(&gif_picker.mode_off));
        pins.pin("load_favorites", at(gif_picker.load_favorites));
        pins.pin("new", at(gif_picker.gif_picker_new_start));
        pins.pin("mode_offset", Offset(gif_picker.mode_off));
    }
}
