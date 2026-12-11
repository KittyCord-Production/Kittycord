//! Staying in the current channel after forwarding a message to one
//! destination, for `phoenix.ui.stayAfterForward`.

use std::sync::{
   Mutex,
   OnceLock,
   PoisonError,
};

use phoenix_sigs::locate::{
   CodePatch,
   apply_all,
   forward,
};

static PATCH: OnceLock<CodePatch> = OnceLock::new();
/// Plugins holding the patch in.
static HOLDERS: Mutex<usize> = Mutex::new(0);

pub fn install(ix: &crate::located::LazyIndex<'_>) {
   match crate::located::get("forward::stay_after_forward", || {
      forward::stay_after_forward(ix)
   }) {
      Ok(patch) => {
         let _ = PATCH.set(patch);
      },
      Err(err) => log::warn!("stay after forward: {err}, forwards open their channel"),
   }
}

pub fn ready() -> bool {
   PATCH.get().is_some()
}

/// Takes a hold, patching on the first one. False when this build's test was
/// not found or not writable.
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
   // SAFETY: the locator patches the switch's first x86 byte or its first
   // aligned arm64 instruction, so a thread entering it runs the old or the
   // new instruction whole.
   unsafe { apply_all(&state.image, std::slice::from_ref(patch), on) }
      .inspect_err(|err| log::error!("stay after forward: {err}"))
      .is_ok()
}
