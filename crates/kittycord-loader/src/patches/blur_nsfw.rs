use std::collections::BTreeSet;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::Mnemonic;

use super::locate::{OUTSIDE_CALLS, last_external_b, read_u32, x86_body, x86_entry, x86_has_immediate};
use crate::api::settings_model;
use crate::utils::arm64::{self, Ins};
use crate::utils::hook::Hook;
use crate::utils::image::{Image, SMALL_CALLEE_MAX_BYTES, Slots};

static BLUR_NSFW_TRAMP: AtomicUsize = AtomicUsize::new(0);

pub fn locate_blur_nsfw(image: &Image) -> Result<usize, String> {
    let checks = image.functions_in_file(b"api/src/forwarding.rs");
    if checks.is_empty() {
        return Err("forwarding.rs not found".to_owned());
    }
    let callees = |func: usize| image.callees(func, OUTSIDE_CALLS);
    let tail = |func: usize| -> Option<usize> {
        if image.arm64 {
            return last_external_b(image, func);
        }
        let ((start, end), body) = x86_body(image, func)?;
        body.iter()
            .rev()
            .find(|ins| ins.mnemonic() == Mnemonic::Jmp)
            .and_then(|ins| image.branch_target(ins, Slots::InImage))
            .filter(|&target| target < start || target >= end)
    };
    let returns_reasons = |leaf: usize| -> bool {
        let Some((start, end)) = image.function_bounds(leaf).filter(|(s, e)| e - s <= 0x100) else {
            return false;
        };
        if image.arm64 {
            let movz = |value: u64| {
                (start..end).step_by(4).any(|pc| {
                    read_u32(image, pc)
                        .is_some_and(|w| matches!(arm64::decode(w, pc), Ins::Mov { imm, .. } if imm == value))
                })
            };
            return movz(3) && movz(4);
        }
        let Some((_, body)) = x86_body(image, leaf) else {
            return false;
        };
        [3, 4, 0xff]
            .iter()
            .all(|&value| body.iter().any(|ins| x86_has_immediate(ins, value)))
    };
    let mut seen = BTreeSet::new();
    let mut frontier: Vec<usize> = checks.iter().map(|&(start, _)| start).collect();
    let mut hits = BTreeSet::new();
    for _ in 0..2 {
        let mut next = Vec::new();
        for func in frontier {
            for callee in callees(func) {
                if !seen.insert(callee) {
                    continue;
                }
                if image
                    .function_bounds(callee)
                    .is_some_and(|(s, e)| e - s <= SMALL_CALLEE_MAX_BYTES)
                    && tail(callee).is_some_and(returns_reasons)
                {
                    hits.insert(callee);
                }
                next.push(callee);
            }
        }
        frontier = next;
    }
    let hits: Vec<usize> = hits.into_iter().filter_map(tail).collect();
    match hits[..] {
        // Not classify itself: Linux leaves it through a GOT tail jump the argument checker refuses.
        [target] => x86_entry(image, target, 3),
        _ => Err(format!("obscure reason picker not unique ({} matches)", hits.len())),
    }
}

fn should_blur_active_nsfw_channel() -> bool {
    if !settings_model::get_or("plugins.BlurNSFW.enabled", false) {
        return false;
    }
    let blur_amount = settings_model::value("plugins.BlurNSFW.blurAmount")
        .and_then(|v| v.as_f64())
        .unwrap_or(10.0);
    if blur_amount <= 0.0 {
        return false;
    }
    let ctx = crate::plugin_api::extensions::live_context();
    let ch_id = if ctx.channel_id != 0 {
        ctx.channel_id.to_string()
    } else {
        String::new()
    };
    let ch = if !ch_id.is_empty() {
        crate::api::state::query("channel", &ch_id, "")
    } else {
        serde_json::Value::Null
    };
    let parent_id = ch["parent_id"].as_str().unwrap_or("");

    let ignored = settings_model::value("plugins.BlurNSFW.ignoredChannels")
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    if !ignored.is_empty() && !ch_id.is_empty() {
        for tok in ignored.split(|c: char| c.is_ascii_whitespace() || c == ',') {
            let t = tok.trim();
            if !t.is_empty() && (t == ch_id || (!parent_id.is_empty() && t == parent_id)) {
                return false;
            }
        }
    }
    if settings_model::get_or("plugins.BlurNSFW.blurAllChannels", false) {
        return true;
    }
    if ch_id.is_empty() {
        return false;
    }
    if ch["nsfw"].as_bool() == Some(true) {
        return true;
    }
    if !parent_id.is_empty() {
        let parent = crate::api::state::query("channel", parent_id, "");
        if parent["nsfw"].as_bool() == Some(true) {
            return true;
        }
    }
    false
}

extern "C-unwind" fn blur_nsfw_detour(media_input: *const c_void, filters: u8, policy: *const c_void) -> u8 {
    let orig = BLUR_NSFW_TRAMP.load(Ordering::Acquire);
    // SAFETY: the trampoline is set before the hook is written and keeps the picker's signature.
    let f: extern "C-unwind" fn(*const c_void, u8, *const c_void) -> u8 = unsafe { std::mem::transmute(orig) };
    let res = f(media_input, filters, policy);
    if res == 0xff && should_blur_active_nsfw_channel() {
        return 4; // ObscureReason::Spoiler
    }
    res
}

pub fn install(image: &Image) -> String {
    match locate_blur_nsfw(image) {
        // SAFETY: `target` starts the obscure reason picker and the detour forwards all 3 arguments.
        Ok(target) => {
            match unsafe { Hook::install(target, blur_nsfw_detour as *const () as usize, &BLUR_NSFW_TRAMP) } {
                Ok(h) => {
                    std::mem::forget(h);
                    format!("BlurNSFW: hooked pick_obscure_reason at {:#x}", target - image.base)
                }
                Err(e) => format!("BlurNSFW: hook failed: {e}"),
            }
        }
        Err(e) => format!("BlurNSFW: {e}"),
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
            let mut pins = Pins::open(&image, "blur_nsfw");
            pins.pin("pick_obscure_reason", locate_blur_nsfw(&image).ok().map(at));
        }
    }
}
