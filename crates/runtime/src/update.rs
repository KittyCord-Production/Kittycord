//! Tells the user when the site ships a newer Phoenix Unlock: a newer loader,
//! or plugin bundles that differ from the installed ones. The site publishes
//! both in `version.json` (`web/tools/bundle-plugins.ts`).
//!
//! Plugin updates download each changed `plugins/<name>.js`, or
//! `plugins/<name>.wasm` where `version.json` lists one in `wasm_plugins`,
//! verify its CRC-32 against `version.json` and hot-reload it. A loader
//! update is the platform's ([`crate::Platform::update_loader`]).

use std::{
   collections::{
      BTreeMap,
      BTreeSet,
   },
   fs,
   io::{
      self,
      ErrorKind,
   },
   path::{
      Path,
      PathBuf,
   },
   sync::{
      Mutex,
      MutexGuard,
      PoisonError,
   },
   thread,
};

use crate::{
   ChoiceSpec,
   Notice,
   atomic_file,
   permissions::{
      Permission,
      Permissions,
   },
};
/// This build's version, `<UTC commit date>-<short hash>` (`build.rs`).
pub const VERSION: &str = env!("PHOENIX_VERSION");
macro_rules! stable_assets {
   () => {
      "https://github.com/KittyCord-Production/Kittycord/releases/download/phoenix-beta/"
   };
}
pub const SITE: &str = "https://kittycord.dev/";
/// The stable channel's assets. Every channel's URL is built from this by
/// [`Channel::assets`]; use [`assets`] for the running install's.
pub const ASSETS: &str = stable_assets!();
/// The released Windows launchers. Google Safe Browsing flagged the whole site
/// for serving them unsigned, so GitHub serves them until they are signed.
pub const RELEASES: &str = stable_assets!();
/// The worker serves `web/discord.json` from main between site releases.
/// Stable reads it until its archive holds a `discord.json`
/// ([`discord_builds`]), and stable phones always do
/// ([`Channel::android_builds`]).
pub const DISCORD_BUILDS: &str = concat!(stable_assets!(), "discord.json");

/// Where `bundle-plugins.ts` reads the version from the loader the site ships.
#[used]
static MARKER: &str = concat!("phoenix-version:", env!("PHOENIX_VERSION"), ";");

/// Where an install takes Sunbird from. The site serves each channel's
/// `version.json`, loaders and plugins under its own path, and the launchers
/// read the same `channel=` line of `launcher.conf` this does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Channel {
   /// Releases from `main`, at the site's root.
   #[default]
   Stable,
   /// Builds of the `prerelease` branch, under `prerelease/`, with
   /// changes before they reach a release.
   Prerelease,
}

impl Channel {
   pub const ALL: [Self; 2] = [Self::Stable, Self::Prerelease];

   /// The name `launcher.conf` and `SUNBIRD_CHANNEL` use.
   #[must_use]
   pub const fn name(self) -> &'static str {
      match self {
         Self::Stable => "stable",
         Self::Prerelease => "prerelease",
      }
   }

   #[must_use]
   pub const fn label(self) -> &'static str {
      match self {
         Self::Stable => "Stable",
         Self::Prerelease => "Prerelease",
      }
   }

   #[must_use]
   pub fn parse(name: &str) -> Option<Self> {
      Self::ALL
         .into_iter()
         .find(|channel| channel.name() == name.trim())
   }

   /// The channel's base URL, ending in `/`.
   #[must_use]
   pub fn assets(self) -> String {
      match self {
         Self::Stable => ASSETS.to_owned(),
         Self::Prerelease => "https://github.com/KittyCord-Production/Kittycord/releases/download/phoenix-prerelease/".to_owned(),
      }
   }

   /// The channel's `web/discord.json`, from the build its `version.json`
   /// came from.
   #[must_use]
   pub fn discord_builds(self) -> String {
      format!("{}discord.json", self.assets())
   }

   /// Where the channel's phones find the Android build to update Discord
   /// to. `discord.yml` adds each one it checks against stable's release to
   /// main's copy between releases, so stable phones read that instead of
   /// waiting for the next release's.
   #[must_use]
   pub fn android_builds(self) -> String {
      match self {
         Self::Stable => DISCORD_BUILDS.to_owned(),
         Self::Prerelease => self.discord_builds(),
      }
   }

   /// The channel this build was published on. Prerelease builds carry
   /// `-pre.<run>` in their version (`build.rs`).
   #[must_use]
   pub fn of_build() -> Self {
      Self::of_version(VERSION)
   }

   /// The channel loader `version` was published on.
   #[must_use]
   pub fn of_version(version: &str) -> Self {
      if version.contains("-pre.") {
         Self::Prerelease
      } else {
         Self::Stable
      }
   }

   /// The last `channel=` line of `launcher.conf`'s `text`. A missing or
   /// unknown one is stable, so a typo never strands an install.
   #[must_use]
   pub fn from_conf(text: &str) -> Self {
      text
         .lines()
         .rev()
         .find_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key.trim() == "channel").then_some(value)
         })
         .and_then(Self::parse)
         .unwrap_or_default()
   }
}

/// The channel this run takes updates from: what `launcher.conf` said when
/// first asked, or what [`select_channel`] set since.
static CHANNEL: Mutex<Option<Channel>> = Mutex::new(None);

/// Where every platform keeps the channel, beside the desktop launchers'
/// other settings.
const CONF: &str = "launcher.conf";

/// The channel this run's update checks, plugin downloads and catalog use.
/// Desktop keeps the one it started with until Discord restarts, since the
/// launcher fetched the running loader from it.
#[must_use]
pub fn channel() -> Channel {
   let mut current = CHANNEL.lock().unwrap_or_else(PoisonError::into_inner);
   if let Some(channel) = *current {
      return channel;
   }
   // Before the runtime starts there is no home to read, and nothing fetches.
   let Some(state) = crate::state() else {
      return Channel::default();
   };
   let channel = match fs::read_to_string(state.home.join(CONF)) {
      Ok(text) => Channel::from_conf(&text),
      Err(err) => {
         if err.kind() != ErrorKind::NotFound {
            log::warn!("{CONF}: {err}, using the stable channel");
         }
         Channel::default()
      },
   };
   *current = Some(channel);
   channel
}

/// The running install's base URL, ending in `/`.
#[must_use]
pub fn assets() -> String {
   channel().assets()
}

/// The running channel's `discord.json`, the Discord builds its release is
/// tested with. Blocks on the network.
pub fn discord_builds() -> Result<Vec<u8>, crate::fetch::FetchError> {
   discord_builds_of(channel())
}

/// `channel`'s `discord.json`, which may not be the running one: switching
/// channels checks the Discord build the target is tested with first.
/// Blocks on the network.
pub fn discord_builds_of(channel: Channel) -> Result<Vec<u8>, crate::fetch::FetchError> {
   discord_builds_with(channel, crate::fetch::get)
}

/// [`discord_builds`] over `get`. Archives built before the channels had
/// their own (v0.7.1) have none, so stable then takes main's from
/// [`DISCORD_BUILDS`]. Prerelease never does: main's pins are what it is
/// meant to move past.
fn discord_builds_with(
   channel: Channel,
   get: impl Fn(&str) -> Result<Vec<u8>, crate::fetch::FetchError>,
) -> Result<Vec<u8>, crate::fetch::FetchError> {
   match get(&channel.discord_builds()) {
      Err(crate::fetch::FetchError::Status { status: 404, .. }) if channel == Channel::Stable => {
         get(DISCORD_BUILDS)
      },
      other => other,
   }
}

/// Switches this run to `channel` and saves it in `launcher.conf`.
///
/// The file's other lines stay. This is for mobile, where the in-app updater
/// moves the loader over; desktop saves through its launcher config and
/// switches on the next start.
pub fn select_channel(channel: Channel) -> Result<(), String> {
   let state = crate::state().ok_or("the runtime has not started")?;
   let path = state.home.join(CONF);
   let text = match fs::read_to_string(&path) {
      Ok(text) => text,
      Err(err) if err.kind() == ErrorKind::NotFound => String::new(),
      Err(err) => return Err(format!("{}: {err}", path.display())),
   };
   atomic_file::replace(&path, with_channel(&text, channel).as_bytes())
      .map_err(|err| format!("{}: {err}", path.display()))?;
   *CHANNEL.lock().unwrap_or_else(PoisonError::into_inner) = Some(channel);
   // What the last check found and the catalog came from the other channel.
   *FOUND.lock().unwrap_or_else(PoisonError::into_inner) = None;
   *CATALOG.lock().unwrap_or_else(PoisonError::into_inner) = Catalog::Unfetched;
   log::info!("update channel: {}", channel.name());
   crate::refresh_settings();
   Ok(())
}

/// `conf` with its `channel=` lines replaced by one for `channel`.
fn with_channel(conf: &str, channel: Channel) -> String {
   let mut text = conf
      .lines()
      .filter(|line| {
         line
            .split_once('=')
            .is_none_or(|(key, _)| key.trim() != "channel")
      })
      .fold(String::new(), |mut text, line| {
         text.push_str(line);
         text.push('\n');
         text
      });
   text.push_str("channel=");
   text.push_str(channel.name());
   text.push('\n');
   text
}

/// What replaces the running loader with the site's newer one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LoaderUpdates {
   /// [`crate::Platform::update_loader`] does in-app, bringing the site's
   /// plugins along.
   InApp,
   /// The user does, as [`crate::Platform::loader_update_hint`] says, and the
   /// site's plugins wait for it.
   #[default]
   ByHand,
   /// Nothing: a development build, loaded from this path when the platform
   /// can tell, which every restart loads again. Offering it the site's loader
   /// would repeat after each restart, so it is never offered, and site
   /// plugins update unless they declare a newer `min-sunbird`.
   Development(Option<PathBuf>),
}

impl LoaderUpdates {
   #[must_use]
   pub const fn in_app(&self) -> bool {
      matches!(self, Self::InApp)
   }

   #[must_use]
   pub const fn development(&self) -> bool {
      matches!(self, Self::Development(_))
   }

   /// The line the update page shows for a development build.
   #[must_use]
   pub fn development_note(&self) -> Option<String> {
      let Self::Development(path) = self else {
         return None;
      };
      Some(path.as_ref().map_or_else(
         || "Development build: loader updates are off".to_owned(),
         |path| {
            format!(
               "Development build ({}): loader updates are off",
               path.display()
            )
         },
      ))
   }
}

/// How the running platform's loader is updated.
fn loader_updates() -> LoaderUpdates {
   crate::platform().map_or_else(LoaderUpdates::default, crate::Platform::loader_updates)
}

/// Whether the site's `loader` is one to install over `running`: a newer
/// build, or after a channel switch any build other than this one, which may
/// be older.
fn wanted(loader: &str, running: &str, channel: Channel) -> bool {
   loader > running || (Channel::of_version(running) != channel && loader != running)
}

/// Whether to offer the site's `loader` to an install whose `running` loader
/// `updates` replaces.
fn offered(loader: &str, running: &str, channel: Channel, updates: &LoaderUpdates) -> bool {
   !updates.development() && wanted(loader, running, channel)
}

#[derive(serde::Deserialize)]
pub(crate) struct Site {
   #[serde(skip)]
   registry:        crate::plugin_registry::Releases,
   loader:          String,
   #[serde(default)]
   loader_crcs:     BTreeMap<String, u32>,
   #[serde(default)]
   launcher_crcs:   BTreeMap<String, u32>,
   plugins:         BTreeMap<String, u32>,
   #[serde(default)]
   wasm_plugins:    BTreeMap<String, u32>,
   /// Each plugin's `version`, which decides whether it updates.
   #[serde(default)]
   plugin_versions: BTreeMap<String, String>,
   /// Discord builds this loader no longer runs on, and the older release
   /// the launchers install for each (`web/tools/bundle-plugins.ts`).
   #[serde(default)]
   discord_loaders: BTreeMap<String, DiscordLoader>,
}

/// The loader the site keeps for a Discord build the newest one dropped.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct DiscordLoader {
   /// The release it shipped in, `v0.7.1`.
   pub release: String,
   /// Its loader version, what [`VERSION`] reads in it.
   pub version: String,
   /// Its loader's CRC-32 for each `distros` key it serves. A platform
   /// missing here still pins the build, so its newest loader runs on it.
   pub crcs:    BTreeMap<String, u32>,
}

impl Site {
   pub(crate) fn fetch() -> Result<Self, String> {
      let body =
         crate::fetch::get(&format!("{}version.json", assets())).map_err(|err| err.to_string())?;
      let mut site: Self =
         serde_json::from_slice(&body).map_err(|err| format!("version.json: {err}"))?;
      site.registry = crate::plugin_registry::fetch();
      Ok(site)
   }

   pub(crate) fn selected(&self, name: &str) -> Result<crate::Code, String> {
      if let Some(release) = self.registry.available.get(name)
         && let Some(download) = &release.item.download
      {
         return crate::repos::fetch_verified(download)
            .map(crate::Code::Wasm)
            .map_err(|e| e.to_string());
      }
      if self.registry.names.contains(name) {
         return Err(format!("{name} is incompatible with this Kittycord build"));
      }
      if outdated(&self.loader) {
         return Err(format!("update Kittycord to {} first", self.loader));
      }
      if let Some(&crc) = self.wasm_plugins.get(name) {
         download_component(name, Some(crc)).map(crate::Code::Wasm)
      } else if let Some(&crc) = self.plugins.get(name) {
         download_plugin(name, Some(crc)).map(crate::Code::Js)
      } else {
         Err(format!("{name} is no longer in the official catalog"))
      }
   }
}

/// What the site has that this install lacks.
#[derive(Clone)]
pub struct Update {
   /// The site's version, when it is newer than [`VERSION`].
   pub loader:      Option<String>,
   /// Expected CRC-32 for each loader binary listed in `version.json`.
   pub loader_crcs: BTreeMap<String, u32>,
   /// Installed plugins the site has a newer version of, or other code for
   /// when either side has no version [`newer_version`] reads.
   pub plugins:     Vec<String>,
   /// Expected CRC-32 for each plugin in [`Self::plugins`].
   pub plugin_crcs: BTreeMap<String, u32>,
   /// The plugins in [`Self::plugins`] the site ships as components.
   pub wasm:        BTreeSet<String>,
   /// Where the plugins in [`Self::plugins`] installed from a repository
   /// (`crate::repos`) come from instead of the site.
   pub origins:     BTreeMap<String, crate::repos::Download>,
}

/// A plugin the site offers, as `plugins/index.json` lists it, or one a
/// repository the user added lists.
#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub struct Listed {
   pub name:        String,
   pub description: String,
   #[serde(default)]
   pub warning:     Option<String>,
   #[serde(default, skip_serializing_if = "crate::PluginPlatform::unrestricted")]
   pub platform:    crate::PluginPlatform,
   #[serde(default)]
   pub format:      Format,
   /// The index of the repository that lists it, `None` for the site's.
   #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
   pub repo:        Option<String>,
   /// Where that repository serves it.
   #[serde(skip)]
   pub download:    Option<crate::repos::Download>,
}

/// How the site ships a plugin.
#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
   #[default]
   Js,
   Wasm,
}

impl Format {
   #[must_use]
   pub const fn extension(self) -> &'static str {
      match self {
         Self::Js => "js",
         Self::Wasm => "wasm",
      }
   }
}

/// The site's plugin list, fetched when the install page first opens.
#[derive(Clone)]
pub enum Catalog {
   Unfetched,
   Loading,
   Loaded(Vec<Listed>),
   Failed(String),
}

static CATALOG: Mutex<Catalog> = Mutex::new(Catalog::Unfetched);
static FOUND: Mutex<Option<Update>> = Mutex::new(None);
/// The launchers' CRC-32s from the last `version.json`, kept apart from
/// [`FOUND`] since a launcher refresh alone is no update to tell anyone about.
static LAUNCHERS: Mutex<BTreeMap<String, u32>> = Mutex::new(BTreeMap::new());
/// What the last `version.json` keeps for the running Discord build, when
/// the site's newest loader no longer runs on it.
static KEPT: Mutex<Option<DiscordLoader>> = Mutex::new(None);
static PROGRESS: Mutex<Progress> = Mutex::new(Progress::Idle);

/// How far a plugin update got.
enum Outcome {
   Installed,
   /// The user kept the running copy over an update that adds these.
   Declined(Vec<Permission>),
}

/// Asks whether `plugin`'s update may also reach what it `adds`, in the
/// platform's in-app dialog, which leaves Discord usable while it waits. No
/// way to ask, or no answer, keeps the running copy.
fn allowed(plugin: &str, adds: &[Permission]) -> bool {
   let Some(platform) = crate::platform() else {
      return false;
   };
   let reach = adds
      .iter()
      .map(|permission| format!("{} ({})", permission.label(), permission.summary()))
      .collect::<Vec<_>>()
      .join(", ");
   let message = format!(
      "The update for {plugin} also asks for {reach}. Allow it only if you trust {plugin}, or it \
       keeps running the copy you have."
   );
   let picked = platform.choose(
      Some(&format!("Allow {plugin}'s update?")),
      Some(&message),
      &[
         ChoiceSpec::new("Allow and Update", true),
         ChoiceSpec::new("Not Now", false),
      ],
   );
   log::info!("{plugin}'s update asks for {adds:?}: {picked:?}");
   matches!(picked, Ok(Some(0)))
}

/// What the one update slot is doing. Only a [`Slot`] leaves `Idle`.
enum Progress {
   Idle,
   Running(String),
   Finished(String),
}

/// The claim on the update slot. Dropping it releases the slot, with the line
/// [`Slot::finish`] left or none.
#[must_use]
pub struct Slot {
   result: Option<String>,
}

impl Slot {
   /// Shows `step` while the update runs.
   pub fn step(&self, step: impl Into<String>) {
      *progress() = Progress::Running(step.into());
      crate::refresh_settings();
   }

   /// Releases the slot with `result` shown.
   pub fn finish(mut self, result: Option<String>) {
      self.result = result;
   }
}

impl Drop for Slot {
   fn drop(&mut self) {
      *progress() = self
         .result
         .take()
         .map_or(Progress::Idle, Progress::Finished);
      crate::refresh_settings();
   }
}

fn progress() -> MutexGuard<'static, Progress> {
   PROGRESS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Claims the update slot showing `step`. `None` when an update already runs.
pub fn begin(step: impl Into<String>) -> Option<Slot> {
   let mut progress = progress();
   if matches!(*progress, Progress::Running(_)) {
      return None;
   }
   *progress = Progress::Running(step.into());
   drop(progress);
   crate::refresh_settings();
   Some(Slot { result: None })
}

/// The update the last check found, if any.
pub fn found() -> Option<Update> {
   FOUND.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// The step the running update shows, or the line the last one left.
#[must_use]
pub fn status() -> Option<String> {
   match &*progress() {
      Progress::Idle => None,
      Progress::Running(line) | Progress::Finished(line) => Some(line.clone()),
   }
}

/// Whether an update holds the slot.
#[must_use]
pub fn busy() -> bool {
   matches!(*progress(), Progress::Running(_))
}

pub fn catalog() -> Catalog {
   CATALOG
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .clone()
}

/// Fetches the site's plugin list in the background, unless it is loaded or
/// on its way. A failed fetch is retried on the next call.
pub fn fetch_catalog() {
   {
      let mut catalog = CATALOG.lock().unwrap_or_else(PoisonError::into_inner);
      if matches!(*catalog, Catalog::Loading | Catalog::Loaded(_)) {
         return;
      }
      *catalog = Catalog::Loading;
   }
   thread::spawn(|| {
      let fetched = crate::fetch::get(&format!("{}index.json", assets()))
         .map_err(|err| err.to_string())
         .and_then(|body| {
            serde_json::from_slice::<Vec<Listed>>(&body).map_err(|err| err.to_string())
         });
      let releases = crate::plugin_registry::fetch();
      let fetched = if releases.names.is_empty() {
         fetched
      } else {
         let mut listed = fetched.unwrap_or_default();
         listed.retain(|item| !releases.names.contains(&item.name));
         listed.extend(releases.available.into_values().map(|release| release.item));
         listed.sort_by(|a, b| a.name.cmp(&b.name));
         Ok(listed)
      };
      *CATALOG.lock().unwrap_or_else(PoisonError::into_inner) = match fetched {
         Ok(listed) => Catalog::Loaded(listed),
         Err(err) => {
            log::info!("plugin list: {err}");
            Catalog::Failed(err)
         },
      };
      crate::refresh_settings();
   });
}

/// Installs a plugin the site lists. Site plugins can call API an older loader
/// lacks, so they wait until the loader is current.
pub fn install_listed(name: &str) -> Result<crate::installer::Installed, crate::Error> {
   let item = match catalog() {
      Catalog::Loaded(listed) => listed.into_iter().find(|item| item.name == name),
      _ => None,
   };
   if let Some(download) = item.as_ref().and_then(|entry| entry.download.as_ref()) {
      let bytes = crate::repos::fetch_verified(download)?;
      return crate::add(name.to_owned(), bytes, &download.url, None);
   }
   if let Some(version) = found().and_then(|update| update.loader) {
      return Err(crate::Error::LoaderOutdated { version });
   }
   let format = item.map_or(Format::Js, |entry| entry.format);
   crate::install(&format!("{}{name}.{}", assets(), format.extension()))
}

/// Installs `item` from the catalog that lists it: the site's, or the
/// repository [`Listed::repo`] names.
pub fn install_item(item: &Listed) -> Result<crate::installer::Installed, crate::Error> {
   match (&item.repo, &item.download) {
      (Some(repo), Some(download)) => crate::repos::install(repo, &item.name, download),
      _ => install_listed(&item.name),
   }
}

/// Whether a plugin that needs loader `min_sunbird` is held back on this one.
/// Versions are `<UTC date>-<hash>`, which sort by date first as strings.
#[must_use]
pub fn outdated(min_sunbird: &str) -> bool {
   // An unversioned build (`0`, as Nix checks build) comes from this tree's
   // own source, which has whatever a plugin beside it needs.
   VERSION != "0" && min_sunbird > VERSION
}

/// Asks the site what this install lacks, and remembers it for [`found`].
/// `None` means up to date.
fn query() -> Result<Option<Update>, String> {
   let site = Site::fetch()?;
   let kept = crate::platform()
      .and_then(<dyn crate::Platform>::discord_build)
      .and_then(|running| {
         site
            .discord_loaders
            .get(&running.build)
            .filter(|loader| loader.crcs.contains_key(running.distro))
            .cloned()
      });
   // On a Discord build the site's newest loader no longer runs on, the
   // launcher keeps the loader it lists for it, and the site's plugins are
   // the newest loader's.
   let updates = loader_updates();
   let channel = channel();
   // A development build is never offered the site's loader, but the site's
   // plugins may need it, so each changed one is checked for what it declares.
   let screen = updates.development() && wanted(&site.loader, VERSION, channel);
   let loader =
      (kept.is_none() && offered(&site.loader, VERSION, channel, &updates)).then_some(site.loader);
   // Plugins come along with an in-app loader update, so one tap brings both.
   // Elsewhere the site's plugins would run on this older loader, so they wait
   // for the new one.
   let plugins_wait = kept.is_some() || (loader.is_some() && !updates.in_app());
   KEPT
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .clone_from(&kept);
   let mut plugins = Vec::new();
   let mut plugin_crcs = BTreeMap::new();
   let mut wasm = BTreeSet::new();
   let running = if plugins_wait {
      Vec::new()
   } else {
      crate::plugins()
   };
   // A plugin installed from a repository updates from there only, even when
   // the site ships one of the same name.
   let sources = crate::repos::sources();
   let mut from_repos = Vec::new();
   let mut origins = BTreeMap::new();
   for plugin in running {
      if let Some(repo) = sources.get(&plugin.name) {
         from_repos.push((plugin.name, repo.clone()));
         continue;
      }
      if let Some(release) = site.registry.available.get(&plugin.name) {
         if let Some(running) = plugin.header.version.as_deref().and_then(plugin_version)
            && release.version.cmp_precedence(&running).is_gt()
            && let Some(download) = &release.item.download
         {
            wasm.insert(plugin.name.clone());
            plugin_crcs.insert(plugin.name.clone(), release.crc);
            origins.insert(plugin.name.clone(), download.clone());
            plugins.push(plugin.name);
         }
         continue;
      }
      if site.registry.names.contains(&plugin.name) {
         continue;
      }
      let component = site.wasm_plugins.get(&plugin.name);
      // A site that lists only the JS build predates the component, so a
      // running component never goes back to it.
      if component.is_none() && crate::runs_wasm(&plugin.name) {
         continue;
      }
      let Some(&crc) = component.or_else(|| site.plugins.get(&plugin.name)) else {
         continue;
      };
      if crate::code_crc(&plugin.name).is_none_or(|running| running == crc) {
         continue;
      }
      if let Some(listed) = site.plugin_versions.get(&plugin.name)
         && let Some(running) = plugin.header.version.as_deref()
         && newer_version(listed, running) == Some(false)
      {
         continue;
      }
      if screen && needs_newer_loader(&plugin.name, component.is_some(), crc) {
         continue;
      }
      if component.is_some() {
         wasm.insert(plugin.name.clone());
      }
      plugin_crcs.insert(plugin.name.clone(), crc);
      plugins.push(plugin.name);
   }
   for newer in crate::repos::updates(&from_repos) {
      if newer.wasm {
         wasm.insert(newer.name.clone());
      }
      plugin_crcs.insert(newer.name.clone(), newer.crc);
      origins.insert(newer.name.clone(), newer.download);
      plugins.push(newer.name);
   }
   *LAUNCHERS.lock().unwrap_or_else(PoisonError::into_inner) = site.launcher_crcs;
   let update = (loader.is_some() || !plugins.is_empty()).then_some(Update {
      loader,
      loader_crcs: site.loader_crcs,
      plugins,
      plugin_crcs,
      wasm,
      origins,
   });
   FOUND
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .clone_from(&update);
   crate::refresh_settings();
   Ok(update)
}

/// Older manifests also use a leading v or omit trailing zero components.
fn plugin_version(version: &str) -> Option<semver::Version> {
   let version = version.trim();
   let version = version.strip_prefix('v').unwrap_or(version);
   semver::Version::parse(version).ok().or_else(|| {
      if !version.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
         return None;
      }
      let suffix = if version.contains('.') { ".0" } else { ".0.0" };
      semver::Version::parse(&format!("{version}{suffix}")).ok()
   })
}

/// Unparseable versions leave legacy site and repository updates to the CRC.
pub(crate) fn newer_version(listed: &str, running: &str) -> Option<bool> {
   let listed = plugin_version(listed)?;
   let running = plugin_version(running)?;
   Some(listed.cmp_precedence(&running).is_gt())
}

/// Whether the site's copy of plugin `name` declares a `min-sunbird` newer
/// than this loader. One that can't be read counts as needing it.
fn needs_newer_loader(name: &str, wasm: bool, crc: u32) -> bool {
   let declared = if wasm {
      download_component(name, Some(crc)).map(|bytes| crate::wasm::min_sunbird(&bytes))
   } else {
      download_plugin(name, Some(crc))
         .map(|source| crate::Header::from(source.as_str()).min_sunbird)
   };
   match declared {
      Ok(min) => {
         let newer = min.as_deref().is_some_and(outdated);
         if newer {
            log::info!(
               "{name}'s update needs Kittycord {min:?}, held back on this development build"
            );
         }
         newer
      },
      Err(err) => {
         log::info!("{name}'s update: {err}, held back on this development build");
         true
      },
   }
}

/// Asks the site on this thread, for callers that act on the answer right
/// away. `Ok(None)` means up to date.
pub fn check_blocking() -> Result<Option<Update>, String> {
   query()
}

/// The loader the site keeps for the running Discord build, which its newest
/// loader no longer runs on, from the last check.
#[must_use]
pub fn kept_loader() -> Option<DiscordLoader> {
   KEPT.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// The desktop launchers' CRC-32s from the last check, empty before one.
#[must_use]
pub fn launcher_crcs() -> BTreeMap<String, u32> {
   LAUNCHERS
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .clone()
}

/// Downloads `plugins/<asset>` and checks that it starts with `magic` and
/// has CRC-32 `expected_crc`, for files `version.json` lists without a
/// version marker (the desktop launchers).
pub fn download_verified(asset: &str, magic: &[u8], expected_crc: u32) -> Result<Vec<u8>, String> {
   let bytes = fetch_asset(asset)?;
   verify_asset(asset, magic, expected_crc, &bytes)?;
   Ok(bytes)
}

/// [`download_verified`] from the latest GitHub release instead of the site.
pub fn download_released(asset: &str, magic: &[u8], expected_crc: u32) -> Result<Vec<u8>, String> {
   let bytes = crate::fetch::get(&format!("{RELEASES}{asset}"))
      .map_err(|err| format!("download {asset}: {err}"))?;
   verify_asset(asset, magic, expected_crc, &bytes)?;
   Ok(bytes)
}

fn fetch_asset(asset: &str) -> Result<Vec<u8>, String> {
   crate::fetch::get(&format!("{}{asset}", assets()))
      .map_err(|err| format!("download {asset}: {err}"))
}

fn verify_asset(asset: &str, magic: &[u8], expected: u32, bytes: &[u8]) -> Result<(), String> {
   if !bytes.starts_with(magic) {
      return Err(format!("the downloaded {asset} is not what the site lists"));
   }
   check_crc(asset, expected, bytes)
}

fn check_crc(asset: &str, expected: u32, bytes: &[u8]) -> Result<(), String> {
   let actual = crc32fast::hash(bytes);
   if actual != expected {
      return Err(format!(
         "CRC mismatch for {asset} (got {actual:#x}, expected {expected:#x})"
      ));
   }
   Ok(())
}

/// Downloads loader `asset` for `version` and checks that it starts with
/// `magic` (the platform's executable header) and passes [`verify_loader`].
pub fn download_loader(
   asset: &str,
   magic: &[u8],
   version: &str,
   update: &Update,
) -> Result<Vec<u8>, String> {
   let bytes = fetch_asset(asset)?;
   if !bytes.starts_with(magic) {
      return Err(format!("the downloaded {asset} is not a loader binary"));
   }
   verify_loader(asset, version, &bytes, update)?;
   Ok(bytes)
}

/// Asks the site in the background. Failures (offline) are only logged.
pub fn check() {
   thread::spawn(check_and_notify);
}

/// [`query`], logging when it finds nothing.
fn query_logged() -> Result<Option<Update>, String> {
   let answer = query();
   match &answer {
      Ok(Some(_)) => {},
      Ok(None) => log::info!("up to date ({VERSION})"),
      Err(err) => log::info!("update check: {err}"),
   }
   answer
}

fn announce(update: &Update) {
   log::info!(
      "update available: loader {:?}, plugins {:?}",
      update.loader,
      update.plugins
   );
   if let Some(platform) = crate::platform() {
      platform.notify(Notice::UpdateAvailable(update));
   }
}

/// [`check`] on this thread, for callers with more to do once it answers.
pub fn check_and_notify() {
   let Ok(Some(update)) = query_logged() else {
      return;
   };
   let restored = restore_permissions(&update);
   if !restored.is_empty() {
      log::info!("restored permissions of {restored:?}");
      forget_updated(&restored);
      if let Some(platform) = crate::platform() {
         platform.notify(Notice::PluginsUpdated(&restored));
      }
   }
   if let Some(update) = found() {
      announce(&update);
   }
}

/// Checks the site on demand for a user click, updating status and showing a
/// toast on completion.
pub fn check_now() {
   let Some(slot) = begin("Checking for updates...") else {
      log::info!("update check: already running");
      crate::toast("Update check already in progress...");
      return;
   };
   thread::spawn(move || {
      match query_logged() {
         Ok(Some(update)) => {
            drop(slot);
            announce(&update);
         },
         Ok(None) => {
            let (line, toast) = loader_updates().development_note().map_or_else(
               || {
                  (
                     format!("Kittycord {VERSION} is up to date."),
                     "Kittycord is up to date",
                  )
               },
               |note| {
                  (
                     format!("{note}. Plugins are up to date."),
                     "Plugins are up to date",
                  )
               },
            );
            slot.finish(Some(line));
            crate::toast(toast);
         },
         Err(err) => {
            let msg = format!("Update check failed: {err}");
            slot.finish(Some(msg.clone()));
            crate::toast(&msg);
         },
      }
   });
}

/// Checks the site again and applies what this install lacks.
///
/// Updates changed plugins over-the-air first (hot-reloading them live), then
/// runs the in-app APK self-updater if a newer loader is available.
pub fn apply() {
   let Some(slot) = begin("Checking for updates...") else {
      log::info!("update apply: already running");
      crate::toast("Update already in progress...");
      return;
   };
   thread::spawn(move || {
      // The last check ran when Discord started, and the site may have shipped
      // since, so what it found can be out of date by the time this runs.
      let update = query().unwrap_or_else(|err| {
         log::info!("update apply: {err}, using the last check");
         found()
      });
      let Some(update) = update else {
         log::info!("update apply: up to date ({VERSION})");
         drop(slot);
         crate::toast("Kittycord is up to date");
         return;
      };
      // The site's plugins are built against its loader and can call API this
      // one lacks, so with a loader update they wait in `plugins.next/` for it.
      if let Some(version) = &update.loader
         && let Some(platform) = crate::platform()
      {
         if platform.loader_updates().in_app() {
            platform.update_loader(slot, version, &update);
            return;
         }
         let msg = format!(
            "Kittycord {version} is available, {}.",
            platform.loader_update_hint()
         );
         slot.finish(Some(msg.clone()));
         crate::toast(&msg);
         return;
      }
      let mut updated_plugins = Vec::new();
      let mut failed = Vec::new();
      let mut declined = Vec::new();
      if !update.plugins.is_empty() {
         slot.step(format!(
            "Updating {} plugin{}...",
            update.plugins.len(),
            if update.plugins.len() == 1 { "" } else { "s" }
         ));
         for name in &update.plugins {
            let installed = download(name, &update)
               .and_then(|fetched| install_update(name, fetched, |adds| allowed(name, adds)));
            match installed {
               Ok(Outcome::Installed) => {
                  log::info!("ota updated plugin {name}");
                  updated_plugins.push(name.clone());
               },
               Ok(Outcome::Declined(_)) => declined.push(name.clone()),
               Err(err) => {
                  log::error!("ota update {name} failed: {err}");
                  failed.push(format!("{name}: {err}"));
               },
            }
         }
         forget_updated(&updated_plugins);
      }

      // A failed plugin used to go unreported whenever the loader update below
      // still had to run, since only `update.loader.is_none()` printed it.
      // The slot is released either way, and the failure keeps its line.
      let mut lines = Vec::new();
      if !failed.is_empty() {
         let msg = format!("Plugin update failed: {}", failed.join("; "));
         log::error!("{msg}");
         crate::toast(&msg);
         lines.push(msg);
      }
      if !declined.is_empty() {
         lines.push(format!(
            "Kept the current {}, Update asks again",
            declined.join(", ")
         ));
      }
      slot.finish((!lines.is_empty()).then(|| lines.join(". ")));
      if !updated_plugins.is_empty()
         && let Some(platform) = crate::platform()
      {
         platform.notify(Notice::PluginsUpdated(&updated_plugins));
      }
   });
}

/// Drops `updated` from what [`found`] still offers.
fn forget_updated(updated: &[String]) {
   let mut guard = FOUND.lock().unwrap_or_else(PoisonError::into_inner);
   if let Some(pending) = guard.as_mut() {
      pending.plugins.retain(|name| !updated.contains(name));
      pending
         .plugin_crcs
         .retain(|name, _| !updated.contains(name));
      pending.wasm.retain(|name| !updated.contains(name));
      pending.origins.retain(|name, _| !updated.contains(name));
      if pending.loader.is_none() && pending.plugins.is_empty() {
         *guard = None;
      }
   }
}

/// Copies from before the `@permissions` line load with no permissions, so an
/// update that declares some installs at launch instead of waiting for a tap.
fn restore_permissions(update: &Update) -> Vec<String> {
   if update.loader.is_some() {
      return Vec::new();
   }
   let declares = |source: &str| {
      source
         .parse::<Permissions>()
         .is_ok_and(|permissions| !permissions.declared().is_empty())
   };
   let mut restored = Vec::new();
   for name in update
      .plugins
      .iter()
      .filter(|name| !update.wasm.contains(*name) && !update.origins.contains_key(*name))
   {
      if crate::source(name).is_none_or(|source| declares(&source)) {
         continue;
      }
      let installed =
         download_plugin(name, update.plugin_crcs.get(name).copied()).and_then(|source| {
            if !declares(&source) {
               return Ok(false);
            }
            install_update(name, Fetched::Js(source), |_| false)
               .map(|outcome| matches!(outcome, Outcome::Installed))
         });
      match installed {
         Ok(true) => restored.push(name.clone()),
         Ok(false) => {},
         Err(err) => log::error!("restoring {name}'s permissions failed: {err}"),
      }
   }
   restored
}

/// A plugin as the site ships it.
enum Fetched {
   Js(String),
   Wasm(Vec<u8>),
}

/// Downloads `name` in the form `update` lists it.
fn download(name: &str, update: &Update) -> Result<Fetched, String> {
   let crc = update.plugin_crcs.get(name).copied();
   if let Some(origin) = update.origins.get(name) {
      let bytes = crate::repos::fetch_verified(origin).map_err(|err| err.to_string())?;
      if bytes.starts_with(crate::WASM_MAGIC) {
         return Ok(Fetched::Wasm(bytes));
      }
      return String::from_utf8(bytes)
         .map(Fetched::Js)
         .map_err(|err| format!("invalid UTF-8: {err}"));
   }
   if update.wasm.contains(name) {
      return download_component(name, crc).map(Fetched::Wasm);
   }
   download_plugin(name, crc).map(Fetched::Js)
}

/// Installs `fetched` as plugin `name`, asking `allow` first when it reaches
/// past what the user agreed to.
fn install_update(
   name: &str,
   fetched: Fetched,
   allow: impl FnOnce(&[Permission]) -> bool,
) -> Result<Outcome, String> {
   if let Fetched::Js(source) = &fetched
      && let Some(min) = crate::Header::from(source.as_str()).min_sunbird
      && outdated(&min)
   {
      return Err(format!("needs Kittycord {min}, update Kittycord first"));
   }
   let adds = vet(name, &fetched)?;
   if !adds.is_empty() && !allow(&adds) {
      return Ok(Outcome::Declined(adds));
   }
   let guard = crate::initial_plugins::file_lock();
   if crate::reach(name).is_none() {
      return Err(format!("{name} was uninstalled"));
   }
   crate::native::pin(name);
   match fetched {
      Fetched::Js(source) => crate::save_source_locked(name, source, true),
      Fetched::Wasm(bytes) => crate::save_wasm_locked(name, &bytes),
   }
   .map_err(|err| err.to_string())?;
   drop(guard);
   crate::needs_restart(name);
   Ok(Outcome::Installed)
}

/// What `fetched` as plugin `name` adds past [`same_reach`].
fn vet(name: &str, fetched: &Fetched) -> Result<Vec<Permission>, String> {
   let newer = match fetched {
      Fetched::Js(source) => {
         source
            .parse::<Permissions>()
            .map_err(|err| err.to_string())?
      },
      Fetched::Wasm(bytes) => crate::component_reach(name, bytes).map_err(|err| err.to_string())?,
   };
   Ok(same_reach(name, &newer))
}

/// What an update declares past the running copy and the bundled one, since
/// the user agreed only to what those reach. A running JS copy that declares
/// nothing was installed before the `@permissions` line, so its update takes
/// what it declares.
fn same_reach(name: &str, newer: &Permissions) -> Vec<Permission> {
   let Some(current) = crate::reach(name) else {
      return Vec::new();
   };
   let parse = |copy: &str| {
      copy
         .parse::<Permissions>()
         .unwrap_or_else(|_| Permissions::Declared(BTreeSet::new()))
   };
   if current.declared().is_empty() && !crate::runs_wasm(name) {
      return Vec::new();
   }
   let mut added = current.widened(newer);
   if let Some(bundled) = crate::bundled_source(name) {
      let past_bundled = parse(&bundled).widened(newer);
      added.retain(|permission| past_bundled.contains(permission));
   }
   added
}

/// Verifies a downloaded loader binary against its exact embedded version
/// marker and the CRC-32 published for `asset` in `version.json`.
pub fn verify_loader(
   asset: &str,
   version: &str,
   bytes: &[u8],
   update: &Update,
) -> Result<(), String> {
   let marker = format!("phoenix-version:{version};");
   if !bytes
      .windows(marker.len())
      .any(|window| window == marker.as_bytes())
   {
      return Err(format!("missing version marker for {version}"));
   }
   let expected = update
      .loader_crcs
      .get(asset)
      .copied()
      .ok_or_else(|| format!("missing CRC-32 for {asset} in version.json"))?;
   check_crc(asset, expected, bytes)
}

/// The site's `plugins/<name>.js`, checked against its CRC-32.
pub fn download_plugin(name: &str, expected_crc: Option<u32>) -> Result<String, String> {
   let asset = format!("{name}.js");
   let bytes = fetch_asset(&asset)?;
   if let Some(expected) = expected_crc {
      check_crc(&asset, expected, &bytes)?;
   }
   String::from_utf8(bytes).map_err(|err| format!("invalid UTF-8: {err}"))
}

/// The site's `plugins/<name>.wasm`, checked against its CRC-32.
fn download_component(name: &str, expected_crc: Option<u32>) -> Result<Vec<u8>, String> {
   let asset = format!("{name}.wasm");
   let expected = expected_crc.ok_or_else(|| format!("{asset}: version.json lists no CRC-32"))?;
   download_verified(&asset, crate::WASM_MAGIC, expected)
}

/// Where plugins for a loader not installed yet wait, with that loader's
/// version in [`STAGED_FOR`].
const STAGED: &str = "plugins.next";
const STAGED_FOR: &str = "loader";

/// Downloads `update`'s plugins into `STAGED` for loader `version`, and
/// returns the ones that failed. A failed one stays as it is, and the next
/// check offers it again.
#[must_use]
pub fn stage_plugins(version: &str, update: &Update) -> Vec<String> {
   let Some(state) = crate::state() else {
      return vec!["runtime not started".to_owned()];
   };
   let dir = state.home.join(STAGED);
   if let Err(err) = fs::remove_dir_all(&dir)
      && err.kind() != ErrorKind::NotFound
   {
      log::error!("resetting staged plugins: {}: {err}", dir.display());
      return vec![format!("reset {}: {err}", dir.display())];
   }
   if let Err(err) = fs::create_dir_all(&dir) {
      log::error!("staging plugins: {}: {err}", dir.display());
      return vec![format!("create {}: {err}", dir.display())];
   }
   let mut failed = Vec::new();
   for name in &update.plugins {
      let staged = download(name, update).and_then(|fetched| {
         let _guard = crate::initial_plugins::file_lock();
         if crate::reach(name).is_none() {
            return Err(format!("{name} was uninstalled"));
         }
         // The user is asked about it at the next Update this loader runs.
         let adds = vet(name, &fetched)?;
         if !adds.is_empty() {
            return Ok(Outcome::Declined(adds));
         }
         let (file, bytes) = match &fetched {
            Fetched::Js(source) => (format!("{name}.js"), source.as_bytes()),
            Fetched::Wasm(bytes) => (format!("{name}.wasm"), bytes.as_slice()),
         };
         atomic_file::replace(&dir.join(file), bytes).map_err(|err| err.to_string())?;
         Ok(Outcome::Installed)
      });
      match staged {
         Ok(Outcome::Installed) => log::info!("staged plugin {name} for {version}"),
         Ok(Outcome::Declined(adds)) => log::info!("not staging {name}, it asks for {adds:?}"),
         Err(err) => {
            log::error!("staging {name} failed: {err}");
            failed.push(format!("{name}: {err}"));
         },
      }
   }
   if let Err(err) = atomic_file::replace(&dir.join(STAGED_FOR), version.as_bytes()) {
      log::error!("staging plugins: {err}");
      failed.push(format!("write stage marker: {err}"));
   }
   failed
}

/// A local edit or uninstall supersedes a staged update, including one
/// retained after a failed startup adoption.
pub fn discard_staged(home: &Path, name: &str) -> Result<(), crate::Error> {
   for extension in ["js", "wasm"] {
      let path = home.join(STAGED).join(format!("{name}.{extension}"));
      remove_if_exists(&path).map_err(crate::io_error(&path))?;
   }
   Ok(())
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
   match fs::remove_file(path) {
      Err(err) if err.kind() != ErrorKind::NotFound => Err(err),
      _ => Ok(()),
   }
}

/// Moves the plugins staged for this loader, or an older one, into `plugins`.
/// Plugins staged for a newer loader, whose install was not finished, wait.
pub fn adopt_staged(home: &Path, plugins: &Path) {
   let dir = home.join(STAGED);
   let version = match fs::read_to_string(dir.join(STAGED_FOR)) {
      Ok(version) => version,
      Err(err) if err.kind() == ErrorKind::NotFound => return,
      Err(err) => {
         log::error!("reading staged plugin version: {err}");
         return;
      },
   };
   let version = version.trim();
   if version.is_empty() || version > VERSION {
      return;
   }
   if let Err(err) = fs::create_dir_all(plugins) {
      log::error!("staged plugins: {}: {err}", plugins.display());
      return;
   }
   let entries = match fs::read_dir(&dir) {
      Ok(entries) => entries,
      Err(err) => {
         log::error!("reading staged plugins: {err}");
         return;
      },
   };
   let mut failed = false;
   for entry in entries {
      let entry = match entry {
         Ok(entry) => entry,
         Err(err) => {
            log::error!("reading staged plugin: {err}");
            failed = true;
            continue;
         },
      };
      let path = entry.path();
      let Some(component) = path.extension().and_then(|extension| {
         match extension.to_str()? {
            "js" => Some(false),
            "wasm" => Some(true),
            _ => None,
         }
      }) else {
         continue;
      };
      let moved = entry.file_type().and_then(|kind| {
         if !kind.is_file() {
            return Err(io::Error::new(ErrorKind::InvalidData, "not a regular file"));
         }
         fs::rename(&path, plugins.join(entry.file_name()))?;
         // The component replaces the plugin's JS build, which would otherwise
         // stay on disk.
         if component {
            let js = plugins.join(path.with_extension("js").file_name().unwrap_or_default());
            remove_if_exists(&js)?;
         }
         Ok(())
      });
      if let Err(err) = moved {
         failed = true;
         log::error!("staged plugin {}: {err}", path.display());
      }
   }
   if failed {
      log::warn!("some plugins staged for {version} could not be moved, keeping them for retry");
      return;
   }
   match fs::remove_dir_all(&dir) {
      Ok(()) => log::info!("moved in the plugins staged for {version}"),
      Err(err) => log::error!("cleaning up staged plugins: {err}"),
   }
}

#[cfg(test)]
mod tests {
   #[test]
   fn compares_plugin_versions() {
      use super::newer_version;
      assert_eq!(newer_version("1.2.1", "1.2.0"), Some(true));
      assert_eq!(newer_version("1.10.0", "1.9.3"), Some(true));
      assert_eq!(newer_version("1.2", "1.2.0"), Some(false));
      assert_eq!(newer_version("v2.0.0", "1.9"), Some(true));
      assert_eq!(newer_version("1.2.0", "1.3.0"), Some(false));
      assert_eq!(newer_version("2", "2.0.0"), Some(false));
      assert_eq!(newer_version("1.2.0-beta", "1.1.0"), Some(true));
      assert_eq!(newer_version("1.2.0-rc.10", "1.2.0-rc.2"), Some(true));
      assert_eq!(newer_version("1.2.0-rc.1", "1.2.0"), Some(false));
      assert_eq!(newer_version("1.2.0", "1.2.0-rc.1"), Some(true));
      assert_eq!(newer_version("1.2.0+build.2", "1.2.0+build.1"), Some(false));
      assert_eq!(newer_version("1.02.0", "1.1.0"), None);
      assert_eq!(newer_version("1.2.3.4", "1.2.3"), None);
      assert_eq!(newer_version("1.2.0", ""), None);
   }

   use std::sync::atomic::{
      AtomicUsize,
      Ordering,
   };

   use super::*;

   #[test]
   fn reads_the_loaders_kept_for_dropped_discord_builds() {
      let site: Site = serde_json::from_str(
         r#"{
            "loader": "2026.12.09.1200-abcdef0",
            "plugins": {},
            "discord_loaders": {
               "0.1.0.2498": {
                  "release": "v0.7.1",
                  "version": "2026.12.06.1934-bb475f2",
                  "crcs": { "linux-x86_64": 159649505 }
               }
            }
         }"#,
      )
      .unwrap();
      assert_eq!(
         site.discord_loaders.get("0.1.0.2498"),
         Some(&DiscordLoader {
            release: "v0.7.1".to_owned(),
            version: "2026.12.06.1934-bb475f2".to_owned(),
            crcs:    BTreeMap::from([("linux-x86_64".to_owned(), 159_649_505)]),
         })
      );
      assert_eq!(site.discord_loaders.get("2.0.100825"), None);
      // A site from before the map lists none.
      let old: Site = serde_json::from_str(r#"{"loader": "1", "plugins": {}}"#).unwrap();
      assert!(old.discord_loaders.is_empty());
   }

   fn update(loader_crcs: &[(&str, u32)]) -> Update {
      Update {
         loader:      None,
         loader_crcs: loader_crcs
            .iter()
            .map(|&(name, crc)| (name.to_owned(), crc))
            .collect(),
         plugins:     Vec::new(),
         plugin_crcs: BTreeMap::new(),
         wasm:        BTreeSet::new(),
         origins:     BTreeMap::new(),
      }
   }

   fn stage_dir() -> std::path::PathBuf {
      // macOS clocks tick in microseconds, so tests starting together can
      // read the same stamp.
      static NEXT: AtomicUsize = AtomicUsize::new(0);
      let n = NEXT.fetch_add(1, Ordering::Relaxed);
      let stamp = std::time::SystemTime::now()
         .duration_since(std::time::UNIX_EPOCH)
         .unwrap()
         .as_nanos();
      let home = std::env::temp_dir()
         .join(format!("sunbird-stage-{}-{stamp}-{n}", std::process::id()));
      fs::create_dir_all(home.join(STAGED)).unwrap();
      home
   }

   #[test]
   fn adoption_keeps_failed_files_and_retries_them() {
      let home = stage_dir();
      let stage = home.join(STAGED);
      let plugins = home.join("plugins");
      fs::create_dir_all(plugins.join("blocked.js")).unwrap();
      fs::write(stage.join(STAGED_FOR), VERSION).unwrap();
      atomic_file::replace(&stage.join("good.js"), b"good").unwrap();
      atomic_file::replace(&stage.join("blocked.js"), b"blocked").unwrap();
      fs::write(stage.join("partial.pending"), b"partial").unwrap();
      adopt_staged(&home, &plugins);
      assert_eq!(fs::read(plugins.join("good.js")).unwrap(), b"good");
      assert_eq!(fs::read(stage.join("blocked.js")).unwrap(), b"blocked");
      assert!(stage.join(STAGED_FOR).exists());
      assert!(!plugins.join("partial.pending").exists());
      fs::remove_dir(plugins.join("blocked.js")).unwrap();
      adopt_staged(&home, &plugins);
      assert_eq!(fs::read(plugins.join("blocked.js")).unwrap(), b"blocked");
      assert!(!stage.exists());
      fs::remove_dir_all(home).unwrap();
   }

   #[test]
   fn local_changes_discard_only_the_superseded_update() {
      let home = stage_dir();
      let stage = home.join(STAGED);
      let plugins = home.join("plugins");
      fs::create_dir_all(&plugins).unwrap();
      fs::write(plugins.join("edited.js"), b"local").unwrap();
      atomic_file::replace(&stage.join("edited.js"), b"older").unwrap();
      atomic_file::replace(&stage.join("other.js"), b"update").unwrap();
      atomic_file::replace(&stage.join(STAGED_FOR), VERSION.as_bytes()).unwrap();
      discard_staged(&home, "edited").unwrap();
      discard_staged(&home, "edited").unwrap();
      adopt_staged(&home, &plugins);
      assert_eq!(fs::read(plugins.join("edited.js")).unwrap(), b"local");
      assert_eq!(fs::read(plugins.join("other.js")).unwrap(), b"update");
      fs::remove_dir_all(home).unwrap();
   }

   #[test]
   fn adoption_waits_for_a_complete_compatible_stage() {
      let home = stage_dir();
      let stage = home.join(STAGED);
      let plugins = home.join("plugins");
      atomic_file::replace(&stage.join("good.js"), b"good").unwrap();
      adopt_staged(&home, &plugins);
      assert!(!plugins.exists());
      fs::write(stage.join(STAGED_FOR), "").unwrap();
      adopt_staged(&home, &plugins);
      assert!(!plugins.exists());
      fs::write(stage.join(STAGED_FOR), format!("{VERSION}z")).unwrap();
      adopt_staged(&home, &plugins);
      assert!(!plugins.exists());
      assert!(stage.join("good.js").exists());
      fs::remove_dir_all(home).unwrap();
   }

   #[test]
   fn reads_launcher_crcs() {
      let site = serde_json::from_str::<Site>(
         r#"{"loader": "1", "launcher_crcs": {"sunbird-linux.sh": 42}, "plugins": {}}"#,
      )
      .unwrap();
      assert_eq!(site.launcher_crcs.get("sunbird-linux.sh"), Some(&42));
      let old = serde_json::from_str::<Site>(r#"{"loader": "1", "plugins": {}}"#).unwrap();
      assert!(old.launcher_crcs.is_empty() && old.loader_crcs.is_empty());
   }

   #[test]
   fn reads_and_writes_the_channel() {
      assert_eq!(Channel::from_conf(""), Channel::Stable);
      assert_eq!(
         Channel::from_conf("onboarded=true\nchannel = prerelease\r\n"),
         Channel::Prerelease
      );
      assert_eq!(
         Channel::from_conf("channel=prerelease\nchannel=beta\n"),
         Channel::Stable
      );
      let conf = with_channel(
         "onboarded=true\nchannel=stable\nauto_update=false",
         Channel::Prerelease,
      );
      assert_eq!(
         conf,
         "onboarded=true\nauto_update=false\nchannel=prerelease\n"
      );
      assert_eq!(
         Channel::from_conf(&with_channel(&conf, Channel::Stable)),
         Channel::Stable
      );
      assert_eq!(Channel::Stable.assets(), ASSETS);
      assert_eq!(
         Channel::Prerelease.assets(),
         "https://github.com/KittyCord-Production/Kittycord/releases/download/phoenix-prerelease/"
      );
   }

   #[test]
   fn reads_each_channels_discord_builds() {
      use crate::fetch::FetchError;
      assert_eq!(
         Channel::Stable.discord_builds(),
         "https://github.com/KittyCord-Production/Kittycord/releases/download/phoenix-beta/discord.json"
      );
      assert_eq!(
         Channel::Prerelease.discord_builds(),
         "https://github.com/KittyCord-Production/Kittycord/releases/download/phoenix-prerelease/discord.json"
      );
      assert_eq!(Channel::Stable.android_builds(), DISCORD_BUILDS);
      assert_eq!(
         Channel::Prerelease.android_builds(),
         "https://github.com/KittyCord-Production/Kittycord/releases/download/phoenix-prerelease/discord.json"
      );
      let asked = Mutex::new(Vec::new());
      // A site that answers `missing` with `status` and every other URL with
      // the URL itself.
      let site = |missing: &'static str, status: i32| {
         let asked = &asked;
         move |url: &str| {
            asked.lock().unwrap().push(url.to_owned());
            if url == missing {
               Err(FetchError::Status {
                  url: url.to_owned(),
                  status,
               })
            } else {
               Ok(url.as_bytes().to_vec())
            }
         }
      };
      let take = || std::mem::take(&mut *asked.lock().unwrap());
      let stable = Channel::Stable.discord_builds();
      let prerelease = Channel::Prerelease.discord_builds();

      for channel in Channel::ALL {
         let url = channel.discord_builds();
         assert_eq!(
            discord_builds_with(channel, site("", 404)).unwrap(),
            url.as_bytes()
         );
         assert_eq!(take(), [url]);
      }
      // Stable's archive from before it had one.
      let stable_url: &'static str = "https://github.com/KittyCord-Production/Kittycord/releases/download/phoenix-beta/discord.json";
      assert!(discord_builds_with(Channel::Stable, site(stable_url, 404)).is_err());
      assert_eq!(take(), [stable.clone(), DISCORD_BUILDS.to_owned()]);
      // Only a missing copy falls back, and only on stable.
      assert!(discord_builds_with(Channel::Stable, site(stable_url, 503)).is_err());
      assert_eq!(take(), [stable]);
      let prerelease_url: &'static str = "https://github.com/KittyCord-Production/Kittycord/releases/download/phoenix-prerelease/discord.json";
      assert!(discord_builds_with(Channel::Prerelease, site(prerelease_url, 404)).is_err());
      assert_eq!(take(), [prerelease]);
   }

   #[test]
   fn tells_prerelease_builds_apart() {
      assert_eq!(
         Channel::of_version("2026.12.07.1200-abc1234"),
         Channel::Stable
      );
      assert_eq!(
         Channel::of_version("2026.12.07.1200-abc1234-pre.42"),
         Channel::Prerelease
      );
      assert_eq!(Channel::of_version("0"), Channel::Stable);
   }

   #[test]
   fn offers_older_loaders_only_across_channels() {
      let same = Channel::of_build();
      let other = if same == Channel::Stable {
         Channel::Prerelease
      } else {
         Channel::Stable
      };
      assert!(!wanted(VERSION, VERSION, same) && !wanted(VERSION, VERSION, other));
      assert!(!wanted("", VERSION, same));
      assert!(wanted("", VERSION, other));
      assert!(wanted(&format!("{VERSION}z"), VERSION, same));
   }

   /// Every combination of who updates the loader, which channel the install
   /// follows, and how the site's loader compares with the running one.
   #[test]
   fn offers_the_site_loader_only_to_installs_that_take_it() {
      const RUNNING: &str = "2026.12.07.1200-abc1234";
      const NEWER: &str = "2026.12.08.0900-def5678";
      const OLDER: &str = "2026.12.01.0900-0123456";
      let dev = LoaderUpdates::Development(Some(PathBuf::from("target/release/phoenix.dll")));
      let cases = [
         // Managed (in-app) and by hand behave alike: a newer loader, or after
         // a channel switch any other one.
         (LoaderUpdates::InApp, Channel::Stable, NEWER, true),
         (LoaderUpdates::InApp, Channel::Stable, OLDER, false),
         (LoaderUpdates::InApp, Channel::Stable, RUNNING, false),
         (LoaderUpdates::InApp, Channel::Prerelease, NEWER, true),
         (LoaderUpdates::InApp, Channel::Prerelease, OLDER, true),
         (LoaderUpdates::InApp, Channel::Prerelease, RUNNING, false),
         (LoaderUpdates::ByHand, Channel::Stable, NEWER, true),
         (LoaderUpdates::ByHand, Channel::Prerelease, OLDER, true),
         (LoaderUpdates::ByHand, Channel::Stable, RUNNING, false),
         // A development build never is, whatever the site has.
         (dev.clone(), Channel::Stable, NEWER, false),
         (dev.clone(), Channel::Stable, OLDER, false),
         (dev.clone(), Channel::Stable, RUNNING, false),
         (dev.clone(), Channel::Prerelease, NEWER, false),
         (dev.clone(), Channel::Prerelease, OLDER, false),
         (dev.clone(), Channel::Prerelease, RUNNING, false),
         (
            LoaderUpdates::Development(None),
            Channel::Prerelease,
            NEWER,
            false,
         ),
      ];
      for (updates, channel, site, expected) in cases {
         assert_eq!(
            offered(site, RUNNING, channel, &updates),
            expected,
            "{updates:?} on {channel:?} offered {site} over {RUNNING}"
         );
      }
      // A prerelease build on the prerelease channel takes only newer ones.
      let pre = "2026.12.07.1200-abc1234-pre.42";
      assert!(!offered(
         OLDER,
         pre,
         Channel::Prerelease,
         &LoaderUpdates::InApp
      ));
      assert!(offered(OLDER, pre, Channel::Stable, &LoaderUpdates::InApp));
      assert!(!offered(OLDER, pre, Channel::Stable, &dev));
   }

   #[test]
   fn notes_development_builds() {
      assert_eq!(LoaderUpdates::InApp.development_note(), None);
      assert_eq!(LoaderUpdates::ByHand.development_note(), None);
      assert_eq!(
         LoaderUpdates::Development(None)
            .development_note()
            .as_deref(),
         Some("Development build: loader updates are off")
      );
      let note = LoaderUpdates::Development(Some(PathBuf::from("/src/target/libphoenix.so")))
         .development_note()
         .unwrap();
      assert!(note.contains("/src/target/libphoenix.so"), "{note}");
   }

   #[test]
   fn verifies_assets() {
      let script = b"#!/bin/sh\necho hi\n";
      let crc = crc32fast::hash(script);
      assert!(verify_asset("a.sh", b"#!/bin/sh", crc, script).is_ok());
      assert!(verify_asset("a.sh", b"#!/bin/sh", crc ^ 1, script).is_err());
      assert!(verify_asset("a.sh", b"MZ", crc, script).is_err());
   }

   #[test]
   fn verifies_loaders() {
      let dll = b"MZ...phoenix-version:2026.1-abc;...";
      let crc = crc32fast::hash(dll);
      let listed = update(&[("phoenix-windows-x86_64.dll", crc)]);
      assert!(verify_loader("phoenix-windows-x86_64.dll", "2026.1-abc", dll, &listed).is_ok());
      assert!(verify_loader("phoenix-windows-x86_64.dll", "2026.2-def", dll, &listed).is_err());
      assert!(verify_loader("libphoenix-linux-x86_64.so", "2026.1-abc", dll, &listed).is_err());
      let wrong = update(&[("phoenix-windows-x86_64.dll", crc ^ 1)]);
      assert!(verify_loader("phoenix-windows-x86_64.dll", "2026.1-abc", dll, &wrong).is_err());
   }
}
