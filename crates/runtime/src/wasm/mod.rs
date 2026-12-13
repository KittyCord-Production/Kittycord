//! Wasm component plugins, run by wasmtime beside the `QuickJS` engine.
//!
//! - Each running plugin is a [`Session`] owning one `Store`. Blocking hooks
//!   (gateway rewrites, send interceptors) lock it and call into the guest on
//!   the caller's thread, since a hop to another thread costs up to 1.8 ms on
//!   phones against 2.4 µs for a direct call.
//! - One executor thread drives every plugin's async exports (`init`,
//!   after-hooks, button presses), holding a store only while its guest code
//!   runs.
//! - A trap leaves the guest's memory in an unknown state, so the store is
//!   dropped, which unregisters everything it held, and the plugin restarts
//!   after a backoff.
//! - Grants are the WIT interfaces the component imports.

pub mod actions;
pub mod appearance;
pub mod completions;
mod bindings;
pub mod commands;
pub mod decorations;
pub mod endpoint;
pub mod entities;
pub mod imports;
pub mod json;
pub mod pages;
pub mod picks;
pub mod regex;
pub mod session;
pub mod tabs;

use std::{
   borrow::Cow,
   collections::{
      BTreeMap,
      BTreeSet,
   },
   panic::{
      self,
      AssertUnwindSafe,
   },
   path::{
      Path,
      PathBuf,
   },
   pin::Pin,
   sync::{
      Arc,
      Mutex,
      MutexGuard,
      OnceLock,
      PoisonError,
      Weak,
      atomic::{
         AtomicBool,
         AtomicU64,
         AtomicUsize,
         Ordering,
      },
   },
   thread,
   time::{
      Duration,
      Instant,
   },
};

use session::{
   Clock,
   Io,
   Live,
   Session,
};
use sha2::Digest;
use wasmtime::{
   Config,
   Engine,
   Store,
   component::{
      Component,
      HasSelf,
      InstancePre,
      Linker,
      ResourceTable,
      types::ComponentItem,
   },
};

use crate::{
   Chosen,
   Header,
   PluginInfo,
   PluginPlatform,
   PluginState,
   Setting,
   permissions::{
      Permission,
      Permissions,
   },
};

/// Ids the wasm host hands out for registries it shares with the JS engine
/// carry this bit, so callers route them without a lookup.
pub const OWNED: u64 = 1 << 63;

/// Thread CPU time instantiation may use.
const INSTANTIATE_BUDGET: Duration = Duration::from_secs(5);

/// Threads that compile plugins at once on a cold start, at most, which
/// bounds its peak memory: the 39 bundled plugins peak at 87 MB on 8.
const COMPILERS: usize = 8;

/// Restarts after a trap, in order. A plugin that traps once more stays off.
const BACKOFF: [Duration; 3] = [
   Duration::from_secs(1),
   Duration::from_secs(5),
   Duration::from_secs(30),
];

#[derive(Debug, flub::Error)]
pub enum WasmError {
   #[error("{name}: not a component wasmtime can compile: {message}")]
   Compile { name: String, message: String },
   #[error("{name}: imports {import}, which no grant provides")]
   UnknownImport { name: String, import: String },
   #[error("{name}: the sunbird:manifest section is missing or not JSON")]
   Manifest { name: String },
   #[error("{name}: needs Kittycord {min} or newer")]
   TooOld { name: String, min: String },
   /// The plugin imports a function or type this host lacks. The WIT only
   /// grows, so the plugin was built for a newer Sunbird.
   #[error("{name}: needs a newer Kittycord ({detail})")]
   Outdated { name: String, detail: String },
   #[error("{name}: {message}")]
   Start { name: String, message: String },
   #[error("the wasm host is not running")]
   NotStarted,
}

/// The `sunbird:manifest` custom section `sunbird_sdk::plugin!` writes.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Manifest {
   #[serde(default)]
   platform:    PluginPlatform,
   description: Option<String>,
   version:     Option<String>,
   author:      Option<String>,
   #[serde(default)]
   enabled:     Option<bool>,
   min_sunbird: Option<String>,
   #[serde(default)]
   restart:     bool,
}

impl Manifest {
   /// Whether the plugin starts, by the user's choice or else its default.
   fn starts(&self, toggled: Option<bool>) -> bool {
      toggled.unwrap_or_else(|| self.enabled != Some(false))
   }
}

/// One interface a plugin may import, and the grant that allows it.
const GRANTED: [(&str, Option<Permission>); 23] = [
   ("types", None),
   ("entities", None),
   ("host", None),
   ("log", None),
   ("storage", None),
   ("settings", None),
   ("ui", None),
   ("tweaks", None),
   ("appearance", None),
   ("commands", None),
   ("regex", None),
   ("json", None),
   ("gateway", Some(Permission::Gateway)),
   ("stores", Some(Permission::Gateway)),
   ("rewrite", Some(Permission::Rewrite)),
   ("discord", Some(Permission::DiscordRead)),
   ("discord-write", Some(Permission::DiscordWrite)),
   ("http", Some(Permission::Http)),
   ("messages", Some(Permission::Messages)),
   ("native", Some(Permission::Native)),
   ("gateway-send", Some(Permission::GatewaySend)),
   ("lifecycle", None),
   ("settings-handler", None),
];

/// What a guest's store holds: the host side of every resource it created.
pub struct Guest {
   plugin:   Arc<Shared>,
   /// The session that owns this store, which registrations hold.
   session:  Weak<Session>,
   table:    ResourceTable,
   /// What each held switch holds, by setting key.
   holds:    BTreeMap<String, imports::Held>,
   /// The shortcuts the platform listens for, by setting key.
   keys:     BTreeMap<String, imports::KeyHold>,
   gif_handler:   bool,
   voice_handler: bool,
   blocking: bool,
   /// Time the guest has run since its tasks last all waited on the host,
   /// for the async budget. Time queued behind other plugins doesn't count.
   burst:    Duration,
   /// The thread CPU time when the running call started, and how much of it
   /// the call may use.
   cpu_at:   Duration,
   allowed:  Duration,
   /// Why `init` refused, which the executor turns into the failed state.
   refused:  Option<String>,
}

/// A plugin's state that outlives its store across restarts.
pub struct Shared {
   name:        String,
   permissions: Arc<Permissions>,
   specs:       Mutex<Vec<bindings::sunbird::plugin::settings::Spec>>,
   shortcuts:   Mutex<Vec<bindings::sunbird::plugin::settings::Shortcut>>,
   chosen:      Mutex<BTreeMap<String, Chosen>>,
   storage:     PathBuf,
   io:          Mutex<Io>,
   stored:      Arc<Mutex<imports::Stored>>,
}

impl Shared {
   /// Hands this plugin's secret settings to the logger to scrub, since its
   /// own log lines and errors pass through the same console as JS plugins'.
   fn redact_secrets(&self) {
      let chosen = lock(&self.chosen).clone();
      let secrets = lock(&self.specs)
         .iter()
         .filter_map(|spec| {
            match imports::setting_of(spec, chosen.get(&spec.key)).control {
               crate::Control::Secret(value) => Some(value),
               _ => None,
            }
         })
         .collect::<Vec<_>>();
      crate::console::redact(crate::console::Owner::Wasm(self.name.clone()), secrets);
   }
}

/// The handler interfaces a plugin exports. Only `lifecycle` is required,
/// the rest come with the grants whose worlds export them.
pub struct Exports {
   lifecycle:     handlers::lifecycle::Guest,
   settings:      Option<handlers::settings_handler::Guest>,
   ui:            Option<handlers::ui_handler::Guest>,
   menu:          Option<handlers::menu_handler::Guest>,
   gateway:       Option<handlers::gateway_handler::Guest>,
   rewrite:       Option<handlers::rewrite_handler::Guest>,
   discord:       Option<handlers::discord_handler::Guest>,
   discord_write: Option<handlers::discord_write_handler::Guest>,
   messages:      Option<handlers::messages_handler::Guest>,
   commands:      Option<handlers::commands_handler::Guest>,
   arguments:     Option<handlers::arguments_handler::Guest>,
   suggestions:   Option<handlers::suggestions_handler::Guest>,
   invocations:   Option<handlers::invocations_handler::Guest>,
   option_hints:  Option<handlers::option_suggestions_handler::Guest>,
   gif:           Option<handlers::gif_handler::Guest>,
   voice:         Option<handlers::voice_join_handler::Guest>,
   account:       Option<handlers::account_handler::Guest>,
   gateway_send:  Option<handlers::gateway_send_handler::Guest>,
}

use bindings::exports::sunbird::plugin as handlers;

impl Exports {
   fn load(
      store: &mut Store<Guest>,
      pre: &wasmtime::component::InstancePre<Guest>,
      instance: &wasmtime::component::Instance,
   ) -> wasmtime::Result<Self> {
      macro_rules! optional {
         ($interface:ident) => {
            handlers::$interface::GuestIndices::new(pre)
               .ok()
               .map(|indices| indices.load(&mut *store, instance))
               .transpose()?
         };
      }
      Ok(Self {
         lifecycle:     handlers::lifecycle::GuestIndices::new(pre)?.load(&mut *store, instance)?,
         settings:      optional!(settings_handler),
         ui:            optional!(ui_handler),
         menu:          optional!(menu_handler),
         gateway:       optional!(gateway_handler),
         rewrite:       optional!(rewrite_handler),
         discord:       optional!(discord_handler),
         discord_write: optional!(discord_write_handler),
         messages:      optional!(messages_handler),
         commands:      optional!(commands_handler),
         arguments:     optional!(arguments_handler),
         suggestions:   optional!(suggestions_handler),
         invocations:   optional!(invocations_handler),
         option_hints:  optional!(option_suggestions_handler),
         gif:           optional!(gif_handler),
         voice:         optional!(voice_join_handler),
         account:       optional!(account_handler),
         gateway_send:  optional!(gateway_send_handler),
      })
   }
}


/// Work the executor runs inside `run_concurrent`.
type Job = Box<
   dyn for<'a> FnOnce(
         &'a wasmtime::component::Accessor<Guest>,
         Arc<Exports>,
      ) -> Pin<Box<dyn Future<Output = wasmtime::Result<()>> + Send + 'a>>
      + Send,
>;

/// Where a plugin is in its life. Every start carries a token, so a restart
/// or start that a stop or another start overtook never publishes.
enum Lifecycle {
   Unsupported { requested: bool },
   Off,
   Starting { token: u64, traps: u32 },
   Running { session: Arc<Session>, traps: u32 },
   Backoff { token: u64, traps: u32 },
   Failed(String),
}

fn token() -> u64 {
   static NEXT: AtomicU64 = AtomicU64::new(1);
   NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone)]
pub(super) enum Source {
   File { path: PathBuf, sha256: [u8; 32] },
   Bytes(Arc<[u8]>),
}

impl Source {
   pub(super) fn file(path: PathBuf, bytes: &[u8]) -> Self {
      Self::File {
         path,
         sha256: sha2::Sha256::digest(bytes).into(),
      }
   }

   fn read(&self) -> std::io::Result<Cow<'_, [u8]>> {
      match self {
         Self::File { path, sha256 } => {
            let bytes = std::fs::read(path)?;
            if sha2::Sha256::digest(&bytes).as_slice() != sha256 {
               return Err(std::io::Error::new(
                  std::io::ErrorKind::InvalidData,
                  "plugin file changed on disk",
               ));
            }
            Ok(Cow::Owned(bytes))
         },
         Self::Bytes(bytes) => Ok(Cow::Borrowed(bytes)),
      }
   }

   fn to_arc(&self) -> Option<Arc<[u8]>> {
      match self {
         Self::File { .. } => self.read().ok().map(|bytes| Arc::from(bytes.into_owned())),
         Self::Bytes(bytes) => Some(Arc::clone(bytes)),
      }
   }
}

pub(crate) struct Plugin {
   shared: Arc<Shared>,
   source: Source,
   crc:    u32,
   sha256: String,
   header: Header,
   state:  Mutex<Lifecycle>,
}

pub(super) struct Checked {
   manifest:    Manifest,
   code:        Code,
   permissions: Permissions,
}

pub(super) struct PreparedBundled {
   source:  Source,
   bytes:   Vec<u8>,
   choices: Choices,
   checked: Checked,
}

enum Code {
   Linked(InstancePre<Guest>),
   /// Left off, so it compiles once turned on and a cold start skips it.
   Deferred,
   /// Targets another platform.
   Foreign,
}

pub struct Host {
   engine:  Engine,
   linker:  Linker<Guest>,
   plugins: Mutex<BTreeMap<String, Arc<Plugin>>>,
   /// The components the patcher bundled, which a Discord update carries over.
   bundled: Mutex<BTreeMap<String, Source>>,
   clock:   Clock,
   cache:   PathBuf,
}

static HOST: OnceLock<Host> = OnceLock::new();

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
   mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[must_use]
pub fn host() -> Option<&'static Host> {
   HOST.get()
}

/// Starts the engine. Plugins load afterwards through [`Host::load`].
pub fn start(home: &Path) -> Result<&'static Host, WasmError> {
   if let Some(host) = HOST.get() {
      return Ok(host);
   }
   let failed = |name: &str| {
      let name = name.to_owned();
      move |err: wasmtime::Error| {
         WasmError::Start {
            name,
            message: err.to_string(),
         }
      }
   };
   let mut config = Config::new();
   config
      .wasm_component_model_async(true)
      .concurrency_support(true)
      .epoch_interruption(true)
      .max_wasm_stack(256 << 10);
   // At 128 MiB per plugin, armv7's 4 GiB address space failed the mmap
   // after 12 plugins, so 32-bit keeps wasmtime's 10 MiB default.
   if cfg!(target_pointer_width = "64") {
      config.memory_reservation(128 << 20);
   }
   // iOS forbids writable executable pages, so it runs Pulley bytecode
   // there, without the signal handlers native code traps through.
   let pulley = if cfg!(target_pointer_width = "32") {
      Some("pulley32")
   } else if cfg!(target_os = "ios") {
      config.signals_based_traps(false);
      Some("pulley64")
   } else {
      None
   };
   if let Some(pulley) = pulley {
      config.target(pulley).map_err(failed("engine"))?;
   }
   let engine = Engine::new(&config).map_err(failed("engine"))?;
   let mut linker = Linker::new(&engine);
   bindings::Plugin::add_to_linker::<Guest, HasSelf<Guest>>(&mut linker, |guest| guest)
      .map_err(failed("linker"))?;
   let cache = home.join("cache").join("wasm").join(format!(
      "{:016x}",
      hash(&engine.precompile_compatibility_hash())
   ));
   let threads = |err: std::io::Error| {
      WasmError::Start {
         name:    "threads".to_owned(),
         message: err.to_string(),
      }
   };
   let clock = Clock::start(engine.clone()).map_err(threads)?;
   session::start_exec().map_err(threads)?;
   Ok(HOST.get_or_init(|| {
      Host {
         engine,
         linker,
         plugins: Mutex::new(BTreeMap::new()),
         bundled: Mutex::new(BTreeMap::new()),
         clock,
         cache,
      }
   }))
}

fn hash(value: &impl std::hash::Hash) -> u64 {
   use std::hash::{
      BuildHasher,
      BuildHasherDefault,
      DefaultHasher,
   };
   BuildHasherDefault::<DefaultHasher>::default().hash_one(value)
}

impl Host {
   fn store_bundled(&self, bytes: &[u8]) -> Source {
      let sha256: [u8; 32] = sha2::Sha256::digest(bytes).into();
      let dir = self.cache.join("bundled");
      let path = dir.join(format!("{}.wasm", crate::hex(&sha256)));
      let write = || {
         std::fs::create_dir_all(&dir)?;
         crate::atomic_file::replace(&path, bytes)
      };
      if std::fs::read(&path).is_ok_and(|existing| existing == bytes) || write().is_ok() {
         Source::File { path, sha256 }
      } else {
         Source::Bytes(Arc::from(bytes))
      }
   }

   /// Compiles the plugins in `found` whose code isn't cached yet, several at
   /// once, so [`Self::load_installed`] finds each one cached and starts them
   /// in order, as closely spaced as on a warm start.
   fn compile_missing(
      &self,
      found: &BTreeMap<String, std::io::Result<(Source, Vec<u8>)>>,
      saved: &SavedChoices,
   ) {
      // Android loads plugins in the library's constructor, under the linker's
      // lock, which a compiler panic unwinding on another thread would wait on
      // forever while the constructor waits for that thread.
      if cfg!(target_os = "android") {
         return;
      }
      // Largest first, so the slowest compile never starts last.
      let mut plugins = found
         .iter()
         .filter_map(|(name, entry)| {
            let (_, bytes) = entry.as_ref().ok()?;
            let manifest = vet(name, bytes).ok()?;
            (manifest.platform.supported() && manifest.starts(saved.toggled(name)))
               .then_some((name, bytes))
         })
         .collect::<Vec<_>>();
      plugins.sort_by_key(|(_, bytes)| std::cmp::Reverse(bytes.len()));
      let threads = thread::available_parallelism()
         .map_or(1, std::num::NonZero::get)
         .min(COMPILERS)
         .min(plugins.len());
      if threads < 2 {
         return;
      }
      // Without a cache the load loop would compile every plugin again.
      if let Err(err) = std::fs::create_dir_all(&self.cache) {
         log::warn!(
            "wasm: no code cache at {}, compiling plugins one at a time: {err}",
            self.cache.display()
         );
         return;
      }
      let next = AtomicUsize::new(0);
      let unwritable = AtomicBool::new(false);
      // The threads hash the plugins too, which is all a warm start does here.
      let work = || {
         while let Some((name, bytes)) = plugins.get(next.fetch_add(1, Ordering::Relaxed)) {
            if unwritable.load(Ordering::Relaxed) {
               continue;
            }
            let cached = self.cache_path(bytes);
            if !cached.exists() {
               // The load loop compiles a plugin that fails or panics here
               // again, and reports it there after the plugins before it
               // have started.
               let built =
                  panic::catch_unwind(AssertUnwindSafe(|| self.build(name, bytes, &cached)));
               // A cache that takes no file would have the loop compile
               // every plugin a second time.
               if matches!(built, Ok(Ok(_))) && !cached.exists() {
                  unwritable.store(true, Ordering::Relaxed);
               }
            }
         }
      };
      thread::scope(|scope| {
         for _ in 0..threads {
            // A thread the OS refuses leaves its share to the others, or to
            // the load loop.
            if let Err(err) = thread::Builder::new()
               .name("sunbird-wasm-compile".to_owned())
               .spawn_scoped(scope, work)
            {
               log::warn!("wasm: could not start a compile thread: {err}");
            }
         }
      });
   }

   /// Compiles `bytes`, or loads the cached code for them.
   fn compile(&self, name: &str, bytes: &[u8]) -> Result<Component, WasmError> {
      let cached = self.cache_path(bytes);
      self
         .cached(name, &cached)
         .map_or_else(|| self.build(name, bytes, &cached), Ok)
   }

   /// Where the code compiled from `bytes` is cached.
   fn cache_path(&self, bytes: &[u8]) -> PathBuf {
      self.cache.join(format!("{}.cwasm", crate::hex(&sha2::Sha256::digest(bytes))))
   }

   /// The code cached at `cached`. One that exists and won't load is logged,
   /// since every launch then compiles it again.
   fn cached(&self, name: &str, cached: &Path) -> Option<Component> {
      // SAFETY: the cache directory is keyed by this engine's compatibility
      // hash and only this process writes `.cwasm` files into it.
      match unsafe { Component::deserialize_file(&self.engine, cached) } {
         Ok(component) => Some(component),
         Err(err) => {
            if cached.exists() {
               log::warn!("wasm: cached code for {name} did not load, compiling again: {err:#}");
            }
            None
         },
      }
   }

   /// Compiles `bytes` and caches the code at `cached`.
   fn build(&self, name: &str, bytes: &[u8], cached: &Path) -> Result<Component, WasmError> {
      let started = Instant::now();
      let component = Component::new(&self.engine, bytes).map_err(|err| {
         WasmError::Compile {
            name:    name.to_owned(),
            message: format!("{err:#}"),
         }
      })?;
      log::info!("wasm: compiled {name} in {:?}", started.elapsed());
      if let Ok(code) = component.serialize()
         && std::fs::create_dir_all(&self.cache).is_ok()
         && let Err(err) = crate::atomic_file::replace(cached, &code)
      {
         log::warn!("wasm: could not cache {name}: {err}");
      }
      Ok(component)
   }

   /// The grants `component` asks for by importing their interfaces.
   fn grants(&self, name: &str, component: &Component) -> Result<BTreeSet<Permission>, WasmError> {
      let mut grants = BTreeSet::new();
      for (import, item) in component.component_type().imports(&self.engine) {
         if !matches!(item.ty, ComponentItem::ComponentInstance(_)) {
            continue;
         }
         let interface = import
            .strip_prefix("sunbird:plugin/")
            .and_then(|rest| rest.split('@').next());
         let Some((_, grant)) =
            interface.and_then(|interface| GRANTED.iter().find(|(known, _)| *known == interface))
         else {
            return Err(WasmError::UnknownImport {
               name:   name.to_owned(),
               import: import.to_owned(),
            });
         };
         grants.extend(*grant);
      }
      Ok(grants)
   }

   /// What `bytes` would load as plugin `name`: its manifest, code and grants,
   /// or why this host can't run it.
   pub(super) fn check(&self, name: &str, bytes: &[u8]) -> Result<Checked, WasmError> {
      let manifest = vet(name, bytes)?;
      self.checked(name, bytes, manifest)
   }

   fn checked(&self, name: &str, bytes: &[u8], manifest: Manifest) -> Result<Checked, WasmError> {
      if !manifest.platform.supported() {
         // Keep foreign components visible without compiling them or resolving their imports.
         if !wasmparser::Parser::is_component(bytes) {
            return Err(WasmError::Compile {
               name: name.to_owned(),
               message: "expected a WebAssembly component".to_owned(),
            });
         }
         wasmparser::Validator::new()
            .validate_all(bytes)
            .map_err(|err| WasmError::Compile {
               name:    name.to_owned(),
               message: err.to_string(),
            })?;
         return Ok(Checked {
            manifest,
            code: Code::Foreign,
            permissions: grants_of(name, bytes)?,
         });
      }
      let (pre, grants) = self.link(name, bytes)?;
      Ok(Checked {
         manifest,
         code: Code::Linked(pre),
         permissions: Permissions::Declared(grants),
      })
   }

   /// The code of plugin `name` linked against this host, and the grants its
   /// imports ask for.
   fn link(
      &self,
      name: &str,
      bytes: &[u8],
   ) -> Result<(InstancePre<Guest>, BTreeSet<Permission>), WasmError> {
      let component = self.compile(name, bytes)?;
      let grants = self.grants(name, &component)?;
      let pre = self.linker.instantiate_pre(&component).map_err(|err| {
         WasmError::Outdated {
            name:   name.to_owned(),
            detail: err.to_string(),
         }
      })?;
      if let Err(err) = handlers::lifecycle::GuestIndices::new(&pre) {
         return Err(WasmError::Start {
            name:    name.to_owned(),
            message: format!("{err:#}"),
         });
      }
      Ok((pre, grants))
   }

   /// Loads or replaces the plugin `name` from `bytes`, starting it when the
   /// user has it on. Returns whether a start was attempted.
   fn load(
      &'static self,
      name: &str,
      source: Source,
      bytes: &[u8],
      choices: Choices,
   ) -> Result<bool, WasmError> {
      let state = crate::state().ok_or(WasmError::NotStarted)?;
      let checked = self.check_for_choices(name, bytes, &choices)?;
      Ok(self.load_checked(name, source, bytes, choices, checked, state.storage_path(name)))
   }

   fn check_for_choices(
      &self,
      name: &str,
      bytes: &[u8],
      choices: &Choices,
   ) -> Result<Checked, WasmError> {
      let manifest = vet(name, bytes)?;
      if manifest.platform.supported() && !manifest.starts(choices.enabled) {
         Ok(Checked {
            manifest,
            code: Code::Deferred,
            permissions: grants_of(name, bytes)?,
         })
      } else {
         self.checked(name, bytes, manifest)
      }
   }

   pub(super) fn load_checked(
      &'static self,
      name: &str,
      source: Source,
      bytes: &[u8],
      choices: Choices,
      checked: Checked,
      storage: PathBuf,
   ) -> bool {
      let Checked {
         manifest,
         code,
         permissions,
      } = checked;
      let Choices { enabled, chosen } = choices;
      let requested = manifest.starts(enabled);
      let header = Header {
         platform:    manifest.platform,
         description: manifest.description,
         version:     manifest.version,
         author:      manifest.author,
         default_off: manifest.enabled == Some(false),
         min_sunbird: manifest.min_sunbird,
         restart:     manifest.restart,
      };
      let crc = crc32fast::hash(bytes);
      let sha256 = crate::repos::sha256(bytes);
      let token = token();
      let plugin = Arc::new(Plugin {
         shared: Arc::new(Shared {
            name:        name.to_owned(),
            permissions: Arc::new(permissions),
            specs:       Mutex::new(Vec::new()),
            shortcuts:   Mutex::new(Vec::new()),
            chosen:      Mutex::new(chosen),
            stored:      imports::stored(&storage),
            storage,
            io:          Mutex::default(),
         }),
         source,
         crc,
         sha256,
         header,
         state: Mutex::new(if matches!(code, Code::Foreign) {
            Lifecycle::Unsupported { requested }
         } else if requested {
            Lifecycle::Starting { token, traps: 0 }
         } else {
            Lifecycle::Off
         }),
      });
      let previous = lock(&self.plugins).insert(name.to_owned(), Arc::clone(&plugin));
      if let Some(previous) = previous {
         previous.stop(Lifecycle::Off);
      }
      let (Code::Linked(pre), true) = (code, requested) else {
         return false;
      };
      self.boot(&plugin, &pre, token);
      true
   }

   /// Starts a session for `plugin` if it is still starting under `token`.
   fn boot(&'static self, plugin: &Arc<Plugin>, pre: &InstancePre<Guest>, token: u64) {
      let session = Arc::new(Session::new(
         Arc::clone(&plugin.shared),
         Arc::downgrade(plugin),
      ));
      let guest = Guest {
         plugin:   Arc::clone(&plugin.shared),
         session:  Arc::downgrade(&session),
         table:    ResourceTable::new(),
         holds:    BTreeMap::new(),
         keys:     BTreeMap::new(),
         gif_handler:   false,
         voice_handler: false,
         blocking: false,
         burst:    Duration::ZERO,
         cpu_at:   Duration::ZERO,
         allowed:  Duration::ZERO,
         refused:  None,
      };
      let mut store = session::store(&self.engine, guest);
      session::arm(&mut store, INSTANTIATE_BUDGET);
      self.clock.enter();
      let instance = futures::executor::block_on(pre.instantiate_async(&mut store))
         .and_then(|instance| Exports::load(&mut store, pre, &instance));
      self.clock.leave();
      let instance = match instance {
         Ok(instance) => Arc::new(instance),
         Err(err) => {
            plugin.fail_start(token, format!("{err:#}"));
            return;
         },
      };
      {
         let mut state = lock(&plugin.state);
         let Lifecycle::Starting { token: now, traps } = *state else {
            return;
         };
         if now != token {
            return;
         }
         store.data_mut().gif_handler = instance.gif.is_some();
         store.data_mut().voice_handler = instance.voice.is_some();
         session.start(Live { store, instance });
         *state = Lifecycle::Running {
            session: Arc::clone(&session),
            traps,
         };
      }
      session.run(Box::new(move |accessor, instance| {
         Box::pin(async move {
            let started = instance.lifecycle.call_init(accessor).await?;
            if let Err(message) = started {
               accessor.with(|mut access| access.get().refused = Some(message));
            }
            Ok(())
         })
      }));
   }

   /// Compiles plugin `plugin` and boots it under `token`.
   fn restart(&'static self, plugin: &Arc<Plugin>, token: u64) {
      let name = &plugin.shared.name;
      let bytes = match plugin.source.read() {
         Ok(bytes) => bytes,
         Err(err) => {
            plugin.fail_start(token, format!("could not read plugin: {err}"));
            return;
         },
      };
      let linked = self.link(name, &bytes).and_then(|(pre, grants)| {
         // A plugin loaded while off took its grants from its import names,
         // and its code must not link against more.
         match &*plugin.shared.permissions {
            Permissions::Declared(declared) if *declared == grants => Ok(pre),
            _ => {
               Err(WasmError::Start {
                  name:    name.clone(),
                  message: "its code asks for other grants than its import names".to_owned(),
               })
            },
         }
      });
      match linked {
         Ok(pre) => self.boot(plugin, &pre, token),
         Err(err) => plugin.fail_start(token, err.to_string()),
      }
   }

   fn plugin(&self, name: &str) -> Option<Arc<Plugin>> {
      lock(&self.plugins).get(name).cloned()
   }

   /// The component the patcher bundled as plugin `name`.
   #[must_use]
   pub fn bundled(&self, name: &str) -> Option<Arc<[u8]>> {
      lock(&self.bundled).get(name).cloned()?.to_arc()
   }

   pub(super) fn prepare_bundled(
      &self,
      name: &str,
      choices_path: &Path,
   ) -> Result<Option<PreparedBundled>, WasmError> {
      let Some(source) = lock(&self.bundled).get(name).cloned() else {
         return Ok(None);
      };
      let choices = choices(choices_path, name)?;
      let bytes = source
         .read()
         .map_err(|err| {
            WasmError::Start {
               name:    name.to_owned(),
               message: err.to_string(),
            }
         })?
         .into_owned();
      let checked = self.check_for_choices(name, &bytes, &choices)?;
      Ok(Some(PreparedBundled {
         source,
         bytes,
         choices,
         checked,
      }))
   }

   pub(super) fn activate_bundled(
      &'static self,
      name: &str,
      prepared: PreparedBundled,
      storage: PathBuf,
   ) -> bool {
      self.load_checked(
         name,
         prepared.source,
         &prepared.bytes,
         prepared.choices,
         prepared.checked,
         storage,
      )
   }

   /// The component plugin `name` runs.
   #[must_use]
   pub fn code(&self, name: &str) -> Option<Arc<[u8]>> {
      self.plugin(name)?.source.to_arc()
   }

   #[must_use]
   pub fn code_crc(&self, name: &str) -> Option<u32> {
      self.plugin(name).map(|plugin| plugin.crc)
   }

   #[must_use]
   pub fn code_sha256(&self, name: &str) -> Option<String> {
      self.plugin(name).map(|plugin| plugin.sha256.clone())
   }

   /// What plugin `name`'s imports grant it.
   #[must_use]
   pub fn permissions(&self, name: &str) -> Option<Arc<Permissions>> {
      self
         .plugin(name)
         .map(|plugin| Arc::clone(&plugin.shared.permissions))
   }

   #[must_use]
   pub fn owns(&self, name: &str) -> bool {
      lock(&self.plugins).contains_key(name)
   }

   #[must_use]
   pub fn plugins(&self) -> Vec<PluginInfo> {
      lock(&self.plugins)
         .values()
         .map(|plugin| plugin.info())
         .collect()
   }

   pub fn set_enabled(&'static self, name: &str, enabled: bool) -> Result<(), crate::ToggleError> {
      let plugin = self.plugin(name).ok_or(crate::ToggleError::Missing)?;
      if !plugin.header.platform.supported() {
         return Err(crate::ToggleError::Unsupported);
      }
      if !enabled {
         plugin.stop(Lifecycle::Off);
         return Ok(());
      }
      let token = token();
      {
         let mut state = lock(&plugin.state);
         if !matches!(*state, Lifecycle::Off | Lifecycle::Failed(_)) {
            return Ok(());
         }
         *state = Lifecycle::Starting { token, traps: 0 };
      }
      self.restart(&plugin, token);
      Ok(())
   }

   /// Loads `bundled` and every `*.wasm` file in `dir`, a file replacing the
   /// bundled plugin of its name, as the user left them in `choices_path`, and
   /// returns the names that started.
   pub fn load_installed(
      &'static self,
      dir: &Path,
      choices_path: &Path,
      bundled: BTreeMap<String, Vec<u8>>,
   ) -> Vec<String> {
      let mut found = BTreeMap::new();
      for (name, bytes) in bundled {
         let source = self.store_bundled(&bytes);
         lock(&self.bundled).insert(name.clone(), source.clone());
         found.insert(name, Ok((source, bytes)));
      }
      for path in std::fs::read_dir(dir)
         .into_iter()
         .flatten()
         .filter_map(Result::ok)
         .map(|entry| entry.path())
      {
         let Some(name) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .filter(|_| path.extension().is_some_and(|ext| ext == "wasm"))
            .map(str::to_owned)
         else {
            continue;
         };
         let entry = std::fs::read(&path).map(|bytes| (Source::file(path, &bytes), bytes));
         found.insert(name, entry);
      }
      let mut saved = SavedChoices::read(choices_path);
      // No plugin starts without its choices, so none is compiled for nothing.
      if let Ok(saved) = &saved {
         self.compile_missing(&found, saved);
      }
      let mut names = Vec::new();
      for (name, entry) in found {
         let loaded = entry
            .map_err(|err| {
               WasmError::Start {
                  name:    name.clone(),
                  message: err.to_string(),
               }
            })
            .and_then(|(source, bytes)| {
               let choices = saved
                  .as_mut()
                  .map(|saved| saved.take(&name))
                  .map_err(|message| {
                     WasmError::Start {
                        name:    name.clone(),
                        message: message.clone(),
                     }
                  })?;
               self.load(&name, source, &bytes, choices)
            });
         match loaded {
            Ok(true) => names.push(name),
            Ok(false) => {},
            Err(err) => log::error!("{err}, loading the other plugins"),
         }
      }
      names
   }

   /// Starts `name` again from its file, with its settings kept.
   pub fn reload(&'static self, name: &str) {
      let Some(plugin) = self.plugin(name) else {
         return;
      };
      let token = token();
      let old = {
         let mut state = lock(&plugin.state);
         if matches!(*state, Lifecycle::Off | Lifecycle::Unsupported { .. }) {
            return;
         }
         std::mem::replace(&mut *state, Lifecycle::Starting { token, traps: 0 })
      };
      if let Lifecycle::Running { session, .. } = old {
         session.close();
      }
      // The new session loads its native libraries again, whose `init` runs
      // on the same image and expects the old hooks gone.
      crate::native::unload(name);
      self.restart(&plugin, token);
   }

   /// Each wasm plugin the user turned on or off against its default.
   #[must_use]
   pub fn toggled(&self) -> (Vec<String>, Vec<String>) {
      let (mut enabled, mut disabled) = (Vec::new(), Vec::new());
      for (name, plugin) in lock(&self.plugins).iter() {
         match (plugin.header.default_off, plugin.requested()) {
            (true, true) => enabled.push(name.clone()),
            (false, false) => disabled.push(name.clone()),
            _ => {},
         }
      }
      (enabled, disabled)
   }

   pub fn unload(&self, name: &str) {
      let plugin = lock(&self.plugins).remove(name);
      if let Some(plugin) = plugin {
         plugin.stop(Lifecycle::Off);
         crate::console::redact(crate::console::Owner::Wasm(name.to_owned()), []);
      }
   }

   pub fn set_setting(&self, name: &str, key: &str, value: Chosen) {
      let Some(plugin) = self.plugin(name) else {
         return;
      };
      lock(&plugin.shared.chosen).insert(key.to_owned(), value.clone());
      plugin.shared.redact_secrets();
      let key = key.to_owned();
      let Some(session) = plugin.session() else {
         return;
      };
      session.run(Box::new(move |accessor, instance| {
         Box::pin(async move {
            accessor.with(|mut access| access.get().sync_holds());
            match instance.settings.as_ref() {
               Some(handler) => {
                  handler
                     .call_on_change(accessor, key, imports::value_of(&value))
                     .await
               },
               None => Ok(()),
            }
         })
      }));
   }

   pub fn press(&self, name: &str, key: &str) {
      let Some(plugin) = self.plugin(name) else {
         return;
      };
      let key = key.to_owned();
      let Some(session) = plugin.session() else {
         return;
      };
      session.run(Box::new(move |accessor, instance| {
         Box::pin(async move {
            match instance.settings.as_ref() {
               Some(handler) => handler.call_on_press(accessor, key).await,
               None => Ok(()),
            }
         })
      }));
   }

   /// Tells every running plugin that exports `account-handler` that `user`
   /// came to the front.
   pub fn account_switched(&self, user: u64) {
      let plugins = lock(&self.plugins).values().cloned().collect::<Vec<_>>();
      for session in plugins.iter().filter_map(|plugin| plugin.session()) {
         session.run(Box::new(move |accessor, instance| {
            Box::pin(async move {
               match instance.account.as_ref() {
                  Some(handler) => handler.call_switched(accessor, user).await,
                  None => Ok(()),
               }
            })
         }));
      }
   }

   /// Each running plugin's settings choices, for `plugins.json`.
   #[must_use]
   pub fn chosen(&self) -> BTreeMap<String, BTreeMap<String, Chosen>> {
      lock(&self.plugins)
         .iter()
         .map(|(name, plugin)| (name.clone(), lock(&plugin.shared.chosen).clone()))
         .filter(|(_, chosen)| !chosen.is_empty())
         .collect()
   }
}

impl Plugin {
   fn session(&self) -> Option<Arc<Session>> {
      match &*lock(&self.state) {
         Lifecycle::Running { session, .. } => Some(Arc::clone(session)),
         _ => None,
      }
   }

   fn requested(&self) -> bool {
      match *lock(&self.state) {
         Lifecycle::Unsupported { requested } => requested,
         Lifecycle::Off => false,
         _ => true,
      }
   }

   /// Moves to `next`, dropping the running store.
   fn stop(&self, next: Lifecycle) {
      let old = std::mem::replace(&mut *lock(&self.state), next);
      if let Lifecycle::Running { session, .. } = old {
         session.close();
      }
      crate::native::unload(&self.shared.name);
   }

   /// Marks a start under `token` failed, unless something overtook it.
   fn fail_start(&self, token: u64, message: String) {
      let mut state = lock(&self.state);
      if matches!(*state, Lifecycle::Starting { token: now, .. } if now == token) {
         log::error!("[{}] {message}", self.shared.name);
         *state = Lifecycle::Failed(message);
      }
   }

   /// Marks the plugin failed if `session` still runs it.
   fn failed_by(&self, session: &Arc<Session>, message: String) {
      let mut state = lock(&self.state);
      if !matches!(&*state, Lifecycle::Running { session: now, .. } if Arc::ptr_eq(now, session)) {
         return;
      }
      log::error!("[{}] {message}", self.shared.name);
      let old = std::mem::replace(&mut *state, Lifecycle::Failed(message));
      drop(state);
      if let Lifecycle::Running { session, .. } = old {
         session.close();
      }
      crate::native::unload(&self.shared.name);
   }

   /// Restarts after a backoff when `session`, which trapped, still runs the
   /// plugin, and turns it off after the last one.
   fn trapped_in(self: &Arc<Self>, session: &Arc<Session>, err: &wasmtime::Error) {
      let name = &self.shared.name;
      let mut state = lock(&self.state);
      let Lifecycle::Running { session: now, traps } = &*state else {
         return;
      };
      if !Arc::ptr_eq(now, session) {
         return;
      }
      let traps = traps + 1;
      let Some(wait) = BACKOFF.get(traps as usize - 1).copied() else {
         log::error!("[{name}] turned off after trapping {traps} times: {err:#}");
         let old = std::mem::replace(
            &mut *state,
            Lifecycle::Failed(format!("trapped {traps} times, last: {err:#}")),
         );
         drop(state);
         if let Lifecycle::Running { session, .. } = old {
            session.close();
         }
         crate::native::unload(name);
         return;
      };
      log::error!("[{name}] trapped, restarting in {wait:?}: {err:#}");
      let token = token();
      let old = std::mem::replace(&mut *state, Lifecycle::Backoff { token, traps });
      drop(state);
      if let Lifecycle::Running { session, .. } = old {
         session.close();
      }
      crate::native::unload(name);
      let (Some(exec), Some(host)) = (session::exec(), host()) else {
         return;
      };
      let plugin = Arc::downgrade(self);
      exec.after(
         wait,
         Box::new(move || {
            let Some(plugin) = plugin.upgrade() else {
               return;
            };
            {
               let mut state = lock(&plugin.state);
               let Lifecycle::Backoff { token: now, traps } = *state else {
                  return;
               };
               if now != token {
                  return;
               }
               *state = Lifecycle::Starting { token, traps };
            }
            // Compiling can take a second, which the executor can't spend.
            let starting = Arc::clone(&plugin);
            if let Err(err) = std::thread::Builder::new()
               .name("sunbird-wasm-restart".to_owned())
               .spawn(move || host.restart(&starting, token))
            {
               plugin.fail_start(token, format!("no restart thread: {err}"));
            }
         }),
      );
   }

   fn info(&self) -> PluginInfo {
      let specs = lock(&self.shared.specs).clone();
      // Phones have no keyboard shortcuts to change.
      let shortcuts = if cfg!(any(target_os = "android", target_os = "ios")) {
         Vec::new()
      } else {
         lock(&self.shared.shortcuts).clone()
      };
      let chosen = lock(&self.shared.chosen).clone();
      let state = match &*lock(&self.state) {
         Lifecycle::Unsupported { requested } => PluginState::Unsupported { requested: *requested },
         Lifecycle::Off => PluginState::Off,
         Lifecycle::Failed(error) => PluginState::Failed(error.clone()),
         _ => PluginState::On,
      };
      PluginInfo {
         name: self.shared.name.clone(),
         state,
         installed: true,
         header: self.header.clone(),
         settings: specs
            .iter()
            .map(|spec| imports::setting_of(spec, chosen.get(&spec.key)))
            .chain(
               shortcuts
                  .iter()
                  .map(|spec| imports::shortcut_setting(spec, chosen.get(&spec.key))),
            )
            .collect::<Vec<Setting>>(),
         permissions: self.shared.permissions.declared(),
      }
   }
}

/// How the user left a plugin in `plugins.json`.
#[derive(Default)]
pub struct Choices {
   /// `None` when the user never toggled it, so its default applies.
   pub(super) enabled: Option<bool>,
   chosen:             BTreeMap<String, Chosen>,
}

#[derive(Default, serde::Deserialize)]
struct SavedChoices {
   #[serde(default)]
   disabled: BTreeSet<String>,
   #[serde(default)]
   enabled:  BTreeSet<String>,
   #[serde(default)]
   settings: BTreeMap<String, BTreeMap<String, Chosen>>,
}

impl SavedChoices {
   /// The choices file the JS engine keeps. A file that exists but can't be
   /// read is an error, and one that doesn't parse gets the defaults, as in
   /// the JS engine.
   fn read(path: &Path) -> Result<Self, String> {
      match std::fs::read(path) {
         Ok(bytes) => {
            Ok(serde_json::from_slice(&bytes).unwrap_or_else(|err| {
               log::warn!(
                  "wasm: {} does not parse, plugins get their defaults: {err}",
                  path.display()
               );
               Self::default()
            }))
         },
         Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
         Err(err) => Err(format!("{}: {err}", path.display())),
      }
   }

   /// Whether the user turned plugin `name` on or off.
   fn toggled(&self, name: &str) -> Option<bool> {
      if self.disabled.contains(name) {
         Some(false)
      } else if self.enabled.contains(name) {
         Some(true)
      } else {
         None
      }
   }

   /// Takes plugin `name`'s entry.
   fn take(&mut self, name: &str) -> Choices {
      Choices {
         enabled: if crate::safe_mode() {
            Some(false)
         } else {
            self.toggled(name)
         },
         chosen:  self.settings.remove(name).unwrap_or_default(),
      }
   }
}

/// Plugin `name`'s entry in the choices file the JS engine keeps.
pub fn choices(path: &Path, name: &str) -> Result<Choices, WasmError> {
   SavedChoices::read(path)
      .map(|mut saved| saved.take(name))
      .map_err(|message| {
         WasmError::Start {
            name: name.to_owned(),
            message,
         }
      })
}

/// What a component would be granted as plugin `name`.
///
/// Reads its import names without compiling it. Updates staged for a newer
/// loader may import interfaces this one lacks, which only that loader can
/// judge.
pub fn grants_of(name: &str, bytes: &[u8]) -> Result<Permissions, WasmError> {
   let broken = |err: wasmparser::BinaryReaderError| {
      WasmError::Compile {
         name:    name.to_owned(),
         message: err.to_string(),
      }
   };
   let mut grants = BTreeSet::new();
   // Only the outer component's instance imports, the ones the host links,
   // since a nested component's imports may be satisfied inside the plugin.
   let mut depth = 0_usize;
   for payload in wasmparser::Parser::new(0).parse_all(bytes) {
      let imports = match payload.map_err(broken)? {
         wasmparser::Payload::ModuleSection { .. }
         | wasmparser::Payload::ComponentSection { .. } => {
            depth += 1;
            continue;
         },
         wasmparser::Payload::End(_) => {
            depth = depth.saturating_sub(1);
            continue;
         },
         wasmparser::Payload::ComponentImportSection(imports) if depth == 0 => imports,
         _ => continue,
      };
      for import in imports {
         let import = import.map_err(broken)?;
         if !matches!(import.ty, wasmparser::ComponentTypeRef::Instance(_)) {
            continue;
         }
         let interface = import
            .name
            .name
            .strip_prefix("sunbird:plugin/")
            .and_then(|rest| rest.split('@').next());
         if let Some((_, grant)) =
            interface.and_then(|interface| GRANTED.iter().find(|(known, _)| *known == interface))
         {
            grants.extend(*grant);
         }
      }
   }
   Ok(Permissions::Declared(grants))
}

/// The version a component's manifest names.
#[must_use]
pub fn version_of(bytes: &[u8]) -> Option<String> {
   manifest(bytes)?.version
}

/// The manifest of `bytes`, or why this Sunbird can't run them as plugin
/// `name`.
fn vet(name: &str, bytes: &[u8]) -> Result<Manifest, WasmError> {
   let manifest = manifest(bytes).ok_or_else(|| {
      WasmError::Manifest {
         name: name.to_owned(),
      }
   })?;
   if manifest.platform.supported()
      && let Some(min) = &manifest.min_sunbird
      && crate::update::outdated(min)
   {
      return Err(WasmError::TooOld {
         name: name.to_owned(),
         min:  min.clone(),
      });
   }
   Ok(manifest)
}

/// The `min-sunbird` component `bytes` declare.
pub(crate) fn min_sunbird(bytes: &[u8]) -> Option<String> {
   manifest(bytes)?.min_sunbird
}

/// Reads the `sunbird:manifest` custom section, which the core module carries
/// inside the component.
fn manifest(bytes: &[u8]) -> Option<Manifest> {
   wasmparser::Parser::new(0)
      .parse_all(bytes)
      .find_map(|payload| {
         match payload.ok()? {
            wasmparser::Payload::CustomSection(section) if section.name() == "sunbird:manifest" => {
               Some(section.data())
            },
            _ => None,
         }
      })
      .and_then(|data| serde_json::from_slice(data).ok())
}

#[cfg(test)]
mod platform_tests {
   use super::*;

   fn foreign_component(extra: &str) -> Vec<u8> {
      let manifest = format!(
         "{{\"platform\":\"unknown\", \"enabled\":false, \"description\":\"{extra}\"}}"
      );
      let mut section = Vec::with_capacity(17 + manifest.len());
      section.push(16);
      section.extend_from_slice(b"sunbird:manifest");
      section.extend_from_slice(manifest.as_bytes());
      let mut bytes = b"\0asm\x0d\0\x01\0\0".to_vec();
      bytes.push(u8::try_from(section.len()).unwrap());
      bytes.extend(section);
      bytes
   }

   #[test]
   fn foreign_component_stays_listed_without_a_session() {
      // A valid component containing only a manifest. It has no lifecycle export to start.
      let bytes = foreign_component("a");
      let dir = std::env::temp_dir().join("sunbird-platform-test");
      let host = start(&dir).unwrap();
      let name = "unsupported-fixture";
      let checked = host.check(name, &bytes).unwrap();
      let choices = Choices { enabled: Some(true), ..Choices::default() };
      assert!(!host.load_checked(
         name,
         Source::Bytes(bytes.clone().into()),
         &bytes,
         choices,
         checked,
         dir.join("storage.json"),
      ));
      assert!(matches!(host.set_enabled(name, true), Err(crate::ToggleError::Unsupported)));
      host.reload(name);
      let plugin = host.plugin(name).unwrap();
      assert!(!plugin.info().state.is_on());
      assert!(!plugin.info().state.supported());
      assert!(plugin.session().is_none());
      assert!(host.toggled().0.iter().any(|enabled| enabled == name));
      host.unload(name);
   }

   #[test]
   fn source_rejects_modified_file() {
      let dir = std::env::temp_dir().join("sunbird-source-integrity-test");
      let _ = std::fs::create_dir_all(&dir);
      let path = dir.join("plugin.wasm");
      let original = foreign_component("orig");
      std::fs::write(&path, &original).unwrap();
      let source = Source::file(path.clone(), &original);
      assert_eq!(source.read().unwrap().as_ref(), original.as_slice());
      assert_eq!(source.to_arc().as_deref(), Some(original.as_slice()));

      let replacement = foreign_component("evil");
      std::fs::write(&path, &replacement).unwrap();
      let err = source.read().unwrap_err();
      assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
      assert!(source.to_arc().is_none());

      let _ = std::fs::remove_dir_all(&dir);
   }
}
