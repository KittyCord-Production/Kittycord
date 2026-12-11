//! The `native-titlebar` tweak: Discord's window asks the compositor for its
//! titlebar and frame ([`phoenix_sigs::locate::titlebar`]).
//!
//! GPUI asks each backend's `request_decorations` for client-side decorations
//! when it opens the window. Asked server-side instead, a compositor with
//! `xdg-decoration` (KDE, Sway, Hyprland) or an X11 window manager draws its
//! titlebar, and Discord stops drawing its own window buttons. GNOME's Wayland
//! session has no server-side decorations, so GPUI keeps Discord's there. The
//! request comes after plugins load, so a hold taken at plugin start reaches
//! the first window, and one taken later the next start's.

use std::{
   ffi::c_void,
   sync::{
      OnceLock,
      atomic::{
         AtomicBool,
         Ordering,
      },
   },
};

use phoenix_hook::image::Image;
use phoenix_sigs::locate::titlebar;

/// `request_decorations(&self, WindowDecorations)`.
type RequestFn = unsafe extern "C" fn(*const c_void, u8);

/// `WindowDecorations::Server`.
const SERVER: u8 = 0;

static WAYLAND: OnceLock<RequestFn> = OnceLock::new();
static X11: OnceLock<RequestFn> = OnceLock::new();
static ON: AtomicBool = AtomicBool::new(false);

/// Hooks both backends' `request_decorations` from [`crate::prepare`].
pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   let found = match crate::located::get("titlebar::decorations", || titlebar::decorations(ix)) {
      Ok(found) => found,
      Err(err) => {
         log::warn!("native titlebar: {err}, Discord keeps drawing its titlebar");
         return;
      },
   };
   for (target, detour, slot) in [
      (found.wayland, wayland as *const () as usize, &WAYLAND),
      (found.x11, x11 as *const () as usize, &X11),
   ] {
      // SAFETY: runs from `prepare` before Discord's threads, and each
      // detour has `request_decorations`' ABI.
      if let Some(original) =
         unsafe { crate::hook::<RequestFn>(image, target, detour, "native titlebar") }
      {
         let _ = slot.set(original);
         log::info!("native titlebar: hooked @ {target:#x}");
      }
   }
}

/// Whether either backend is hooked.
pub fn ready() -> bool {
   WAYLAND.get().is_some() || X11.get().is_some()
}

/// Turns the tweak on or off for windows opened from now on.
pub fn enable(on: bool) {
   ON.store(on, Ordering::Release);
}

fn decorations(asked: u8) -> u8 {
   if ON.load(Ordering::Acquire) {
      SERVER
   } else {
      asked
   }
}

unsafe extern "C" fn wayland(window: *const c_void, asked: u8) {
   let original = *WAYLAND.wait();
   // SAFETY: forwards GPUI's own call.
   unsafe { original(window, decorations(asked)) }
}

unsafe extern "C" fn x11(window: *const c_void, asked: u8) {
   let original = *X11.wait();
   // SAFETY: forwards GPUI's own call.
   unsafe { original(window, decorations(asked)) }
}
