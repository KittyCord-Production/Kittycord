#[cfg(target_arch = "aarch64")]
use std::sync::Mutex;
#[cfg(target_arch = "x86_64")]
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::MemorySize;
#[cfg(target_arch = "x86_64")]
use iced_x86::{Decoder, DecoderOptions};

use super::locate::{functions_referencing, read_u32, x86_code};
use crate::api::settings_model;
use crate::utils::arm64::{self, Ins};
use crate::utils::flow;
use crate::utils::image::{Callees, Follow, Image, Own, Slots};

#[cfg(target_arch = "aarch64")]
static VOL_PERCEPTUAL_SITES: Mutex<Vec<usize>> = Mutex::new(Vec::new());
#[cfg(target_arch = "aarch64")]
static VOL_AMPLITUDE_SITES: Mutex<Vec<usize>> = Mutex::new(Vec::new());
#[cfg(target_arch = "x86_64")]
static VOL_CELL: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone)]
pub struct VolumeBoosterTargets {
    pub amp_to_perceptual_f32: usize,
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

    // The f32 slider and backend clamps and the f64 perceptual clamp, from constant pools on x86.
    let loads_200 = |start: usize, end: usize| -> Vec<(usize, MemorySize)> {
        if image.arm64 {
            return (start..end)
                .step_by(4)
                .filter_map(|pc| match arm64::decode(read_u32(image, pc)?, pc) {
                    Ins::Mov { imm, .. } if imm == u64::from(200.0f32.to_bits()) => Some((pc, MemorySize::Float32)),
                    Ins::Mov { imm, .. } if imm == 200.0f64.to_bits() => Some((pc, MemorySize::Float64)),
                    _ => None,
                })
                .collect();
        }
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
    // arm64 builds put a tail-calling stub between the future and the setter.
    let setters = Callees {
        own: Own::Dropped(Follow::SmallCallees),
        ..Callees::CALLS
    };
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
                        .branches(ps, pe, setters)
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
    Ok(VolumeBoosterTargets {
        amp_to_perceptual_f32,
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
fn apply_volume_clamps() {
    let enabled = settings_model::get_or("plugins.VolumeBooster.enabled", false);
    let max_f32 = volume_boost_max_percent();

    let amplitude = f32::from_bits(volume_boost_amplitude_hi16(enabled, max_f32) << 16);
    for (sites, max) in [(&VOL_PERCEPTUAL_SITES, max_f32), (&VOL_AMPLITUDE_SITES, amplitude)] {
        for &site in sites.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            // SAFETY: each site is a located `mov` of 200.0 in host __TEXT.
            let load = unsafe { (site as *const u32).read() };
            let rd = load & 0x1f;
            let load = if load >> 31 == 1 {
                // An f64 does not always fit one `movz`. This one is only an upper bound, so round it up.
                0xd2e0_0000 | (f64::from(max).to_bits().div_ceil(1 << 48) as u32) << 5 | rd
            } else {
                0x52a0_0000 | (max.to_bits() >> 16) << 5 | rd
            };
            // SAFETY: as above, replaced by the same `movz` with another immediate.
            let _ = unsafe { crate::utils::sys::write_code(site, &load.to_le_bytes()) };
        }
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
            let report = format!(
                "VolumeBooster: patching {} perceptual and {} amplitude clamps (amp_to_perceptual at {:#x})",
                targets.perceptual_sites.len(),
                targets.amplitude_sites.len(),
                targets.amp_to_perceptual_f32 - image.base,
            );
            *VOL_PERCEPTUAL_SITES.lock().unwrap_or_else(|e| e.into_inner()) = targets.perceptual_sites;
            *VOL_AMPLITUDE_SITES.lock().unwrap_or_else(|e| e.into_inner()) = targets.amplitude_sites;
            apply_volume_clamps();
            settings_model::on_change(on_volume_setting_change);
            report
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
