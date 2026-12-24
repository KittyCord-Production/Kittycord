use std::cell::Cell;
use std::collections::BTreeSet;
#[cfg(target_arch = "x86_64")]
use std::sync::Mutex;
#[cfg(target_arch = "aarch64")]
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{Mnemonic, OpKind};

use super::locate::{read_u32, x86_body};
use crate::api::settings_model;
use crate::utils::arm64::{self, Addressing, Ins};
#[cfg(target_arch = "aarch64")]
use crate::utils::hook::Hook;
use crate::utils::image::{Image, Survivors};

#[cfg(target_arch = "aarch64")]
static TYPING_DOTS_TRAMP: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_arch = "aarch64")]
static PULSE_ANIM_TRAMP: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_arch = "x86_64")]
static TYPING_PULSE_CONFIG: Mutex<Option<(usize, [u8; 32])>> = Mutex::new(None);

#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
pub struct NoTypingAnimationTargets {
    pub typing_dots_render: usize,
    pub run_pulse_animation: usize,
}

#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
pub fn locate_no_typing_animation(image: &Image) -> Result<NoTypingAnimationTargets, String> {
    let mut hits = Vec::new();
    for (rs, re) in [b"src/typing_dots_native.rs".as_slice(), b"components/misc.rs"]
        .into_iter()
        .flat_map(|file| image.functions_in_file(file))
    {
        for (site, callee) in image.calls_in(rs, re) {
            let has_store_s0 = (4usize..=12).step_by(4).any(|off| {
                site + off + 4 <= re
                    && read_u32(image, site + off).is_some_and(|w| {
                        matches!(
                            arm64::decode(w, site + off),
                            Ins::Store {
                                rt: 0,
                                size: 4,
                                mode: Addressing::Offset,
                                simd: true,
                                ..
                            }
                        )
                    })
            });
            if has_store_s0 {
                hits.push((rs, callee));
            }
        }
    }
    hits.sort_unstable();
    hits.dedup();
    let [(typing_dots_render, run_pulse_animation)] = hits[..] else {
        return Err(format!(
            "TypingDots::render pulse animation not unique ({} matches)",
            hits.len()
        ));
    };
    Ok(NoTypingAnimationTargets {
        typing_dots_render,
        run_pulse_animation,
    })
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn pulse_config(image: &Image) -> Result<(usize, [u8; 32]), String> {
    let config = locate_typing_pulse_config(image)?;
    let original = image
        .read(config, 32)
        .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
        .ok_or_else(|| format!("pulse config at {:#x} unreadable", config - image.base))?;
    Ok((config, original))
}

pub fn locate_typing_pulse_config(image: &Image) -> Result<usize, String> {
    image
        .choose_in_file(&[b"src/typing_dots_native.rs"], 9, Survivors::One, |(render, _)| {
            let Some((_, code)) = x86_body(image, render) else {
                return Err("TypingDots::render missing bounds".to_owned());
            };
            let blocks: BTreeSet<usize> = code
                .iter()
                .filter(|ins| {
                    ins.mnemonic() == Mnemonic::Movups
                        && ins.is_ip_rel_memory_operand()
                        && ins.op1_kind() == OpKind::Memory
                })
                .map(|ins| ins.ip_rel_memory_address() as usize)
                .collect();
            let configs: Vec<usize> = blocks
                .iter()
                .copied()
                .filter(|&at| !blocks.contains(&(at - 16)) && (1..5).all(|i| blocks.contains(&(at + i * 16))))
                .collect();
            match configs[..] {
                [config] => Ok(config),
                _ => Err(format!(
                    "run_pulse_animation config not unique ({} matches)",
                    configs.len()
                )),
            }
        })
        .named("TypingDots::render")
}

#[cfg(target_arch = "x86_64")]
fn apply_typing_pulse_config() {
    let Some((config, original)) = *TYPING_PULSE_CONFIG.lock().unwrap_or_else(|e| e.into_inner()) else {
        return;
    };
    let bytes = if settings_model::get_or("plugins.NoTypingAnimation.enabled", false) {
        [0; 32]
    } else {
        original
    };
    // SAFETY: `config` starts the read-only pulse config TypingDots::render copies, `original` holds its first 32 bytes.
    let _ = unsafe { crate::utils::sys::write_code(config, &bytes) };
}

#[cfg(target_arch = "x86_64")]
fn on_typing_setting_change(key: &str) {
    if key == "plugins.NoTypingAnimation.enabled" {
        apply_typing_pulse_config();
    }
}

thread_local! {
    static IN_TYPING_DOTS: Cell<bool> = const { Cell::new(false) };
}

#[cfg(target_arch = "aarch64")]
struct TypingDotsGuard(bool);

#[cfg(target_arch = "aarch64")]
impl Drop for TypingDotsGuard {
    fn drop(&mut self) {
        IN_TYPING_DOTS.with(|c| c.set(self.0));
    }
}

#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
extern "C" fn eq_typing_dots_detour(self_ptr: usize, window: usize, cx: usize, sret_out: *mut u8) {
    let prev = IN_TYPING_DOTS.with(|c| c.get());
    let suppress = settings_model::get_or("plugins.NoTypingAnimation.enabled", false);
    IN_TYPING_DOTS.with(|c| c.set(suppress));
    let _guard = TypingDotsGuard(prev);
    let tramp = TYPING_DOTS_TRAMP.load(Ordering::Acquire);
    unsafe {
        arm64::call_sret(tramp, sret_out, [self_ptr, window, cx, 0, 0, 0, 0, 0]);
    }
}

#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
extern "C" fn eq_prepare_pulse_config(orig: *const u8, scratch: *mut u8) -> *const u8 {
    if orig.is_null() || !IN_TYPING_DOTS.with(|c| c.get()) {
        return orig;
    }
    // SAFETY: `orig` may point into read-only `__TEXT,__const`, so we never write to it in place.
    // `scratch` is an 80-byte 16-byte-aligned buffer on `_eq_pulse_anim_entry`'s stack frame that
    // remains live across the `blr x16` call into `PULSE_ANIM_TRAMP`.
    unsafe {
        std::ptr::copy_nonoverlapping(orig, scratch, 80);
        std::ptr::write_bytes(scratch, 0, 32);
    }
    scratch
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {eq_typing_dots_entry}",
    ".p2align 2",
    "{eq_typing_dots_entry}:",
    "    mov x3, x8",
    "    b {eq_typing_dots_detour}",
    ".globl {eq_pulse_anim_entry}",
    ".p2align 2",
    "{eq_pulse_anim_entry}:",
    "    stp x29, x30, [sp, #-208]!",
    "    mov x29, sp",
    "    stp x0, x1, [sp, #16]",
    "    stp x2, x3, [sp, #32]",
    "    stp x4, x5, [sp, #48]",
    "    stp x6, x7, [sp, #64]",
    "    str x8, [sp, #80]",
    "    stp d0, d1, [sp, #176]",
    "    stp d2, d3, [sp, #192]",
    "    mov x0, x1",
    "    add x1, sp, #96",
    "    bl {eq_prepare_pulse_config}",
    "    mov x16, x0",
    "    ldp x2, x3, [sp, #32]",
    "    ldp x4, x5, [sp, #48]",
    "    ldp x6, x7, [sp, #64]",
    "    ldr x8, [sp, #80]",
    "    ldp d0, d1, [sp, #176]",
    "    ldp d2, d3, [sp, #192]",
    "    ldr x0, [sp, #16]",
    "    mov x1, x16",
    crate::utils::arm64::load_trampoline!("{pulse_tramp}"),
    "    blr x16",
    "    ldp x29, x30, [sp], #208",
    "    ret",
    pulse_tramp = sym PULSE_ANIM_TRAMP,
    eq_typing_dots_entry = sym eq_typing_dots_entry,
    eq_typing_dots_detour = sym eq_typing_dots_detour,
    eq_pulse_anim_entry = sym eq_pulse_anim_entry,
    eq_prepare_pulse_config = sym eq_prepare_pulse_config,
);

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_typing_dots_entry();
    fn eq_pulse_anim_entry();
}

#[cfg(target_arch = "aarch64")]
pub fn install(image: &Image) -> String {
    match locate_no_typing_animation(image) {
        Ok(targets) => {
            let ha = unsafe {
                Hook::install(
                    targets.typing_dots_render,
                    eq_typing_dots_entry as *const () as usize,
                    &TYPING_DOTS_TRAMP,
                )
            };
            let hb = unsafe {
                Hook::install(
                    targets.run_pulse_animation,
                    eq_pulse_anim_entry as *const () as usize,
                    &PULSE_ANIM_TRAMP,
                )
            };
            match (ha, hb) {
                (Ok(ha), Ok(hb)) => {
                    std::mem::forget(ha);
                    std::mem::forget(hb);
                    format!(
                        "NoTypingAnimation: hooked TypingDots::render at {:#x} and run_pulse_animation at {:#x}",
                        targets.typing_dots_render - image.base,
                        targets.run_pulse_animation - image.base,
                    )
                }
                (ra, rb) => format!(
                    "NoTypingAnimation: hook failed (render={:?}, pulse={:?})",
                    ra.err(),
                    rb.err()
                ),
            }
        }
        Err(e) => format!("NoTypingAnimation: {e}"),
    }
}

#[cfg(target_arch = "x86_64")]
pub fn install(image: &Image) -> String {
    match pulse_config(image) {
        Ok((config, original)) => {
            *TYPING_PULSE_CONFIG.lock().unwrap_or_else(|e| e.into_inner()) = Some((config, original));
            apply_typing_pulse_config();
            settings_model::on_change(on_typing_setting_change);
            format!("NoTypingAnimation: patched pulse config at {:#x}", config - image.base)
        }
        Err(e) => format!("NoTypingAnimation: {e}"),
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
            let mut pins = Pins::open(&image, "no_typing_animation");
            if image.arm64 {
                let typing = locate_no_typing_animation(&image).ok();
                pins.pin("typing_dots_render", typing.map(|t| at(t.typing_dots_render)));
                pins.pin("run_pulse_animation", typing.map(|t| at(t.run_pulse_animation)));
                continue;
            }
            pins.pin("pulse_config", locate_typing_pulse_config(&image).ok().map(at));
        }
    }
}
