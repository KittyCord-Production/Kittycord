//! The live message each chat row renders, as JSON from Discord's own
//! serializer ([`crate::message::json`]), for the decorations and plugins that
//! need a message before Phoenix writes it to its store a few seconds later.
//! Both `MessageRow::render` detours (x86 and arm64) report here.

use std::sync::{
   Arc,
   LazyLock,
   PoisonError,
   RwLock,
};

use crate::cache::BoundedCache;

/// Messages kept, about a few screens of chat.
const MAX_MESSAGES: usize = 512;

/// The `Message` allocation a row's JSON was serialized from, and the JSON,
/// `None` where Discord's serializer gave nothing usable.
type Seen = (usize, Option<Arc<str>>);

/// Message id to what its row last rendered.
static LIVE: LazyLock<RwLock<BoundedCache<Seen>>> =
   LazyLock::new(|| RwLock::new(BoundedCache::new(MAX_MESSAGES)));

/// Notes the message a row is about to render. It is serialized once per
/// allocation: an edit replaces the shared `Message`, so a new address means
/// new content.
///
/// # Safety
///
/// `message` points to the live `Message` the row renders, for the call.
pub unsafe fn rendering(message: *const u8, id: u64) {
   if !crate::accessories::active() && !crate::members::HEADERS.active() {
      return;
   }
   let at = message.addr();
   if LIVE
      .read()
      .is_ok_and(|live| live.get(id).is_some_and(|(seen, _)| *seen == at))
   {
      return;
   }
   // SAFETY: the caller's guarantee.
   let json: Option<Arc<str>> = unsafe { crate::message::json(message, id) }.map(Into::into);
   LIVE.write()
      .unwrap_or_else(PoisonError::into_inner)
      .insert(id, (at, json.clone()));
   crate::headers::rendered(id, json.as_deref());
}

/// The JSON of message `id` as its row last rendered it.
pub fn json(id: u64) -> Option<Arc<str>> {
   LIVE.read().ok()?.get(id)?.1.clone()
}
