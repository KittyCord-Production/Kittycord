// Phoenix threads each toolbar Div through its button builders.

#[cfg(all(windows, target_arch = "x86_64"))]
use core::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::components::gpui::{self, Div, Gpui};
use crate::plugin_api::header_bar::registry::Placement;
use crate::plugin_api::notifications::card;
use crate::utils::arguments;
use crate::utils::hook::Hook;
use crate::utils::image::Image;

fn string_refs(image: &Image, label: &[u8]) -> impl Iterator<Item = usize> + use<> {
    image
        .find(label)
        .into_iter()
        .flat_map(|address| image.lea_refs(address))
        .collect::<Vec<_>>()
        .into_iter()
}

fn unique(mut values: Vec<usize>, name: &str) -> Result<usize, String> {
    values.sort_unstable();
    values.dedup();
    match values.as_slice() {
        [one] => Ok(*one),
        _ => Err(format!("{name}: {} candidates", values.len())),
    }
}

const ARGUMENTS: usize = 4;
#[cfg(all(windows, target_arch = "x86_64"))]
const SCOPE_ARGUMENTS: usize = 5;

static TITLE: AtomicUsize = AtomicUsize::new(0);
#[cfg(all(windows, target_arch = "x86_64"))]
static TITLE_SCOPE: AtomicUsize = AtomicUsize::new(0);

#[cfg(all(windows, target_arch = "x86_64"))]
type TitleScope = extern "C-unwind" fn(usize, usize, u32, *mut c_void, *const *mut c_void) -> usize;
#[cfg(target_arch = "x86_64")]
type Builder = extern "C-unwind" fn(*mut Div, *mut Div, usize, usize) -> *mut Div;

fn locate(image: &Image) -> Result<usize, String> {
    unique(
        string_refs(image, b"help-link")
            .filter_map(|site| image.function_start(site))
            .collect(),
        "title bar",
    )
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn title_scope(image: &Image) -> Result<usize, String> {
    let builder = locate(image)?;
    let render = unique(
        image
            .call_refs(builder)
            .into_iter()
            .filter_map(|site| image.function_start(site))
            .collect(),
        "title bar render",
    )?;
    arguments::forwards(image, render, SCOPE_ARGUMENTS).map_err(|refusal| refusal.describe("title bar render"))?;
    Ok(render)
}

#[cfg(all(windows, target_arch = "x86_64"))]
extern "C-unwind" fn scope(out: usize, view: usize, flags: u32, window: *mut c_void, cx: *const *mut c_void) -> usize {
    // SAFETY: the locator verified the title bar render's argument count, and its Context
    // starts with the App.
    let (original, app) = unsafe {
        (
            std::mem::transmute::<usize, TitleScope>(TITLE_SCOPE.load(Ordering::Acquire)),
            cx.read(),
        )
    };
    card::capture_title_view(window);
    gpui::with_window(app, window, || original(out, view, flags, window, cx))
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn install_title_scope(image: &Image) -> String {
    let at = match title_scope(image) {
        Ok(at) => at,
        Err(error) => return format!("title bar native inputs: {error}"),
    };
    // SAFETY: title_scope checks the title bar render's arguments and scope forwards them.
    match unsafe { Hook::install(at, scope as *const () as usize, &TITLE_SCOPE) } {
        Ok(hook) => {
            std::mem::forget(hook);
            "title bar native inputs ready".into()
        }
        Err(error) => format!("title bar native inputs: {error}"),
    }
}

extern "C" fn title_post(out: *mut Div) {
    if !gpui::is_ready() {
        return;
    }
    // SAFETY: the native builder initialized the Div at out, and render reads it only when it adds buttons.
    if let Some(row) = super::render(&Gpui, Placement::HeaderBar, || unsafe { out.read() }) {
        // SAFETY: the caller owns the rebuilt Div through out.
        unsafe { out.write(row) };
    }
    if let Some(card) = gpui::render_with_app(gpui::render_app(), card::overlay) {
        // SAFETY: the Div at out is moved through push_any and written back.
        unsafe { out.write(Gpui.push_any(out.read(), card)) };
    }
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn title(out: *mut Div, row: *mut Div, state: usize, closure: usize) -> *mut Div {
    // SAFETY: the trampoline forwards the native Div builder's original arguments.
    let original: Builder = unsafe { std::mem::transmute(TITLE.load(Ordering::Acquire)) };
    original(out, row, state, closure);
    title_post(out);
    out
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_title_bar_entry();
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl _eq_title_bar_entry",
    ".p2align 2",
    "_eq_title_bar_entry:",
    "    stp x29, x30, [sp, #-32]!",
    "    mov x29, sp",
    "    str x19, [sp, #16]",
    "    mov x19, x8",
    "    adrp x16, {tramp}@PAGE",
    "    ldr x16, [x16, {tramp}@PAGEOFF]",
    "    blr x16",
    "    mov x0, x19",
    "    bl {post}",
    "    ldr x19, [sp, #16]",
    "    ldp x29, x30, [sp], #32",
    "    ret",
    tramp = sym TITLE,
    post = sym title_post,
);

fn entry(image: &Image) -> Result<usize, String> {
    let at = locate(image)?;
    if !image.arm64 {
        arguments::forwards(image, at, ARGUMENTS).map_err(|refusal| refusal.describe("title bar"))?;
    }
    Ok(at)
}

pub fn install(image: &Image) -> String {
    let at = match entry(image) {
        Ok(at) => at,
        Err(error) => return error,
    };
    #[cfg(target_arch = "aarch64")]
    let detour = eq_title_bar_entry as *const () as usize;
    #[cfg(target_arch = "x86_64")]
    let detour = title as *const () as usize;
    // SAFETY: the anchor identifies the title builder, which writes a Div to its sret and reads
    // no stack argument. Both detours pass every argument through.
    match unsafe { Hook::install(at, detour, &TITLE) } {
        Ok(hook) => {
            std::mem::forget(hook);
            crate::plugin_api::notifications::CARDS.store(true, Ordering::Relaxed);
            #[cfg(all(windows, target_arch = "x86_64"))]
            return format!(
                "title bar: hooked at {:#x}, {}",
                at - image.base,
                install_title_scope(image)
            );
            #[cfg(not(all(windows, target_arch = "x86_64")))]
            format!("title bar: hooked at {:#x}", at - image.base)
        }
        Err(error) => format!("title bar: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Pins};

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn locates_native_title_bar_input_context() {
        let Some((_memory, image)) = load("KITTYCORD_TEST_PE") else {
            return;
        };
        let render = super::title_scope(&image).unwrap();
        Pins::open(&image, "title_bar_scope").pin("render", Some(Address(render - image.base)));
    }

    #[test]
    fn locates_the_title_bar_help_builder() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let found = super::locate(&image).ok();
            if let Some(at) = found
                && !image.arm64
            {
                assert_eq!(crate::utils::arguments::forwards(&image, at, super::ARGUMENTS), Ok(()));
            }
            Pins::open(&image, "title_bar").pin("builder", found.map(|at| Address(at - image.base)));
        }
    }
}
