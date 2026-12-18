use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{Mnemonic, OpKind, Register};

use super::locate::{OUTSIDE_CALLS, functions_referencing, read_u32, x86_code, x86_entry};
use crate::api::settings_model;
use crate::utils::arm64::{self, Ins};
use crate::utils::flow;
use crate::utils::hook::Hook;
use crate::utils::image::{Image, SMALL_CALLEE_MAX_BYTES, Slots, Survivors, choose};

static SET_NC_TRAMP: AtomicUsize = AtomicUsize::new(0);
static VOICE_PROC_PATCH_FN: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AltKrispSwitchTargets {
    pub set_noise_cancellation: usize,
    pub set_voice_processing_patch: usize,
}

fn memory_moves(image: &Image, func: usize) -> Vec<(bool, usize, bool)> {
    let Some((start, end)) = image.function_bounds(func) else {
        return Vec::new();
    };
    if image.arm64 {
        return (start..end)
            .step_by(4)
            .filter_map(|pc| match arm64::decode(read_u32(image, pc)?, pc) {
                Ins::Store {
                    rn, size, simd: false, ..
                } => Some((true, usize::from(size), matches!(rn, 29 | 31))),
                Ins::Load {
                    rn, size, simd: false, ..
                } => Some((false, usize::from(size), matches!(rn, 29 | 31))),
                _ => None,
            })
            .collect();
    }
    x86_code(image, start, end)
        .into_iter()
        .filter(|ins| ins.mnemonic() == Mnemonic::Mov)
        .filter_map(|ins| {
            let store = match (ins.op0_kind(), ins.op1_kind()) {
                (OpKind::Memory, OpKind::Register) => true,
                (OpKind::Register, OpKind::Memory) => false,
                _ => return None,
            };
            let local = matches!(ins.memory_base(), Register::RSP | Register::RBP | Register::RIP);
            Some((store, ins.memory_size().size(), local))
        })
        .collect()
}

// The noise popout switch handler is the only caller of its voice processing setter and passes its state by stack.
pub fn locate_alt_krisp_switch(image: &Image) -> Result<AltKrispSwitchTargets, String> {
    let voice_fns = functions_referencing(image, b"voice processing");
    let set_nc = choose(voice_fns.iter().copied(), Survivors::One, |setter| {
        let mut handlers: Vec<usize> = image
            .callers(setter)
            .into_iter()
            .filter_map(|site| image.function_start(site))
            .collect();
        handlers.sort_unstable();
        handlers.dedup();
        let handled = !handlers.is_empty()
            && handlers.iter().all(|&handler| {
                image
                    .function_bounds(handler)
                    .is_some_and(|(start, end)| end - start <= SMALL_CALLEE_MAX_BYTES)
                    && memory_moves(image, handler)
                        .into_iter()
                        .any(|(store, bytes, _)| store && bytes == 1)
            });
        handled
            .then_some(setter)
            .ok_or_else(|| format!("{:#x} is not called only by a switch handler", setter - image.base))
    })
    .named("noise popout switch setter")?;
    let nc_callees: HashSet<usize> = image.callees(set_nc, OUTSIDE_CALLS).into_iter().collect();
    // The patch setter is the sibling whose closure reads the 4-byte patch by value.
    let set_voice_processing_patch = choose(
        voice_fns.iter().copied().filter(|&f| f != set_nc),
        Survivors::One,
        |setter| {
            let shared = image
                .callees(setter, OUTSIDE_CALLS)
                .into_iter()
                .collect::<HashSet<usize>>()
                .intersection(&nc_callees)
                .count();
            let (start, end) = image.function_bounds(setter).ok_or("no bounds")?;
            let reads_patch = flow::addresses(image, start, end).into_iter().any(|(_, vt)| {
                image.slot(vt + 32, Slots::InImage).is_some_and(|body| {
                    memory_moves(image, body)
                        .into_iter()
                        .any(|(store, bytes, local)| !store && bytes == 4 && !local)
                })
            });
            (shared >= 8 && reads_patch)
                .then_some(setter)
                .ok_or_else(|| format!("{:#x} shares {shared} callees", setter - image.base))
        },
    )
    .named("set_voice_processing_patch")?;
    Ok(AltKrispSwitchTargets {
        set_noise_cancellation: x86_entry(image, set_nc, 4)?,
        set_voice_processing_patch: x86_entry(image, set_voice_processing_patch, 4)?,
    })
}

extern "C-unwind" fn set_noise_cancellation_detour(app: *mut c_void, source: u32, notify: u8, checked: *const u8) {
    let patch_fn = VOICE_PROC_PATCH_FN.load(Ordering::Acquire);
    if !app.is_null() && patch_fn != 0 && settings_model::get_or("plugins.AltKrispSwitch.enabled", false) {
        // SAFETY: the switch handler passes its state as a byte on its own stack.
        let krisp_on = unsafe { checked.read() } & 1 != 0;
        // `[echo_cancellation=None(2), noise_suppression=Some(false)(0), noise_cancellation=Some(krisp_on), agc=None(2)]`
        let patch: [u8; 4] = [2, 0, u8::from(krisp_on), 2];
        // SAFETY: the patch setter is the sibling of the hooked setter that takes the app and a 4-byte patch.
        let f: extern "C-unwind" fn(*mut c_void, u32, u8, *const [u8; 4]) = unsafe { std::mem::transmute(patch_fn) };
        f(app, 0x0000_0101, 1, &patch);
        return;
    }
    // SAFETY: set before the entry is patched.
    let f: extern "C-unwind" fn(*mut c_void, u32, u8, *const u8) =
        unsafe { std::mem::transmute(SET_NC_TRAMP.load(Ordering::Acquire)) };
    f(app, source, notify, checked);
}

pub fn install(image: &Image) -> String {
    match locate_alt_krisp_switch(image) {
        Ok(targets) => {
            VOICE_PROC_PATCH_FN.store(targets.set_voice_processing_patch, Ordering::Release);
            // SAFETY: the detour takes the setter's (app, source, notify, state) and forwards them.
            match unsafe {
                Hook::install(
                    targets.set_noise_cancellation,
                    set_noise_cancellation_detour as *const () as usize,
                    &SET_NC_TRAMP,
                )
            } {
                Ok(h) => {
                    std::mem::forget(h);
                    format!(
                        "AltKrispSwitch: hooked the noise popout switch setter at {:#x} (patch_fn={:#x})",
                        targets.set_noise_cancellation - image.base,
                        targets.set_voice_processing_patch - image.base,
                    )
                }
                Err(e) => format!("AltKrispSwitch: hook failed: {e}"),
            }
        }
        Err(e) => format!("AltKrispSwitch: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_switch_setter_and_the_patch_setter() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let targets = locate_alt_krisp_switch(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "alt_krisp_switch");
            pins.pin(
                "set_noise_cancellation",
                Some(Address(targets.set_noise_cancellation - image.base)),
            );
            pins.pin(
                "set_voice_processing_patch",
                Some(Address(targets.set_voice_processing_patch - image.base)),
            );
        }
    }
}
