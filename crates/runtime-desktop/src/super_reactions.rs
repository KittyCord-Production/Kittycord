//! Every reaction added in chat goes out as a super reaction, for the
//! `super-reactions` tweak.
//!
//! The chat pane's reaction entry fetches the emoji's burst colors before it
//! reacts when asked for a super reaction, so the reaction draws as super with
//! its colors from the first frame
//! ([`phoenix_sigs::locate::reactions::burst_entry`]). While a plugin holds the
//! tweak, a detour there asks for one on every click. A toggle then asks the
//! pane's has-reacted check about super reactions, so for a click on a normal
//! pill the check is asked about the normal reaction too: when the user has
//! it, the reaction future that follows removes it.
//!
//! Reactions added elsewhere, like `+:emoji:` in the composer, reach
//! libdiscord's reaction future without colors. A detour on its poll
//! ([`phoenix_sigs::locate::reactions::reaction_polls`]) sets the burst flag of
//! an add before the future starts, so they go out as super reactions and draw
//! plain until Discord's echo brings the colors.

use std::{
   cell::Cell,
   ffi::c_void,
   sync::{
      Mutex,
      OnceLock,
      PoisonError,
      atomic::{
         AtomicBool,
         Ordering,
      },
   },
   time::{
      Duration,
      Instant,
   },
};

use phoenix_hook::image::Image;
use phoenix_sigs::locate::reactions::{
   self,
   BurstEntry,
   ReactionPoll,
};

/// `fn(out: &mut Poll<Result<..>>, future: Pin<&mut Self>, cx: &mut Context)`.
type PollFn = unsafe extern "C" fn(*mut u8, *mut u8, *mut c_void);
/// `fn(pane, channel, message, &emoji, burst, location, add_only, cx)`. The
/// flags and location ride in whole registers or stack slots, so they pass
/// through as `usize` and only their low byte counts.
type EntryFn = unsafe extern "C" fn(usize, u64, u64, usize, usize, usize, usize, usize);
/// `fn(client, &(&channel, &message, &emoji, &burst), caller) -> bool`. Builds
/// from 100825 pass the store lock's caller location third.
type CheckFn = unsafe extern "C" fn(*const c_void, *const CheckArgs, usize) -> bool;

#[repr(C)]
struct CheckArgs {
   channel: *const u64,
   message: *const u64,
   emoji:   *const c_void,
   burst:   *mut u8,
}

/// Rust's state for a future not polled yet.
const UNRESUMED: u8 = 0;
/// How long a toggle may wait on its burst colors before the pane task checks
/// whether it removes. Custom emoji colors come from the image.
const MARK_TTL: Duration = Duration::from_secs(60);

const DETOURS: [PollFn; 4] = [detour::<0>, detour::<1>, detour::<2>, detour::<3>];
static POLLS: [OnceLock<(PollFn, ReactionPoll)>; 4] = [
   OnceLock::new(),
   OnceLock::new(),
   OnceLock::new(),
   OnceLock::new(),
];
static ENTRY: OnceLock<EntryFn> = OnceLock::new();
static CHECK: OnceLock<CheckFn> = OnceLock::new();
static ON: AtomicBool = AtomicBool::new(false);
/// The channel and message of each toggle the entry turned from a normal
/// reaction into a super one, and when.
static MARKS: Mutex<Vec<(u64, u64, Instant)>> = Mutex::new(Vec::new());

thread_local! {
   /// Set by the check when a marked toggle removes the user's normal
   /// reaction, for the reaction future the pane task polls right after.
   static REMOVE_NORMAL: Cell<bool> = const { Cell::new(false) };
}

/// Hooks the chat pane's reaction entry and each reaction future poll from
/// [`crate::prepare`].
pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   let polls = match crate::located::get("reactions::reaction_polls", || {
      reactions::reaction_polls(ix)
   }) {
      Ok(polls) => polls,
      Err(err) => {
         log::warn!("super reactions: {err}, reactions keep their kind");
         return;
      },
   };
   if polls.len() > DETOURS.len() {
      log::warn!(
         "super reactions: {} reaction futures, expected at most {}",
         polls.len(),
         DETOURS.len()
      );
      return;
   }
   match crate::located::get("reactions::burst_entry", || {
      reactions::burst_entry(ix, &polls)
   }) {
      Ok(found) => install_entry(image, found),
      Err(err) => log::warn!("super reactions: {err}, they draw plain until Discord's echo"),
   }
   for ((poll, detour), slot) in polls.into_iter().zip(DETOURS).zip(&POLLS) {
      // SAFETY: runs from `prepare` before Discord's threads, and each detour
      // has the poll's ABI with the return slot first.
      if let Some(original) = unsafe {
         crate::hook_sret::<PollFn>(
            image,
            poll.poll,
            detour as *const () as usize,
            "super reactions",
         )
      } {
         let _ = slot.set((original, poll));
         log::info!(
            "super reactions: hooked the reaction future @ {:#x}",
            poll.poll
         );
      }
   }
}

/// Hooks the check first, so no toggle is marked without it.
fn install_entry(image: &Image<'static>, found: BurstEntry) {
   // SAFETY: runs from `prepare` before Discord's threads, and `has_reacted`
   // has the check's ABI.
   let Some(check) = (unsafe {
      crate::hook::<CheckFn>(
         image,
         found.has_reacted,
         has_reacted as *const () as usize,
         "super reactions: has-reacted check",
      )
   }) else {
      return;
   };
   let _ = CHECK.set(check);
   // SAFETY: as above, and `entry` has the entry's ABI.
   if let Some(original) = unsafe {
      crate::hook::<EntryFn>(
         image,
         found.entry,
         entry as *const () as usize,
         "super reactions: pane entry",
      )
   } {
      let _ = ENTRY.set(original);
      log::info!(
         "super reactions: hooked the pane entry @ {:#x}",
         found.entry
      );
   }
}

/// Whether any reaction future is hooked.
pub fn ready() -> bool {
   POLLS.iter().any(|slot| slot.get().is_some())
}

/// Turns the tweak on or off for the reactions added from now on.
pub fn enable(on: bool) {
   ON.store(on, Ordering::Release);
}

unsafe extern "C" fn entry(
   pane: usize,
   channel: u64,
   message: u64,
   emoji: usize,
   burst: usize,
   location: usize,
   add_only: usize,
   cx: usize,
) {
   let original = *ENTRY.wait();
   let burst = if ON.load(Ordering::Acquire) && burst.to_le_bytes()[0] == 0 {
      if add_only.to_le_bytes()[0] == 0 {
         mark(channel, message);
      }
      1
   } else {
      burst
   };
   // SAFETY: forwards the entry's arguments with the burst flag set.
   unsafe { original(pane, channel, message, emoji, burst, location, add_only, cx) }
}

unsafe extern "C" fn has_reacted(
   client: *const c_void,
   args: *const CheckArgs,
   caller: usize,
) -> bool {
   let original = *CHECK.wait();
   REMOVE_NORMAL.set(false);
   // SAFETY: `args` is the pane task's live tuple of pointers to its channel,
   // message, emoji and burst flag.
   let (channel, message, burst) = unsafe { (*(*args).channel, *(*args).message, (*args).burst) };
   if !unmark(channel, message) {
      // SAFETY: forwards the check's arguments.
      return unsafe { original(client, args, caller) };
   }
   // SAFETY: `burst` points into the pane task's future, which the task reads
   // through a register, and is restored before returning.
   let normal = unsafe {
      *burst = 0;
      let normal = original(client, args, caller);
      *burst = 1;
      normal
   };
   REMOVE_NORMAL.set(normal);
   normal
}

unsafe extern "C" fn detour<const N: usize>(out: *mut u8, future: *mut u8, cx: *mut c_void) {
   let &(original, found) = POLLS[N].wait();
   let remove_normal = REMOVE_NORMAL.take();
   // SAFETY: `future` is the pinned future the poll was called with, whose
   // state byte and two flag bytes the locator read at these offsets.
   unsafe {
      let burst = future.offset(found.burst);
      let add = *future.offset(found.burst + 1);
      if *future.offset(found.state) == UNRESUMED {
         if remove_normal && add == 0 {
            *burst = 0;
         } else if ON.load(Ordering::Acquire) && add == 1 {
            *burst = 1;
         }
      }
   }
   // SAFETY: forwards the poll's arguments.
   unsafe { original(out, future, cx) }
}

fn mark(channel: u64, message: u64) {
   let mut marks = MARKS.lock().unwrap_or_else(PoisonError::into_inner);
   marks.retain(|&(_, _, at)| at.elapsed() < MARK_TTL);
   marks.push((channel, message, Instant::now()));
}

/// Takes the oldest live mark for the message. The pair is matched either
/// way round, as ids of a channel and a message never collide.
fn unmark(channel: u64, message: u64) -> bool {
   let mut marks = MARKS.lock().unwrap_or_else(PoisonError::into_inner);
   marks.retain(|&(_, _, at)| at.elapsed() < MARK_TTL);
   let Some(at) = marks
      .iter()
      .position(|&(a, b, _)| (a, b) == (channel, message) || (b, a) == (channel, message))
   else {
      return false;
   };
   marks.remove(at);
   true
}
