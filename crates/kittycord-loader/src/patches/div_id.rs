use std::collections::BTreeSet;
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::utils::arguments::{self, Abi};
use crate::utils::flow::{self, Value};
use crate::utils::image::Image;
use crate::utils::ops::{self, Op, Operand, Target};

const CAROUSEL_ID: &[u8] = b"game-server-shop-carousel";

static TRAMP: AtomicUsize = AtomicUsize::new(0);
static READY: AtomicBool = AtomicBool::new(false);

fn call_target(image: &Image, op: Op) -> Option<usize> {
    match op {
        Op::Call(Target::Direct(target)) => Some(target),
        Op::Call(Target::Slot(slot)) => image.slot(slot, crate::utils::image::Slots::InImage),
        _ => None,
    }
}

fn slot_args(abi: Abi) -> Option<(crate::utils::ops::Reg, crate::utils::ops::Reg)> {
    let registers = flow::argument_registers(abi);
    match abi {
        Abi::Arm64 => Some((*registers.get(1)?, *registers.get(2)?)),
        Abi::Win64 | Abi::SysV => Some((*registers.get(2)?, *registers.get(3)?)),
    }
}

fn checked_none(image: &Image, func: usize) -> bool {
    let Some((start, end)) = image.function_bounds(func) else {
        return false;
    };
    ops::code(image, start, end).into_iter().any(|insn| {
        matches!(
            insn.op,
            Op::Compare {
                lhs: Operand::Imm(255),
                ..
            } | Op::Compare {
                rhs: Operand::Imm(255),
                ..
            }
        )
    })
}

pub fn locate_div_id(image: &Image) -> Result<usize, String> {
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("div id"))?;
    let (id_arg, len_arg) = slot_args(abi).ok_or("div id has no argument registers")?;
    let mut calls = BTreeSet::new();
    for hit in image.find(CAROUSEL_ID) {
        let mut loaders: BTreeSet<usize> = image
            .lea_refs(hit)
            .into_iter()
            .filter_map(|site| image.function_start(site))
            .collect();
        if loaders.is_empty() {
            for addr in hit.saturating_sub(512)..hit {
                let sites: Vec<usize> = image.lea_refs(addr);
                if sites.is_empty() {
                    continue;
                }
                loaders.extend(sites.into_iter().filter_map(|site| image.function_start(site)));
            }
        }
        for loader in loaders {
            let Some((start, end)) = image.function_bounds(loader) else {
                continue;
            };
            flow::walk::<()>(image, start, end, |insn, state| {
                if let Some(callee) = call_target(image, insn.op)
                    && state.value(id_arg) == Value::Address(hit)
                    && state.value(len_arg) == Value::Constant(CAROUSEL_ID.len() as u64)
                {
                    calls.insert(callee);
                }
                ControlFlow::Continue(())
            });
        }
    }
    let calls: Vec<usize> = calls.into_iter().collect();
    let [div_id] = calls[..] else {
        return Err(format!(
            "Div::id call with the carousel id matched {} times",
            calls.len()
        ));
    };
    if !checked_none(image, div_id) {
        return Err("Div::id element_id check failed".to_owned());
    }
    Ok(div_id)
}

type DivIdFn = extern "C-unwind" fn(*mut c_void, *mut c_void, *const u8, usize) -> *mut c_void;

fn hidden(id: &[u8]) -> bool {
    (id == b"dm-nitro-row" && crate::plugin_api::tweaks::Tweak::DmNitro.active())
        || ((id == b"dm-shop-row" || id == b"dm-shop-row-item") && crate::plugin_api::tweaks::Tweak::DmShop.active())
        || (id == b"dm-quests" && crate::plugin_api::tweaks::Tweak::DmQuests.active())
        || (id == b"voice-message-recording" && crate::plugin_api::tweaks::Tweak::ComposerVoice.active())
}

extern "C-unwind" fn detour(out: *mut c_void, div: *mut c_void, id: *const u8, len: usize) -> *mut c_void {
    let original: DivIdFn = unsafe { std::mem::transmute(TRAMP.load(Ordering::Acquire)) };
    let out = original(out, div, id, len);
    if !out.is_null() && !id.is_null() && len > 0 && hidden(unsafe { std::slice::from_raw_parts(id, len) }) {
        crate::components::gpui::hide_div(out.cast::<u8>());
    }
    out
}

pub fn refresh() {
    crate::components::gpui::redraw_workspace();
}

pub fn ready() -> bool {
    READY.load(Ordering::Acquire)
}

pub fn install(image: &Image) -> String {
    let target = match locate_div_id(image) {
        Ok(target) => target,
        Err(error) => return format!("div id: {error}"),
    };
    if let Err(refusal) = arguments::forwards(image, target, 4) {
        return format!("div id: {}", refusal.describe("hook target"));
    }
    #[cfg(target_arch = "x86_64")]
    {
        match unsafe { crate::utils::hook::Hook::install(target, detour as *const () as usize, &TRAMP) } {
            Ok(hook) => {
                std::mem::forget(hook);
                READY.store(true, Ordering::Release);
                format!("div id: hooked at {:#x}", target - image.base)
            }
            Err(error) => format!("div id: hook failed: {error}"),
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        format!("div id: arm64 is not supported yet")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Pins};

    #[test]
    fn locates_the_div_id() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let found = locate_div_id(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "div_id");
            pins.pin("func", Some(Address(found - image.base)));
        }
    }
}
