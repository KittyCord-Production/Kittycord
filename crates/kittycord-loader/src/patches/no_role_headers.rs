use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{InstructionInfoFactory, Mnemonic, OpAccess, Register};

use super::locate::{functions_referencing, x86_code};
use crate::api::settings_model;
use crate::components::gpui::{self, Gpui};
use crate::utils::hook::Hook;
use crate::utils::image::{Bounded, Callees, Image};

const HEIGHT_CALLERS_MAX: u32 = 31;

static ROLE_HEADER_HEIGHT_TRAMP: AtomicUsize = AtomicUsize::new(0);
static ROLE_HEADER_ROW_TRAMP: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, Copy)]
pub struct NoRoleHeadersTargets {
    pub height_fn: usize,
    pub row_render_fn: usize,
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn hookable(image: &Image, targets: &NoRoleHeadersTargets) -> Result<(), String> {
    if image.arm64 {
        return Ok(());
    }
    crate::utils::arguments::forwards(image, targets.height_fn, 0)
        .and(
            crate::utils::arguments::forwards(image, targets.row_render_fn, 7)
                .or_else(|_| crate::utils::arguments::forwards(image, targets.row_render_fn, 9)),
        )
        .map_err(|refusal| refusal.describe("NoRoleHeaders: hook target"))
}

pub fn locate_no_role_headers(image: &Image) -> Result<NoRoleHeadersTargets, String> {
    let callees = |start: usize, end: usize| -> HashSet<usize> {
        image
            .branches(start, end, Callees::DIRECT_AND_SLOT_CALLS)
            .into_iter()
            .map(|(_, c)| c)
            .collect()
    };
    let mut rows = functions_referencing(image, b"member-group-host");
    if rows.is_empty() {
        rows = functions_referencing(image, b"member-group-label");
    }
    if rows.len() != 1 {
        return Err(format!(
            "member-group-host row renderer not unique ({} matches)",
            rows.len()
        ));
    }
    let row_render_fn = *rows.iter().next().unwrap();
    let Some((rs, re)) = image.function_bounds(row_render_fn) else {
        return Err("member-group-host missing bounds".to_owned());
    };
    let a11y_fns = functions_referencing(image, b"CHANNEL_MEMBERS_A11Y_LABEL");
    let mut header_builders: Vec<usize> = callees(rs, re)
        .into_iter()
        .chain([row_render_fn])
        .filter(|c| a11y_fns.contains(c))
        .collect();
    header_builders.sort_unstable();
    header_builders.dedup();
    let [header_builder] = header_builders[..] else {
        return Err(format!(
            "member role header builder not unique ({} matches)",
            header_builders.len()
        ));
    };

    let ml_renders = functions_referencing(image, b"member-list-heading");
    if ml_renders.len() != 1 {
        return Err(format!("MemberList::render not unique ({} matches)", ml_renders.len()));
    }
    let ml_render = *ml_renders.iter().next().unwrap();
    let (Some((hs, he)), Some((ms, me))) = (image.function_bounds(header_builder), image.function_bounds(ml_render))
    else {
        return Err("NoRoleHeaders: missing function bounds".to_owned());
    };
    let ml_callees = callees(ms, me);
    let mut height_fns: Vec<usize> = callees(hs, he)
        .into_iter()
        .filter(|c| {
            ml_callees.contains(c)
                && image
                    .function_bounds(*c)
                    .is_some_and(|(s, e)| e - s > 0x20 && e - s < 0x100)
        })
        .collect();
    height_fns.sort_unstable();
    height_fns.dedup();
    if height_fns.len() > 1 && image.arm64 {
        height_fns.retain(|&c| match image.call_refs_within(c, HEIGHT_CALLERS_MAX) {
            Bounded::Within(_) => true,
            Bounded::Over => false,
        });
    } else if height_fns.len() > 1 {
        let code = x86_code(image, ms, me);
        let mut info = InstructionInfoFactory::new();
        height_fns.retain(|&c| {
            code.iter().enumerate().all(|(i, call)| {
                call.mnemonic() != Mnemonic::Call
                    || image.branches(call.ip() as usize, call.next_ip() as usize, Callees::CALLS)
                        != [(call.ip() as usize, c)]
                    || code[i + 1..]
                        .iter()
                        .find(|ins| ins.mnemonic() != Mnemonic::Nop)
                        .is_some_and(|ins| {
                            info.info(ins).used_registers().iter().any(|used| {
                                used.register() == Register::XMM0
                                    && matches!(used.access(), OpAccess::Read | OpAccess::ReadWrite)
                            })
                        })
            })
        });
    }
    let [height_fn] = height_fns[..] else {
        return Err(format!(
            "member_group_header_height not unique ({} matches)",
            height_fns.len()
        ));
    };

    Ok(NoRoleHeadersTargets {
        height_fn,
        row_render_fn,
    })
}

extern "C" fn role_header_height_detour() -> f32 {
    if settings_model::get_or("plugins.NoRoleHeaders.enabled", false) {
        // Visually 0px while avoiding any exact-0 division/clamp edge case in VirtualList.
        return 0.001;
    }
    let orig = ROLE_HEADER_HEIGHT_TRAMP.load(Ordering::Acquire);
    let f: extern "C" fn() -> f32 = unsafe { std::mem::transmute(orig) };
    f()
}

#[unsafe(no_mangle)]
extern "C" fn eq_role_header_try_skip(row: *const u8, sret: *mut u8) -> u32 {
    if row.is_null() || sret.is_null() || !gpui::is_ready() {
        return 0;
    }
    if !settings_model::get_or("plugins.NoRoleHeaders.enabled", false) {
        return 0;
    }
    // `MemberRow` discriminant: 0 = Role/Online GroupHeader, 1 = Member, 2 = Offline GroupHeader.
    // Skip BOTH header variants (0 and 2) whenever `role_header_height_detour` collapses header
    // height so the "Offline" label never overlaps the first offline member.
    // SAFETY: `row` is a borrowed `&MemberRow` passed by Phoenix's `MemberList` item builder.
    let disc = unsafe { *row };
    if disc != 0 && disc != 2 {
        return 0;
    }
    let g = Gpui;
    g.into_any(g.div(), sret);
    1
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn role_header_row_detour(
    sret: *mut u8,
    row: *const u8,
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    e: usize,
    f: usize,
    g: usize,
) -> *mut u8 {
    if eq_role_header_try_skip(row, sret) != 0 {
        return sret;
    }
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(*mut u8, *const u8, usize, usize, usize, usize, usize, usize, usize) -> *mut u8 =
        unsafe { std::mem::transmute(ROLE_HEADER_ROW_TRAMP.load(Ordering::Acquire)) };
    original(sret, row, a, b, c, d, e, f, g)
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_role_header_row_entry();
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl _eq_role_header_row_entry",
    ".p2align 2",
    "_eq_role_header_row_entry:",
    "    stp x29, x30, [sp, #-96]!",
    "    mov x29, sp",
    "    stp x0, x1, [sp, #16]",
    "    stp x2, x3, [sp, #32]",
    "    stp x4, x5, [sp, #48]",
    "    stp x6, x7, [sp, #64]",
    "    str x8, [sp, #80]",
    "    mov x1, x8",
    "    bl _eq_role_header_try_skip",
    "    cbnz w0, 1f",
    "    ldr x8, [sp, #80]",
    "    ldp x6, x7, [sp, #64]",
    "    ldp x4, x5, [sp, #48]",
    "    ldp x2, x3, [sp, #32]",
    "    ldp x0, x1, [sp, #16]",
    "    ldp x29, x30, [sp], #96",
    "    adrp x16, {role_row_tramp}@PAGE",
    "    ldr x16, [x16, {role_row_tramp}@PAGEOFF]",
    "    br x16",
    "1:",
    "    ldp x29, x30, [sp], #96",
    "    ret",
    role_row_tramp = sym ROLE_HEADER_ROW_TRAMP,
);

#[cfg(target_arch = "aarch64")]
pub fn install(image: &Image) -> String {
    match locate_no_role_headers(image) {
        Ok(targets) => {
            let ha = unsafe {
                Hook::install(
                    targets.height_fn,
                    role_header_height_detour as *const () as usize,
                    &ROLE_HEADER_HEIGHT_TRAMP,
                )
            };
            let hb = unsafe {
                Hook::install(
                    targets.row_render_fn,
                    eq_role_header_row_entry as *const () as usize,
                    &ROLE_HEADER_ROW_TRAMP,
                )
            };
            match (ha, hb) {
                (Ok(ha), Ok(hb)) => {
                    std::mem::forget(ha);
                    std::mem::forget(hb);
                    format!(
                        "NoRoleHeaders: hooked header_height at {:#x} and row_render at {:#x}",
                        targets.height_fn - image.base,
                        targets.row_render_fn - image.base,
                    )
                }
                (ra, rb) => format!("NoRoleHeaders: hook failed (height={:?}, row={:?})", ra.err(), rb.err()),
            }
        }
        Err(e) => format!("NoRoleHeaders: {e}"),
    }
}

#[cfg(target_arch = "x86_64")]
pub fn install(image: &Image) -> String {
    match locate_no_role_headers(image) {
        Ok(t) => match hookable(image, &t) {
            Ok(()) => {
                // SAFETY: the row renderer writes to its first argument and reads 7 or 9, the detour passes 9.
                match unsafe {
                    Hook::install_all(&[
                        (
                            t.height_fn,
                            role_header_height_detour as *const () as usize,
                            &ROLE_HEADER_HEIGHT_TRAMP,
                        ),
                        (
                            t.row_render_fn,
                            role_header_row_detour as *const () as usize,
                            &ROLE_HEADER_ROW_TRAMP,
                        ),
                    ])
                } {
                    Ok(()) => format!(
                        "NoRoleHeaders: hooked header_height at {:#x} and row_render at {:#x}",
                        t.height_fn - image.base,
                        t.row_render_fn - image.base,
                    ),
                    Err((idx, e)) => format!("NoRoleHeaders: hook {idx} failed: {e}"),
                }
            }
            Err(refusal) => refusal,
        },
        Err(e) => format!("NoRoleHeaders: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_x86_sites() {
        use crate::utils::arguments::forwards;
        use crate::utils::pins::{Address, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            if image.arm64 {
                continue;
            }
            let at = |address: usize| Address(address - image.base);
            let mut pins = Pins::open(&image, "no_role_headers");
            let roles = locate_no_role_headers(&image).ok();
            pins.pin(
                "header_height",
                roles
                    .filter(|t| forwards(&image, t.height_fn, 0).is_ok())
                    .map(|t| at(t.height_fn)),
            );
            pins.pin(
                "row_render",
                roles
                    .filter(|t| {
                        forwards(&image, t.row_render_fn, 7)
                            .or_else(|_| forwards(&image, t.row_render_fn, 9))
                            .is_ok()
                    })
                    .map(|t| at(t.row_render_fn)),
            );
        }
    }

    #[test]
    fn locates_the_arm64_hooks() {
        use crate::utils::pins::{Address, Pins};
        let Some((_mem, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_MACHO") else {
            return;
        };
        let at = |address: usize| Address(address - image.base);
        let mut pins = Pins::open(&image, "no_role_headers");
        let no_roles = locate_no_role_headers(&image).expect("NoRoleHeaders");
        assert!(no_roles.height_fn > image.base && no_roles.row_render_fn > image.base);
        pins.pin("header_height", at(no_roles.height_fn));
        pins.pin("row_render", at(no_roles.row_render_fn));
    }
}
