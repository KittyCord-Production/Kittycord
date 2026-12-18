use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::{functions_referencing, x86_entry};
use crate::api::settings_model;
use crate::utils::hook::Hook;
use crate::utils::image::Image;

static NO_RPC_TRAMP: AtomicUsize = AtomicUsize::new(0);

pub fn locate_no_rpc(image: &Image) -> Result<usize, String> {
    let fns: Vec<usize> = functions_referencing(
        image,
        b"rpc: every discord-ipc slot and RPC port is taken; this account has no local RPC",
    )
    .into_iter()
    .collect();
    match fns[..] {
        [poll_fn] => x86_entry(image, poll_fn, 2),
        _ => Err(format!("RpcServerFuture::poll not unique ({})", fns.len())),
    }
}

extern "C-unwind" fn no_rpc_poll_detour(fut: *mut c_void, cx: *mut c_void) -> u8 {
    if settings_model::get_or("plugins.NoRPC.enabled", false) {
        // Leave generator state at 0 (Unresumed) so `drop_in_place` frees all fields cleanly.
        return 0;
    }
    let orig = NO_RPC_TRAMP.load(Ordering::Acquire);
    let f: extern "C-unwind" fn(*mut c_void, *mut c_void) -> u8 = unsafe { std::mem::transmute(orig) };
    f(fut, cx)
}

pub fn install(image: &Image) -> String {
    match locate_no_rpc(image) {
        Ok(target) => match unsafe { Hook::install(target, no_rpc_poll_detour as *const () as usize, &NO_RPC_TRAMP) } {
            Ok(h) => {
                std::mem::forget(h);
                format!("NoRPC: hooked RpcServerFuture::poll at {:#x}", target - image.base)
            }
            Err(e) => format!("NoRPC: hook failed: {e}"),
        },
        Err(e) => format!("NoRPC: {e}"),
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
            let mut pins = Pins::open(&image, "no_rpc");
            pins.pin("poll", locate_no_rpc(&image).ok().map(at));
        }
    }
}
