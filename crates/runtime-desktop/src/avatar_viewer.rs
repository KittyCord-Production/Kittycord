//! Avatars in the media viewer with copy and save, for
//! `phoenix.ui.unlockAvatarViewer`.
//!
//! libdiscord builds the `ViewerStart` an avatar opens with copying and
//! saving turned off and the viewer's options hidden, where an attachment has
//! them on. While a plugin holds the unlock, a detour on that builder turns
//! them on once it returns, so the viewer's menu and buttons offer what they
//! do for an attachment.

use std::sync::{
   OnceLock,
   atomic::{
      AtomicBool,
      Ordering,
   },
};

use phoenix_hook::image::Image;
use phoenix_sigs::locate::media_viewer::AvatarViewer;

/// `fn(out: &mut ViewerStart, url, len, animated, options) -> out`. The small
/// arguments ride in whole registers or stack slots, so they pass through as
/// `usize`.
type BuildFn = unsafe extern "C" fn(*mut u8, usize, usize, usize, usize) -> *mut u8;

static ORIGINAL: OnceLock<BuildFn> = OnceLock::new();
static FOUND: OnceLock<AvatarViewer> = OnceLock::new();
static UNLOCKED: AtomicBool = AtomicBool::new(false);

/// Hooks the avatar viewer's builder from [`crate::prepare`].
pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   let found = match crate::located::AVATAR_VIEWER.get(ix) {
      Ok(found) => found,
      Err(err) => {
         log::warn!("avatar viewer: {err}, avatars stay locked");
         return;
      },
   };
   let _ = FOUND.set(found);
   // SAFETY: runs before Discord's threads, and `build` has the builder's ABI
   // with the return slot first.
   if let Some(original) = unsafe {
      crate::hook_sret::<BuildFn>(
         image,
         found.build,
         build as *const () as usize,
         "avatar viewer",
      )
   } {
      let _ = ORIGINAL.set(original);
      log::info!("avatar viewer: hooked the builder @ {:#x}", found.build);
   }
}

/// Whether the builder is hooked.
pub fn ready() -> bool {
   ORIGINAL.get().is_some()
}

/// Turns the unlock on or off for the avatars opened from now on.
pub fn unlock(on: bool) {
   UNLOCKED.store(on, Ordering::Release);
}

extern "C" fn build(
   out: *mut u8,
   url: usize,
   len: usize,
   animated: usize,
   options: usize,
) -> *mut u8 {
   // The jump is written just before `ORIGINAL` is set, all before Discord
   // runs.
   let original = *ORIGINAL.wait();
   // SAFETY: the trampoline runs the original with Phoenix's arguments.
   let returned = unsafe { original(out, url, len, animated, options) };
   if UNLOCKED.load(Ordering::Acquire)
      && !returned.is_null()
      && let Some(found) = FOUND.get()
   {
      // SAFETY: `returned` is the `ViewerStart` just built, whose one item
      // the builder allocated, at the offsets the locator read.
      unsafe { open_up(returned, found) };
   }
   returned
}

/// Shows the viewer's options and lets the avatar be copied and saved.
///
/// # Safety
///
/// `start` is a live `ViewerStart` laid out as `found` says.
const unsafe fn open_up(start: *mut u8, found: &AvatarViewer) {
   // SAFETY: forwarded from the caller. The flags are `bool`s, and the items
   // pointer is the `Vec`'s, never null once built.
   unsafe {
      start.offset(found.hide_options).write(0);
      let item = start.offset(found.items).cast::<*mut u8>().read_unaligned();
      if !item.is_null() {
         item.offset(found.copy).write(1);
         item.offset(found.save).write(1);
      }
   }
}
