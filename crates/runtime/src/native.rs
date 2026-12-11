//! `phoenix.native.load` and `call`: a plugin's own native library.
//!
//! The library runs with everything Sunbird reaches, so a plugin declaring
//! `native` gets it only after the user accepts it in a dialog, and keeps it
//! until it is uninstalled or installed again. An update that loads a library
//! the user hasn't accepted asks again.
//!
//! A library exports `sunbird_native_init(*const Api) -> i32` (0 on success),
//! optionally `sunbird_native_unload()`, and the functions `call` names as
//! [`Call`]. Libraries stay mapped once loaded (a thread may still run their
//! code), so a reload calls `init` again on the same image, after
//! `sunbird_native_unload` ran and every hook came off.
//!
//! A library that also exports `sunbird_native_early(*const Api) -> i32` gets
//! it from the loader's constructor on later starts, before Discord's own code
//! runs ([`load_early`]), for setup that can't wait for plugins (a Vulkan layer
//! named before the instance exists, say). The first load asks for a restart.

use std::{
   collections::{
      BTreeMap,
      BTreeSet,
      HashMap,
   },
   ffi::{
      CString,
      c_void,
   },
   path::{
      Path,
      PathBuf,
   },
   sync::{
      Mutex,
      OnceLock,
      PoisonError,
      RwLock,
      atomic::{
         AtomicBool,
         Ordering,
      },
   },
};

use rquickjs::{
   Ctx,
   Exception,
   Function,
   Object,
};
use sha2::Digest;

use crate::{
   ChoiceSpec,
   js::background::{
      Settlement,
      in_background,
   },
   permissions::{
      Permission,
      Permissions,
   },
};

/// Bumped when [`Api`] changes in a way an older library would misread.
pub const ABI_VERSION: u32 = 1;

/// What `sunbird_native_init` receives. `context` goes back into `hook` and
/// `unhook`, so Sunbird knows which plugin's library hooked what.
#[repr(C)]
pub struct Api {
   pub version:       u32,
   pub context:       usize,
   /// Logs `text` (UTF-8, `len` bytes) as the plugin: 0 error, 1 warn, 2 info,
   /// 3 debug.
   pub log:           unsafe extern "C" fn(context: usize, level: u32, text: *const u8, len: usize),
   /// Hooks `target` with Sunbird's own `ShadowHook`, which refuses a second
   /// hook on one function. The original's entry lands in `original` before
   /// the jump is written, so `original` stays valid while hooked. Returns 0
   /// on success. Every hook comes off when the plugin unloads.
   pub hook: unsafe extern "C" fn(
      context: usize,
      target: *mut c_void,
      detour: *mut c_void,
      original: *mut *mut c_void,
   ) -> i32,
   /// Removes the hook on `target`. Returns 0 on success.
   pub unhook:        unsafe extern "C" fn(context: usize, target: *mut c_void) -> i32,
   /// Answers `what` (UTF-8, `len` bytes) through `reply`, as [`Call`] does.
   /// Returns 0 when it knows `what`. `home` is Sunbird's home folder, and on
   /// Desktop `draw-hooked` is `true` once [`Api::observe_draw`] callbacks
   /// run.
   pub query: unsafe extern "C" fn(
      context: usize,
      what: *const u8,
      len: usize,
      reply: Reply,
      slot: *mut c_void,
   ) -> i32,
   /// Runs `callback` on the thread drawing a window, with GPUI's renderer and
   /// 1 before it draws, then with 0 after. A draw can nest inside another,
   /// into a texture the outer draw shows. `None` stops it. Returns 0 on
   /// success.
   pub observe_draw:  unsafe extern "C" fn(context: usize, callback: Option<DrawCallback>) -> i32,
   /// Asks every visible window for a frame, which presents its last scene
   /// again when it is set to.
   pub redraw:        unsafe extern "C" fn(context: usize),
   /// The index of the host app's code as `phoenix_sigs::index::Parts`, for
   /// `Index::from_parts` in the library's own copy of `phoenix-sigs`, so a
   /// library locates what it patches without indexing Discord again. Built
   /// the first time any library asks, which takes seconds on Desktop, so ask
   /// from a thread of your own and keep what you locate. Null when the code
   /// can't be indexed here. Valid for the life of the process.
   pub index:         unsafe extern "C" fn(context: usize) -> *const c_void,
   /// Replies, as [`Call`] does, the JSON this library saved under `name`
   /// (UTF-8, `len` bytes) with [`Api::cache`], while the host binary and
   /// this library are the ones it was saved with. Addresses inside the host
   /// binary in it are moved to where the binary loaded this time. Returns 0
   /// when there is one, so a library locates over [`Api::index`] only once
   /// per Discord build.
   pub cached: unsafe extern "C" fn(
      context: usize,
      name: *const u8,
      len: usize,
      reply: Reply,
      slot: *mut c_void,
   ) -> i32,
   /// Saves `value` (JSON, `value_len` bytes) under `name` for [`Api::cached`]
   /// on later starts, dropping what the plugin's earlier libraries saved.
   /// Returns 0 on success.
   pub cache: unsafe extern "C" fn(
      context: usize,
      name: *const u8,
      len: usize,
      value: *const u8,
      value_len: usize,
   ) -> i32,
   /// Keeps visible windows presenting on every display refresh while
   /// `on != 0` (turning off GPUI's damage tracking, hooking
   /// `Window::present`, and running a frame pump while any library asks), or
   /// releases this library's hold when `on == 0`. Released automatically on
   /// unload. Returns 0 on success.
   pub keep_frames:   unsafe extern "C" fn(context: usize, on: i32) -> i32,
   /// Called on the thread drawing a window (for example from a draw callback
   /// or clear hook) to mark that window's `needs_present` once
   /// `Window::present` returns, so it presents again without re-laying out
   /// its UI. When `pace_with_display != 0`, Wayland chains the next frame on
   /// the compositor's frame callback.
   pub present_again: unsafe extern "C" fn(context: usize, pace_with_display: i32),
   /// Says whether this library draws behind Discord's window
   /// (`drawing != 0`), or why it stopped (`reason`, UTF-8, `len` bytes, may
   /// be null). While no library draws there, a theme with a background
   /// shader shows its surfaces opaque, so Discord never turns see-through.
   /// Sunbird forgets it on unload. Builds without it answer nothing to
   /// `query("backdrop")`, so ask that before reading this field. Returns 0
   /// on success.
   pub backdrop:
      unsafe extern "C" fn(context: usize, drawing: i32, reason: *const u8, len: usize) -> i32,
}

/// How a library answers: `reply(slot, bytes, len)` copies the bytes.
pub type Reply = unsafe extern "C" fn(slot: *mut c_void, bytes: *const u8, len: usize);

/// What [`Api::observe_draw`] runs.
pub type DrawCallback = unsafe extern "C" fn(renderer: usize, entering: i32);

/// A function `phoenix.native.call` runs: it reads `len` bytes of `arg` and may
/// answer once through `reply(slot, bytes, len)`, which copies them.
pub type Call = unsafe extern "C" fn(arg: *const u8, len: usize, reply: Reply, slot: *mut c_void);

type Init = unsafe extern "C" fn(api: *const Api) -> i32;
type Unload = unsafe extern "C" fn();

struct Library {
   owner:    String,
   sha256:   String,
   handle:   usize,
   live:     bool,
   /// Started by [`load_early`] and not loaded by its plugin since.
   awaiting: bool,
   hooks:    Vec<Hooked>,
   behind:   Behind,
}

/// What a library said about drawing behind Discord's window.
#[derive(Clone, PartialEq, Eq)]
enum Behind {
   /// Nothing: it never asked whether it can say so.
   Unsaid,
   /// It asked, and hasn't drawn yet.
   Waiting,
   Drawing,
   Stopped(Option<String>),
}

/// Whether a native library draws behind Discord's window, which a theme with
/// a background shader needs so its translucent surfaces have something
/// opaque under them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Backdrop {
   /// A live library draws there.
   Drawn,
   /// No live library draws there yet.
   Waiting,
   /// The library drawing there stopped, for this reason.
   Stopped(String),
}

#[cfg(inline_hooks)]
type Hooked = (usize, phoenix_hook::Inline);
#[cfg(not(inline_hooks))]
type Hooked = (usize, ());

/// Every library loaded, by the id `load` resolved to.
static LIBRARIES: Mutex<Vec<Library>> = Mutex::new(Vec::new());
/// Bumped each time a plugin unloads, so a load that finishes after it
/// undoes itself.
static GENERATIONS: Mutex<Option<HashMap<String, u64>>> = Mutex::new(None);
/// Plugins and `<plugin>/<hash>` libraries asked this run, so a reload or a
/// "Not now" doesn't ask again.
static ASKED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
/// Plugins whose native code the user didn't allow when asked this run, or
/// that couldn't be asked.
static DECLINED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
/// Plugins the user accepted this run, whose libraries are accepted as they
/// load until the plugin updates.
static PINNING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
/// Libraries whose `sunbird_native_early` ran in this process, by hash.
static EARLY: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
/// The libraries each plugin ran when Discord last closed, as [`load_early`]
/// read them.
static RAN_LAST: Mutex<BTreeMap<String, BTreeSet<String>>> = Mutex::new(BTreeMap::new());
/// Plugins that loaded a library since they last started.
static STARTED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
/// Whether this run already offered a restart.
static RESTART_OFFERED: AtomicBool = AtomicBool::new(false);
/// Sunbird's home, for [`load_early`], which runs before the runtime starts.
static HOME: OnceLock<PathBuf> = OnceLock::new();
/// Draw callbacks by library id. Read on every frame, written rarely.
static DRAWS: RwLock<Vec<(usize, DrawCallback)>> = RwLock::new(Vec::new());
/// Live libraries holding continuous present-only frames through
/// [`Api::keep_frames`].
static ANIMATING: Mutex<BTreeSet<usize>> = Mutex::new(BTreeSet::new());

/// What the user let one plugin run.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Accepted {
   /// Hashes of the libraries it may load.
   #[serde(default)]
   libraries: BTreeSet<String>,
   /// Hashes of the libraries it loaded while on, which [`load_early`] starts.
   #[serde(default)]
   running:   BTreeSet<String>,
}

/// One plugin's entry in `native.json`, as this build writes it or as builds
/// before per-library consent did: the hashes of the libraries it loaded
/// while on, accepted with the plugin.
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Stored {
   PerPlugin(BTreeSet<String>),
   PerLibrary(Accepted),
}

impl From<Stored> for Accepted {
   fn from(stored: Stored) -> Self {
      match stored {
         Stored::PerPlugin(running) => {
            Self {
               libraries: running.clone(),
               running,
            }
         },
         Stored::PerLibrary(accepted) => accepted,
      }
   }
}

/// Each plugin whose native code the user accepted.
type Consent = BTreeMap<String, Accepted>;

fn generation(owner: &str) -> u64 {
   GENERATIONS
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .get_or_insert_default()
      .get(owner)
      .copied()
      .unwrap_or(0)
}

fn home() -> Option<PathBuf> {
   crate::state()
      .map(|state| state.home.clone())
      .or_else(|| HOME.get().cloned())
}

fn consent_path() -> Option<PathBuf> {
   home().map(|home| home.join("native.json"))
}

fn accepted() -> Consent {
   consent_path()
      .and_then(|path| std::fs::read(path).ok())
      .map_or_else(Consent::default, |bytes| read_consent(&bytes))
}

/// `native.json`'s consent, in either format, so an older file still counts
/// what the user accepted and isn't asked about again on every start.
fn read_consent(bytes: &[u8]) -> Consent {
   match serde_json::from_slice::<BTreeMap<String, Stored>>(bytes) {
      Ok(stored) => {
         stored
            .into_iter()
            .map(|(plugin, stored)| (plugin, stored.into()))
            .collect()
      },
      Err(err) => {
         log::error!("native.json: {err}");
         Consent::default()
      },
   }
}

fn store(consent: &Consent) {
   let Some(path) = consent_path() else {
      return;
   };
   let written = serde_json::to_vec(consent)
      .map_err(std::io::Error::other)
      .and_then(|json| crate::atomic_file::replace(&path, &json));
   if let Err(err) = written {
      log::error!("{}: {err}", path.display());
   }
}

/// Forgets that the user let `plugin` run native code, for an uninstall or a
/// new copy installed by hand.
pub fn forget(plugin: &str) {
   let mut consent = accepted();
   if consent.remove(plugin).is_some() {
      store(&consent);
   }
   ASKED
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .remove(plugin);
   pin(plugin);
}

/// Asks before `plugin` loads a library the user hasn't accepted, for an
/// update.
pub(crate) fn pin(plugin: &str) {
   PINNING
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .remove(plugin);
}

/// `permissions` without `native` until the user accepts it for `plugin`,
/// asking once per run in the meantime. Accepting reloads the plugin.
#[must_use]
pub fn grant(plugin: &str, permissions: Permissions) -> Permissions {
   let Permissions::Declared(mut declared) = permissions else {
      return permissions;
   };
   if declared.contains(&Permission::Native) && !accepted().contains_key(plugin) {
      declared.remove(&Permission::Native);
      ask(plugin, None);
   }
   Permissions::Declared(declared)
}

/// Whether the user turned down `plugin`'s native code this run, or wasn't
/// shown the question, and hasn't accepted it since.
#[must_use]
pub fn declined(plugin: &str) -> bool {
   DECLINED
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .contains(plugin)
      && !accepted().contains_key(plugin)
}

/// Asks again whether `plugin` may run native code, after a "Not Now" this
/// run.
pub fn ask_again(plugin: &str) {
   ASKED
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .remove(plugin);
   ask(plugin, None);
}

/// Whether the user accepted `plugin`'s native code. Wasm plugins import the
/// grant, so they ask through this when they first load a library.
pub(crate) fn allowed(plugin: &str) -> bool {
   let allowed = accepted().contains_key(plugin);
   if !allowed {
      ask(plugin, None);
   }
   allowed
}

/// Whether `owner` may load library `sha256`, accepting it while the plugin is
/// in [`PINNING`] and asking otherwise.
fn library_allowed(owner: &str, sha256: &str) -> bool {
   let mut consent = accepted();
   // Only the console, which reaches everything, loads without consent.
   let Some(plugin) = consent.get_mut(owner) else {
      return true;
   };
   if plugin.libraries.contains(sha256) {
      return true;
   }
   if !PINNING
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .contains(owner)
   {
      ask(owner, Some(sha256));
      return false;
   }
   plugin.libraries.insert(sha256.to_owned());
   store(&consent);
   true
}

/// Asks whether `plugin` may run native code, or the new `library` when the
/// plugin is accepted already. Asks on its own thread, since the dialog blocks
/// and the engine is held.
fn ask(plugin: &str, library: Option<&str>) {
   let key = library.map_or_else(|| plugin.to_owned(), |sha256| format!("{plugin}/{sha256}"));
   if !ASKED
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .insert(key)
   {
      return;
   }
   let plugin = plugin.to_owned();
   let library = library.map(str::to_owned);
   std::thread::spawn(move || {
      let Some(platform) = crate::platform() else {
         return;
      };
      let (title, opening) = if library.is_some() {
         (
            format!("Let {plugin} run new native code?"),
            format!("{plugin} wants to load native code you haven't allowed before."),
         )
      } else {
         (
            format!("Let {plugin} run native code?"),
            format!("{plugin} wants to run its own native code inside Discord."),
         )
      };
      let message = format!(
         "{opening} Native code can do anything Discord can: read your messages and token, act as \
          you, and run programs on this device. Kittycord cannot check or limit it. Allow it only \
          if you trust whoever made {plugin}."
      );
      let picked = platform.choose(Some(&title), Some(&message), &[
         ChoiceSpec::new("Allow Native Code", true),
         ChoiceSpec::new("Not Now", false),
      ]);
      log::info!("{plugin} asks to run native code {library:?}: {picked:?}");
      if !matches!(picked, Ok(Some(0))) {
         if library.is_none() {
            DECLINED
               .lock()
               .unwrap_or_else(PoisonError::into_inner)
               .insert(plugin.clone());
            platform.backdrop_changed();
         }
         return;
      }
      DECLINED
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .remove(&plugin);
      let mut consent = accepted();
      let accepted = consent.entry(plugin.clone()).or_default();
      match library {
         Some(sha256) => {
            accepted.libraries.insert(sha256);
         },
         None => {
            PINNING
               .lock()
               .unwrap_or_else(PoisonError::into_inner)
               .insert(plugin.clone());
         },
      }
      store(&consent);
      crate::reload(&plugin);
   });
}

/// Records whether `owner` runs library `sha256`, which [`load_early`] starts
/// on the next run. Only for accepted plugins. The first library a plugin
/// loads after starting replaces what it ran before, so an updated plugin
/// stops starting its old libraries.
fn record(owner: &str, sha256: Option<&str>) {
   let first = {
      let mut started = STARTED.lock().unwrap_or_else(PoisonError::into_inner);
      if sha256.is_some() {
         started.insert(owner.to_owned())
      } else {
         started.remove(owner);
         false
      }
   };
   let mut consent = accepted();
   let Some(hashes) = consent.get_mut(owner).map(|plugin| &mut plugin.running) else {
      return;
   };
   let changed = if let Some(sha256) = sha256 {
      let before = hashes.clone();
      if first {
         hashes.clear();
      }
      hashes.insert(sha256.to_owned());
      *hashes != before
   } else {
      let had = !hashes.is_empty();
      hashes.clear();
      had
   };
   if changed {
      store(&consent);
   }
}

/// Offers once a run to restart Discord, for a library whose early setup
/// hasn't run yet.
fn offer_restart(owner: &str) {
   if RESTART_OFFERED.swap(true, Ordering::AcqRel) {
      return;
   }
   let owner = owner.to_owned();
   std::thread::spawn(move || {
      let Some(platform) = crate::platform() else {
         return;
      };
      let picked = platform.choose(
         Some("Restart Discord?"),
         Some(&format!(
            "{owner} finishes setting up after Discord restarts."
         )),
         &[
            ChoiceSpec::new("Restart Now", false),
            ChoiceSpec::new("Later", false),
         ],
      );
      if matches!(picked, Ok(Some(0)))
         && let Err(err) = platform.restart()
      {
         log::error!("[{owner}] restart: {err:?}");
      }
   });
}

/// Starts, from the loader's constructor, the libraries accepted plugins ran
/// when Discord last closed, through their `sunbird_native_early`. A library
/// without it waits for its plugin's `load`.
pub fn load_early(home: &Path) {
   let _ = HOME.set(home.to_owned());
   let ran = accepted()
      .into_iter()
      .map(|(owner, plugin)| (owner, plugin.running))
      .collect::<BTreeMap<_, _>>();
   for (owner, hashes) in &ran {
      for sha256 in hashes {
         let path = home.join("native").join(file_name(sha256));
         if !std::fs::read(&path).is_ok_and(|bytes| digest(&bytes) == *sha256) {
            log::warn!("[{owner}] {} is missing or changed", path.display());
            continue;
         }
         // SAFETY: the user accepted this plugin's native code, and the file
         // still has the hash its plugin pinned.
         let handle = match unsafe { os::open(&path) } {
            Ok(handle) => handle,
            Err(err) => {
               log::error!("[{owner}] {err}");
               continue;
            },
         };
         // SAFETY: `handle` is live, and the export has the documented
         // signature.
         let Some(early) = (unsafe { symbol::<Init>(handle, "sunbird_native_early") }) else {
            continue;
         };
         let id = register(owner, sha256, handle, true);
         let api = api(id);
         // SAFETY: as above; `api` outlives the call.
         let status = unsafe { early(&raw const api) };
         if status == 0 {
            EARLY
               .lock()
               .unwrap_or_else(PoisonError::into_inner)
               .insert(sha256.clone());
            log::info!("[{owner}] started native library {} early", path.display());
         } else {
            retire(id, false);
            log::error!("[{owner}] sunbird_native_early returned {status}");
         }
      }
   }
   *RAN_LAST.lock().unwrap_or_else(PoisonError::into_inner) = ran;
}

/// Adds a live library for `owner` and returns its id.
fn register(owner: &str, sha256: &str, handle: usize, awaiting: bool) -> usize {
   let mut libraries = LIBRARIES.lock().unwrap_or_else(PoisonError::into_inner);
   libraries.push(Library {
      owner: owner.to_owned(),
      sha256: sha256.to_owned(),
      handle,
      live: true,
      awaiting,
      hooks: Vec::new(),
      behind: Behind::Unsaid,
   });
   libraries.len() - 1
}

/// Marks library `id` gone and takes its hooks off, running its
/// `sunbird_native_unload` first when `unload` is set and it was live.
fn retire(id: usize, unload: bool) {
   let (handle, hooks) = {
      let mut libraries = LIBRARIES.lock().unwrap_or_else(PoisonError::into_inner);
      libraries.get_mut(id).map_or((None, Vec::new()), |library| {
         let live = std::mem::replace(&mut library.live, false);
         library.behind = Behind::Unsaid;
         (
            (live && unload).then_some(library.handle),
            std::mem::take(&mut library.hooks),
         )
      })
   };
   stop_drawing(id);
   stop_animating(id);
   // SAFETY: `handle` is a library `os::open` loaded and never closed, and the
   // export has the documented signature.
   if let Some(unload) =
      handle.and_then(|handle| unsafe { symbol::<Unload>(handle, "sunbird_native_unload") })
   {
      // SAFETY: as above.
      unsafe { unload() };
   }
   for (target, hook) in hooks {
      detach(target, hook);
   }
   backdrop_changed();
}

const fn api(id: usize) -> Api {
   Api {
      version:       ABI_VERSION,
      context:       id,
      log:           log_from,
      hook:          hook_from,
      unhook:        unhook_from,
      query:         query_from,
      observe_draw:  observe_draw_from,
      redraw:        redraw_from,
      index:         index_from,
      cached:        cached_from,
      cache:         cache_from,
      keep_frames:   keep_frames_from,
      present_again: present_again_from,
      backdrop:      backdrop_from,
   }
}

/// Whether a live library draws behind Discord's window. A library that
/// never said, from before [`Api::backdrop`], counts as drawing while it has
/// a draw callback, as Sunbird trusted it before.
#[must_use]
pub fn backdrop() -> Backdrop {
   let drawn = DRAWS
      .read()
      .unwrap_or_else(PoisonError::into_inner)
      .iter()
      .map(|&(id, _)| id)
      .collect::<BTreeSet<_>>();
   let libraries = LIBRARIES.lock().unwrap_or_else(PoisonError::into_inner);
   let live = || {
      libraries
         .iter()
         .enumerate()
         .filter(|(_, library)| library.live)
   };
   if live().any(|(id, library)| {
      library.behind == Behind::Drawing || (library.behind == Behind::Unsaid && drawn.contains(&id))
   }) {
      return Backdrop::Drawn;
   }
   live()
      .find_map(|(_, library)| {
         match &library.behind {
            Behind::Stopped(Some(reason)) => Some(Backdrop::Stopped(reason.clone())),
            _ => None,
         }
      })
      .unwrap_or(Backdrop::Waiting)
}

/// Tells the platform that what [`backdrop`] or consent answers may have
/// changed. Off the caller's thread, which can be inside a window's draw.
fn backdrop_changed() {
   let spawned = std::thread::Builder::new()
      .name("sunbird-backdrop".to_owned())
      .spawn(|| {
         if let Some(platform) = crate::platform() {
            platform.backdrop_changed();
         }
      });
   if let Err(err) = spawned {
      log::warn!("native: telling the platform about the backdrop: {err}");
   }
}

unsafe extern "C" fn backdrop_from(
   context: usize,
   drawing: i32,
   reason: *const u8,
   len: usize,
) -> i32 {
   let reason = (!reason.is_null()).then(|| {
      // SAFETY: the library passes `len` readable bytes.
      String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(reason, len) }).into_owned()
   });
   let behind = if drawing != 0 {
      Behind::Drawing
   } else {
      Behind::Stopped(reason)
   };
   let changed = LIBRARIES
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .get_mut(context)
      .filter(|library| library.live)
      .map(|library| std::mem::replace(&mut library.behind, behind.clone()) != behind);
   match changed {
      Some(true) => {
         backdrop_changed();
         0
      },
      Some(false) => 0,
      None => -1,
   }
}

/// Runs the libraries' draw callbacks. The platform's renderer draw hook
/// calls it around each draw.
pub fn draw(renderer: usize, entering: bool) {
   // Copied out so a callback can call `observe_draw`, which takes the write
   // lock on this thread.
   let draws = DRAWS.read().unwrap_or_else(PoisonError::into_inner).clone();
   for (_, callback) in draws {
      // SAFETY: the library registered `callback` with this signature and
      // stays mapped.
      unsafe { callback(renderer, i32::from(entering)) };
   }
}

fn stop_drawing(id: usize) {
   DRAWS
      .write()
      .unwrap_or_else(PoisonError::into_inner)
      .retain(|&(library, _)| library != id);
}

/// Runs `f` on library `id`, live or not.
fn with_library<T>(id: usize, f: impl FnOnce(&Library) -> T) -> Option<T> {
   LIBRARIES
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .get(id)
      .map(f)
}

fn is_live(id: usize) -> bool {
   with_library(id, |library| library.live) == Some(true)
}

fn stop_animating(id: usize) {
   let mut animating = ANIMATING.lock().unwrap_or_else(PoisonError::into_inner);
   if animating.remove(&id)
      && animating.is_empty()
      && let Some(platform) = crate::platform()
   {
      platform.animate_frames(false);
   }
}

unsafe extern "C" fn keep_frames_from(context: usize, on: i32) -> i32 {
   let mut animating = ANIMATING.lock().unwrap_or_else(PoisonError::into_inner);
   if !is_live(context) {
      return -1;
   }
   if on == 0 {
      drop(animating);
      stop_animating(context);
      return 0;
   }
   if animating.is_empty()
      && !crate::platform().is_some_and(|platform| platform.animate_frames(true))
   {
      return -1;
   }
   animating.insert(context);
   0
}

unsafe extern "C" fn present_again_from(_context: usize, pace_with_display: i32) {
   if let Some(platform) = crate::platform() {
      platform.present_again(pace_with_display != 0);
   }
}

unsafe extern "C" fn observe_draw_from(context: usize, callback: Option<DrawCallback>) -> i32 {
   if !is_live(context) {
      return -1;
   }
   stop_drawing(context);
   if let Some(callback) = callback {
      DRAWS
         .write()
         .unwrap_or_else(PoisonError::into_inner)
         .push((context, callback));
   }
   backdrop_changed();
   0
}

/// The address of the [`Parts`](phoenix_sigs::index::Parts) libraries share,
/// or 0 when the host's code couldn't be indexed.
static INDEX: OnceLock<usize> = OnceLock::new();

unsafe extern "C" fn index_from(_context: usize) -> *const c_void {
   let parts = *INDEX.get_or_init(|| {
      std::panic::catch_unwind(shared_index).unwrap_or_else(|_| {
         log::error!("native: indexing the host's code panicked");
         0
      })
   });
   std::ptr::with_exposed_provenance(parts)
}

/// Indexes the host's code for every library to share, kept for good.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", target_arch = "arm"))]
fn shared_index() -> usize {
   use phoenix_sigs::index::{
      Index,
      Isa,
   };
   let image = match crate::target() {
      Ok(image) => image,
      Err(err) => {
         log::error!("native: no image to index: {err}");
         return 0;
      },
   };
   let started = std::time::Instant::now();
   let image = Box::leak(Box::new(image));
   let index = Box::leak(Box::new(Index::new(image, Isa::HOST)));
   let shared = Box::leak(Box::new(index.share()));
   log::info!(
      "native: indexed {} for native libraries in {:?}",
      image.path,
      started.elapsed()
   );
   (&raw const *shared.parts()).expose_provenance()
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64", target_arch = "arm")))]
const fn shared_index() -> usize {
   0
}

/// What native libraries saved with [`Api::cache`], for one build of the host
/// binary, in `native-locators.json` under Sunbird's home.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Saved {
   /// The host binary's path, size and modification time.
   stamp:   String,
   /// Its address range when the results were saved.
   base:    u64,
   end:     u64,
   /// By `<plugin>/<library hash>/<name>`.
   results: BTreeMap<String, serde_json::Value>,
}

impl Saved {
   fn key(owner: &str, sha256: &str, name: &str) -> String {
      format!("{owner}/{sha256}/{name}")
   }

   /// Saves `value` for `owner`'s library `sha256`, dropping what its other
   /// libraries saved.
   fn put(&mut self, owner: &str, sha256: &str, name: &str, value: serde_json::Value) {
      let plugin = format!("{owner}/");
      let library = format!("{owner}/{sha256}/");
      self
         .results
         .retain(|key, _| !key.starts_with(&plugin) || key.starts_with(&library));
      self.results.insert(Self::key(owner, sha256, name), value);
   }
}

/// [`Saved`] for this run, read the first time a library asks.
static SAVED: Mutex<Option<Saved>> = Mutex::new(None);

fn saved_path() -> Option<PathBuf> {
   home().map(|home| home.join("native-locators.json"))
}

/// Runs `f` on what is saved for this build of the host binary.
fn with_saved<T>(f: impl FnOnce(&mut Saved) -> T) -> Option<T> {
   let mut saved = SAVED.lock().unwrap_or_else(PoisonError::into_inner);
   if saved.is_none() {
      let image = crate::target().ok()?;
      let stamp = crate::located::stamp(&image.path)?;
      let (base, end) = crate::located::span(&image)?;
      let mut found = saved_path()
         .and_then(|path| std::fs::read(path).ok())
         .and_then(|bytes| serde_json::from_slice::<Saved>(&bytes).ok())
         .filter(|old| old.stamp == stamp)
         .unwrap_or_default();
      let moved = base.wrapping_sub(found.base);
      if moved != 0 {
         let old = found.base..found.end;
         for value in found.results.values_mut() {
            crate::located::rebase(value, old.clone(), moved);
         }
      }
      *saved = Some(Saved {
         stamp,
         base,
         end,
         results: found.results,
      });
   }
   saved.as_mut().map(f)
}

/// The plugin and hash of library `context`.
fn library_of(context: usize) -> Option<(String, String)> {
   with_library(context, |library| {
      library
         .live
         .then(|| (library.owner.clone(), library.sha256.clone()))
   })
   .flatten()
}

unsafe extern "C" fn cached_from(
   context: usize,
   name: *const u8,
   len: usize,
   reply: Reply,
   slot: *mut c_void,
) -> i32 {
   if name.is_null() {
      return -1;
   }
   // SAFETY: the library passes `len` readable bytes.
   let name = String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(name, len) });
   let Some((owner, sha256)) = library_of(context) else {
      return -1;
   };
   let found = with_saved(|saved| {
      saved
         .results
         .get(&Saved::key(&owner, &sha256, &name))
         .map(ToString::to_string)
   })
   .flatten();
   let Some(json) = found else {
      return 1;
   };
   // SAFETY: the library passed `reply` and `slot` for this answer.
   unsafe { reply(slot, json.as_ptr(), json.len()) };
   0
}

unsafe extern "C" fn cache_from(
   context: usize,
   name: *const u8,
   len: usize,
   value: *const u8,
   value_len: usize,
) -> i32 {
   if name.is_null() || value.is_null() {
      return -1;
   }
   // SAFETY: the library passes `len` and `value_len` readable bytes.
   let (name, value) = unsafe {
      (
         String::from_utf8_lossy(std::slice::from_raw_parts(name, len)),
         std::slice::from_raw_parts(value, value_len),
      )
   };
   let Ok(value) = serde_json::from_slice::<serde_json::Value>(value) else {
      return -1;
   };
   let Some((owner, sha256)) = library_of(context) else {
      return -1;
   };
   let written = with_saved(|saved| {
      saved.put(&owner, &sha256, &name, value);
      saved_path().map(|path| crate::located::save(&path, saved))
   });
   match written.flatten() {
      Some(Ok(())) => 0,
      Some(Err(err)) => {
         log::warn!("[{owner}] saving {name}: {err}");
         -1
      },
      None => -1,
   }
}

unsafe extern "C" fn redraw_from(_context: usize) {
   if let Some(platform) = crate::platform() {
      platform.request_frames();
   }
}

unsafe extern "C" fn query_from(
   context: usize,
   what: *const u8,
   len: usize,
   reply: Reply,
   slot: *mut c_void,
) -> i32 {
   if what.is_null() {
      return -1;
   }
   // SAFETY: the library passes `len` readable bytes.
   let what = String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(what, len) });
   let answer = match what.as_ref() {
      "home" => home().map(|home| home.to_string_lossy().into_owned()),
      // Reads as a promise to call `backdrop`, so this library stops
      // counting as drawing just for having a draw callback.
      "backdrop" => {
         let said = {
            let mut libraries = LIBRARIES.lock().unwrap_or_else(PoisonError::into_inner);
            libraries
               .get_mut(context)
               .filter(|library| library.live)
               .map(|library| {
                  let unsaid = library.behind == Behind::Unsaid;
                  if unsaid {
                     library.behind = Behind::Waiting;
                  }
                  unsaid
               })
         };
         if said == Some(true) {
            backdrop_changed();
         }
         said.map(|_| "1".to_owned())
      },
      what => crate::platform().and_then(|platform| platform.native_query(what)),
   };
   let Some(answer) = answer else {
      return -1;
   };
   // SAFETY: the library passed `reply` and `slot` for this answer.
   unsafe { reply(slot, answer.as_ptr(), answer.len()) };
   0
}

/// Unhooks and unloads every library `owner` loaded. A plugin turned off
/// stops starting early too; a reload records its libraries again as it loads
/// them.
pub fn unload(owner: &str) {
   record(owner, None);
   *GENERATIONS
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .get_or_insert_default()
      .entry(owner.to_owned())
      .or_default() += 1;
   let mine = LIBRARIES
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .iter()
      .enumerate()
      .filter(|(_, library)| library.owner == owner && library.live)
      .map(|(id, _)| id)
      .collect::<Vec<_>>();
   for id in mine {
      retire(id, true);
   }
}

#[cfg(inline_hooks)]
fn detach(target: usize, hook: phoenix_hook::Inline) {
   use phoenix_hook::Hook as _;
   // SAFETY: the library's unload ran, so nothing should call into its
   // detours; the library stays mapped for any thread still inside one.
   if let Err(err) = unsafe { hook.detach() } {
      log::error!("native: unhooking {target:#x}: {err}");
   }
}

#[cfg(not(inline_hooks))]
const fn detach(_: usize, (): ()) {}

unsafe extern "C" fn log_from(context: usize, level: u32, text: *const u8, len: usize) {
   if text.is_null() {
      return;
   }
   // SAFETY: the library passes `len` readable bytes.
   let text = String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(text, len) });
   let owner = with_library(context, |library| library.owner.clone()).unwrap_or_default();
   match level {
      0 => log::error!("[{owner}] {text}"),
      1 => log::warn!("[{owner}] {text}"),
      2 => log::info!("[{owner}] {text}"),
      _ => log::debug!("[{owner}] {text}"),
   }
}

#[cfg(inline_hooks)]
unsafe extern "C" fn hook_from(
   context: usize,
   target: *mut c_void,
   detour: *mut c_void,
   original: *mut *mut c_void,
) -> i32 {
   use std::{
      ptr::NonNull,
      sync::atomic::AtomicPtr,
   };

   let (Some(target), Some(detour)) = (NonNull::new(target), NonNull::new(detour)) else {
      return -1;
   };
   if original.is_null() || !original.is_aligned() {
      return -1;
   }
   let Some(owner) = with_library(context, |library| library.owner.clone()) else {
      return -1;
   };
   // SAFETY: the user accepted this plugin's native code, which vouches for
   // `target` and `detour` as `Hook::attach` requires, and for `original`, an
   // aligned pointer slot that stays valid while hooked (`AtomicPtr` has the
   // layout of `*mut c_void`).
   let hooked = unsafe {
      phoenix_hook::Inline::attach_into(target, detour, &*original.cast::<AtomicPtr<c_void>>())
   };
   match hooked {
      Ok(hook) => {
         let addr = target.addr().get();
         let stray = {
            let mut libraries = LIBRARIES.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(library) = libraries.get_mut(context).filter(|library| library.live) {
               library.hooks.push((addr, hook));
               None
            } else {
               Some(hook)
            }
         };
         // The plugin unloaded while this hooked, so it comes off again.
         stray.map_or(0, |hook| {
            detach(addr, hook);
            -1
         })
      },
      Err(err) => {
         log::error!("[{owner}] native hook: {err}");
         -1
      },
   }
}

#[cfg(not(inline_hooks))]
unsafe extern "C" fn hook_from(
   _: usize,
   _: *mut c_void,
   _: *mut c_void,
   _: *mut *mut c_void,
) -> i32 {
   -1
}

unsafe extern "C" fn unhook_from(context: usize, target: *mut c_void) -> i32 {
   let mut libraries = LIBRARIES.lock().unwrap_or_else(PoisonError::into_inner);
   let Some(library) = libraries.get_mut(context) else {
      return -1;
   };
   let Some(at) = library
      .hooks
      .iter()
      .position(|(hooked, _)| *hooked == target.addr())
   else {
      return -1;
   };
   let (target, hook) = library.hooks.swap_remove(at);
   drop(libraries);
   detach(target, hook);
   0
}

/// The library's file name in `home/native`, by its hash.
fn file_name(sha256: &str) -> String {
   let extension = if cfg!(windows) {
      "dll"
   } else if cfg!(target_os = "macos") {
      "dylib"
   } else {
      "so"
   };
   format!("{sha256}.{extension}")
}

fn digest(bytes: &[u8]) -> String {
   crate::hex(&sha2::Sha256::digest(bytes))
}

/// Downloads the library unless a copy with its hash is saved already, loads
/// it and runs its `init`. Returns its id.
pub(crate) fn load(owner: &str, url: &str, sha256: &str) -> Result<usize, String> {
   let lower = sha256.to_ascii_lowercase();
   let sha256 = lower.as_str();
   if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
      return Err("sha256 is 64 hex digits".to_owned());
   }
   if !url.starts_with("https://") {
      return Err("the URL must be https".to_owned());
   }
   if !library_allowed(owner, sha256) {
      return Err("the user hasn't allowed this library yet".to_owned());
   }
   let started = generation(owner);
   let state = crate::state().ok_or("the runtime is not running")?;
   let path = state.home.join("native").join(file_name(sha256));
   let saved = std::fs::read(&path).is_ok_and(|bytes| digest(&bytes) == sha256);
   if !saved {
      let bytes = crate::fetch::get(url).map_err(|err| err.to_string())?;
      let got = digest(&bytes);
      if got != sha256 {
         return Err(format!("{url} has SHA-256 {got}, not {sha256}"));
      }
      crate::atomic_file::replace(&path, &bytes)
         .map_err(|err| format!("{}: {err}", path.display()))?;
   }
   // SAFETY: the user accepted this plugin's native code, and its hash
   // matched what the plugin pinned.
   let handle = unsafe { os::open(&path) }?;
   // SAFETY: `handle` is live, and the export has the documented signature.
   let init = unsafe { symbol::<Init>(handle, "sunbird_native_init") }
      .ok_or("the library exports no sunbird_native_init")?;
   // `init` runs again on the same image, which forgets what an earlier
   // `init` hooked, so an earlier load still live (a reload that skipped
   // `unload`) comes off first, or its hooks would refuse the new ones.
   let earlier = LIBRARIES
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .iter()
      .enumerate()
      .filter(|(_, library)| {
         library.owner == owner && library.sha256 == sha256 && library.live && !library.awaiting
      })
      .map(|(id, _)| id)
      .collect::<Vec<_>>();
   for id in earlier {
      log::warn!("[{owner}] native library loaded again while live, unloading it first");
      retire(id, true);
   }
   // The entry `load_early` made keeps the hooks its early setup added.
   let early = LIBRARIES
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .iter_mut()
      .enumerate()
      .find(|(_, library)| {
         library.owner == owner && library.sha256 == sha256 && library.live && library.awaiting
      })
      .map(|(id, library)| {
         library.awaiting = false;
         id
      });
   let id = early.unwrap_or_else(|| register(owner, sha256, handle, false));
   let api = api(id);
   // SAFETY: as above; `api` outlives the call, and the library copies what it
   // keeps.
   let status = unsafe { init(&raw const api) };
   if status != 0 || generation(owner) != started {
      // Its plugin unloaded while it loaded, or it failed: undo its hooks.
      retire(id, false);
      return Err(if status == 0 {
         "the plugin unloaded while its library loaded".to_owned()
      } else {
         format!("sunbird_native_init returned {status}")
      });
   }
   log::info!("[{owner}] loaded native library {}", path.display());
   record(owner, Some(sha256));
   let ran_last = RAN_LAST
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .get(owner)
      .is_some_and(|hashes| hashes.contains(sha256));
   if !ran_last {
      // A library the plugin didn't run last time means it changed, so its
      // early libraries it hasn't loaded again are from the old copy.
      let older = LIBRARIES
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .iter()
         .enumerate()
         .filter(|(_, library)| library.owner == owner && library.live && library.awaiting)
         .map(|(id, _)| id)
         .collect::<Vec<_>>();
      for id in older {
         retire(id, true);
      }
   }
   let started_early = EARLY
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .contains(sha256);
   // SAFETY: as above.
   if !started_early && unsafe { symbol::<Init>(handle, "sunbird_native_early") }.is_some() {
      offer_restart(owner);
   }
   Ok(id)
}

#[cfg(windows)]
mod os {
   use std::{
      ffi::c_void,
      os::windows::ffi::OsStrExt as _,
      path::Path,
   };

   #[link(name = "kernel32")]
   unsafe extern "system" {
      fn LoadLibraryW(name: *const u16) -> *mut c_void;
      fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
   }

   /// # Safety
   ///
   /// Runs the library's `DllMain`.
   pub unsafe fn open(path: &Path) -> Result<usize, String> {
      let wide = path
         .as_os_str()
         .encode_wide()
         .chain([0])
         .collect::<Vec<_>>();
      // SAFETY: `wide` is NUL-terminated, and the caller vouches for the code.
      let module = unsafe { LoadLibraryW(wide.as_ptr()) };
      if module.is_null() {
         return Err(format!(
            "{}: {}",
            path.display(),
            std::io::Error::last_os_error()
         ));
      }
      Ok(module.expose_provenance())
   }

   /// # Safety
   ///
   /// `handle` came from [`open`].
   pub unsafe fn find(handle: usize, name: &std::ffi::CStr) -> *mut c_void {
      // SAFETY: forwarded from the caller; `name` is NUL-terminated.
      unsafe {
         GetProcAddress(
            std::ptr::with_exposed_provenance_mut(handle),
            name.as_ptr().cast(),
         )
      }
   }
}

#[cfg(unix)]
mod os {
   use std::{
      ffi::{
         CStr,
         CString,
         c_void,
      },
      os::unix::ffi::OsStrExt as _,
      path::Path,
   };

   /// # Safety
   ///
   /// Runs the library's constructors.
   pub unsafe fn open(path: &Path) -> Result<usize, String> {
      let name = CString::new(path.as_os_str().as_bytes()).map_err(|err| err.to_string())?;
      // SAFETY: `name` is NUL-terminated, and the caller vouches for the code.
      let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
      if handle.is_null() {
         // SAFETY: dlerror returns a NUL-terminated string or null.
         let error = unsafe { libc::dlerror() };
         let error = if error.is_null() {
            "dlopen failed".into()
         } else {
            // SAFETY: as above.
            unsafe { CStr::from_ptr(error) }.to_string_lossy()
         };
         return Err(format!("{}: {error}", path.display()));
      }
      Ok(handle.expose_provenance())
   }

   /// # Safety
   ///
   /// `handle` came from [`open`].
   pub unsafe fn find(handle: usize, name: &CStr) -> *mut c_void {
      // SAFETY: forwarded from the caller; `name` is NUL-terminated.
      unsafe { libc::dlsym(std::ptr::with_exposed_provenance_mut(handle), name.as_ptr()) }
   }
}

/// The export `name` of library `handle` as `F`.
///
/// # Safety
///
/// `handle` came from [`os::open`], and `F` is a function pointer type matching
/// the export.
unsafe fn symbol<F: Copy>(handle: usize, name: &str) -> Option<F> {
   let name = CString::new(name).ok()?;
   // SAFETY: forwarded from the caller.
   let found = unsafe { os::find(handle, &name) };
   // SAFETY: `F` is a function pointer, as the caller vouches, the size of
   // `*mut c_void`.
   (!found.is_null()).then(|| unsafe { std::mem::transmute_copy::<*mut c_void, F>(&found) })
}

unsafe extern "C" fn take_reply(slot: *mut c_void, bytes: *const u8, len: usize) {
   if slot.is_null() || bytes.is_null() {
      return;
   }
   // SAFETY: `slot` is the `Option<Vec<u8>>` `call` passed, and the library
   // passes `len` readable bytes.
   unsafe {
      *slot.cast::<Option<Vec<u8>>>() = Some(std::slice::from_raw_parts(bytes, len).to_vec());
   }
}

/// Runs export `name` of `owner`'s library `id` with `arg`, and returns what
/// it replied.
pub(crate) fn call(
   owner: &str,
   id: u32,
   name: &str,
   arg: &[u8],
) -> Result<Option<Vec<u8>>, String> {
   let handle = usize::try_from(id)
      .ok()
      .and_then(|id| {
         with_library(id, |library| {
            (library.owner == owner && library.live).then_some(library.handle)
         })
         .flatten()
      })
      .ok_or("no such library")?;
   // SAFETY: `handle` is live, and the plugin's library declares `name` as a
   // `Call`.
   let function = unsafe { symbol::<Call>(handle, name) }
      .ok_or_else(|| format!("the library exports no {name}"))?;
   let mut reply = None::<Vec<u8>>;
   // SAFETY: as above; `arg` and `reply` outlive the call.
   unsafe { function(arg.as_ptr(), arg.len(), take_reply, (&raw mut reply).cast()) };
   Ok(reply)
}

/// Adds `load` and `call` to `native`, the plugin's `phoenix.native`.
pub fn add_api<'js>(ctx: &Ctx<'js>, plugin: &str, native: &Object<'js>) -> rquickjs::Result<()> {
   let owner = plugin.to_owned();
   native.set(
      "load",
      Function::new(
         ctx.clone(),
         move |ctx: Ctx<'js>, url: String, sha256: String| {
            let loader = owner.clone();
            in_background(&ctx, &owner, move || {
               Settlement::Int(
                  load(&loader, &url, &sha256)
                     .and_then(|id| i32::try_from(id).map_err(|err| err.to_string())),
               )
            })
         },
      )?,
   )?;
   let owner = plugin.to_owned();
   native.set(
      "call",
      Function::new(
         ctx.clone(),
         move |ctx: Ctx<'js>, id: u32, name: String, arg: rquickjs::prelude::Opt<String>| {
            let arg = arg.0.unwrap_or_default();
            call(&owner, id, &name, arg.as_bytes())
               .map(|reply| reply.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
               .map_err(|err| Exception::throw_type(&ctx, &format!("native.call: {err}")))
         },
      )?,
   )?;
   Ok(())
}

#[cfg(test)]
mod tests {
   use super::read_consent;

   #[test]
   fn reads_consent_from_before_per_library_consent() {
      let hash = "a".repeat(64);
      let consent = read_consent(format!(r#"{{"shader-background": ["{hash}"]}}"#).as_bytes());
      let plugin = &consent["shader-background"];
      assert!(plugin.libraries.contains(&hash));
      assert!(plugin.running.contains(&hash));
   }

   #[test]
   fn reads_consent_per_library() {
      let hash = "b".repeat(64);
      let consent = read_consent(
         format!(r#"{{"p": {{"libraries": ["{hash}"], "running": []}}, "q": {{}}}}"#).as_bytes(),
      );
      assert!(consent["p"].libraries.contains(&hash));
      assert!(consent["p"].running.is_empty());
      assert!(consent["q"].libraries.is_empty());
   }
}
