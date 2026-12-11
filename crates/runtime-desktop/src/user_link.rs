//! Opening the profile popout for a clicked mention of a user Discord has
//! not loaded, for the `open-unloaded-users` tweak.

use std::sync::{
   Mutex,
   OnceLock,
   PoisonError,
};

use phoenix_sigs::locate::{
   CodePatch,
   apply_all,
   user_link,
};

static PATCH: OnceLock<CodePatch> = OnceLock::new();
/// Plugins holding the patch in.
static HOLDERS: Mutex<usize> = Mutex::new(0);

pub fn install(ix: &crate::located::LazyIndex<'_>) {
   match crate::located::get("user_link::open_unloaded_users", || {
      user_link::open_unloaded_users(ix)
   }) {
      Ok(patch) => {
         let _ = PATCH.set(patch);
      },
      Err(err) => log::warn!("unloaded users: {err}, their mentions stay unclickable"),
   }
}

/// Takes a hold, patching on the first one. False when this build's check
/// was not found or not writable.
pub fn acquire() -> bool {
   let Some(patch) = PATCH.get() else {
      return false;
   };
   let mut holders = HOLDERS.lock().unwrap_or_else(PoisonError::into_inner);
   if *holders == 0 && !write(patch, true) {
      return false;
   }
   *holders += 1;
   true
}

/// Drops a hold [`acquire`] took, restoring Discord's code after the last.
pub fn release() {
   let Some(patch) = PATCH.get() else {
      return;
   };
   let mut holders = HOLDERS.lock().unwrap_or_else(PoisonError::into_inner);
   *holders = holders.saturating_sub(1);
   if *holders == 0 {
      write(patch, false);
   }
   // Held through the write, so an acquire cannot patch in between.
   drop(holders);
}

fn write(patch: &CodePatch, on: bool) -> bool {
   let Some(state) = phoenix_runtime::state() else {
      return false;
   };
   // SAFETY: the locator patches one 2-byte x86 `test` or one aligned arm64
   // instruction, so a thread running the click sees the old or the new one
   // whole.
   unsafe { apply_all(&state.image, std::slice::from_ref(patch), on) }
      .inspect_err(|err| log::error!("unloaded users: {err}"))
      .is_ok()
}
