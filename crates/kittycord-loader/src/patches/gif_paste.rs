use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::Code;

use super::locate::{functions_referencing, x86_code, x86_entry};
use crate::api::settings_model;
use crate::utils::hook::Hook;
use crate::utils::image::Image;

static GIF_PASTE_TRAMP: AtomicUsize = AtomicUsize::new(0);

pub fn locate_gif_paste(image: &Image) -> Result<usize, String> {
    let picked = functions_referencing(
        image,
        b"discord_desktop::chat::actions::pickers::<impl discord_desktop::chat::pane::ChatPaneView>::chat_send_gif_link::{{closure}}",
    );
    let fns = if picked.is_empty() {
        functions_referencing(
            image,
            b"<discord_desktop_chat::chat::pane::ChatPaneView as discord_desktop_chat::chat::pane_pickers::PanePickers>::chat_send_gif_link::{{closure}}",
        )
    } else {
        picked.clone()
    };
    let (1, Some(&closure_fn)) = (fns.len(), fns.first()) else {
        return Err(format!("chat_send_gif_link closure not unique ({} matches)", fns.len()));
    };
    let unique_caller = |func: usize, label: &str| -> Result<usize, String> {
        let mut callers: Vec<usize> = image
            .callers(func)
            .into_iter()
            .filter_map(|site| {
                let start = image.function_start(site)?;
                let end = image.function_bounds(start)?.1;
                let decoded = x86_code(image, start, end).into_iter().any(|ins| {
                    ins.ip() as usize == site
                        && ins.code() == Code::Call_rel32_64
                        && ins.near_branch_target() as usize == func
                });
                decoded.then_some(start)
            })
            .collect();
        callers.sort_unstable();
        callers.dedup();
        match callers[..] {
            [only] => Ok(only),
            _ => Err(format!("{label} not unique ({} matches)", callers.len())),
        }
    };
    let spawn_fn = unique_caller(closure_fn, "chat_send_gif_link spawn")?;
    let send_fn = unique_caller(spawn_fn, "chat_send_gif_link")?;
    if !picked.is_empty() {
        return x86_entry(image, send_fn, 7);
    }
    let inner_fn = unique_caller(send_fn, "on_gif_picked inner")?;
    let thunk = unique_caller(inner_fn, "PanePickers::on_gif_picked vtable thunk")?;
    x86_entry(image, thunk, 7)
}

extern "C-unwind" fn gif_paste_detour(
    pane: *mut c_void,
    url: *mut c_void,
    title: *mut c_void,
    meta: *mut c_void,
    insert_into_composer: usize,
    win: *mut c_void,
    cx: *mut c_void,
) {
    let effective = if settings_model::get_or("plugins.GifPaste.enabled", false) {
        // Normal click inserts the GIF URL into the composer; Shift+click inverts to send.
        insert_into_composer ^ 1
    } else {
        insert_into_composer
    };
    let orig = GIF_PASTE_TRAMP.load(Ordering::Acquire);
    let f: extern "C-unwind" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void, usize, *mut c_void, *mut c_void) =
        unsafe { std::mem::transmute(orig) };
    f(pane, url, title, meta, effective, win, cx);
}

pub fn install(image: &Image) -> String {
    match locate_gif_paste(image) {
        Ok(target) => {
            match unsafe { Hook::install(target, gif_paste_detour as *const () as usize, &GIF_PASTE_TRAMP) } {
                Ok(h) => {
                    std::mem::forget(h);
                    format!("GifPaste: hooked on_gif_picked at {:#x}", target - image.base)
                }
                Err(e) => format!("GifPaste: hook failed: {e}"),
            }
        }
        Err(e) => format!("GifPaste: {e}"),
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
            let mut pins = Pins::open(&image, "gif_paste");
            pins.pin("on_gif_picked", locate_gif_paste(&image).ok().map(at));
        }
    }
}
