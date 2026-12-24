use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::CallbackVtable;
use super::surface_hover::PointerHits;
use super::surface_native_input::Sites;
use super::surface_pointer::{self, MouseInput};
use crate::plugin_api::surface_classes::SurfaceEvent;
use crate::utils::hook::Hook;

pub(super) static INPUT: OnceLock<(&Sites, &PointerHits)> = OnceLock::new();
static MOUSE_DISPATCH: AtomicUsize = AtomicUsize::new(0);

static DOWN: CallbackVtable = CallbackVtable::new(mouse_down as *const c_void);
static MOVE: CallbackVtable = CallbackVtable::new(mouse_move as *const c_void);
static EXIT: CallbackVtable = CallbackVtable::new(mouse_exit as *const c_void);

pub(super) fn install(sites: &'static Sites, hits: &'static PointerHits) -> Result<(), String> {
    INPUT
        .set((sites, hits))
        .map_err(|_| "mouse sites already initialized")?;
    // SAFETY: both dispatch phases validated the Window, erased payload and App arguments.
    let hook = unsafe {
        Hook::install(
            sites.event.control.entry,
            mouse_dispatch as *const () as usize,
            &MOUSE_DISPATCH,
        )?
    };
    std::mem::forget(hook);
    Ok(())
}

unsafe extern "C-unwind" fn mouse_dispatch(window: usize, input: usize, vtable: usize, app: usize) {
    // SAFETY: the hook publishes the original before dispatch can enter the replacement.
    let original: unsafe extern "C-unwind" fn(usize, usize, usize, usize) =
        unsafe { std::mem::transmute(MOUSE_DISPATCH.load(Ordering::Acquire)) };
    let hits = INPUT.get().map(|&(_, hits)| hits);
    unsafe { surface_pointer::with_dispatch(window, hits, || original(window, input, vtable, app)) };
}

pub(super) unsafe fn attach(interactivity: *mut u8, mount: Option<(u64, &'static str)>) {
    let (capture, mask) = surface_pointer::listener_capture(mount);
    if mask & SurfaceEvent::MOUSE_MASK == 0 || MOUSE_DISPATCH.load(Ordering::Acquire) == 0 {
        return;
    }
    let (Some((sites, _)), Some(controls)) = (INPUT.get(), super::CONTROLS.get()) else {
        return;
    };
    let listeners = &sites.listeners;
    let allocate = controls.builders.allocate;
    // SAFETY: prepaint owns the Div and the locator checked all three listener vectors.
    unsafe {
        if mask & SurfaceEvent::Down.mask() != 0 {
            surface_pointer::append(listeners.grow, interactivity, listeners.down, capture, &DOWN, allocate);
        }
        if mask & SurfaceEvent::MOTION_MASK != 0 {
            surface_pointer::append(
                listeners.grow,
                interactivity,
                listeners.movement,
                capture,
                &MOVE,
                allocate,
            );
            surface_pointer::append(listeners.grow, interactivity, listeners.exit, capture, &EXIT, allocate);
        }
    }
}

unsafe extern "C-unwind" fn mouse_down(
    capture: *const [usize; 3],
    event: *const u8,
    phase: u8,
    hitbox: usize,
    window: usize,
    app: usize,
) {
    if let Some((sites, hits)) = INPUT.get() {
        unsafe {
            surface_pointer::dispatch(
                &sites.event,
                hits,
                capture,
                event,
                phase,
                hitbox,
                window,
                app,
                MouseInput::Down,
            )
        };
    }
}

unsafe extern "C-unwind" fn mouse_move(
    capture: *const [usize; 3],
    event: *const u8,
    phase: u8,
    hitbox: usize,
    window: usize,
    app: usize,
) {
    if let Some((sites, hits)) = INPUT.get() {
        unsafe {
            surface_pointer::dispatch(
                &sites.event,
                hits,
                capture,
                event,
                phase,
                hitbox,
                window,
                app,
                MouseInput::Move,
            )
        };
    }
}

unsafe extern "C-unwind" fn mouse_exit(
    capture: *const [usize; 3],
    event: *const u8,
    phase: u8,
    _hitbox: usize,
    window: usize,
    app: usize,
) {
    if let Some((sites, _)) = INPUT.get() {
        unsafe { surface_pointer::mouse_exit(&sites.event, capture, event, phase, window, app) };
    }
}
