use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{Mnemonic, OpKind, Register};

use super::locate::{functions_referencing, read_u32, x86_body, x86_entry, x86_has_immediate};
use crate::api::settings_model;
use crate::components::gpui;
use crate::utils::arm64::{self, Ins};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};

static SCREENSHARE_TRAMP: AtomicUsize = AtomicUsize::new(0);

pub fn locate_limitless_screenshare(image: &Image) -> Result<usize, String> {
    let f1 = functions_referencing(image, b"2026-05-frontier-tuning");
    let f2 = functions_referencing(image, b"useStreamSettingsItems");
    if !image.arm64 {
        let mut hits = Vec::new();
        for owner in f1.union(&f2) {
            let Some(((os, oe), _)) = x86_body(image, *owner) else {
                continue;
            };
            for (_, callee) in image.branches(os, oe, Callees::DIRECT_AND_SLOT_CALLS) {
                let Some((_, code)) = x86_body(image, callee) else {
                    continue;
                };
                for (i, ins) in code
                    .iter()
                    .enumerate()
                    .filter(|(_, ins)| ins.mnemonic() == Mnemonic::Call)
                {
                    let sixth = code[i.saturating_sub(8)..i].iter().any(|prev| {
                        prev.mnemonic() == Mnemonic::Mov
                            && x86_has_immediate(prev, 60)
                            && (matches!(prev.op0_register(), Register::R9 | Register::R9D)
                                || prev.op0_kind() == OpKind::Memory
                                    && prev.memory_base() == Register::RSP
                                    && prev.memory_displacement64() == 0x28)
                    });
                    if let Some(target) = gpui::call_target(image, ins).filter(|_| sixth) {
                        hits.push(target);
                    }
                }
            }
        }
        hits.sort_unstable();
        hits.dedup();
        return match hits[..] {
            [pred] => x86_entry(image, pred, 6),
            _ => Err(format!("can_use_stream_quality not unique ({})", hits.len())),
        };
    }
    let owners: Vec<usize> = f1.intersection(&f2).copied().collect();
    let [owner] = owners[..] else {
        return Err(format!("stream settings owner not unique ({} matches)", owners.len()));
    };
    let (os, oe) = image
        .function_bounds(owner)
        .ok_or_else(|| "stream settings owner bounds missing".to_owned())?;

    // Find callee that itself invokes `can_use_stream_quality` right after `mov w5, #60` (`0x3c`).
    let mut hits = Vec::new();
    for (_, callee) in image.calls_in(os, oe) {
        let Some((cs, ce)) = image.function_bounds(callee) else {
            continue;
        };
        for (call_pc, target) in image.calls_in(cs, ce) {
            if call_pc >= cs + 4
                && let Some(prev) = read_u32(image, call_pc - 4)
                && matches!(arm64::decode(prev, call_pc - 4), Ins::Mov { rd: 5, imm: 60 })
            {
                hits.push(target);
            }
        }
    }
    hits.sort_unstable();
    hits.dedup();
    match hits[..] {
        [pred] => Ok(pred),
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
