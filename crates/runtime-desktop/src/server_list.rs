//! Plugin buttons under Home in the server list, for
//! `phoenix.ui.addServerListButton`.
//!
//! A detour on the function that draws the list's entries puts the buttons in
//! a column under Home's, the first entry. The list keeps the height it
//! measured for each entry, so when the buttons come or go, the list's render
//! first has it measure them all again.

use std::{
   ffi::c_void,
   panic::{
      self,
      AssertUnwindSafe,
   },
   ptr,
   sync::{
      Mutex,
      OnceLock,
      PoisonError,
      atomic::{
         AtomicBool,
         Ordering,
      },
      mpsc,
   },
};

use phoenix_hook::image::Image;
use phoenix_sigs::locate::rail;

use crate::{
   gpui::{
      self,
      RawAnyElement,
      RawDiv,
      RcFnVtbl,
      gpui_px,
      h_row,
      push_any,
      push_div,
      raw_div,
      str_to_any,
      style_div,
      v_stack,
      write_any,
   },
   js,
   mana_theme::{
      color_to_hsla,
      sunbird_palette,
   },
   modal,
};

/// A plugin's button, as drawn.
pub struct Button {
   pub id:    u64,
   pub label: String,
}

/// `fn(out, &Rail, index, u32, bool, window, cx) -> out`, with one more
/// word before the window from build 2383. The small arguments ride in whole
/// registers or stack slots, so all pass through as `usize`, and older builds
/// never read the extra last one.
type ItemFn = unsafe extern "C" fn(
   *mut RawAnyElement,
   *mut u8,
   usize,
   usize,
   usize,
   usize,
   usize,
   usize,
) -> *mut RawAnyElement;

/// `fn(out, &Rail, window, cx) -> out`, the list's render.
type RenderFn = unsafe extern "C" fn(*mut u8, *mut u8, *mut c_void, *mut c_void) -> *mut u8;
/// `ListState::remeasure(&self)`.
type RemeasureFn = unsafe extern "C" fn(*mut u8);

/// The list's render and what it takes to measure the entries again.
struct Heights {
   render:    RenderFn,
   list:      rail::List,
   remeasure: RemeasureFn,
}

/// Home's index among the entries.
const HOME: usize = 0;
/// Space between Home and the buttons, and under the last button.
const GAP_PX: f32 = 8.0;
/// `AlignItems::Center`, and `JustifyContent::Center`.
const ALIGN_CENTER: u8 = 4;
const JUSTIFY_CENTER: u8 = 4;
/// `CursorStyle::PointingHand`.
const CURSOR_POINTING_HAND: u8 = 5;
/// A server's icon is this wide, and so are the buttons.
const BUTTON_PX: f32 = 48.0;
const FONT_PX: f32 = 11.0;
const SEMIBOLD: f32 = 600.0;

static ORIGINAL: OnceLock<ItemFn> = OnceLock::new();
static HEIGHTS: OnceLock<Heights> = OnceLock::new();
/// Set when the buttons came or went since the list last measured Home.
static REMEASURE: AtomicBool = AtomicBool::new(false);
static BUTTONS: Mutex<Vec<Button>> = Mutex::new(Vec::new());

/// Hooks the server list's entries and its render from [`crate::prepare`].
/// Both are found before either is hooked: the entries without the render
/// would leave the buttons over the first server, and the render alone draws
/// nothing.
pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   if !gpui::supports_push_any() {
      log::warn!("server list: GPUI push primitives unavailable, no plugin buttons");
      return;
   }
   let found = crate::located::RAIL_LIST
      .get(ix)
      .and_then(|list| Ok((list, crate::located::RAIL_ITEM.get(ix)?)));
   let (list, entries) = match found {
      Ok(found) => found,
      Err(err) => {
         log::warn!("server list: {err}, no plugin buttons");
         return;
      },
   };
   // SAFETY: runs before Discord's threads, and `render` has the list
   // render's ABI with the return slot first.
   let Some(original) = (unsafe {
      crate::hook_sret::<RenderFn>(
         image,
         list.render,
         render as *const () as usize,
         "server list render",
      )
   }) else {
      return;
   };
   let _ = HEIGHTS.set(Heights {
      render: original,
      list,
      // SAFETY: the locator found `ListState::remeasure(&self)` there.
      remeasure: unsafe { std::mem::transmute::<usize, RemeasureFn>(list.remeasure) },
   });
   // SAFETY: as above, and `item` has the entry renderer's ABI with the
   // return slot first.
   if let Some(original) = unsafe {
      crate::hook_sret::<ItemFn>(image, entries, item as *const () as usize, "server list")
   } {
      let _ = ORIGINAL.set(original);
      log::info!("server list: hooked the entries @ {entries:#x}");
   }
}

/// Whether buttons can be drawn: both hooks are in.
pub fn ready() -> bool {
   ORIGINAL.get().is_some() && HEIGHTS.get().is_some()
}

/// Adds or replaces the button with `button.id` and redraws.
pub fn set(button: Button) {
   let mut buttons = BUTTONS.lock().unwrap_or_else(PoisonError::into_inner);
   // A new label can wrap to another line, so Home's height changes too.
   if let Some(known) = buttons.iter_mut().find(|known| known.id == button.id) {
      if known.label == button.label {
         return;
      }
      *known = button;
   } else {
      buttons.push(button);
   }
   drop(buttons);
   REMEASURE.store(true, Ordering::Release);
   invalidate();
}

pub fn remove(ids: &[u64]) {
   let mut buttons = BUTTONS.lock().unwrap_or_else(PoisonError::into_inner);
   let before = buttons.len();
   buttons.retain(|button| !ids.contains(&button.id));
   if buttons.len() != before {
      drop(buttons);
      REMEASURE.store(true, Ordering::Release);
      invalidate();
   }
}

pub fn invalidate() {
   #[cfg(any(x86_desktop, target_os = "macos"))]
   crate::redraw::invalidate_or_fallback(&[crate::redraw::Target::ServerRail]);
   #[cfg(not(any(x86_desktop, target_os = "macos")))]
   crate::accessories::invalidate_discord_windows();
}

extern "C" fn render(out: *mut u8, rail: *mut u8, window: *mut c_void, cx: *mut c_void) -> *mut u8 {
   #[cfg(any(x86_desktop, target_os = "macos"))]
   // SAFETY: Rail::render receives the live Window on GPUI's UI thread.
   unsafe { crate::redraw::capture(crate::redraw::Target::ServerRail, window) };
   // The jump is written just before `HEIGHTS` is set, all before Discord
   // runs.
   let heights = HEIGHTS.wait();
   if !rail.is_null() && REMEASURE.swap(false, Ordering::AcqRel) {
      // SAFETY: Discord hands its live `Rail`, whose list field points at the
      // box of its `RefCell`d state, an `Rc` allocation and so 8-aligned.
      // `remeasure` panics on a held borrow, so a borrowed list waits for the
      // next render.
      unsafe {
         let field = rail.offset(heights.list.field);
         let state = field.cast::<*const u8>().read_unaligned();
         if !state.is_null()
            && state.addr().is_multiple_of(align_of::<usize>())
            && state
               .offset(heights.list.borrow)
               .cast::<usize>()
               .read_unaligned()
               == 0
         {
            (heights.remeasure)(field);
         } else {
            REMEASURE.store(true, Ordering::Release);
         }
      }
   }
   // SAFETY: the trampoline runs the original with Phoenix's arguments.
   unsafe { (heights.render)(out, rail, window, cx) }
}

extern "C" fn item(
   out: *mut RawAnyElement,
   rail: *mut u8,
   index: usize,
   a3: usize,
   a4: usize,
   a5: usize,
   a6: usize,
   a7: usize,
) -> *mut RawAnyElement {
   // The jump is written just before `ORIGINAL` is set, all before Discord
   // runs.
   let original = *ORIGINAL.wait();
   // SAFETY: the trampoline runs the original with Phoenix's arguments.
   let returned = unsafe { original(out, rail, index, a3, a4, a5, a6, a7) };
   if index == HOME && !returned.is_null() {
      let _ = panic::catch_unwind(AssertUnwindSafe(|| decorate(returned)));
   }
   returned
}

/// Puts Home's element, which `sret` holds, in a column above the buttons.
fn decorate(sret: *mut RawAnyElement) {
   let buttons = BUTTONS.lock().unwrap_or_else(PoisonError::into_inner);
   if buttons.is_empty() {
      return;
   }
   let Some(mut column) = v_stack(GAP_PX) else {
      return;
   };
   style_div(&mut column, |s| {
      s.set(s.at.align_items, ALIGN_CENTER);
      s.length(s.at.padding[2], gpui_px(GAP_PX));
   });
   // SAFETY: moves Home's element out of `sret`, which gets it back or the
   // column holding it.
   let mut home = unsafe { ptr::read(sret) };
   if !push_any(&mut column, &mut home) {
      // SAFETY: puts back the element read above, which nothing took.
      unsafe { ptr::write(sret, home) };
      return;
   }
   for button in buttons.iter() {
      if let Some(pill) = pill(button) {
         column = push_div(column, pill);
      }
   }
   drop(buttons);
   write_any(column, sret);
}

/// A button as wide as a server's icon, its label small and centered on the
/// surface the server list's own controls use.
fn pill(button: &Button) -> Option<RawDiv> {
   let palette = sunbird_palette();
   let mut pill = h_row(0.0, false)?;
   style_div(&mut pill, |s| {
      s.length(s.at.size[0], gpui_px(BUTTON_PX));
      s.lengths(&[s.at.padding[0], s.at.padding[2]], gpui_px(4.0));
      s.lengths(&s.at.corner_radii, gpui_px(8.0));
      s.set(s.at.justify_content, JUSTIFY_CENTER);
      s.set(s.at.align_items, ALIGN_CENTER);
      s.set(s.at.mouse_cursor, CURSOR_POINTING_HAND);
      s.solid_background(color_to_hsla(palette.bg_surface, None));
   });
   #[cfg(all(windows, x86_desktop))]
   gpui::hover_background(
      &mut pill,
      &format!("sunbird-server-list-button-{}", button.id),
      color_to_hsla(palette.bg_surface.mix(palette.text, 0.10), None),
   );
   let mut label = raw_div()?;
   style_div(&mut label, |s| {
      s.length(s.at.font_size, gpui_px(FONT_PX));
      s.length(s.at.line_height, gpui_px(FONT_PX + 3.0));
      s.hsla(s.at.text_color, color_to_hsla(palette.text_muted, None));
      if let Some(field) = s.at.font_weight {
         // `Some(FontWeight(weight))`, laid out as `Some(f32)`.
         s.float(field, SEMIBOLD);
      }
   });
   let mut text = str_to_any(&button.label)?;
   if !push_any(&mut label, &mut text) {
      return None;
   }
   pill = push_div(pill, label);
   // The id is never 0, so the data pointer is never null.
   modal::listen_mouse_down(&mut pill, button.id as *mut u8, &PRESS_VTBL);
   Some(pill)
}

/// A press on a button. It is zero-sized, so the button's id rides in its data
/// pointer, which GPUI never reads or frees.
static PRESS_VTBL: RcFnVtbl = RcFnVtbl {
   drop_in_place: noop_drop as *const c_void,
   size:          0,
   align:         1,
   call_once:     press as *const c_void,
   call_mut:      press as *const c_void,
   call:          press as *const c_void,
   extra:         ptr::null(),
};

const unsafe extern "C" fn noop_drop(_data: *mut u8) {}

/// Rust ABI like the `Fn::call` slot it fills, see `modal::scrim_press`.
unsafe fn press(
   data: *const u8,
   _event: *mut u8,
   phase: u8,
   hitbox: *const c_void,
   window: *const c_void,
   _app: *mut u8,
) {
   let _ = panic::catch_unwind(|| {
      if phase == modal::PHASE_BUBBLE
         && modal::hovered(hitbox, window)
         && let Some(tx) = worker()
      {
         let _ = tx.send(data as u64);
      }
   });
}

/// The thread that runs presses, kept only once it started.
fn worker() -> Option<&'static mpsc::Sender<u64>> {
   static WORKER: OnceLock<mpsc::Sender<u64>> = OnceLock::new();
   static STARTING: Mutex<()> = Mutex::new(());
   if let Some(tx) = WORKER.get() {
      return Some(tx);
   }
   let _starting = STARTING.lock().unwrap_or_else(PoisonError::into_inner);
   if let Some(tx) = WORKER.get() {
      return Some(tx);
   }
   let (tx, rx) = mpsc::channel::<u64>();
   let spawned = std::thread::Builder::new()
      .name("sunbird-server-list".to_owned())
      .spawn(move || {
         while let Ok(id) = rx.recv() {
            if id & phoenix_runtime::wasm::OWNED != 0 {
               phoenix_runtime::wasm_button_pressed(id);
            } else if let Some(engine) = phoenix_runtime::engine() {
               js::ui::press_server_list_button(&engine, id);
            }
         }
      });
   match spawned {
      Ok(_) => Some(WORKER.get_or_init(|| tx)),
      Err(err) => {
         log::warn!("server list: no thread for button presses: {err}");
         None
      },
   }
}
