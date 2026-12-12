//! Phoenix's four const color tables, one per base theme, and the writable
//! copies Sunbird points them at.
//!
//! Every theme lookup reads a table through a 4-word pointer table, the theme
//! cell's template and, on iOS, a second pointer table over the same colors.
//! Repointing those words at leaked heap copies makes every later read see
//! what Sunbird writes there. The words are found by
//! [`phoenix_sigs::locate::mobile_theme`] and checked against what they hold
//! at rest before anything is written.

use std::{
   fmt,
   mem::size_of,
   ptr::NonNull,
};

use phoenix_hook::image::Image;
use phoenix_sigs::locate::mobile_theme::{
   self,
   BASES,
   ColorTables,
   SLOT,
};
use phoenix_themes::mobile::{
   Mismatch,
   Rgba,
   SlotMap,
};

/// Why theming is off on this build, shown on the Themes page.
#[derive(Clone, Debug)]
pub enum Off {
   /// The locator found no color tables.
   NotFound(String),
   /// The tables are there, but the slot list Sunbird ships does not fit them.
   Mismatch(String),
   /// The pointer words did not hold the tables, or could not be written.
   Swap(String),
}

impl fmt::Display for Off {
   fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
      match self {
         Self::NotFound(why) => write!(f, "this Discord build's colors were not found ({why})"),
         Self::Mismatch(why) => {
            write!(
               f,
               "Kittycord's color list does not match this Discord build ({why})"
            )
         },
         Self::Swap(why) => {
            write!(
               f,
               "this Discord build's colors could not be replaced ({why})"
            )
         },
      }
   }
}

/// A leaked copy of one base's table that the guest reads from once the
/// pointer words are swapped. It is never freed, so its address stays valid
/// for every reader.
#[derive(Clone, Copy)]
struct Buffer(NonNull<Rgba>);

// SAFETY: the buffer is leaked and lives for the process. Writes happen only
// before the swap or on the guest thread, so no two overlap. Another thread
// that resolves a color during a write can read a mix of two themes, which
// only misdraws: every bit pattern is a valid `f32`.
unsafe impl Send for Buffer {}
// SAFETY: as above.
unsafe impl Sync for Buffer {}

/// The located tables, the slot list checked against them, and the copies.
pub struct Tables {
   pub map: SlotMap,
   found:   ColorTables,
   slots:   usize,
   buffers: [Buffer; BASES],
   /// The theme cell's thread-local getter, as the `LocalKey` holds it.
   getter:  usize,
}

/// What the guest thread's theme cell holds now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
   /// The base theme its key names, an index into the tables.
   pub base:   u8,
   /// 0 when `colors` is a base's table, otherwise a table derived from one
   /// (non-default saturation or contrast).
   pub tag:    usize,
   /// The table it resolved to.
   pub colors: usize,
}

impl Tables {
   /// Finds the tables in `image`, checks the shipped slot list against them
   /// and copies them. Nothing in `image` is written yet.
   pub fn find(image: &'static Image<'static>) -> Result<Self, Off> {
      let found = crate::located::get("color_tables", image, false, mobile_theme::color_tables)
         .map_err(Off::NotFound)?;
      if found.size == 0 || found.size % SLOT != 0 {
         return Err(Off::NotFound(format!("a table of {:#x} bytes", found.size)));
      }
      let slots = found.size / SLOT;
      let stock = found
         .table
         .blobs
         .map(|blob| read_table(image, blob, slots).ok_or(blob));
      let stock = match stock {
         [Ok(a), Ok(b), Ok(c), Ok(d)] => [a, b, c, d],
         _ => {
            return Err(Off::NotFound("a color table is not mapped".to_owned()));
         },
      };
      let map = SlotMap::validate(slots, &found.names, [
         &stock[0][..],
         &stock[1][..],
         &stock[2][..],
         &stock[3][..],
      ])
      .map_err(|err: Mismatch| Off::Mismatch(err.to_string()))?;
      let getter = image
         .read_usize(found.cell.key)
         .filter(|&getter| getter == found.cell.getter && getter != 0)
         .ok_or_else(|| Off::NotFound(format!("the theme cell at {:#x}", found.cell.key)))?;
      let buffers =
         stock.map(|table| Buffer(NonNull::from(Box::leak(table.into_boxed_slice())).cast()));
      Ok(Self {
         map,
         found,
         slots,
         buffers,
         getter,
      })
   }

   /// Points every reader of the const tables at the copies, in one batch.
   /// Each word must still hold what the locator saw, or nothing is written.
   pub fn swap(&self, image: &'static Image<'static>) -> Result<(), Off> {
      let word = size_of::<usize>();
      let bufs = self.buffers.map(|buffer| buffer.0.as_ptr() as usize);
      let mut writes = Vec::new();
      let mut expect = Vec::new();
      for table in std::iter::once(&self.found.table).chain(&self.found.mirrors) {
         for (base, (&blob, &buffer)) in table.blobs.iter().zip(&bufs).enumerate() {
            let slot = word
               .checked_mul(base)
               .and_then(|offset| table.at.checked_add(offset))
               .ok_or_else(|| Off::Swap(format!("pointer table {:#x}", table.at)))?;
            writes.push((slot, buffer));
            expect.push((slot, blob));
         }
      }
      let template = self.found.template;
      let (Some(&blob), Some(&buffer)) = (
         self.found.table.blobs.get(template.base),
         bufs.get(template.base),
      ) else {
         return Err(Off::Swap(format!("template base {}", template.base)));
      };
      writes.push((template.slot, buffer));
      expect.push((template.slot, blob));
      for &(slot, blob) in &expect {
         let held = image.read_usize(slot);
         if held != Some(blob) || slot % word != 0 {
            return Err(Off::Swap(format!(
               "{slot:#x} holds {held:x?}, not {blob:#x}"
            )));
         }
      }
      // SAFETY: each slot is a pointer-aligned word in this image that held a
      // pointer to a const color table of `size` bytes, checked just above,
      // and readers only dereference it as such a table, which each buffer is.
      let previous =
         unsafe { image.swap_words(&writes) }.map_err(|err| Off::Swap(err.to_string()))?;
      if previous != expect.iter().map(|&(_, blob)| blob).collect::<Vec<_>>() {
         log::warn!("themes: a color pointer changed while it was swapped");
      }
      Ok(())
   }

   /// Copies `tables` into the buffers the guest reads.
   ///
   /// # Safety
   ///
   /// Runs before the swap, or on the guest thread between its dispatches, so
   /// no two writes overlap. Another thread resolving a color meanwhile can
   /// read a mix of two themes, which only misdraws, since every bit pattern
   /// is a valid `f32`.
   pub unsafe fn write(&self, tables: &[Vec<Rgba>; BASES]) {
      for (buffer, table) in self.buffers.iter().zip(tables) {
         let len = table.len().min(self.slots);
         // SAFETY: the buffer holds `slots` slots and `len` is at most that,
         // and the caller keeps writes from overlapping.
         unsafe {
            std::ptr::copy_nonoverlapping(table.as_ptr(), buffer.0.as_ptr(), len);
         }
      }
   }

   /// What the buffer for `base` holds now.
   pub fn read(&self, base: usize) -> Vec<Rgba> {
      self.buffers.get(base).map_or_else(Vec::new, |buffer| {
         // SAFETY: the buffer holds `slots` initialized slots for the
         // process's lifetime, and the guest thread, the only caller, does
         // not write it meanwhile.
         unsafe { std::slice::from_raw_parts(buffer.0.as_ptr(), self.slots).to_vec() }
      })
   }

   /// Copies the buffer for `from` over the other three.
   ///
   /// # Safety
   ///
   /// As [`Self::write`].
   pub unsafe fn copy_over(&self, from: usize) {
      let Some(source) = self.buffers.get(from) else {
         return;
      };
      for (base, buffer) in self.buffers.iter().enumerate() {
         if base != from {
            // SAFETY: distinct buffers of `slots` slots each, and the caller
            // keeps writes from overlapping.
            unsafe {
               std::ptr::copy_nonoverlapping(source.0.as_ptr(), buffer.0.as_ptr(), self.slots);
            }
         }
      }
   }

   /// The calling thread's theme cell, `None` while the thread is being torn
   /// down.
   ///
   /// # Safety
   ///
   /// Runs on the guest thread, so the cell is the guest's own, and only
   /// while no guest code runs on it or the guest is paused in a host call.
   pub unsafe fn cell(&self) -> Option<Cell> {
      // SAFETY: `getter` is the word the `LocalKey` held, checked against the
      // locator's, and is the key's accessor. Given no initial value it
      // returns the thread's slot, creating it with its default on the first
      // call, and null only during the thread's teardown. It is a Rust
      // function of one pointer to one pointer, which arm64 and armv7 pass in
      // the first register as the C ABI does.
      let getter = unsafe {
         std::mem::transmute::<usize, unsafe extern "C" fn(*mut u8) -> *mut u8>(self.getter)
      };
      // SAFETY: as above, on the thread whose cell it is.
      let at = unsafe { getter(std::ptr::null_mut()) };
      if at.is_null() {
         return None;
      }
      let layout = self.found.cell;
      // SAFETY: `at` is the live thread-local cell of the locator's layout,
      // whose base byte, tag word and table pointer sit at these offsets.
      unsafe {
         Some(Cell {
            base:   at.add(layout.base).read(),
            tag:    at.add(layout.tag).cast::<usize>().read_unaligned(),
            colors: at.add(layout.colors).cast::<usize>().read_unaligned(),
         })
      }
   }

   /// Whether `pointer` is one of the const tables, so whoever holds it has
   /// not seen the swap.
   pub fn is_stock(&self, pointer: usize) -> bool {
      std::iter::once(&self.found.table)
         .chain(&self.found.mirrors)
         .any(|table| table.blobs.contains(&pointer))
   }

   pub const fn slots(&self) -> usize {
      self.slots
   }
}

/// One const table as `f32` slots, read from the image's own bytes.
fn read_table(image: &Image<'_>, at: usize, slots: usize) -> Option<Vec<Rgba>> {
   let bytes = image.read(at, slots.checked_mul(SLOT)?)?;
   let (slots, _) = bytes.as_chunks::<SLOT>();
   Some(
      slots
         .iter()
         .map(|slot| {
            let mut rgba = [0.0; 4];
            for (channel, bytes) in rgba.iter_mut().zip(slot.as_chunks::<4>().0) {
               *channel = f32::from_le_bytes(*bytes);
            }
            rgba
         })
         .collect(),
   )
}
