//! Desktop Phoenix's User Settings: Discord's own **Phoenix** page shown, and a
//! native **Sunbird Settings** category whose rows open Sunbird's GPUI pages.
//!
//! All patches are build-independent anchor lookups run from [`crate::prepare`]
//! before Discord's threads:
//! 1. `is_page_visible`'s range guard (`pages 9..=24`, `9..=25` on 2.0.101321)
//!    is lowered by one, so the last page (`Other -> Phoenix`) falls through to
//!    `return true` and shows with Discord's own label and content.
//! 2. The sidebar's entry push gets a **Sunbird Settings** category with native
//!    rows built by Log Out's constructor, inserted after Experience, and
//!    `host::section` (the one loader of the Privacy and Notifications pages'
//!    loading ids) draws [`gpui::render_sunbird_page`] instead of the active
//!    page while Sunbird is open.
//! 3. A Sunbird row selects page 24 (`Other -> Phoenix`) through Discord's page
//!    setter, which draws through `host::section` where 2.0.100825's Account
//!    pages draw through their own view. A click has no `HostState` to hand the
//!    setter, so the sidebar render it redraws, which Discord runs inside
//!    `HostState`'s update with its `Context`, calls it.
//! 4. Discord's page-changed handler closes Sunbird on every page change but
//!    that one, and the select every sidebar row's click runs with its page
//!    (the one already shown too) closes it first. Settings select Account each
//!    time they open, which closes Sunbird too.
//!
//! Sunbird never writes the page byte itself; only Discord's setter does. While
//! Sunbird is open, the sidebar's selected-page map answers no page during the
//! sidebar's render, so page 24's row deselects.
//!
//! A build where the sidebar's rows or the handler don't decode falls back to
//! taking page 24 over, relabeled `Sunbird` in place.

use std::{
   cell::Cell,
   ffi::{
      CStr,
      c_void,
   },
   ptr,
   sync::{
      OnceLock,
      atomic::{
         AtomicBool,
         AtomicU8,
         AtomicU16,
         AtomicUsize,
         Ordering,
      },
   },
};

use phoenix_hook::image::Image;
use phoenix_sigs::{
   Found,
   index::Isa,
   locate::{
      settings as locate,
      vec_push::VecPush,
   },
};

use crate::gpui::{
   self,
   RawAnyElement,
   RcFnVtbl,
   Scratch,
   SharedString,
   Tab,
   VecPusher,
};

/// The last flag-gated settings page, `Other -> Phoenix` (24 up to 2.0.100825,
/// 25 on 2.0.101321), which the fallback takes over.
static PHOENIX_PAGE: AtomicU8 = AtomicU8::new(0);

fn phoenix_page() -> u8 {
   PHOENIX_PAGE.load(Ordering::Acquire)
}

/// The largest sidebar entry and click closure Sunbird's row is built in.
const MAX_ENTRY: usize = 0x200;
const MAX_CLOSURE: usize = 0x40;

/// The Sunbird category's key and label in the sidebar.
const SECTION_KEY: &CStr = c"SUNBIRD_SETTINGS_SECTION";
const SECTION_TEXT: &CStr = c"Kittycord Settings";

/// `host::section`'s render shape.
type RenderFn = unsafe extern "C" fn(
   sret: *mut RawAnyElement,
   host_state: *mut c_void,
   host_data: *mut c_void,
   host_vtable: *const c_void,
   window: *mut c_void,
   cx: *mut c_void,
) -> *mut RawAnyElement;

/// `host::section` inlined into its profiler span's closure, the shape
/// [`locate::SectionArgs::Packed`] names.
type PackedRenderFn = unsafe extern "C" fn(
   sret: *mut RawAnyElement,
   span: u32,
   args: *const PackedArgs,
) -> *mut RawAnyElement;

#[repr(C)]
struct PackedArgs {
   host_state:  *mut c_void,
   host_data:   *mut c_void,
   host_vtable: *const c_void,
   window:      *mut c_void,
   cx:          *mut c_void,
}

#[derive(Clone, Copy)]
enum OrigSection {
   Direct(RenderFn),
   Packed(PackedRenderFn),
}

/// The settings sidebar render takes no host vtable, so `window` is the fourth
/// slot and `cx` is the fifth.
type SidebarFn = unsafe extern "C" fn(
   sret: *mut RawAnyElement,
   host_state: *mut c_void,
   host_data: *mut c_void,
   window: *mut c_void,
   cx: *mut c_void,
) -> *mut RawAnyElement;

const SIDEBAR_ARGS: usize = 5;

/// `fn(&mut HostState, &mut Context)`. Its result, if any, passes through.
type PageChangedFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> usize;

/// Discord's page setter, see [`locate::PageSelect::setter`].
type SetterFn = unsafe extern "C" fn(state: *mut c_void, page: u8, cx: *mut c_void);

/// A sidebar row's select, see [`locate::PageSelect::select`]. It reads three
/// arguments; the detour forwards a spare register too, and the page's whole
/// register.
type SelectFn = unsafe extern "C" fn(*mut c_void, usize, *mut c_void, usize) -> usize;

/// The sidebar's selected-page map, `fn(page) -> page`.
type SelectedFn = unsafe extern "C" fn(u8) -> u8;

/// The page-name function, `fn(page) -> Text`, see
/// [`locate::SettingsTitle::name`].
type NameFn = unsafe extern "C" fn(sret: *mut c_void, page: u8) -> *mut c_void;

/// Discord's translate, see [`locate::SettingsTitle::translate`].
pub type TranslateFn = unsafe extern "C" fn(
   sret: *mut c_void,
   key: *const u8,
   key_len: usize,
   hash: u64,
   default: *const Untranslated,
) -> *mut c_void;

/// The English text translate falls back to when no translation has the
/// key's hash, laid out as the page-name function builds it.
#[repr(C)]
pub struct Untranslated {
   pub text: *const u8,
   pub len:  usize,
   pub one:  usize,
   pub zero: usize,
}

/// The settings header's render on arm64, or 2.0.100825's title helper, see
/// [`locate::SettingsTitle::header`]. It reads up to four arguments, so the
/// detour forwards four, or the render gets whatever the detour left in `x3`.
type HeaderFn = unsafe extern "C" fn(*mut c_void, usize, usize, usize, usize) -> *mut c_void;

/// What names the active page in the pane's title while Sunbird is open.
struct Title {
   /// The page-name function.
   name:      NameFn,
   translate: TranslateFn,
}

/// Past every page byte.
const UNTITLED: u16 = 0x100;

/// Past every page id, which the sidebar only compares with its rows' pages.
const NO_PAGE: u8 = u8::MAX;

/// The sidebar's `bl` to the selected-page map where the map is too short to
/// hook and is called directly (macOS), swapped for `mov w0, #NO_PAGE` while
/// Sunbird is open.
struct SelectedCall {
   at:        usize,
   call:      u32,
   rewritten: AtomicBool,
}

impl SelectedCall {
   const UNSELECTED: u32 = 0x5280_0000 | ((NO_PAGE as u32) << 5);

   /// Runs on the GPUI thread, the only one that runs the sidebar render.
   fn show(&self, open: bool) {
      if self.rewritten.swap(open, Ordering::AcqRel) == open {
         return;
      }
      let Some(state) = phoenix_runtime::state() else {
         return;
      };
      let word = if open { Self::UNSELECTED } else { self.call };
      // SAFETY: one aligned instruction in the sidebar render, written on the
      // thread that runs it while that thread is outside the render.
      if let Err(err) = unsafe { state.image.write_code(self.at, &word.to_le_bytes()) } {
         log::warn!("desktop settings: selected-page call rewrite failed: {err}");
      }
   }
}

/// The sidebar's `fn(&mut Vec<Entry>, &mut Entry)`.
type PushFn = unsafe extern "C" fn(*mut c_void, *mut u8);

/// Log Out's row constructor, see [`locate::SidebarRows::row`].
type RowFn = unsafe extern "C" fn(
   out: *mut u8,
   id: *const u8,
   id_len: usize,
   label: *const SharedString,
   icon: u16,
   selected: bool,
   danger: bool,
   closure: *const u8,
) -> *mut u8;

/// What Sunbird's row is built from.
struct Rows {
   row:          RowFn,
   click_vtable: usize,
   click_offset: usize,
   icon:         u16,
   /// Sunbird's click with the layout of Log Out's closure, so Discord frees
   /// the box Log Out's constructor makes.
   click:        RcFnVtbl,
   group:        Option<Group>,
}

/// The category constructor takes a kind and an untranslated label descriptor.
#[repr(C)]
struct Heading {
   kind:     usize,
   key:      *const u8,
   key_len:  usize,
   text:     *const u8,
   text_len: usize,
   hash:     u64,
}

type HeadingFn = unsafe extern "C" fn(*mut u8, *const Heading) -> *mut u8;
static ORIG_HEADING: OnceLock<HeadingFn> = OnceLock::new();

thread_local! {
   // Category constructors run just before their entries are pushed.
   static AFTER_EXPERIENCE: Cell<bool> = const { Cell::new(false) };
   static NEXT_CATEGORY: Cell<*mut u8> = const { Cell::new(ptr::null_mut()) };
   // Set while Sunbird runs the page setter, whose page change keeps it open.
   static SELECTING: Cell<bool> = const { Cell::new(false) };
}

struct Group {
   heading:   HeadingFn,
   after:     usize,
   kind:      usize,
   separator: u32,
   icons:     [u16; 5],
   clicks:    [RcFnVtbl; 5],
   /// The inlined push and the `Vec`'s offset from the category entry, where
   /// the sidebar has no push to hook.
   inline:    Option<(VecPusher, isize)>,
}

pub fn has_sidebar_pages() -> bool {
   MODE.get() == Some(&Mode::Entry) && ROWS.get().is_some_and(|rows| rows.group.is_some())
}

/// How Sunbird reaches its page on this build.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
   /// Its own sidebar entry, with page 24 left to Discord.
   Entry,
   /// Page 24 relabeled and drawn by Sunbird.
   TakeOver,
}

static MODE: OnceLock<Mode> = OnceLock::new();
/// Whether the Sunbird entry was clicked since the last page change.
static OPEN: AtomicBool = AtomicBool::new(false);
static ORIG_SECTION: OnceLock<OrigSection> = OnceLock::new();
static ORIG_PUSH: OnceLock<PushFn> = OnceLock::new();
static ORIG_SIDEBAR: OnceLock<SidebarFn> = OnceLock::new();
static ORIG_SELECTED: OnceLock<SelectedFn> = OnceLock::new();
static TITLE: OnceLock<Title> = OnceLock::new();
static ORIG_HEADER: OnceLock<HeaderFn> = OnceLock::new();
/// The page the header is naming with Sunbird open, [`UNTITLED`] otherwise.
static TITLE_PAGE: AtomicU16 = AtomicU16::new(UNTITLED);
/// Set while the sidebar renders with Sunbird open.
static UNSELECT: AtomicBool = AtomicBool::new(false);
static SELECTED_CALL: OnceLock<SelectedCall> = OnceLock::new();
static ROWS: OnceLock<Rows> = OnceLock::new();
static ORIG_PAGE_CHANGED: OnceLock<PageChangedFn> = OnceLock::new();
static SETTER: OnceLock<SetterFn> = OnceLock::new();
static ORIG_SELECT: OnceLock<SelectFn> = OnceLock::new();
/// A Sunbird row was clicked and page 24 is still to be selected.
static PENDING: AtomicBool = AtomicBool::new(false);
static PAGE_OFFSET: AtomicUsize = AtomicUsize::new(0);
/// [`locate::SettingsTitle::state_arg`].
static HEADER_STATE_ARG: AtomicUsize = AtomicUsize::new(0);
/// [`locate::SettingsTitle::takes_page`].
static HEADER_TAKES_PAGE: AtomicBool = AtomicBool::new(false);

/// Whether [`install`] hooked the section render that draws Sunbird's page.
pub fn hooked() -> bool {
   ORIG_SECTION.get().is_some()
}

/// Shows page 24, hooks `host::section`, and adds the Sunbird entry, or takes
/// page 24 over where the entry can't be added.
pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   if !patch_page_visibility(image, ix) || !gpui::locate(ix) {
      return;
   }
   gpui::locate_select(ix);
   gpui::hosted::locate(ix);
   let Some(page_offset) = hook_section(
      image,
      crate::located::get("locate::settings_section", || locate::settings_section(ix)),
   ) else {
      return;
   };
   if install_entry(image, ix, page_offset) {
      let _ = MODE.set(Mode::Entry);
      log::info!(
         "desktop settings: Sunbird has its own entry, page {} stays Phoenix",
         phoenix_page()
      );
   } else {
      relabel(image, ix);
   }
}

/// The value, or logs why this build has none.
fn found<T>(result: Found<T>) -> Option<T> {
   result
      .map_err(|err| log::warn!("desktop settings: {err}"))
      .ok()
}

/// Falls back to page 24 as Sunbird: its `Phoenix` name and the `PHOENIX` that
/// ends its id replaced in place.
fn relabel(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   const NAME: &[u8] = b"Sunbird";
   const SUFFIX: &[u8] = b"SUNBIRD";
   const _: () = assert!(NAME.len() == b"Phoenix".len());
   const _: () = assert!(SUFFIX.len() == b"PHOENIX".len());

   let Some(label) = found(crate::located::get("locate::settings_label", || {
      locate::settings_label(ix)
   })) else {
      return;
   };
   // SAFETY: exact-length string patches from `prepare`, before Discord's
   // threads run. The id holds the suffix, so it becomes `DESKTOP_SUNBIRD`,
   // `DESKTOP_SUNBIRD_DEV` or `SUNBIRD`.
   let written = unsafe {
      image
         .write_code(label.name, NAME)
         .and_then(|()| image.write_code(label.suffix, SUFFIX))
   };
   match written {
      Ok(()) => {
         let _ = MODE.set(Mode::TakeOver);
         log::info!("desktop settings: page {} is Sunbird", phoenix_page());
      },
      Err(err) => log::warn!("desktop settings: relabel failed: {err}"),
   }
}

/// Shows the last gated page and records it as [`PHOENIX_PAGE`]. False when
/// the guard is not found, since the page is unknown then.
fn patch_page_visibility(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) -> bool {
   let guards = crate::located::get("locate::settings_visibility", || {
      locate::settings_visibility(ix)
   });
   if guards.is_err()
      && let Ok(tree) = crate::located::get("locate::settings_visibility_tree", || {
         locate::settings_visibility_tree(ix)
      })
   {
      return show_tree_page(image, &tree);
   }
   let Some(guards) = found(guards) else {
      return false;
   };
   // Lowering the span by one leaves the last page out of the gated switch,
   // so `is_page_visible` returns `true` for it unconditionally.
   for guard in guards {
      PHOENIX_PAGE.store(guard.page(), Ordering::Release);
      let written = if let Isa::X86_64 { .. } = Isa::HOST {
         // SAFETY: single-byte immediate patch in `.text` executed from
         // `DllMain`.
         unsafe { image.write_code(guard.imm8(), &[guard.span - 1]) }
      } else {
         let Some(cmp) = image.read_u32(guard.cmp) else {
            log::warn!(
               "desktop settings: visibility guard {:#x} unmapped",
               guard.cmp
            );
            continue;
         };
         let lowered = guard.lowered(cmp).to_le_bytes();
         // SAFETY: one-instruction patch from `prepare`, before Discord's
         // threads run.
         unsafe { image.write_code(guard.cmp, &lowered) }
      };
      match written {
         Ok(()) => {
            log::info!(
               "desktop settings: page {} visible @ {:#x}",
               guard.page(),
               guard.cmp
            );
         },
         Err(err) => log::warn!("desktop settings: visibility patch failed: {err}"),
      }
   }
   true
}

/// [`patch_page_visibility`] for an `is_page_visible` compiled as a compare
/// tree, whose branches past the last gated page's test now always reach
/// "visible".
fn show_tree_page(image: &Image<'static>, tree: &locate::VisibilityTree) -> bool {
   PHOENIX_PAGE.store(tree.page, Ordering::Release);
   // SAFETY: each patch is one aligned arm64 branch, written from `prepare`
   // before Discord's threads run.
   match unsafe { phoenix_sigs::locate::apply_all(image, &tree.patches, true) } {
      Ok(()) => log::info!("desktop settings: page {} visible", tree.page),
      Err(err) => log::warn!("desktop settings: visibility patch failed: {err}"),
   }
   true
}

/// Hooks `host::section` and returns the active page's offset in its state.
fn hook_section(image: &Image<'static>, section: Found<locate::Section>) -> Option<usize> {
   const FAILED: &str = "desktop settings: section hook failed";
   let section = found(section)?;
   // SAFETY: runs from `prepare` before Discord's threads, and each detour
   // matches the ABI the locator read off the render.
   let orig = unsafe {
      match section.args {
         locate::SectionArgs::Direct => {
            crate::hook_sret::<RenderFn>(
               image,
               section.func,
               section_detour as *const () as usize,
               FAILED,
            )
            .map(OrigSection::Direct)
         },
         locate::SectionArgs::Packed => {
            crate::hook_sret::<PackedRenderFn>(
               image,
               section.func,
               packed_section_detour as *const () as usize,
               FAILED,
            )
            .map(OrigSection::Packed)
         },
      }
   }?;
   let _ = ORIG_SECTION.set(orig);
   PAGE_OFFSET.store(section.page_offset, Ordering::Release);
   log::info!(
      "desktop settings: hooked section render @ {:#x} (page offset {:#x})",
      section.func,
      section.page_offset
   );
   Some(section.page_offset)
}

fn sidebar_group(
   image: &Image<'static>,
   ix: &crate::located::LazyIndex<'_>,
   rows: &locate::SidebarRows,
   size: usize,
   align: usize,
) -> Option<Group> {
   let group = found(crate::located::get(
      "locate::settings_sidebar_group",
      || locate::settings_sidebar_group(ix, rows),
   ))?;
   found(ix.hookable(group.heading))?;
   // SAFETY: preparation precedes Discord's threads; the detour matches the
   // category constructor's return-slot ABI.
   let heading = unsafe {
      crate::hook_sret::<HeadingFn>(
         image,
         group.heading,
         heading_detour as *const () as usize,
         "desktop settings: category hook failed",
      )
   }?;
   let _ = ORIG_HEADING.set(heading);
   let callbacks = [
      page_clicked::<0> as *const c_void,
      page_clicked::<1> as *const c_void,
      page_clicked::<2> as *const c_void,
      page_clicked::<3> as *const c_void,
      page_clicked::<4> as *const c_void,
   ];
   Some(Group {
      heading,
      after: group.after,
      kind: group.kind,
      separator: group.separator,
      icons: group.icons,
      clicks: callbacks.map(|callback| RcFnVtbl::sized(callback, size, align)),
      // SAFETY: the push the locator decoded in this image.
      inline: group.list.map(|list| (unsafe { VecPusher::new(rows.push) }, list)),
   })
}

/// Hooks the page-changed handler, then the sidebar's entry push. The
/// handler's hook only closes Sunbird, so it is harmless if the push's then
/// fails.
fn install_entry(
   image: &Image<'static>,
   ix: &crate::located::LazyIndex<'_>,
   page_offset: usize,
) -> bool {
   let (Some(rows), Some(changed)) = (
      found(crate::located::get("locate::settings_sidebar_rows", || {
         locate::settings_sidebar_rows(ix, page_offset)
      })),
      found(crate::located::get("locate::settings_page_changed", || {
         locate::settings_page_changed(ix, page_offset)
      })),
   ) else {
      return false;
   };
   if rows.push.size() > MAX_ENTRY {
      log::warn!(
         "desktop settings: sidebar entries are {:#x} bytes",
         rows.push.size()
      );
      return false;
   }
   let (Some(size), Some(align)) = (
      image.read_usize(rows.click_vtable + 8),
      image.read_usize(rows.click_vtable + 16),
   ) else {
      log::warn!("desktop settings: Log Out's click unmapped");
      return false;
   };
   if size > MAX_CLOSURE {
      log::warn!("desktop settings: Log Out's click captures {size:#x} bytes");
      return false;
   }
   let push = match rows.push {
      VecPush::Function { push, .. } => found(ix.hookable(push)).map(|_| Some(push)),
      VecPush::Inline { .. } => Some(None),
   };
   let (Some(push), Some(_), Some(row), Some(pages)) = (
      push,
      found(ix.hookable(changed)),
      found(crate::sret_wrap(rows.row).map_err(str::to_owned)),
      found(crate::located::get("locate::settings_page_select", || {
         locate::settings_page_select(ix, page_offset, changed)
      })),
   ) else {
      return false;
   };
   // SAFETY: the setter the locator decoded, `fn(state, page, cx)`.
   let _ = SETTER.set(unsafe { std::mem::transmute::<usize, SetterFn>(pages.setter) });
   let group = sidebar_group(image, ix, &rows, size, align);
   if push.is_none() && group.as_ref().is_none_or(|group| group.inline.is_none()) {
      log::warn!("desktop settings: the sidebar inlines its push and its categories don't decode");
      return false;
   }
   let _ = ROWS.set(Rows {
      // SAFETY: the constructor the locator decoded, called with its out
      // pointer first as `RowFn` has it.
      row: unsafe { std::mem::transmute::<usize, RowFn>(row) },
      click_vtable: rows.click_vtable,
      click_offset: rows.click_offset,
      icon: rows.gear,
      click: RcFnVtbl::sized(entry_clicked as *const c_void, size, align),
      group,
   });
   // SAFETY: runs from `prepare` before Discord's threads; the detour has the
   // handler's `fn(state, cx)` ABI.
   let Some(orig) = (unsafe {
      crate::hook::<PageChangedFn>(
         image,
         changed,
         page_changed_detour as *const () as usize,
         "desktop settings: page-changed hook failed",
      )
   }) else {
      return false;
   };
   let _ = ORIG_PAGE_CHANGED.set(orig);
   hook_select(image, ix, pages.select);
   if let Some(push) = push {
      // SAFETY: as above; the detour has the push's `fn(list, entry)` ABI.
      let Some(orig) = (unsafe {
         crate::hook::<PushFn>(
            image,
            push,
            push_detour as *const () as usize,
            "desktop settings: sidebar push hook failed",
         )
      }) else {
         return false;
      };
      let _ = ORIG_PUSH.set(orig);
   }
   log::info!(
      "desktop settings: sidebar push {:x?}, page changes @ {changed:#x}",
      rows.push
   );
   if !hook_unselect(image, ix, &rows) {
      log::warn!("desktop settings: the active page stays selected beside Sunbird");
   } else if !hook_title(image, ix, page_offset) {
      log::warn!("desktop settings: the active page's title stays beside Sunbird");
   }
   true
}

/// Has the select every sidebar row's click runs close Sunbird, so page 24's
/// own row, which changes no page under Sunbird, closes it too.
fn hook_select(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>, select: usize) {
   if found(ix.hookable(select)).is_none() {
      log::warn!("desktop settings: page 24's own row stays under Sunbird");
      return;
   }
   // SAFETY: runs from `prepare` before Discord's threads; the detour forwards
   // the select's three argument registers and a spare one.
   if let Some(orig) = unsafe {
      crate::hook::<SelectFn>(
         image,
         select,
         select_detour as *const () as usize,
         "desktop settings: row select hook failed",
      )
   } {
      let _ = ORIG_SELECT.set(orig);
   }
}

/// Has the pane's title name Sunbird while it is open: x86 sends the header's
/// one call of the page-name function through [`title_call_detour`], arm64,
/// with no call-site hooks, marks the header's render for [`name_detour`].
fn hook_title(
   image: &Image<'static>,
   ix: &crate::located::LazyIndex<'_>,
   page_offset: usize,
) -> bool {
   let Some(title) = found(crate::located::get("locate::settings_title", || {
      locate::settings_title(ix, page_offset)
   })) else {
      return false;
   };
   let Some(translate) = found(crate::sret_wrap(title.translate).map_err(str::to_owned)) else {
      return false;
   };
   // SAFETY: the translate the locator decoded, called with its return slot
   // first as `TranslateFn` has it.
   let translate = unsafe { std::mem::transmute::<usize, TranslateFn>(translate) };
   let name = if let Isa::X86_64 { .. } = Isa::HOST {
      // SAFETY: runs from `prepare` before Discord's threads; the detour has
      // the page-name function's ABI, and the call's target is that function.
      unsafe {
         crate::hook_call::<NameFn>(
            image,
            title.call,
            title_call_detour as *const () as usize,
            "desktop settings: title call hook failed",
         )
      }
   } else {
      hook_header(image, ix, &title)
   };
   name.is_some_and(|name| TITLE.set(Title { name, translate }).is_ok())
}

/// Hooks the page-name function and the header's render, which marks the page
/// it names while Sunbird is open.
fn hook_header(
   image: &Image<'static>,
   ix: &crate::located::LazyIndex<'_>,
   title: &locate::SettingsTitle,
) -> Option<NameFn> {
   found(ix.hookable(title.name))?;
   found(ix.hookable(title.header))?;
   // SAFETY: runs from `prepare` before Discord's threads; the detour has the
   // page-name function's sret ABI.
   let name = unsafe {
      crate::hook_sret::<NameFn>(
         image,
         title.name,
         name_detour as *const () as usize,
         "desktop settings: page-name hook failed",
      )
   }?;
   // SAFETY: as above; the detour has the header render's sret ABI.
   let header = unsafe {
      crate::hook_sret::<HeaderFn>(
         image,
         title.header,
         header_detour as *const () as usize,
         "desktop settings: header hook failed",
      )
   }?;
   HEADER_STATE_ARG.store(title.state_arg, Ordering::Release);
   HEADER_TAKES_PAGE.store(title.takes_page, Ordering::Release);
   let _ = ORIG_HEADER.set(header);
   Some(name)
}

/// Sunbird's name, as Discord's own page names are built.
fn sunbird_title(sret: *mut c_void, title: &Title) -> *mut c_void {
   // No translation has these keys, so the title falls back to its English
   // name.
   const HASH: u64 = 0x5355_4E42_4952_4400;
   let tab = gpui::selected_tab();
   let key = tab.id();
   let name = tab.title();

   let default = Untranslated {
      text: name.as_ptr(),
      len:  name.len(),
      one:  1,
      zero: 0,
   };
   // SAFETY: `sret` is the caller's slot for a page's name, which translate
   // fills with the same type; the key and default are static.
   unsafe {
      (title.translate)(
         sret,
         key.as_ptr(),
         key.len(),
         HASH + tab as u64,
         &raw const default,
      )
   }
}

/// The header's call of the page-name function for its title.
unsafe extern "C" fn title_call_detour(sret: *mut c_void, page: u8) -> *mut c_void {
   let Some(title) = TITLE.get() else {
      return sret;
   };
   if OPEN.load(Ordering::Acquire) {
      return sunbird_title(sret, title);
   }
   // SAFETY: forwards the arguments to the page-name function.
   unsafe { (title.name)(sret, page) }
}

/// Sunbird for the page the header names, its parent left alone.
unsafe extern "C" fn name_detour(sret: *mut c_void, page: u8) -> *mut c_void {
   let Some(title) = TITLE.get() else {
      return sret;
   };
   if u16::from(page) == TITLE_PAGE.load(Ordering::Acquire) {
      return sunbird_title(sret, title);
   }
   // SAFETY: forwards the arguments to the original function.
   unsafe { (title.name)(sret, page) }
}

unsafe extern "C" fn header_detour(
   sret: *mut c_void,
   a0: usize,
   a1: usize,
   a2: usize,
   a3: usize,
) -> *mut c_void {
   let Some(orig) = ORIG_HEADER.get().copied() else {
      return sret;
   };
   let arg = [a0, a1, a2, a3]
      .get(HEADER_STATE_ARG.load(Ordering::Acquire))
      .copied();
   if OPEN.load(Ordering::Acquire)
      && let Some(arg) = arg
   {
      let page = if HEADER_TAKES_PAGE.load(Ordering::Acquire) {
         // The page arrives in the low byte of its register.
         Some(arg.to_le_bytes()[0])
      } else {
         let state = ptr::with_exposed_provenance_mut::<u8>(arg);
         // SAFETY: a non-null `state` is Discord's live settings state, which
         // holds the active page byte at the offset `host::section` reads it
         // at.
         (!state.is_null()).then(|| unsafe { *state.add(PAGE_OFFSET.load(Ordering::Acquire)) })
      };
      if let Some(page) = page {
         TITLE_PAGE.store(u16::from(page), Ordering::Release);
      }
   }
   // SAFETY: forwards all arguments verbatim to the original render.
   let out = unsafe { orig(sret, a0, a1, a2, a3) };
   TITLE_PAGE.store(UNTITLED, Ordering::Release);
   out
}

/// Hooks the selected-page map, then the sidebar render that has it select no
/// page row while Sunbird is open. The map's hook alone changes nothing.
fn hook_unselect(
   image: &Image<'static>,
   ix: &crate::located::LazyIndex<'_>,
   rows: &locate::SidebarRows,
) -> bool {
   let Some(_) = found(ix.hookable(rows.sidebar)) else {
      return false;
   };
   if let Some(args) = rows.sidebar_args.filter(|&args| args > SIDEBAR_ARGS) {
      log::warn!("desktop settings: the sidebar takes {args} arguments");
      return false;
   }
   if !hook_selected(image, ix, rows) {
      return false;
   }
   // SAFETY: runs from `prepare` before Discord's threads; the sidebar render
   // takes `(sret, state, data, window, cx)`.
   let Some(orig) = (unsafe {
      crate::hook_sret::<SidebarFn>(
         image,
         rows.sidebar,
         sidebar_detour as *const () as usize,
         "desktop settings: sidebar hook failed",
      )
   }) else {
      return false;
   };
   let _ = ORIG_SIDEBAR.set(orig);
   true
}

/// Hooks the selected-page map at its entry, or where it is too short, swaps
/// the pointer the sidebar calls it through (Linux) or readies the sidebar's
/// call of it for [`SelectedCall::show`] (macOS).
fn hook_selected(
   image: &Image<'static>,
   ix: &crate::located::LazyIndex<'_>,
   rows: &locate::SidebarRows,
) -> bool {
   const BL: (u32, u32) = (0xFC00_0000, 0x9400_0000);

   let detour = selected_detour as *const () as usize;
   let orig = match (ix.hookable(rows.selected), rows.selected_via, Isa::HOST) {
      (Ok(_), ..) => {
         // SAFETY: runs from `prepare` before Discord's threads; the detour has
         // the map's `fn(u8) -> u8` ABI.
         unsafe {
            crate::hook::<SelectedFn>(
               image,
               rows.selected,
               detour,
               "desktop settings: selected-page hook failed",
            )
         }
      },
      (Err(_), Some(slot), _) => {
         // SAFETY: an aligned pointer slot in the image, swapped from `prepare`
         // before Discord's threads; the old value is the map, the detour has
         // its ABI.
         unsafe { image.swap_words(&[(slot, detour)]) }
            .map_err(|err| log::warn!("desktop settings: selected-page swap failed: {err}"))
            .ok()
            .and_then(|old| old.first().copied())
            // SAFETY: the slot held the map's address.
            .map(|old| unsafe { std::mem::transmute::<usize, SelectedFn>(old) })
      },
      (Err(_), None, Isa::Aarch64) => {
         let Some(call) = image
            .read_u32(rows.selected_call)
            .filter(|&word| word & BL.0 == BL.1)
         else {
            log::warn!(
               "desktop settings: {:#x} is no call of the selected-page map",
               rows.selected_call
            );
            return false;
         };
         let _ = SELECTED_CALL.set(SelectedCall {
            at: rows.selected_call,
            call,
            rewritten: AtomicBool::new(false),
         });
         return true;
      },
      (Err(err), ..) => {
         log::warn!("desktop settings: {err}");
         None
      },
   };
   orig.is_some_and(|orig| ORIG_SELECTED.set(orig).is_ok())
}

/// The sidebar render, marked for [`selected_detour`] while Sunbird is open.
unsafe extern "C" fn sidebar_detour(
   sret: *mut RawAnyElement,
   host_state: *mut c_void,
   host_data: *mut c_void,
   window: *mut c_void,
   cx: *mut c_void,
) -> *mut RawAnyElement {
   #[cfg(any(x86_desktop, target_os = "macos"))]
   // SAFETY: the Settings sidebar receives the live Window on GPUI's UI thread.
   unsafe { crate::redraw::capture(crate::redraw::Target::Settings, window) };
   let Some(orig) = ORIG_SIDEBAR.get().copied() else {
      return sret;
   };
   AFTER_EXPERIENCE.set(false);
   NEXT_CATEGORY.set(ptr::null_mut());
   if PENDING.swap(false, Ordering::AcqRel) {
      select_phoenix(host_state, cx);
   }
   let open = OPEN.load(Ordering::Acquire);
   if let Some(call) = SELECTED_CALL.get() {
      call.show(open);
   }
   UNSELECT.store(open, Ordering::Release);
   // SAFETY: forwards all arguments verbatim to the original render.
   let out = unsafe { orig(sret, host_state, host_data, window, cx) };
   UNSELECT.store(false, Ordering::Release);
   out
}

/// No page while the sidebar renders with Sunbird open, so only Sunbird's
/// row is selected. Its other caller indexes with the page, so it always gets
/// the real one.
unsafe extern "C" fn selected_detour(page: u8) -> u8 {
   if UNSELECT.load(Ordering::Acquire) {
      return NO_PAGE;
   }
   let Some(orig) = ORIG_SELECTED.get().copied() else {
      return page;
   };
   // SAFETY: forwards the page to the original map.
   unsafe { orig(page) }
}

/// Selects page 24 with the `HostState` and `Context` Discord renders the
/// sidebar with, unless it is selected already.
fn select_phoenix(state: *mut c_void, cx: *mut c_void) {
   let Some(setter) = SETTER.get().copied() else {
      return;
   };
   if state.is_null() || cx.is_null() {
      return;
   }
   // SAFETY: `state` is the live `HostState` the sidebar renders, holding the
   // page byte at the offset `host::section` reads.
   let page = unsafe { *state.cast::<u8>().add(PAGE_OFFSET.load(Ordering::Acquire)) };
   if page == phoenix_page() {
      return;
   }
   SELECTING.set(true);
   // SAFETY: the sidebar render runs inside `HostState`'s update, which hands
   // it `&mut HostState` and that entity's `Context`, what the setter takes;
   // the render reads the page only after this returns.
   unsafe { setter(state, phoenix_page(), cx) };
   SELECTING.set(false);
}

/// Every sidebar row's select: closes Sunbird, then selects as Discord would.
unsafe extern "C" fn select_detour(
   state: *mut c_void,
   page: usize,
   cx: *mut c_void,
   spare: usize,
) -> usize {
   PENDING.store(false, Ordering::Release);
   if OPEN.swap(false, Ordering::AcqRel) {
      refresh();
      phoenix_runtime::offer_pending_restart();
   }
   let Some(orig) = ORIG_SELECT.get().copied() else {
      return 0;
   };
   // SAFETY: forwards the argument registers verbatim to the original select.
   unsafe { orig(state, page, cx, spare) }
}

unsafe extern "C" fn page_changed_detour(state: *mut c_void, cx: *mut c_void) -> usize {
   if !SELECTING.get() && OPEN.swap(false, Ordering::AcqRel) {
      phoenix_runtime::offer_pending_restart();
   }
   let Some(orig) = ORIG_PAGE_CHANGED.get().copied() else {
      return 0;
   };
   // SAFETY: forwards both arguments verbatim to the original handler.
   unsafe { orig(state, cx) }
}

unsafe extern "C" fn heading_detour(out: *mut u8, heading: *const Heading) -> *mut u8 {
   let Some(orig) = ORIG_HEADING.get() else {
      return out;
   };
   // SAFETY: forwards the host's live descriptor and return slot unchanged.
   let result = unsafe { orig(out, heading) };
   if let Some(rows) = ROWS.get()
      && let Some(group) = &rows.group
   {
      if heading as usize == group.after {
         AFTER_EXPERIENCE.set(true);
      } else if AFTER_EXPERIENCE.replace(false) {
         match group.inline {
            Some((push, list)) => {
               let list = out.wrapping_offset(list).cast::<c_void>();
               let _ = std::panic::catch_unwind(|| push_sunbird(push, list, rows));
            },
            None => NEXT_CATEGORY.set(out),
         }
      }
   }
   result
}

/// Inserts Sunbird after Experience. Without category support,
/// the single-row fallback remains before Log Out.
unsafe extern "C" fn push_detour(list: *mut c_void, entry: *mut u8) {
   let Some(orig) = ORIG_PUSH.get().copied() else {
      return;
   };
   if let Some(rows) = ROWS.get() {
      let insert = if rows.group.is_some() {
         let next = NEXT_CATEGORY.get() == entry;
         if next {
            NEXT_CATEGORY.set(ptr::null_mut());
         }
         next
      } else {
         // SAFETY: every entry is the push's size, which holds the click slot.
         (unsafe {
            entry
               .add(rows.click_offset)
               .cast::<usize>()
               .read_unaligned()
         }) == rows.click_vtable
      };
      if insert {
         let _ = std::panic::catch_unwind(|| push_sunbird(VecPusher::Function(orig), list, rows));
      }
   }
   // SAFETY: forwards both arguments verbatim to the original push.
   unsafe { orig(list, entry) };
}

/// Uses the host's category and row constructors so Sunbird follows its sidebar
/// styling.
fn push_sunbird(push: VecPusher, list: *mut c_void, rows: &Rows) {
   if let Some(group) = &rows.group {
      let mut entry = Scratch::<MAX_ENTRY>::zeroed();
      let heading = Heading {
         kind:     group.kind,
         key:      SECTION_KEY.as_ptr().cast(),
         key_len:  SECTION_KEY.count_bytes(),
         text:     SECTION_TEXT.as_ptr().cast(),
         text_len: SECTION_TEXT.count_bytes(),
         hash:     0x5355_4E42_4752_4F55,
      };
      // SAFETY: the native constructor fills an entry-sized slot from static
      // label data.
      unsafe {
         (group.heading)(entry.as_mut_ptr(), &raw const heading);
         push.push(list, entry.as_mut_ptr());
      }
      // Each click selects its tab by position in `ALL`, so a hidden tab is
      // skipped only after the zip.
      for ((tab, icon), click) in Tab::ALL.into_iter().zip(group.icons).zip(&group.clicks) {
         if tab.shown() {
            push_page(push, list, rows, tab, icon, click);
         }
      }
      // The decoded separator variant has only its tag.
      let mut separator = Scratch::<MAX_ENTRY>::zeroed();
      separator.put(0, group.separator);
      // SAFETY: push moves the entry.
      unsafe { push.push(list, separator.as_mut_ptr()) };
   } else {
      push_page(push, list, rows, Tab::General, rows.icon, &rows.click);
   }
}

fn push_page(
   push: VecPusher,
   list: *mut c_void,
   rows: &Rows,
   tab: Tab,
   icon: u16,
   click: &RcFnVtbl,
) {
   let id = tab.id();
   let mut entry = Scratch::<MAX_ENTRY>::zeroed();
   let closure = Scratch::<MAX_CLOSURE>::zeroed();
   let label = SharedString::from_static(tab.title());
   let open = OPEN.load(Ordering::Acquire) && (rows.group.is_none() || gpui::selected_tab() == tab);
   // SAFETY: the constructor fills the entry (at most `MAX_ENTRY` bytes) and
   // moves in the static label and the closure's `size` zero bytes, boxed with
   // Log Out's layout. Sunbird's vtable keeps that layout and drops nothing,
   // so Discord frees the box as usual, and the push moves the entry in.
   unsafe {
      (rows.row)(
         entry.as_mut_ptr(),
         id.as_ptr(),
         id.len(),
         &raw const label,
         icon,
         open,
         false,
         closure.as_ptr(),
      );
      entry.put(rows.click_offset, ptr::from_ref(click));
      push.push(list, entry.as_mut_ptr());
   }
}

unsafe extern "C" fn page_clicked<const PAGE: usize>(
   _self: *const u64,
   _event: *const c_void,
   _window: *mut c_void,
   _app: *mut c_void,
) {
   gpui::select_tab(Tab::ALL[PAGE]);
   open();
   // The Settings redraw target is the page body's view, and the header
   // showing the tab's title is Discord's own.
   crate::modal::force_redraw();
}

/// The Sunbird row's click, in the shape of [`gpui`]'s button callbacks.
unsafe extern "C" fn entry_clicked(
   _self: *const u64,
   _event: *const c_void,
   _window: *mut c_void,
   _app: *mut c_void,
) {
   open();
}

/// Shows Sunbird and has the sidebar's redraw select page 24 under it.
fn open() {
   PENDING.store(true, Ordering::Release);
   OPEN.store(true, Ordering::Release);
   refresh();
}

pub fn refresh() {
   #[cfg(any(x86_desktop, target_os = "macos"))]
   crate::redraw::invalidate_or_fallback(&[crate::redraw::Target::Settings]);
   #[cfg(not(any(x86_desktop, target_os = "macos")))]
   crate::modal::force_redraw();
}

unsafe extern "C" fn section_detour(
   sret: *mut RawAnyElement,
   host_state: *mut c_void,
   host_data: *mut c_void,
   host_vtable: *const c_void,
   window: *mut c_void,
   cx: *mut c_void,
) -> *mut RawAnyElement {
   // SAFETY: Discord's arguments for this render call.
   if unsafe { render_section(sret, host_state, window, cx) } {
      return sret;
   }
   let Some(OrigSection::Direct(orig)) = ORIG_SECTION.get().copied() else {
      return sret;
   };
   // SAFETY: forwards all arguments verbatim to the original `host::section`.
   unsafe { orig(sret, host_state, host_data, host_vtable, window, cx) }
}

unsafe extern "C" fn packed_section_detour(
   sret: *mut RawAnyElement,
   span: u32,
   args: *const PackedArgs,
) -> *mut RawAnyElement {
   if !args.is_null() {
      // SAFETY: `args` points at the closure's live captures for this call.
      let PackedArgs {
         host_state,
         window,
         cx,
         ..
      } = unsafe { &*args };
      // SAFETY: Discord's arguments for this render call.
      if unsafe { render_section(sret, *host_state, *window, *cx) } {
         return sret;
      }
   }
   let Some(OrigSection::Packed(orig)) = ORIG_SECTION.get().copied() else {
      return sret;
   };
   // SAFETY: forwards all arguments verbatim to the original closure.
   unsafe { orig(sret, span, args) }
}

/// Draws Sunbird's page into `sret` when it is the one shown, telling whether
/// it did.
///
/// # Safety
///
/// The arguments are a live `host::section` call's on the UI thread.
unsafe fn render_section(
   sret: *mut RawAnyElement,
   host_state: *mut c_void,
   window: *mut c_void,
   cx: *mut c_void,
) -> bool {
   let app = if cx.is_null() {
      ptr::null_mut()
   } else {
      // SAFETY: `[cx]` is `*mut gpui::App` inside `Context<T>`.
      unsafe { *(cx.cast::<*mut c_void>()) }
   };
   #[cfg(any(x86_desktop, target_os = "macos"))]
   // SAFETY: the section's Window and Context belong to the active UI-thread render.
   unsafe {
      crate::redraw::observe_app(app);
      crate::redraw::capture(crate::redraw::Target::Settings, window);
   }
   if !app.is_null() {
      // SAFETY: `app` is a live `&mut gpui::App` on the UI thread.
      unsafe { crate::mana_theme::flush_pending(app) };
   }
   if !host_state.is_null() && !sret.is_null() {
      let offset = PAGE_OFFSET.load(Ordering::Acquire);
      // SAFETY: `host_state` is Discord's live `&mut HostState` for this render
      // call.
      let page = unsafe { *host_state.cast::<u8>().add(offset) };
      let show = match MODE.get().copied() {
         Some(Mode::Entry) => OPEN.load(Ordering::Acquire),
         Some(Mode::TakeOver) => page == phoenix_page(),
         None => false,
      };
      if show {
         return std::panic::catch_unwind(|| gpui::render_sunbird_page(sret, window, app))
            .unwrap_or(false);
      }
   }
   false
}
