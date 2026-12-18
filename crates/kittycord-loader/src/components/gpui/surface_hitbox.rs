use std::sync::atomic::{AtomicUsize, Ordering};

use super::surface_css;
use crate::utils::{hook::Hook, image::Image};

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

pub(super) fn available() -> bool {
    ORIGINAL.load(Ordering::Acquire) != 0
}

pub(super) fn install(image: &Image, should_insert: usize) -> Result<(), String> {
    // Each wrapper preserves the entire register argument set for the platform.
    crate::utils::arguments::forwards_leaf(image, should_insert, 4)
        .map_err(|error| format!("GPUI hitbox predicate ABI could not be verified ({error:?})"))?;
    // SAFETY: prepare_hover verified the native Interactivity predicate,
    // and the ABI audit checked that it never reads stack arguments.
    let hook = unsafe { Hook::install(should_insert, should_insert_hitbox as *const () as usize, &ORIGINAL)? };
    std::mem::forget(hook);
    Ok(())
}

macro_rules! hitbox_predicate {
    ($($arg:ident),+) => {
        unsafe extern "C-unwind" fn should_insert_hitbox(interactivity: usize, $($arg: usize),+) -> bool {
            if !surface_css::allows_pointer_events(interactivity) {
                super::surface_refs::suppress_hitbox(interactivity);
                return false;
            }
            type Predicate = unsafe extern "C-unwind" fn(interactivity: usize, $($arg: usize),+) -> bool;
            // SAFETY: the installer publishes the original before enabling the hook.
            let original: Predicate = unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
            unsafe { original(interactivity, $($arg),+) }
        }
    };
}

#[cfg(windows)]
hitbox_predicate!(a1, a2, a3);
#[cfg(target_os = "linux")]
hitbox_predicate!(a1, a2, a3, a4, a5);
#[cfg(target_os = "macos")]
hitbox_predicate!(a1, a2, a3, a4, a5, a6, a7);

#[test]
fn surface_pointer_events_locates_the_native_hitbox_predicate_on_canary() {
    for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
            continue;
        };
        let basics = super::locate::basics(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
        let (_, _, _, _, _, _, predicate) = super::prepare_hover(&image, basics.text_block, basics.div_new)
            .unwrap_or_else(|error| panic!("{variable}: {error}"));
        crate::utils::arguments::forwards_leaf(&image, predicate, 4).unwrap_or_else(|error| {
            panic!(
                "{variable}: hitbox predicate at RVA {:x} ABI {error:?}",
                predicate - image.base
            )
        });
    }
}
