//! Pictures in place of a collapsed server folder's icons. The detour has
//! Discord draw the tile with no servers, which also drops the voice badge,
//! then pushes one image layer. Until a link loads, the layer keeps the image
//! it drew last, or the first server's icon.

use std::{
   ffi::c_void,
   panic::{
      self,
      AssertUnwindSafe,
   },
   sync::{
      Arc,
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
use phoenix_sigs::{
   index::Isa,
   locate::folder_icon::{
      FIELDS,
      FOLDER,
      FolderId,
      ID_BYTES,
      IdLayout,
      LAYER_BYTES,
      MASK_SIZES,
      SOURCE_BYTES,
   },
};

use crate::server_list;

/// The tile's mask rounds the picture.
const TILE: u16 = 48;

// Each is over 16 bytes, so every C ABI returns it through a hidden slot as
// Discord does. Linux x86-64 keeps a mask 8 past a 16-byte boundary, so none
// is aligned past 8.
#[repr(C, align(8))]
struct Mask<const N: usize>([u8; N]);

#[repr(C, align(8))]
struct Source([u8; SOURCE_BYTES]);

#[repr(C, align(8))]
struct Layer {
   source: Source,
   fields: [u8; LAYER_BYTES - SOURCE_BYTES],
}

#[repr(C, align(8))]
struct Id([u8; ID_BYTES]);

// `FolderGrid::check` accepts a grid only for buffers of these sizes.
const _: () = assert!(
   size_of::<Mask<{ MASK_SIZES[0] }>>() == MASK_SIZES[0]
      && size_of::<Mask<{ MASK_SIZES[1] }>>() == MASK_SIZES[1]
      && size_of::<Source>() == SOURCE_BYTES
      && size_of::<Layer>() == LAYER_BYTES
      && size_of::<Id>() == ID_BYTES
);

/// Win64 passes the slide in the stack slot after the badge, so it sits
/// there. Hooked plainly, since `crate::hook_sret` would take `cx` in `x7`.
type GridFn<const N: usize> = unsafe extern "C" fn(
   *const u8,
   *const u8,
   *const usize,
   usize,
   *const u8,
   f32,
   usize,
   usize,
   *mut c_void,
) -> Mask<N>;
/// [`GridFn`] where the grid takes the badge's element id as a `&str` before
/// `cx`.
type NamedGridFn<const N: usize> = unsafe extern "C" fn(
   *const u8,
   *const u8,
   *const usize,
   usize,
   *const u8,
   f32,
   usize,
   usize,
   *const u8,
   usize,
   *mut c_void,
) -> Mask<N>;
type LayerFn<const N: usize> = unsafe extern "C" fn(*mut Mask<N>, *mut Layer) -> Mask<N>;
type SourceFn = unsafe extern "C" fn(*const u8, usize) -> Source;
type FolderIdFn = unsafe extern "C" fn(*const u8, usize, u64) -> Id;

/// Picture id, folder `ElementId` key and URL, oldest first. A folder shows
/// its latest.
static ICONS: RwLock<Vec<(u64, u64, Arc<str>)>> = RwLock::new(Vec::new());
/// Read before every grid draws.
static ANY: AtomicBool = AtomicBool::new(false);
static HOOKED: OnceLock<Hooked> = OnceLock::new();

/// `original` and `layer` are a [`GridFn`] (or [`NamedGridFn`] for
/// [`grid_named`]) and a [`LayerFn`] for the mask size whose detour is hooked.
struct Hooked {
   original:  usize,
   layer:     usize,
   source:    SourceFn,
   /// `None` where the folder builds its id in place, keyed by the folder id.
   folder_id: Option<FolderIdFn>,
   id:        IdLayout,
   image:     u16,
   /// Where the layer's fields start past its source.
   gap:       usize,
}

/// Runs before `server_list` hooks the entry the locator reads.
pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   let found = crate::located::FOLDER_GRID.get(ix).and_then(|found| {
      let id = found.check(Isa::HOST, || Ok(crate::located::SCALE_FADE.get(ix)?.layout))?;
      Ok((found, id))
   });
   let (found, id) = match found {
      Ok(found) => found,
      Err(err) => {
         log::warn!("folder icons: {err}, no folder pictures");
         return;
      },
   };
   let size = MASK_SIZES.iter().position(|&size| size == found.mask_size);
   let detour = match (size, found.takes_name) {
      (Some(0), false) => grid::<{ MASK_SIZES[0] }> as *const () as usize,
      (Some(1), false) => grid::<{ MASK_SIZES[1] }> as *const () as usize,
      (Some(0), true) => grid_named::<{ MASK_SIZES[0] }> as *const () as usize,
      (Some(1), true) => grid_named::<{ MASK_SIZES[1] }> as *const () as usize,
      _ => {
         log::warn!(
            "folder icons: no buffer for a {:#x} byte mask",
            found.mask_size
         );
         return;
      },
   };
   // SAFETY: the locator found these with these signatures on this build,
   // and `check` matched the sizes they return by value.
   let (source, folder_id) = unsafe {
      (
         std::mem::transmute::<usize, SourceFn>(found.source),
         match found.folder_id {
            FolderId::Ctor(ctor) => Some(std::mem::transmute::<usize, FolderIdFn>(ctor)),
            FolderId::Inline => None,
         },
      )
   };
   // SAFETY: runs before Discord's threads, and `grid` has the grid's native
   // ABI.
   let Some(original) =
      (unsafe { crate::hook::<usize>(image, found.grid, detour, "folder icons") })
   else {
      return;
   };
   let _ = HOOKED.set(Hooked {
      original,
      layer: found.layer,
      source,
      folder_id,
      id,
      image: found.layout.image,
      gap: found.layout.fields - SOURCE_BYTES,
   });
   log::info!("folder icons: hooked the folder grid @ {:#x}", found.grid);
}

/// False when the grid is not hooked.
pub fn set(id: u64, folder: u64, url: &str) -> bool {
   let Some(key) = HOOKED.get().and_then(|hooked| hooked.key(folder)) else {
      return false;
   };
   let mut icons = ICONS.write().unwrap_or_else(PoisonError::into_inner);
   icons.retain(|&(held, ..)| held != id);
   icons.push((id, key, url.into()));
   ANY.store(true, Ordering::Release);
   drop(icons);
   server_list::invalidate();
   true
}

pub fn remove(id: u64) {
   let mut icons = ICONS.write().unwrap_or_else(PoisonError::into_inner);
   let before = icons.len();
   icons.retain(|&(held, ..)| held != id);
   if icons.len() != before {
      ANY.store(!icons.is_empty(), Ordering::Release);
      drop(icons);
      server_list::invalidate();
   }
}

impl Hooked {
   /// The key in folder `folder`'s `ElementId`.
   fn key(&self, folder: u64) -> Option<u64> {
      let Some(folder_id) = self.folder_id else {
         return Some(folder);
      };
      // SAFETY: `folder_id` builds an `ElementId` named by `FOLDER`, a static,
      // into a slot larger than any `ElementId`.
      let id = unsafe { folder_id(FOLDER.as_ptr(), FOLDER.len(), folder) };
      let at = &self.id;
      if *id.0.get(at.tag_at)? != at.tag {
         return None;
      }
      let key = id.0.get(at.key_at..at.key_at + 8)?;
      Some(u64::from_ne_bytes(key.try_into().ok()?))
   }

   fn picked(&self, id: *const u8, slide: f32) -> Option<(Arc<str>, Layer)> {
      let at = &self.id;
      // SAFETY: Discord hands the folder's live `ElementId`, inside which the
      // located tag and key sit.
      if unsafe { id.add(at.tag_at).read() } != at.tag {
         return None;
      }
      // SAFETY: as above, the tag naming the variant with the key.
      let key = unsafe { id.add(at.key_at).cast::<u64>().read_unaligned() };
      let url = ICONS
         .read()
         .unwrap_or_else(PoisonError::into_inner)
         .iter()
         .rev()
         .find(|&&(_, held, _)| held == key)
         .map(|(.., url)| Arc::clone(url))?;
      Some((url, layer(self.image, self.gap, slide)))
   }
}

/// Discord leaves the `gap` bytes before the fields zero.
fn layer(image: u16, gap: usize, slide: f32) -> Layer {
   #[expect(
      clippy::cast_possible_truncation,
      clippy::cast_sign_loss,
      reason = "saturates at 0 and u16::MAX like the grid's own rounding"
   )]
   let slide = slide.round() as u16;
   let mut layer = Layer {
      source: Source([0; SOURCE_BYTES]),
      fields: [0; LAYER_BYTES - SOURCE_BYTES],
   };
   // Kind, four corner radii, x and y, width and height.
   let fields: [u16; FIELDS] = [image, 0, 0, 0, 0, 0, slide, TILE, TILE];
   let after = layer.fields.get_mut(gap..).unwrap_or_default();
   for (into, field) in after.as_chunks_mut().0.iter_mut().zip(fields) {
      *into = field.to_ne_bytes();
   }
   layer
}

/// Calls Discord's grid once either way, since nothing located could drop a
/// second mask.
unsafe extern "C" fn grid<const N: usize>(
   id: *const u8,
   color: *const u8,
   guilds: *const usize,
   count: usize,
   badge: *const u8,
   slide: f32,
   a5: usize,
   a6: usize,
   cx: *mut c_void,
) -> Mask<N> {
   // The jump is written just before `HOOKED` is set, all before Discord
   // runs.
   let hooked = HOOKED.wait();
   // SAFETY: `install` hooked this detour for a grid without the name.
   let original = unsafe { std::mem::transmute::<usize, GridFn<N>>(hooked.original) };
   draw(hooked, id, slide, count, |count| {
      // SAFETY: the trampoline runs the grid with Discord's own arguments,
      // the server count aside.
      unsafe { original(id, color, guilds, count, badge, slide, a5, a6, cx) }
   })
}

/// [`grid`] for grids taking the badge's element id.
unsafe extern "C" fn grid_named<const N: usize>(
   id: *const u8,
   color: *const u8,
   guilds: *const usize,
   count: usize,
   badge: *const u8,
   slide: f32,
   a5: usize,
   a6: usize,
   name: *const u8,
   name_len: usize,
   cx: *mut c_void,
) -> Mask<N> {
   let hooked = HOOKED.wait();
   // SAFETY: `install` hooked this detour for a grid taking the name.
   let original = unsafe { std::mem::transmute::<usize, NamedGridFn<N>>(hooked.original) };
   draw(hooked, id, slide, count, |count| {
      // SAFETY: as in `grid`.
      unsafe {
         original(
            id, color, guilds, count, badge, slide, a5, a6, name, name_len, cx,
         )
      }
   })
}

/// Draws the folder through `original` with its servers, or with none and
/// the picked image pushed on top.
fn draw<const N: usize>(
   hooked: &Hooked,
   id: *const u8,
   slide: f32,
   count: usize,
   original: impl Fn(usize) -> Mask<N>,
) -> Mask<N> {
   // SAFETY: `install` hooked the instantiation for the located mask size.
   let push = unsafe { std::mem::transmute::<usize, LayerFn<N>>(hooked.layer) };
   let picked = if ANY.load(Ordering::Acquire) && !id.is_null() {
      panic::catch_unwind(AssertUnwindSafe(|| hooked.picked(id, slide)))
         .ok()
         .flatten()
   } else {
      None
   };
   let Some((url, mut layer)) = picked else {
      return original(count);
   };
   let mut mask = original(0);
   // SAFETY: `url` is live UTF-8 for the call, and the source copies it.
   layer.source = unsafe { (hooked.source)(url.as_ptr(), url.len()) };
   // SAFETY: `mask` is the grid's own, `layer` holds a source and the fields
   // the push reads at their located offsets, and the push moves both out of
   // these buffers, which are not touched again.
   unsafe { push(&raw mut mask, &raw mut layer) }
}
