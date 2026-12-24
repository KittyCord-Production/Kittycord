use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;
#[cfg(target_arch = "x86_64")]
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(target_arch = "x86_64")]
use iced_x86::{Decoder, DecoderOptions};
use iced_x86::{Instruction, Mnemonic, OpKind};

use super::locate::{FMOV_S0_1_0, follow_tail_branches, functions_referencing, read_u32, x86_body};
use crate::api::settings_model;
use crate::components::gpui;
use crate::utils::flow;
use crate::utils::image::{Image, Slots};

// Live-patchable `fmov s1, #2.0` and `movk` addresses for UnlockedAvatarZoom, on x86-64 the 2.0 inside a `mov` immediate.
static ZOOM_CLAMP_SITES: Mutex<Vec<usize>> = Mutex::new(Vec::new());
#[cfg(target_arch = "x86_64")]
static ZOOM_CELL: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone)]
pub struct UnlockedAvatarZoomTargets {
    pub slider_max_site: usize,
    pub set_zoom_max_site: usize,
}

const FMOV_S1_1_0: u32 = 0x1e2e_1001;

const FMOV_S1_2_0: u32 = 0x1e20_1001;

const ZOOM_RANGE: u64 = 0x4000_0000_3f80_0000;
const MOVZ_X_1_0: u32 = 0xd2a7_f000;
const MOVK_X_HIGH_2_0: u32 = 0xf2e8_0000;

// Exact ARM64 FMOV S1, #imm8 encodings for integer zoom multipliers 2..=16.
#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
const FMOV_S1_INT_IMM8: [u8; 15] = [
    0x00, // 2.0
    0x08, // 3.0
    0x10, // 4.0
    0x14, // 5.0
    0x18, // 6.0
    0x1c, // 7.0
    0x20, // 8.0
    0x22, // 9.0
    0x24, // 10.0
    0x26, // 11.0
    0x28, // 12.0
    0x2a, // 13.0
    0x2c, // 14.0
    0x2e, // 15.0
    0x30, // 16.0
];

#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
fn encode_fmov_s1_zoom(mult: usize) -> u32 {
    let clamped = mult.clamp(2, 16);
    let imm8 = u32::from(FMOV_S1_INT_IMM8[clamped - 2]);
    0x1e20_1001u32 | (imm8 << 13)
}

// The f32 bits of 2.0..=16.0 fit in the high half, so a `movk` of the range constant can hold any of them.
#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
fn encode_zoom_max(current: u32, mult: usize) -> u32 {
    if current & 0xffe0_0000 == MOVK_X_HIGH_2_0 & 0xffe0_0000 {
        let high = (mult.clamp(2, 16) as f32).to_bits() >> 16;
        return current & !(0xffff << 5) | high << 5;
    }
    encode_fmov_s1_zoom(mult)
}

pub fn locate_unlocked_avatar_zoom(image: &Image) -> Result<UnlockedAvatarZoomTargets, String> {
    let mut crop_fns: Vec<usize> = image
        .functions_at_column(b"discord-desktop-profile/src/nav/settings/image_crop.rs", 25)
        .into_iter()
        .map(|(start, _)| start)
        .collect();
    crop_fns.sort_unstable();
    crop_fns.dedup();
    let mut max_depth = 6;
    if crop_fns.is_empty() {
        crop_fns.extend(functions_referencing(image, b"image-crop-x-position"));
        max_depth = 1;
    }
    if crop_fns.is_empty() {
        return Err("image crop functions not found".to_owned());
    }
    if !image.arm64 {
        let loads = |ins: &Instruction, value: f32| {
            ins.mnemonic() == Mnemonic::Movss
                && ins.is_ip_rel_memory_operand()
                && image.read(ins.ip_rel_memory_address() as usize, 4) == Some(&value.to_le_bytes()[..])
        };
        let mut slider_sites = Vec::new();
        let mut roots = Vec::new();
        for &cand in &crop_fns {
            let Some(((cs, ce), code)) = x86_body(image, cand) else {
                continue;
            };
            let slots = code
                .iter()
                .filter(|ins| ins.is_ip_rel_memory_operand())
                .filter_map(|ins| gpui::call_target(image, ins));
            for callee in image
                .calls_in(cs, ce)
                .into_iter()
                .map(|(_, target)| target)
                .chain(slots)
            {
                let Some((_, code)) = x86_body(image, callee) else {
                    continue;
                };
                for pair in code
                    .windows(2)
                    .filter(|pair| loads(&pair[0], 1.0) && loads(&pair[1], 2.0))
                {
                    slider_sites.push(pair[1].ip() as usize);
                    roots.push(cand);
                }
                for ins in code
                    .iter()
                    .filter(|ins| ins.op1_kind() == OpKind::Immediate64 && ins.immediate64() == ZOOM_RANGE)
                {
                    slider_sites.push(ins.ip() as usize);
                    roots.push(cand);
                }
            }
        }
        slider_sites.sort_unstable();
        slider_sites.dedup();
        roots.sort_unstable();
        roots.dedup();
        let (&[slider_max_site], &[crop_new]) = (slider_sites.as_slice(), roots.as_slice()) else {
            return Err(format!(
                "UnlockedAvatarZoom slider max site not unique (sites={}, roots={})",
                slider_sites.len(),
                roots.len()
            ));
        };
        let mut visited = HashSet::new();
        let mut queue = VecDeque::from([(crop_new, 0usize)]);
        let mut set_zoom_sites = Vec::new();
        while let Some((func, depth)) = queue.pop_front() {
            if depth > max_depth || visited.len() > 2500 || !visited.insert(func) {
                continue;
            }
            let Some(((fs, fe), code)) = x86_body(image, func) else {
                continue;
            };
            if fe - fs <= 0x140 {
                for (i, _) in code.iter().enumerate().filter(|(_, ins)| loads(ins, 1.0)) {
                    set_zoom_sites.extend(
                        code[i + 1..]
                            .iter()
                            .take(3)
                            .filter(|next| loads(next, 2.0))
                            .map(|next| next.ip() as usize),
                    );
                }
            }
            if depth == max_depth || fe - fs > 0x2000 {
                continue;
            }
            let vtables = code
                .iter()
                .filter(|ins| ins.mnemonic() == Mnemonic::Lea && ins.is_ip_rel_memory_operand())
                .filter_map(|ins| image.slot(ins.ip_rel_memory_address() as usize + 0x20, Slots::InImage));
            let slots = code
                .iter()
                .filter(|ins| ins.is_ip_rel_memory_operand())
                .filter_map(|ins| gpui::call_target(image, ins));
            let calls = image.calls_in(fs, fe).into_iter().map(|(_, target)| target);
            for next in calls.chain(vtables).chain(slots) {
                if !(fs..fe).contains(&next)
                    && image
                        .function_bounds(next)
                        .is_some_and(|(s, e)| s == next && e - s <= 0x2000)
                {
                    queue.push_back((next, depth + 1));
                }
            }
        }
        set_zoom_sites.sort_unstable();
        set_zoom_sites.dedup();
        let [set_zoom_max_site] = set_zoom_sites[..] else {
            return Err(format!(
                "UnlockedAvatarZoom set_zoom max site not unique ({} matches)",
                set_zoom_sites.len()
            ));
        };
        return Ok(UnlockedAvatarZoomTargets {
            slider_max_site,
            set_zoom_max_site,
        });
    }

    // Site 1: direct callee of a crop function containing `fmov s0, #1.0; fmov s1, #2.0` or the range as one constant.
    let mut slider_sites = Vec::new();
    let mut crop_new_candidates = Vec::new();
    for &cand in &crop_fns {
        let Some((c_start, c_end)) = image.function_bounds(cand) else {
            continue;
        };
        let mut found_here = false;
        for (_, callee) in image.calls_in(c_start, c_end) {
            let Some((cs, ce)) = image.function_bounds(callee) else {
                continue;
            };
            let mut pc = cs;
            while pc + 8 <= ce {
                let (first, second) = (read_u32(image, pc), read_u32(image, pc + 4));
                if first == Some(FMOV_S0_1_0) && second == Some(FMOV_S1_2_0)
                    || first
                        .is_some_and(|movz| movz & !0x1f == MOVZ_X_1_0 && second == Some(MOVK_X_HIGH_2_0 | movz & 0x1f))
                {
                    slider_sites.push(pc + 4);
                    found_here = true;
                }
                pc += 4;
            }
        }
        if found_here {
            crop_new_candidates.push(cand);
        }
    }
    slider_sites.sort_unstable();
    slider_sites.dedup();
    let ([slider_max_site], [crop_new]) = (slider_sites.as_slice(), crop_new_candidates.as_slice()) else {
        return Err(format!(
            "UnlockedAvatarZoom slider max site not unique (sites={}, roots={})",
            slider_sites.len(),
            crop_new_candidates.len()
        ));
    };
    let slider_max_site = *slider_max_site;
    let crop_new = *crop_new;

    // Site 2: Bounded BFS (max 2500 nodes, depth <= `max_depth`, handler size <= 0x2000)
    // from `crop_new` across calls + vtables (+0x20) + tail branches to find `ImageCropState::set_zoom`
    // (`<= 0x100` bytes, `fmov s1, #1.0` followed within 16B by `fmov s1, #2.0`).
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    queue.push_back((crop_new, 0usize));
    let mut set_zoom_sites = Vec::new();
    while let Some((func, depth)) = queue.pop_front() {
        if depth > max_depth || visited.len() > 2500 || !visited.insert(func) {
            continue;
        }
        let Some((fs, fe)) = image.function_bounds(func) else {
            continue;
        };
        let fsize = fe - fs;
        if fsize <= 0x100 {
            let mut pc = fs;
            while pc + 16 <= fe {
                if read_u32(image, pc) == Some(FMOV_S1_1_0) {
                    for off in [4usize, 8, 12, 16] {
                        if pc + off + 4 <= fe && read_u32(image, pc + off) == Some(FMOV_S1_2_0) {
                            set_zoom_sites.push(pc + off);
                        }
                    }
                }
                pc += 4;
            }
        }
        if depth < max_depth && fsize <= 0x2000 {
            for (_, raw_callee) in image.calls_in(fs, fe) {
                let target = follow_tail_branches(image, raw_callee);
                if !visited.contains(&target) && image.function_bounds(target).is_some_and(|(s, e)| e - s <= 0x2000) {
                    queue.push_back((target, depth + 1));
                }
            }
            for (_, vt) in flow::addresses(image, fs, fe) {
                if let Some(vf) = image.slot(vt + 0x20, Slots::InImage) {
                    let target = follow_tail_branches(image, vf);
                    if !visited.contains(&target) && image.function_bounds(target).is_some_and(|(s, e)| e - s <= 0x2000)
                    {
                        queue.push_back((target, depth + 1));
                    }
                }
            }
        }
    }
    set_zoom_sites.sort_unstable();
    set_zoom_sites.dedup();
    let [set_zoom_max_site] = set_zoom_sites[..] else {
        return Err(format!(
            "UnlockedAvatarZoom set_zoom max site not unique ({} matches)",
            set_zoom_sites.len()
        ));
    };

    Ok(UnlockedAvatarZoomTargets {
        slider_max_site,
        set_zoom_max_site,
    })
}

fn avatar_zoom_multiplier() -> usize {
    if !settings_model::get_or("plugins.UnlockedAvatarZoom.enabled", false) {
        return 2;
    }
    settings_model::value("plugins.UnlockedAvatarZoom.zoomMultiplier")
        .and_then(|v| v.as_f64())
        .map(|n| n.round() as usize)
        .unwrap_or(4)
        .clamp(2, 16)
}

#[cfg(target_arch = "aarch64")]
fn apply_avatar_zoom() {
    let mult = avatar_zoom_multiplier();
    let sites = ZOOM_CLAMP_SITES.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for addr in sites {
        // SAFETY: each site is an instruction the locator read in host __TEXT.
        let current = unsafe { (addr as *const u32).read() };
        let insn = encode_zoom_max(current, mult);
        // SAFETY: each site is a verified `fmov s1, #imm8` or `movk x, #imm16, lsl #48` in host __TEXT.
        let _ = unsafe { crate::utils::sys::write_code(addr, &insn.to_le_bytes()) };
    }
}

#[cfg(target_arch = "x86_64")]
fn apply_avatar_zoom() {
    let mult = avatar_zoom_multiplier() as f32;
    let cell = ZOOM_CELL.load(Ordering::Acquire);
    if cell != 0 {
        // SAFETY: the cell is our own allocation, only read by the redirected `movss` loads.
        unsafe { (cell as *mut f32).write_volatile(mult) };
    }
    let sites = ZOOM_CLAMP_SITES.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for at in sites {
        // SAFETY: `install` only lists the 2.0 inside a verified `mov r64, imm64`.
        let _ = unsafe { crate::utils::sys::write_code(at, &mult.to_le_bytes()) };
    }
}

fn on_avatar_zoom_setting_change(key: &str) {
    if key == "plugins.UnlockedAvatarZoom.enabled" || key == "plugins.UnlockedAvatarZoom.zoomMultiplier" {
        apply_avatar_zoom();
    }
}

#[cfg(target_arch = "aarch64")]
pub fn install(image: &Image) -> String {
    match locate_unlocked_avatar_zoom(image) {
        Ok(targets) => {
            *ZOOM_CLAMP_SITES.lock().unwrap_or_else(|e| e.into_inner()) =
                vec![targets.slider_max_site, targets.set_zoom_max_site];
            apply_avatar_zoom();
            settings_model::on_change(on_avatar_zoom_setting_change);
            format!(
                "UnlockedAvatarZoom: patched slider at {:#x} and set_zoom at {:#x}",
                targets.slider_max_site - image.base,
                targets.set_zoom_max_site - image.base,
            )
        }
        Err(e) => format!("UnlockedAvatarZoom: {e}"),
    }
}

#[cfg(target_arch = "x86_64")]
pub fn install(image: &Image) -> String {
    let zoom = locate_unlocked_avatar_zoom(image).and_then(|targets| {
        let cell = crate::utils::sys::alloc_data_near(targets.slider_max_site, 4);
        if cell == 0 {
            return Err("no memory near the zoom loads".to_owned());
        }
        // SAFETY: a fresh allocation of at least 4 bytes.
        unsafe { (cell as *mut f32).write(2.0) };
        let mut immediates = Vec::new();
        for site in [targets.slider_max_site, targets.set_zoom_max_site] {
            // SAFETY: `site` is an instruction the locator decoded inside the image.
            let code = unsafe { std::slice::from_raw_parts(site as *const u8, 15) };
            let mut decoder = Decoder::with_ip(64, code, site as u64, DecoderOptions::NONE);
            let ins = decoder.decode();
            if ins.op1_kind() == OpKind::Immediate64 {
                immediates.push(site + decoder.get_constant_offsets(&ins).immediate_offset() + 4);
                continue;
            }
            let at = site + decoder.get_constant_offsets(&ins).displacement_offset();
            let disp = i32::try_from(cell as i64 - (site + ins.len()) as i64)
                .map_err(|_| format!("cell out of reach of {site:#x}"))?;
            // SAFETY: points the load's rip displacement at our cell, which holds the original 2.0.
            if !unsafe { crate::utils::sys::write_code(at, &disp.to_le_bytes()) } {
                return Err(format!("write failed at {at:#x}"));
            }
        }
        ZOOM_CELL.store(cell, Ordering::Release);
        *ZOOM_CLAMP_SITES.lock().unwrap_or_else(|e| e.into_inner()) = immediates;
        Ok(targets)
    });
    match zoom {
        Ok(targets) => {
            apply_avatar_zoom();
            settings_model::on_change(on_avatar_zoom_setting_change);
            format!(
                "UnlockedAvatarZoom: patched slider at {:#x} and set_zoom at {:#x}",
                targets.slider_max_site - image.base,
                targets.set_zoom_max_site - image.base,
            )
        }
        Err(e) => format!("UnlockedAvatarZoom: {e}"),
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
            let mut pins = Pins::open(&image, "unlocked_avatar_zoom");
            let zoom = locate_unlocked_avatar_zoom(&image).ok();
            pins.pin("slider_max", zoom.clone().map(|t| at(t.slider_max_site)));
            pins.pin("set_zoom_max", zoom.map(|t| at(t.set_zoom_max_site)));
        }
    }

    #[test]
    fn encodes_fmov_s1_zoom_multipliers() {
        assert_eq!(encode_fmov_s1_zoom(2), FMOV_S1_2_0);
        assert_eq!(encode_fmov_s1_zoom(3), 0x1e21_1001);
        assert_eq!(encode_fmov_s1_zoom(4), 0x1e22_1001);
        assert_eq!(encode_fmov_s1_zoom(8), 0x1e24_1001);
        assert_eq!(encode_fmov_s1_zoom(16), 0x1e26_1001);
        assert_eq!(encode_fmov_s1_zoom(99), 0x1e26_1001);
    }

    #[test]
    fn encodes_the_zoom_max_by_instruction() {
        assert_eq!(encode_zoom_max(FMOV_S1_2_0, 4), 0x1e22_1001);
        assert_eq!(encode_zoom_max(MOVK_X_HIGH_2_0 | 8, 2), 0xf2e8_0008);
        assert_eq!(encode_zoom_max(MOVK_X_HIGH_2_0 | 8, 4), 0xf2e8_1008);
        assert_eq!(encode_zoom_max(0xf2e8_1008, 16), 0xf2e8_3008);
    }
}
