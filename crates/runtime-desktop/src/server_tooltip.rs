//! Rows plugins add at the bottom of a server's tooltip in the server list
//! (`phoenix.ui.addServerTooltip`).
//!
//! The detour on what draws the bottom of the tooltip, the voice channels and
//! streams that [`phoenix_sigs::locate::server_tooltip::tooltip`] finds, puts
//! the plugins' rows under it, or alone where the server has none. Each row is
//! its pieces side by side: icons or colored text. Plugins render on a worker
//! thread and what they return is kept per server, so the tooltip never waits
//! on them.

use std::{
   collections::HashMap,
   ffi::c_void,
   sync::{
      LazyLock,
      Mutex,
      OnceLock,
      PoisonError,
      RwLock,
      atomic::{
         AtomicBool,
         AtomicIsize,
         AtomicU64,
         AtomicUsize,
         Ordering,
      },
      mpsc,
   },
   time::Instant,
};

use phoenix_hook::image::Image;

use crate::{
   accessories::RenderedAccessory,
   cache::{
      BoundedCache,
      batch,
   },
   gpui::{
      self,
      Piece,
      RawAnyElement,
   },
   members::MIN_SNOWFLAKE,
};

/// `fn(out: &mut Option<AnyElement>, &self, window, cx) -> out`.
type RenderFn = unsafe extern "C" fn(
   *mut RawAnyElement,
   *const u8,
   *mut c_void,
   *mut c_void,
) -> *mut RawAnyElement;

/// The rows' text, a little larger and bolder than the tooltip's own lines.
const FONT_PX: f32 = 16.0;
const FONT_WEIGHT: f32 = 600.0;
const MAX_CACHE_ENTRIES: usize = 4096;

/// What each plugin adds to one server's tooltip: a row of pieces each.
type Rows = Vec<Vec<Piece>>;

enum Entry {
   Pending,
   Ready(Rows),
}

static ORIGINAL: OnceLock<RenderFn> = OnceLock::new();
/// Where the tooltip's `self` keeps the server's id.
static GUILD_FIELD: AtomicIsize = AtomicIsize::new(0);
/// How many plugins add rows.
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
/// The last tooltip's server id, or 0 before any tooltip draws.
static SHOWN: AtomicU64 = AtomicU64::new(0);
/// When each server's tooltip drew, from [`now_ms`].
///
/// A tooltip draws in bursts: while it fades in (about 200 ms), while the
/// pointer moves over it, and while it fades out. A still one does not draw
/// at all, so drawing tells when a tooltip opened, not whether it is open.
static DRAWN: LazyLock<Mutex<HashMap<u64, Drawn>>> = LazyLock::new(Mutex::default);
/// A pause in drawing longer than this ends a burst.
const BURST_GAP_MS: u64 = 100;
/// How long after a tooltip opens the one before may still fade out.
const FADE_MS: u64 = 300;
/// Servers whose draw times are kept before the old ones are forgotten.
const MAX_DRAWN: usize = 64;

#[derive(Clone, Copy)]
struct Drawn {
   last:  u64,
   /// When the latest burst began.
   burst: u64,
}
/// What the plugins returned per server.
static CACHE: LazyLock<RwLock<BoundedCache<Entry>>> =
   LazyLock::new(|| RwLock::new(BoundedCache::new(MAX_CACHE_ENTRIES)));
static WORKER: OnceLock<mpsc::Sender<u64>> = OnceLock::new();
/// Held while the worker starts, so two threads never start one each.
static STARTING: Mutex<()> = Mutex::new(());
/// Whether a failed start was logged, since lookups run every frame.
static WARNED: AtomicBool = AtomicBool::new(false);
/// Bumped whenever the cache is dropped, so rows rendered before are not kept.
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// Hooks the tooltip's render, before Discord's threads run.
pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   if !gpui::supports_accessories() {
      log::warn!("server tooltip: GPUI text/push primitives unavailable, skipping");
      return;
   }
   // Without it, plugins' icons show as their text.
   gpui::locate_svg(ix);
   let found = match crate::located::SERVER_TOOLTIP.get(ix) {
      Ok(found) => found,
      Err(err) => {
         log::warn!("server tooltip: {err}");
         return;
      },
   };
   GUILD_FIELD.store(found.guild, Ordering::Release);
   // SAFETY: runs before Discord's threads, and the detour has the render's
   // ABI.
   if let Some(original) = unsafe {
      crate::hook_sret::<RenderFn>(
         image,
         found.render,
         render as *const () as usize,
         "server tooltip",
      )
   } {
      let _ = ORIGINAL.set(original);
      log::info!(
         "server tooltip: hooked @ {:#x}, server id at self+{:#x}",
         found.render,
         found.guild
      );
   }
}

/// Whether a JS or wasm plugin adds rows.
fn active() -> bool {
   ACTIVE.load(Ordering::Acquire) > 0
      || phoenix_runtime::wasm_decorates(phoenix_runtime::Decoration::ServerTooltip)
}

/// Asks the plugins again for `guild`, or for every server.
pub fn redecorate(guild: Option<u64>) {
   if active() {
      let _ = worker();
   }
   match guild {
      Some(guild) => {
         if let Ok(mut cache) = CACHE.write() {
            cache.remove(guild);
         }
         if shown() == Some(guild) {
            invalidate(guild);
         }
      },
      None => clear_cache(),
   }
}

pub fn set_active_count(count: usize) {
   ACTIVE.store(count, Ordering::Release);
   if count > 0 {
      let _ = worker();
   }
}

/// Where the cache stands, read before a render so [`set_rendered`] drops
/// rows rendered before the cache was.
pub fn generation() -> u64 {
   GENERATION.load(Ordering::Acquire)
}

/// Whether `guild`'s tooltip is the latest one opened: no other server's
/// tooltip began drawing since it opened, past the fade-out of the one before.
/// Moving to another server tells; leaving the server list does not, since a
/// closing tooltip draws like one the pointer moves over.
pub fn is_latest(guild: u64) -> bool {
   let drawn = DRAWN.lock().unwrap_or_else(PoisonError::into_inner);
   let latest = drawn.get(&guild).is_some_and(|mine| {
      let since = mine.burst + FADE_MS;
      !drawn
         .iter()
         .any(|(&other, at)| other != guild && at.burst > since)
   });
   drop(drawn);
   latest
}

/// Notes that `guild`'s tooltip drew now.
fn drawn(guild: u64) {
   let now = now_ms();
   let mut drawn = DRAWN.lock().unwrap_or_else(PoisonError::into_inner);
   if drawn.len() >= MAX_DRAWN && !drawn.contains_key(&guild) {
      drawn.retain(|_, at| now.saturating_sub(at.last) <= 60_000);
      if drawn.len() >= MAX_DRAWN
         && let Some(oldest) = drawn
            .iter()
            .min_by_key(|(_, at)| at.last)
            .map(|(&id, _)| id)
      {
         drawn.remove(&oldest);
      }
   }
   let entry = drawn.entry(guild).or_insert(Drawn {
      last:  0,
      burst: now,
   });
   if now.saturating_sub(entry.last) > BURST_GAP_MS {
      entry.burst = now;
   }
   entry.last = now;
   drop(drawn);
}

/// Milliseconds since the first tooltip, never 0.
fn now_ms() -> u64 {
   static START: OnceLock<Instant> = OnceLock::new();
   let elapsed = START.get_or_init(Instant::now).elapsed().as_millis();
   u64::try_from(elapsed).unwrap_or(u64::MAX).max(1)
}

/// Drops every server's rows, so the plugins are asked again, and repaints
/// the tooltip on screen without them.
pub fn clear_cache() {
   if let Ok(mut cache) = CACHE.write() {
      GENERATION.fetch_add(1, Ordering::AcqRel);
      cache.clear();
   }
   if let Some(guild) = shown() {
      invalidate(guild);
   }
}

fn shown() -> Option<u64> {
   let guild = SHOWN.load(Ordering::Acquire);
   (guild != 0).then_some(guild)
}

fn invalidate(guild: u64) {
   #[cfg(any(x86_desktop, target_os = "macos"))]
   crate::redraw::invalidate_or_fallback(&[crate::redraw::Target::ServerTooltip(guild)]);
   #[cfg(not(any(x86_desktop, target_os = "macos")))]
   {
      let _ = guild;
      crate::accessories::invalidate_discord_windows();
   }
}

/// Keeps what `update(guild)` rendered at `generation`.
pub fn set_rendered(guild: u64, rows: Rows, generation: u64) {
   store(guild, rows, generation, None);
}

/// Keeps what the plugins returned for `guild`, rendered at `generation`, and
/// repaints when it changed the tooltip on screen. Rows rendered before the
/// cache was dropped are not kept, so the next lookup asks again, and neither
/// are the worker's once an `update(guild)` stored newer rows since it read
/// `seen`. Redrawing for every server would stall Discord when a plugin
/// updates them all at once.
fn store(guild: u64, rows: Rows, generation: u64, seen: Option<u64>) {
   let changed = CACHE.write().is_ok_and(|mut cache| {
      if GENERATION.load(Ordering::Acquire) != generation
         || seen.is_some_and(|seen| cache.revision(guild) != Some(seen))
      {
         return false;
      }
      let same = matches!(cache.get(guild), Some(Entry::Ready(old)) if same_rows(old, &rows));
      cache.insert(guild, Entry::Ready(rows));
      !same
   });
   if changed && shown() == Some(guild) {
      invalidate(guild);
   }
}

fn same_rows(a: &Rows, b: &Rows) -> bool {
   a.len() == b.len()
      && a.iter().zip(b).all(|(a, b)| {
         a.len() == b.len()
            && a
               .iter()
               .zip(b)
               .all(|(a, b)| a.text == b.text && a.color == b.color && a.icons == b.icons)
      })
}

/// The thread plugins render on, started the first time it is needed. It is
/// kept only once it runs, so a failed start is tried again.
fn worker() -> Option<&'static mpsc::Sender<u64>> {
   if let Some(tx) = WORKER.get() {
      return Some(tx);
   }
   let _starting = STARTING.lock().unwrap_or_else(PoisonError::into_inner);
   if let Some(tx) = WORKER.get() {
      return Some(tx);
   }
   let (tx, rx) = mpsc::channel::<u64>();
   match std::thread::Builder::new()
      .name("sunbird-server-tooltips".to_owned())
      .spawn(move || render_requests(&rx))
   {
      Ok(_) => Some(WORKER.get_or_init(|| tx)),
      Err(err) => {
         if !WARNED.swap(true, Ordering::Relaxed) {
            log::warn!("server tooltip: no thread to render rows on: {err}");
         }
         None
      },
   }
}

/// Renders each server asked for, the ones asked for meanwhile in one batch.
fn render_requests(rx: &mpsc::Receiver<u64>) {
   while let Ok(guild) = rx.recv() {
      for guild in batch(guild, rx) {
         if !active() {
            break;
         }
         let generation = generation();
         let Some(seen) = CACHE.read().ok().and_then(|cache| cache.revision(guild)) else {
            continue;
         };
         let mut rows = phoenix_runtime::engine()
            .map_or_default(|engine| crate::js::ui::render_server_tooltip(&engine, guild));
         rows.extend(
            phoenix_runtime::wasm_decorate(phoenix_runtime::Decoration::ServerTooltip, guild)
               .into_iter()
               .map(|rendered| rendered.pieces.iter().map(RenderedAccessory::piece_of).collect()),
         );
         store(guild, rows, generation, Some(seen));
      }
   }
}

/// What the plugins returned for `guild`, asking them when unknown, or again
/// when its tooltip `opened` after another's, so a plugin hears of each server
/// the pointer moves to while the cached rows draw at once.
fn lookup(guild: u64, opened: bool) -> Option<Rows> {
   if let Ok(cache) = CACHE.read()
      && let Some(entry) = cache.get(guild)
   {
      if opened && matches!(entry, Entry::Ready(_)) {
         let _ = worker().map(|tx| tx.send(guild));
      }
      return match entry {
         Entry::Ready(rows) if !rows.is_empty() => Some(rows.clone()),
         _ => None,
      };
   }
   let ask = CACHE.write().is_ok_and(|mut cache| {
      if cache.contains_key(guild) {
         return false;
      }
      cache.insert(guild, Entry::Pending);
      true
   });
   if ask && worker().is_none_or(|tx| tx.send(guild).is_err()) {
      // Nothing renders it, so a later lookup asks again.
      if let Ok(mut cache) = CACHE.write()
         && matches!(cache.get(guild), Some(Entry::Pending))
      {
         cache.remove(guild);
      }
   }
   None
}

extern "C" fn render(
   out: *mut RawAnyElement,
   this: *const u8,
   window: *mut c_void,
   cx: *mut c_void,
) -> *mut RawAnyElement {
   // The jump is written just before `ORIGINAL` is set, all before Discord
   // runs.
   let original = *ORIGINAL.wait();
   // SAFETY: the trampoline runs the original with Phoenix's arguments.
   let returned = unsafe { original(out, this, window, cx) };
   if this.is_null() {
      return returned;
   }
   // SAFETY: the tooltip's `self` keeps the server's id at the decoded field.
   let guild = unsafe {
      this
         .offset(GUILD_FIELD.load(Ordering::Acquire))
         .cast::<u64>()
         .read_unaligned()
   };
   if guild < MIN_SNOWFLAKE {
      return returned;
   }
   #[cfg(any(x86_desktop, target_os = "macos"))]
   // SAFETY: the tooltip receives the live Window during GPUI rendering.
   unsafe { crate::redraw::capture(crate::redraw::Target::ServerTooltip(guild), window) };
   let opened = SHOWN.swap(guild, Ordering::AcqRel) != guild;
   if !active() {
      return returned;
   }
   drawn(guild);
   if let Some(rows) = lookup(guild, opened) {
      // The render draws the voice channels and streams under the line, and
      // nothing for a server without any: an element's first word is a
      // pointer, so 0 is no element.
      // SAFETY: the original filled what `out` points to.
      let drawn = unsafe { out.cast::<usize>().read_unaligned() } != 0;
      // `cx` is the render's `&mut App`, which `img` takes on newer builds.
      gpui::with_app(cx, || {
         gpui::wrap_with_rows(out, drawn, &rows, FONT_PX, Some(FONT_WEIGHT));
      });
   }
   returned
}
