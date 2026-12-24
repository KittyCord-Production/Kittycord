use std::collections::BTreeSet;
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::{external_callees_of, follow_tail_branches, unique_caller};
use crate::api::settings_model;
use crate::utils::flow::{self, Value};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image, Slots};
use crate::utils::ops::{Op, Target};

static TOGGLE_FOLDER_TRAMP: AtomicUsize = AtomicUsize::new(0);
static SET_FOLDER_EXP_TRAMP: AtomicUsize = AtomicUsize::new(0);
static COLLAPSE_ALL_FOLDERS_FN: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, Copy)]
pub struct BetterFoldersTargets {
    pub toggle_guild_folder: usize,
    pub collapse_all_guild_folders: usize,
    pub set_guild_folder_expanded: usize,
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn hookable(image: &Image, targets: &BetterFoldersTargets) -> Result<(), String> {
    if image.arm64 {
        return Ok(());
    }
    crate::utils::arguments::forwards(image, targets.toggle_guild_folder, 3)
        .and(crate::utils::arguments::forwards(
            image,
            targets.set_guild_folder_expanded,
            3,
        ))
        .and(crate::utils::arguments::forwards(
            image,
            targets.collapse_all_guild_folders,
            1,
        ))
        .map_err(|refusal| refusal.describe("BetterFolders: hook target"))
}

pub fn locate_better_folders(image: &Image) -> Result<BetterFoldersTargets, String> {
    // A leaf getter has no unwind entry on Windows, its lea is its first instruction.
    let fns: BTreeSet<usize> = image
        .find(b"guild_folder_clicked")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .map(|site| image.function_start(site).unwrap_or(site))
        .collect();
    if fns.len() != 1 {
        return Err(format!(
            "guild_folder_clicked logger not unique ({} matches)",
            fns.len()
        ));
    }
    let logger = *fns.iter().next().unwrap();
    let track_fn = if image.call_refs(logger).is_empty() && image.callers(logger).is_empty() {
        // The name comes from an analytics event vtable, the tracker leas that vtable.
        let vtable = image
            .pointer_refs(logger)
            .into_iter()
            .flat_map(|slot| (1..8).map(move |k| slot - 8 * k))
            .find(|&slot| !image.lea_refs(slot).is_empty())
            .ok_or("guild_folder_clicked event vtable not found")?;
        let trackers: BTreeSet<usize> = image
            .lea_refs(vtable)
            .into_iter()
            .filter_map(|site| image.function_start(site))
            .collect();
        let [track_fn] = trackers.into_iter().collect::<Vec<_>>()[..] else {
            return Err("track_guild_folder_clicked not unique".to_owned());
        };
        track_fn
    } else {
        unique_caller(image, logger, "track_guild_folder_clicked")?
    };
    let toggle = unique_caller(image, track_fn, "toggle_guild_folder")?;
    let Some((ts, te)) = image.function_bounds(toggle) else {
        return Err("toggle_guild_folder missing bounds".to_owned());
    };
    let mut toggle_callees: BTreeSet<usize> = image
        .calls_in(ts, te)
        .into_iter()
        .map(|(_, c)| follow_tail_branches(image, c))
        .collect();
    for (_, c) in image.calls_in(ts, te) {
        toggle_callees.insert(c);
    }

    // Both `load_expanded_folders` and `save_expanded_folders` (called by `toggle`)
    // load the `"guilds_bar.expanded_folders"` pref descriptor via `ADRP+ADD`.
    // Its exact 3 `lea_refs` are `[collapse_all, save, load]`.
    let descs_in = |f: usize| -> BTreeSet<usize> {
        image
            .function_bounds(f)
            .map_or_else(Vec::new, |(s, e)| flow::references(image, s, e))
            .into_iter()
            .map(|(_, target)| target)
            .filter(|&target| {
                image
                    .slot(target, Slots::InImage)
                    .is_some_and(|name| image.read(name, 27) == Some(b"guilds_bar.expanded_folders"))
            })
            .collect()
    };
    if descs_in(toggle).is_empty() {
        let users: BTreeSet<usize> = image
            .callees(toggle, Callees::DIRECT_AND_SLOT_CALLS)
            .into_iter()
            .filter(|&f| !descs_in(f).is_empty())
            .collect();
        if let [set_expanded] = users.into_iter().collect::<Vec<_>>()[..] {
            // Both writers end with the same call on the client, `load` does not make it.
            let (start, end) = image
                .function_bounds(set_expanded)
                .ok_or("set_guild_folder_expanded missing bounds")?;
            let mut told = None;
            flow::walk::<()>(image, start, end, |insn, state| {
                if let Op::Call(target) = insn.op
                    && state.argument(0) == Value::Argument(0)
                {
                    told = match target {
                        Target::Direct(at) => Some(at),
                        Target::Slot(slot) => image.slot(slot, Slots::InCode),
                        Target::Register(_) | Target::Memory(_) => None,
                    };
                }
                ControlFlow::Continue(())
            });
            let desc = descs_in(set_expanded);
            let writers: BTreeSet<usize> = told
                .into_iter()
                .flat_map(|f| image.callers(f))
                .filter_map(|site| image.function_start(site))
                .filter(|&f| f != set_expanded && descs_in(f) == desc)
                .collect();
            let [collapse_all] = writers.iter().copied().collect::<Vec<_>>()[..] else {
                return Err(format!(
                    "collapse_all_guild_folders not unique ({} matches)",
                    writers.len()
                ));
            };
            return Ok(BetterFoldersTargets {
                toggle_guild_folder: toggle,
                collapse_all_guild_folders: collapse_all,
                set_guild_folder_expanded: set_expanded,
            });
        }
    }
    let pref_descs: BTreeSet<usize> = toggle_callees
        .iter()
        .chain([&toggle])
        .flat_map(|&f| descs_in(f))
        .collect();
    if pref_descs.len() != 1 {
        return Err(format!(
            "guilds_bar.expanded_folders pref descriptor not unique ({} matches)",
            pref_descs.len()
        ));
    }
    let desc = *pref_descs.iter().next().unwrap();
    let mut desc_users: Vec<usize> = image
        .lea_refs(desc)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    desc_users.sort_unstable();
    desc_users.dedup();
    let refs_desc = |f: usize| {
        image
            .function_bounds(f)
            .is_some_and(|(s, e)| flow::references(image, s, e).iter().any(|&(_, at)| at == desc))
    };
    // The first call after the descriptor is read is its setter.
    let setter_after_desc = |(s, e): (usize, usize)| {
        let (read, _) = flow::references(image, s, e).into_iter().find(|&(_, at)| at == desc)?;
        image
            .branches(read, e, Callees::CALLS)
            .first()
            .map(|&(_, target)| target)
    };
    // `load` is inlined into `toggle` and `set_expanded`, which both call `save`.
    let saves: Vec<usize> = toggle_callees
        .iter()
        .copied()
        .filter(|&c| !(ts..te).contains(&c) && refs_desc(c))
        .collect();
    if !desc_users.iter().any(|f| toggle_callees.contains(f)) && !saves.is_empty() {
        let [save] = saves[..] else {
            return Err(format!("save_expanded_folders not unique ({} matches)", saves.len()));
        };
        let set_expanded_hits: BTreeSet<usize> = image
            .callers(save)
            .into_iter()
            .filter_map(|site| image.function_start(site))
            .filter(|&f| f != toggle && refs_desc(f))
            .collect();
        let [set_expanded] = set_expanded_hits.iter().copied().collect::<Vec<_>>()[..] else {
            return Err(format!(
                "set_guild_folder_expanded not unique ({} matches)",
                set_expanded_hits.len()
            ));
        };
        // `collapse_all` writes the pref through the same setter as `save`.
        let setter = image
            .function_bounds(save)
            .and_then(setter_after_desc)
            .ok_or("guilds_bar.expanded_folders setter not found")?;
        let collapse_hits: BTreeSet<usize> = image
            .callers(setter)
            .into_iter()
            .filter_map(|site| image.function_start(site))
            .filter(|&f| f != save && f != set_expanded && f != toggle && refs_desc(f))
            .collect();
        let [collapse_all] = collapse_hits.iter().copied().collect::<Vec<_>>()[..] else {
            return Err(format!(
                "collapse_all_guild_folders not unique ({} matches)",
                collapse_hits.len()
            ));
        };
        return Ok(BetterFoldersTargets {
            toggle_guild_folder: toggle,
            collapse_all_guild_folders: collapse_all,
            set_guild_folder_expanded: set_expanded,
        });
    }
    if desc_users.len() == 1 {
        let mut setters = BTreeSet::new();
        for &save in toggle_callees
            .iter()
            .filter(|&&c| c != desc_users[0] && !(ts..te).contains(&c))
        {
            setters.extend(image.function_bounds(save).and_then(setter_after_desc));
        }
        if let [setter] = setters.into_iter().collect::<Vec<_>>()[..] {
            desc_users = image
                .callers(setter)
                .into_iter()
                .filter_map(|site| image.function_start(site))
                .collect();
            desc_users.sort_unstable();
            desc_users.dedup();
        }
    }
    if let [load] = desc_users[..] {
        // On Windows only `load` leas the descriptor, the writers copy it with plain loads.
        let load_callees = external_callees_of(image, load);
        let mut writers = Vec::new();
        for &save in toggle_callees.iter().filter(|&&c| load_callees.contains(&c)) {
            let sites = image.call_refs(save);
            if sites.len() > 16 {
                continue;
            }
            for f in sites.into_iter().filter_map(|site| image.function_start(site)) {
                if f != load && f != toggle && refs_desc(f) {
                    writers.push(f);
                }
            }
        }
        writers.sort_unstable();
        writers.dedup();
        let (set_expanded_hits, collapse_hits): (Vec<usize>, Vec<usize>) = writers
            .into_iter()
            .partition(|&f| external_callees_of(image, f).contains(&load));
        let [collapse_all] = collapse_hits[..] else {
            return Err(format!(
                "collapse_all_guild_folders not unique ({} matches)",
                collapse_hits.len()
            ));
        };
        let [set_expanded] = set_expanded_hits[..] else {
            return Err(format!(
                "set_guild_folder_expanded not unique ({} matches)",
                set_expanded_hits.len()
            ));
        };
        return Ok(BetterFoldersTargets {
            toggle_guild_folder: toggle,
            collapse_all_guild_folders: collapse_all,
            set_guild_folder_expanded: set_expanded,
        });
    }
    let mut set_expanded_hits = Vec::new();
    for &user in &desc_users {
        let mut callers: Vec<usize> = image
            .call_refs(user)
            .into_iter()
            .filter_map(|site| image.function_start(site))
            .collect();
        callers.sort_unstable();
        callers.dedup();
        if callers.len() == 2 && callers.contains(&toggle) {
            for c in callers {
                if c != toggle {
                    set_expanded_hits.push(c);
                }
            }
        }
    }
    set_expanded_hits.sort_unstable();
    set_expanded_hits.dedup();
    if set_expanded_hits.is_empty() {
        // Newer builds inline `load` too. It starts with the toggle's first call, and collapse_all, which only
        // writes, does not make it.
        let read = image.calls_in(ts, te).first().map(|&(_, c)| c);
        let (readers, writers): (Vec<usize>, Vec<usize>) = desc_users
            .iter()
            .copied()
            .filter(|&f| f != toggle)
            .partition(|&f| read.is_some_and(|read| external_callees_of(image, f).contains(&read)));
        if let [collapse_all] = writers[..] {
            let written = external_callees_of(image, collapse_all);
            let both: Vec<usize> = readers
                .into_iter()
                .filter(|&f| external_callees_of(image, f).iter().any(|c| written.contains(c)))
                .collect();
            if let [set_expanded] = both[..] {
                return Ok(BetterFoldersTargets {
                    toggle_guild_folder: toggle,
                    collapse_all_guild_folders: collapse_all,
                    set_guild_folder_expanded: set_expanded,
                });
            }
        }
    }
    let [set_expanded] = set_expanded_hits[..] else {
        return Err(format!(
            "set_guild_folder_expanded not unique ({} matches)",
            set_expanded_hits.len()
        ));
    };

    // `collapse_all` only writes, so it calls nothing the toggle-called `save` and `load` don't.
    let written: BTreeSet<usize> = desc_users
        .iter()
        .filter(|f| toggle_callees.contains(f))
        .flat_map(|&f| external_callees_of(image, f))
        .collect();
    let expanded_body = follow_tail_branches(image, set_expanded);
    let reader = image.function_bounds(expanded_body).and_then(setter_after_desc);
    let not_called_by_toggle: Vec<usize> = desc_users
        .iter()
        .copied()
        .filter(|&f| {
            f != toggle
                && f != set_expanded
                && !toggle_callees.contains(&f)
                && reader.is_none_or(|target| image.function_bounds(f).and_then(setter_after_desc) != Some(target))
                && external_callees_of(image, f).iter().all(|c| written.contains(c))
        })
        .collect();
    let [collapse_all] = not_called_by_toggle[..] else {
        return Err(format!(
            "collapse_all_guild_folders not unique ({} matches)",
            not_called_by_toggle.len()
        ));
    };

    Ok(BetterFoldersTargets {
        toggle_guild_folder: toggle,
        collapse_all_guild_folders: collapse_all,
        set_guild_folder_expanded: set_expanded,
    })
}

fn better_folders_close_others() -> bool {
    settings_model::get_or("plugins.BetterFolders.enabled", false)
        && settings_model::get_or("plugins.BetterFolders.closeOthers", false)
}

extern "C" fn toggle_guild_folder_detour(client: *mut c_void, folder_id: u64, was_expanded: u8) -> u8 {
    if was_expanded == 0 && !client.is_null() && better_folders_close_others() {
        let collapse = COLLAPSE_ALL_FOLDERS_FN.load(Ordering::Acquire);
        if collapse != 0 {
            let f: extern "C" fn(*mut c_void) = unsafe { std::mem::transmute(collapse) };
            f(client);
        }
    }
    let orig = TOGGLE_FOLDER_TRAMP.load(Ordering::Acquire);
    let f: extern "C" fn(*mut c_void, u64, u8) -> u8 = unsafe { std::mem::transmute(orig) };
    f(client, folder_id, was_expanded)
}

extern "C" fn set_guild_folder_expanded_detour(client: *mut c_void, folder_id: u64, expanded: u8) {
    if expanded != 0 && !client.is_null() && better_folders_close_others() {
        let collapse = COLLAPSE_ALL_FOLDERS_FN.load(Ordering::Acquire);
        if collapse != 0 {
            let f: extern "C" fn(*mut c_void) = unsafe { std::mem::transmute(collapse) };
            f(client);
        }
    }
    let orig = SET_FOLDER_EXP_TRAMP.load(Ordering::Acquire);
    let f: extern "C" fn(*mut c_void, u64, u8) = unsafe { std::mem::transmute(orig) };
    f(client, folder_id, expanded);
}

#[cfg(target_arch = "aarch64")]
pub fn install(image: &Image) -> String {
    match locate_better_folders(image) {
        Ok(targets) => {
            COLLAPSE_ALL_FOLDERS_FN.store(targets.collapse_all_guild_folders, Ordering::Release);
            let ha = unsafe {
                Hook::install(
                    targets.toggle_guild_folder,
                    toggle_guild_folder_detour as *const () as usize,
                    &TOGGLE_FOLDER_TRAMP,
                )
            };
            let hb = unsafe {
                Hook::install(
                    targets.set_guild_folder_expanded,
                    set_guild_folder_expanded_detour as *const () as usize,
                    &SET_FOLDER_EXP_TRAMP,
                )
            };
            match (ha, hb) {
                (Ok(ha), Ok(hb)) => {
                    std::mem::forget(ha);
                    std::mem::forget(hb);
                    format!(
                        "BetterFolders: hooked toggle at {:#x}, set_expanded at {:#x} (collapse_all={:#x})",
                        targets.toggle_guild_folder - image.base,
                        targets.set_guild_folder_expanded - image.base,
                        targets.collapse_all_guild_folders - image.base,
                    )
                }
                (ra, rb) => format!("BetterFolders: hook failed (toggle={:?}, set={:?})", ra.err(), rb.err()),
            }
        }
        Err(e) => format!("BetterFolders: {e}"),
    }
}

#[cfg(target_arch = "x86_64")]
pub fn install(image: &Image) -> String {
    match locate_better_folders(image) {
        Ok(t) => match hookable(image, &t) {
            Ok(()) => {
                COLLAPSE_ALL_FOLDERS_FN.store(t.collapse_all_guild_folders, Ordering::Release);
                // SAFETY: found from the folder click logger, the detours forward all three arguments.
                match unsafe {
                    Hook::install_all(&[
                        (
                            t.toggle_guild_folder,
                            toggle_guild_folder_detour as *const () as usize,
                            &TOGGLE_FOLDER_TRAMP,
                        ),
                        (
                            t.set_guild_folder_expanded,
                            set_guild_folder_expanded_detour as *const () as usize,
                            &SET_FOLDER_EXP_TRAMP,
                        ),
                    ])
                } {
                    Ok(()) => format!(
                        "BetterFolders: hooked toggle at {:#x}, set_expanded at {:#x} (collapse_all={:#x})",
                        t.toggle_guild_folder - image.base,
                        t.set_guild_folder_expanded - image.base,
                        t.collapse_all_guild_folders - image.base,
                    ),
                    Err((idx, e)) => format!("BetterFolders: hook {idx} failed: {e}"),
                }
            }
            Err(refusal) => refusal,
        },
        Err(e) => format!("BetterFolders: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_x86_sites() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            if image.arm64 {
                continue;
            }
            let at = |address: usize| Address(address - image.base);
            let mut pins = Pins::open(&image, "better_folders");
            let folders = locate_better_folders(&image).ok().filter(|t| {
                use crate::utils::arguments::forwards;
                forwards(&image, t.toggle_guild_folder, 3)
                    .and(forwards(&image, t.set_guild_folder_expanded, 3))
                    .and(forwards(&image, t.collapse_all_guild_folders, 1))
                    .is_ok()
            });
            pins.pin("toggle", folders.map(|t| at(t.toggle_guild_folder)));
            pins.pin("set_expanded", folders.map(|t| at(t.set_guild_folder_expanded)));
            pins.pin("collapse_all", folders.map(|t| at(t.collapse_all_guild_folders)));
        }
    }

    #[test]
    fn locates_the_arm64_hooks() {
        use crate::utils::pins::{Address, Pins};
        let Some((_mem, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_MACHO") else {
            return;
        };
        let at = |address: usize| Address(address - image.base);
        let mut pins = Pins::open(&image, "better_folders");
        let folders = locate_better_folders(&image).expect("BetterFolders");
        assert!(folders.toggle_guild_folder > image.base);
        assert!(folders.collapse_all_guild_folders > image.base);
        assert!(folders.set_guild_folder_expanded > image.base);
        pins.pin("toggle", at(folders.toggle_guild_folder));
        pins.pin("set_expanded", at(folders.set_guild_folder_expanded));
        pins.pin("collapse_all", at(folders.collapse_all_guild_folders));
    }
}
