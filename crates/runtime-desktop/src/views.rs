//! `phoenix.ui.patchView`: plugin rows drawn around a GPUI view Discord
//! renders, found by its Rust type name ([`phoenix_sigs::locate::views`]).
//!
//! Each view renders through a cached-view closure whose entry writes the
//! finished `AnyElement` to its return slot. The entries a patch names are
//! hooked on first use, one detour each from a fixed pool, and the detour
//! wraps the element the original wrote: `[before, view, after]` in a column.

use std::{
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
         AtomicU64,
         AtomicUsize,
         Ordering,
      },
   },
};

use phoenix_sigs::locate::views::ViewEntry;

use crate::gpui::{
   self,
   Piece,
   RawAnyElement,
};

type RenderFn = unsafe extern "C" fn(*mut RawAnyElement, usize, usize, usize) -> *mut RawAnyElement;

/// One plugin's rows around the views a name matched.
struct Patch {
   id:      u64,
   plugin:  String,
   entries: Vec<usize>,
   before:  Vec<Piece>,
   after:   Vec<Piece>,
   hidden:  bool,
}

/// What a plugin draws around a view.
pub struct Spec {
   pub before: Vec<Piece>,
   pub after:  Vec<Piece>,
   pub hidden: bool,
}

static FOUND: OnceLock<Vec<ViewEntry>> = OnceLock::new();
static PATCHES: Mutex<Vec<Patch>> = Mutex::new(Vec::new());
static NEXT: AtomicU64 = AtomicU64::new(1);

/// The views of this build, from `prepare`.
pub fn install(ix: &crate::located::LazyIndex<'_>) {
   match crate::located::VIEWS.get(ix) {
      Ok(found) => {
         log::info!("views: {} named render entries", found.entries.len());
         let _ = FOUND.set(found.entries);
      },
      Err(err) => log::warn!("views: {err}, phoenix.ui.patchView stays off"),
   }
}

/// The render entries of the views `name` names: a full type path, or the
/// path's last segments when they name one type.
fn entries(name: &str) -> Result<Vec<usize>, String> {
   let found = FOUND.get().ok_or("views were not located on this build")?;
   let exact = found
      .iter()
      .filter(|entry| entry.name == name)
      .collect::<Vec<_>>();
   let matched = if exact.is_empty() {
      let suffix = format!("::{name}");
      found
         .iter()
         .filter(|entry| entry.name.ends_with(&suffix))
         .collect::<Vec<_>>()
   } else {
      exact
   };
   let mut types = matched
      .iter()
      .map(|entry| entry.name.as_str())
      .collect::<Vec<_>>();
   types.sort_unstable();
   types.dedup();
   match types.as_slice() {
      [] => Err(format!("no view named {name}")),
      [_] => Ok(matched.iter().map(|entry| entry.render).collect()),
      several => {
         Err(format!(
            "{name} names {} views: {}",
            several.len(),
            several.join(", ")
         ))
      },
   }
}

/// Draws `spec` around the views `name` names and returns the patch's id.
pub fn add(plugin: &str, name: &str, spec: Spec) -> Result<u64, String> {
   let entries = entries(name)?;
   for &entry in &entries {
      hook(entry)?;
   }
   let id = NEXT.fetch_add(1, Ordering::Relaxed);
   let affected = entries.clone();
   PATCHES
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .push(Patch {
         id,
         plugin: plugin.to_owned(),
         entries,
         before: spec.before,
         after: spec.after,
         hidden: spec.hidden,
      });
   invalidate(&affected);
   Ok(id)
}

/// Replaces patch `id`'s rows.
pub fn update(id: u64, spec: Spec) {
   let mut patches = PATCHES.lock().unwrap_or_else(PoisonError::into_inner);
   if let Some(patch) = patches.iter_mut().find(|patch| patch.id == id) {
      patch.before = spec.before;
      patch.after = spec.after;
      patch.hidden = spec.hidden;
      let affected = patch.entries.clone();
      drop(patches);
      invalidate(&affected);
   }
}

/// Removes patch `id`, or every patch of `plugin`. The hooks stay, drawing
/// nothing.
pub fn remove(id: Option<u64>, plugin: &str) {
   let mut patches = PATCHES.lock().unwrap_or_else(PoisonError::into_inner);
   let mut affected = Vec::new();
   patches.retain(|patch| {
      let remove = id.map_or_else(|| patch.plugin == plugin, |id| patch.id == id);
      if remove {
         affected.extend_from_slice(&patch.entries);
      }
      !remove
   });
   drop(patches);
   if !affected.is_empty() {
      affected.sort_unstable();
      affected.dedup();
      invalidate(&affected);
   }
}

fn invalidate(entries: &[usize]) {
   #[cfg(any(x86_desktop, target_os = "macos"))]
   for &entry in entries {
      crate::redraw::invalidate_or_fallback(&[crate::redraw::Target::View(entry)]);
   }
   #[cfg(not(any(x86_desktop, target_os = "macos")))]
   {
      let _ = entries;
      crate::modal::force_redraw();
   }
}

/// Each hooked entry's slot in [`DETOURS`]: the entry, and its original.
/// ponytail: a fixed pool, so at most `DETOURS.len()` distinct views; grow the
/// list if plugins hit it.
static SLOTS: [(AtomicUsize, AtomicUsize); DETOURS.len()] =
   [const { (AtomicUsize::new(0), AtomicUsize::new(0)) }; DETOURS.len()];
static HOOKING: Mutex<()> = Mutex::new(());

macro_rules! detours {
   ($($slot:literal)*) => {
      const DETOURS: [RenderFn; [$($slot),*].len()] = [$(detour::<$slot>),*];
   };
}
detours!(0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31);

/// Hooks render entry `entry`, once. A hook goes in while Discord runs, as
/// `phoenix.native.hook` does.
fn hook(entry: usize) -> Result<(), String> {
   let _held = HOOKING.lock().unwrap_or_else(PoisonError::into_inner);
   if SLOTS
      .iter()
      .any(|(hooked, _)| hooked.load(Ordering::Acquire) == entry)
   {
      return Ok(());
   }
   let slot = SLOTS
      .iter()
      .position(|(hooked, _)| hooked.load(Ordering::Acquire) == 0)
      .ok_or("every view hook is taken")?;
   let image = &phoenix_runtime::state()
      .ok_or("Kittycord has not started")?
      .image;
   // SAFETY: `entry` is a render entry `sigs` decoded, with `RenderFn`'s
   // signature, and the detour forwards every argument to the original.
   let orig = unsafe { image.hook_entry(entry, DETOURS[slot] as usize) }
      .map_err(|err| format!("hooking {entry:#x}: {err}"))?;
   SLOTS[slot].1.store(orig, Ordering::Release);
   SLOTS[slot].0.store(entry, Ordering::Release);
   Ok(())
}

unsafe extern "C" fn detour<const SLOT: usize>(
   out: *mut RawAnyElement,
   closure: usize,
   window: usize,
   cx: usize,
) -> *mut RawAnyElement {
   let (entry, orig) = &SLOTS[SLOT];
   // SAFETY: the hook stored the original before routing calls here, and it
   // takes the render's arguments unchanged.
   let ret = unsafe {
      std::mem::transmute::<usize, RenderFn>(orig.load(Ordering::Acquire))(out, closure, window, cx)
   };
   let entry = entry.load(Ordering::Acquire);
   #[cfg(any(x86_desktop, target_os = "macos"))]
   if entry != 0 {
      // SAFETY: the cached-view closure receives the live Window on GPUI's UI thread.
      unsafe {
         crate::redraw::capture(
            crate::redraw::Target::View(entry),
            ptr::with_exposed_provenance_mut(window),
         );
      }
   }
   let _ = panic::catch_unwind(AssertUnwindSafe(|| wrap(entry, out)));
   ret
}

/// Draws the rows of render entry `entry`'s patches into the element it wrote
/// to `out`: into the view's own root when that is a `Div`, which keeps its
/// place and size, else around it in a column.
fn wrap(entry: usize, out: *mut RawAnyElement) {
   let (mut before, mut after, mut hidden, mut any) = (Vec::new(), Vec::new(), false, false);
   for patch in PATCHES
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .iter()
      .filter(|patch| patch.entries.contains(&entry))
   {
      before.extend(patch.before.iter().cloned());
      after.extend(patch.after.iter().cloned());
      hidden |= patch.hidden;
      any = true;
   }
   if !any {
      return;
   }
   let (Some(before), Some(after)) = (row(&before), row(&after)) else {
      return;
   };
   // SAFETY: `out` holds the element the render entry just wrote.
   if let Some(root) = unsafe { root_div(out) } {
      // SAFETY: `root` is the live `Div` behind that element.
      unsafe { fill(root, before, after, hidden) };
      return;
   }
   let Some(mut column) = gpui::v_stack(0.0) else {
      return;
   };
   for mut row in before {
      gpui::push_any(&mut column, &mut row);
   }
   // SAFETY: the original wrote a whole `AnyElement` to `out`, which moves
   // into the column and comes back as the column's element.
   let mut view = unsafe { ptr::read(out) };
   if hidden {
      view = hide(view);
   }
   if !gpui::push_any(&mut column, &mut view) {
      // SAFETY: the view was not moved; it goes back where it came from.
      unsafe { ptr::write(out, view) };
      return;
   }
   for mut row in after {
      gpui::push_any(&mut column, &mut row);
   }
   gpui::write_any(column, out);
}

/// `pieces` as a row element, none for no pieces, `None` when a row cannot be
/// built.
fn row(pieces: &[Piece]) -> Option<Vec<RawAnyElement>> {
   if pieces.is_empty() {
      return Some(Vec::new());
   }
   let mut row = gpui::h_row(4.0, false)?;
   if !gpui::append_pieces((&raw mut row).cast(), pieces, 0.0) {
      return None;
   }
   Some(vec![gpui::div_any(row)?])
}

/// `element` inside a `display: none` holder, so it lays out at no size.
fn hide(mut element: RawAnyElement) -> RawAnyElement {
   let Some(mut holder) = gpui::raw_div() else {
      return element;
   };
   gpui::style_div(&mut holder, |s| s.set(s.at.display, gpui::DISPLAY_NONE));
   if !gpui::push_any(&mut holder, &mut element) {
      return element;
   }
   gpui::div_any(holder).unwrap_or(element)
}

/// What a `Div` element looks like: its element vtable, and where the `Div`
/// sits in the arena allocation the element points at. Read off a `Div` built
/// here, by where its `Interactivity` box lands.
fn div_shape() -> Option<(usize, usize)> {
   static SHAPE: OnceLock<Option<(usize, usize)>> = OnceLock::new();
   *SHAPE.get_or_init(|| {
      let layout = gpui::layout()?;
      let mut div = gpui::raw_div()?;
      // SAFETY: a `RawDiv` holds its `Box<Interactivity>` at the decoded
      // offset.
      let boxed = unsafe {
         div.as_mut_ptr()
            .add(layout.div.interactivity)
            .cast::<usize>()
            .read_unaligned()
      };
      let element = gpui::div_any(div)?;
      let [_, data, vtable, _] = words(&element);
      // SAFETY: `data` is the element's live arena allocation, which holds the
      // moved `Div` within a few of its own sizes.
      let at = (0..layout.div.size * 4 / 8).find(|word| unsafe {
         ptr::with_exposed_provenance::<usize>(data)
            .add(*word)
            .read_unaligned()
            == boxed
      })?;
      Some((vtable, (at * 8).checked_sub(layout.div.interactivity)?))
   })
}

/// An `AnyElement`'s words: arena, data, element vtable, and a zero.
const fn words(element: &RawAnyElement) -> [usize; 4] {
   // SAFETY: an `AnyElement` is four words.
   unsafe { ptr::from_ref(element).cast::<[usize; 4]>().read_unaligned() }
}

/// The `Div` behind the element at `out`, when it is one.
///
/// # Safety
///
/// `out` holds a live `AnyElement`.
unsafe fn root_div(out: *const RawAnyElement) -> Option<*mut u8> {
   let (vtable, offset) = div_shape()?;
   // SAFETY: the caller's guarantee.
   let [_, data, held, _] = words(unsafe { &*out });
   (held == vtable && data != 0)
      .then(|| ptr::with_exposed_provenance_mut::<u8>(data).wrapping_add(offset))
}

/// The elements of the children `SmallVec` at `children`, of two inline
/// elements: the elements, or a heap pointer and length, then the capacity,
/// which is the length while inline.
///
/// # Safety
///
/// `children` is a live `Div`'s children, no one else touches while the slice
/// lives.
#[expect(
   clippy::cast_ptr_alignment,
   reason = "a Div's children sit word-aligned in it"
)]
const unsafe fn items<'a>(children: *mut u8) -> &'a mut [RawAnyElement] {
   const INLINE: usize = 2;
   // SAFETY: the caller's `SmallVec`; the elements it holds are live.
   unsafe {
      let capacity = children.add(8 * 8).cast::<usize>().read_unaligned();
      if capacity <= INLINE {
         std::slice::from_raw_parts_mut(children.cast::<RawAnyElement>(), capacity)
      } else {
         let [heap, len] = children.cast::<[usize; 2]>().read_unaligned();
         std::slice::from_raw_parts_mut(
            ptr::with_exposed_provenance_mut::<RawAnyElement>(heap),
            len,
         )
      }
   }
}

/// The children of the `Div` at `div`, unless it is null.
///
/// # Safety
///
/// `div` is null or a live `Div` whose children no one changes while the
/// slice lives.
pub unsafe fn children<'a>(div: *mut u8) -> Option<&'a [RawAnyElement]> {
   let layout = gpui::layout()?;
   // SAFETY: the caller's live `Div`, at the decoded children offset.
   (!div.is_null()).then(|| &*unsafe { items(div.add(layout.div.children)) })
}

/// Which of `children` holds the `Div` at `div` in its arena allocation, where
/// a `Div` element keeps it: a `Stateful<Div>` is that `Div` and keeps it in
/// the same place. A `Div` a component renders is in an allocation of its own.
pub fn holding(children: &[RawAnyElement], div: *const u8) -> Option<usize> {
   let (_, offset) = div_shape()?;
   children
      .iter()
      .position(|child| words(child)[1].wrapping_add(offset) == div.addr())
}

/// Puts `before` first and `after` last among `root`'s children, the rest
/// hidden when `hidden`.
///
/// # Safety
///
/// `root` is a live `Div` no one else touches during the call.
pub unsafe fn fill(
   root: *mut u8,
   before: Vec<RawAnyElement>,
   after: Vec<RawAnyElement>,
   hidden: bool,
) {
   let Some(layout) = gpui::layout() else {
      return;
   };
   // SAFETY: the caller's guarantee, at the decoded children offset.
   let children = unsafe { root.add(layout.div.children) };
   // SAFETY: `children` is the `SmallVec` of the caller's `Div`.
   let items = || unsafe { items(children) };
   if hidden {
      for item in items() {
         // SAFETY: each element is moved out and its holder written back.
         unsafe { ptr::write(item, hide(ptr::read(item))) };
      }
   }
   let (existing, lead) = (items().len(), before.len());
   for mut element in before.into_iter().chain(after) {
      if !gpui::push_child(children.cast(), &mut element) {
         return;
      }
   }
   // `[view.., before.., after..]` to `[before.., view.., after..]`.
   items()[..existing + lead].rotate_right(lead);
}
