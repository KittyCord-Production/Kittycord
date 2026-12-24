use core::sync::atomic::{AtomicUsize, Ordering};
use std::borrow::Cow;
use std::sync::{Arc, RwLock};

use crate::api::settings_model;
use crate::components::gpui;
use crate::utils::hook::Hook;
use crate::utils::image::Image;

pub const BANNER: &str = "kittycord/settings/banner.png";
pub const CONTRIBUTIONS: &str = "kittycord/settings/contributions.svg";
pub const VENCORD_EMOJI: &str = "kittycord/settings/kittycord-donor.png";
pub const CONTRIBUTOR_EMOJI: &str = "kittycord/settings/contributor.png";
pub const RESTART: &str = "kittycord/settings/restart.svg";
pub const FOLDER: &str = "kittycord/settings/folder.svg";
pub const GITHUB: &str = "kittycord/settings/github.svg";
pub const VENCORD_BADGE: &str = "kittycord/settings/kittycord-badge.png";
pub const EQUICORD_BADGE: &str = "kittycord/settings/kittycord-badge.png";
pub const MODIFIED_BADGE: &str = "kittycord/settings/modified-badge.png";
pub const USERPLUGIN_BADGE: &str = "kittycord/settings/userplugin-badge.png";
pub const CHEVRON_RIGHT: &str = "kittycord/settings/chevron-right.svg";
pub const PAINTBRUSH: &str = "kittycord/settings/paintbrush.svg";
pub const GAME_CONTROLLER: &str = "kittycord/user-area/game-controller.svg";
pub const GAME_CONTROLLER_SLASH: &str = "kittycord/user-area/game-controller-slash.svg";
macro_rules! platform_icon {
    ($name:literal) => {
        (
            concat!("equicord/platform/", $name, ".svg"),
            include_bytes!(concat!("../assets/platform/", $name, ".svg")),
        )
    };
}
macro_rules! song_logo {
    ($name:literal) => {
        (
            concat!("equicord/songlink/", $name, ".png"),
            include_bytes!(concat!("../assets/songlink/", $name, ".png")),
        )
    };
}

// Equicord SpecialCard artwork from sticker 1311070116305436712, wrapped for GPUI.
static ASSETS: &[(&str, &[u8])] = &[
    ("equicord/ghost.svg", include_bytes!("../assets/ghost.svg")),
    (BANNER, include_bytes!("../assets/kittycord-banner.png")),
    (CONTRIBUTIONS, include_bytes!("../assets/contribution-pattern.svg")),
    (VENCORD_EMOJI, include_bytes!("../assets/kittycord-donor-emoji.png")),
    (CONTRIBUTOR_EMOJI, include_bytes!("../assets/contributor-emoji.png")),
    (RESTART, include_bytes!("../assets/restart-icon.svg")),
    (FOLDER, include_bytes!("../assets/folder-icon.svg")),
    (GITHUB, include_bytes!("../assets/github-icon.svg")),
    (EQUICORD_BADGE, include_bytes!("../assets/kittycord-badge.png")),
    (MODIFIED_BADGE, include_bytes!("../assets/modified-badge.png")),
    (USERPLUGIN_BADGE, include_bytes!("../assets/userplugin-badge.png")),
    (CHEVRON_RIGHT, include_bytes!("../assets/chevron-right.svg")),
    (PAINTBRUSH, include_bytes!("../assets/paintbrush-icon.svg")),
    (GAME_CONTROLLER, include_bytes!("../assets/game-controller.svg")),
    (
        GAME_CONTROLLER_SLASH,
        include_bytes!("../assets/game-controller-slash.svg"),
    ),
    platform_icon!("desktop"),
    platform_icon!("web"),
    platform_icon!("mobile"),
    platform_icon!("vr"),
    platform_icon!("suncord"),
    platform_icon!("vencord"),
    song_logo!("amazonMusic"),
    song_logo!("spotify"),
    song_logo!("itunes"),
    song_logo!("appleMusic"),
    song_logo!("youtube"),
    song_logo!("youtubeMusic"),
    song_logo!("google"),
    song_logo!("googleMusic"),
    song_logo!("pandora"),
    song_logo!("deezer"),
    song_logo!("tidal"),
    song_logo!("amazonStore"),
    song_logo!("soundcloud"),
    song_logo!("napster"),
    song_logo!("yandex"),
    song_logo!("spinrilla"),
    song_logo!("audius"),
    song_logo!("audiomack"),
    song_logo!("anghami"),
    song_logo!("boomplay"),
    song_logo!("bandcamp"),
];
// Images fetched at run time, such as plugin author avatars.
type RuntimeAsset = (Cow<'static, str>, Arc<[u8]>);
static RUNTIME: RwLock<Vec<RuntimeAsset>> = RwLock::new(Vec::new());
static LOAD: AtomicUsize = AtomicUsize::new(0);
static MANA_LOAD: AtomicUsize = AtomicUsize::new(0);
static ALLOCATE: AtomicUsize = AtomicUsize::new(0);

#[repr(C)]
struct Loaded {
    capacity: usize,
    bytes: *mut u8,
    len: usize,
}

const STATUS_ONLINE_SVG: &[u8] = b"mana/status-online.svg";

#[inline]
fn remap_color_sighted_asset(req: &[u8]) -> Option<&'static [u8]> {
    if matches!(
        req,
        b"mana/status-idle.svg"
            | b"mana/status-dnd.svg"
            | b"mana/status-offline.svg"
            | b"mana/status-streaming.svg"
            | b"mana/status-invisible.svg"
            | b"mana/status-online-mobile.svg"
    ) && settings_model::get_or("plugins.ColorSighted.enabled", false)
    {
        Some(STATUS_ONLINE_SVG)
    } else {
        None
    }
}

/// Writes our copy of the asset at `req` into `sret`, or returns false when it is not ours.
///
/// # Safety
/// `sret` is writable for one `Loaded` and `allocate` is the host allocator the host frees it with.
unsafe fn serve(req: &[u8], allocate: usize, sret: *mut Loaded) -> bool {
    let replacement = crate::api::styles::options::icon(req);
    let fetched;
    let asset: &[u8] = if let Some(bytes) = &replacement {
        bytes
    } else if !req.starts_with(b"equicord/") && !req.starts_with(b"kittycord/") {
        return false;
    } else {
        match ASSETS.iter().find(|&&(name, _)| name.as_bytes() == req) {
            Some(&(_, asset)) => asset,
            None => {
                let runtime = RUNTIME.read().unwrap_or_else(|err| err.into_inner());
                let Some((_, bytes)) = runtime.iter().find(|(name, _)| name.as_bytes() == req) else {
                    return false;
                };
                fetched = bytes.clone();
                &fetched
            }
        }
    };
    // SAFETY: the caller hands the host allocator, and the host owns and frees the returned Vec with it.
    unsafe {
        let allocate: extern "C" fn(usize, usize) -> *mut u8 = core::mem::transmute(allocate);
        let bytes = allocate(asset.len(), 1);
        if bytes.is_null() {
            return false;
        }
        core::ptr::copy_nonoverlapping(asset.as_ptr(), bytes, asset.len());
        sret.write(Loaded {
            capacity: asset.len(),
            bytes,
            len: asset.len(),
        });
    }
    true
}

#[cfg(not(target_arch = "aarch64"))]
unsafe extern "C-unwind" fn load(sret: *mut Loaded, path: *const u8, len: usize) -> *mut Loaded {
    let allocate = ALLOCATE.load(Ordering::Acquire);
    // SAFETY: host passes a valid UTF-8 asset path slice.
    let req = unsafe { std::slice::from_raw_parts(path, len) };
    if let Some(remapped) = remap_color_sighted_asset(req) {
        let original: unsafe extern "C-unwind" fn(*mut Loaded, *const u8, usize) -> *mut Loaded =
            unsafe { core::mem::transmute(LOAD.load(Ordering::Acquire)) };
        return unsafe { original(sret, remapped.as_ptr(), remapped.len()) };
    }
    // SAFETY: sret is the host's return slot and allocate its allocator.
    if allocate != 0 && unsafe { serve(req, allocate, sret) } {
        return sret;
    }
    // SAFETY: the hook trampoline shares the asset loader's ABI.
    let original: unsafe extern "C-unwind" fn(*mut Loaded, *const u8, usize) -> *mut Loaded =
        unsafe { core::mem::transmute(LOAD.load(Ordering::Acquire)) };
    unsafe { original(sret, path, len) }
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {eq_artwork_entry}",
    "{eq_artwork_entry}:",
    "mov x2, x8",
    "b {eq_artwork_load}",
    eq_artwork_entry = sym eq_artwork_entry,
    eq_artwork_load = sym eq_artwork_load,
);

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_artwork_entry();
}

#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
unsafe extern "C-unwind" fn eq_artwork_load(
    path: *const u8,
    len: usize,
    sret: *mut Loaded,
) -> crate::utils::arm64::Pair {
    let allocate = ALLOCATE.load(Ordering::Acquire);
    // SAFETY: host passes a valid UTF-8 asset path slice.
    let req = unsafe { std::slice::from_raw_parts(path, len) };
    if let Some(remapped) = remap_color_sighted_asset(req) {
        let tramp = LOAD.load(Ordering::Acquire);
        return unsafe {
            crate::utils::arm64::call_sret(
                tramp,
                sret.cast(),
                [remapped.as_ptr() as usize, remapped.len(), 0, 0, 0, 0, 0, 0],
            )
        };
    }
    // SAFETY: sret is the host's return slot and allocate its allocator.
    if allocate != 0 && unsafe { serve(req, allocate, sret) } {
        return crate::utils::arm64::Pair(0, 0);
    }
    let tramp = LOAD.load(Ordering::Acquire);
    // SAFETY: the hook trampoline shares the asset loader's ABI (sret in x8, path/len in x0/x1).
    unsafe { crate::utils::arm64::call_sret(tramp, sret.cast(), [path as usize, len, 0, 0, 0, 0, 0, 0]) }
}

#[cfg(not(target_arch = "aarch64"))]
unsafe extern "C-unwind" fn mana_load(sret: *mut Loaded, path: *const u8, len: usize) -> *mut Loaded {
    // SAFETY: host passes a valid UTF-8 asset path slice.
    let req = unsafe { std::slice::from_raw_parts(path, len) };
    let original: unsafe extern "C-unwind" fn(*mut Loaded, *const u8, usize) -> *mut Loaded =
        unsafe { core::mem::transmute(MANA_LOAD.load(Ordering::Acquire)) };
    if let Some(remapped) = remap_color_sighted_asset(req) {
        return unsafe { original(sret, remapped.as_ptr(), remapped.len()) };
    }
    let allocate = ALLOCATE.load(Ordering::Acquire);
    if allocate != 0 && req.starts_with(b"mana/") && unsafe { serve(req, allocate, sret) } {
        return sret;
    }
    unsafe { original(sret, path, len) }
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {eq_mana_artwork_entry}",
    "{eq_mana_artwork_entry}:",
    "mov x2, x8",
    "b {eq_mana_artwork_load}",
    eq_mana_artwork_entry = sym eq_mana_artwork_entry,
    eq_mana_artwork_load = sym eq_mana_artwork_load,
);

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_mana_artwork_entry();
}

#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
unsafe extern "C-unwind" fn eq_mana_artwork_load(
    path: *const u8,
    len: usize,
    sret: *mut Loaded,
) -> crate::utils::arm64::Pair {
    // SAFETY: host passes a valid UTF-8 asset path slice.
    let req = unsafe { std::slice::from_raw_parts(path, len) };
    let tramp = MANA_LOAD.load(Ordering::Acquire);
    if let Some(remapped) = remap_color_sighted_asset(req) {
        return unsafe {
            crate::utils::arm64::call_sret(
                tramp,
                sret.cast(),
                [remapped.as_ptr() as usize, remapped.len(), 0, 0, 0, 0, 0, 0],
            )
        };
    }
    let allocate = ALLOCATE.load(Ordering::Acquire);
    if allocate != 0 && req.starts_with(b"mana/") && unsafe { serve(req, allocate, sret) } {
        return crate::utils::arm64::Pair(0, 0);
    }
    // SAFETY: the hook trampoline shares the asset loader's ABI (sret in x8, path/len in x0/x1).
    unsafe { crate::utils::arm64::call_sret(tramp, sret.cast(), [path as usize, len, 0, 0, 0, 0, 0, 0]) }
}

pub fn has(path: &str) -> bool {
    ASSETS.iter().any(|&(asset, _)| asset == path)
}

#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
/// Serves `bytes` at `path`, in place of what was there before.
pub fn add(path: impl Into<Cow<'static, str>>, bytes: impl Into<Arc<[u8]>>) {
    let (path, bytes) = (path.into(), bytes.into());
    let mut runtime = RUNTIME.write().unwrap_or_else(|err| err.into_inner());
    match runtime.iter_mut().find(|(name, _)| *name == path) {
        Some(entry) => entry.1 = bytes,
        None => runtime.push((path, bytes)),
    }
}

/// Stops serving `path` and frees its bytes.
#[cfg(any(target_os = "macos", test))]
pub fn remove(path: &str) {
    RUNTIME
        .write()
        .unwrap_or_else(|err| err.into_inner())
        .retain(|(name, _)| name != path);
}

pub fn install(image: &Image) -> String {
    crate::api::styles::options::reload_icons();
    let loader = match gpui::asset_loader(image) {
        Ok(loader) => loader,
        Err(err) => return format!("artwork: asset loader not hooked: {err}"),
    };
    #[cfg(not(target_arch = "aarch64"))]
    let entry = load as *const () as usize;
    #[cfg(target_arch = "aarch64")]
    let entry = eq_artwork_entry as *const () as usize;
    // SAFETY: this is the native asset loader, matched by bundle identity and call shape, and the host has no
    // thread running it yet.
    let status = match unsafe { Hook::install(loader, entry, &LOAD) } {
        Ok(_) => format!("artwork: asset loader hooked at {loader:#x}"),
        Err(err) => return format!("artwork: asset loader not hooked: {err}"),
    };
    // Also hook the separate `mana` asset bundle (`mana/status-*.svg`) for ColorSighted.
    if let Ok(mana_loader) = gpui::mana_asset_loader(image)
        && mana_loader != loader
    {
        #[cfg(not(target_arch = "aarch64"))]
        let mana_entry = mana_load as *const () as usize;
        #[cfg(target_arch = "aarch64")]
        let mana_entry = eq_mana_artwork_entry as *const () as usize;
        // SAFETY: same GPUI `AssetSource::load` ABI on the `mana` bundle.
        if let Ok(hook) = unsafe { Hook::install(mana_loader, mana_entry, &MANA_LOAD) } {
            std::mem::forget(hook);
            crate::log(&format!(
                "artwork: hooked mana asset loader at {:#x} for ColorSighted",
                mana_loader - image.base
            ));
        }
    }
    status
}

pub fn ready(allocator: usize) {
    ALLOCATE.store(allocator, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn served(path: &str) -> Vec<Vec<u8>> {
        let runtime = RUNTIME.read().unwrap_or_else(|err| err.into_inner());
        runtime
            .iter()
            .filter(|(name, _)| name == path)
            .map(|(_, bytes)| bytes.to_vec())
            .collect()
    }

    #[test]
    fn adding_a_path_again_replaces_its_bytes_and_removing_frees_them() {
        let path = "equicord/nobody/art.png";
        add(path, vec![1u8, 2]);
        add(path, vec![3u8]);
        assert_eq!(served(path), [vec![3u8]]);
        remove(path);
        assert!(served(path).is_empty());
    }

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
            }
        }
        !crc
    }

    fn decode_png(bytes: &[u8]) -> Option<(u32, u32)> {
        if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return None;
        }
        let (mut at, mut header, mut data) = (8, None, Vec::new());
        while let Some(head) = bytes.get(at..at + 8) {
            let length = u32::from_be_bytes(head[..4].try_into().ok()?) as usize;
            let body = bytes.get(at + 8..at + 8 + length)?;
            let stored = u32::from_be_bytes(bytes.get(at + 8 + length..at + 12 + length)?.try_into().ok()?);
            if crc32(bytes.get(at + 4..at + 8 + length)?) != stored {
                return None;
            }
            match &head[4..] {
                b"IHDR" if length == 13 => {
                    let width = u32::from_be_bytes(body[..4].try_into().ok()?);
                    let height = u32::from_be_bytes(body[4..8].try_into().ok()?);
                    let (depth, color) = (body[8], body[9]);
                    let channels = match color {
                        0 | 3 => 1,
                        2 => 3,
                        4 => 2,
                        6 => 4,
                        _ => return None,
                    };
                    let valid_depth = match color {
                        0 => matches!(depth, 1 | 2 | 4 | 8 | 16),
                        3 => matches!(depth, 1 | 2 | 4 | 8),
                        _ => matches!(depth, 8 | 16),
                    };
                    if width == 0 || height == 0 || !valid_depth || body[12] != 0 {
                        return None;
                    }
                    header = Some((width, height, channels * usize::from(depth)));
                }
                b"IDAT" => data.extend_from_slice(body),
                b"IEND" => break,
                _ => {}
            }
            at += length + 12;
        }
        let (width, height, bits_per_pixel) = header?;
        let raw = miniz_oxide::inflate::decompress_to_vec_zlib(&data).ok()?;
        let row = 1 + (width as usize * bits_per_pixel).div_ceil(8);
        if raw.len() != row * height as usize || raw.chunks(row).any(|line| line[0] > 4) {
            return None;
        }
        Some((width, height))
    }

    fn base64_pngs(svg: &[u8]) -> Vec<Vec<u8>> {
        let text = String::from_utf8_lossy(svg);
        text.match_indices("data:image/png;base64,")
            .filter_map(|(at, marker)| {
                let rest = &text[at + marker.len()..];
                let encoded = rest.get(..rest.find('"')?)?;
                let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0u32);
                for byte in encoded.bytes() {
                    let value = match byte {
                        b'A'..=b'Z' => byte - b'A',
                        b'a'..=b'z' => byte - b'a' + 26,
                        b'0'..=b'9' => byte - b'0' + 52,
                        b'+' => 62,
                        b'/' => 63,
                        b'=' => continue,
                        _ => return None,
                    };
                    acc = acc << 6 | u32::from(value);
                    bits += 6;
                    if bits >= 8 {
                        bits -= 8;
                        out.push((acc >> bits) as u8);
                        acc &= (1 << bits) - 1;
                    }
                }
                Some(out)
            })
            .collect()
    }

    #[test]
    fn embedded_pngs_decode_to_valid_non_zero_images() {
        let mut decoded = 0;
        let mut check = |asset: &str, png: &[u8]| {
            let (width, height) = decode_png(png).unwrap_or_else(|| panic!("{asset} is not a valid PNG"));
            assert!(width > 0 && height > 0, "{asset} has zero size");
            decoded += 1;
        };
        for &(name, bytes) in ASSETS {
            if name.ends_with(".png") {
                check(name, bytes);
            } else {
                for png in base64_pngs(bytes) {
                    check(name, &png);
                }
            }
        }
        for png in base64_pngs(include_bytes!("../assets/toolbox.svg")) {
            check("toolbox.svg", &png);
        }
        assert!(decoded >= 8, "only {decoded} embedded PNGs checked");
    }

    #[test]
    fn banner_is_sixteen_by_nine() {
        let banner = ASSETS
            .iter()
            .find(|&&(name, _)| name == BANNER)
            .map(|&(_, bytes)| bytes)
            .unwrap_or_else(|| panic!("{BANNER} is missing"));
        let (width, height) = decode_png(banner).unwrap_or_else(|| panic!("{BANNER} is not a valid PNG"));
        assert_eq!(width * 9, height * 16, "{BANNER} is {width}x{height}");
    }
}
