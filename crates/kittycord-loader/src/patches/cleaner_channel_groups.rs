use std::sync::Mutex;

use iced_x86::{Code, MemorySize, Mnemonic};

use super::locate::{LivePatchTarget, functions_referencing, read_u32, x86_code, x86_has_immediate};
use crate::api::settings_model;
use crate::utils::arm64::{self, Ins};
use crate::utils::image::Image;

// Live-patchable `(addr, orig_word, enabled_word)` for CleanerChannelGroups.
static CLEANER_GROUPS_SITE: Mutex<Option<(usize, u32, u32)>> = Mutex::new(None);

pub fn locate_cleaner_channel_groups(image: &Image) -> Result<LivePatchTarget, String> {
    if !image.arm64 {
        // `cmp byte [is_unread], 0; jne visible` after the kind mask: the jne jumps to the next instruction.
        let mut hits = Vec::new();
        for (fs, fe) in image.functions_in_file(b"libdiscord/crates/channels/src/lib.rs") {
            let code = x86_code(image, fs, fe);
            for (i, ins) in code.iter().enumerate() {
                let Some([bt, _, cmp, jne]) = code.get(i + 1..i + 5) else {
                    continue;
                };
                if ins.mnemonic() != Mnemonic::Mov
                    || !x86_has_immediate(ins, 0x29dc21)
                    || bt.mnemonic() != Mnemonic::Bt
                    || cmp.mnemonic() != Mnemonic::Cmp
                    || cmp.memory_size() != MemorySize::UInt8
                    || !x86_has_immediate(cmp, 0)
                {
                    continue;
                }
                let at = jne.ip() as usize;
                let site = match jne.code() {
                    Code::Jne_rel8_64 => at,
                    Code::Jne_rel32_64 => at + 2,
                    _ => continue,
                };
                if let Some(orig_word) = read_u32(image, site) {
                    hits.push(LivePatchTarget {
                        site,
                        orig_word,
                        enabled_word: if site == at { orig_word & 0xffff_00ff } else { 0 },
                    });
                }
            }
        }
        return match hits[..] {
            [only] => Ok(only),
            _ => Err(format!(
                "collapsed-category unread guard not unique ({} matches)",
                hits.len()
            )),
        };
    }
    let cat_menus = functions_referencing(image, b"COLLAPSE_CATEGORY");
    if cat_menus.len() != 1 {
        return Err(format!(
            "COLLAPSE_CATEGORY menu not unique ({} matches)",
            cat_menus.len()
        ));
    }
    let cat_menu = *cat_menus.iter().next().unwrap();
    let Some((ms, me)) = image.function_bounds(cat_menu) else {
        return Err("COLLAPSE_CATEGORY menu missing bounds".to_owned());
    };
    let mut vis_fns = Vec::new();
    let mut direct_callees: Vec<usize> = image.calls_in(ms, me).into_iter().map(|(_, c)| c).collect();
    direct_callees.sort_unstable();
    direct_callees.dedup();
    let mut bodies = image.functions_in_file(b"libdiscord/crates/channels/src/lib.rs");
    for callee in direct_callees {
        bodies.extend(
            image
                .call_refs(callee)
                .into_iter()
                .filter_map(|site| image.function_bounds(site)),
        );
    }
    for (fs, fe) in bodies {
        // Check for the `0x0029dc21` text/announcement/forum channel-type bitmask
        // (`movz wR, #0xdc21` + `movk wR, #0x29, lsl #16`).
        let mut pc = fs;
        while pc + 8 <= fe {
            if let (Some(w0), Some(w1)) = (read_u32(image, pc), read_u32(image, pc + 4))
                && let (
                    Ins::Mov { rd: r0, imm: 0xdc21 },
                    Ins::Movk {
                        rd: r1,
                        imm: 0x0029,
                        shift: 16,
                    },
                ) = (arm64::decode(w0, pc), arm64::decode(w1, pc + 4))
                && r0 == r1
            {
                vis_fns.push((fs, fe, pc + 4));
                break;
            }
            pc += 4;
        }
    }
    vis_fns.sort_unstable();
    vis_fns.dedup();
    let mut guard_tbz = 2;
    if vis_fns.len() > 1 {
        vis_fns.retain(|&(_, fe, movk_pc)| {
            (movk_pc + 4..(movk_pc + 96).min(fe))
                .step_by(4)
                .find_map(|pc| match arm64::decode(read_u32(image, pc)?, pc) {
                    Ins::Tbz {
                        rt,
                        bit: 0,
                        nonzero: false,
                        ..
                    } => Some((pc, rt)),
                    _ => None,
                })
                .is_some_and(|(pc, rt)| {
                    read_u32(image, pc - 4).is_some_and(|w| match arm64::decode(w, pc - 4) {
                        Ins::Load {
                            rt: loaded,
                            size: 1,
                            simd: false,
                            ..
                        } => loaded == rt,
                        _ => false,
                    })
                })
        });
        guard_tbz = 1;
    }
    let [(fs, fe, movk_pc)] = vis_fns[..] else {
        return Err(format!(
            "collapsed-category visibility pass not unique ({} matches)",
            vis_fns.len()
        ));
    };
    let _ = fs;
    // After `movk wR, #0x29, lsl #16`, the 2nd `TBZ w?, #0, +delta` (preceded by `LDRB`)
    // is the `if !is_unread { hide_in_collapsed }` guard.
    let mut tbz_count = 0usize;
    let mut pc = movk_pc + 4;
    let scan_end = (movk_pc + 96).min(fe);
    while pc + 4 <= scan_end {
        if let Some(w) = read_u32(image, pc)
            && let Ins::Tbz {
                bit: 0,
                nonzero: false,
                target,
                ..
            } = arm64::decode(w, pc)
        {
            tbz_count += 1;
            if tbz_count == guard_tbz {
                let enabled_word = arm64::encode_b(pc, target)
                    .ok_or_else(|| format!("CleanerChannelGroups: out-of-range TBZ target {target:#x}"))?;
                return Ok(LivePatchTarget {
                    site: pc,
                    orig_word: w,
                    enabled_word,
                });
            }
        }
        pc += 4;
    }
    Err("CleanerChannelGroups: unread TBZ guard not found".to_owned())
}

fn apply_cleaner_channel_groups() {
    let site = *CLEANER_GROUPS_SITE.lock().unwrap_or_else(|e| e.into_inner());
    let Some((addr, orig_word, enabled_word)) = site else {
        return;
    };
    let enabled = settings_model::get_or("plugins.CleanerChannelGroups.enabled", false);
    let word = if enabled { enabled_word } else { orig_word };
    let _ = unsafe { crate::utils::sys::write_code(addr, &word.to_le_bytes()) };
}

fn on_cleaner_groups_setting_change(path: &str) {
    if path == "plugins.CleanerChannelGroups.enabled" {
        apply_cleaner_channel_groups();
    }
}

pub fn install(image: &Image) -> String {
    match locate_cleaner_channel_groups(image) {
        Ok(target) => {
            *CLEANER_GROUPS_SITE.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((target.site, target.orig_word, target.enabled_word));
            apply_cleaner_channel_groups();
            settings_model::on_change(on_cleaner_groups_setting_change);
            format!(
                "CleanerChannelGroups: patched collapsed-category unread guard at {:#x}",
                target.site - image.base
            )
        }
        Err(e) => format!("CleanerChannelGroups: {e}"),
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
            let mut pins = Pins::open(&image, "cleaner_channel_groups");
            pins.pin(
                "unread_guard",
                locate_cleaner_channel_groups(&image).ok().map(|t| at(t.site)),
            );
        }
    }

    #[test]
    fn locates_the_arm64_hooks() {
        let Some((_mem, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_MACHO") else {
            return;
        };
        let cleaner = locate_cleaner_channel_groups(&image).expect("CleanerChannelGroups");
        assert!(cleaner.site > image.base && cleaner.orig_word != cleaner.enabled_word);
        crate::utils::pins::Pins::open(&image, "cleaner_channel_groups").address("unread_guard", cleaner.site);
    }
}
