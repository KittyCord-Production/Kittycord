//! Custom emoji and sticker presses in the picker under the message box, for
//! `phoenix.messages.onEmojiPick` and `onStickerPick`, and Phoenix's emoji
//! check, which while a handler exists stops locking emojis that need Nitro in
//! the message box.

use phoenix_ui_mobile::Op;

use crate::{
   bridge,
   js::messages::{
      pick_emoji,
      pick_sticker,
   },
   patches::{
      Patches,
      Place,
      aids,
      commands,
      patches,
      worker::press_context,
   },
};

/// Puts what an `onEmojiPick` handler returned at the end of the message box,
/// or gives Phoenix the press back when none returned anything. Nothing is
/// written once `input` is no longer the open message box.
pub(super) fn pick(input: i32, id: &str, frame: &[u8]) -> Vec<Op> {
   let context = press_context(&Place::Screen);
   let channel = context.channel_id.as_deref().and_then(|id| id.parse().ok());
   let wasm = id
      .parse()
      .ok()
      .and_then(|emoji| phoenix_runtime::wasm_emoji_pick(emoji, channel));
   let Some(insert) = wasm.or_else(|| {
      phoenix_runtime::engine().and_then(|engine| pick_emoji(&engine, id, &context))
   }) else {
      give_back(frame);
      return Vec::new();
   };
   let current = patches()
      .mirror
      .composer()
      .filter(|(open, _)| *open == input)
      .map(|(_, text)| text.to_owned());
   let Some(text) = current.map(|text| text + &insert) else {
      log::warn!("patches: the message box closed before the emoji went in");
      return Vec::new();
   };
   if !bridge::inject(&commands::change_text(input, &text)) {
      log::warn!("patches: the message box did not take the emoji");
   }
   patches().mirror.set_composer_text(input, text.clone());
   vec![commands::force_text(input, &text)]
}

/// Gives Phoenix the press back unless an `onStickerPick` handler took it.
pub(super) fn pick_sticker_press(id: &str, frame: &[u8]) -> Vec<Op> {
   let context = press_context(&Place::Screen);
   let channel = context.channel_id.as_deref().and_then(|id| id.parse().ok());
   let taken = id
      .parse()
      .is_ok_and(|sticker| phoenix_runtime::wasm_sticker_pick(sticker, channel))
      || phoenix_runtime::engine().is_some_and(|engine| pick_sticker(&engine, id, &context));
   if !taken {
      give_back(frame);
   }
   Vec::new()
}

pub fn give_back(frame: &[u8]) {
   patches().resent.push(frame.to_owned());
   if !bridge::inject(frame) {
      patches().resent.retain(|sent| *sent != frame);
      log::warn!("patches: Phoenix did not take a press back");
   }
}

impl Patches {
   /// Whether `id` is in the emoji picker under the message box (`xp-sheet`),
   /// not the one for reactions, which opens in a sheet of its own.
   pub(super) fn in_message_picker(&self, mut id: i32) -> bool {
      while let Some(parent) = self.mirror.parent(id) {
         if self.mirror.accessibility_id(parent) == Some(aids::EMOJI_SHEET) {
            return true;
         }
         id = parent;
      }
      false
   }
}

/// Hooks Phoenix's emoji check. Runs from the loader's constructor, before any
/// thread can be inside the check, since the hook patches its first
/// instruction.
#[cfg_attr(
   not(any(
      all(
         target_os = "android",
         any(target_arch = "aarch64", target_arch = "arm")
      ),
      all(target_os = "ios", target_arch = "aarch64")
   )),
   allow(clippy::missing_const_for_fn, reason = "only mobile ARM has the hook")
)]
pub(super) fn install() {
   #[cfg(any(
      all(
         target_os = "android",
         any(target_arch = "aarch64", target_arch = "arm")
      ),
      all(target_os = "ios", target_arch = "aarch64")
   ))]
   check::install();
}

/// While `on`, emojis Phoenix keeps for Nitro count as usable in the message
/// box: the picker and autocomplete offer them without a lock. Reactions,
/// statuses and the rest keep Phoenix's answer, and nothing else about Nitro
/// changes.
#[cfg_attr(
   not(any(
      all(
         target_os = "android",
         any(target_arch = "aarch64", target_arch = "arm")
      ),
      all(target_os = "ios", target_arch = "aarch64")
   )),
   allow(
      clippy::missing_const_for_fn,
      unused_variables,
      reason = "only mobile ARM has the hook"
   )
)]
pub(super) fn unlock(on: bool) {
   #[cfg(any(
      all(
         target_os = "android",
         any(target_arch = "aarch64", target_arch = "arm")
      ),
      all(target_os = "ios", target_arch = "aarch64")
   ))]
   check::unlock(on);
}

/// The hook on Phoenix's `getEmojiUnavailableReason`, `u8 f(&Emoji,
/// &EmojiContext)`, where 0xFF means usable and 2 premium locked.
#[cfg(any(
   all(
      target_os = "android",
      any(target_arch = "aarch64", target_arch = "arm")
   ),
   all(target_os = "ios", target_arch = "aarch64")
))]
mod check {
   use std::sync::{
      OnceLock,
      atomic::{
         AtomicBool,
         Ordering,
      },
   };

   use phoenix_hook::{
      Hook,
      Inline,
   };

   /// `EmojiContext.intention`'s value for the message box.
   const CHAT: u8 = 3;
   const PREMIUM_LOCKED: u8 = 2;
   const USABLE: u8 = 0xFF;

   static UNLOCKED: AtomicBool = AtomicBool::new(false);
   /// The hook and `EmojiContext.intention`'s offset.
   static CHECK: OnceLock<Option<(Inline, usize)>> = OnceLock::new();

   pub fn install() {
      CHECK.get_or_init(hook_check);
   }

   pub fn unlock(on: bool) {
      UNLOCKED.store(on, Ordering::Release);
   }

   fn hook_check() -> Option<(Inline, usize)> {
      let image = &phoenix_runtime::state()?.image;
      let found = crate::located::get("emoji_check", image, true, phoenix_sigs::locate::emoji_check)
         .inspect_err(|err| log::warn!("emoji check: {err}, Nitro-locked emojis stay locked"))
         .ok()?;
      // On Android, ShadowHook picks ARM or Thumb by bit 0, and arm32 code is
      // Thumb.
      let target = if cfg!(target_arch = "arm") {
         found.func | 1
      } else {
         found.func
      };
      let target = std::ptr::NonNull::new(target as *mut std::ffi::c_void)?;
      let detour = std::ptr::NonNull::new(unavailable_reason as *mut std::ffi::c_void)?;
      // SAFETY: the index found the start of the check, and the detour has
      // its ABI.
      match unsafe { Inline::attach(target, detour) } {
         Ok(hook) => Some((hook, found.intention)),
         Err(err) => {
            log::warn!("emoji check: {err}");
            None
         },
      }
   }

   extern "C" fn unavailable_reason(emoji: *const u8, context: *const u8) -> u8 {
      // A call can land here before `CHECK` holds the hook that sent it.
      let Some((hook, intention_at)) = CHECK.wait() else {
         return USABLE;
      };
      // SAFETY: the trampoline runs the original check, which has this ABI.
      let original: extern "C" fn(*const u8, *const u8) -> u8 =
         unsafe { std::mem::transmute(hook.original().as_ptr()) };
      let reason = original(emoji, context);
      if reason != PREMIUM_LOCKED || !UNLOCKED.load(Ordering::Acquire) {
         return reason;
      }
      // SAFETY: Phoenix passes a live context, and the intention byte is in it.
      let intention = unsafe { *context.add(*intention_at) };
      if intention == CHAT { USABLE } else { reason }
   }
}
