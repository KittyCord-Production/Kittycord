//! Profile popouts drawing every role, with no toggle under them, for the
//! `expand-profile-roles` tweak.

use std::sync::{
   Mutex,
   OnceLock,
   PoisonError,
};

use phoenix_sigs::locate::{
   CodePatch,
   apply_all,
   profile_roles,
};

static PATCHES: OnceLock<Vec<CodePatch>> = OnceLock::new();
/// Plugins holding the patches in.
static HOLDERS: Mutex<usize> = Mutex::new(0);

pub fn install(ix: &crate::located::LazyIndex<'_>) {
   match crate::located::get("profile_roles::expand_roles", || {
      profile_roles::expand_roles(ix)
   }) {
      Ok(patches) => {
         let _ = PATCHES.set(patches);
      },
      Err(err) => log::warn!("profile roles: {err}, profile popouts keep their collapsed list"),
   }
}

/// Takes a hold, patching on the first one. False when this build's builder
/// was not found or not writable.
pub fn acquire() -> bool {
   let Some(patches) = PATCHES.get() else {
      return false;
   };
   let mut holders = HOLDERS.lock().unwrap_or_else(PoisonError::into_inner);
   if *holders == 0 && !write(patches, true) {
      return false;
   }
   *holders += 1;
   true
}

/// Drops a hold [`acquire`] took, restoring Discord's code after the last.
pub fn release() {
   let Some(patches) = PATCHES.get() else {
      return;
   };
   let mut holders = HOLDERS.lock().unwrap_or_else(PoisonError::into_inner);
   *holders = holders.saturating_sub(1);
   if *holders == 0 {
      write(patches, false);
   }
   // Held through the write, so an acquire cannot patch in between.
   drop(holders);
}

fn write(patches: &[CodePatch], on: bool) -> bool {
   let Some(state) = phoenix_runtime::state() else {
      return false;
   };
   // SAFETY: each patch is one x86 byte, two bytes inside an aligned word, or
   // one aligned arm64 instruction, so a thread runs the old or the new
   // instruction whole. A popout drawn between the writes shows every role
   // with the toggle still under them.
   unsafe { apply_all(&state.image, patches, on) }
      .inspect_err(|err| log::error!("profile roles: {err}"))
      .is_ok()
}
