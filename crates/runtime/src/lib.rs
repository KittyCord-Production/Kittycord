//! The plugin runtime the loader starts.
//!
//! [`start`] picks the target library among the loaded images, boots `QuickJS`
//! with the `phoenix` API, and evaluates every bundle in `<home>/plugins`.
//! Every gateway registry entry points at phoenix's detour from the start, and
//! a plugin's hook turns its event on.

use std::{
   collections::{
      BTreeMap,
      BTreeSet,
   },
   fmt::Write as _,
   path::{
      Path,
      PathBuf,
   },
   sync::{
      Arc,
      Mutex,
      OnceLock,
      atomic::{
         AtomicBool,
         Ordering,
      },
   },
};

use phoenix_hook::image::{
   BuildId,
   Image,
};
use phoenix_sigs::{
   LIBRARIES,
   registry::{
      self,
      GatewayRegistry,
   },
};

use crate::permissions::Permissions;

pub mod account;
pub mod arguments;
mod atomic_file;
pub mod console;
pub mod debug;
pub mod discord;
pub mod favorites;
pub mod fetch;
pub mod gateway;
pub mod highlight;
pub mod initial_plugins;
pub mod installer;
pub mod js;
pub mod local;
pub mod located;
pub mod markup;
pub mod native;
pub mod permissions;
mod platform;
mod plugin_platform;
mod plugin_registry;
pub mod presence;
pub mod remote;
pub mod repos;
pub mod store;
pub mod traffic;
pub mod update;
pub mod wasm;

pub use platform::{
   Align,
   BannerPicture,
   ButtonSpec,
   ButtonStyle,
   ChoiceSpec,
   CommandOutcome,
   CommandRefusal,
   Completion,
   Decoration,
   DialogSize,
   DialogSpec,
   DiscordBuild,
   Face,
   Gesture,
   Glyph,
   Here,
   Holding,
   IconSpec,
   Look,
   LookError,
   MenuEntry,
   MenuTarget,
   MountSlot,
   Notice,
   PageEvent,
   PageKind,
   PageControl,
   PageNode,
   PageSpec,
   PanelButtonSpec,
   PanelSpec,
   PickedGif,
   Picker,
   Piece,
   Platform,
   ProgressSpec,
   Rendered,
   SelectEntry,
   ShortcutSpec,
   SliderMark,
   Space,
   TapModifiers,
   TextStyle,
   ThemeInfo,
   Tweak,
   UiRefusal,
   WasmAction,
   WasmCommand,
   WasmCompletions,
   WasmDecorator,
   WasmGifAction,
   WasmTab,
};

pub use plugin_platform::PluginPlatform;

#[derive(Debug, flub::Error)]
pub enum Error {
   #[error("no loaded library is one of {LIBRARIES:?}")]
   NoTarget,
   #[error("the runtime is already running")]
   AlreadyStarted,
   #[error("initial plugins: {0}")]
   PluginSetup(String),
   #[error("the runtime has not started")]
   NotStarted,
   #[error("{path}: {source}")]
   Io {
      path:   PathBuf,
      #[source]
      source: std::io::Error,
   },
   #[error("javascript: {0}")]
   Js(String),
   #[error(transparent)]
   Registry(#[from] registry::Error),
   #[error("gateway handlers' success word: {0}")]
   OkWord(String),
   #[error("{event}: the registry slot held {found:#x}, the walk read {expected:#x}")]
   SwapConflict {
      event:    String,
      expected: usize,
      found:    usize,
   },
   #[error(transparent)]
   Hook(#[from] phoenix_hook::Error),
   #[error("{url}: link a .js or .wasm file, a GitHub file or a gist over https://")]
   PluginUrl { url: String },
   #[error("{url}: this GitHub page is not a file, link the plugin's .js or .wasm file")]
   PluginGitHubPage { url: String },
   #[error("{url}: the gist has {found} .js files, link one with its #file- anchor")]
   PluginGist { url: String, found: usize },
   #[error("{name}: plugin files are .js or .wasm files")]
   PluginFile { name: String },
   #[error("{name}: the download is a web page, not a plugin")]
   PluginPage { name: String },
   #[error("{name}: the download is JSON data, not a plugin")]
   PluginData { name: String },
   #[error("{name}: this is an ES module, bundle it into a plain script (esbuild --format=iife)")]
   PluginModule { name: String },
   #[error("{name}: this is TypeScript source, install its bundled .js")]
   PluginTypeScript { name: String },
   #[error("{name}: {error}")]
   PluginSyntax {
      name:  String,
      error: js::SourceError,
   },
   #[error("{name}: the new code failed to start and was not saved: {error}")]
   PluginStart {
      name:  String,
      error: js::SourceError,
   },
   #[error(transparent)]
   Wasm(#[source] wasm::WasmError),
   #[error("{url}: the download is not UTF-8 text")]
   NotUtf8 { url: String },
   #[error(transparent)]
   Fetch(#[from] fetch::FetchError),
   #[error("update Kittycord to {version} first, the site's plugins need it")]
   LoaderOutdated { version: String },
   #[error("{url}: SHA-256 {actual} is not the {expected} the repository lists")]
   HashMismatch {
      url:      String,
      expected: String,
      actual:   String,
   },
}

pub struct State {
   pub image: Image<'static>,
   pub home:  PathBuf,
   js:        Mutex<js::Engine>,
}

static STATE: OnceLock<State> = OnceLock::new();
static PLATFORM: OnceLock<&'static dyn Platform> = OnceLock::new();
/// Phoenix's Staff Settings page reads `(user.flags | flag_override) & 1`, and
/// the platforms set that bit while this is on.
static STAFF: AtomicBool = AtomicBool::new(false);

/// Keeps every plugin off for this start without saving that over the user's
/// choices. Set by the platform before [`start`].
static SAFE_MODE: AtomicBool = AtomicBool::new(false);

pub fn set_safe_mode(on: bool) {
   SAFE_MODE.store(on, Ordering::Release);
}

#[must_use]
pub fn safe_mode() -> bool {
   SAFE_MODE.load(Ordering::Acquire)
}

/// The running runtime, once [`start`] published it.
#[must_use]
pub fn state() -> Option<&'static State> {
   STATE.get()
}

/// Whether the notice `name` has not been shown for `value` yet.
///
/// Records that it now is, so a notice shows once per value (once per
/// supported Discord build, say). False when nothing can be recorded, so a
/// notice never repeats on every start.
#[must_use]
pub fn first_time(name: &str, value: &str) -> bool {
   let Some(state) = state() else {
      return false;
   };
   let path = state.home.join(format!("{name}.shown"));
   if std::fs::read_to_string(&path).is_ok_and(|shown| shown == value) {
      return false;
   }
   atomic_file::replace(&path, value.as_bytes()).is_ok()
}

/// The platform [`start`] runs on.
#[must_use]
pub fn platform() -> Option<&'static dyn Platform> {
   PLATFORM.get().copied()
}

/// Sets the platform ahead of [`start`], for hooks that run before it.
pub fn set_platform(platform: &'static dyn Platform) {
   let _ = PLATFORM.set(platform);
}

/// A plugin the patcher bundled into the app.
pub struct Plugin {
   pub name: String,
   pub code: Code,
}

pub enum Code {
   /// An esbuild IIFE that receives the `phoenix` API.
   Js(String),
   /// A component built by `plugin-pack`.
   Wasm(Vec<u8>),
}

/// The first bytes of every wasm module and component.
pub const WASM_MAGIC: &[u8] = b"\0asm";

#[derive(Clone, Debug)]
pub enum PluginState {
   /// Preserve the user's switch if an update makes this plugin compatible again.
   Unsupported { requested: bool },
   Off,
   On,
   /// On, and its last load threw.
   Failed(String),
}

impl PluginState {
   const fn requested(&self) -> bool {
      match self {
         Self::Unsupported { requested } => *requested,
         state => state.is_on(),
      }
   }

   #[must_use]
   pub const fn supported(&self) -> bool {
      !matches!(self, Self::Unsupported { .. })
   }

   #[must_use]
   pub const fn is_on(&self) -> bool {
      matches!(self, Self::On | Self::Failed(_))
   }

   #[must_use]
   pub fn error(&self) -> Option<&str> {
      match self {
         Self::Failed(error) => Some(error),
         Self::Off | Self::On | Self::Unsupported { .. } => None,
      }
   }
}

/// A plugin as the settings page shows it.
#[derive(Clone, Debug)]
pub struct PluginInfo {
   pub name:        String,
   pub state:       PluginState,
   pub installed:   bool,
   pub header:      Header,
   pub settings:    Vec<Setting>,
   /// Empty when the plugin declares nothing or its lines do not parse, which
   /// its failed `state` then says.
   pub permissions: Vec<permissions::Permission>,
}

/// The `// @key value` lines a bundle starts with.
#[derive(Clone, Debug, Default)]
pub struct Header {
   pub platform:    PluginPlatform,
   pub description: Option<String>,
   pub version:     Option<String>,
   pub author:      Option<String>,
   /// `// @enabled false`, for plugins that stay off until the user turns
   /// them on.
   pub default_off: bool,
   /// `// @min-sunbird <version>`, the oldest loader the plugin runs on,
   /// compared to [`update::VERSION`] as a string.
   pub min_sunbird: Option<String>,
   /// `// @restart`, for plugins whose switch and settings apply only after
   /// Discord restarts.
   pub restart:     bool,
}

impl Header {
   fn initial_state(&self, requested: bool) -> PluginState {
      if !self.platform.supported() {
         PluginState::Unsupported { requested }
      } else if requested {
         PluginState::On
      } else {
         PluginState::Off
      }
   }
}

impl From<&str> for Header {
   fn from(source: &str) -> Self {
      let mut header = Self::default();
      for (key, value) in banner(source) {
         match key {
            "description" => header.description = Some(value.to_owned()),
            "version" => header.version = Some(value.to_owned()),
            "author" => header.author = Some(value.to_owned()),
            "platform" => {
               let targets = value.split(',').map(|target| target.trim().to_owned()).collect();
               header.platform = PluginPlatform::AnyOf(targets);
            },
            "enabled" => header.default_off = value == "false",
            "min-sunbird" => header.min_sunbird = Some(value.to_owned()),
            "restart" => header.restart = value != "false",
            _ => {},
         }
      }
      header
   }
}

/// The `// @key value` lines that open a plugin, up to its first line of code.
fn banner(source: &str) -> impl Iterator<Item = (&str, &str)> {
   source
      .lines()
      .map(str::trim)
      .filter(|line| !line.is_empty())
      .map_while(|line| line.strip_prefix("//"))
      .filter_map(|comment| {
         let tag = comment.trim().strip_prefix('@')?;
         let (key, value) = tag.split_once(' ').unwrap_or((tag, ""));
         Some((key, value.trim()))
      })
}

/// A plugin setting as the user currently has it.
#[derive(Clone, Debug)]
pub struct Setting {
   pub key:         String,
   pub title:       String,
   pub description: Option<String>,
   pub control:     Control,
   /// A text setting edited over several lines.
   pub multiline:   bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Control {
   Switch(bool),
   Text(String),
   /// Text shown masked, and redacted from the plugin's log lines.
   Secret(String),
   Select {
      options: Vec<Choice>,
      chosen:  String,
   },
   /// Any number of options, in the order the plugin listed them.
   Multi {
      options: Vec<Choice>,
      chosen:  Vec<String>,
   },
   Number(f64),
   Button,
   Notice {
      danger: bool,
   },
   /// A keyboard shortcut, by the [`ShortcutSpec::label`] of its keys and of
   /// its default's.
   Shortcut {
      keys:    String,
      default: String,
   },
}

impl Control {
   /// What picking option `option` sets, a select's value or a multiselect's
   /// choices with that option toggled.
   #[must_use]
   pub fn pick(&self, option: usize) -> Option<Chosen> {
      match self {
         Self::Select { options, .. } => {
            options
               .get(option)
               .map(|choice| Chosen::Text(choice.value.clone()))
         },
         Self::Multi { options, chosen } => {
            let value = &options.get(option)?.value;
            let next = options
               .iter()
               .filter(|choice| chosen.contains(&choice.value) != (choice.value == *value))
               .map(|choice| choice.value.clone())
               .collect();
            Some(Chosen::List(next))
         },
         Self::Switch(_)
         | Self::Text(_)
         | Self::Secret(_)
         | Self::Number(_)
         | Self::Button
         | Self::Notice { .. }
         | Self::Shortcut { .. } => None,
      }
   }
}

/// One option of a select or multiselect setting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
   pub value: String,
   pub label: String,
}

/// A value the user picked for a setting, as `plugins.json` stores it.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub enum Chosen {
   Switch(bool),
   Number(f64),
   Text(String),
   List(Vec<String>),
}

/// The engine when no other thread holds it, for callers that must not wait.
pub fn try_engine() -> Option<std::sync::MutexGuard<'static, js::Engine>> {
   STATE.get()?.js.try_lock().map_or_else(
      |err| {
         match err {
            std::sync::TryLockError::Poisoned(poisoned) => Some(poisoned.into_inner()),
            std::sync::TryLockError::WouldBlock => None,
         }
      },
      Some,
   )
}

pub fn engine() -> Option<std::sync::MutexGuard<'static, js::Engine>> {
   Some(
      STATE
         .get()?
         .js
         .lock()
         .unwrap_or_else(std::sync::PoisonError::into_inner),
   )
}

/// Runs the matching wasm `on-request` hooks on what the JS hooks' `js`
/// action left of an outgoing Discord API request.
fn after_js_hooks(
   js: discord::RequestAction,
   wasm: &[u64],
   method: &str,
   path: &str,
   body: &[u8],
) -> discord::RequestAction {
   if !wasm.is_empty() {
      return match js {
         answered @ (discord::RequestAction::Drop | discord::RequestAction::Respond { .. }) => {
            answered
         },
         discord::RequestAction::Pass => wasm::imports::intercept_request(wasm, method, path, body),
         discord::RequestAction::Replace(body) => {
            match wasm::imports::intercept_request(wasm, method, path, &body) {
               discord::RequestAction::Pass => discord::RequestAction::Replace(body),
               other => other,
            }
         },
      };
   }
   js
}

/// Runs matching `phoenix.discord.onResponse` hooks (sync or async) on an
/// incoming Discord API reply and delivers the final status and body through
/// `done`.
pub fn intercept_response(
   matched: Vec<u64>,
   method: String,
   path: String,
   status: i32,
   body: Vec<u8>,
   done: std::sync::mpsc::Sender<(i32, Vec<u8>)>,
) {
   let (wasm, matched) = matched
      .into_iter()
      .partition::<Vec<u64>, _>(|id| *id & wasm::OWNED != 0);
   let done = if wasm.is_empty() {
      done
   } else {
      let (js_done, js_result) = std::sync::mpsc::channel::<(i32, Vec<u8>)>();
      let (method, path) = (method.clone(), path.clone());
      wasm::session::detach(move || {
         let Ok((status, body)) = js_result.recv() else {
            return;
         };
         let _ = done.send(wasm::imports::intercept_response(
            &wasm, &method, &path, status, body,
         ));
      });
      js_done
   };
   if matched.is_empty() {
      let _ = done.send((status, body));
   } else if let Some(engine) = engine() {
      engine.intercept_response(matched, method, path, status, body, done);
   } else {
      let _ = done.send((status, body));
   }
}

/// The wasm host when it runs plugin `name`.
fn wasm_owner(name: &str) -> Option<&'static wasm::Host> {
   wasm::host().filter(|host| host.owns(name))
}

/// `bytes` as lowercase hex.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
   bytes
      .iter()
      .fold(String::with_capacity(bytes.len() * 2), |mut hex, byte| {
         let _ = write!(hex, "{byte:02x}");
         hex
      })
}

/// The CRC-32 of the code plugin `name` runs, its component or its JS source.
#[must_use]
pub fn code_crc(name: &str) -> Option<u32> {
   if let Some(host) = wasm_owner(name) {
      return host.code_crc(name);
   }
   source(name).map(|source| crc32fast::hash(source.as_bytes()))
}

/// The SHA-256 of the code plugin `name` runs, as lowercase hex.
#[must_use]
pub fn code_sha256(name: &str) -> Option<String> {
   if let Some(host) = wasm_owner(name) {
      return host.code_sha256(name);
   }
   source(name).map(|source| repos::sha256(source.as_bytes()))
}

/// Whether plugin `name` runs as a wasm component.
#[must_use]
pub fn runs_wasm(name: &str) -> bool {
   wasm_owner(name).is_some()
}

/// What plugin `name` may reach as it runs now.
#[must_use]
pub fn reach(name: &str) -> Option<Arc<Permissions>> {
   if let Some(host) = wasm_owner(name) {
      return host.permissions(name);
   }
   let source = source(name)?;
   Some(Arc::new(
      source
         .parse::<Permissions>()
         .unwrap_or_else(|_| Permissions::Declared(BTreeSet::new())),
   ))
}

/// What component `bytes` would reach as plugin `name`.
pub fn component_reach(name: &str, bytes: &[u8]) -> Result<Permissions, Error> {
   wasm::grants_of(name, bytes).map_err(Error::Wasm)
}

/// Whether a wasm plugin wants to see outgoing messages.
#[must_use]
pub fn wasm_intercepts_sends() -> bool {
   wasm::imports::intercepts_sends()
}

/// `text` after the wasm send hooks, or `None` when one drops the send.
#[must_use]
pub fn wasm_on_send(text: String, channel: Option<&str>) -> Option<String> {
   wasm::imports::on_send(text, channel)
}

/// Whether a wasm plugin draws at `decoration`.
#[must_use]
pub fn wasm_decorates(decoration: Decoration) -> bool {
   wasm::decorations::active(decoration)
}

/// What every wasm decorator at `decoration` draws for `id`, by priority.
/// Blocks on each plugin, so call it off Discord's UI threads.
#[must_use]
pub fn wasm_decorate(decoration: Decoration, id: u64) -> Vec<Rendered> {
   wasm::decorations::render(decoration, id)
}

#[must_use]
pub fn wasm_decorate_now(decoration: Decoration, id: u64) -> Option<Vec<Rendered>> {
   wasm::decorations::render_now(decoration, id)
}

/// What wasm decorator `decorator` draws for `id`. Blocks on its plugin, so
/// call it off Discord's UI threads.
#[must_use]
pub fn wasm_decorate_with(decorator: u64, id: u64) -> Option<Rendered> {
   wasm::decorations::render_one(decorator, id)
}

/// Whether wasm action `action` shows on `message`, and `None` when the
/// plugin could not be asked: busy with an event of its own, or gone. Blocks.
#[must_use]
pub fn wasm_action_asked(action: u64, message: &str) -> Option<bool> {
   wasm::actions::asked(action, message)
}

/// Whether wasm menu row `action` shows on the thing the menu is on, and
/// `None` when the plugin could not be asked. Blocks.
#[must_use]
pub fn wasm_menu_asked(action: u64, target: MenuTarget, id: u64) -> Option<bool> {
   wasm::actions::menu_asked(action, target, id)
}

/// The rows of wasm menu row `action`'s submenu for the thing the menu is on,
/// as the plugin labels them now. `None` when it could not be asked. Blocks.
#[must_use]
pub fn wasm_menu_children(action: u64, target: MenuTarget, id: u64) -> Option<Vec<ChoiceSpec>> {
   wasm::actions::menu_children(action, target, id)
}

/// What a wasm plugin puts in the message box for a press on custom emoji
/// `emoji` in the picker, `None` to let Discord handle it. Blocks.
#[must_use]
pub fn wasm_emoji_pick(emoji: u64, channel: Option<u64>) -> Option<String> {
   wasm::picks::emoji(emoji, channel)
}

/// Whether a wasm plugin took the pick of sticker `sticker`. Blocks.
#[must_use]
pub fn wasm_sticker_pick(sticker: u64, channel: Option<u64>) -> bool {
   wasm::picks::sticker(sticker, channel)
}

/// What the wasm plugins asking about double taps start on `message`, the
/// message's JSON. `None` modifiers means a touch gesture. Blocks on each
/// plugin in turn.
#[must_use]
pub fn wasm_double_tap(message: &str, modifiers: Option<TapModifiers>) -> Option<Gesture> {
   wasm::actions::double_tapped(message, modifiers)
}

/// Asks wasm plugins registered with `ui.hook-voice-join-requests` whether joining
/// `channel` should proceed. Blocks on each plugin in turn; returns `false` if
/// any plugin cancels the join.
#[must_use]
pub fn wasm_voice_join(channel: u64) -> bool {
   wasm::actions::voice_join(channel)
}

/// Passes what the user did on wasm page `page` to the plugin that opened it.
pub fn wasm_page_event(page: u64, event: PageEvent) {
   wasm::pages::event(page, event);
}

/// Tells the plugin behind wasm profile tab `tab` that it opened on `user`.
pub fn wasm_tab_opened(tab: u64, user: u64) {
   wasm::tabs::opened(tab, user);
}

/// Sends a press to the wasm button or shortcut the platform holds as `id`.
pub fn wasm_button_pressed(id: u64) {
   wasm::imports::pressed(id);
}

/// The mount slots wasm plugin `plugin` has a button in.
#[must_use]
pub fn wasm_slots(plugin: &str) -> Vec<MountSlot> {
   wasm::imports::slots(plugin)
}

/// Presses the button wasm plugin `plugin` has in `slot`, and whether it has
/// one.
#[must_use]
pub fn wasm_slot_press(plugin: &str, slot: MountSlot) -> bool {
   wasm::imports::press_slot(plugin, slot)
}

/// Runs wasm action `action` on `message`, or its submenu row `child`.
pub fn wasm_action_press(action: u64, child: Option<u32>, message: &str) {
   wasm::actions::press(action, child, message);
}

/// Runs wasm menu row `action` on the thing the menu is on, or its submenu
/// row `child`.
pub fn wasm_menu_press(action: u64, child: Option<u32>, target: MenuTarget, id: u64) {
   wasm::actions::menu_press(action, child, target, id);
}

/// Runs wasm GIF picker action `action` on `gif`.
pub fn wasm_gif_press(action: u64, gif: PickedGif) {
   wasm::actions::gif_press(action, gif);
}

/// Redraws the platform's settings pages.
pub fn refresh_settings() {
   if let Some(platform) = platform() {
      platform.refresh();
   }
}

pub fn toast(message: &str) {
   if let Some(platform) = platform() {
      platform.toast(message);
   }
}

/// Every plugin found at start, enabled or not.
#[must_use]
pub fn plugins() -> Vec<PluginInfo> {
   let mut plugins = engine().map_or_default(|engine| engine.plugins());
   if let Some(host) = wasm::host() {
      plugins.extend(host.plugins());
      plugins.sort_by(|left, right| left.name.cmp(&right.name));
   }
   plugins
}

/// Whether the staff unlock is on.
#[must_use]
pub fn staff_enabled() -> bool {
   STAFF.load(Ordering::Acquire)
}

/// Turns the staff unlock on or off and remembers the choice across restarts.
pub fn set_staff_enabled(enabled: bool) {
   STAFF.store(enabled, Ordering::Release);
   if let Some(engine) = engine() {
      engine.save_choices();
   }
}

/// Whether the localhost debug shell (`127.0.0.1:4242`) is enabled.
#[must_use]
pub fn remote_shell_enabled() -> bool {
   remote::enabled()
}

pub fn set_remote_shell_flag(enabled: bool) {
   remote::set_flag(enabled);
}

/// Turns the localhost debug shell on or off and remembers the choice.
pub fn set_remote_shell_enabled(enabled: bool) {
   remote::set_enabled(enabled);
   if let Some(engine) = engine() {
      engine.save_choices();
   }
}

/// Runs `code` in the plugin runtime's global scope, logs it, and returns its
/// formatted result or error.
pub fn evaluate_capture(code: &str) -> Result<String, String> {
   log::info!("> {code}");
   let result = engine().map(|engine| engine.evaluate(code));
   match result {
      Some(Ok(result)) => {
         log::info!("{result}");
         Ok(result)
      },
      Some(Err(err)) => {
         let message = err.to_string();
         log::error!("{message}");
         Err(message)
      },
      None => {
         let message = "the runtime is not running".to_owned();
         log::error!("{message}");
         Err(message)
      },
   }
}

/// Turns a plugin on or off and remembers the choice across restarts.
pub fn set_enabled(name: &str, enabled: bool) {
   let _ = try_set_enabled(name, enabled);
}

#[derive(Debug, flub::Error)]
pub enum ToggleError {
   #[error("plugin not found")]
   Missing,
   #[error("Unsupported on this platform")]
   Unsupported,
}

fn try_set_enabled(name: &str, enabled: bool) -> Result<(), ToggleError> {
   if let Some(host) = wasm_owner(name) {
      host.set_enabled(name, enabled)?;
      save_choices();
   } else {
      engine()
         .ok_or(ToggleError::Missing)?
         .set_enabled(name, enabled)?;
   }
   needs_restart(name);
   plugins_changed();
   Ok(())
}

/// Tells the platform the plugin list or a plugin's switch changed. Callers
/// hold no engine lock, as the platform may list the plugins.
fn plugins_changed() {
   if let Some(platform) = platform() {
      platform.plugins_changed();
   }
}

/// Sets one of a plugin's settings and remembers it across restarts.
pub fn set_setting(plugin: &str, key: &str, value: Chosen) {
   needs_restart(plugin);
   if let Some(host) = wasm_owner(plugin) {
      host.set_setting(plugin, key, value);
      save_choices();
      return;
   }
   if let Some(engine) = engine() {
      engine.set_setting(plugin, key, value);
   }
}

/// Plugins that asked for a restart, or declare `restart` and were installed,
/// uninstalled, turned on or off, or had a setting changed, since Discord last
/// offered to restart.
static RESTART_PENDING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn needs_restart(name: &str) {
   if plugins()
      .iter()
      .any(|plugin| plugin.name == name && plugin.header.restart)
   {
      request_restart(name);
   }
}

/// Adds `name` to the plugins [`offer_pending_restart`] names, for a change
/// the plugin says applies only after a restart.
pub fn request_restart(name: &str) {
   RESTART_PENDING
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .insert(name.to_owned());
}

/// Takes `name` back off that list.
pub fn cancel_restart(name: &str) {
   RESTART_PENDING
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .remove(name);
}

/// Offers to restart Discord for the plugins changed since the last offer.
/// Platforms call it when the user leaves Sunbird's settings.
pub fn offer_pending_restart() {
   let names = std::mem::take(
      &mut *RESTART_PENDING
         .lock()
         .unwrap_or_else(std::sync::PoisonError::into_inner),
   );
   if names.is_empty() {
      return;
   }
   let names = names.into_iter().collect::<Vec<_>>().join(", ");
   // `choose` blocks until the user answers.
   std::thread::spawn(move || {
      let Some(platform) = platform() else {
         return;
      };
      let picked = platform.choose(
         Some("Restart Discord?"),
         Some(&format!(
            "Your changes to {names} apply after Discord restarts."
         )),
         &[
            ChoiceSpec::new("Restart Now", false),
            ChoiceSpec::new("Later", false),
         ],
      );
      if matches!(picked, Ok(Some(0)))
         && let Err(err) = platform.restart()
      {
         log::error!("restart for {names}: {err:?}");
      }
   });
}

/// Runs a button setting's `onPress`.
pub fn press(plugin: &str, key: &str) {
   if let Some(host) = wasm_owner(plugin) {
      host.press(plugin, key);
      return;
   }
   if let Some(engine) = engine() {
      engine.press(plugin, key);
   }
}

fn save_choices() {
   if let Some(engine) = engine() {
      engine.save_choices();
   }
}

/// Runs `code` in the plugin runtime's global scope and logs it with its
/// result.
pub fn evaluate(code: &str) {
   log::info!("> {code}");
   let result = engine().map(|engine| engine.evaluate(code));
   match result {
      Some(Ok(result)) => log::info!("{result}"),
      Some(Err(err)) => log::error!("{err}"),
      None => log::error!("the runtime is not running"),
   }
}

/// Downloads a plugin into `home/plugins` and loads it, replacing a plugin of
/// the same name. Takes direct links, GitHub file pages and gists.
pub fn install(url: &str) -> Result<installer::Installed, Error> {
   let (download, name) = match installer::parse(url)? {
      installer::Link::File { url, name } => (url, name),
      installer::Link::Gist { id, anchor } => installer::gist(url, &id, anchor.as_deref())?,
   };
   let bytes = fetch::get(&download)?;
   add(name, bytes, &download, None)
}

/// Installs a bundle the user picked from the device, named by its file name.
pub fn install_file(file: &str, bytes: Vec<u8>) -> Result<installer::Installed, Error> {
   let name = installer::name_of(file, &[file], None).map_err(|err| {
      match err {
         Error::PluginUrl { .. } => {
            Error::PluginFile {
               name: file.to_owned(),
            }
         },
         other => other,
      }
   })?;
   add(name, bytes, file, None)
}

/// Saves `bytes` from `origin` as plugin `name`, a wasm component by its magic
/// bytes or else JS source, and records `repo` as where its updates come from.
fn add(
   name: String,
   bytes: Vec<u8>,
   origin: &str,
   repo: Option<&str>,
) -> Result<installer::Installed, Error> {
   native::forget(&name);
   let previous = plugins().into_iter().find(|plugin| plugin.name == name);
   if bytes.starts_with(WASM_MAGIC) {
      {
         let replaced = installer::Replaced::of(previous.as_ref(), wasm::version_of(&bytes));
         save_wasm(&name, &bytes)?;
         repos::record(&name, repo);
         needs_restart(&name);
         return Ok(installer::Installed { name, replaced });
      }
   }
   let source = String::from_utf8(bytes).map_err(|_| {
      Error::NotUtf8 {
         url: origin.to_owned(),
      }
   })?;
   installer::check(&name, &source)?;
   let replaced = installer::Replaced::of(previous.as_ref(), Header::from(source.as_str()).version);
   save_source(&name, source)?;
   repos::record(&name, repo);
   needs_restart(&name);
   Ok(installer::Installed { name, replaced })
}

/// Loads a wasm component as plugin `name` and writes it to
/// `home/plugins/<name>.wasm`, replacing a JS plugin of the same name.
pub fn save_wasm(name: &str, bytes: &[u8]) -> Result<(), Error> {
   let _guard = initial_plugins::file_lock();
   save_wasm_locked(name, bytes)
}

fn save_wasm_locked(name: &str, bytes: &[u8]) -> Result<(), Error> {
   let state = STATE.get().ok_or(Error::NotStarted)?;
   let host = wasm::host().ok_or(Error::Wasm(wasm::WasmError::NotStarted))?;
   let dir = state.plugins_dir();
   let file = dir.join(format!("{name}.wasm"));
   let pending = dir.join(format!(".{name}.pending"));
   // A copy this host can't run leaves the running one in place.
   let checked = host.check(name, bytes).map_err(Error::Wasm)?;
   let choices = wasm::choices(&state.choices_path(), name).map_err(Error::Wasm)?;
   std::fs::create_dir_all(&dir).map_err(io_error(&dir))?;
   atomic_file::replace(&pending, bytes).map_err(io_error(&pending))?;
   if let Err(err) = std::fs::rename(&pending, &file) {
      let _ = std::fs::remove_file(&pending);
      return Err(io_error(&file)(err));
   }
   // Unloading the JS copy forgets every hook registered under its name, so
   // it goes before the component's `init` registers its own.
   if let Some(mut engine) = engine() {
      engine.hand_over(name);
   }
   host.load_checked(
      name,
      wasm::Source::file(file, bytes),
      bytes,
      choices,
      checked,
      state.storage_path(name),
   );
   plugins_changed();
   let js = dir.join(format!("{name}.js"));
   if js.exists() {
      std::fs::remove_file(&js).map_err(io_error(&js))?;
   }
   update::discard_staged(&state.home, name)
}

/// Loads `source` as the plugin's code, bundled or not, and writes it to
/// `home/plugins/<name>.js` once it started. Code that throws while starting
/// is not saved, and the version that ran before runs on.
pub fn save_source(name: &str, source: String) -> Result<(), Error> {
   let _guard = initial_plugins::file_lock();
   save_source_locked(name, source, true)
}

fn save_source_locked(name: &str, source: String, enable_new: bool) -> Result<(), Error> {
   let state = STATE.get().ok_or(Error::NotStarted)?;
   let dir = state.plugins_dir();
   let file = dir.join(format!("{name}.js"));
   // Written beside the plugin first, so a crash leaves its file whole.
   let pending = dir.join(format!(".{name}.pending"));
   let write = || {
      std::fs::create_dir_all(&dir)?;
      let mut handle = std::fs::File::create(&pending)?;
      std::io::Write::write_all(&mut handle, source.as_bytes())?;
      handle.sync_all()
   };
   write().map_err(io_error(&pending))?;
   let started = engine().map_or(Ok(()), |mut engine| {
      engine.install(name, source, enable_new)
   });
   if let Err(error) = started {
      let _ = std::fs::remove_file(&pending);
      return Err(Error::PluginStart {
         name: name.to_owned(),
         error,
      });
   }
   plugins_changed();
   std::fs::rename(&pending, &file).map_err(io_error(&file))?;
   if let Some(host) = wasm_owner(name) {
      host.unload(name);
      let component = dir.join(format!("{name}.wasm"));
      match std::fs::remove_file(&component) {
         Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
            return Err(io_error(&component)(err));
         },
         _ => {},
      }
   }
   update::discard_staged(&state.home, name)
}

/// A plugin's current code.
#[must_use]
pub fn source(name: &str) -> Option<String> {
   engine()?.source(name)
}

/// The bundled copy, whether it runs or an installed plugin replaced it.
#[must_use]
pub fn bundled_source(name: &str) -> Option<String> {
   engine()?.bundled(name)
}

/// The bundled copy of plugin `name`, JS or a component.
#[must_use]
pub fn bundled(name: &str) -> Option<Code> {
   if let Some(bytes) = wasm::host().and_then(|host| host.bundled(name)) {
      return Some(Code::Wasm(bytes.to_vec()));
   }
   bundled_source(name).map(Code::Js)
}

/// What an uninstall left in the plugin's place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Uninstalled {
   Removed,
   /// The plugin had replaced a bundled one, which runs again as the user
   /// had it.
   RestoredBundled,
}

/// Deletes a plugin installed into `home/plugins` and unloads it, putting
/// back the bundled plugin it replaced.
pub fn uninstall(name: &str) -> Result<Uninstalled, Error> {
   // Before the plugin and its header go.
   needs_restart(name);
   let uninstalled = remove_installed(name);
   plugins_changed();
   uninstalled
}

fn remove_installed(name: &str) -> Result<Uninstalled, Error> {
   let _guard = initial_plugins::file_lock();
   let state = STATE.get().ok_or(Error::NotStarted)?;
   initial_plugins::finish_pending(&state.home, name)?;
   update::discard_staged(&state.home, name)?;
   if let Some(host) = wasm_owner(name) {
      let prepared = host
         .prepare_bundled(name, &state.choices_path())
         .map_err(Error::Wasm)?;
      let file = state.plugins_dir().join(format!("{name}.wasm"));
      std::fs::remove_file(&file).map_err(io_error(&file))?;
      native::forget(name);
      repos::record(name, None);
      let Some(prepared) = prepared else {
         host.unload(name);
         return Ok(Uninstalled::Removed);
      };
      host.activate_bundled(name, prepared, state.storage_path(name));
      return Ok(Uninstalled::RestoredBundled);
   }
   let file = state.plugins_dir().join(format!("{name}.js"));
   std::fs::remove_file(&file).map_err(io_error(&file))?;
   native::forget(name);
   repos::record(name, None);
   Ok(engine().map_or(Uninstalled::Removed, |mut engine| engine.uninstall(name)))
}

/// Evaluates an enabled plugin again with its hooks cleared.
pub fn reload(name: &str) {
   if let Some(host) = wasm_owner(name) {
      host.reload(name);
      return;
   }
   if let Some(mut engine) = engine() {
      engine.reload(name);
   }
}

/// Reloads every currently enabled plugin.
pub fn reload_all() {
   let names = plugins()
      .into_iter()
      .filter(|plugin| plugin.state.is_on())
      .map(|plugin| plugin.name)
      .collect::<Vec<_>>();
   for name in names {
      reload(&name);
   }
}

/// The loaded library [`LIBRARIES`] lists first, else on Windows the
/// process's executable.
pub fn target() -> Result<Image<'static>, Error> {
   // SAFETY: the target is the host app's own library, which stays mapped for
   // the life of the process, and scans run before the host's threads touch its
   // data.
   let mut images = unsafe { Image::loaded() };
   let at = LIBRARIES
      .iter()
      .find_map(|name| images.iter().position(|image| image.file_name() == *name));
   // The launcher injects only into Phoenix, whose executable it reads from
   // Discord's packaging file, so a name not listed yet is still the client.
   // The executable is the first module listed.
   #[cfg(windows)]
   let at = at.or_else(|| (!images.is_empty()).then_some(0));
   at.map(|at| images.swap_remove(at)).ok_or(Error::NoTarget)
}

/// Points the gateway registry's handlers at phoenix.
pub fn hook(image: &Image<'static>) -> Result<&'static GatewayRegistry, Error> {
   hook_walked(image, GatewayRegistry::locate(image)?)
}

/// [`hook`] with a registry already walked on this build.
pub fn hook_walked(
   image: &Image<'static>,
   walked: GatewayRegistry,
) -> Result<&'static GatewayRegistry, Error> {
   log::info!("gateway registry: {} events", walked.iter().count());
   gateway::swap(image, walked)
}

/// What [`start`] found and loaded.
pub struct Started {
   pub target:  String,
   pub build:   Option<BuildId>,
   pub plugins: Vec<String>,
}

/// Starts phoenix on `platform` against the first loaded library named in
/// [`LIBRARIES`]. `bundled` plugins load first, and a file in `home/plugins`
/// with the same name replaces one.
pub fn start(
   platform: &'static dyn Platform,
   home: PathBuf,
   bundled: Vec<Plugin>,
) -> Result<Started, Error> {
   let image = target()?;
   let registry = hook(&image)?;
   start_hooked(platform, image, registry, home, bundled)
}

/// [`start`] for a target whose registry [`hook`] already swapped.
pub fn start_hooked(
   platform: &'static dyn Platform,
   image: Image<'static>,
   registry: &'static GatewayRegistry,
   home: PathBuf,
   bundled: Vec<Plugin>,
) -> Result<Started, Error> {
   set_platform(platform);
   let engine = js::Engine::new(registry)?;
   let state = State {
      image,
      home,
      js: Mutex::new(engine),
   };
   STATE.set(state).map_err(|_| Error::AlreadyStarted)?;
   let state = STATE.get().expect("STATE was set above");

   let first_run = !state.choices_path().exists();
   platform.before_plugins(&state.home);
   let (mut js, mut components) = (Vec::new(), BTreeMap::new());
   for Plugin { name, code } in bundled {
      match code {
         Code::Js(source) => js.push((name, source)),
         Code::Wasm(bytes) => {
            components.insert(name, bytes);
         },
      }
   }
   js.retain(|(name, _)| !components.contains_key(name));
   #[allow(unused_mut, reason = "iOS has no wasm plugins to add")]
   let mut plugins = js::load_plugins(state, js)?;
   match wasm::start(&state.home) {
      Ok(host) => {
         plugins.extend(host.load_installed(
            &state.plugins_dir(),
            &state.choices_path(),
            components,
         ));
      },
      Err(err) => log::error!("wasm plugins are off: {err}"),
   }
   platform.started(first_run, &plugins);
   Ok(Started {
      target: state.image.path.clone(),
      build: state.image.build_id,
      plugins,
   })
}

impl State {
   pub fn storage_path(&self, plugin: &str) -> PathBuf {
      self.home.join("storage").join(format!("{plugin}.json"))
   }

   pub fn choices_path(&self) -> PathBuf {
      self.home.join("plugins.json")
   }

   /// The app's data directory holding both phoenix's home and Phoenix's
   /// `store/<account>/cache.sqlite`.
   pub fn files_dir(&self) -> PathBuf {
      self
         .home
         .parent()
         .map_or_else(|| self.home.clone(), Path::to_path_buf)
   }

   pub fn plugins_dir(&self) -> PathBuf {
      self.home.join("plugins")
   }
}

fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> Error + '_ {
   move |source| {
      Error::Io {
         path: path.to_owned(),
         source,
      }
   }
}
