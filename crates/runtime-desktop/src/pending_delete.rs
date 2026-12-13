//! Keeps your own deleted message on screen when a plugin's `MESSAGE_DELETE`
//! hook drops its delete, as `message-logger` does.
//!
//! Phoenix deletes your own message without the gateway registry
//! ([`phoenix_sigs::locate::pending`]): it records a pending delete, which
//! takes the row off the screen at once, and removes the message from the
//! store when the server confirms it. Both run the `MESSAGE_DELETE` hooks
//! first here and do nothing when one drops it. A refused delete then changes
//! nothing, since nothing was taken off.

use std::{
   ffi::c_void,
   sync::OnceLock,
};

use phoenix_hook::image::Image;
use phoenix_sigs::locate::pending;

/// `(store, channel, message, action) -> (tag, id)`. Rust returns the pair in
/// the first two return registers on every platform, which a C return of a
/// 16-byte struct does not on Windows.
type RecordFn = unsafe extern "Rust" fn(*mut c_void, u64, u64, *mut u64) -> (u64, u64);
type RemoveFn = unsafe extern "C" fn(*mut c_void, u64, u64);

static RECORD: OnceLock<RecordFn> = OnceLock::new();
static REMOVE: OnceLock<RemoveFn> = OnceLock::new();
static REPLAY_REMOVE: OnceLock<RemoveFn> = OnceLock::new();

/// The first word of a delete's action, which an edit fills with its text.
const DELETE: u64 = u64::MAX;

pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   let found = match crate::located::get("pending::pending_delete", || pending::pending_delete(ix))
   {
      Ok(found) => found,
      Err(err) => {
         log::warn!("pending delete: {err}, your own deleted messages leave the screen");
         return;
      },
   };
   // SAFETY: runs from `prepare` before Discord's threads; the detours take
   // the record's and the removal's arguments and return what they return.
   let record = unsafe {
      crate::hook::<RecordFn>(
         image,
         found.record,
         record_detour as *const () as usize,
         "pending delete record hook failed",
      )
   };
   // SAFETY: as above.
   let remove = unsafe {
      crate::hook::<RemoveFn>(
         image,
         found.remove,
         remove_detour as *const () as usize,
         "pending delete removal hook failed",
      )
   };
   if let Some(copy) = found.replay_remove {
      // SAFETY: as above, the copy taking the removal's arguments.
      let hooked = unsafe {
         crate::hook::<RemoveFn>(
            image,
            copy,
            replay_remove_detour as *const () as usize,
            "pending delete replay removal hook failed",
         )
      };
      if let Some(hooked) = hooked {
         let _ = REPLAY_REMOVE.set(hooked);
      }
   }
   if let Some(record) = record {
      let _ = RECORD.set(record);
   }
   if let Some(remove) = remove {
      let _ = REMOVE.set(remove);
   }
   log::info!(
      "pending delete: hooked record @ {:#x} ({}) and removal @ {:#x} ({})",
      found.record,
      RECORD.get().is_some(),
      found.remove,
      REMOVE.get().is_some()
   );
}

/// Whether a plugin keeps the message, so the client must not take it off.
fn kept(channel: u64, message: u64) -> bool {
   channel != 0
      && message != 0
      && std::panic::catch_unwind(|| {
         phoenix_runtime::gateway::check_optimistic_delete(channel, message)
      })
      .unwrap_or(false)
}

unsafe extern "Rust" fn record_detour(
   store: *mut c_void,
   channel: u64,
   message: u64,
   action: *mut u64,
) -> (u64, u64) {
   let orig = *RECORD
      .get()
      .expect("the detour only runs once RECORD is set");
   // SAFETY: `action` is the caller's live action, whose first word tells a
   // delete apart.
   let delete = !action.is_null() && unsafe { action.read_unaligned() } == DELETE;
   if delete && kept(channel, message) {
      // Tag 0 is what the record returns when its feature is off, after
      // dropping the action, and a delete's action holds nothing to drop.
      return (0, 0);
   }
   // SAFETY: forwards the record's own arguments.
   unsafe { orig(store, channel, message, action) }
}

unsafe extern "C" fn remove_detour(store: *mut c_void, channel: u64, message: u64) {
   let orig = *REMOVE
      .get()
      .expect("the detour only runs once REMOVE is set");
   if kept(channel, message) {
      return;
   }
   // SAFETY: forwards the removal's own arguments.
   unsafe { orig(store, channel, message) }
}

unsafe extern "C" fn replay_remove_detour(store: *mut c_void, channel: u64, message: u64) {
   let orig = *REPLAY_REMOVE
      .get()
      .expect("the detour only runs once REPLAY_REMOVE is set");
   if kept(channel, message) {
      return;
   }
   // SAFETY: forwards the removal's own arguments.
   unsafe { orig(store, channel, message) }
}
