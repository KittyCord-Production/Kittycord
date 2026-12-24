use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::functions_referencing;
use crate::api::settings_model;
use crate::utils::arguments::forwards;
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};

static VISIBLE_TRAMP: AtomicUsize = AtomicUsize::new(0);
static TOGGLE_TRAMP: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Targets {
    pub section: usize,
    pub visible: usize,
    pub toggle: usize,
}

#[repr(C)]
struct VisibleRoles {
    widths: [usize; 3],
    shown: usize,
    hidden: usize,
}

fn unique(found: BTreeSet<usize>, what: &str) -> Result<usize, String> {
    match found.iter().copied().collect::<Vec<_>>()[..] {
        [one] => Ok(one),
        _ => Err(format!(
            "AlwaysExpandRoles: {what} not unique ({} matches)",
            found.len()
        )),
    }
}

pub fn locate(image: &Image) -> Result<Targets, String> {
    let toggle = unique(
        functions_referencing(image, b"profile.roles-toggle"),
        "role list toggle",
    )?;
    let section = unique(functions_referencing(image, b"pb-roles-last-{}-{}"), "role section")?;
    let sites = image.callers(section);
    let card = unique(
        sites
            .iter()
            .filter_map(|&site| image.function_start(site))
            .filter(|&at| {
                sites
                    .iter()
                    .filter(|&&site| image.function_start(site) == Some(at))
                    .count()
                    == 2
            })
            .collect(),
        "profile card",
    )?;
    let (start, _) = image.function_bounds(card).ok_or("AlwaysExpandRoles: no card bounds")?;
    let first = sites.into_iter().filter(|&site| site > start).min().unwrap_or(start);
    let visible = image
        .branches(start, first, Callees::DIRECT_AND_SLOT_CALLS)
        .iter()
        .rev()
        .take(3)
        .map(|&(_, target)| target)
        .find(|&target| image.only_caller(target).is_some())
        .filter(|&at| image.function_bounds(at).is_some_and(|(s, e)| e - s < 0x100))
        .ok_or("AlwaysExpandRoles: no visible role count before the role section")?;
    Ok(Targets {
        section,
        visible,
        toggle,
    })
}

extern "C-unwind" fn visible_detour(
    widths: *const f32,
    len: usize,
    fitting: usize,
    gap: f32,
    expanded: bool,
) -> VisibleRoles {
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(*const f32, usize, usize, f32, bool) -> VisibleRoles =
        unsafe { std::mem::transmute(VISIBLE_TRAMP.load(Ordering::Acquire)) };
    if !settings_model::get_or("plugins.AlwaysExpandRoles.enabled", false) {
        return original(widths, len, fitting, gap, expanded);
    }
    if settings_model::get_or("plugins.AlwaysExpandRoles.hideArrow", false) {
        let mut roles = original(widths, len, fitting, gap, true);
        roles.hidden = 0;
        return roles;
    }
    original(widths, len, fitting, gap, !expanded)
}

extern "C-unwind" fn toggle_detour(hidden: usize, expanded: bool, color: u32, theme: usize) -> usize {
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(usize, bool, u32, usize) -> usize =
        unsafe { std::mem::transmute(TOGGLE_TRAMP.load(Ordering::Acquire)) };
    let flipped = settings_model::get_or("plugins.AlwaysExpandRoles.enabled", false);
    original(hidden, expanded != flipped, color, theme)
}

fn hookable(image: &Image, targets: &Targets) -> Result<(), String> {
    forwards(image, targets.visible, 6)
        .and(forwards(image, targets.toggle, 4))
        .map_err(|refusal| refusal.describe("AlwaysExpandRoles: hook target"))
}

pub fn install(image: &Image) -> String {
    let targets = match locate(image) {
        Ok(targets) => targets,
        Err(err) => return err,
    };
    if let Err(err) = crate::plugin_api::profile_sections::install_roles(image, targets.section) {
        crate::log(&format!("profile roles: {err}"));
    }
    if let Err(refusal) = hookable(image, &targets) {
        return refusal;
    }
    // SAFETY: the visible role count returns its 40 byte struct through the hidden result pointer and the
    // toggle builder its element, and both detours forward every argument their target reads.
    match unsafe {
        Hook::install_all(&[
            (targets.visible, visible_detour as *const () as usize, &VISIBLE_TRAMP),
            (targets.toggle, toggle_detour as *const () as usize, &TOGGLE_TRAMP),
        ])
    } {
        Ok(()) => format!(
            "AlwaysExpandRoles: hooked the visible role count at {:#x} and the toggle at {:#x}",
            targets.visible - image.base,
            targets.toggle - image.base,
        ),
        Err((_, err)) => format!("AlwaysExpandRoles: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_visible_role_count_and_the_toggle() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let targets = locate(&image).unwrap();
            forwards(&image, targets.section, if image.arm64 { 12 } else { 13 })
                .unwrap_or_else(|refusal| panic!("{}", refusal.describe(variable)));
            if !image.arm64 {
                forwards(&image, targets.visible, 6)
                    .and(forwards(&image, targets.toggle, 4))
                    .unwrap_or_else(|refusal| panic!("{}", refusal.describe(variable)));
            }
            let mut pins = Pins::open(&image, "always_expand_roles");
            pins.address("section", targets.section);
            pins.pin("visible", Some(Address(targets.visible - image.base)));
            pins.pin("toggle", Some(Address(targets.toggle - image.base)));
        }
    }
}
