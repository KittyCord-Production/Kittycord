//! Plugin icons and text after the author's name in message headers
//! (`phoenix.ui.addMessageHeaderDecoration`) on Desktop Phoenix.
//!
//! Headers are Discord's own `Rc<Node>` trees, not GPUI elements. Each display
//! mode's header row adds the name wrapper with one `child_node` call, found by
//! [`header::message_header`]; those calls are pointed at [`name_detour`],
//! which adds the decorations' icons as Discord's node SVG leaves right after,
//! and their text as nodes of its own ([`header::node_text`]).
//!
//! The header only knows the message id, so a worker looks its author up in
//! Phoenix's message store once per message.
//!
//! A message tint also colors the name: the name producer takes the role color
//! as an argument ([`header::name_color`]), which a detour swaps for the tint.

use std::{
   collections::HashSet,
   ffi::c_void,
   sync::{
      LazyLock,
      Mutex,
      OnceLock,
      PoisonError,
      RwLock,
      mpsc,
   },
};

use phoenix_hook::image::Image;
use phoenix_runtime::Decoration;
use phoenix_sigs::locate::{
   Frame,
   header,
};

use crate::{
   accessories::{
      self,
      RenderedAccessory,
      redraw,
   },
   cache::BoundedCache,
   members::{
      HEADERS,
      MIN_SNOWFLAKE,
   },
};

/// `child_node(node, child) -> node`, `Rc<Node>` handles in and out.
type ChildNodeFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void;
/// `svg_new(out, path ptr, path len, size)`, writing a node SVG leaf.
type SvgNewFn = unsafe extern "C" fn(*mut u8, *const u8, usize, f32) -> *mut u8;
/// `push_svg(node, &leaf) -> node`, moving the leaf into a child.
type PushSvgFn = unsafe extern "C" fn(*mut c_void, *mut u8) -> *mut c_void;
/// `node_new() -> node`.
type NodeNewFn = unsafe extern "C" fn() -> *mut c_void;
/// `text_color(node, rgba) -> node`.
type TextColorFn = unsafe extern "C" fn(*mut c_void, u32) -> *mut c_void;
/// `push_text(node, &text) -> node`, moving the text into a child.
type PushTextFn = unsafe extern "C" fn(*mut c_void, *const SmolStr) -> *mut c_void;
/// `typography(node, style) -> node`.
type TypographyFn = unsafe extern "C" fn(*mut c_void, u32) -> *mut c_void;
/// `scale(px) -> px`.
type ScaleFn = unsafe extern "C" fn(f32) -> f32;
/// `skip_second() -> bool` of an inlined scale.
type SkipFn = unsafe extern "C" fn() -> bool;
/// `read(setting) -> f32` of an inlined scale.
type ReadFn = unsafe extern "C" fn(*const c_void) -> f32;
/// `line_height(node, px) -> node`.
type LineHeightFn = unsafe extern "C" fn(*mut c_void, f32) -> *mut c_void;

/// Room for the leaf, which is 0x38 bytes on builds so far; a larger one turns
/// the feature off.
const LEAF_WORDS: usize = 32;
/// The box each header icon gets, in px, where the name's line height
/// ([`header::NameStyle::height`]) is unknown. Icons get the line height
/// itself: a taller box made the row taller than the name, which the row then
/// centred at a fractional offset (1.5 device px at 150%), and since GPUI
/// snaps icons and glyphs to device pixels apart, icons bobbed a pixel against
/// the name. Plugins place the shape inside it with their SVG's viewBox.
/// Discord scales node SVG sizes by its zoom itself (the icon measured 1.5
/// times as large at 150%), so this stays in px where GPUI rows use rems.
const ICON_SIZE: f32 = 22.0;
/// One detour per header builder.
const SITES: usize = header::MAX_HEADER_BUILDERS;

pub struct Symbols {
   nodes: Nodes,
   /// `[frame+slot]` holds the message id at each site.
   slots: Vec<usize>,
}

/// Discord's node builders that decorations are drawn with.
struct Nodes {
   child_node: ChildNodeFn,
   svg_new:    SvgNewFn,
   push_svg:   PushSvgFn,
   svg_color:  usize,
   /// Absent where [`header::node_text`] missed, so only icons are drawn.
   text:       Option<TextFns>,
}

struct TextFns {
   new:   NodeNewFn,
   color: TextColorFn,
   push:  PushTextFn,
   /// Absent where [`header::name_style`] missed, so text keeps GPUI's font.
   style: Option<NameStyle>,
}

/// The name's typography, set on text so it lines up with the name.
struct NameStyle {
   typography:  TypographyFn,
   style:       u32,
   scale:       Scale,
   line_height: LineHeightFn,
   height:      f32,
}

/// [`header::Scale`] with its functions typed.
enum Scale {
   Call(ScaleFn),
   Inline {
      skip_second: SkipFn,
      read:        ReadFn,
      first:       usize,
      second:      usize,
   },
}

impl Scale {
   /// `px` at Discord's zoom, as the name's own line height gets it.
   ///
   /// # Safety
   ///
   /// The functions and settings are the ones the locator found on this
   /// build, called where Discord's render code calls them.
   unsafe fn apply(&self, px: f32) -> f32 {
      // SAFETY: forwarded from the caller.
      unsafe {
         match *self {
            Self::Call(scale) => scale(px),
            Self::Inline {
               skip_second,
               read,
               first,
               second,
            } => {
               let scaled = px * read(first as *const c_void);
               if skip_second() {
                  scaled
               } else {
                  scaled * read(second as *const c_void)
               }
            },
         }
      }
   }
}

/// The `SmolStr` Discord keeps node text in, built so it owns nothing: up to
/// 23 bytes inline after the length byte, longer text as a `&'static str`.
#[repr(C, align(8))]
struct SmolStr([u8; 24]);

impl SmolStr {
   const INLINE: usize = 23;
   const STATIC: u8 = 0x18;
   /// Longer text is kept for good, so it is cut to this many bytes, and only
   /// this many distinct ones are kept before the rest are shortened instead.
   const MAX: usize = 64;
   const MAX_KEPT: usize = 2048;

   fn new(text: &str) -> Self {
      if text.len() <= Self::INLINE {
         return Self::inline(text);
      }
      let text = &text[..text.floor_char_boundary(Self::MAX)];
      let Some(text) = keep(text, Self::MAX_KEPT) else {
         let cut = text.floor_char_boundary(Self::INLINE - '…'.len_utf8());
         return Self::inline(&format!("{}…", &text[..cut]));
      };
      let mut raw = [0; 24];
      raw[0] = Self::STATIC;
      raw[8..16].copy_from_slice(&text.as_ptr().addr().to_ne_bytes());
      raw[16..].copy_from_slice(&text.len().to_ne_bytes());
      Self(raw)
   }

   fn inline(text: &str) -> Self {
      let mut raw = [0; 24];
      raw[0] = u8::try_from(text.len()).unwrap_or(0);
      raw[1..=text.len()].copy_from_slice(text.as_bytes());
      Self(raw)
   }
}

/// Longer header text, leaked so Discord can borrow it as `&'static str`.
static KEPT: LazyLock<Mutex<HashSet<&'static str>>> = LazyLock::new(Mutex::default);

/// `text` as `&'static str`, or nothing once `cap` texts are kept.
fn keep(text: &str, cap: usize) -> Option<&'static str> {
   let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
   if let Some(&known) = kept.get(text) {
      return Some(known);
   }
   if kept.len() >= cap {
      return None;
   }
   let leaked: &'static str = Box::leak(text.into());
   kept.insert(leaked);
   drop(kept);
   Some(leaked)
}

static SYMBOLS: OnceLock<Symbols> = OnceLock::new();

/// `Some(Hsla)` as the name producers take the name's color: a `u32` tag, then
/// the color.
#[repr(C)]
struct NameColor {
   tag:  u32,
   hsla: [f32; 4],
}

/// The tint of the message rendering on this thread, as its name's color.
fn name_tint() -> Option<NameColor> {
   if !accessories::active() {
      return None;
   }
   let argb = accessories::cached_tint(accessories::current_rendering_message_id())?;
   Some(NameColor {
      tag:  1,
      hsla: crate::gpui::argb_to_hsla(argb),
   })
}

/// The name producer up to its color, then the rest of its registers and the
/// stack words its callers pass, all forwarded untouched.
type ProducerFn = unsafe extern "C" fn(
   usize,
   usize,
   usize,
   *const NameColor,
   usize,
   usize,
   usize,
   usize,
   usize,
   usize,
   usize,
   usize,
   usize,
   usize,
) -> *mut c_void;

static PRODUCERS: [OnceLock<ProducerFn>; SITES] = [const { OnceLock::new() }; SITES];

/// Hooks the name producers that take the name's color.
fn install_name_tint(image: &Image<'static>, producers: &[usize]) {
   let detours: [usize; SITES] = [
      producer_detour::<0> as *const () as usize,
      producer_detour::<1> as *const () as usize,
      producer_detour::<2> as *const () as usize,
   ];
   for ((&producer, detour), orig) in producers.iter().zip(detours).zip(&PRODUCERS) {
      // SAFETY: runs from `prepare` before Discord threads execute; the detour
      // forwards every argument register and the stack words callers pass.
      let Some(hooked) = (unsafe {
         crate::hook::<ProducerFn>(
            image,
            producer,
            detour,
            "desktop headers: name color hook failed",
         )
      }) else {
         continue;
      };
      let _ = orig.set(hooked);
      log::info!("desktop headers: hooked the name color @ {producer:#x}");
   }
}

#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn producer_detour<const PRODUCER: usize>(
   a0: usize,
   a1: usize,
   a2: usize,
   color: *const NameColor,
   a4: usize,
   a5: usize,
   s0: usize,
   s1: usize,
   s2: usize,
   s3: usize,
   s4: usize,
   s5: usize,
   s6: usize,
   s7: usize,
) -> *mut c_void {
   let Some(orig) = PRODUCERS[PRODUCER].get() else {
      return std::ptr::null_mut();
   };
   let tint = std::panic::catch_unwind(name_tint).ok().flatten();
   let color = tint.as_ref().map_or(color, std::ptr::from_ref);
   // SAFETY: forwards the producer's own arguments, the color swapped for one
   // of the same layout that outlives the call.
   unsafe { orig(a0, a1, a2, color, a4, a5, s0, s1, s2, s3, s4, s5, s6, s7) }
}

/// Hooks the header builders' name calls, from `DllMain`.
pub fn install(image: &Image<'static>, found: Result<Located, String>) {
   let (symbols, sites, frame, tinted) = match found {
      Ok(found) => found,
      Err(err) => {
         log::warn!("desktop headers: {err}, skipping");
         return;
      },
   };
   let detours: [usize; SITES] = [
      name_detour::<0> as *const () as usize,
      name_detour::<1> as *const () as usize,
      name_detour::<2> as *const () as usize,
   ];
   let child_node = symbols.nodes.child_node as usize;
   if SYMBOLS.set(symbols).is_err() {
      return;
   }
   let frame = frame.island(phoenix_hook::x86::Abi::of(image).arg(2));
   for (site, detour) in sites.into_iter().zip(detours) {
      // SAFETY: runs from `prepare` before Discord threads execute; the island
      // only sets the third argument register, which the two-argument
      // `child_node` does not read, and the detour calls `child_node` itself,
      // stored above.
      match unsafe { image.hook_call(site, &frame, detour) } {
         Ok(target) if target == child_node => {
            log::info!("desktop headers: hooked the header name @ {site:#x}");
         },
         Ok(target) => log::warn!("desktop headers: {site:#x} called {target:#x}"),
         Err(err) => log::warn!("desktop headers: header name hook failed: {err}"),
      }
   }
   install_name_tint(image, &tinted);
}

/// The symbols, the call adding the name in each header builder, what the
/// detours read the message id from, and the name producers taking a color.
type Located = (Symbols, Vec<usize>, Frame, Vec<usize>);

/// Finds [`Located`]. Runs before any hook goes in.
pub fn locate(image: &Image<'_>, ix: &crate::located::LazyIndex<'_>) -> Result<Located, String> {
   let found = crate::located::HEADER.get(ix)?;
   if found.sites.len() > SITES {
      return Err(format!("{} header name calls", found.sites.len()));
   }
   let svg = found.svg;
   if svg.size > LEAF_WORDS * 8 {
      return Err(format!("the node SVG leaf is {:#x} bytes", svg.size));
   }
   // SAFETY: decoded from Discord's own calls with these signatures: two
   // handles; `out`, path and the float size; the handle and the leaf's
   // address.
   let symbols = unsafe {
      Symbols {
         nodes: Nodes {
            child_node: std::mem::transmute::<usize, ChildNodeFn>(found.child_node),
            svg_new:    std::mem::transmute::<usize, SvgNewFn>(svg.new),
            push_svg:   std::mem::transmute::<usize, PushSvgFn>(svg.push),
            svg_color:  svg.color,
            text:       text_fns(ix),
         },
         slots: found.sites.iter().map(|site| site.slot).collect(),
      }
   };
   let sites = found.sites.iter().map(|site| site.site).collect();
   let tinted = crate::located::get("header::name_color", || header::name_color(ix, &found))
      .inspect_err(|err| log::warn!("desktop headers: {err}, names keep their color"))
      .map_or_else(|_| Vec::new(), |color| color.producers);
   Ok((
      symbols,
      sites,
      Frame::of(phoenix_hook::x86::Abi::of(image)),
      tinted,
   ))
}

/// Discord's node text builders and the name's typography, as far as they
/// are found.
fn text_fns(ix: &crate::located::LazyIndex<'_>) -> Option<TextFns> {
   let text = crate::located::HEADER_TEXT
      .get(ix)
      .inspect_err(|err| log::warn!("desktop headers: {err}, drawing icons only"))
      .ok()?;
   // macOS picks the name's style with a select `name_style` does not read,
   // and member rows draw the text at their own size without it.
   #[cfg(x86_desktop)]
   let style = crate::located::NAME_STYLE
      .get(ix)
      .inspect_err(|err| log::warn!("desktop headers: {err}, text keeps the default font"))
      .ok();
   #[cfg(not(x86_desktop))]
   let style = None::<header::NameStyle>;
   // SAFETY: decoded from Discord's own calls with these signatures: nothing;
   // a handle and a packed color; a handle and the text's address; a handle
   // and a style index; a float, or nothing and a setting's address; a handle
   // and a float.
   unsafe {
      Some(TextFns {
         new:   std::mem::transmute::<usize, NodeNewFn>(text.new),
         color: std::mem::transmute::<usize, TextColorFn>(text.color),
         push:  std::mem::transmute::<usize, PushTextFn>(text.push),
         style: style.map(|style| {
            NameStyle {
               typography:  std::mem::transmute::<usize, TypographyFn>(style.typography),
               style:       style.style,
               scale:       match style.scale {
                  header::Scale::Call(scale) => {
                     Scale::Call(std::mem::transmute::<usize, ScaleFn>(scale))
                  },
                  header::Scale::Inline {
                     skip_second,
                     read,
                     first,
                     second,
                  } => {
                     Scale::Inline {
                        skip_second: std::mem::transmute::<usize, SkipFn>(skip_second),
                        read: std::mem::transmute::<usize, ReadFn>(read),
                        first,
                        second,
                     }
                  },
               },
               line_height: std::mem::transmute::<usize, LineHeightFn>(style.line_height),
               height:      style.height,
            }
         }),
      })
   }
}

/// Message id to author id, `0` while the lookup is pending or found nothing.
static AUTHORS: LazyLock<RwLock<BoundedCache<u64>>> =
   LazyLock::new(|| RwLock::new(BoundedCache::new(MAX_AUTHORS)));
static RESOLVER: OnceLock<mpsc::Sender<u64>> = OnceLock::new();
const MAX_AUTHORS: usize = 8192;

#[derive(serde::Deserialize)]
struct Authored {
   author: Author,
}

#[derive(serde::Deserialize)]
struct Author {
   id: String,
}

/// Learns the author of the row about to render `message_id` from its live
/// JSON ([`crate::rows`]), so its header icons draw with it. A new message
/// renders before Phoenix stores it, where [`author_of`] otherwise reads.
pub fn rendered(message_id: u64, json: Option<&str>) {
   if !HEADERS.active() || message_id < MIN_SNOWFLAKE {
      return;
   }
   let author = json
      .and_then(|json| serde_json::from_str::<Authored>(json).ok())
      .and_then(|authored| authored.author.id.parse::<u64>().ok());
   let Some(author) = author else {
      // The store lookup, when Discord's serializer was not found.
      let _ = author_of(message_id);
      return;
   };
   if let Ok(mut map) = AUTHORS.write() {
      map.insert(message_id, author);
   }
   let _ = HEADERS.lookup(author);
}

/// The author of `message_id`, queueing the store lookup when unknown.
fn author_of(message_id: u64) -> Option<u64> {
   if let Some(&author) = AUTHORS.read().ok()?.get(message_id) {
      return (author != 0).then_some(author);
   }
   let queue = AUTHORS.write().is_ok_and(|mut map| {
      if map.contains_key(message_id) {
         return false;
      }
      map.insert(message_id, 0);
      true
   });
   if queue {
      let _ = resolver().send(message_id);
   }
   None
}

fn resolver() -> &'static mpsc::Sender<u64> {
   RESOLVER.get_or_init(|| {
      let (tx, rx) = mpsc::channel::<u64>();
      let _ = std::thread::Builder::new()
         .name("sunbird-authors".to_owned())
         .spawn(move || {
            while let Ok(message_id) = rx.recv() {
               let Some(revision) = AUTHORS.read().ok().and_then(|map| {
                  if map.get(message_id) == Some(&0) {
                     map.revision(message_id)
                  } else {
                     None
                  }
               }) else {
                  continue;
               };
               let Some(author) = crate::js::ui::cached_author(message_id) else {
                  continue;
               };
               let stored = AUTHORS
                  .write()
                  .is_ok_and(|mut map| map.replace_at(message_id, revision, author).is_some());
               // Queues the decorations, or redraws with ones already known.
               if stored && HEADERS.lookup(author).is_some() {
                  redraw();
               }
            }
         });
      tx
   })
}

/// Messages whose header rendered while `message-header` decorators were on,
/// so their decorations draw there and not under the content.
static WITH_HEADER: LazyLock<RwLock<BoundedCache<()>>> =
   LazyLock::new(|| RwLock::new(BoundedCache::new(MAX_AUTHORS)));

/// Whether anything draws in message headers.
fn active() -> bool {
   HEADERS.active() || phoenix_runtime::wasm_decorates(Decoration::MessageHeader)
}

/// Whether `message_id`'s header rendered, which takes its `message-header`
/// decorations.
pub fn has_header(message_id: u64) -> bool {
   WITH_HEADER
      .read()
      .is_ok_and(|seen| seen.contains_key(message_id))
}

/// What the header decorations drew for `message_id`'s author, then what
/// `message-header` decorators drew for the message itself, queueing what is
/// unknown.
fn drawn_for_message(message_id: u64) -> Vec<RenderedAccessory> {
   if message_id < MIN_SNOWFLAKE {
      return Vec::new();
   }
   let mut drawn = if HEADERS.active() {
      author_of(message_id)
         .and_then(|author| HEADERS.lookup(author))
         .unwrap_or_default()
   } else {
      Vec::new()
   };
   if phoenix_runtime::wasm_decorates(Decoration::MessageHeader) {
      if !has_header(message_id)
         && let Ok(mut seen) = WITH_HEADER.write()
      {
         seen.insert(message_id, ());
      }
      drawn.extend(accessories::header_items(message_id));
   }
   drawn
}

/// The icons the header decorations drew for `message_id`'s author.
#[cfg(arm64_desktop)]
fn icons_for_message(message_id: u64) -> Vec<(&'static str, Option<u32>)> {
   drawn_for_message(message_id)
      .into_iter()
      .flat_map(|item| item.icons)
      .map(|icon| (icon.path(), icon.color))
      .collect()
}

/// What the header decorations drew for the author of the message at
/// `frame`, queueing what is unknown.
fn drawn(symbols: &Symbols, site: usize, frame: *const u8) -> Vec<RenderedAccessory> {
   let Some(&slot) = symbols.slots.get(site) else {
      return Vec::new();
   };
   // SAFETY: the builder keeps the message id at `[frame+slot]` at the call.
   let message_id = unsafe { frame.add(slot).cast::<u64>().read_unaligned() };
   drawn_for_message(message_id)
}

/// Appends `icons` to `node`, each in a `size` px box.
fn append_icons(
   mut node: *mut c_void,
   svg_new: SvgNewFn,
   push_svg: PushSvgFn,
   svg_color: usize,
   size: f32,
   icons: Vec<(&'static str, Option<u32>)>,
) -> *mut c_void {
   for (path, color) in icons {
      let mut leaf = [0u64; LEAF_WORDS];
      let leaf = leaf.as_mut_ptr().cast::<u8>();
      // SAFETY: `leaf` has room for the node SVG leaf; Discord copies `path`
      // into its own string, and `push_svg` moves the leaf into the node and
      // returns the node's handle, which may be a fresh clone.
      unsafe {
         svg_new(leaf, path.as_ptr(), path.len(), size);
         if let Some(argb) = color {
            leaf.add(svg_color).cast::<u32>().write_unaligned(1);
            leaf
               .add(svg_color + 4)
               .cast::<u32>()
               .write_unaligned(accessories::argb_to_rgba(argb));
         }
         node = push_svg(node, leaf);
      }
      if node.is_null() {
         break;
      }
   }
   node
}

/// Adds `text` to `node` as a node of its own, in the name's typography and
/// `color` or the header's.
fn append_text(
   node: *mut c_void,
   child_node: ChildNodeFn,
   fns: &TextFns,
   text: &str,
   color: Option<u32>,
) -> *mut c_void {
   let text = SmolStr::new(text);
   // SAFETY: runs on the render thread inside the header builder, where
   // Discord makes its own nodes; each call takes a live handle and returns
   // one, and `push_text` moves the 24 bytes of a `SmolStr` that owns nothing.
   unsafe {
      let mut piece = (fns.new)();
      if !piece.is_null()
         && let Some(name) = &fns.style
      {
         piece = (name.typography)(piece, name.style);
         if !piece.is_null() {
            piece = (name.line_height)(piece, name.scale.apply(name.height));
         }
      }
      if !piece.is_null()
         && let Some(argb) = color
      {
         piece = (fns.color)(piece, accessories::argb_to_rgba(argb));
      }
      if !piece.is_null() {
         piece = (fns.push)(piece, &raw const text);
      }
      if piece.is_null() {
         node
      } else {
         child_node(node, piece)
      }
   }
}

/// `child_node` adding the name wrapper, then the decorations' icons, or
/// their text where they drew none. The island hands it what the builder's
/// frame slots are addressed from as `frame`.
unsafe extern "C" fn name_detour<const SITE: usize>(
   node: *mut c_void,
   child: *mut c_void,
   frame: *const u8,
) -> *mut c_void {
   let Some(symbols) = SYMBOLS.get() else {
      return node;
   };
   // SAFETY: forwards `child_node`'s own arguments.
   let node = unsafe { (symbols.nodes.child_node)(node, child) };
   if !active() || node.is_null() || frame.is_null() {
      return node;
   }
   let Ok(drawn) = std::panic::catch_unwind(|| drawn(symbols, SITE, frame)) else {
      return node;
   };
   append_drawn(
      &symbols.nodes,
      node,
      drawn,
      header_icon_size(&symbols.nodes),
      true,
   )
}

/// The box header icons get: the name's line height, or [`ICON_SIZE`] where
/// that is unknown.
fn header_icon_size(nodes: &Nodes) -> f32 {
   nodes
      .text
      .as_ref()
      .and_then(|fns| fns.style.as_ref())
      .map_or(ICON_SIZE, |style| style.height)
}

/// Appends `drawn` to `node` as the member list's name builder hook does, its
/// icons in `icon_size` px boxes, or leaves it as it is before the header
/// hooks are in.
#[cfg(x86_desktop)]
pub fn append_to_node(
   node: *mut c_void,
   drawn: Vec<RenderedAccessory>,
   icon_size: f32,
) -> *mut c_void {
   SYMBOLS.get().map_or(node, |symbols| {
      append_drawn(&symbols.nodes, node, drawn, icon_size, false)
   })
}

/// Appends the decorations' icons to `node` in `icon_size` px boxes, or their
/// text where they drew none, and returns the node's handle. With
/// `pad_icons`, icons also get a space after them, before text or whatever
/// follows: the header's name carries the gap before the next thing in the
/// row (the guild tag), so icons placed after the name would otherwise touch
/// it. Member rows space their children themselves.
fn append_drawn(
   nodes: &Nodes,
   mut node: *mut c_void,
   drawn: Vec<RenderedAccessory>,
   icon_size: f32,
   pad_icons: bool,
) -> *mut c_void {
   // The name keeps its own gap, so only text right after other text needs one.
   // SVG leaves keep none, so icons right after any text get a space first.
   let mut after_text = false;
   let mut after_icons = false;
   let mut first = true;
   for item in drawn {
      // A tint-only decoration draws nothing here, so it must not change the
      // spacing around the items that do.
      if item.icons.is_empty() && item.text.is_empty() {
         continue;
      }
      if let Some(fns) = &nodes.text
         && (first || after_text)
         && (!item.icons.is_empty() || item.text.is_empty())
      {
         node = append_text(node, nodes.child_node, fns, " ", None);
         if node.is_null() {
            return node;
         }
      }
      first = false;
      node = match &nodes.text {
         Some(fns) if item.icons.is_empty() && !item.text.is_empty() => {
            let text = if after_text || (pad_icons && after_icons) {
               format!(" {}", item.text)
            } else {
               item.text
            };
            after_text = true;
            after_icons = false;
            append_text(node, nodes.child_node, fns, &text, item.color)
         },
         _ => {
            after_text = false;
            after_icons = !item.icons.is_empty();
            append_icons(
               node,
               nodes.svg_new,
               nodes.push_svg,
               nodes.svg_color,
               icon_size,
               item
                  .icons
                  .into_iter()
                  .map(|icon| (icon.path(), icon.color))
                  .collect(),
            )
         },
      };
      if node.is_null() {
         return node;
      }
   }
   if pad_icons
      && after_icons
      && let Some(fns) = &nodes.text
   {
      node = append_text(node, nodes.child_node, fns, " ", None);
   }
   node
}

/// Message header decorations on arm64
/// ([`phoenix_sigs::locate::header::message_header`]).
#[cfg(arm64_desktop)]
pub mod arm64 {
   use std::{
      cell::Cell,
      ffi::c_void,
      sync::OnceLock,
   };

   use phoenix_hook::image::{
      Image,
      sret_caller,
   };

   use super::{
      ChildNodeFn,
      LEAF_WORDS,
      Nodes,
      PushSvgFn,
      RenderedAccessory,
      SvgNewFn,
      accessories,
      active,
      append_drawn,
      append_icons,
      append_text,
      header_icon_size,
      icons_for_message,
      name_tint,
   };
   #[cfg(target_os = "macos")]
   use super::text_fns;

   type NameProducerFn = unsafe extern "C" fn(
      usize,
      usize,
      usize,
      usize,
      usize,
      usize,
      usize,
      usize,
      f64,
      f64,
      f64,
      f64,
      f64,
      f64,
      f64,
      f64,
      usize,
      usize,
      usize,
      usize,
      usize,
      usize,
      usize,
      usize,
   ) -> *mut c_void;

   struct Symbols {
      orig_name: NameProducerFn,
      /// Builds on the original `child_node`, which is hooked.
      nodes:     Nodes,
      /// Whether the producer's fourth argument is the name's color.
      tints:     bool,
   }

   static SYMBOLS: OnceLock<Symbols> = OnceLock::new();

   std::thread_local! {
      static LAST_NAME_NODE: Cell<usize> = const { Cell::new(0) };
   }

   /// Clears any pending name node so an unmatched row cannot leak its pointer
   /// into a later row's `child_node` call.
   pub fn clear_last_name_node() {
      LAST_NAME_NODE.set(0);
   }

   pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
      let header = match crate::located::HEADER.get(ix) {
         Ok(header) => header,
         Err(err) => {
            log::warn!("desktop headers: {err}, skipping");
            return;
         },
      };
      let Some(name_producer) = header.shared_producer() else {
         log::warn!("desktop headers: no header name calls, skipping");
         return;
      };
      if header.svg.size > LEAF_WORDS * 8 {
         log::warn!(
            "desktop headers: the node SVG leaf is {:#x} bytes, skipping",
            header.svg.size
         );
         return;
      }
      let tints = crate::located::get("header::name_color", || {
         phoenix_sigs::locate::header::name_color(ix, &header)
      })
      .inspect_err(|err| log::warn!("desktop headers: {err}, names keep their color"))
      .is_ok_and(|color| color.producers.contains(&name_producer));
      let Some(svg_new_thunk) = sret_caller(header.svg.new) else {
         log::warn!("desktop headers: no memory for svg_new thunk");
         return;
      };
      // SAFETY: runs from `prepare` before Discord threads execute.
      let Some(orig_name) = (unsafe {
         crate::hook::<NameProducerFn>(
            image,
            name_producer,
            name_producer_detour as *const () as usize,
            "desktop headers: name producer hook failed",
         )
      }) else {
         return;
      };
      // SAFETY: runs from `prepare` before Discord threads execute.
      let Some(orig_child) = (unsafe {
         crate::hook::<ChildNodeFn>(
            image,
            header.child_node,
            child_node_detour as *const () as usize,
            "desktop headers: child_node hook failed",
         )
      }) else {
         return;
      };
      // `header::node_text` finds no `node_new` on Windows arm64, and circus
      // checks it on macOS alone.
      #[cfg(target_os = "macos")]
      let text = text_fns(ix);
      #[cfg(not(target_os = "macos"))]
      let text = None;
      // SAFETY: `sret_caller` thunk and `push_svg` match Discord's signatures.
      let symbols = unsafe {
         Symbols {
            orig_name,
            nodes: Nodes {
               child_node: orig_child,
               svg_new: std::mem::transmute::<usize, SvgNewFn>(svg_new_thunk),
               push_svg: std::mem::transmute::<usize, PushSvgFn>(header.svg.push),
               svg_color: header.svg.color,
               text,
            },
            tints,
         }
      };
      let _ = SYMBOLS.set(symbols);
      log::info!(
         "desktop headers: hooked name @ {:#x} and child_node @ {:#x}",
         name_producer,
         header.child_node
      );
   }

   #[allow(clippy::too_many_arguments)]
   unsafe extern "C" fn name_producer_detour(
      a0: usize,
      a1: usize,
      a2: usize,
      a3: usize,
      a4: usize,
      a5: usize,
      a6: usize,
      a7: usize,
      f0: f64,
      f1: f64,
      f2: f64,
      f3: f64,
      f4: f64,
      f5: f64,
      f6: f64,
      f7: f64,
      s0: usize,
      s1: usize,
      s2: usize,
      s3: usize,
      s4: usize,
      s5: usize,
      s6: usize,
      s7: usize,
   ) -> *mut c_void {
      let Some(symbols) = SYMBOLS.get() else {
         return std::ptr::null_mut();
      };
      let tint = symbols
         .tints
         .then(|| std::panic::catch_unwind(name_tint).ok().flatten())
         .flatten();
      let a3 = tint
         .as_ref()
         .map_or(a3, |tint| std::ptr::from_ref(tint).addr());
      // SAFETY: forwards every register and stack word to the original builder,
      // the color swapped for one of the same layout that outlives the call.
      let ret = unsafe {
         (symbols.orig_name)(
            a0, a1, a2, a3, a4, a5, a6, a7, f0, f1, f2, f3, f4, f5, f6, f7, s0, s1, s2, s3, s4, s5,
            s6, s7,
         )
      };
      if active() && !ret.is_null() {
         LAST_NAME_NODE.set(ret as usize);
      }
      ret
   }

   /// Appends `drawn` to `node` as the member list's name add hook does, its
   /// icons in `icon_size` px boxes, or leaves it as it is before the header
   /// hooks are in.
   pub fn append_to_node(
      node: *mut c_void,
      drawn: Vec<RenderedAccessory>,
      icon_size: f32,
   ) -> *mut c_void {
      SYMBOLS.get().map_or(node, |symbols| {
         append_drawn(&symbols.nodes, node, drawn, icon_size, false)
      })
   }

   unsafe extern "C" fn child_node_detour(node: *mut c_void, child: *mut c_void) -> *mut c_void {
      let Some(symbols) = SYMBOLS.get() else {
         return node;
      };
      // SAFETY: forwards `child_node`'s own arguments.
      let node = unsafe { (symbols.nodes.child_node)(node, child) };
      let last = LAST_NAME_NODE.get();
      if last == 0 || child as usize != last {
         return node;
      }
      LAST_NAME_NODE.set(0);
      if !active() || node.is_null() {
         return node;
      }
      let message_id = accessories::current_rendering_message_id();
      let Ok(icons) = std::panic::catch_unwind(|| icons_for_message(message_id)) else {
         return node;
      };
      let drew = !icons.is_empty();
      let node = append_icons(
         node,
         symbols.nodes.svg_new,
         symbols.nodes.push_svg,
         symbols.nodes.svg_color,
         header_icon_size(&symbols.nodes),
         icons,
      );
      // The same space after the icons as `name_detour` leaves before the
      // guild tag.
      match &symbols.nodes.text {
         Some(fns) if drew && !node.is_null() => {
            append_text(node, symbols.nodes.child_node, fns, " ", None)
         },
         _ => node,
      }
   }
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn smol_str_inlines_short_text_and_borrows_long_text() {
      let short = SmolStr::new("wumpus");
      assert_eq!(short.0[0], 6);
      assert_eq!(&short.0[1..7], b"wumpus");
      assert!(short.0[7..].iter().all(|&byte| byte == 0));

      let text = "a".repeat(SmolStr::INLINE + 1);
      let long = SmolStr::new(&text);
      assert_eq!(long.0[0], SmolStr::STATIC);
      let len = usize::from_ne_bytes(long.0[16..].try_into().unwrap());
      let ptr = usize::from_ne_bytes(long.0[8..16].try_into().unwrap()) as *const u8;
      // SAFETY: the bytes hold an interned `&'static str` of `len` bytes.
      assert_eq!(
         unsafe { std::slice::from_raw_parts(ptr, len) },
         text.as_bytes()
      );

      let cut = SmolStr::new(&"é".repeat(SmolStr::MAX));
      let len = usize::from_ne_bytes(cut.0[16..].try_into().unwrap());
      assert_eq!(len, SmolStr::MAX);
   }
}
