use std::sync::Mutex;

use iced_x86::{Decoder, DecoderOptions};
use serde_json::Value;

use crate::utils::arm64::{self, Ins};
use crate::utils::image::Image;

struct Site {
    addr: usize,
    original: Vec<u8>,
    replace: Vec<u8>,
}

struct Patched {
    plugin: String,
    sites: Vec<Site>,
    applied: bool,
}

static PATCHED: Mutex<Vec<Patched>> = Mutex::new(Vec::new());

const PLATFORM: &str = if cfg!(windows) {
    "windows"
} else if cfg!(target_os = "macos") {
    "macos"
} else {
    "linux"
};
// A match needs this many fixed bytes in a row. With fewer, close to every
// address in the code is a candidate.
const FIXED_RUN: usize = 4;

// A stretch of code, as (address, length).
type Range = (usize, usize);

fn anchored(mask: &[bool]) -> bool {
    mask.split(|&fixed| !fixed).any(|run| run.len() >= FIXED_RUN)
}

// The plugin that declares a patch over part of this stretch, applied or not.
// A plugin that is off still holds its site, its restore would undo the other's bytes.
// Returned with the address of that patch.
fn owner(all: &[Patched], (addr, len): Range) -> Option<(&str, usize)> {
    all.iter().find_map(|patched| {
        patched
            .sites
            .iter()
            .find(|site| site.addr < addr + len && addr < site.addr + site.replace.len())
            .map(|site| (patched.plugin.as_str(), site.addr))
    })
}

fn hex(text: &str) -> Option<(Vec<u8>, Vec<bool>)> {
    let bytes: Option<Vec<(u8, bool)>> = text
        .split_whitespace()
        .map(|byte| {
            if byte == "??" {
                Some((0, false))
            } else {
                u8::from_str_radix(byte, 16).ok().map(|byte| (byte, true))
            }
        })
        .collect();
    bytes
        .filter(|bytes| !bytes.is_empty())
        .map(|bytes| bytes.into_iter().unzip())
}

// Functions that load the find string.
fn functions(image: &Image, text: &str) -> Vec<usize> {
    image
        .find(text.as_bytes())
        .into_iter()
        .flat_map(|string| image.lea_refs(string))
        .filter_map(|lea| image.function_start(lea))
        .collect()
}

// `skip: "load"`: the code that loads a find function's address is guarded by a
// conditional branch, the last one before the load. It is rewritten so the load
// is never reached: removed when it jumps to the load, made unconditional when it
// jumps past it. The branch is picked by reading the code before the load, so a
// patch of another plugin in that code is refused, it has changed what is read.
fn locate_skip(image: &Image, patch: &Value, taken: &[Range]) -> Result<Site, String> {
    if patch["skip"].as_str() != Some("load") {
        return Err("skip is not \"load\"".to_owned());
    }
    let text = patch["find"].as_str().ok_or("skip needs find")?;
    let mut sites: Vec<(usize, Vec<u8>)> = Vec::new();
    for load in functions(image, text)
        .into_iter()
        .flat_map(|function| image.lea_refs(function))
    {
        let Some(start) = image.function_start(load) else {
            continue;
        };
        let Some(code) = image.read(start, load - start) else {
            continue;
        };
        if let Some((addr, _)) = taken.iter().find(|&&(addr, len)| addr < load && start < addr + len) {
            return Err(format!("another plugin declares a patch in this code at {addr:#x}"));
        }
        let (at, replace) = if image.arm64 {
            let branch = code
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
                .filter_map(|(i, bytes)| {
                    let at = start + i * 4;
                    let word = u32::from_le_bytes(*bytes);
                    match arm64::decode(word, at) {
                        Ins::BCond { target, .. } | Ins::Cbz { target, .. } | Ins::Tbz { target, .. } => {
                            Some((at, target))
                        }
                        _ => None,
                    }
                })
                .next_back();
            let Some((at, target)) = branch else { continue };
            let replace = if target <= load {
                arm64::NOP.to_le_bytes().to_vec()
            } else {
                let Some(branch) = arm64::encode_b(at, target) else {
                    continue;
                };
                branch.to_le_bytes().to_vec()
            };
            (at, replace)
        } else {
            let branch = Decoder::with_ip(64, code, start as u64, DecoderOptions::NONE)
                .into_iter()
                .filter(|ins| {
                    matches!(
                        image.read(ins.ip() as usize, 2),
                        Some([0x70..=0x7F, _] | [0x0F, 0x80..=0x8F])
                    )
                })
                .last();
            let Some(branch) = branch else { continue };
            let at = branch.ip() as usize;
            let replace = if branch.near_branch_target() as usize <= load {
                vec![0x90; branch.len()]
            } else {
                match image.read(at, 2) {
                    Some([0x70..=0x7F, _]) => vec![0xEB],
                    Some([0x0F, 0x80..=0x8F]) => vec![0x90, 0xE9],
                    _ => continue,
                }
            };
            (at, replace)
        };
        if !sites.iter().any(|(site, _)| *site == at) {
            sites.push((at, replace));
        }
    }
    let [(addr, replace)] = &sites[..] else {
        return Err(format!("skip found {} times", sites.len()));
    };
    let original = image
        .read(*addr, replace.len())
        .ok_or("skip is outside the image")?
        .to_vec();
    Ok(Site {
        addr: *addr,
        original,
        replace: replace.clone(),
    })
}

fn locate(image: &Image, platform: &str, patch: &Value, taken: &[Range]) -> Result<Site, String> {
    if !patch["skip"].is_null() {
        return locate_skip(image, patch, taken);
    }
    let pattern = patch["match"][platform].as_str().ok_or("match is not a string")?;
    let (needle, mask) = hex(pattern).ok_or("match is not hex bytes")?;
    if !anchored(&mask) {
        return Err(format!("match needs {FIXED_RUN} fixed bytes in a row"));
    }
    let replace = hex(patch["replace"].as_str().unwrap_or_default())
        .filter(|(_, mask)| mask.iter().all(|&known| known))
        .ok_or("replace is not hex bytes")?
        .0;
    if replace.len() > needle.len() {
        return Err("replace is longer than match".to_owned());
    }
    let mut found = image.code().ok_or("no code section")?.find_masked(&needle, &mask);
    if let Some(text) = patch["find"].as_str() {
        let functions = functions(image, text);
        // A run of four ?? is taken as a rip relative operand ending the instruction.
        found.retain(|&site| {
            image
                .function_start(site)
                .is_some_and(|function| functions.contains(&function))
                || mask
                    .windows(4)
                    .enumerate()
                    .filter(|(_, run)| run.iter().all(|&known| !known))
                    .any(|(at, _)| {
                        functions.contains(
                            &site
                                .wrapping_add(at + 4)
                                .wrapping_add(image.read_i32(site + at) as usize),
                        )
                    })
        });
    }
    let [addr] = found[..] else {
        return Err(format!("match found {} times", found.len()));
    };
    let original = image
        .read(addr, replace.len())
        .ok_or("match is outside the image")?
        .to_vec();
    Ok(Site {
        addr,
        original,
        replace,
    })
}

fn write(patched: &mut Patched, applied: bool) -> Result<(), String> {
    if patched.applied == applied {
        return Ok(());
    }
    fn bytes(site: &Site, applied: bool) -> &[u8] {
        if applied { &site.replace } else { &site.original }
    }
    for (written, site) in patched.sites.iter().enumerate() {
        // SAFETY: the site was matched in the host's code and the bytes are as long as the original.
        if unsafe { crate::utils::sys::write_code(site.addr, bytes(site, applied)) } {
            continue;
        }
        let mut restored = true;
        for earlier in patched.sites[..written].iter().rev() {
            // SAFETY: the same site, given back the bytes it held before this call.
            restored &= unsafe { crate::utils::sys::write_code(earlier.addr, bytes(earlier, !applied)) };
        }
        let rollback = if restored { "" } else { ", rollback incomplete" };
        return Err(format!("write at {:#x} failed{rollback}", site.addr));
    }
    patched.applied = applied;
    Ok(())
}

fn applying<'a>(patches: &'a [Value], platform: &'a str) -> impl Iterator<Item = (usize, &'a Value)> {
    patches
        .iter()
        .enumerate()
        .filter(move |(_, patch)| !patch["skip"].is_null() || !patch["match"][platform].is_null())
}

fn plan(image: &Image, platform: &str, all: &[Patched], patches: &[Value]) -> Vec<(usize, Result<Site, String>)> {
    let taken: Vec<Range> = all
        .iter()
        .flat_map(|patched| &patched.sites)
        .map(|site| (site.addr, site.replace.len()))
        .collect();
    applying(patches, platform)
        .map(|(index, patch)| {
            let site = locate(image, platform, patch, &taken).and_then(|site| {
                match owner(all, (site.addr, site.replace.len())) {
                    Some((other, at)) => Err(format!("{other} declares a patch at {at:#x}")),
                    None => Ok(site),
                }
            });
            (index, site)
        })
        .collect()
}

// No file I/O, so built-ins can patch from the entry point under the loader lock.
pub fn load(image: &Image, plugin: &str, patches: &[Value], enabled: bool) -> Option<String> {
    let mut all = PATCHED.lock().ok()?;
    if let Some(index) = all.iter().position(|patched| patched.plugin == plugin) {
        if let Err(err) = write(&mut all[index], false) {
            return Some(format!("{plugin}: old patches still applied, {err}"));
        }
        all.remove(index);
    }
    if patches.is_empty() {
        return None;
    }
    let mut status = Vec::new();
    let mut sites = Vec::new();
    for (index, site) in plan(image, PLATFORM, &all, patches) {
        match site {
            Ok(site) => {
                status.push(format!("patch {index} at {:#x}", site.addr));
                sites.push(site);
            }
            Err(err) => status.push(format!("patch {index} skipped, {err}")),
        }
    }
    let mut patched = Patched {
        plugin: plugin.to_owned(),
        sites,
        applied: false,
    };
    let written = write(&mut patched, enabled);
    all.push(patched);
    match written {
        Ok(()) => (!status.is_empty()).then(|| format!("{plugin}: {}", status.join("; "))),
        Err(err) => Some(format!("{plugin}: patches not applied, {err}")),
    }
}

pub fn toggle(plugin: &str, enabled: bool) {
    let Ok(mut all) = PATCHED.lock() else { return };
    let Some(patched) = all.iter_mut().find(|patched| patched.plugin == plugin) else {
        return;
    };
    let written = write(patched, enabled);
    drop(all);
    if let Err(err) = written {
        crate::log(&format!("{plugin}: patches left as they were, {err}"));
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction, Mnemonic, OpKind};

    use super::{PLATFORM, Patched, Site, anchored, functions, hex, locate, owner};
    use crate::utils::image::Image;
    use crate::utils::pins::{Byte, Pins};

    // Nothing is mapped in this image, so a search would fault.
    #[test]
    fn a_match_without_a_run_of_fixed_bytes_is_refused_before_any_search() {
        let image = Image::new(0, 0);
        for weak in ["??", "E8 ?? ?? ?? ??", "48 8B ?? 05 ?? 90 90 90"] {
            let patch = json!({ "match": { "windows": weak, "linux": weak, "macos": weak }, "replace": "90" });
            let refused = locate(&image, PLATFORM, &patch, &[]).err().unwrap();
            assert_eq!(refused, "match needs 4 fixed bytes in a row", "{weak}");
        }
    }

    #[test]
    fn four_fixed_bytes_in_a_row_anchor_a_match() {
        let mask = |text| hex(text).unwrap().1;
        assert!(anchored(&mask("?? 48 8B 05 90 ??")));
        assert!(anchored(&mask("48 8B 05 90")));
        assert!(!anchored(&mask("48 8B 05 ?? 90 90 90")));
    }

    #[test]
    fn a_stretch_another_plugin_patches_has_an_owner() {
        let site = |addr, len| Site {
            addr,
            original: vec![0x74; len],
            replace: vec![0x90; len],
        };
        let all = [
            Patched {
                plugin: "First".to_owned(),
                sites: vec![site(0x1000, 2)],
                applied: true,
            },
            Patched {
                plugin: "Second".to_owned(),
                sites: vec![site(0x2000, 5), site(0x3000, 1)],
                applied: false,
            },
        ];
        assert_eq!(owner(&all, (0x1000, 2)), Some(("First", 0x1000)));
        assert_eq!(owner(&all, (0x1001, 4)), Some(("First", 0x1000)));
        assert_eq!(owner(&all, (0x0ffe, 2)), None);
        assert_eq!(owner(&all, (0x1002, 6)), None);
        assert_eq!(owner(&all, (0x2004, 1)), Some(("Second", 0x2000)));
        assert_eq!(owner(&all, (0x2fff, 2)), Some(("Second", 0x3000)));
    }

    #[test]
    fn a_failed_write_puts_the_earlier_sites_back_and_stays_unapplied() {
        const UNMAPPED: usize = 8;
        let code = crate::utils::sys::alloc_exec(64);
        // SAFETY: memory we allocated, 64 bytes long.
        assert!(unsafe { crate::utils::sys::write_code(code, &[0x74, 0x06, 0x75, 0x02]) });
        let site = |addr: usize, original: &[u8], replace: &[u8]| super::Site {
            addr,
            original: original.to_vec(),
            replace: replace.to_vec(),
        };
        let mut patched = super::Patched {
            plugin: "Example".to_owned(),
            sites: vec![
                site(code, &[0x74, 0x06], &[0x90, 0x90]),
                site(code + 2, &[0x75], &[0xEB]),
                site(UNMAPPED, &[0x75], &[0xEB]),
            ],
            applied: false,
        };
        assert_eq!(super::write(&mut patched, true), Err("write at 0x8 failed".to_owned()));
        assert!(!patched.applied);
        // SAFETY: the four bytes written above.
        assert_eq!(
            unsafe { std::slice::from_raw_parts(code as *const u8, 4) },
            [0x74, 0x06, 0x75, 0x02]
        );

        patched.sites.pop();
        assert_eq!(super::write(&mut patched, true), Ok(()));
        // SAFETY: the same four bytes.
        assert_eq!(
            unsafe { std::slice::from_raw_parts(code as *const u8, 4) },
            [0x90, 0x90, 0xEB, 0x02]
        );
    }

    fn guards_the_load(image: &Image, text: &str, site: &Site) -> Result<(), String> {
        let start = image
            .function_start(site.addr)
            .ok_or("the site is outside every function")?;
        let mut loads: Vec<usize> = functions(image, text)
            .into_iter()
            .flat_map(|function| image.lea_refs(function))
            .filter(|&load| image.function_start(load) == Some(start))
            .collect();
        loads.sort_unstable();
        loads.dedup();
        if let Some(earlier) = loads.iter().find(|&&load| load < site.addr) {
            return Err(format!("a load at {earlier:#x} sits before the site"));
        }
        let [load] = loads[..] else {
            return Err(format!("{} loads follow the site in its function", loads.len()));
        };
        let code = image
            .read(site.addr, load - site.addr)
            .ok_or("the code before the load is unreadable")?;
        if image.arm64 {
            let instructions: Vec<(usize, crate::utils::arm64::Ins)> = code
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
                .map(|(i, bytes)| {
                    let at = site.addr + i * 4;
                    (at, crate::utils::arm64::decode(u32::from_le_bytes(*bytes), at))
                })
                .collect();
            let target = match instructions.first().map(|&(_, ins)| ins) {
                Some(
                    crate::utils::arm64::Ins::BCond { target, .. }
                    | crate::utils::arm64::Ins::Cbz { target, .. }
                    | crate::utils::arm64::Ins::Tbz { target, .. },
                ) => target,
                _ => return Err("the site is not a conditional branch".to_owned()),
            };
            if instructions[1..].iter().any(|&(_, ins)| {
                matches!(
                    ins,
                    crate::utils::arm64::Ins::BCond { .. }
                        | crate::utils::arm64::Ins::Cbz { .. }
                        | crate::utils::arm64::Ins::Tbz { .. }
                )
            }) {
                return Err("another conditional branch sits between the site and the load".to_owned());
            }
            let after = site.addr + 4;
            if site.replace == crate::utils::arm64::NOP.to_le_bytes() {
                if !(after < target && target <= load) {
                    return Err(format!(
                        "the branch to {target:#x} does not jump toward the load at {load:#x}"
                    ));
                }
                let leaves = instructions.iter().any(|&(at, ins)| {
                    (after..target).contains(&at)
                        && match ins {
                            crate::utils::arm64::Ins::Ret | crate::utils::arm64::Ins::Brk => true,
                            crate::utils::arm64::Ins::B(dest) => !(site.addr..=load).contains(&dest),
                            _ => false,
                        }
                });
                return if leaves {
                    Ok(())
                } else {
                    Err("the code the removed branch falls into does not leave before the load".to_owned())
                };
            }
            if target > load
                && crate::utils::arm64::encode_b(site.addr, target)
                    .is_some_and(|word| site.replace == word.to_le_bytes())
            {
                return Ok(());
            }
            return Err(format!(
                "{:02X?} does not turn the branch to {target:#x} into a jump past the load at {load:#x}",
                site.replace
            ));
        }
        let instructions: Vec<Instruction> = Decoder::with_ip(64, code, site.addr as u64, DecoderOptions::NONE)
            .into_iter()
            .collect();
        let branch = instructions[0];
        if !branch.is_jcc_short_or_near() {
            return Err("the site is not a conditional branch".to_owned());
        }
        if instructions[1..].iter().any(Instruction::is_jcc_short_or_near) {
            return Err("another conditional branch sits between the site and the load".to_owned());
        }
        let (_, end) = image
            .function_bounds(site.addr)
            .ok_or("the site is outside every function")?;
        let body = image.read(start, end - start).ok_or("the function is unreadable")?;
        let whole: Vec<Instruction> = Decoder::with_ip(64, body, start as u64, DecoderOptions::NONE)
            .into_iter()
            .collect();
        let load_end = whole
            .iter()
            .find(|ins| ins.ip() as usize == load)
            .map(|ins| ins.next_ip() as usize)
            .ok_or("the load does not decode from the function start")?;
        if let Some(indirect) = whole
            .iter()
            .find(|ins| ins.flow_control() == FlowControl::IndirectBranch)
        {
            return Err(format!(
                "the function jumps through a register or memory at {:#x}",
                indirect.ip()
            ));
        }
        if let Some(other) = whole.iter().find(|ins| {
            ins.ip() as usize != site.addr
                && ins.op0_kind() == OpKind::NearBranch64
                && ins.mnemonic() != Mnemonic::Call
                && (site.addr + 1..=load_end).contains(&(ins.near_branch_target() as usize))
        }) {
            return Err(format!(
                "the branch at {:#x} also lands between the site and the load",
                other.ip()
            ));
        }
        let target = branch.near_branch_target() as usize;
        let after = site.addr + branch.len();
        let short = branch.len() == 2;
        match &site.replace[..] {
            nops if nops.iter().all(|&byte| byte == 0x90) && nops.len() == branch.len() => {
                if !(after < target && target <= load) {
                    return Err(format!(
                        "the branch to {target:#x} does not jump toward the load at {load:#x}"
                    ));
                }
                let leaves = instructions.iter().any(|ins| {
                    (after..target).contains(&(ins.ip() as usize))
                        && match ins.flow_control() {
                            FlowControl::Return => true,
                            FlowControl::UnconditionalBranch => {
                                !(site.addr..=load).contains(&(ins.near_branch_target() as usize))
                            }
                            _ => false,
                        }
                });
                if leaves {
                    Ok(())
                } else {
                    Err("the code the removed branch falls into does not leave before the load".to_owned())
                }
            }
            [0xEB] if short && target > load => Ok(()),
            [0x90, 0xE9] if !short && target > load => Ok(()),
            replace => Err(format!(
                "{replace:02X?} does not turn the branch to {target:#x} into a jump past the load at {load:#x}"
            )),
        }
    }

    // The branch before the gate screen's load; a new branch in between would be
    // picked silently, so the sites are pinned here.
    #[test]
    fn skip_finds_the_gate_branch() {
        let patch = json!({ "find": "This client is only available for select users", "skip": "load" });
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let site = locate(&image, PLATFORM, &patch, &[]).unwrap();
            assert_eq!(site.original.len(), site.replace.len(), "{variable}");
            assert_eq!(
                guards_the_load(&image, patch["find"].as_str().unwrap(), &site),
                Ok(()),
                "{variable}"
            );
            let mut pins = Pins::open(&image, "declared.gate_skip");
            pins.address("site", site.addr);
            pins.list("original", site.original.iter().copied().map(Byte));
            pins.list("replace", site.replace.iter().copied().map(Byte));
            drop(pins);

            let taken = [(site.addr, site.replace.len())];
            let refused = locate(&image, PLATFORM, &patch, &taken).err().unwrap();
            let at = format!("{:#x}", site.addr);
            assert_eq!(
                refused,
                format!("another plugin declares a patch in this code at {at}"),
                "{variable}"
            );

            let bytes: Vec<String> = image
                .read(site.addr - 1, 24)
                .unwrap()
                .iter()
                .map(|byte| format!("{byte:02X}"))
                .collect();
            let same = json!({
                "match": { "windows": bytes.join(" "), "linux": bytes.join(" "), "macos": bytes.join(" ") },
                "replace": "90 90"
            });
            let load =
                |plugin, patch: &serde_json::Value| super::load(&image, plugin, std::slice::from_ref(patch), false);
            assert_eq!(
                load("TestGateFirst", &patch).unwrap(),
                format!("TestGateFirst: patch 0 at {at}")
            );
            assert_eq!(
                load("TestGateSecond", &patch).unwrap(),
                format!("TestGateSecond: patch 0 skipped, another plugin declares a patch in this code at {at}")
            );
            assert_eq!(
                load("TestGateThird", &same).unwrap(),
                format!("TestGateThird: patch 0 skipped, TestGateFirst declares a patch at {at}")
            );
            for plugin in ["TestGateFirst", "TestGateSecond", "TestGateThird"] {
                assert!(super::load(&image, plugin, &[], false).is_none());
            }
        }
    }
}
