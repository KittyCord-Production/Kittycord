use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::{follow_tail_branches, functions_referencing, x86_entry};
use crate::api::settings_model;
use crate::utils::flow::{self, Value};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image, Slots};
use crate::utils::ops::{self, Op, Operand, Target};

static UNLIMITED_ACC_TRAMP: AtomicUsize = AtomicUsize::new(0);

const THUNK_WINDOW: usize = 0x20;

pub fn locate_unlimited_accounts(image: &Image) -> Result<usize, String> {
    let refs: Vec<usize> = image
        .find(b"accounts-add")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .collect();

    // Inspect callees shortly after `"accounts-add"` to find the on_click closure chain
    // that reaches a callee comparing its account count argument with 5 (`cmp x1, #5`).
    let has_cmp_x1_5 = |fn_start: usize| -> bool {
        let Some((s, e)) = image.function_bounds(fn_start) else {
            return false;
        };
        if e - s > 0x100 {
            return false;
        }
        flow::walk(image, s, e, |insn, state| match insn.op {
            Op::Compare {
                lhs,
                rhs: Operand::Imm(5),
            } if state.operand(lhs) == Value::Argument(1) => ControlFlow::Break(()),
            _ => ControlFlow::Continue(()),
        })
        .is_some()
    };
    let callees = |start: usize, end: usize| -> Vec<usize> {
        image
            .branches(start, end, Callees::CALLS)
            .into_iter()
            .map(|(_, target)| target)
            .collect()
    };

    let mut roots: Vec<Vec<usize>> = refs
        .into_iter()
        .filter_map(|site| {
            let (_, render_end) = image.function_bounds(site)?;
            Some(callees(site, (site + 0x120).min(render_end)))
        })
        .collect();
    // Canary boxes the page's view from the accounts modal, with a wrapper around each closure body.
    roots.push(
        functions_referencing(image, b"SWITCH_ACCOUNTS_MODAL_SUBHEADER")
            .into_iter()
            .collect(),
    );
    let with_callees = |function: usize| -> Vec<usize> {
        let inner = image.function_bounds(function).map(|(start, end)| callees(start, end));
        std::iter::once(function).chain(inner.into_iter().flatten()).collect()
    };

    let mut hits = Vec::new();
    for reg_fns in roots {
        for reg_fn in reg_fns {
            let Some((rs, re)) = image.function_bounds(reg_fn) else {
                continue;
            };
            for (_, vt1) in flow::addresses(image, rs, re) {
                let Some(cb1) = image.slot(vt1 + 32, Slots::InImage) else {
                    continue;
                };
                let loads = with_callees(cb1)
                    .into_iter()
                    .filter_map(|body| image.function_bounds(body))
                    .flat_map(|(start, end)| flow::addresses(image, start, end));
                for (_, vt2) in loads {
                    let Some(cb2) = image.slot(vt2 + 32, Slots::InImage) else {
                        continue;
                    };
                    // The callback may tail-jump to the body, directly or through a thunk.
                    let (c2s, c2e) = image.function_bounds(cb2).unwrap_or((cb2, cb2 + THUNK_WINDOW));
                    let jumps = ops::code(image, c2s, c2e).into_iter().filter_map(|insn| match insn.op {
                        Op::Jump(Target::Direct(target)) if !(c2s..c2e).contains(&target) => Some(target),
                        _ => None,
                    });
                    let mut on_add: Vec<usize> = std::iter::once(cb2)
                        .chain(jumps)
                        .flat_map(|at| [at, follow_tail_branches(image, at)])
                        .collect();
                    on_add.sort_unstable();
                    on_add.dedup();
                    for (os, oe) in on_add
                        .into_iter()
                        .flat_map(with_callees)
                        .filter_map(|body| image.function_bounds(body))
                    {
                        for callee in callees(os, oe) {
                            if has_cmp_x1_5(callee) {
                                hits.push(callee);
                            }
                        }
                    }
                }
            }
        }
    }
    hits.sort_unstable();
    hits.dedup();
    match hits[..] {
        [target] => x86_entry(image, target, 2),
        _ => Err(format!("can_add_account not unique ({})", hits.len())),
    }
}

extern "C-unwind" fn can_add_account_detour(notice_state: *mut c_void, count: usize) -> u8 {
    if settings_model::get_or("plugins.UnlimitedAccounts.enabled", false) {
        let max = settings_model::value("plugins.UnlimitedAccounts.maxAccounts")
            .and_then(|v| v.as_f64())
            .map(|n| n.max(0.0).round() as usize)
            .unwrap_or(0);
        return if max > 0 { u8::from(count < max) } else { 1 };
    }
    let orig = UNLIMITED_ACC_TRAMP.load(Ordering::Acquire);
    if orig != 0 {
        let f: extern "C-unwind" fn(*mut c_void, usize) -> u8 = unsafe { std::mem::transmute(orig) };
        f(notice_state, count)
    } else {
        1
    }
}

pub fn install(image: &Image) -> String {
    match locate_unlimited_accounts(image) {
        // SAFETY: `target` starts can_add_account and the detour forwards both arguments.
        Ok(target) => match unsafe {
            Hook::install(
                target,
                can_add_account_detour as *const () as usize,
                &UNLIMITED_ACC_TRAMP,
            )
        } {
            Ok(h) => {
                std::mem::forget(h);
                format!(
                    "UnlimitedAccounts: hooked can_add_account at {:#x}",
                    target - image.base
                )
            }
            Err(e) => format!("UnlimitedAccounts: hook failed: {e}"),
        },
        Err(e) => format!("UnlimitedAccounts: {e}"),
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
            let mut pins = Pins::open(&image, "unlimited_accounts");
            pins.pin("can_add_account", locate_unlimited_accounts(&image).ok().map(at));
        }
    }
}
