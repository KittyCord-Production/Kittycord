use std::collections::BTreeSet;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::locate::literal_loads;
use crate::plugin_api::tweaks::Tweak;
use crate::utils::hook::Hook;
use crate::utils::image::Image;

const GUILD_AFK_FILE: &[u8] = b"guild_afk_timeout.rs";

static MOVE_TRAMP: AtomicUsize = AtomicUsize::new(0);
static DISCONNECT_TRAMP: AtomicUsize = AtomicUsize::new(0);
static READY: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AfkPolls {
    pub move_poll: usize,
    pub disconnect_poll: usize,
}

fn vtable_slots(image: &Image, method: usize) -> Vec<usize> {
    let mut slots: Vec<usize> = image
        .pointer_refs(method)
        .into_iter()
        .filter(|&slot| {
            let Some(vtable) = slot.checked_sub(24) else {
                return false;
            };
            let read = |at: usize| image.read_uint(vtable + at, 8);
            let (Some(drop_fn), Some(size), Some(align)) = (read(0), read(8), read(16)) else {
                return false;
            };
            image.function_start(drop_fn) == Some(drop_fn)
                && (1..=0x1_0000).contains(&size)
                && align.is_power_of_two()
                && align <= 64
        })
        .collect();
    slots.sort_unstable();
    slots.dedup();
    slots
}

fn poll_of(image: &Image, func: usize) -> Result<usize, String> {
    let is_poll = |start: usize| !vtable_slots(image, start).is_empty();
    if is_poll(func) {
        return Ok(func);
    }
    let mut callers: Vec<usize> = image
        .callers(func)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    callers.sort_unstable();
    callers.dedup();
    let [caller] = callers[..] else {
        return Err(format!("{func:#x} has {} callers", callers.len()));
    };
    if is_poll(caller) {
        Ok(caller)
    } else {
        Err(format!(
            "neither {func:#x} nor its caller {caller:#x} is a Future::poll"
        ))
    }
}

fn marker_poll(image: &Image, marker: &[u8], what: &str) -> Result<usize, String> {
    let funcs: BTreeSet<usize> = literal_loads(image, marker)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    let traced: BTreeSet<usize> = image
        .functions_in_file(GUILD_AFK_FILE)
        .into_iter()
        .map(|(start, _)| start)
        .collect();
    let mut selected: Vec<usize> = funcs.iter().copied().filter(|func| traced.contains(func)).collect();
    if selected.is_empty() {
        selected = funcs.into_iter().collect();
    }
    let [func] = selected[..] else {
        return Err(format!("{what} not unique ({} matches)", selected.len()));
    };
    poll_of(image, func)
}

pub fn locate_guild_afk(image: &Image) -> Result<AfkPolls, String> {
    Ok(AfkPolls {
        move_poll: marker_poll(image, b"afk move", "guild AFK move")?,
        disconnect_poll: marker_poll(image, b"afk disconnect", "guild AFK disconnect")?,
    })
}

fn disabled() -> bool {
    Tweak::NoAfkMove.active()
}

extern "C-unwind" fn move_poll_detour(future: *mut c_void, cx: *mut c_void) -> u8 {
    if disabled() {
        return 0;
    }
    let original: extern "C-unwind" fn(*mut c_void, *mut c_void) -> u8 =
        unsafe { std::mem::transmute(MOVE_TRAMP.load(Ordering::Acquire)) };
    original(future, cx)
}

extern "C-unwind" fn disconnect_poll_detour(future: *mut c_void, cx: *mut c_void) -> u8 {
    if disabled() {
        return 0;
    }
    let original: extern "C-unwind" fn(*mut c_void, *mut c_void) -> u8 =
        unsafe { std::mem::transmute(DISCONNECT_TRAMP.load(Ordering::Acquire)) };
    original(future, cx)
}

pub fn ready() -> bool {
    READY.load(Ordering::Acquire)
}

pub fn install(image: &Image) -> String {
    let polls = match locate_guild_afk(image) {
        Ok(polls) => polls,
        Err(error) => return format!("guild AFK: {error}"),
    };
    #[cfg(target_arch = "x86_64")]
    {
        match unsafe {
            Hook::install_all(&[
                (polls.move_poll, move_poll_detour as *const () as usize, &MOVE_TRAMP),
                (
                    polls.disconnect_poll,
                    disconnect_poll_detour as *const () as usize,
                    &DISCONNECT_TRAMP,
                ),
            ])
        } {
            Ok(()) => {
                READY.store(true, Ordering::Release);
                format!(
                    "guild AFK: hooked move at {:#x} and disconnect at {:#x}",
                    polls.move_poll - image.base,
                    polls.disconnect_poll - image.base
                )
            }
            Err((_, error)) => format!("guild AFK: {error}"),
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = polls;
        "guild AFK: arm64 is not supported yet".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Pins};

    #[test]
    fn locates_the_guild_afk_polls() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let found = locate_guild_afk(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "guild_afk");
            pins.pin("move_poll", Some(Address(found.move_poll - image.base)));
            pins.pin("disconnect_poll", Some(Address(found.disconnect_poll - image.base)));
        }
    }
}
