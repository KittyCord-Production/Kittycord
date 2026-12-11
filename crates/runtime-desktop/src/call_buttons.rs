//! The DM header's voice and video call buttons, which
//! `phoenix.ui.hide("dm.call")` leaves out. A `Some(CallButton)` owns its
//! label, so while hidden the detour answers no button for both without
//! calling the original.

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
use phoenix_sigs::locate::calls;

/// `call_buttons(out, client, channel_id) -> out`.
type CallButtonsFn = unsafe extern "C" fn(*mut usize, *const c_void, u64) -> *mut usize;

static HIDDEN: AtomicBool = AtomicBool::new(false);
/// The original, and where the video button sits in its return slot.
static ORIGINAL: OnceLock<(CallButtonsFn, usize)> = OnceLock::new();

pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   let found = match crate::located::get("calls::call_buttons", || calls::call_buttons(ix)) {
      Ok(found) => found,
      Err(err) => return log::warn!("call buttons: {err}, the call buttons stay"),
   };
   // SAFETY: runs before Discord's threads, and the detour has the sret
   // builder's ABI.
   let hooked = unsafe {
      crate::hook_sret::<CallButtonsFn>(
         image,
         found.func,
         detour as *const () as usize,
         "call buttons",
      )
   };
   if let Some(original) = hooked {
      let _ = ORIGINAL.set((original, found.video));
   }
}

pub fn ready() -> bool {
   ORIGINAL.get().is_some()
}

pub fn hide(on: bool) {
   if HIDDEN.swap(on, Ordering::AcqRel) != on {
      crate::accessories::invalidate_discord_windows();
   }
}

unsafe extern "C" fn detour(out: *mut usize, client: *const c_void, channel: u64) -> *mut usize {
   let &(original, video) = ORIGINAL.wait();
   if !HIDDEN.load(Ordering::Acquire) {
      // SAFETY: the trampoline runs the original with Phoenix's arguments.
      return unsafe { original(out, client, channel) };
   }
   // SAFETY: `out` is the caller's return slot for both buttons, the video
   // one at the decoded offset, and an all-ones first word is `None`.
   unsafe {
      out.write(usize::MAX);
      out.byte_add(video).write(usize::MAX);
   }
   out
}
