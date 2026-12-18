// Without a soundboard bind of the user's own, Phoenix adds ctrl+` and has the Wayland compositor grab it for every
// app (xx-hotkey-v1, the portal list already leaves it out). Only the desktop's list is filtered, so the default
// still works inside Discord.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::functions_referencing;
use crate::utils::image::{Callees, Image, Survivors, choose};

const DEFAULT_SOUNDBOARD_ID: u64 = 1004;
const SOUNDBOARD_HOLD: u8 = 0x13;

#[repr(C)]
#[derive(Clone, Copy)]
struct Bind {
    shortcut: [u64; 5],
    id: u64,
    keys: [u64; 3],
    enabled: u8,
    action: u8,
}

#[repr(C)]
struct Binds {
    custom: [*const Bind; 2],
    registered: [*const Bind; 2],
}

type Collect = extern "C-unwind" fn(*mut Binds, *mut c_void) -> *mut Binds;

static COLLECT_TRAMP: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static KEPT: RefCell<Vec<Bind>> = const { RefCell::new(Vec::new()) };
}

pub fn locate_platform_binds(image: &Image) -> Result<usize, String> {
    if image.arm64 {
        return Err("arm64 is not supported yet".to_owned());
    }
    let callers = |target: usize| -> BTreeSet<usize> {
        image
            .callers(target)
            .into_iter()
            .filter_map(|site| image.function_start(site))
            .collect()
    };
    let labels = functions_referencing(image, b"KEYBIND_SOUNDBOARD_HOLD");
    let candidates: BTreeSet<usize> = image
        .functions_in_file(b"discord-desktop-workspace/src/custom_keybinds.rs")
        .into_iter()
        .flat_map(|(refresh, _)| callers(refresh))
        .collect();
    choose(candidates, Survivors::One, |collect| {
        let builders = callers(collect);
        if builders.len() != 2 {
            return Err(format!("{} callers", builders.len()));
        }
        for builder in builders {
            let mut reached = BTreeSet::from([builder]);
            for _ in 0..3 {
                reached = reached
                    .into_iter()
                    .flat_map(|function| image.callees(function, Callees::CALLS))
                    .collect();
            }
            if reached.is_disjoint(&labels) {
                return Err("a caller does not name the shortcuts".to_owned());
            }
        }
        Ok(collect)
    })
    .named("platform binds")
}

extern "C-unwind" fn collect_detour(out: *mut Binds, cx: *mut c_void) -> *mut Binds {
    // SAFETY: the trampoline is set before the entry is patched, and holds a function of this type.
    let original: Collect = unsafe { std::mem::transmute(COLLECT_TRAMP.load(Ordering::Acquire)) };
    let out = original(out, cx);
    // SAFETY: the original returns its first argument after filling it.
    let [start, end] = unsafe { (*out).registered };
    let len = (end as usize).saturating_sub(start as usize);
    if start.is_null() || !len.is_multiple_of(size_of::<Bind>()) {
        return out;
    }
    // SAFETY: the two pointers are the bounds of Phoenix's list of registered binds.
    let registered = unsafe { std::slice::from_raw_parts(start, len / size_of::<Bind>()) };
    let is_default = |bind: &Bind| bind.id == DEFAULT_SOUNDBOARD_ID && bind.action == SOUNDBOARD_HOLD;
    if !registered.iter().any(is_default) {
        return out;
    }
    KEPT.with_borrow_mut(|kept| {
        // The callers only read the binds, and are done with them before they collect again.
        *kept = registered.iter().copied().filter(|bind| !is_default(bind)).collect();
        let bounds = kept.as_ptr_range();
        // SAFETY: as above.
        unsafe { (*out).registered = [bounds.start, bounds.end] };
    });
    out
}

#[cfg(target_os = "linux")]
pub fn install(image: &Image) -> String {
    use crate::utils::hook::Hook;

    let target = match locate_platform_binds(image) {
        Ok(target) => target,
        Err(error) => return format!("global shortcuts: {error}"),
    };
    // SAFETY: the target was matched in the host's code and the detour has its type.
    match unsafe { Hook::install(target, collect_detour as *const () as usize, &COLLECT_TRAMP) } {
        Ok(hook) => {
            std::mem::forget(hook);
            format!("global shortcuts: hooked at {:#x}", target - image.base)
        }
        Err(error) => format!("global shortcuts: hook failed: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn bind(id: u64, action: u8) -> Bind {
        Bind {
            shortcut: [0; 5],
            id,
            keys: [0; 3],
            enabled: 1,
            action,
        }
    }

    static CUSTOM: [Bind; 1] = [bind(1004, 0x13)];
    static REGISTERED: [Bind; 4] = [bind(1, 0x01), bind(1004, 0x13), bind(1004, 0x05), bind(2, 0x13)];

    extern "C-unwind" fn collect(out: *mut Binds, _: *mut c_void) -> *mut Binds {
        let (custom, registered) = (CUSTOM.as_ptr_range(), REGISTERED.as_ptr_range());
        // SAFETY: the test passes a valid `Binds`.
        unsafe {
            *out = Binds {
                custom: [custom.start, custom.end],
                registered: [registered.start, registered.end],
            };
        }
        out
    }

    #[test]
    fn only_the_default_soundboard_bind_is_kept_from_the_desktop() {
        assert_eq!(size_of::<Bind>(), 0x50);
        assert_eq!(std::mem::offset_of!(Bind, action), 0x49);
        COLLECT_TRAMP.store(collect as *const () as usize, Ordering::Release);
        let mut binds = Binds {
            custom: [std::ptr::null(); 2],
            registered: [std::ptr::null(); 2],
        };
        collect_detour(&mut binds, std::ptr::null_mut());
        let [start, end] = binds.registered;
        // SAFETY: the detour points these at the binds it kept on this thread.
        let kept = unsafe { std::slice::from_raw_parts(start, end.offset_from_unsigned(start)) };
        let kept: Vec<_> = kept.iter().map(|bind| (bind.id, bind.action)).collect();
        assert_eq!(kept, [(1, 0x01), (1004, 0x05), (2, 0x13)]);
        assert_eq!(binds.custom[0], CUSTOM.as_ptr());
    }

    #[test]
    fn locates_the_platform_binds() {
        use crate::utils::pins::{Address, Pins};
        let Some((_memory, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_ELF") else {
            return;
        };
        let mut pins = Pins::open(&image, "global_shortcuts");
        pins.pin(
            "platform_binds",
            locate_platform_binds(&image)
                .ok()
                .map(|address| Address(address - image.base)),
        );
    }
}
