use std::ops::ControlFlow;
use std::sync::Mutex;

use super::locate::{LivePatchTarget, functions_referencing, read_u32};
use crate::api::settings_model;
use crate::utils::arm64;
use crate::utils::flow::{self, Value};
use crate::utils::image::Image;
use crate::utils::ops::{Cond, Op};

// Live-patchable `(addr, orig_word, enabled_word)` for PlainFolderIcon.
static PLAIN_FOLDER_SITE: Mutex<Option<(usize, u32, u32)>> = Mutex::new(None);

pub fn locate_plain_folder_icon(image: &Image) -> Result<LivePatchTarget, String> {
    let fns = functions_referencing(image, b"rail-folder");
    if fns.len() != 1 {
        return Err(format!("rail-folder renderer not unique ({} matches)", fns.len()));
    }
    let rf = *fns.iter().next().unwrap();
    let Some((fs, fe)) = image.function_bounds(rf) else {
        return Err("rail-folder renderer missing bounds".to_owned());
    };
    let one = |value| match value {
        Value::Constant(bits) => bits == u64::from(1.0f32.to_bits()),
        Value::Static(at) => read_u32(image, at) == Some(1.0f32.to_bits()),
        _ => false,
    };
    let mut hits = Vec::new();
    flow::walk::<()>(image, fs, fe, |insn, state| {
        if let Op::Branch(target) = insn.op
            && let Some(test) = state.float_test(insn)
            && test.size == 4
            && test.cond == Cond::GreaterOrEqual
            && one(test.rhs)
            && let Some(orig_word) = read_u32(image, insn.at)
        {
            // `jae` becomes `jmp` to the same target: `0f 83` to `90 e9` or `73` to `eb`, same rel.
            let enabled_word = match (image.arm64, insn.len) {
                (true, _) => arm64::encode_b(insn.at, target),
                (false, 6) => Some((orig_word & 0xffff_0000) | 0xe990),
                (false, 2) => Some((orig_word & 0xffff_ff00) | 0xeb),
                _ => None,
            };
            if let Some(enabled_word) = enabled_word {
                hits.push(LivePatchTarget {
                    site: insn.at,
                    orig_word,
                    enabled_word,
                });
            }
        }
        ControlFlow::Continue(())
    });
    hits.dedup_by_key(|t| t.site);
    match hits[..] {
        [only] => Ok(only),
        _ => Err(format!(
            "rail-folder plain icon branch not unique ({} matches)",
            hits.len()
        )),
    }
}

fn apply_plain_folder_icon() {
    let site = *PLAIN_FOLDER_SITE.lock().unwrap_or_else(|e| e.into_inner());
    let Some((addr, orig_word, enabled_word)) = site else {
        return;
    };
    let enabled = settings_model::get_or("plugins.PlainFolderIcon.enabled", false);
    let word = if enabled { enabled_word } else { orig_word };
    let _ = unsafe { crate::utils::sys::write_code(addr, &word.to_le_bytes()) };
}

fn on_plain_folder_setting_change(path: &str) {
    if path == "plugins.PlainFolderIcon.enabled" {
        apply_plain_folder_icon();
    }
}

pub fn install(image: &Image) -> String {
    match locate_plain_folder_icon(image) {
        Ok(target) => {
            *PLAIN_FOLDER_SITE.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((target.site, target.orig_word, target.enabled_word));
            apply_plain_folder_icon();
            settings_model::on_change(on_plain_folder_setting_change);
            format!(
                "PlainFolderIcon: patched rail-folder branch at {:#x}",
                target.site - image.base
            )
        }
        Err(e) => format!("PlainFolderIcon: {e}"),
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
            let mut pins = Pins::open(&image, "plain_folder_icon");
            pins.pin("branch", locate_plain_folder_icon(&image).ok().map(|t| at(t.site)));
        }
    }

    #[test]
    fn locates_the_arm64_hooks() {
        use crate::utils::pins::{Address, Pins};
        let Some((_mem, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_MACHO") else {
            return;
        };
        let mut pins = Pins::open(&image, "plain_folder_icon");
        let plain_folder = locate_plain_folder_icon(&image).expect("PlainFolderIcon");
        assert!(plain_folder.site > image.base && plain_folder.orig_word != plain_folder.enabled_word);
        pins.pin("branch", Address(plain_folder.site - image.base));
    }
}
