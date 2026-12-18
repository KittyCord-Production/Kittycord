use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::Mnemonic;

use super::locate::{read_u32, x86_code, x86_entry, x86_has_immediate};
use crate::api::settings_model;
use crate::utils::arm64::{self, Ins};
use crate::utils::hook::Hook;
use crate::utils::image::{Branch, Image};

static UPLOAD_BTN_TRAMP: AtomicUsize = AtomicUsize::new(0);

pub fn locate_better_upload_button(image: &Image) -> Result<usize, String> {
    let closers = image.functions_in_file(b"chat/actions/pickers.rs");
    if closers.is_empty() {
        return Err("pickers.rs closer not found".to_owned());
    }
    let mut sites: Vec<usize> = closers.iter().flat_map(|&(start, _)| image.call_refs(start)).collect();
    sites.extend(
        closers
            .iter()
            .flat_map(|&(start, _)| image.through_slots(start, Branch::CallOrJump)),
    );
    let mut matches: Vec<usize> = sites
        .into_iter()
        .filter_map(|site| image.function_bounds(site))
        .filter(|&(start, end)| {
            if end - start > 0x100 {
                return false;
            }
            let mut compares: HashMap<u32, usize> = HashMap::new();
            if image.arm64 {
                for pc in (start..end).step_by(4) {
                    if let Some(Ins::Add {
                        rd: 31,
                        rn,
                        imm: -2,
                        flags: true,
                    }) = read_u32(image, pc).map(|word| arm64::decode(word, pc))
                    {
                        *compares.entry(rn as u32).or_default() += 1;
                    }
                }
            } else {
                for ins in x86_code(image, start, end) {
                    if ins.mnemonic() == Mnemonic::Cmp && ins.op0_register().is_gpr64() && x86_has_immediate(&ins, 2) {
                        *compares.entry(ins.op0_register().full_register() as u32).or_default() += 1;
                    }
                }
            }
            compares.values().any(|&count| count >= 2)
        })
        .map(|(start, _)| start)
        .collect();
    matches.sort_unstable();
    matches.dedup();
    match matches[..] {
        [target] if image.read(image.base, 4) == Some(&b"\x7fELF"[..]) => Ok(target),
        [target] => x86_entry(image, target, 4),
        _ => Err(format!(
            "ChatPane::on_attach_click not unique ({} matches)",
            matches.len()
        )),
    }
}

extern "C" fn upload_button_click_count(click_count: usize) -> usize {
    if settings_model::get_or("plugins.BetterUploadButton.enabled", false) {
        match click_count {
            1 => 2,
            2 => 1,
            other => other,
        }
    } else {
        click_count
    }
}

#[cfg_attr(all(target_arch = "x86_64", not(windows)), allow(dead_code))]
extern "C-unwind" fn upload_button_detour(pane: *mut c_void, click_count: usize, window: *mut c_void, cx: *mut c_void) {
    let effective = upload_button_click_count(click_count);
    let orig = UPLOAD_BTN_TRAMP.load(Ordering::Acquire);
    let f: extern "C-unwind" fn(*mut c_void, usize, *mut c_void, *mut c_void) = unsafe { std::mem::transmute(orig) };
    f(pane, effective, window, cx);
}

#[cfg(all(target_arch = "x86_64", not(windows)))]
unsafe extern "C" {
    fn eq_upload_button_entry();
}

// on_attach_click tail-jumps into an action handler arguments::forwards cannot bound, so this keeps every argument
// register and the stack and only rewrites click_count in rsi.
#[cfg(all(target_arch = "x86_64", not(windows)))]
core::arch::global_asm!(
    ".globl eq_upload_button_entry",
    ".p2align 4",
    "eq_upload_button_entry:",
    "    push rdi",
    "    push rsi",
    "    push rdx",
    "    push rcx",
    "    push r8",
    "    push r9",
    "    sub rsp, 0x88",
    "    movdqu [rsp], xmm0",
    "    movdqu [rsp + 0x10], xmm1",
    "    movdqu [rsp + 0x20], xmm2",
    "    movdqu [rsp + 0x30], xmm3",
    "    movdqu [rsp + 0x40], xmm4",
    "    movdqu [rsp + 0x50], xmm5",
    "    movdqu [rsp + 0x60], xmm6",
    "    movdqu [rsp + 0x70], xmm7",
    "    mov rdi, rsi",
    "    call {pre}",
    "    mov [rsp + 0xa8], rax",
    "    movdqu xmm0, [rsp]",
    "    movdqu xmm1, [rsp + 0x10]",
    "    movdqu xmm2, [rsp + 0x20]",
    "    movdqu xmm3, [rsp + 0x30]",
    "    movdqu xmm4, [rsp + 0x40]",
    "    movdqu xmm5, [rsp + 0x50]",
    "    movdqu xmm6, [rsp + 0x60]",
    "    movdqu xmm7, [rsp + 0x70]",
    "    add rsp, 0x88",
    "    pop r9",
    "    pop r8",
    "    pop rcx",
    "    pop rdx",
    "    pop rsi",
    "    pop rdi",
    "    jmp qword ptr [rip + {tramp}]",
    pre = sym upload_button_click_count,
    tramp = sym UPLOAD_BTN_TRAMP,
);

pub fn install(image: &Image) -> String {
    #[cfg(not(all(target_arch = "x86_64", not(windows))))]
    let detour = upload_button_detour as *const () as usize;
    #[cfg(all(target_arch = "x86_64", not(windows)))]
    let detour = eq_upload_button_entry as *const () as usize;
    match locate_better_upload_button(image) {
        // SAFETY: `target` starts on_attach_click. The detour forwards all four arguments, the SysV entry keeps every
        // argument register and the stack and only swaps click_count.
        Ok(target) => match unsafe { Hook::install(target, detour, &UPLOAD_BTN_TRAMP) } {
            Ok(h) => {
                std::mem::forget(h);
                format!(
                    "BetterUploadButton: hooked on_attach_click at {:#x}",
                    target - image.base
                )
            }
            Err(e) => format!("BetterUploadButton: hook failed: {e}"),
        },
        Err(e) => format!("BetterUploadButton: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_on_attach_click() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let at = |address: usize| Address(address - image.base);
            let mut pins = Pins::open(&image, "better_upload_button");
            pins.pin("on_attach_click", locate_better_upload_button(&image).ok().map(at));
        }
    }
}
