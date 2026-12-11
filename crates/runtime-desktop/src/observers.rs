//! Applies gateway rewrites to `libdiscord`'s dispatch observers, which
//! notifications, sounds and other subscribers outside the reducer registry
//! hang off. Linux inlines the observers' fan-out into the dispatcher, so each
//! observer is wrapped where it registers instead: it goes into the list with a
//! copy of its vtable whose `on_dispatch` is [`on_dispatch_detour`].

use std::{
   ffi::c_void,
   mem,
   panic::{
      self,
      AssertUnwindSafe,
   },
   slice,
   sync::{
      OnceLock,
      PoisonError,
      RwLock,
      atomic::{
         AtomicBool,
         Ordering,
      },
   },
};

use phoenix_hook::image::Image;
use phoenix_runtime::gateway::{
   ObserverAction,
   observer_action,
};
use phoenix_sigs::locate::gateway::{
   self,
   ON_DISPATCH_SLOT,
};

use crate::located::LazyIndex;

/// `(client, ArcInner, vtable)` of an `Arc<dyn DispatchObserver>`.
type RegisterFn = unsafe extern "C" fn(*const c_void, *const u8, *const usize);

/// `(self, event, data, store, effects)` with each slice as pointer and length.
type OnDispatchFn = unsafe extern "C" fn(
   *const u8,
   *const u8,
   usize,
   *const u8,
   usize,
   *const c_void,
   *const c_void,
   usize,
);

/// Words copied from an observer's vtable, past its four methods on 2498 so a
/// method added later is still copied.
const VTABLE_WORDS: usize = 16;
const ALIGN_SLOT: usize = 2;
const WORD: usize = mem::size_of::<usize>();

static REGISTER: OnceLock<RegisterFn> = OnceLock::new();
/// Discord's mapped segments, so a copy never reads past the one its vtable is
/// in.
static SEGMENTS: OnceLock<Vec<(usize, usize)>> = OnceLock::new();
static OBSERVERS: RwLock<Observers> = RwLock::new(Observers {
   vtables:   Vec::new(),
   observers: Vec::new(),
});
static UNKNOWN: AtomicBool = AtomicBool::new(false);

struct Observers {
   /// Each vtable Discord registered with, and its copy.
   vtables:   Vec<(usize, &'static [usize; VTABLE_WORDS])>,
   /// Each registered observer's `self` and its own `on_dispatch`.
   observers: Vec<(usize, OnDispatchFn)>,
}

pub fn install(image: &Image<'static>, ix: &LazyIndex<'_>) {
   let found = match crate::located::get("gateway::dispatch_observers", || {
      gateway::dispatch_observers(ix)
   }) {
      Ok(found) => found,
      Err(err) => {
         log::warn!("dispatch observers: {err}");
         return;
      },
   };
   let _ = SEGMENTS.set(
      image
         .segments
         .iter()
         .map(|segment| (segment.addr, segment.addr + segment.bytes.len()))
         .collect(),
   );
   // SAFETY: runs from `prepare` before Discord registers an observer, and the
   // locator found the registration by the client, `ArcInner` and vtable its
   // callers pass.
   if let Some(original) = unsafe {
      crate::hook::<RegisterFn>(
         image,
         found.register,
         register_detour as *const () as usize,
         "dispatch observers",
      )
   } {
      let _ = REGISTER.set(original);
      log::info!(
         "dispatch observers: hooked registration @ {:#x}",
         found.register
      );
   }
}

unsafe extern "C" fn register_detour(
   client: *const c_void,
   inner: *const u8,
   vtable: *const usize,
) {
   let Some(&original) = REGISTER.get() else {
      return;
   };
   // SAFETY: Discord passes the observer's live `ArcInner` and its vtable.
   let wrapped = panic::catch_unwind(AssertUnwindSafe(|| unsafe { wrap(inner, vtable) }))
      .unwrap_or_else(|_| {
         log::error!("dispatch observers: wrapping panicked");
         None
      });
   // SAFETY: Discord's own arguments, the vtable possibly swapped for a copy
   // that differs only in `on_dispatch`.
   unsafe { original(client, inner, wrapped.unwrap_or(vtable)) }
}

/// Records the observer's own `on_dispatch` and returns the copy of `vtable`
/// pointing it at [`on_dispatch_detour`].
///
/// # Safety
///
/// `inner` is a live `ArcInner` whose value `vtable` describes.
unsafe fn wrap(inner: *const u8, vtable: *const usize) -> Option<*const usize> {
   let at = vtable as usize;
   let end = SEGMENTS
      .get()?
      .iter()
      .find(|&&(start, end)| (start..end).contains(&at))?
      .1;
   let words = ((end - at) / WORD).min(VTABLE_WORDS);
   if words <= ON_DISPATCH_SLOT / WORD {
      return None;
   }
   // SAFETY: the vtable is pointer-aligned and its `words` lie in a mapped
   // segment.
   let original = unsafe { slice::from_raw_parts(vtable, words) };
   // `ArcInner` holds two counters, then the value at its alignment.
   let this = inner as usize + (original[ALIGN_SLOT].saturating_sub(1) & !0xF) + 2 * WORD;
   // SAFETY: the slot holds the observer's `on_dispatch`, whose ABI
   // `OnDispatchFn` spells out.
   let on_dispatch =
      unsafe { mem::transmute::<usize, OnDispatchFn>(original[ON_DISPATCH_SLOT / WORD]) };
   let mut observers = OBSERVERS.write().unwrap_or_else(PoisonError::into_inner);
   let copy = if let Some(&(_, copy)) = observers.vtables.iter().find(|&&(from, _)| from == at) {
      copy
   } else {
      let mut copy = [0; VTABLE_WORDS];
      copy[..words].copy_from_slice(original);
      copy[ON_DISPATCH_SLOT / WORD] = on_dispatch_detour as *const () as usize;
      let copy = &*Box::leak(Box::new(copy));
      observers.vtables.push((at, copy));
      copy
   };
   observers
      .observers
      .retain(|&(observer, _)| observer != this);
   observers.observers.push((this, on_dispatch));
   drop(observers);
   Some(copy.as_ptr())
}

unsafe extern "C" fn on_dispatch_detour(
   this: *const u8,
   event: *const u8,
   event_len: usize,
   data: *const u8,
   data_len: usize,
   store: *const c_void,
   effects: *const c_void,
   effects_len: usize,
) {
   let original = OBSERVERS
      .read()
      .unwrap_or_else(PoisonError::into_inner)
      .observers
      .iter()
      .find(|&&(observer, _)| observer == this as usize)
      .map(|&(_, on_dispatch)| on_dispatch);
   let Some(original) = original else {
      if !UNKNOWN.swap(true, Ordering::Relaxed) {
         log::error!("dispatch observers: an unregistered observer at {this:p} was skipped");
      }
      return;
   };
   let action = panic::catch_unwind(|| {
      if event.is_null() {
         return ObserverAction::Pass;
      }
      // SAFETY: Discord passes the event name as a live `&str`.
      observer_action(unsafe { slice::from_raw_parts(event, event_len) }, data)
   })
   .unwrap_or(ObserverAction::Pass);
   let (data, data_len) = match &action {
      ObserverAction::Drop => return,
      ObserverAction::Replace(json) => (json.as_ptr(), json.len()),
      ObserverAction::Pass => (data, data_len),
   };
   // SAFETY: Discord's own arguments, with the payload swapped for a rewrite
   // that `action` keeps alive through the call.
   unsafe {
      original(
         this,
         event,
         event_len,
         data,
         data_len,
         store,
         effects,
         effects_len,
      );
   }
}
