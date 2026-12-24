use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::{functions_referencing, x86_entry};
use crate::api::settings_model;
use crate::utils::flow::{self, Value};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image, Slots};
use crate::utils::ops::{Op, Target};

static SCREENSHARE_TRAMP: AtomicUsize = AtomicUsize::new(0);

pub fn locate_limitless_screenshare(image: &Image) -> Result<usize, String> {
    let f1 = functions_referencing(image, b"2026-05-frontier-tuning");
    let f2 = functions_referencing(image, b"useStreamSettingsItems");
    let mut hits = Vec::new();
    for &owner in f1.union(&f2) {
        for callee in image.callees(owner, Callees::DIRECT_AND_SLOT_CALLS) {
            let Some((start, end)) = image.function_bounds(callee) else {
                continue;
            };
            flow::walk::<()>(image, start, end, |insn, state| {
                let target = match insn.op {
                    Op::Call(Target::Direct(target)) | Op::Jump(Target::Direct(target)) => Some(target),
                    Op::Call(Target::Slot(slot)) => image.slot(slot, Slots::InCode),
                    _ => None,
                };
                if let Some(target) = target
                    && !(start..end).contains(&target)
                    && state.argument(5) == Value::Constant(60)
                {
                    hits.push(target);
                }
                ControlFlow::Continue(())
            });
        }
    }
    hits.sort_unstable();
    hits.dedup();
    match hits[..] {
        [pred] => x86_entry(image, pred, 6),
        _ => Err(format!("can_use_stream_quality not unique ({})", hits.len())),
    }
}

extern "C-unwind" fn screenshare_quality_detour(
    a0: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
) -> u8 {
    if settings_model::get_or("plugins.LimitlessScreenshare.enabled", false) {
        return 1;
    }
    let orig = SCREENSHARE_TRAMP.load(Ordering::Acquire);
    let f: extern "C-unwind" fn(usize, usize, usize, usize, usize, usize) -> u8 = unsafe { std::mem::transmute(orig) };
    f(a0, a1, a2, a3, a4, a5)
}

pub fn install(image: &Image) -> String {
    match locate_limitless_screenshare(image) {
        Ok(target) => match unsafe {
            Hook::install(
                target,
                screenshare_quality_detour as *const () as usize,
                &SCREENSHARE_TRAMP,
            )
        } {
            Ok(h) => {
                std::mem::forget(h);
                format!(
                    "LimitlessScreenshare: hooked can_use_stream_quality at {:#x}",
                    target - image.base
                )
            }
            Err(e) => format!("LimitlessScreenshare: hook failed: {e}"),
        },
        Err(e) => format!("LimitlessScreenshare: {e}"),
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
            let mut pins = Pins::open(&image, "limitless_screenshare");
            pins.pin(
                "can_use_stream_quality",
                locate_limitless_screenshare(&image).ok().map(at),
            );
        }
    }
}
