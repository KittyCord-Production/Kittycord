//! Gives still image attachments, linked images and inline videos Discord's
//! native GIF favorite star.
//!
//! Promoted still images take Discord's animated media component, the only
//! attachment component that draws the star. The inline video player's render
//! only asks for the star in the animated branch (muted, looping GIF videos),
//! so the player branch's root gets the same accessory, in a hover layer,
//! before it is finished. An unplayed video's poster has no `App` for the star
//! selector, so its cover gets a component node whose closure Discord calls
//! with one while rendering. No player is built.

use std::{
   borrow::Cow,
   cell::Cell,
   collections::HashSet,
   ffi::c_void,
   hash::{
      DefaultHasher,
      Hash,
      Hasher,
   },
   mem::MaybeUninit,
   sync::{
      LazyLock,
      Mutex,
      OnceLock,
      PoisonError,
      atomic::{
         AtomicBool,
         Ordering,
      },
   },
};

use phoenix_hook::image::Image;
use phoenix_sigs::locate::favorite_media::{
   AnimatedTest,
   ClickFlag,
   FavoriteMedia,
   GIF_CAP,
   GifLayout,
   POSTER_CONTEXT_CAP,
   POSTER_ELEMENT_CAP,
   PosterComponent,
   PosterContext,
   PosterStar,
   VIDEO_DIV_CAP,
   VideoContext,
};

use crate::gpui::{
   self,
   RawAnyElement,
   RcFnVtbl,
   Scratch,
};

type BuildFn = unsafe extern "C" fn(*mut u8, usize, usize, usize, usize) -> *mut u8;
type StringFn = unsafe extern "C" fn(*mut u8, *const u8, usize) -> *mut u8;
type AccessoryFn =
   unsafe extern "C" fn(*mut u8, usize, *const u8, usize, u8, u8, u8, usize) -> *mut u8;
type AnimatedFn = unsafe extern "C" fn(*const u8, usize, *const u8, usize, u8) -> bool;
type ExtensionFn = unsafe extern "C" fn(*const u8, usize, *const u8, usize) -> bool;
type RenderFn = unsafe extern "C" fn(
   usize,
   usize,
   *const u8,
   f32,
   f32,
   f32,
   usize,
   u8,
   u8,
   u8,
   u8,
   u8,
   u8,
   usize,
   usize,
   u8,
   usize,
) -> usize;
/// `(builder, clickable, captures)`, the captures holding the `MediaItem`
/// second.
type ClickFn = unsafe extern "C" fn(usize, u8, *const usize) -> usize;
type ClickPointerFn = unsafe extern "C" fn(usize, *const usize) -> usize;
type VideoRenderFn = unsafe extern "C" fn(*mut u8, *mut u8, usize, usize) -> *mut u8;
type FinishFn = unsafe extern "C" fn(*mut u8, *mut u8) -> *mut u8;
type ChildrenFn = unsafe extern "C" fn(*mut u8, *mut u8, *mut u8) -> *mut u8;
/// `(cover, id, len) -> cover` or `(cover, child) -> cover`.
type CoverFn = unsafe extern "C" fn(usize, usize, usize) -> usize;
type ComponentFn = unsafe extern "C" fn(
   *mut u8,
   *const u8,
   usize,
   *mut gpui::RcInner,
   *const RcFnVtbl,
   usize,
) -> *mut u8;
/// `(out, &id, rc, vtable, node) -> out`, moving the id.
type IdComponentFn =
   unsafe extern "C" fn(*mut u8, *const u8, *mut gpui::RcInner, *const RcFnVtbl, usize) -> *mut u8;
type PushFn = unsafe extern "C" fn(usize, *mut u8) -> usize;
type CloneFn = unsafe extern "C" fn(*mut u8, *const u8) -> *mut u8;
type ContextDropFn = unsafe extern "C" fn(*mut u8);
type ProviderFn = unsafe extern "Rust" fn(usize) -> (*const u8, *const usize);

static ORIGINAL: OnceLock<BuildFn> = OnceLock::new();
static ACCESSORY: OnceLock<AccessoryFn> = OnceLock::new();
static ANIMATED: OnceLock<AnimatedFn> = OnceLock::new();
static EXTENSION: OnceLock<ExtensionFn> = OnceLock::new();
static RENDER: OnceLock<RenderFn> = OnceLock::new();
static CLICK: OnceLock<ClickFn> = OnceLock::new();
static CLICK_POINTER: OnceLock<ClickPointerFn> = OnceLock::new();
static VIDEO_RENDER: OnceLock<VideoRenderFn> = OnceLock::new();
static FINISH: OnceLock<FinishFn> = OnceLock::new();
static COVER: OnceLock<CoverFn> = OnceLock::new();
static FOUND: OnceLock<FavoriteMedia> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(false);
/// Set once a star layer fails past the support checks, so the leaked Div and
/// star happen once.
static BROKEN: AtomicBool = AtomicBool::new(false);

/// URL hashes of still images promoted to animated items, whose favorite
/// metadata this module supplied.
static PROMOTED: LazyLock<Mutex<HashSet<u64>>> = LazyLock::new(Mutex::default);
// ponytail: cleared wholesale past this size, an LRU if long sessions lose
// stars.
const MAX_PROMOTED: usize = 4096;
const POSITION_ABSOLUTE: u8 = 1;

/// `Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>`'s vtable for a poster's
/// [`Star`]. Discord only calls `Fn::call`, so a `call_once` would leak it.
static STAR_VTABLE: RcFnVtbl = RcFnVtbl {
   drop_in_place: drop_star as *const c_void,
   ..RcFnVtbl::for_u64(call_star as *const c_void)
};

/// The attachment renderer's arguments while it runs on this thread.
#[derive(Clone, Copy)]
struct Media {
   id:      usize,
   item:    *const u8,
   context: *const u8,
   width:   f32,
   height:  f32,
}

thread_local! {
   static RENDERING_MEDIA: Cell<Option<Media>> = const { Cell::new(None) };
   /// The component and app of the video render on this thread.
   static RENDERING_VIDEO: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   let found = match crate::located::FAVORITE_MEDIA.get(ix) {
      Ok(found) => found,
      Err(err) => {
         log::warn!("favorite media: {err}");
         return;
      },
   };
   let _ = FOUND.set(found);
   // Installation runs before Discord starts its threads, and each locator
   // checks the ABI its detour below takes.
   // SAFETY: the renderer reads exactly seventeen arguments, three of them
   // floats, a byte flag in the thirteenth, and the MediaItem animation.
   if let Some(orig) = unsafe {
      crate::hook_sret(
         image,
         found.render,
         render as *const () as usize,
         "favorite media render",
      )
   } {
      let _ = RENDER.set(orig);
   }
   match found.click_flag {
      // SAFETY: the wrapper tied to the renderer's inverted playback flag
      // takes a builder, that byte, and a pointer to its captures.
      ClickFlag::Byte => unsafe {
         if let Some(orig) = crate::hook_sret(
            image,
            found.clickable,
            clickable as *const () as usize,
            "favorite media click",
         ) {
            let _ = CLICK.set(orig);
         }
      },
      // SAFETY: the wrapper's callee takes a builder and captures led by a
      // pointer to that byte.
      ClickFlag::Pointer => unsafe {
         if let Some(orig) = crate::hook_sret(
            image,
            found.clickable,
            clickable_pointer as *const () as usize,
            "favorite media click",
         ) {
            let _ = CLICK_POINTER.set(orig);
         }
      },
   }
   install_video(image, &found);
   install_poster(image, &found);
   // SAFETY: the builder returns the Vec layout the locator validated.
   if let Some(orig) = unsafe {
      crate::hook_sret(
         image,
         found.build,
         build as *const () as usize,
         "favorite media",
      )
   } {
      let _ = ORIGINAL.set(orig);
   }
   // The builder's one attachment call to its animated format test (`gif`,
   // `webp` or `avif` up to build 2383, `gif` or the animated flag on 2498),
   // and the embed helper's call to the same test, which decides for linked
   // images.
   for site in [found.animated_call, found.embed_animated_call] {
      match found.animated_test {
         // SAFETY: the test takes two borrowed strs and a flag.
         AnimatedTest::Pick => unsafe {
            if let Some(orig) = crate::hook_call(
               image,
               site,
               animated as *const () as usize,
               "favorite media animated",
            ) {
               let _ = ANIMATED.set(orig);
            }
         },
         // SAFETY: the test takes the URL and the `gif` extension as strs.
         AnimatedTest::Extension => unsafe {
            if let Some(orig) = crate::hook_call(
               image,
               site,
               animated_extension as *const () as usize,
               "favorite media animated",
            ) {
               let _ = EXTENSION.set(orig);
            }
         },
      }
   }
   // SAFETY: the native accessory selector's arguments for this build's
   // calling convention.
   if let Some(orig) = unsafe {
      crate::hook_sret(
         image,
         found.accessory,
         accessory as *const () as usize,
         "favorite media accessory",
      )
   } {
      let _ = ACCESSORY.set(orig);
   }
   if ready() {
      log::info!("favorite media: native star hooks installed");
   }
}

fn install_video(image: &Image<'static>, found: &FavoriteMedia) {
   let Some(video) = &found.video else {
      log::warn!("favorite video: not located on this build, inline players get no star");
      return;
   };
   // SAFETY: the locator ties this site to the player branch's `into_any` on
   // the render's return slot, `(out, root)`.
   let Some(orig) = (unsafe {
      crate::hook_call(
         image,
         video.finish,
         finish as *const () as usize,
         "favorite video finish",
      )
   }) else {
      return;
   };
   let _ = FINISH.set(orig);
   // SAFETY: the locator found this render through its component, window and
   // app arguments after the return slot.
   if let Some(orig) = unsafe {
      crate::hook_sret(
         image,
         video.render,
         video_render as *const () as usize,
         "favorite video render",
      )
   } {
      let _ = VIDEO_RENDER.set(orig);
      log::info!("favorite media: video star hooks installed");
   }
}

fn install_poster(image: &Image<'static>, found: &FavoriteMedia) {
   let Some(poster) = &found.poster else {
      log::warn!("favorite poster: not located on this build, posters get no star");
      return;
   };
   // SAFETY: the locator checked this call returns the cover it takes first,
   // with at most two more integer arguments, which the detour passes on.
   if let Some(orig) = unsafe {
      crate::hook_call(
         image,
         poster.cover,
         cover as *const () as usize,
         "favorite poster",
      )
   } {
      let _ = COVER.set(orig);
   }
}

pub fn ready() -> bool {
   ORIGINAL.get().is_some()
      && (ANIMATED.get().is_some() || EXTENSION.get().is_some())
      && ACCESSORY.get().is_some()
      && RENDER.get().is_some()
      && (CLICK.get().is_some() || CLICK_POINTER.get().is_some())
}

pub fn enable(on: bool) {
   ENABLED.store(on, Ordering::Release);
}

/// A `GifFavorite`'s values: the URL Discord keys it by, its source, size
/// and whether it is a video.
struct Favorite<'a> {
   key:    Cow<'a, [u8]>,
   src:    Cow<'a, [u8]>,
   width:  u32,
   height: u32,
   video:  bool,
}

impl<'a> Favorite<'a> {
   /// A favorite for media at `src`, keyed by its cdn URL where `src` is the
   /// media proxy's.
   fn of_src(src: &'a [u8], width: u32, height: u32, video: bool) -> Self {
      const PROXY: &[u8] = b"https://media.discordapp.net/attachments/";
      const CDN: &[u8] = b"https://cdn.discordapp.com/attachments/";
      let key = src
         .strip_prefix(PROXY)
         .map_or(Cow::Borrowed(src), |rest| Cow::Owned([CDN, rest].concat()));
      Self {
         key,
         src: Cow::Borrowed(src),
         width,
         height,
         video,
      }
   }

   /// The values of the live `GifFavorite` at `at`.
   ///
   /// # Safety
   ///
   /// `at` is a live `GifFavorite` with `layout`, outliving `'a`.
   unsafe fn read(at: *const u8, layout: &GifLayout) -> Option<Self> {
      // SAFETY: the caller's guarantees.
      unsafe {
         Some(Self {
            key:    Cow::Borrowed(http_string(at.add(layout.url))?),
            src:    Cow::Borrowed(http_string(at.add(layout.src))?),
            width:  at.add(layout.width).cast::<u32>().read_unaligned(),
            height: at.add(layout.height).cast::<u32>().read_unaligned(),
            video:  at.add(layout.video).read() != 0,
         })
      }
   }

   fn into_owned(self) -> Favorite<'static> {
      Favorite {
         key:    Cow::Owned(self.key.into_owned()),
         src:    Cow::Owned(self.src.into_owned()),
         width:  self.width,
         height: self.height,
         video:  self.video,
      }
   }

   /// A `GifFavorite` whose Strings borrow these values, for the star
   /// selector, which only reads and copies them.
   fn borrowed(&self, layout: &GifLayout) -> Scratch<GIF_CAP> {
      let mut out = Scratch::zeroed();
      let strings = [
         (Some(layout.url), &self.key),
         (Some(layout.src), &self.src),
         (layout.gif_src, &self.src),
      ];
      for (at, string) in strings {
         if let Some(at) = at {
            out.put(at, [string.len(), string.as_ptr() as usize, string.len()]);
         }
      }
      out.put(layout.width, self.width);
      out.put(layout.height, self.height);
      out.put(layout.video, u8::from(self.video));
      out
   }

   /// Writes these values over the absent `GifFavorite` at `at`, as Strings
   /// Discord owns.
   ///
   /// # Safety
   ///
   /// `at` holds `layout.size` writable bytes owning nothing, and `clone` is
   /// Discord's `String::from(&str)`.
   unsafe fn write(&self, at: *mut u8, layout: &GifLayout, clone: StringFn) {
      // SAFETY: the caller's guarantees; the constructor copies each slice.
      unsafe {
         at.write_bytes(0, layout.size);
         clone(at.add(layout.url), self.key.as_ptr(), self.key.len());
         clone(at.add(layout.src), self.src.as_ptr(), self.src.len());
         if let Some(gif_src) = layout.gif_src {
            clone(at.add(gif_src), self.src.as_ptr(), self.src.len());
         }
         at.add(layout.width)
            .cast::<u32>()
            .write_unaligned(self.width);
         at.add(layout.height)
            .cast::<u32>()
            .write_unaligned(self.height);
         at.add(layout.video).write(u8::from(self.video));
      }
   }
}

fn key(url: &[u8]) -> u64 {
   let mut hasher = DefaultHasher::new();
   url.hash(&mut hasher);
   hasher.finish()
}

fn promote(url: &[u8]) {
   let mut set = PROMOTED.lock().unwrap_or_else(PoisonError::into_inner);
   if set.len() >= MAX_PROMOTED {
      set.clear();
   }
   set.insert(key(url));
}

/// Whether `url` is a still image promoted here, so its favorite metadata is
/// ours rather than Discord's.
fn is_promoted(url: &[u8]) -> bool {
   PROMOTED
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .contains(&key(url))
}

fn promoted_image(item: *const u8, found: &FavoriteMedia) -> bool {
   // SAFETY: the renderer borrows a live MediaItem whose kind and URL offsets
   // the locator bounded within its stride.
   !item.is_null()
      && unsafe {
         item.add(found.kind).read() == found.image_kind
            && http_string(item.add(found.url)).is_some_and(is_promoted)
      }
}

/// Discord renders the GIF star only from its animated media component, which
/// it picks for attachments this test calls animated. Still attachments pass,
/// so they take that component with their own URL.
extern "C" fn animated(
   url: *const u8,
   url_len: usize,
   proxy: *const u8,
   proxy_len: usize,
   flagged: u8,
) -> bool {
   // SAFETY: forwards the builder's arguments unchanged.
   let original = unsafe { ANIMATED.wait()(url, url_len, proxy, proxy_len, flagged) };
   if original || !ENABLED.load(Ordering::Acquire) {
      return original;
   }
   // Discord's test reads the first URL unless it is empty.
   let (url, len) = if url_len == 0 {
      (proxy, proxy_len)
   } else {
      (url, url_len)
   };
   if url.is_null() || len > 64 * 1024 {
      return false;
   }
   // SAFETY: the builder passes a live, initialized URL slice.
   still_image(unsafe { std::slice::from_raw_parts(url, len) })
}

/// [`animated`] for builds whose caller picks the URL and passes `gif`.
extern "C" fn animated_extension(
   url: *const u8,
   url_len: usize,
   ext: *const u8,
   ext_len: usize,
) -> bool {
   // SAFETY: forwards the builder's arguments unchanged.
   let original = unsafe { EXTENSION.wait()(url, url_len, ext, ext_len) };
   if original || !ENABLED.load(Ordering::Acquire) || url.is_null() || url_len > 64 * 1024 {
      return original;
   }
   // SAFETY: the builder passes a live, initialized URL slice.
   still_image(unsafe { std::slice::from_raw_parts(url, url_len) })
}

fn still_image(url: &[u8]) -> bool {
   const STILLS: [&[u8]; 10] = [
      b"png", b"jpg", b"jpeg", b"jfif", b"webp", b"bmp", b"tif", b"tiff", b"heic", b"heif",
   ];
   let path = url
      .split(|&b| b == b'?' || b == b'#')
      .next()
      .unwrap_or_default();
   path.iter().rposition(|&b| b == b'.').is_some_and(|dot| {
      STILLS
         .iter()
         .any(|still| path[dot + 1..].eq_ignore_ascii_case(still))
   })
}

extern "C" fn accessory(
   out: *mut u8,
   window: usize,
   favorite: *const u8,
   id: usize,
   format: u8,
   allowed: u8,
   selected: u8,
   context: usize,
) -> *mut u8 {
   let enabled = ENABLED.load(Ordering::Acquire) && !favorite.is_null();
   let found = FOUND.get();
   if enabled && allowed == 0 && selected == 0 && found.is_some_and(|found| ours(favorite, found)) {
      // Discord shows its GIF badge here, which media we added stars to lack.
      // SAFETY: `out` is the selector's Option<AnyElement> slot, None when
      // zero.
      unsafe { out.cast::<u64>().write_unaligned(0) };
      return out;
   }
   // The selector only accepts GIF metadata, so other formats pass as one.
   let format = match found {
      Some(found) if enabled => found.gif_format,
      _ => format,
   };
   // SAFETY: the arguments and metadata lifetime come from the original caller.
   unsafe {
      ACCESSORY.wait()(
         out, window, favorite, id, format, allowed, selected, context,
      )
   }
}

fn ours(favorite: *const u8, found: &FavoriteMedia) -> bool {
   // SAFETY: the selector borrows live GifFavorite metadata, whose source
   // String offset the locator verified.
   unsafe { http_string(favorite.add(found.gif.src)) }.is_some_and(is_promoted)
}

extern "C" fn build(
   out: *mut u8,
   context: usize,
   message: usize,
   options: usize,
   extra: usize,
) -> *mut u8 {
   // SAFETY: these are the unmodified arguments from Discord's builder call.
   let result = unsafe { ORIGINAL.wait()(out, context, message, options, extra) };
   if ENABLED.load(Ordering::Acquire)
      && !result.is_null()
      && let Some(found) = FOUND.get()
   {
      // SAFETY: the original has initialized this Vec and retains exclusive
      // ownership until this hook returns it to its caller.
      unsafe { populate(result, found) };
   }
   result
}

unsafe fn populate(vector: *mut u8, found: &FavoriteMedia) {
   // SAFETY: vector is the initialized Vec returned by the builder.
   let Some((items, len)) = (unsafe { raw_slice(vector, 1024) }) else {
      return;
   };
   // SAFETY: the locator identified the host's String::from(&str) constructor.
   // Its allocator must own strings later freed by Discord.
   let clone: StringFn = unsafe { std::mem::transmute(found.string_from_slice) };
   for index in 0..len {
      // SAFETY: index is within the live Vec and the locator verified its
      // stride.
      unsafe { populate_item(items.add(index * found.item_size), found, clone) };
   }
}

/// Gives a promoted still attachment the GIF metadata its star saves. Embeds
/// are left alone: Discord treats an embed with GIF metadata as a GIF embed,
/// which no longer opens the media viewer.
unsafe fn populate_item(item: *mut u8, found: &FavoriteMedia, clone: StringFn) {
   // SAFETY: the locator bounds all these fields within the live MediaItem, and
   // the favorite and animation start with their validated Option niches.
   let (favorite, promoted, width, height) = unsafe {
      (
         item.add(found.favorite),
         item.add(found.kind).read() == found.image_kind
            && item.add(found.animation).cast::<usize>().read_unaligned() != usize::MAX,
         dimension(item.add(found.width)),
         dimension(item.add(found.height)),
      )
   };
   // SAFETY: as above.
   if !promoted || unsafe { favorite.cast::<usize>().read_unaligned() } != usize::MAX {
      return;
   }
   let (Some(width), Some(height)) = (width, height) else {
      return;
   };
   // SAFETY: the locator confirms that the URL uses the host String layout.
   let Some(url) = (unsafe { http_string(item.add(found.url)) }) else {
      return;
   };
   promote(url);
   // SAFETY: the optional metadata was absent, so it owns no strings to drop,
   // and the parent MediaItem stays untouched until the writes finish.
   unsafe {
      Favorite::of_src(url, width, height, false).write(favorite, &found.gif, clone);
   }
}

unsafe fn dimension(field: *const u8) -> Option<u32> {
   // SAFETY: field is the validated native Option<u32>, with tag then value.
   unsafe {
      if field.cast::<u32>().read_unaligned() != 1 {
         return None;
      }
      let value = field.add(4).cast::<u32>().read_unaligned();
      (value > 0).then_some(value)
   }
}

#[expect(
   clippy::cast_possible_truncation,
   clippy::cast_sign_loss,
   reason = "clamped to a positive pixel size first"
)]
const fn pixels(value: f32) -> u32 {
   value.clamp(1.0, 16384.0).round() as u32
}

/// The pointer and length of the Vec or String at `at`, if it holds at most
/// `max` elements.
///
/// # Safety
///
/// `at` is a live Vec or String.
unsafe fn raw_slice(at: *const u8, max: usize) -> Option<(*mut u8, usize)> {
   // SAFETY: the caller's guarantees, a `(capacity, pointer, length)` triple.
   let (capacity, ptr, len) = unsafe {
      (
         at.cast::<usize>().read_unaligned(),
         at.add(8).cast::<*mut u8>().read_unaligned(),
         at.add(16).cast::<usize>().read_unaligned(),
      )
   };
   (!ptr.is_null() && len <= capacity && len <= max).then_some((ptr, len))
}

unsafe fn http_string<'a>(field: *const u8) -> Option<&'a [u8]> {
   // SAFETY: field is a native String borrowed from the live MediaItem.
   let (ptr, len) = unsafe { raw_slice(field, 64 * 1024) }.filter(|&(_, len)| len != 0)?;
   // SAFETY: the String's initialized bytes stay alive for this builder call.
   let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
   (bytes.starts_with(b"https://") || bytes.starts_with(b"http://")).then_some(bytes)
}

/// Discord drops the click that opens the media viewer for media playing
/// inline. A promoted still only plays to reach the GIF star, so it keeps it.
extern "C" fn clickable(builder: usize, clickable: u8, captures: *const usize) -> usize {
   let clickable = if clickable == 0
      && !captures.is_null()
      && ENABLED.load(Ordering::Acquire)
      // SAFETY: the wrapper's captures are live pointers, the MediaItem second.
      && FOUND.get().is_some_and(|found| promoted_image(unsafe { captures.add(1).read() } as *const u8, found))
   {
      1
   } else {
      clickable
   };
   // SAFETY: forwards Discord's arguments with only the click flag changed.
   unsafe { CLICK.wait()(builder, clickable, captures) }
}

/// [`clickable`] for builds that inline the wrapper, whose callee reads the
/// flag through the first capture.
extern "C" fn clickable_pointer(builder: usize, captures: *const usize) -> usize {
   // SAFETY: the captures lead with a pointer to the closure's own flag byte,
   // then hold the MediaItem third.
   unsafe {
      if !captures.is_null()
         && ENABLED.load(Ordering::Acquire)
         && let flag = captures.read() as *mut u8
         && !flag.is_null()
         && flag.read() == 0
         && FOUND
            .get()
            .is_some_and(|found| promoted_image(captures.add(2).read() as *const u8, found))
      {
         flag.write(1);
      }
      CLICK_POINTER.wait()(builder, captures)
   }
}

extern "C" fn render(
   message: usize,
   index: usize,
   item: *const u8,
   width: f32,
   height: f32,
   scale: f32,
   a7: usize,
   a8: u8,
   a9: u8,
   a10: u8,
   a11: u8,
   a12: u8,
   play: u8,
   a14: usize,
   a15: usize,
   a16: u8,
   context: usize,
) -> usize {
   let play = if play == 0
      && !item.is_null()
      && ENABLED.load(Ordering::Acquire)
      && FOUND.get().is_some_and(|found| promoted_image(item, found))
   {
      1
   } else {
      play
   };
   let media = Media {
      id: index,
      item,
      context: context as *const u8,
      width,
      height,
   };
   let outer = RENDERING_MEDIA.replace(Some(media));
   // SAFETY: forwards Discord's arguments, with playback requested only for a
   // still image whose animation is its own URL.
   let result = unsafe {
      RENDER.wait()(
         message, index, item, width, height, scale, a7, a8, a9, a10, a11, a12, play, a14, a15,
         a16, context,
      )
   };
   RENDERING_MEDIA.set(outer);
   result
}

/// Discord's GIF star for `metadata`, shown as if hovered, in a layer over the
/// whole media, transparent until the pointer is over it. Discord shows the
/// star on GIFs from a hover state that only their own tile sets, so the
/// layer gets a native hover style instead.
///
/// # Safety
///
/// `context` is a live accessory context, `metadata` a `GifFavorite` (whose
/// borrowed Strings the selector only reads and copies), `id` the media id
/// Discord passes with them and `app` the rendering `App`.
unsafe fn star_layer(
   context: *const u8,
   metadata: *const u8,
   id: usize,
   app: usize,
   found: &FavoriteMedia,
) -> Option<RawAnyElement> {
   if BROKEN.load(Ordering::Relaxed) || !gpui::supports_hover_style() || !gpui::supports_push_any()
   {
      return None;
   }
   let mut star = MaybeUninit::<RawAnyElement>::zeroed();
   // SAFETY: the caller's guarantees; the other arguments are the ones the
   // animated branch passes, with the star allowed and selected. The selector
   // writes an `Option<AnyElement>`, `None` when its first word is zero.
   let mut star = unsafe {
      std::mem::transmute::<usize, AccessoryFn>(found.accessory)(
         star.as_mut_ptr().cast(),
         context as usize,
         metadata,
         id,
         found.gif_format,
         1,
         1,
         app,
      );
      if star.as_ptr().cast::<u64>().read() == 0 {
         return None;
      }
      star.assume_init()
   };
   let mut layer = gpui::raw_div()?;
   gpui::style_div(&mut layer, |s| {
      s.set(s.at.position, POSITION_ABSOLUTE);
      s.lengths(&s.at.inset, gpui::gpui_px(0.0));
      s.float(s.at.opacity, 0.0);
   });
   let shown = |s: &gpui::Style| s.float(s.at.opacity, 1.0);
   if !gpui::hover_style(&mut layer, "sunbird-video-star", shown)
      || !gpui::push_any(&mut layer, &mut star)
   {
      // ponytail: leaks this Div and star, then stops trying.
      BROKEN.store(true, Ordering::Relaxed);
      log::warn!("favorite video: no native hover style");
      return None;
   }
   gpui::div_any(layer)
}

extern "C" fn video_render(out: *mut u8, component: *mut u8, window: usize, app: usize) -> *mut u8 {
   let outer = RENDERING_VIDEO.replace((component as usize, app));
   // SAFETY: forwards Discord's arguments unchanged.
   let result = unsafe { VIDEO_RENDER.wait()(out, component, window, app) };
   RENDERING_VIDEO.set(outer);
   result
}

extern "C" fn finish(out: *mut u8, root: *mut u8) -> *mut u8 {
   let (component, app) = RENDERING_VIDEO.get();
   if ENABLED.load(Ordering::Acquire)
      && component != 0
      && let Some(found) = FOUND.get()
   {
      // SAFETY: this call runs inside the render that recorded the component,
      // and `root` is its player branch's live root.
      unsafe { add_video_star(root, component as *const u8, app, found) };
   }
   // SAFETY: forwards Discord's arguments, `root` holding the same type.
   unsafe { FINISH.wait()(out, root) }
}

unsafe fn add_video_star(root: *mut u8, component: *const u8, app: usize, found: &FavoriteMedia) {
   let Some(video) = &found.video else {
      return;
   };
   // SAFETY: the locator read these offsets from the render's own accessory
   // call on the same component, whose context starts with its tag.
   let (context, favorite, id) = unsafe {
      let context = match video.context {
         VideoContext::Field(at) => component.add(at),
         VideoContext::Shared(at) => rc_value(
            component.add(at).cast::<*const u8>().read_unaligned(),
            component.add(at + 8).cast::<*const usize>().read_unaligned(),
         ),
      };
      if context.cast::<u32>().read_unaligned() == video.no_accessory {
         return;
      }
      (
         context,
         component.add(video.favorite),
         component.add(video.id).cast::<usize>().read_unaligned(),
      )
   };
   // SAFETY: the favorite is the component's validated Option<GifFavorite>.
   let star = if unsafe { favorite.cast::<usize>().read_unaligned() } == usize::MAX {
      // SAFETY: the source is the component's live String.
      let Some(src) = (unsafe { http_string(component.add(video.src)) }) else {
         return;
      };
      // SAFETY: the width and height are the component's f32 pair.
      let [width, height] = [0, 4].map(|at| {
         pixels(unsafe {
            component
               .add(video.size + at)
               .cast::<f32>()
               .read_unaligned()
         })
      });
      let metadata = Favorite::of_src(src, width, height, true).borrowed(&found.gif);
      // SAFETY: as below, with metadata borrowing `src`.
      unsafe { star_layer(context, metadata.as_ptr(), id, app, found) }
   } else {
      // SAFETY: the selector borrows the component's own metadata.
      unsafe { star_layer(context, favorite, id, app, found) }
   };
   let Some(mut layer) = star else {
      return;
   };
   let mut moved = Scratch::<VIDEO_DIV_CAP>::zeroed();
   // SAFETY: `children` moves the root (`div_size` bytes, within the buffer)
   // and the layer, a `Some(AnyElement)`, into `moved`; moving it back leaves
   // `root` live.
   unsafe {
      std::mem::transmute::<usize, ChildrenFn>(video.children)(
         moved.as_mut_ptr(),
         root,
         (&raw mut layer).cast(),
      );
      std::ptr::copy_nonoverlapping(moved.as_ptr(), root, video.div_size);
   }
}

/// The value of the `Rc<dyn _>` at `rc` with `vtable`.
///
/// # Safety
///
/// `rc` and `vtable` are a live `Rc<dyn _>`.
const unsafe fn rc_value(rc: *const u8, vtable: *const usize) -> *const u8 {
   // SAFETY: a `dyn` vtable holds drop, size, then align. An `Rc` value
   // follows its two counts, padded to its alignment.
   unsafe { rc.add(((vtable.add(2).read_unaligned() - 1) & !15) + 16) }
}

struct Star {
   context:  Scratch<POSTER_CONTEXT_CAP>,
   favorite: Favorite<'static>,
   id:       usize,
}

impl Drop for Star {
   fn drop(&mut self) {
      if let Some(poster) = FOUND.get().and_then(|found| found.poster.as_ref()) {
         let (PosterContext::Copied { drop, .. } | PosterContext::Shared { drop, .. }) =
            poster.context;
         // SAFETY: Discord's clone or provider filled the context in `new`.
         unsafe { std::mem::transmute::<usize, ContextDropFn>(drop)(self.context.as_mut_ptr()) };
      }
   }
}

impl Star {
   /// The accessory context, which starts with its tag.
   const fn accessory(&self, context: PosterContext) -> *const u8 {
      match context {
         PosterContext::Copied { .. } => self.context.as_ptr(),
         PosterContext::Shared { .. } => {
            // SAFETY: `new` wrote the `Rc<dyn _>` the Star owns.
            unsafe {
               let [rc, vtable] = self.context.as_ptr().cast::<[usize; 2]>().read_unaligned();
               rc_value(rc as *const u8, vtable as *const usize)
            }
         },
      }
   }

   /// # Safety
   ///
   /// `media` holds the running renderer's live item and accessory context.
   unsafe fn new(media: Media, found: &FavoriteMedia, poster: &PosterStar) -> Option<Box<Self>> {
      let item = media.item;
      if item.is_null() || media.context.is_null() {
         return None;
      }
      let video = found.video.as_ref()?;
      // SAFETY: a live MediaItem with the fields the locator validated.
      let favorite = unsafe {
         let favorite = item.add(found.favorite);
         if favorite.cast::<usize>().read_unaligned() == usize::MAX {
            let size = |field: usize, fallback: f32| {
               dimension(item.add(field)).unwrap_or_else(|| pixels(fallback))
            };
            Favorite::of_src(
               http_string(item.add(found.url))?,
               size(found.width, media.width),
               size(found.height, media.height),
               true,
            )
         } else {
            Favorite {
               video: true,
               ..Favorite::read(favorite, &found.gif)?
            }
         }
      };
      let mut star = Box::new(Self {
         context:  Scratch::zeroed(),
         favorite: favorite.into_owned(),
         id:       media.id,
      });
      match poster.context {
         // SAFETY: the clone writes `size` bytes, within the buffer.
         PosterContext::Copied { clone, .. } => unsafe {
            std::mem::transmute::<usize, CloneFn>(clone)(star.context.as_mut_ptr(), media.context);
         },
         // SAFETY: the locator read the provider's `&dyn _` and method from the
         // builder's own call on this context. The new `Rc` fits the buffer.
         PosterContext::Shared { data, method, .. } => unsafe {
            let provider = media.context.add(data).cast::<usize>().read_unaligned();
            let vtable = media.context.add(data + 8).cast::<*const u8>().read_unaligned();
            let method = vtable.add(method).cast::<usize>().read_unaligned();
            let (rc, rc_vtable) = std::mem::transmute::<usize, ProviderFn>(method)(provider);
            star.context.as_mut_ptr().cast::<[usize; 2]>().write_unaligned([
               rc as usize,
               rc_vtable as usize,
            ]);
         },
      }
      // SAFETY: the context starts with the tag the locator read. Dropping the
      // Star releases it.
      if unsafe { star.accessory(poster.context).cast::<u32>().read_unaligned() }
         == video.no_accessory
      {
         return None;
      }
      Some(star)
   }
}

extern "C" fn cover(node: usize, a: usize, b: usize) -> usize {
   // SAFETY: forwards Discord's arguments unchanged.
   let node = unsafe { COVER.wait()(node, a, b) };
   if !ENABLED.load(Ordering::Acquire) || !gpui::located() {
      return node;
   }
   let (Some(media), Some(found)) = (RENDERING_MEDIA.get(), FOUND.get()) else {
      return node;
   };
   // SAFETY: the renderer that recorded `media` is running, so it is live.
   unsafe { add_poster_star(node, media, found) }.unwrap_or(node)
}

unsafe fn add_poster_star(node: usize, media: Media, found: &FavoriteMedia) -> Option<usize> {
   let poster = found.poster.as_ref()?;
   // SAFETY: forwarded from the caller.
   let star = unsafe { Star::new(media, found, poster) }?;
   let key = format!("sunbird-star-{:x}", key(&star.favorite.src));
   // Discord frees the `Rc`, and drops the Star through `STAR_VTABLE`.
   let rc = gpui::alloc_rc_u64(Box::into_raw(star) as u64)?;
   let mut element = Scratch::<POSTER_ELEMENT_CAP>::zeroed();
   // SAFETY: the locator checked these; the component takes the Rc and node
   // (and moves the id the key helper made, or the fallback holding the boxed
   // node), and the push moves the `element_size`-byte component into the
   // cover.
   unsafe {
      let fallback =
         std::mem::transmute::<usize, unsafe extern "C" fn() -> usize>(poster.node_new)();
      match poster.component {
         PosterComponent::Str(component) => {
            std::mem::transmute::<usize, ComponentFn>(component)(
               element.as_mut_ptr(),
               key.as_ptr(),
               key.len(),
               rc,
               &raw const STAR_VTABLE,
               fallback,
            );
         },
         PosterComponent::Fallback { component, tag, .. } => {
            let mut boxed = Scratch::<POSTER_ELEMENT_CAP>::zeroed();
            let fallback = gpui::alloc_box_usize(fallback)?;
            boxed
               .as_mut_ptr()
               .cast::<[u64; 2]>()
               .write_unaligned([tag, fallback as u64]);
            std::mem::transmute::<usize, ComponentFn>(component)(
               element.as_mut_ptr(),
               key.as_ptr(),
               key.len(),
               rc,
               &raw const STAR_VTABLE,
               boxed.as_mut_ptr() as usize,
            );
         },
         PosterComponent::Id { key: make_id, component } => {
            let mut id = Scratch::<64>::zeroed();
            std::mem::transmute::<usize, StringFn>(make_id)(
               id.as_mut_ptr(),
               key.as_ptr(),
               key.len(),
            );
            std::mem::transmute::<usize, IdComponentFn>(component)(
               element.as_mut_ptr(),
               id.as_ptr(),
               rc,
               &raw const STAR_VTABLE,
               fallback,
            );
         },
      }
      Some(std::mem::transmute::<usize, PushFn>(poster.push)(
         node,
         element.as_mut_ptr(),
      ))
   }
}

unsafe extern "C" fn drop_star(data: *mut *mut Star) {
   // SAFETY: Discord drops the value once, the Box `add_poster_star` leaked.
   drop(unsafe { Box::from_raw(data.read()) });
}

/// `Fn::call(&self, (&mut Window, &mut App)) -> AnyElement`.
unsafe extern "C" fn call_star(
   out: *mut RawAnyElement,
   data: *const *mut Star,
   _window: usize,
   app: usize,
) -> *mut RawAnyElement {
   // SAFETY: the Rc holds the live Star until its drop.
   let star = unsafe { &*data.read() };
   let element = if ENABLED.load(Ordering::Acquire)
      && let Some(found) = FOUND.get()
      && let Some(poster) = &found.poster
   {
      let metadata = star.favorite.borrowed(&found.gif);
      // SAFETY: the Star's own context and Strings, and the rendering App.
      unsafe {
         star_layer(
            star.accessory(poster.context),
            metadata.as_ptr(),
            star.id,
            app,
            found,
         )
      }
   } else {
      None
   };
   // Discord needs an element back.
   if let Some(element) = element.or_else(|| gpui::div_any(gpui::raw_div()?)) {
      // SAFETY: `out` is Discord's AnyElement return slot.
      unsafe { out.write(element) };
   }
   out
}

#[cfg(test)]
mod tests {
   use phoenix_sigs::locate::favorite_media::GifLayout;

   use super::{
      Favorite,
      still_image,
   };

   #[test]
   fn only_still_image_paths_are_promoted() {
      assert!(still_image(
         b"https://cdn.discordapp.com/attachments/1/2/c.PNG?ex=1&hm=2"
      ));
      assert!(still_image(
         b"https://media.discordapp.net/attachments/1/2/photo.jpeg"
      ));
      assert!(!still_image(
         b"https://cdn.discordapp.com/attachments/1/2/c.gif?x=.png"
      ));
      assert!(!still_image(
         b"https://cdn.discordapp.com/attachments/1/2/clip.mp4"
      ));
      assert!(!still_image(
         b"https://cdn.discordapp.com/attachments/1/2/noext"
      ));
   }

   #[test]
   fn attachment_favorites_use_the_cdn_url() {
      let proxied = b"https://media.discordapp.net/attachments/1/2/a.mp4?ex=1";
      assert_eq!(
         &*Favorite::of_src(proxied, 1, 1, true).key,
         b"https://cdn.discordapp.com/attachments/1/2/a.mp4?ex=1"
      );
      let external = b"https://images-ext-1.discordapp.net/external/x/a.png";
      assert_eq!(&*Favorite::of_src(external, 1, 1, false).key, external);
   }

   #[test]
   fn borrowed_metadata_reads_back() {
      let layout = GifLayout {
         url:     0,
         src:     24,
         gif_src: None,
         width:   48,
         height:  52,
         video:   56,
         size:    64,
      };
      let src = b"https://media.discordapp.net/attachments/1/2/a.png";
      let favorite = Favorite::of_src(src, 640, 480, true);
      let borrowed = favorite.borrowed(&layout);
      // SAFETY: `borrowed` lays out `layout` with Strings borrowing `favorite`.
      let read = unsafe { Favorite::read(borrowed.as_ptr(), &layout) }.unwrap();
      assert_eq!((&*read.key, &*read.src), (&*favorite.key, &src[..]));
      assert_eq!((read.width, read.height, read.video), (640, 480, true));
   }
}
