//! How many quick reactions the message hover bar shows, for the
//! `quick-reactions-<n>` tweak.

use std::sync::OnceLock;

use phoenix_sigs::{
   index::Isa,
   locate::reactions,
};

/// The highest count a plugin may set. libdiscord keeps 42 frecent emojis
/// before the take.
pub const MOST: u8 = 20;

static TAKE: OnceLock<usize> = OnceLock::new();

pub fn install(ix: &crate::located::LazyIndex<'_>) {
   match crate::located::get("reactions::quick_reaction_take", || {
      reactions::quick_reaction_take(ix)
   }) {
      Ok(at) => {
         let _ = TAKE.set(at);
      },
      Err(err) => {
         log::warn!(
            "quick reactions: {err}, the hover bar keeps {}",
            reactions::SHIPPED
         );
      },
   }
}

pub fn ready() -> bool {
   TAKE.get().is_some()
}

/// Shows `count` quick reactions, or Phoenix's own number for `None`. False
/// when the take was not found, no longer holds a count, or is not writable.
pub fn set(count: Option<u8>) -> bool {
   let (Some(&at), Some(state)) = (TAKE.get(), phoenix_runtime::state()) else {
      return false;
   };
   let count = count.unwrap_or(reactions::SHIPPED).clamp(1, MOST);
   // The address can come from the locator cache, so check it still holds a
   // count this module could have written.
   let code = state
      .image
      .read(at, 4)
      .and_then(|code| <[u8; 4]>::try_from(code).ok());
   let held = code.and_then(|code| reactions::count(Isa::HOST, code));
   let (Some(code), Some(held)) = (code, held.filter(|held| (1..=MOST).contains(held))) else {
      log::error!("quick reactions: {at:#x} no longer holds a take count");
      return false;
   };
   if held == count {
      return true;
   }
   // SAFETY: the four bytes at `at` are the take's `imm32` or `movz` (checked
   // above), one aligned word on arm64, and old and new counts differ only in
   // the immediate, so a thread running the take sees either whole count.
   match unsafe {
      state
         .image
         .write_code(at, &reactions::with_count(Isa::HOST, code, count))
   } {
      Ok(()) => true,
      Err(err) => {
         log::error!("quick reactions: {err}");
         false
      },
   }
}
