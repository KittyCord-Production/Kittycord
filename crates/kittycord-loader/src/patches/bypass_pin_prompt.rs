use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::x86_entry;
use crate::api::settings_model;
use crate::utils::hook::Hook;
use crate::utils::image::{Image, Survivors};

static PIN_A_TRAMP: AtomicUsize = AtomicUsize::new(0);

pub fn locate_bypass_pin_prompt(image: &Image) -> Result<usize, String> {
    image
        .choose_in_file(
            &[b"dialogs/pin_message_shared.rs"],
            10,
            Survivors::One,
            |(toggle, _)| x86_entry(image, toggle, 5),
        )
        .named("pin_message_shared::toggle")
}

extern "C-unwind" fn pin_a_detour(a0: usize, a1: usize, skip_confirm: usize, a3: usize, a4: usize) -> usize {
    let skip = if settings_model::get_or("plugins.BypassPinPrompt.enabled", false) {
        1
    } else {
        skip_confirm
    };
    let orig = PIN_A_TRAMP.load(Ordering::Acquire);
    let f: extern "C-unwind" fn(usize, usize, usize, usize, usize) -> usize = unsafe { std::mem::transmute(orig) };
    f(a0, a1, skip, a3, a4)
}

pub fn install(image: &Image) -> String {
    match locate_bypass_pin_prompt(image) {
        // SAFETY: `target` starts pin_message_shared::toggle and the detour forwards all 5 arguments.
        Ok(target) => match unsafe { Hook::install(target, pin_a_detour as *const () as usize, &PIN_A_TRAMP) } {
            Ok(h) => {
                std::mem::forget(h);
                format!("BypassPinPrompt: hooked toggle at {:#x}", target - image.base)
            }
            Err(e) => format!("BypassPinPrompt: hook failed: {e}"),
        },
        Err(e) => format!("BypassPinPrompt: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_sites() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let at = |address: usize| Address(address - image.base);
            let mut pins = Pins::open(&image, "bypass_pin_prompt");
            pins.pin("toggle", locate_bypass_pin_prompt(&image).ok().map(at));
        }
    }
}
