//! The `gif-paste` tweak. A GIF chosen in the picker goes into the message
//! box as its link, followed by a space, instead of being sent.

use std::sync::{
   OnceLock,
   atomic::{
      AtomicBool,
      Ordering,
   },
};

use phoenix_hook::image::Image;
use phoenix_sigs::locate::gif_picker;

/// `<ChatPaneView as PanePickers>::chat_send_gif_link(&mut self, _, link:
/// String, ...)`, the link passed by pointer and dropped by the send. Eight
/// words cover its arguments on every desktop.
type SendFn =
   unsafe extern "C" fn(usize, usize, *const RawString, usize, usize, usize, usize, usize);

/// Discord's `String`: capacity, bytes, length.
#[repr(C)]
struct RawString {
   cap: usize,
   ptr: *const u8,
   len: usize,
}

/// Longer than any GIF link the picker offers.
const LINK_MAX: usize = 4096;

static ON: AtomicBool = AtomicBool::new(false);
static SEND: OnceLock<SendFn> = OnceLock::new();

/// Hooks the send from [`crate::prepare`], before Discord's threads run.
pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   let func = match crate::located::get("gif_picker::gif_send", || gif_picker::gif_send(ix)) {
      Ok(func) => func,
      Err(err) => {
         log::warn!("gif paste: {err}");
         return;
      },
   };
   // SAFETY: runs before Discord's threads, and the detour takes and passes on
   // every argument word the send has.
   if let Some(original) =
      unsafe { crate::hook::<SendFn>(image, func, send as *const () as usize, "gif send") }
   {
      let _ = SEND.set(original);
      log::info!("gif paste: hooked the send @ {func:#x}");
   }
}

pub fn ready() -> bool {
   SEND.get().is_some() && crate::composer::input::located()
}

pub fn enable(on: bool) {
   ON.store(on, Ordering::Release);
}

/// The link a send carries, when it reads as one.
///
/// # Safety
///
/// `link` is the live argument Phoenix passed the send.
unsafe fn read(link: *const RawString) -> Option<String> {
   if link.is_null() {
      return None;
   }
   // SAFETY: the send's link argument points at a `String`.
   let raw = unsafe { link.read() };
   if raw.ptr.is_null() || raw.len > LINK_MAX || raw.len > raw.cap {
      return None;
   }
   // SAFETY: a live `String` holds `len` initialized bytes at `ptr`.
   let bytes = unsafe { std::slice::from_raw_parts(raw.ptr, raw.len) };
   let text = std::str::from_utf8(bytes).ok()?;
   text.starts_with("https://").then(|| text.to_owned())
}

extern "C" fn send(
   pane: usize,
   a1: usize,
   link: *const RawString,
   a3: usize,
   a4: usize,
   a5: usize,
   a6: usize,
   a7: usize,
) {
   // The jump is written just before `SEND` is set, all before Discord runs.
   let original = *SEND.wait();
   let pasted = ON.load(Ordering::Acquire)
      && std::panic::catch_unwind(|| {
         // SAFETY: Phoenix passes the chosen GIF's link.
         let Some(text) = (unsafe { read(link) }) else {
            log::warn!("gif paste: no link where expected");
            return false;
         };
         let Some(channel) = crate::composer::input::drawn_channel() else {
            return false;
         };
         crate::composer::input::queue(channel, &format!("{text} "));
         true
      })
      .unwrap_or(false);
   if pasted {
      // The send owns its arguments and would drop them. The link and the
      // GIF's few strings leak instead, since nothing here knows their drops.
      return;
   }
   // SAFETY: the trampoline runs the send with Phoenix's arguments.
   unsafe { original(pane, a1, link, a3, a4, a5, a6, a7) };
}
