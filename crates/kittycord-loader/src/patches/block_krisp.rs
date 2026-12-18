use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(all(windows, target_arch = "x86_64"))]
use std::{
    io::Read,
    sync::{Mutex, OnceLock},
};

use super::locate::{functions_referencing, x86_entry};
use crate::api::settings_model;
use crate::utils::hook::Hook;
use crate::utils::image::Image;

static KRISP_INIT_TRAMP: AtomicUsize = AtomicUsize::new(0);
const INIT_ANCHOR: &[u8] = b"krispGlobalInit: Null input argument";

#[cfg(all(windows, target_arch = "x86_64"))]
const MEDIA_CACHE_FILE: &str = "media-locator.bin";
#[cfg(all(windows, target_arch = "x86_64"))]
const MEDIA_CACHE_MAX: usize = 64 * 1024;
#[cfg(all(windows, target_arch = "x86_64"))]
static MEDIA_CACHE: OnceLock<Vec<u8>> = OnceLock::new();
#[cfg(all(windows, target_arch = "x86_64"))]
static PENDING_MEDIA_CACHE: Mutex<Option<Vec<u8>>> = Mutex::new(None);

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn preload_media_cache() {
    let path = crate::home().join("cache").join(MEDIA_CACHE_FILE);
    let Ok(file) = std::fs::File::open(path) else { return };
    let mut bytes = Vec::new();
    if file.take((MEDIA_CACHE_MAX + 1) as u64).read_to_end(&mut bytes).is_ok() && bytes.len() <= MEDIA_CACHE_MAX {
        let _ = MEDIA_CACHE.set(bytes);
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn save_media_cache() {
    let Some(bytes) = PENDING_MEDIA_CACHE.lock().unwrap_or_else(|err| err.into_inner()).take() else {
        return;
    };
    let dir = crate::home().join("cache");
    if let Err(err) = crate::write_locator_cache(&dir.join(MEDIA_CACHE_FILE), &dir, &bytes) {
        PENDING_MEDIA_CACHE
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get_or_insert(bytes);
        crate::log(&format!("media locate cache: could not save: {err}"));
    } else {
        crate::log(&format!(
            "media locate cache: saved {} bytes for the next launch",
            bytes.len()
        ));
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn media_cache_entry(image: &Image, build: &str, bytes: &[u8]) -> Option<usize> {
    let saved = bytes.strip_prefix(build.as_bytes())?.strip_prefix(b"\n")?;
    let functions = image
        .cached_literal_lea_refs(saved, INIT_ANCHOR)?
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    krisp_entry(image, functions).ok()
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn locate_media_krisp(image: &Image) -> Result<(usize, bool), String> {
    let build = image.build().ok();
    if let (Some(build), Some(bytes)) = (&build, MEDIA_CACHE.get())
        && let Some(target) = media_cache_entry(image, build, bytes)
    {
        return Ok((target, true));
    }
    let target = locate_block_krisp(image)?;
    if let (Some(build), Some(saved)) = (build, image.snapshot())
        && build.len() + 1 + saved.len() <= MEDIA_CACHE_MAX
    {
        let mut bytes = build.into_bytes();
        bytes.push(b'\n');
        bytes.extend(saved);
        *PENDING_MEDIA_CACHE.lock().unwrap_or_else(|err| err.into_inner()) = Some(bytes);
    }
    Ok((target, false))
}

pub fn locate_block_krisp(image: &Image) -> Result<usize, String> {
    krisp_entry(image, functions_referencing(image, INIT_ANCHOR))
}

fn krisp_entry(image: &Image, functions: std::collections::BTreeSet<usize>) -> Result<usize, String> {
    let fns: Vec<usize> = functions.into_iter().collect();
    match fns[..] {
        [target] => x86_entry(image, target, 3),
        _ => Err(format!("krispGlobalInit not unique ({} matches)", fns.len())),
    }
}

extern "C-unwind" fn krisp_init_detour(working_dir: *const c_void, log_cb: *const c_void, log_level: i32) -> i32 {
    if settings_model::get_or("plugins.BlockKrisp.enabled", false) {
        return 1;
    }
    let orig = KRISP_INIT_TRAMP.load(Ordering::Acquire);
    let f: extern "C-unwind" fn(*const c_void, *const c_void, i32) -> i32 = unsafe { std::mem::transmute(orig) };
    f(working_dir, log_cb, log_level)
}

#[cfg(target_arch = "aarch64")]
pub fn install(image: &Image) -> String {
    match locate_block_krisp(image) {
        Ok(target) => {
            match unsafe { Hook::install(target, krisp_init_detour as *const () as usize, &KRISP_INIT_TRAMP) } {
                Ok(h) => {
                    std::mem::forget(h);
                    format!("BlockKrisp: hooked krispGlobalInit at {:#x}", target - image.base)
                }
                Err(e) => format!("BlockKrisp: hook failed: {e}"),
            }
        }
        Err(e) => format!("BlockKrisp: {e}"),
    }
}

#[cfg(target_arch = "x86_64")]
pub fn install(image: &Image) -> String {
    match locate_block_krisp(image) {
        Ok(target) => {
            match unsafe { Hook::install(target, krisp_init_detour as *const () as usize, &KRISP_INIT_TRAMP) } {
                Ok(h) => {
                    std::mem::forget(h);
                    format!("BlockKrisp: hooked krispGlobalInit at {:#x}", target - image.base)
                }
                Err(e) => format!("BlockKrisp: hook failed: {e}"),
            }
        }
        #[cfg(windows)]
        Err(_) => format!(
            "BlockKrisp: {}",
            crate::patches::krisp::watch_media_library(|base, size| {
                match locate_media_krisp(&Image::loaded(base, size)) {
                    // SAFETY: `target` starts krispGlobalInit, the detour forwards all three arguments.
                    Ok((target, cached)) => match unsafe {
                        Hook::install(target, krisp_init_detour as *const () as usize, &KRISP_INIT_TRAMP)
                    } {
                        Ok(h) => {
                            std::mem::forget(h);
                            let source = if cached { "cached locator" } else { "scanned locator" };
                            format!(
                                "hooked krispGlobalInit at {:#x} in the media library ({source})",
                                target - base
                            )
                        }
                        Err(e) => format!("hook failed: {e}"),
                    },
                    Err(e) => format!("media library: {e}"),
                }
            })
        ),
        #[cfg(not(windows))]
        Err(e) => format!("BlockKrisp: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn reuses_media_locator_answers_after_rebasing_and_ignores_a_stale_cache() {
        use crate::utils::image::testing::load;

        let Some((_first_mapping, first)) = load("KITTYCORD_TEST_PE_MEDIA") else {
            return;
        };
        let build = first.build().unwrap();
        let entry = locate_block_krisp(&first).unwrap() - first.base;
        let mut bytes = format!("{build}\n").into_bytes();
        bytes.extend(first.snapshot().unwrap());
        let (_second_mapping, second) = load("KITTYCORD_TEST_PE_MEDIA").unwrap();
        assert_ne!(first.base, second.base);
        assert_eq!(media_cache_entry(&second, &build, &bytes), Some(second.base + entry));
        assert_eq!(media_cache_entry(&second, "another build", &bytes), None);
        assert_eq!(media_cache_entry(&second, &build, &bytes[..bytes.len() - 1]), None);
        assert_eq!(locate_block_krisp(&second), Ok(second.base + entry));
    }

    #[test]
    fn locates_the_sites() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let at = |address: usize| Address(address - image.base);
            let mut pins = Pins::open(&image, "block_krisp");
            pins.pin("krisp_global_init", locate_block_krisp(&image).ok().map(at));
        }
    }
}
