//! Phoenix's "Enable Unread Message Badge" setting, which counts ignore.
//!
//! The setting is stored in the notification preferences and read by the badge
//! apply, which drops the unread dot when it is off but re-applies every other
//! state, so a count still shows on the taskbar. The apply is patched to leave
//! the setting in charge of the whole badge (see
//! [`phoenix_sigs::locate::badge`]), which also clears an icon the off setting
//! no longer wants: the patch makes the apply read `None` where it read the
//! count, so the platform setter runs and takes the overlay away.

use phoenix_hook::image::Image;
use phoenix_sigs::locate;

/// Patches the badge apply during [`crate::prepare`].
pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   let patch = match crate::located::UNREAD_BADGE.get(ix) {
      Ok(patch) => patch,
      Err(err) => {
         log::warn!("desktop unread badge: {err}, counts still ignore the setting");
         return;
      },
   };
   // SAFETY: runs from `prepare` before Discord's threads execute, and the
   // patch is one condition byte, so the instruction is the old or the new one
   // whole.
   match unsafe { locate::apply_all(image, &[patch], true) } {
      Ok(()) => log::info!(
         "desktop unread badge: patched the count override at {:#x}",
         patch.site
      ),
      Err(err) => log::warn!("desktop unread badge: patch failed: {err}"),
   }
}
