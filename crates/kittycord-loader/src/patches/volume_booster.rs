use std::collections::HashSet;
#[cfg(target_arch = "aarch64")]
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::MemorySize;
#[cfg(target_arch = "x86_64")]
use iced_x86::{Decoder, DecoderOptions};

use super::locate::{adrp_add_targets, external_callees_of, functions_referencing, read_u32, x86_code};
use crate::api::settings_model;
use crate::utils::arm64::{self, Ins};
use crate::utils::flow;
#[cfg(target_arch = "aarch64")]
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image, Slots};

#[cfg(target_arch = "aarch64")]
static AMP_TO_PERC_TRAMP: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_arch = "aarch64")]
static AMP_TO_PERC_INNER: AtomicUsize = AtomicUsize::new(0);
// Live-patchable `mov w8, #0x43480000` (200.0f32) addresses for VolumeBooster:
// UI sliders operate in perceptual %, while backend voice setters clamp linear amplitude %.
#[cfg(target_arch = "aarch64")]
static VOL_PERCEPTUAL_SITES: Mutex<Vec<usize>> = Mutex::new(Vec::new());
#[cfg(target_arch = "aarch64")]
static VOL_AMPLITUDE_SITES: Mutex<Vec<usize>> = Mutex::new(Vec::new());
#[cfg(target_arch = "x86_64")]
static VOL_CELL: AtomicUsize = AtomicUsize::new(0);

/// Find `movz wR, #0x4348, lsl #16` (200.0f32) inside `[start, end)`.
#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
fn find_mov_200f(image: &Image, start: usize, end: usize) -> Option<usize> {
    let target = u64::from(200.0f32.to_bits());
    let mut pc = start;
    while pc + 4 <= end {
        if let Some(w) = read_u32(image, pc)
            && matches!(arm64::decode(w, pc), Ins::Mov { imm, .. } if imm == target)
        {
            return Some(pc);
        }
        pc += 4;
    }
    None
}

#[derive(Debug, Clone)]
#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
pub struct VolumeBoosterTargets {
    pub amp_to_perceptual_f32: usize,
    pub amp_to_perceptual_inner: usize,
    pub perceptual_sites: Vec<usize>,
    pub amplitude_sites: Vec<usize>,
}

const LOAD_BYTES: usize = 15;

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn load_code(image: &Image, site: usize) -> Result<&[u8], String> {
    image
        .read(site, LOAD_BYTES)
        .ok_or_else(|| format!("load at {site:#x} unreadable"))
}

pub fn locate_volume_booster(image: &Image) -> Result<VolumeBoosterTargets, String> {
    let f1 = functions_referencing(image, b"USER_VOLUME");
    let f2 = functions_referencing(image, b"user-volume");
    let slider_fns: Vec<usize> = f1.intersection(&f2).copied().collect();
    if slider_fns.is_empty() {
        return Err("USER_VOLUME slider_for not found".to_owned());
    }

    if !image.arm64 {
        // x86 loads 200.0 from constant pools: the f32 slider and backend clamps and the f64 perceptual clamp.
        let loads_200 = |start: usize, end: usize| -> Vec<(usize, MemorySize)> {
            x86_code(image, start, end)
                .into_iter()
                .filter(|ins| ins.is_ip_rel_memory_operand())
                .filter(|ins| {
                    let at = ins.ip_rel_memory_address() as usize;
                    match ins.memory_size() {
                        MemorySize::Float32 => read_u32(image, at) == Some(200.0f32.to_bits()),
                        MemorySize::Float64 => image.read(at, 8) == Some(&200.0f64.to_le_bytes()[..]),
                        _ => false,
                    }
                })
                .map(|ins| (ins.ip() as usize, ins.memory_size()))
                .collect()
        };
        let mut amp_fns = Vec::new();
        let mut perceptual_sites = Vec::new();
        for (start, end) in slider_fns.iter().filter_map(|&f| image.function_bounds(f)) {
            for (cs, ce) in image
                .branches(start, end, Callees::CALLS)
                .into_iter()
                .filter_map(|(_, callee)| image.function_bounds(callee))
            {
                for (site, size) in loads_200(cs, ce) {
                    if size == MemorySize::Float32 {
                        perceptual_sites.push(site);
                    } else if ce - cs <= 0x100 {
                        amp_fns.push(cs);
                        perceptual_sites.push(site);
                    }
                }
            }
        }
        amp_fns.sort_unstable();
        amp_fns.dedup();
        let [amp_to_perceptual_f32] = amp_fns[..] else {
            return Err(format!(
                "amplitude_to_perceptual not unique ({} matches)",
                amp_fns.len()
            ));
        };
        for (start, end) in functions_referencing(image, b"stream-volume-slider")
            .into_iter()
            .filter_map(|f| image.function_bounds(f))
        {
            perceptual_sites.extend(loads_200(start, end).into_iter().map(|(site, _)| site));
        }
        for (start, end) in image.functions_in_file(b"voice/stream_volume.rs") {
            perceptual_sites.extend(loads_200(start, end).into_iter().map(|(site, _)| site));
        }
        let mut amplitude_sites = Vec::new();
        for anchor in [
            b"discord_desktop_voice::voice::user_volume::slider_for::{{closure}}::{{closure}}".as_slice(),
            b"discord_desktop_voice::voice::stream_volume::send_pending::{{closure}}".as_slice(),
        ] {
            for (cs, ce) in functions_referencing(image, anchor)
                .into_iter()
                .filter_map(|f| image.function_bounds(f))
            {
                for (_, vt) in flow::addresses(image, cs, ce) {
                    for (ps, pe) in [24usize, 32]
                        .into_iter()
                        .filter_map(|off| image.slot(vt + off, Slots::InImage))
                        .filter_map(|poll| image.function_bounds(poll))
                    {
                        for (vs, ve) in image
                            .branches(ps, pe, Callees::CALLS)
                            .into_iter()
                            .filter_map(|(_, set_vol)| image.function_bounds(set_vol))
                        {
                            amplitude_sites.extend(loads_200(vs, ve).into_iter().map(|(site, _)| site));
                        }
                    }
                }
            }
        }
        perceptual_sites.sort_unstable();
        perceptual_sites.dedup();
        amplitude_sites.sort_unstable();
        amplitude_sites.dedup();
        if perceptual_sites.len() < 3 || amplitude_sites.len() < 2 {
            return Err(format!(
                "expected >=3 perceptual and >=2 amplitude VolumeBooster clamp sites, found {} perceptual and {} amplitude",
                perceptual_sites.len(),
                amplitude_sites.len(),
            ));
        }
        return Ok(VolumeBoosterTargets {
            amp_to_perceptual_f32,
            amp_to_perceptual_inner: amp_to_perceptual_f32,
            perceptual_sites,
            amplitude_sites,
        });
    }

    let mut amp_f32 = None;
    let mut amp_inner = None;
    let mut perceptual_sites = Vec::new();
    let mut amplitude_sites = Vec::new();

    for slider_for in slider_fns {
        let Some((s_start, s_end)) = image.function_bounds(slider_for) else {
            continue;
        };
        // Also check direct `movz wR, #0x4348, lsl #16` (200.0f32) inside the popover/slider itself.
        if let Some(mov_pc) = find_mov_200f(image, s_start, s_end) {
            perceptual_sites.push(mov_pc);
        }
        for (_, callee) in image.calls_in(s_start, s_end) {
            let Some((cs, ce)) = image.function_bounds(callee) else {
                continue;
            };
            // Layer 1: UI slider builder containing `movz wR, #0x4348, lsl #16` (200.0f32).
            if let Some(mov_pc) = find_mov_200f(image, cs, ce) {
                perceptual_sites.push(mov_pc);
            }
            // Layer 2: `amplitude_to_perceptual_f32` (tiny wrapper with 200.0f64 immediate + 1 `bl`).
            if ce - cs <= 0x30 {
                let inner_calls = image.calls_in(cs, ce);
                if inner_calls.len() == 1 {
                    let max_f64 = 200.0f64.to_bits();
                    let mut has_200f64 = false;
                    let mut pc = cs;
                    while pc + 4 <= ce {
                        if let Some(w) = read_u32(image, pc)
                            && matches!(arm64::decode(w, pc), Ins::Mov { imm, .. } if imm == max_f64)
                        {
                            has_200f64 = true;
                        }
                        pc += 4;
                    }
                    if has_200f64 {
                        amp_f32 = Some(callee);
                        amp_inner = Some(inner_calls[0].1);
                    }
                }
            }
        }
    }

    let (Some(amp_to_perceptual_f32), Some(amp_to_perceptual_inner)) = (amp_f32, amp_inner) else {
        return Err("amplitude_to_perceptual_f32 not found from USER_VOLUME".to_owned());
    };

    // Layer 2b: `stream-volume-slider` perceptual 200.0f32 UI sites (render, drag setter, keyboard handler),
    // excluding the global Output Volume slider (which calls neither `perceptual_to_amplitude_f32` nor
    // references `"stream-volume-slider"`).
    for stream_render in functions_referencing(image, b"stream-volume-slider") {
        if let Some((ss, se)) = image.function_bounds(stream_render)
            && let Some(mov_pc) = find_mov_200f(image, ss, se)
        {
            perceptual_sites.push(mov_pc);
        }
    }

    let is_perc_to_amp_wrapper = |cand: usize| -> bool {
        if cand == amp_to_perceptual_f32 {
            return false;
        }
        let Some((cs, ce)) = image.function_bounds(cand) else {
            return false;
        };
        if ce - cs > 0x30 {
            return false;
        }
        let calls = image.calls_in(cs, ce);
        calls.len() == 1 && calls[0].1.abs_diff(amp_to_perceptual_inner) <= 0x1000
    };

    let sb_callees: HashSet<usize> = functions_referencing(image, b"soundboard_volume_setting")
        .into_iter()
        .flat_map(|f| external_callees_of(image, f))
        .collect();
    let sm_callees: HashSet<usize> = functions_referencing(image, b"soundmoji_volume_setting")
        .into_iter()
        .flat_map(|f| external_callees_of(image, f))
        .collect();
    let mut perc_to_amp = sb_callees
        .intersection(&sm_callees)
        .copied()
        .find(|&f| is_perc_to_amp_wrapper(f));
    if perc_to_amp.is_none()
        && let Some((_, ae)) = image.function_bounds(amp_to_perceptual_f32)
        && is_perc_to_amp_wrapper(ae)
    {
        perc_to_amp = Some(ae);
    }
    if let Some(p2a) = perc_to_amp {
        let mut callers: Vec<usize> = image
            .call_refs(p2a)
            .into_iter()
            .filter_map(|site| image.function_start(site))
            .collect();
        callers.sort_unstable();
        callers.dedup();
        for caller in callers {
            if let Some((cs, ce)) = image.function_bounds(caller)
                && let Some(mov_pc) = find_mov_200f(image, cs, ce)
            {
                perceptual_sites.push(mov_pc);
            }
        }
    }

    // Layer 3: direct 1-hop anchors to `set_local_volume` and `set_stream_volume` backend amplitude clamps.
    for anchor in [
        b"discord_desktop_voice::voice::user_volume::slider_for::{{closure}}::{{closure}}".as_slice(),
        b"discord_desktop_voice::voice::stream_volume::send_pending::{{closure}}".as_slice(),
    ] {
        for ctor in functions_referencing(image, anchor) {
            let Some((cs, ce)) = image.function_bounds(ctor) else {
                continue;
            };
            for (_, vt) in adrp_add_targets(image, cs, ce) {
                for off in [24usize, 32] {
                    let Some(poll_fn) = image.slot(vt + off, Slots::InImage) else {
                        continue;
                    };
                    let Some((ps, pe)) = image.function_bounds(poll_fn) else {
                        continue;
                    };
                    for (_, set_vol) in image.calls_in(ps, pe) {
                        if let Some((vs, ve)) = image.function_bounds(set_vol)
                            && let Some(mov_pc) = find_mov_200f(image, vs, ve)
                        {
                            amplitude_sites.push(mov_pc);
                        }
                    }
                }
            }
        }
    }
    for (start, end) in image.functions_in_file(b"ops/local_audio.rs") {
        amplitude_sites.extend(find_mov_200f(image, start, end));
    }

    perceptual_sites.sort_unstable();
    perceptual_sites.dedup();
    amplitude_sites.sort_unstable();
    amplitude_sites.dedup();
    if perceptual_sites.len() < 4 || amplitude_sites.len() < 2 {
        return Err(format!(
            "expected >=4 perceptual and >=2 amplitude VolumeBooster clamp sites, found {} perceptual and {} amplitude",
            perceptual_sites.len(),
            amplitude_sites.len(),
        ));
    }
    Ok(VolumeBoosterTargets {
        amp_to_perceptual_f32,
        amp_to_perceptual_inner,
        perceptual_sites,
        amplitude_sites,
    })
}

fn volume_boost_max_percent() -> f32 {
    if !settings_model::get_or("plugins.VolumeBooster.enabled", false) {
        return 200.0;
    }
    let mult = settings_model::value("plugins.VolumeBooster.multiplier")
        .and_then(|v| v.as_f64())
        .unwrap_or(2.0)
        .clamp(1.0, 5.0);
    // Snap to 100% steps (200..1000) so IEEE-754 f32 low 16 bits are guaranteed zero
    // for single-instruction `movz w8, #hi16, lsl #16` encoding.
    ((200.0 * mult / 100.0).round() as f32 * 100.0).clamp(200.0, 1000.0)
}

/// Convert a perceptual volume ceiling (`200..=1000%`) into the matching linear amplitude ceiling
/// encoded as the upper 16 bits of an IEEE-754 `f32` for `movz w8, #hi16, lsl #16` (rounded up so
/// the backend never under-clamps the slider max; `0x4348` = `200.0f32` when disabled).
fn volume_boost_amplitude_hi16(enabled: bool, max_pct: f32) -> u32 {
    if !enabled {
        return 0x4348;
    }
    let amp = (100.0 * 10f64.powf((f64::from(max_pct) / 100.0 - 1.0) * 6.0 / 20.0)) as f32;
    (amp.to_bits().saturating_add(0xffff) >> 16).min(0x7f7f)
}

#[cfg(target_arch = "aarch64")]
extern "C" fn amp_to_perceptual_detour(amp: f32) -> f32 {
    let inner = AMP_TO_PERC_INNER.load(Ordering::Relaxed);
    if inner != 0 && settings_model::get_or("plugins.VolumeBooster.enabled", false) {
        let max_pct = f64::from(volume_boost_max_percent());
        let f: extern "C" fn(f64, f64) -> f64 = unsafe { std::mem::transmute(inner) };
        return f(f64::from(amp), max_pct) as f32;
    }
    let orig = AMP_TO_PERC_TRAMP.load(Ordering::Acquire);
    let f: extern "C" fn(f32) -> f32 = unsafe { std::mem::transmute(orig) };
    f(amp)
}

#[cfg(target_arch = "aarch64")]
fn apply_volume_clamps() {
    let enabled = settings_model::get_or("plugins.VolumeBooster.enabled", false);
    let max_f32 = volume_boost_max_percent();

    let perc_hi16 = max_f32.to_bits() >> 16;
    let perc_sites = VOL_PERCEPTUAL_SITES.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for addr in perc_sites {
        // SAFETY: each site is a verified `movz wR, #hi16, lsl #16` immediate load in host __TEXT.
        let rd = unsafe { (addr as *const u32).read() } & 0x1f;
        let perc_bytes = (0x52a0_0000u32 | (perc_hi16 << 5) | rd).to_le_bytes();
        let _ = unsafe { crate::utils::sys::write_code(addr, &perc_bytes) };
    }

    let amp_hi16 = volume_boost_amplitude_hi16(enabled, max_f32);
    let amp_sites = VOL_AMPLITUDE_SITES.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for addr in amp_sites {
        // SAFETY: each site is a verified `movz wR, #hi16, lsl #16` immediate load in host __TEXT.
        let rd = unsafe { (addr as *const u32).read() } & 0x1f;
        let amp_bytes = (0x52a0_0000u32 | (amp_hi16 << 5) | rd).to_le_bytes();
        let _ = unsafe { crate::utils::sys::write_code(addr, &amp_bytes) };
    }
}

#[cfg(target_arch = "x86_64")]
fn apply_volume_clamps() {
    let cell = VOL_CELL.load(Ordering::Acquire);
    if cell == 0 {
        return;
    }
    let enabled = settings_model::get_or("plugins.VolumeBooster.enabled", false);
    let max_pct = volume_boost_max_percent();
    let amplitude = f32::from_bits(volume_boost_amplitude_hi16(enabled, max_pct) << 16);
    // SAFETY: `cell` is our own 16-byte allocation, only read by the redirected loads.
    unsafe {
        (cell as *mut f32).write_volatile(max_pct);
        (cell as *mut f32).add(1).write_volatile(amplitude);
        (cell as *mut f64).add(1).write_volatile(f64::from(max_pct));
    }
}

fn on_volume_setting_change(key: &str) {
    if key == "plugins.VolumeBooster.enabled" || key == "plugins.VolumeBooster.multiplier" {
        apply_volume_clamps();
    }
}

#[cfg(target_arch = "aarch64")]
pub fn install(image: &Image) -> String {
    match locate_volume_booster(image) {
        Ok(targets) => {
            AMP_TO_PERC_INNER.store(targets.amp_to_perceptual_inner, Ordering::Relaxed);
            match unsafe {
                Hook::install(
                    targets.amp_to_perceptual_f32,
                    amp_to_perceptual_detour as *const () as usize,
                    &AMP_TO_PERC_TRAMP,
                )
            } {
                Ok(h) => {
                    std::mem::forget(h);
                    *VOL_PERCEPTUAL_SITES.lock().unwrap_or_else(|e| e.into_inner()) = targets.perceptual_sites.clone();
                    *VOL_AMPLITUDE_SITES.lock().unwrap_or_else(|e| e.into_inner()) = targets.amplitude_sites.clone();
                    apply_volume_clamps();
                    settings_model::on_change(on_volume_setting_change);
                    format!(
                        "VolumeBooster: hooked amp_to_perceptual at {:#x} ({} perceptual + {} amplitude clamp sites)",
                        targets.amp_to_perceptual_f32 - image.base,
                        targets.perceptual_sites.len(),
                        targets.amplitude_sites.len(),
                    )
                }
                Err(e) => format!("VolumeBooster: hook failed: {e}"),
            }
        }
        Err(e) => format!("VolumeBooster: {e}"),
    }
}

#[cfg(target_arch = "x86_64")]
pub fn install(image: &Image) -> String {
    let volume = locate_volume_booster(image).and_then(|targets| {
        let cell = crate::utils::sys::alloc_data_near(targets.amp_to_perceptual_f32, 16);
        if cell == 0 {
            return Err("no memory near the volume loads".to_owned());
        }
        // SAFETY: a fresh allocation of at least 16 bytes.
        unsafe {
            (cell as *mut f32).write(200.0);
            (cell as *mut f32).add(1).write(200.0);
            (cell as *mut f64).add(1).write(200.0);
        }
        let mut patches = Vec::new();
        for (sites, f32_offset) in [(&targets.perceptual_sites, 0), (&targets.amplitude_sites, 4)] {
            for &site in sites {
                let code = load_code(image, site)?;
                let mut decoder = Decoder::with_ip(64, code, site as u64, DecoderOptions::NONE);
                let ins = decoder.decode();
                let slot = cell
                    + if ins.memory_size() == MemorySize::Float64 {
                        8
                    } else {
                        f32_offset
                    };
                let disp = i32::try_from(slot as i64 - (site + ins.len()) as i64)
                    .map_err(|_| format!("cell out of reach of {site:#x}"))?;
                patches.push((site + decoder.get_constant_offsets(&ins).displacement_offset(), disp));
            }
        }
        for (at, disp) in patches {
            // SAFETY: points a 200.0 load's rip displacement at our cell, which holds the same 200.0.
            if !unsafe { crate::utils::sys::write_code(at, &disp.to_le_bytes()) } {
                return Err(format!("write failed at {at:#x}"));
            }
        }
        VOL_CELL.store(cell, Ordering::Release);
        Ok(targets)
    });
    match volume {
        Ok(targets) => {
            apply_volume_clamps();
            settings_model::on_change(on_volume_setting_change);
            format!(
                "VolumeBooster: redirected {} perceptual and {} amplitude clamps (amp_to_perceptual at {:#x})",
                targets.perceptual_sites.len(),
                targets.amplitude_sites.len(),
                targets.amp_to_perceptual_f32 - image.base,
            )
        }
        Err(e) => format!("VolumeBooster: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_sites() {
        use crate::utils::pins::{Address, Count, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let at = |address: usize| Address(address - image.base);
            let mut pins = Pins::open(&image, "volume_booster");
            if image.arm64 {
                pins.pin(
                    "amp_to_perceptual",
                    locate_volume_booster(&image).ok().map(|t| at(t.amp_to_perceptual_f32)),
                );
                continue;
            }
            let volume = locate_volume_booster(&image).ok();
            pins.pin(
                "amp_to_perceptual",
                volume.as_ref().map(|t| at(t.amp_to_perceptual_f32)),
            );
            pins.pin(
                "perceptual_sites",
                volume.as_ref().map(|t| Count(t.perceptual_sites.len())),
            );
            pins.pin("amplitude_sites", volume.map(|t| Count(t.amplitude_sites.len())));
        }
    }

    #[test]
    fn encodes_volume_booster_amplitude_clamps() {
        assert_eq!(volume_boost_amplitude_hi16(false, 200.0), 0x4348);
        assert_eq!(volume_boost_amplitude_hi16(false, 1000.0), 0x4348);
        assert_eq!(volume_boost_amplitude_hi16(true, 200.0), 0x4348);
        let amp_400 = f32::from_bits(volume_boost_amplitude_hi16(true, 400.0) << 16);
        assert!((794.0..=800.0).contains(&amp_400), "400% -> {amp_400}");
        let amp_1000 = f32::from_bits(volume_boost_amplitude_hi16(true, 1000.0) << 16);
        assert!((50_118.0..=50_500.0).contains(&amp_1000), "1000% -> {amp_1000}");
    }
}
