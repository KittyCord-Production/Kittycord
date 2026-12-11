//! Plugin buttons beside the GIF picker's search bar.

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
   },
};

use phoenix_hook::image::Image;
use phoenix_runtime::MenuEntry;
use phoenix_sigs::locate::gif_picker::{
   self,
   GifPicker,
};

use crate::{
   accessories,
   composer::buttons::{
      self,
      Button,
   },
   gpui::{
      self,
      RawDiv,
      RcFnVtbl,
      gpui_px,
      gpui_rems,
      h_row,
      push_any,
      push_div,
      raw_div,
      style_div,
   },
};

/// A plugin button, drawn as Discord's own select over `menu` when it has
/// rows.
struct Entry {
   button: Button,
   menu:   Vec<MenuEntry>,
}

static BUTTONS: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

type SearchBarFn =
   unsafe extern "C" fn(*mut RawDiv, usize, usize, usize, usize, usize) -> *mut RawDiv;

static SEARCH_BAR: OnceLock<SearchBarFn> = OnceLock::new();

/// The search bar's buttons sit this far apart and from the bar.
const GAP_REMS: f32 = 0.75;
const ALIGN_CENTER: u8 = 4;
const POSITION_ABSOLUTE: u8 = 1;
/// Wide enough for the longest provider name and the chevron.
const SELECT_REMS: f32 = 10.0;

pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   let found = match crate::located::get("gif_picker::gif_picker", || gif_picker::gif_picker(ix)) {
      Ok(found) => found,
      Err(err) => {
         log::warn!("gif picker: {err}, plugin GIF picker additions stay off");
         return;
      },
   };
   // Call-site hooks only rewrite x86 calls, and arm64 keeps the bar hook.
   if let Some(site) = found.header_row.filter(|_| crate::X86_CODE) {
      // SAFETY: runs from `prepare` before Discord's threads, and `row` takes
      // `Div::child`'s return slot, parent and child.
      if let Some(orig) = unsafe {
         crate::hook_call::<ChildFn>(image, site, row as *const () as usize, "gif picker row")
      } {
         let _ = ROW_CHILD.set(orig);
         log::info!("gif picker: hooked the header row @ {site:#x}");
      }
      // Where the render adds the row, `search_bar` names the last children
      // copy after the bar's builder (a `Vec` on Windows and Linux
      // 2.0.100825), which the bar detour must not take for a `Div`.
      return;
   }
   hook_bar(image, &found);
}

type ChildFn = unsafe extern "C" fn(*mut RawDiv, *mut RawDiv, *mut RawDiv) -> *mut RawDiv;

static ROW_CHILD: OnceLock<ChildFn> = OnceLock::new();

/// `Div::child(out, header, row)`, with the buttons added to the end of `row`
/// first so they follow the search input.
unsafe extern "C" fn row(out: *mut RawDiv, header: *mut RawDiv, child: *mut RawDiv) -> *mut RawDiv {
   let orig = *ROW_CHILD
      .get()
      .expect("the detour only runs once ROW_CHILD is set");
   if !child.is_null() {
      let _ = panic::catch_unwind(AssertUnwindSafe(|| {
         with_div(child, |div| {
            cells()
               .into_iter()
               .fold(div, |div, (cell, _)| push_div(div, cell))
         });
      }));
   }
   // SAFETY: the call's own arguments.
   unsafe { orig(out, header, child) }
}

fn hook_bar(image: &Image<'static>, found: &GifPicker) {
   // SAFETY: runs from `prepare` before Discord's threads, and `bar` has the
   // builder's signature with the return slot first.
   if let Some(orig) = unsafe {
      crate::hook_sret::<SearchBarFn>(
         image,
         found.search_bar,
         bar as *const () as usize,
         "gif picker: search bar hook failed",
      )
   } {
      let _ = SEARCH_BAR.set(orig);
      log::info!(
         "gif picker: hooked the search bar @ {:#x}",
         found.search_bar
      );
   }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
   mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn buttons_ready() -> bool {
   SEARCH_BAR.get().is_some() || ROW_CHILD.get().is_some()
}

/// Adds or replaces the button with `button.id` and redraws.
pub fn set_button(button: Button, menu: Vec<MenuEntry>) {
   let mut buttons = lock(&BUTTONS);
   match buttons
      .iter_mut()
      .find(|known| known.button.id == button.id)
   {
      Some(known) => {
         known.button = button;
         known.menu = menu;
      },
      None => buttons.push(Entry { button, menu }),
   }
   drop(buttons);
   accessories::invalidate_discord_windows();
}

/// Whether the plain button `id` sits in the picker. Rows with a menu are
/// Discord's select, which keeps the picker open.
#[cfg(any(x86_desktop, target_os = "macos"))]
pub fn holds(id: u64) -> bool {
   lock(&BUTTONS)
      .iter()
      .any(|entry| entry.button.id == id && entry.menu.is_empty())
}

/// Takes down whatever `id` names, if it is ours.
pub fn remove(id: u64) {
   let mut buttons = lock(&BUTTONS);
   let before = buttons.len();
   buttons.retain(|entry| entry.button.id != id);
   let gone = buttons.len() != before;
   drop(buttons);
   if gone {
      accessories::invalidate_discord_windows();
   }
}

unsafe extern "C" fn bar(
   out: *mut RawDiv,
   a1: usize,
   a2: usize,
   a3: usize,
   a4: usize,
   a5: usize,
) -> *mut RawDiv {
   let orig = *SEARCH_BAR
      .get()
      .expect("the detour only runs once SEARCH_BAR is set");
   // SAFETY: forwards every register argument the builder may take.
   let out = unsafe { orig(out, a1, a2, a3, a4, a5) };
   if !out.is_null() {
      let _ = panic::catch_unwind(AssertUnwindSafe(|| join(out)));
   }
   out
}

/// Floats the plugin buttons over the bar's right end and pads the bar so its
/// input stops short of them. The render adds the input to the bar after its
/// builder returns, so a button pushed here as a child would come before it.
fn join(slot: *mut RawDiv) {
   let cells = cells();
   if cells.is_empty() {
      return;
   }
   let width = cells.iter().map(|&(_, rems)| rems).sum::<f32>() + GAP_REMS;
   let Some(mut over) = h_row(0.0, false) else {
      return;
   };
   style_div(&mut over, |s| {
      s.set(s.at.position, POSITION_ABSOLUTE);
      s.lengths(&[s.at.inset[0], s.at.inset[1], s.at.inset[2]], gpui_px(0.0));
      s.length(s.at.padding[1], gpui_rems(GAP_REMS));
      s.set(s.at.align_items, ALIGN_CENTER);
   });
   let over = cells
      .into_iter()
      .fold(over, |row, (cell, _)| push_div(row, cell));
   with_div(slot, |mut bar| {
      style_div(&mut bar, |s| s.length(s.at.padding[1], gpui_rems(width)));
      push_div(bar, over)
   });
}

/// Replaces the div in `slot` with what `edit` makes of it.
fn with_div(slot: *mut RawDiv, edit: impl FnOnce(RawDiv) -> RawDiv) {
   // The slot holds only Discord's own `Div`, smaller than `RawDiv` (0x88 of
   // 0x100 bytes on 2498): moving a whole `RawDiv` overwrites the caller's
   // locals past it.
   let Some(size) = gpui::layout().map(|layout| layout.div.size) else {
      return;
   };
   let mut div = RawDiv::zeroed();
   // SAFETY: `slot` holds a `size`-byte div, which `size` fits in `RawDiv`
   // (checked by `sigs`), moved out here and the edited one moved back.
   unsafe { ptr::copy_nonoverlapping(slot.cast::<u8>(), div.as_mut_ptr(), size) };
   let div = edit(div);
   // SAFETY: as above, writing only the slot's own `size` bytes.
   unsafe { ptr::copy_nonoverlapping(div.as_ptr(), slot.cast::<u8>(), size) };
}

/// Each plugin button in a cell spaced from what it follows, with the cell's
/// width in rems: Discord's own select over its rows, or a button like the
/// chat bar's.
fn cells() -> Vec<(RawDiv, f32)> {
   let buttons = lock(&BUTTONS);
   buttons
      .iter()
      .filter_map(|entry| {
         let mut element = if entry.menu.is_empty() {
            buttons::element(&entry.button)
         } else {
            let labels: Vec<&str> = entry.menu.iter().map(|row| row.label.as_str()).collect();
            let chosen = entry.menu.iter().position(|row| row.on);
            let id = format!("sunbird-gif-{}", entry.button.id);
            gpui::native_select(&id, &labels, chosen, &raw const SELECT_VTBL, entry.button.id)
         }?;
         let mut cell = raw_div()?;
         let select = !entry.menu.is_empty();
         style_div(&mut cell, |s| {
            s.length(s.at.padding[3], gpui_rems(GAP_REMS));
            s.float(s.at.flex_shrink, 0.0);
            if select {
               s.length(s.at.size[0], gpui_rems(SELECT_REMS + GAP_REMS));
            }
         });
         let rems = GAP_REMS + if select { SELECT_REMS } else { buttons::ICON_REMS };
         push_any(&mut cell, &mut element).then_some((cell, rems))
      })
      .collect()
}

static SELECT_VTBL: RcFnVtbl = RcFnVtbl::for_u64(select_changed as *const c_void);

/// A native `Select`'s `on_change(&self, &value, window, app)`, its value the
/// picked row's index and its action id the button's.
unsafe fn select_changed(
   self_ptr: *const u64,
   value: *const gpui::SharedString,
   _window: *mut c_void,
   _app: *mut c_void,
) {
   if self_ptr.is_null() || value.is_null() {
      return;
   }
   let _ = panic::catch_unwind(|| {
      // SAFETY: `self_ptr` points to `RcInner.action_id`, and `value` is the
      // `SharedString` Discord lends for this call.
      let (id, value) = unsafe { (*self_ptr, gpui::shared_str(value)) };
      let Some(row) = value.and_then(|at| at.parse::<usize>().ok()) else {
         return;
      };
      let mut buttons = lock(&BUTTONS);
      let Some(entry) = buttons.iter_mut().find(|entry| entry.button.id == id) else {
         return;
      };
      let Some(tag) = entry.menu.get(row).map(|picked| picked.tag) else {
         return;
      };
      // Drawn at once, before the plugin answers with its own update.
      for (at, option) in entry.menu.iter_mut().enumerate() {
         option.on = at == row;
      }
      drop(buttons);
      // The plugin runs off Discord's UI thread.
      let _ = std::thread::Builder::new()
         .name("sunbird-gif-menu".into())
         .spawn(move || phoenix_runtime::wasm::imports::menu_toggled(id, tag, true));
      accessories::invalidate_discord_windows();
   });
}
