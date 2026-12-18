use std::collections::BTreeSet;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::locate::{
    OUTSIDE_DIRECT_AND_SLOT_CALLS, functions_referencing, read_u32, x86_code, x86_entry, x86_has_immediate,
};
use crate::plugin_api::tweaks::Tweak;
use crate::utils::arm64::{self, Ins};
use crate::utils::hook::Hook;
use crate::utils::image::{Image, Survivors, choose};

static CALL_IDLE_TRAMP: AtomicUsize = AtomicUsize::new(0);
static READY: AtomicBool = AtomicBool::new(false);

// The "CallIdleManager" experiment gate or its caller arms the 180 second idle disconnect timer.
pub fn locate_disable_call_idle(image: &Image) -> Result<usize, String> {
    let gates = functions_referencing(image, b"CallIdleManager");
    let callers: BTreeSet<usize> = gates
        .iter()
        .flat_map(|&gate| image.callers(gate))
        .filter_map(|site| image.function_start(site))
        .chain(gates.iter().copied())
        .collect();
    let candidates: BTreeSet<usize> = callers
        .iter()
        .flat_map(|&caller| image.callees(caller, OUTSIDE_DIRECT_AND_SLOT_CALLS))
        .filter(|callee| !gates.contains(callee))
        .collect();
    let arm_timer = choose(candidates, Survivors::One, |candidate| {
        let (start, end) = image.function_bounds(candidate).ok_or("no bounds")?;
        let arms = if image.arm64 {
            (start..end).step_by(4).any(|pc| {
                read_u32(image, pc).is_some_and(|word| matches!(arm64::decode(word, pc), Ins::Mov { imm: 180, .. }))
            })
        } else {
            x86_code(image, start, end)
                .iter()
                .any(|ins| x86_has_immediate(ins, 180))
        };
        arms.then_some(candidate)
            .ok_or_else(|| format!("{:#x} has no 180 second timer", candidate - image.base))
    })
    .named("CallIdleManager::arm_idle_timer")?;
    x86_entry(image, arm_timer, 2)
}

extern "C-unwind" fn call_idle_detour(app: *const c_void, force_reset: u8) {
    if Tweak::KeepDmCalls.active() {
        return;
    }
    let orig = CALL_IDLE_TRAMP.load(Ordering::Acquire);
    if orig != 0 {
        let f: extern "C-unwind" fn(*const c_void, u8) = unsafe { std::mem::transmute(orig) };
        f(app, force_reset);
    }
}

pub fn ready() -> bool {
    READY.load(Ordering::Acquire)
}

pub fn install(image: &Image) -> String {
    match locate_disable_call_idle(image) {
        Ok(target) => {
            match unsafe { Hook::install(target, call_idle_detour as *const () as usize, &CALL_IDLE_TRAMP) } {
                Ok(h) => {
                    std::mem::forget(h);
                    READY.store(true, Ordering::Release);
                    format!("DisableCallIdle: hooked arm_idle_timer at {:#x}", target - image.base)
                }
                Err(e) => format!("DisableCallIdle: hook failed: {e}"),
            }
        }
        Err(e) => format!("DisableCallIdle: {e}"),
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
            let mut pins = Pins::open(&image, "disable_call_idle");
            let arm_timer = locate_disable_call_idle(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            pins.pin("arm_idle_timer", Some(at(arm_timer)));
        }
    }
}
