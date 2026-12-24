use std::collections::{BTreeSet, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{InstructionInfoFactory, Mnemonic, OpAccess, Register};

use super::better_activities;
use super::locate::{functions_referencing, x86_code};
use crate::api::settings_model;
use crate::components::gpui;
use crate::utils::arguments::forwards;
use crate::utils::hook::Hook;
use crate::utils::image::{Bounded, Callees, Image};

const HEIGHT_CALLERS_MAX: u32 = 31;

static ROLE_HEADER_HEIGHT_TRAMP: AtomicUsize = AtomicUsize::new(0);
static ROLE_HEADER_TRAMP: AtomicUsize = AtomicUsize::new(0);
static ACTIVITY: OnceLock<[(usize, usize); 2]> = OnceLock::new();

#[derive(Debug, Clone, Copy)]
pub struct NoRoleHeadersTargets {
    pub height_fn: usize,
    pub header_builder: usize,
    pub activity: [(usize, usize); 2],
}

fn hookable(image: &Image, targets: &NoRoleHeadersTargets, push_element: usize) -> Result<(), String> {
    forwards(image, targets.height_fn, 0)
        .and(forwards(image, targets.header_builder, 12))
        .map_err(|refusal| refusal.describe("NoRoleHeaders: hook target"))?;
    let builds_an_element = image
        .function_bounds(targets.header_builder)
        .is_some_and(|(start, end)| {
            image
                .branches(start, end, Callees::DIRECT_AND_SLOT_CALLS)
                .iter()
                .any(|&(_, callee)| callee == push_element)
        });
    if !builds_an_element {
        return Err("NoRoleHeaders: the header builder does not call push_element".to_owned());
    }
    Ok(())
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

    // The activity feed above the members sizes its own title with the same height.
    let height_calls = |(start, end): (usize, usize)| {
        image
            .branches(start, end, Callees::DIRECT_AND_SLOT_CALLS)
            .into_iter()
            .filter(|&(_, callee)| callee == height_fn)
            .count()
    };
    let sections: Vec<_> = ml_callees
        .iter()
        .filter_map(|&callee| image.function_bounds(callee))
        .filter(|&bounds| height_calls(bounds) == 2)
        .collect();
    let [section] = sections[..] else {
        return Err(format!(
            "member activity section not unique ({} matches)",
            sections.len()
        ));
    };
    let first_rows: BTreeSet<_> = functions_referencing(image, b"member-activity-header-label")
        .into_iter()
        .flat_map(|title| image.callers(title))
        .filter_map(|site| image.function_bounds(site))
        .filter(|&bounds| height_calls(bounds) == 1)
        .collect();
    if first_rows.len() != 1 {
        return Err(format!(
            "member activity title caller not unique ({} matches)",
            first_rows.len()
        ));
    }

    Ok(NoRoleHeadersTargets {
        height_fn,
        header_builder,
        activity: [section, *first_rows.first().unwrap()],
    })
}

fn hides_headers() -> bool {
    catch_unwind(|| gpui::is_ready() && settings_model::get_or("plugins.NoRoleHeaders.enabled", false)).unwrap_or(false)
}

#[unsafe(naked)]
unsafe extern "C-unwind" fn role_header_height_entry() -> f32 {
    // ASM: pass the caller address in the first argument register of each ABI.
    #[cfg(target_arch = "aarch64")]
    core::arch::naked_asm!("mov x0, x30", "b {}", sym role_header_height_detour);
    #[cfg(all(not(windows), target_arch = "x86_64"))]
    core::arch::naked_asm!("mov rdi, [rsp]", "jmp {}", sym role_header_height_detour);
    #[cfg(all(windows, target_arch = "x86_64"))]
    core::arch::naked_asm!("mov rcx, [rsp]", "jmp {}", sym role_header_height_detour);
}

extern "C-unwind" fn role_header_height_detour(caller: usize) -> f32 {
    let for_activity = ACTIVITY
        .get()
        .is_some_and(|ranges| ranges.iter().any(|&(start, end)| (start..end).contains(&caller)));
    if !for_activity && hides_headers() {
        // Visually 0px while avoiding any exact-0 division/clamp edge case in VirtualList.
        return 0.001;
    }
    // SAFETY: set before the entry is patched, and the function takes no arguments.
    let original: extern "C-unwind" fn() -> f32 =
        unsafe { std::mem::transmute(ROLE_HEADER_HEIGHT_TRAMP.load(Ordering::Acquire)) };
    original()
}

extern "C-unwind" fn role_header_detour(
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    e: usize,
    f: usize,
    g: usize,
    h: usize,
    i: usize,
    j: usize,
    k: usize,
    l: usize,
) -> usize {
    // SAFETY: set before the entry is patched, and `hookable` counted the 12 arguments.
    let original: extern "C-unwind" fn(
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
    ) -> usize = unsafe { std::mem::transmute(ROLE_HEADER_TRAMP.load(Ordering::Acquire)) };
    let header = original(a, b, c, d, e, f, g, h, i, j, k, l);
    let Some(native) = better_activities::native().filter(|_| hides_headers()) else {
        return header;
    };
    // SAFETY: the builder returns an element it owns, the same kind `push_element` returns.
    catch_unwind(AssertUnwindSafe(|| unsafe {
        native.styled(header, |style| style.put(style.layout.display, 3u8))
    }))
    .unwrap_or(header)
}

pub fn install(image: &Image) -> String {
    let Some(native) = better_activities::native() else {
        return "NoRoleHeaders: element style accessor not found".to_owned();
    };
    let targets = match locate_no_role_headers(image) {
        Ok(targets) => targets,
        Err(err) => return format!("NoRoleHeaders: {err}"),
    };
    if let Err(refusal) = hookable(image, &targets, native.push_element) {
        return refusal;
    }
    let _ = ACTIVITY.set(targets.activity);
    // SAFETY: `hookable` matched the argument counts of both detours and the builder's return value.
    match unsafe {
        Hook::install_all(&[
            (
                targets.height_fn,
                role_header_height_entry as *const () as usize,
                &ROLE_HEADER_HEIGHT_TRAMP,
            ),
            (
                targets.header_builder,
                role_header_detour as *const () as usize,
                &ROLE_HEADER_TRAMP,
            ),
        ])
    } {
        Ok(()) => format!(
            "NoRoleHeaders: hooked header_height at {:#x} and header_builder at {:#x}",
            targets.height_fn - image.base,
            targets.header_builder - image.base,
        ),
        Err((idx, err)) => format!("NoRoleHeaders: hook {idx} failed: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_header_height_and_builder() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let targets = locate_no_role_headers(&image).expect(variable);
            let native = better_activities::locate(&image).expect(variable)[0];
            hookable(&image, &targets, native.push_element).expect(variable);
            let mut pins = Pins::open(&image, "no_role_headers");
            pins.pin("header_height", Address(targets.height_fn - image.base));
            pins.pin("header_builder", Address(targets.header_builder - image.base));
            pins.pin("activity_section", Address(targets.activity[0].0 - image.base));
            pins.pin("activity_first_row", Address(targets.activity[1].0 - image.base));
        }
    }
}
