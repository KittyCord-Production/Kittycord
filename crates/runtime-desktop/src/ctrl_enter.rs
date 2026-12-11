//! The `ctrl-enter-send` tweak. While a message box has focus, the GPUI key
//! dispatch hands Discord Enter as Shift+Enter, which its keymap binds to a
//! new line, and Ctrl+Enter (Command+Enter on macOS) as Enter, which sends.
//!
//! The search box and other inputs are rich-text editors too, so a focused
//! editor counts only when its entity is one a chat bar drew, and only while
//! that bar draws no suggestion list, whose accept Enter keeps.

use std::{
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
};

use phoenix_hook::image::Image;
use phoenix_sigs::locate::gpui::composer_input::{
   ObserverArgs,
   RichTextFocus,
};

type Observer = unsafe fn(*const u8, *const u8, *mut c_void, *mut c_void);
/// GPUI's `FocusId`, a slot key's two halves.
type FocusId = [u32; 2];

/// Editors and message boxes remembered. A reused slot bumps its version, so
/// a key a closed editor left behind never matches a live one.
const KEPT: usize = 32;

static FOCUS: OnceLock<RichTextFocus> = OnceLock::new();
static ORIGINAL: OnceLock<Observer> = OnceLock::new();
static ON: AtomicBool = AtomicBool::new(false);
/// Each rich-text editor the caret observer ran for, by `FocusId`, with its
/// entity id.
static EDITORS: Mutex<Vec<(FocusId, u64)>> = Mutex::new(Vec::new());
/// The entity ids of the editors chat bars drew, with whether the bar drew a
/// suggestion list that time.
static MESSAGE_BOXES: Mutex<Vec<(u64, bool)>> = Mutex::new(Vec::new());

pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   let found = match crate::located::RICH_TEXT_FOCUS.get(ix) {
      Ok(found) => found,
      Err(err) => {
         log::warn!("ctrl-enter-send: {err}");
         return;
      },
   };
   let _ = FOCUS.set(found);
   // SAFETY: installed before Discord runs, and the detour takes and forwards
   // four arguments, as many as either observer takes.
   if let Some(original) = unsafe {
      crate::hook::<Observer>(
         image,
         found.observer,
         observed as *const () as usize,
         "ctrl-enter-send",
      )
   } {
      let _ = ORIGINAL.set(original);
   }
}

pub fn ready() -> bool {
   ORIGINAL.get().is_some() && crate::gpui_shortcuts::ready() && crate::composer::input::located()
}

pub fn enable(on: bool) {
   ON.store(on, Ordering::Release);
}

/// Notes the editor entity a chat bar just drew, and whether it drew
/// suggestions.
pub fn message_box_drawn(entity: u64, suggesting: bool) {
   remember(&MESSAGE_BOXES, (entity, suggesting), |(known, _)| *known == entity);
}

fn remember<T>(list: &Mutex<Vec<T>>, item: T, same: impl Fn(&T) -> bool) {
   let mut list = list.lock().unwrap_or_else(PoisonError::into_inner);
   if let Some(at) = list.iter().position(same) {
      list.remove(at);
   } else if list.len() == KEPT {
      list.remove(0);
   }
   list.push(item);
}

unsafe fn observed(a0: *const u8, a1: *const u8, a2: *mut c_void, a3: *mut c_void) {
   if let Some(layout) = FOCUS.get() {
      let (state, holder) = match layout.args {
         ObserverArgs::Captures => (a1, a0),
         ObserverArgs::Context => (a0, a2.cast_const().cast::<u8>()),
      };
      if !state.is_null() && !holder.is_null() {
         // SAFETY: `state` is the live `RichTextState`, whose `FocusHandle`
         // opens with its id at `handle`. The captures hold a live
         // `&WeakEntity` at `entity`, or the Context holds the `WeakEntity`
         // there, which opens with its entity id.
         let (id, entity) = unsafe {
            let weak = holder.add(layout.entity);
            let weak = match layout.args {
               ObserverArgs::Captures => weak.cast::<*const u8>().read_unaligned(),
               ObserverArgs::Context => weak,
            };
            (
               state.add(layout.handle).cast::<FocusId>().read_unaligned(),
               weak.cast::<u64>().read_unaligned(),
            )
         };
         remember(&EDITORS, (id, entity), |(known, _)| *known == id);
      }
   }
   // SAFETY: forwards the observer's own arguments, and a fourth register a
   // three-argument observer ignores.
   unsafe { (ORIGINAL.wait())(a0, a1, a2, a3) }
}

/// Whether Enter swaps with Ctrl+Enter in `window`: the tweak is held and a
/// message box showing no suggestions has its focus.
///
/// # Safety
///
/// `window` is the live `&mut Window` a key is being dispatched to.
pub unsafe fn swaps(window: *const c_void) -> bool {
   let Some(layout) = FOCUS.get().filter(|_| ON.load(Ordering::Acquire)) else {
      return false;
   };
   // SAFETY: the caller's live `Window`, whose `Option<FocusId>` sits at
   // `focused` with a zero first half for `None`.
   let id = unsafe {
      window
         .cast::<u8>()
         .add(layout.focused)
         .cast::<FocusId>()
         .read_unaligned()
   };
   if id[0] == 0 {
      return false;
   }
   let entity = EDITORS
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .iter()
      .find_map(|&(known, entity)| (known == id).then_some(entity));
   entity.is_some_and(|entity| {
      MESSAGE_BOXES
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .contains(&(entity, false))
   })
}
