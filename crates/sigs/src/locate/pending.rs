//! Phoenix's pending message actions, which delete your own message on 2498
//! and 2.0.100825.
//!
//! Deleting a message from the menu first records a pending delete
//! (`libdiscord.pending_message_actions`, kept across restarts), which takes
//! the row off the screen right away, then sends the request and, once the
//! server confirms it, removes the message from the store. Neither step goes
//! through the gateway registry, so the runtime hooks both to keep a message a
//! plugin's `MESSAGE_DELETE` hook keeps.

use crate::{
   Found,
   index::{
      Func,
      Index,
   },
};

const KEY: &[u8] = b"libdiscord.pending_message_actions";
/// What the save logs. Its load logs nothing of the kind.
const SAVE: &[u8] = b"pending message actions";
/// The routes every call to [`PendingDelete::record`] builds its request from.
const ENDPOINTS: &str = "http/src/endpoints.rs";
/// The client's message operations, which remove a deleted message.
const MESSAGES: &str = "client/src/ops/messages.rs";
/// The startup replay of actions a previous run left pending.
const REFUSED: &[u8] = b"a pending message edit or delete was refused";

/// The two functions a delete of your own message runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PendingDelete {
   /// `fn(store, channel: u64, message: u64, action: *mut Action) -> (tag,
   /// id)`, Rust's pair return in the first two return registers. It owns
   /// `*action`, whose first word is `-1` for a delete, and returns tag `0`
   /// when it recorded nothing, which every caller handles.
   pub record: usize,
   /// `fn(store, channel: u64, message: u64)`, which takes a confirmed
   /// delete's message out of the store. The startup replay calls it too.
   pub remove: usize,
}

/// Locates [`PendingDelete`].
///
/// The action list's load and save are the two functions that name its
/// storage key, directly or through a stored `&str` (Windows), the save also
/// naming the list in its log. `record` is the one function calling both that
/// calls no other such function (the others resolve actions by id through a
/// shared helper), whose callers build a request from `http/src/endpoints.rs`
/// (all but one async body on macOS from 2.0.101056) and none of which is
/// such a function. `remove` is the one function that can panic in
/// `client/src/ops/messages.rs` and has two callers, the startup replay and a
/// function a caller of `record` calls.
pub fn pending_delete(ix: &Index<'_>) -> Found<PendingDelete> {
   let keyed = key_users(ix);
   let save = keyed
      .iter()
      .filter(|func| names(ix, func, SAVE))
      .copied()
      .collect::<Vec<_>>();
   let [save] = save[..] else {
      return Err(format!("pending actions save matched {} times", save.len()));
   };
   let load = keyed
      .iter()
      .filter(|func| func.start != save.start)
      .copied()
      .collect::<Vec<_>>();
   let [load] = load[..] else {
      return Err(format!("pending actions load matched {} times", load.len()));
   };
   // Linux arm64 calls through outlined stubs.
   let both = load.flat_callers().and(&save.flat_callers());
   let starts = both.iter().map(|func| func.start).collect::<Vec<_>>();
   let routed = ix
      .source(ENDPOINTS)
      .iter()
      .map(|func| func.start)
      .collect::<Vec<_>>();
   let record = both
      .filter(|func| {
         let callers = func.flat_callers();
         !func.calls().iter().any(|callee| starts.contains(callee))
            && callers.iter().any(|caller| routed.contains(&caller.start))
            && !callers.iter().any(|caller| starts.contains(&caller.start))
      })
      .one("pending action record")?;

   let replay = ix.literal(REFUSED).one("pending action replay")?;
   let replayed = replay.calls();
   let mut steps = record
      .flat_callers()
      .iter()
      .flat_map(Func::calls)
      .collect::<Vec<_>>();
   steps.sort_unstable();
   steps.dedup();
   let messages = ix
      .source(MESSAGES)
      .iter()
      .map(|func| func.start)
      .collect::<Vec<_>>();
   let mut removes = steps
      .iter()
      .filter_map(|&step| ix.func(step).ok())
      .flat_map(|step| step.calls())
      .filter(|callee| replayed.contains(callee) && messages.contains(callee))
      .filter(|&callee| {
         ix.func(callee).is_ok_and(|func| {
            let callers = func.callers();
            callers.len() == 2
               && callers.iter().any(|caller| caller.start == replay.start)
               && callers
                  .iter()
                  .all(|caller| caller.start == replay.start || steps.contains(&caller.start))
         })
      })
      .collect::<Vec<_>>();
   removes.sort_unstable();
   removes.dedup();
   let [remove] = removes[..] else {
      return Err(format!(
         "pending delete removal matched {} times",
         removes.len()
      ));
   };
   Ok(PendingDelete {
      record: record.start,
      remove,
   })
}

/// The functions that load the storage key's first byte or a stored `&str` of
/// it. macOS pools the storage keys, so loads of the key before it fall
/// within a literal's reach of this one.
fn key_users<'ix>(ix: &'ix Index<'ix>) -> Vec<Func<'ix>> {
   let mut found = Vec::new();
   for hit in ix.text(KEY) {
      found.extend(ix.loaders(hit..hit + 1));
      for slot in ix.strs_over(hit) {
         if slot.ptr == hit && slot.len == KEY.len() {
            found.extend(ix.loaders(slot.slot..slot.slot + 1));
         }
      }
   }
   found.sort_unstable_by_key(|func| func.start);
   found.dedup_by_key(|func| func.start);
   found
}

/// Whether `func` loads the literal holding `needle`.
fn names(ix: &Index<'_>, func: &Func<'_>, needle: &[u8]) -> bool {
   ix.literal(needle)
      .iter()
      .any(|named| named.start == func.start)
}
