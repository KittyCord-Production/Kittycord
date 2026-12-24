use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{BASICS, CONTROLS, SharedString, Style};
use crate::components::plugin_modal::parse_color;
use crate::utils::hook::Hook;
use crate::utils::intern::Interner;

static LABELS: Interner = Interner::new("menu labels", 4096, 1 << 20);
static COLORS: Mutex<BTreeMap<usize, [f32; 4]>> = Mutex::new(BTreeMap::new());
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn colored(text: &str, meta: &serde_json::Value) -> Option<SharedString> {
    if let Some(name) = meta["color"].as_str()
        && !matches!(name, "" | "default" | "danger")
        && meta["danger"] != true
        && let color = parse_color(Some(name), [f32::NAN; 4])
        && color[0].is_finite()
        && let Ok(key) = LABELS.get(&format!("{name}:{text}"))
        && let Ok(mut colors) = COLORS.lock()
    {
        let label = &key[name.len() + 1..];
        colors.insert(label.as_ptr() as usize, color);
        return Some(SharedString::new(label));
    }
    None
}

pub(crate) fn label(text: &str, meta: &serde_json::Value) -> SharedString {
    colored(text, meta).unwrap_or_else(|| SharedString::owned(text))
}

pub(super) fn install(target: usize) -> Result<(), String> {
    if ORIGINAL.load(Ordering::Acquire) != 0 {
        return Ok(());
    }
    let hook = unsafe { Hook::install(target, entry as *const () as usize, &ORIGINAL) }?;
    std::mem::forget(hook);
    Ok(())
}

#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C" fn entry() {
    core::arch::naked_asm!("mov x2, x8", "b {}", sym add);
}

#[cfg(not(target_arch = "aarch64"))]
unsafe extern "C-unwind" fn entry(out: usize, div: usize, text: usize) -> usize {
    unsafe { add(div, text, out) }
}

#[cfg(target_arch = "aarch64")]
type ResultWords = crate::utils::arm64::Pair;
#[cfg(not(target_arch = "aarch64"))]
type ResultWords = usize;

unsafe extern "C-unwind" fn add(div: usize, text: usize, out: usize) -> ResultWords {
    let original = ORIGINAL.load(Ordering::Acquire);
    if unsafe { (text as *const u8).read() } == crate::api::STATIC_TAG
        && let Some(controls) = CONTROLS.get()
        && let Some(basics) = BASICS.get()
        && let Ok(bytes) = unsafe { SharedString::bytes_at(text as *const u8, 4096) }
        && let Some(color) = COLORS
            .lock()
            .ok()
            .and_then(|colors| colors.get(&(bytes.as_ptr() as usize)).copied())
    {
        let style_mut: extern "C" fn(usize) -> *mut u8 = unsafe { std::mem::transmute(basics.style_mut) };
        let style = Style {
            ptr: style_mut(div),
            layout: &controls.builders.layout,
        };
        style.put(style.layout.text_color, 1u32);
        style.put(style.layout.text_color + 4, color);
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        crate::utils::arm64::call_sret(original, out as *mut u8, [div, text, 0, 0, 0, 0, 0, 0])
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let call: extern "C-unwind" fn(usize, usize, usize) -> usize = unsafe { std::mem::transmute(original) };
        call(out, div, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_text_keeps_independent_menu_colors() {
        let mut keys = Vec::new();
        for name in ["brand", "#00ff00", "default"] {
            let value = label("Open", &serde_json::json!({"color": name}));
            let bytes = unsafe { SharedString::bytes_at((&raw const value).cast(), 256) }.unwrap();
            assert_eq!(bytes, b"Open");
            keys.push(COLORS.lock().unwrap().get(&(bytes.as_ptr() as usize)).copied());
        }
        assert!(keys[0].is_some() && keys[1].is_some());
        assert_ne!(keys[0], keys[1]);
        assert_eq!(keys[2], None);
    }
}
