//! Plugin decorations before channel names in the channel list
//! (`phoenix.ui.addChannelDecoration`).
//!
//! The channel row hands the name to mana-html's `ListItem` label setter,
//! found by [`channel::channel_row`]. That call is pointed at a detour that
//! runs the setter, then wraps the label it stored in a row with the
//! decorations in front. arm64 hooks the setter's entry instead and finds the
//! row's frame from the name it is handed.

use std::{
   ffi::c_void,
   sync::{
      OnceLock,
      atomic::{
         AtomicBool,
         AtomicU64,
         AtomicUsize,
         Ordering,
      },
      mpsc,
   },
   time::Duration,
};

use phoenix_hook::image::Image;
use phoenix_sigs::locate::channel;

#[cfg(any(x86_desktop, target_os = "macos"))]
use crate::redraw::{self, Target};
use crate::{
   accessories::Side,
   gpui,
   members::{
      CHANNELS,
      MIN_SNOWFLAKE,
   },
};

/// The label setter, `(sret, item, &name) -> ListItem`.
type LabelFn = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void;

static ORIG_LABEL: OnceLock<LabelFn> = OnceLock::new();
/// The start slot setter, which takes the label setter's arguments.
static ORIG_START: OnceLock<LabelFn> = OnceLock::new();
static CHANNEL_SLOT: AtomicUsize = AtomicUsize::new(0);
static LABEL_SLOT: AtomicUsize = AtomicUsize::new(0);
static START_SLOT: AtomicUsize = AtomicUsize::new(0);

/// Pieces for the start slot, with the window and app of the render, handed
/// from a row's label call to its start slot call after it on the UI thread,
/// keyed by the item the label setter returned. The row moves the item on
/// before the start slot call, which returns it into that same place.
struct Leading {
   item:   *mut c_void,
   pieces: Vec<gpui::Piece>,
   window: *mut c_void,
   app:    *mut c_void,
}

thread_local! {
   static LEADING: std::cell::Cell<Option<Leading>> = const { std::cell::Cell::new(None) };
}
/// The row's frame slots for targeted redraw and animated typing dots.
static ARGS: OnceLock<channel::RenderArgs> = OnceLock::new();

/// Space between the decorations and the name.
const GAP: f32 = 4.0;

/// Bumped as a channel row renders. The rows are drawn by the channel list's
/// one view, so a render means every visible row is redrawing.
static RENDERS: AtomicU64 = AtomicU64::new(0);

/// Redraws for a changed channel decoration unless the channel list is drawing
/// frames anyway. A forced frame lands between GPUI's own and cuts a scroll,
/// while a scrolling list renders its rows each frame and picks the change up.
/// Requests made while one waits share it.
pub fn redraw_soon() {
   /// Two frames at 60 Hz. Renders in both halves of the wait mean a whole
   /// frame started after the change.
   const FRAME: Duration = Duration::from_millis(34);
   static PENDING: AtomicBool = AtomicBool::new(false);
   static WORKER: OnceLock<mpsc::Sender<()>> = OnceLock::new();
   #[cfg(any(x86_desktop, target_os = "macos"))]
   if redraw::invalidate(&[Target::Channels]) {
      return;
   }
   if PENDING.swap(true, Ordering::AcqRel) {
      return;
   }
   let worker = WORKER.get_or_init(|| {
      let (tx, rx) = mpsc::channel::<()>();
      let _ = std::thread::Builder::new()
         .name("sunbird-channel-redraw".to_owned())
         .spawn(move || {
            while rx.recv().is_ok() {
               PENDING.store(false, Ordering::Release);
               let start = RENDERS.load(Ordering::Relaxed);
               std::thread::sleep(FRAME);
               let mid = RENDERS.load(Ordering::Relaxed);
               std::thread::sleep(FRAME);
               if mid == start || RENDERS.load(Ordering::Relaxed) == mid {
                  crate::accessories::invalidate_discord_windows();
               }
            }
         });
      tx
   });
   if worker.send(()).is_err() {
      PENDING.store(false, Ordering::Release);
      crate::accessories::invalidate_discord_windows();
   }
}

/// Locates the channel row and hooks its label call, from `DllMain`.
pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   if !gpui::supports_accessories() {
      log::warn!("desktop channels: GPUI text/push primitives unavailable, skipping");
      return;
   }
   // Without it, decorations show their text instead of icons.
   gpui::locate_svg(ix);
   let row = match crate::located::get("channel::channel_row", || channel::channel_row(ix)) {
      Ok(row) => row,
      Err(err) => {
         log::warn!("desktop channels: {err}, skipping");
         return;
      },
   };
   CHANNEL_SLOT.store(row.channel, Ordering::Release);
   LABEL_SLOT.store(row.label, Ordering::Release);
   if let Some(args) = row.args {
      let _ = ARGS.set(args);
   } else {
      log::warn!("desktop channels: no window in the row, animated icons stay still");
   }
   if !crate::X86_CODE {
      #[cfg(arm64_desktop)]
      arm64::hook(image, &row);
      return;
   }
   let Some(target) = image
      .read(row.site, 6)
      .and_then(|code| phoenix_hook::x86::call_target(image, code, row.site))
      .map(|(_, callee)| callee)
   else {
      log::warn!("desktop channels: no call at {:#x}, skipping", row.site);
      return;
   };
   // SAFETY: `target` is the call's own label setter, stored before the call
   // can reach the detour.
   let _ = ORIG_LABEL.set(unsafe { std::mem::transmute::<usize, LabelFn>(target) });
   let frame = row.frame.island(phoenix_hook::x86::Abi::of(image).arg(3));
   // SAFETY: runs from `prepare` before Discord's threads; the island only
   // sets the fourth argument register, which the three-argument setter does
   // not read.
   match unsafe { image.hook_call(row.site, &frame, label_detour as *const () as usize) } {
      Ok(_) => log::info!("desktop channels: hooked the channel name @ {:#x}", row.site),
      Err(err) => log::warn!("desktop channels: channel name hook failed: {err}"),
   }
   match row.start {
      Some(start) => hook_start(image, start),
      // The start slot locator reads only Win64 setters.
      None if matches!(phoenix_hook::x86::Abi::of(image), phoenix_hook::x86::Abi::SysV) => {
         log::info!("desktop channels: leading decorations draw before the name on System V");
      },
      None => {
         log::warn!("desktop channels: no start slot, leading decorations draw before the name");
      },
   }
}

/// Hooks the row's start slot call, after the label's, where leading
/// decorations wrap the channel's type icon.
fn hook_start(image: &Image<'static>, start: channel::StartSlot) {
   START_SLOT.store(start.slot, Ordering::Release);
   // SAFETY: runs from `prepare` before Discord's threads; the setter takes
   // the label setter's arguments and the island adds nothing.
   match unsafe { image.hook_call(start.site, &[], start_detour as *const () as usize) } {
      Ok(orig) => {
         // SAFETY: `orig` is the call's own setter, stored before the call
         // can reach the detour.
         let _ = ORIG_START.set(unsafe { std::mem::transmute::<usize, LabelFn>(orig) });
         log::info!("desktop channels: hooked the start slot @ {:#x}", start.site);
      },
      Err(err) => log::warn!("desktop channels: start slot hook failed: {err}"),
   }
}

unsafe extern "C" fn label_detour(
   out: *mut c_void,
   item: *mut c_void,
   name: *mut c_void,
   frame: *const u8,
) -> *mut c_void {
   let Some(orig) = ORIG_LABEL.get().copied() else {
      return out;
   };
   // SAFETY: forwards the setter's own arguments.
   let item = unsafe { orig(out, item, name) };
   // SAFETY: `frame` is what the island handed over from the row's call.
   unsafe { decorate(item, frame) };
   item
}

/// Wraps the label of the `item` the setter returned with the decorations of
/// the channel whose row renders from `frame`.
///
/// # Safety
///
/// `frame` is null or what the row's decoded slots are addressed from, during
/// the row's label call.
unsafe fn decorate(item: *mut c_void, frame: *const u8) {
   RENDERS.fetch_add(1, Ordering::Relaxed);
   // SAFETY: the locator verifies the frame slots at the label call.
   let (window, app) = unsafe { render_args(frame) };
   #[cfg(any(x86_desktop, target_os = "macos"))]
   // SAFETY: the arguments belong to the current UI-thread render.
   unsafe {
      redraw::observe_app(app);
      redraw::capture(Target::Channels, window);
   }
   // A row whose start slot call didn't run leaves nothing for the next.
   LEADING.set(None);
   if !CHANNELS.active() || item.is_null() || frame.is_null() {
      return;
   }
   // SAFETY: the decoded slot holding the channel id is addressed from
   // `frame`.
   let channel_id = unsafe {
      frame
         .add(CHANNEL_SLOT.load(Ordering::Relaxed))
         .cast::<u64>()
         .read_unaligned()
   };
   if channel_id < MIN_SNOWFLAKE {
      return;
   }
   let Some(mut pieces) = pieces_for(channel_id) else {
      return;
   };
   if ORIG_START.get().is_some() {
      LEADING.set(Some(Leading {
         item,
         pieces: std::mem::take(&mut pieces.leading),
         window,
         app,
      }));
   } else {
      pieces.start.splice(0..0, pieces.leading.drain(..));
   }
   if !pieces.start.is_empty() || !pieces.end.is_empty() {
      // SAFETY: the setter just stored the label's `AnyElement` at the
      // decoded slot of the item it returned; window and app belong to this
      // render.
      unsafe {
         wrap(item, &LABEL_SLOT, &pieces.start, &pieces.end, window, app);
      }
   }
}

/// Wraps the element at `slot` in `item` with `start` and `end` pieces and
/// asks for the next frame when an animated icon drew.
///
/// # Safety
///
/// `item` holds an `AnyElement` at `slot`; `window` and `app` belong to the
/// current render, or are null.
unsafe fn wrap(
   item: *mut c_void,
   slot: &AtomicUsize,
   start: &[gpui::Piece],
   end: &[gpui::Piece],
   window: *mut c_void,
   app: *mut c_void,
) {
   // SAFETY: the caller hands an item holding an element at `slot`.
   #[expect(clippy::cast_ptr_alignment, reason = "the slot is a word-aligned field of the item")]
   let slot = unsafe {
      item
         .cast::<u8>()
         .add(slot.load(Ordering::Relaxed))
         .cast::<gpui::RawAnyElement>()
   };
   // The row's `App` lets builds whose `img` takes one draw icon images.
   let _ = std::panic::catch_unwind(|| {
      gpui::with_app(app, || gpui::decorate_label(slot, start, end, GAP))
   });
   if gpui::take_animation_drawn() {
      // SAFETY: window and app belong to this render, or are null.
      unsafe { crate::modal::request_animation_frame(window, app) };
   }
}

unsafe extern "C" fn start_detour(
   out: *mut c_void,
   item: *mut c_void,
   element: *mut c_void,
) -> *mut c_void {
   let Some(orig) = ORIG_START.get().copied() else {
      return out;
   };
   // Only a call returning into the place this row's label call returned
   // into takes its pieces, so a start slot call without a label call before
   // it draws nothing.
   let leading = LEADING.take().filter(|leading| leading.item == out);
   // SAFETY: forwards the setter's own arguments.
   let item = unsafe { orig(out, item, element) };
   if let Some(leading) = leading
      && !leading.pieces.is_empty()
      && !item.is_null()
   {
      // SAFETY: the setter just stored the start slot's `AnyElement` in the
      // item it returned, in the render the label call of this row saw.
      unsafe {
         wrap(item, &START_SLOT, &leading.pieces, &[], leading.window, leading.app);
      }
   }
   item
}

unsafe fn render_args(frame: *const u8) -> (*mut c_void, *mut c_void) {
   if let Some(args) = ARGS.get()
      && !frame.is_null()
   {
      // SAFETY: these slots were decoded at the row's label call on this frame.
      unsafe {
         (
            frame.add(args.window).cast::<*mut c_void>().read_unaligned(),
            frame.add(args.app).cast::<*mut c_void>().read_unaligned(),
         )
      }
   } else {
      (std::ptr::null_mut(), std::ptr::null_mut())
   }
}

/// What the channel decorations drew for a channel, by where in its row.
#[derive(Default)]
struct Pieces {
   leading: Vec<gpui::Piece>,
   start:   Vec<gpui::Piece>,
   end:     Vec<gpui::Piece>,
}

/// What the channel decorations drew for `channel_id`, queueing them when
/// unknown.
fn pieces_for(channel_id: u64) -> Option<Pieces> {
   let items = CHANNELS.lookup(channel_id)?;
   let mut pieces = Pieces::default();
   for item in items
      .iter()
      .filter(|item| !item.text.is_empty() || !item.icons.is_empty())
   {
      match item.side {
         Side::Leading => &mut pieces.leading,
         Side::Start => &mut pieces.start,
         Side::End => &mut pieces.end,
      }
      .push(item.piece());
   }
   let drawn = !pieces.leading.is_empty() || !pieces.start.is_empty() || !pieces.end.is_empty();
   drawn.then_some(pieces)
}

#[cfg(arm64_desktop)]
mod arm64 {
   use std::{
      ffi::c_void,
      sync::{
         OnceLock,
         atomic::{
            AtomicUsize,
            Ordering,
         },
      },
   };

   use phoenix_hook::image::Image;
   use phoenix_sigs::locate::channel::ChannelRow;

   use crate::channels::{
      LabelFn,
      decorate,
   };

   static ORIG_SETTER: OnceLock<LabelFn> = OnceLock::new();
   static ROW_RETURN: AtomicUsize = AtomicUsize::new(0);
   static NAME_SLOT: AtomicUsize = AtomicUsize::new(0);

   /// Hooks the label setter's entry, acting only on the row's call.
   pub fn hook(image: &Image<'static>, row: &ChannelRow) {
      ROW_RETURN.store(row.site + 4, Ordering::Release);
      NAME_SLOT.store(row.name, Ordering::Release);
      let detour = setter_detour as *const () as usize;
      // SAFETY: called from `prepare` before Discord threads run;
      // `setter_detour` takes the setter's x86-style sret arguments and the
      // return address.
      match unsafe { image.hook_sret_entry(row.setter, detour, Some(3)) } {
         Ok(orig) => {
            // SAFETY: `orig` runs the setter through an sret thunk with
            // `LabelFn`'s ABI.
            let _ = ORIG_SETTER.set(unsafe { std::mem::transmute::<usize, LabelFn>(orig) });
            log::info!(
               "desktop channels: hooked the label setter {:#x} for the call @ {:#x}",
               row.setter,
               row.site
            );
         },
         Err(err) => log::warn!("desktop channels: label setter hook failed: {err}"),
      }
   }

   unsafe extern "C" fn setter_detour(
      out: *mut c_void,
      item: *mut c_void,
      name: *mut c_void,
      ret: usize,
   ) -> *mut c_void {
      let Some(orig) = ORIG_SETTER.get().copied() else {
         return out;
      };
      // SAFETY: forwards the setter's own arguments.
      let item = unsafe { orig(out, item, name) };
      if ret == ROW_RETURN.load(Ordering::Relaxed) {
         let frame = name
            .cast::<u8>()
            .cast_const()
            .wrapping_sub(NAME_SLOT.load(Ordering::Relaxed));
         // SAFETY: the row hands the setter a slot of its own frame, so
         // `frame` is the row's stack pointer at its label call.
         unsafe { decorate(item, frame) };
      }
      item
   }
}
