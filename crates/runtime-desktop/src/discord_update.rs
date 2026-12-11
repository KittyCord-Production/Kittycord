//! The Updater tab's Discord row: downloads the Discord build that
//! `web/discord.json` pins for this OS (`distros`), with its progress. The
//! package is Discord's own, checked against the pinned size and SHA-256 and
//! unpacked beside Discord, and the launcher puts it in place on the next
//! start: on Windows into Discord's folder (`crates/inject/src/discord.rs`), on
//! Linux in place of the folder `scripts/install-discord.sh` made
//! (`scripts/sunbird-linux.sh`), the only Linux install that can be updated in
//! place. The launchers keep their loader while Discord is older than the pin,
//! so with updates on a start downloads the pin by itself
//! ([`offer_on_start`]), an in-app loader update stages it first
//! ([`stage_for_loader`]), and the restart installs Discord and the new loader
//! together.

use std::{
   fmt::Write as _,
   fs::{
      self,
      File,
   },
   io::{
      BufReader,
      BufWriter,
      Write as _,
   },
   path::{
      Component,
      Path,
      PathBuf,
   },
   sync::{
      Mutex,
      MutexGuard,
      PoisonError,
      atomic::{
         AtomicBool,
         Ordering,
      },
   },
   thread,
   time::{
      Duration,
      Instant,
   },
};

use phoenix_runtime::{
   fetch,
   update::Channel,
};
use sha2::{
   Digest as _,
   Sha256,
};

use crate::discord_pins::{
   self,
   parts,
};

/// Discord's Phoenix manifest platform parameter for this OS.
const PLATFORM: &str = if cfg!(windows) { "win" } else { "linux" };
/// The marker `scripts/install-discord.sh` leaves in the folder it installed,
/// holding the version. A staged Linux build carries one too.
#[cfg(target_os = "linux")]
const STAMP: &str = ".install-discord";
/// Discord's Phoenix manifest arch parameter for this OS.
const ARCH: &str = if cfg!(target_arch = "aarch64") {
   "arm64"
} else {
   "x64"
};
const CHANNELS: [&str; 4] = ["canary", "development", "ptb", "stable"];
/// Directory and label file for a developer-picked manifest install that
/// bypasses the launcher's downgrade guard (`crates/inject/src/discord.rs`).
const MANUAL: &str = "manual";
const MANUAL_LABEL: &str = "manual.label";
/// Under [`fetch::LIMIT`], which caps one response.
const CHUNK: u64 = 4 << 20;
const RETRIES: u32 = 3;
const RETRY_WAIT: Duration = Duration::from_secs(2);
/// Discord's packages are a few hundred MB, so a wrong `size` can't fill the
/// disk.
const MAX_SIZE: u64 = 1 << 30;

#[derive(serde::Deserialize)]
struct ManifestResponse {
   full:   ManifestPackage,
   #[serde(default)]
   deltas: Vec<ManifestDelta>,
}

#[derive(serde::Deserialize)]
struct ManifestPackage {
   host_version:   Vec<u32>,
   package_sha256: String,
   url:            String,
}

#[derive(serde::Deserialize)]
struct ManifestDelta {
   host_version: Vec<u32>,
}

/// A package from Discord's updater, and the version or label shown to the
/// user.
#[derive(Clone)]
pub struct Distro {
   pub version: String,
   pub label:   String,
   url:         String,
   sha256:      Option<String>,
   pub size:    u64,
   manual:      bool,
   /// The update channel this build is staged for, which is switched to only
   /// once it is ready (`channel_gate`).
   switch:      Option<Channel>,
}

impl Distro {
   /// `pin` as a download, staged for switching to `switch` when given.
   #[must_use]
   pub fn pinned(pin: discord_pins::Pin, switch: Option<Channel>) -> Self {
      Self {
         label: format!("Discord {}", pin.version),
         version: pin.version,
         url: pin.url,
         sha256: Some(pin.sha256),
         size: pin.size,
         manual: false,
         switch,
      }
   }

   /// `pin` staged in the launcher's `manual` slot, which installs it even
   /// over a newer Discord.
   #[must_use]
   pub fn replacing(pin: discord_pins::Pin) -> Self {
      Self {
         manual: true,
         ..Self::pinned(pin, None)
      }
   }
}

/// A selectable Discord build pulled from live manifests or
/// `discord.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestEntry {
   pub label:   String,
   pub channel: String,
   pub version: String,
   pub url:     String,
   pub sha256:  Option<String>,
   pub size:    Option<u64>,
   pub pinned:  bool,
}

/// Result of querying live Discord manifests and `discord.json`.
#[derive(Clone, Debug)]
pub struct ManifestCatalog {
   pub entries: Vec<ManifestEntry>,
}

/// Cached state of the manifest picker in Developer Mode.
#[derive(Clone, Default)]
pub enum ManifestState {
   #[default]
   Unchecked,
   Loading,
   Loaded {
      catalog:  ManifestCatalog,
      selected: usize,
   },
}

#[derive(Clone, Default)]
pub enum State {
   #[default]
   Unchecked,
   Checking,
   /// Discord is the pinned build or newer, or nothing is pinned for it.
   Current,
   /// Discord isn't in a folder `scripts/install-discord.sh` made, so it
   /// can't be replaced (an `AppImage` is read-only).
   #[cfg(target_os = "linux")]
   Unmanaged,
   /// Discord's own installer put this Discord in a channel folder, whose
   /// builds its updater replaces and the launcher never installs into.
   #[cfg(windows)]
   ChannelInstall,
   Available(Distro),
   Downloading {
      distro:  Distro,
      done:    u64,
      started: Instant,
   },
   Unpacking(Distro),
   /// Unpacked and waiting for the launcher.
   Ready(String),
   Failed(String),
}

/// Tells the launchers that this loader downloads the pin by itself
/// ([`offer_on_start`]), so they may keep it while Discord is older than the
/// pin. An older loader asks only once, so a launcher holding it after that
/// answer would never update Sunbird again.
#[used]
static FETCHES_DISCORD: &str = "sunbird-fetches-discord;";

static STATE: Mutex<State> = Mutex::new(State::Unchecked);
static MANIFESTS: Mutex<ManifestState> = Mutex::new(ManifestState::Unchecked);
static CANCEL: AtomicBool = AtomicBool::new(false);

fn lock() -> MutexGuard<'static, State> {
   STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn lock_manifests() -> MutexGuard<'static, ManifestState> {
   MANIFESTS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Cached manifest list for the Developer Mode select control.
#[must_use]
pub fn manifests() -> ManifestState {
   lock_manifests().clone()
}

/// Fetches live manifests in the background and refreshes settings.
pub fn refresh_manifests() {
   let previous_url = {
      let mut state = lock_manifests();
      if matches!(*state, ManifestState::Loading) {
         return;
      }
      let prev = match &*state {
         ManifestState::Loaded { catalog, selected } => {
            catalog.entries.get(*selected).map(|entry| entry.url.clone())
         },
         _ => None,
      };
      *state = ManifestState::Loading;
      prev
   };
   phoenix_runtime::refresh_settings();
   thread::spawn(move || {
      let catalog = fetch_manifests();
      let selected = previous_url
         .as_deref()
         .and_then(|url| catalog.entries.iter().position(|entry| entry.url == url))
         .unwrap_or(0);
      *lock_manifests() = ManifestState::Loaded { catalog, selected };
      phoenix_runtime::refresh_settings();
   });
}

/// Updates which manifest entry is selected in the Developer Mode select.
pub fn select_manifest(index: usize) {
   {
      let mut state = lock_manifests();
      if let ManifestState::Loaded { catalog, selected } = &mut *state
         && index < catalog.entries.len()
      {
         *selected = index;
      }
   }
   phoenix_runtime::refresh_settings();
}

/// Downloads and stages whichever manifest entry is currently selected.
pub fn install_selected_manifest() {
   let entry = {
      let state = lock_manifests();
      match &*state {
         ManifestState::Loaded { catalog, selected } => catalog.entries.get(*selected).cloned(),
         _ => None,
      }
   };
   let Some(entry) = entry else {
      phoenix_ui_desktop::toast("No manifest build is selected.");
      return;
   };
   install_manifest(entry);
}

/// Known manifest entries from the last fetch, used to attach hashes when a
/// custom spec matches one.
#[must_use]
pub fn known_manifests() -> Vec<ManifestEntry> {
   match &*lock_manifests() {
      ManifestState::Loaded { catalog, .. } => catalog.entries.clone(),
      _ => Vec::new(),
   }
}

fn set(state: State) {
   crate::discord_prompt::changed(&state);
   *lock() = state;
   phoenix_runtime::refresh_settings();
}

#[must_use]
pub fn state() -> State {
   lock().clone()
}

/// Whether a check, download, or unpack is currently running.
#[must_use]
pub fn busy() -> bool {
   matches!(
      *lock(),
      State::Checking | State::Downloading { .. } | State::Unpacking(_)
   )
}

/// Reads the pinned build, a few hundred bytes, unless a check or download
/// is running.
pub fn check() {
   {
      let mut state = lock();
      if matches!(
         *state,
         State::Checking | State::Downloading { .. } | State::Unpacking(_)
      ) {
         return;
      }
      *state = State::Checking;
   }
   thread::spawn(|| set(pinned().unwrap_or_else(State::Failed)));
}

/// Checks on this thread at startup. When Discord is older than the pin,
/// downloads it with updates on, since the launcher holds the newer loader
/// back until it is staged, and otherwise offers it once per pinned build.
/// True when it is downloadable, so no other notice needs to point at it.
pub fn offer_on_start() -> bool {
   let Some(state) = check_here() else {
      return true;
   };
   match state {
      State::Available(distro) if crate::config::load().auto_update => {
         crate::discord_prompt::fetch(distro);
         true
      },
      State::Available(distro) => {
         crate::discord_prompt::offer(&distro);
         true
      },
      State::Ready(_) => true,
      _ => false,
   }
}

/// Checks on this thread, `None` when a check or download is running.
pub fn check_here() -> Option<State> {
   {
      let mut state = lock();
      if matches!(
         *state,
         State::Checking | State::Downloading { .. } | State::Unpacking(_)
      ) {
         return None;
      }
      *state = State::Checking;
   }
   let state = pinned().unwrap_or_else(State::Failed);
   set(state.clone());
   Some(state)
}

fn pinned() -> Result<State, String> {
   #[cfg(target_os = "linux")]
   if managed_root().is_none() {
      return Ok(State::Unmanaged);
   }
   #[cfg(windows)]
   if channel_install() {
      // `describe` reads the pins this keeps to say whether the build is
      // tested. Without them the row still says who updates Discord.
      if let Err(err) = discord_pins::fetch() {
         log::warn!("discord pins: {err}");
      }
      return Ok(State::ChannelInstall);
   }
   let dir = staging()?;
   if dir.join(MANUAL).is_dir() {
      let label = fs::read_to_string(dir.join(MANUAL_LABEL))
         .ok()
         .map(|text| text.trim().to_owned())
         .filter(|text| !text.is_empty())
         .unwrap_or_else(|| "Custom Discord build".to_owned());
      return Ok(State::Ready(label));
   }
   let Some(pinned_distro) = discord_pins::fetch()?.pin else {
      return Ok(State::Current);
   };
   let pinned = parts(&pinned_distro.version).ok_or("discord.json has no valid Discord version")?;
   let installed = crate::discord_version::installed().and_then(|version| parts(&version));
   if installed.is_some_and(|installed| installed >= pinned) {
      return Ok(State::Current);
   }
   if dir.join(&pinned_distro.version).is_dir() {
      return Ok(State::Ready(format!("Discord {}", pinned_distro.version)));
   }
   Ok(State::Available(Distro::pinned(pinned_distro, None)))
}

/// Whether Sunbird can download Discord here: on Linux only into a folder
/// `scripts/install-discord.sh` made.
#[must_use]
pub fn can_download() -> bool {
   staging().is_ok()
}

/// Whether `version` is unpacked and waiting for the launcher.
#[must_use]
pub fn is_staged(version: &str) -> bool {
   parts(version).is_some() && staging().is_ok_and(|dir| dir.join(version).is_dir())
}

/// Removes the pinned builds waiting for the launcher, leaving a developer's
/// `manual` one, so a channel switched away from doesn't install the build
/// it needed. Rechecks the row afterwards.
pub fn discard_staged() {
   let Ok(dir) = staging() else {
      return;
   };
   for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
      let path = entry.path();
      if path
         .file_name()
         .and_then(|name| name.to_str())
         .is_some_and(|name| parts(name).is_some())
      {
         log::info!("discord update: discarding {}", path.display());
         let _ = fs::remove_dir_all(&path);
      }
   }
   if !busy() {
      *lock() = State::Unchecked;
      phoenix_runtime::refresh_settings();
   }
}

/// Downloads and unpacks the build the last check found.
pub fn download() {
   if let State::Available(distro) = state() {
      download_distro(distro);
   }
}

/// Downloads and unpacks `distro`, false when a check or download is
/// running.
pub fn download_distro(distro: Distro) -> bool {
   if !claim(&distro) {
      return false;
   }
   thread::spawn(move || {
      let _ = run(distro);
   });
   true
}

/// Brings the pinned build in before an in-app loader update installs the
/// loader that needs it, waiting for a download already running. The
/// launcher would hold that loader back otherwise, but this one is installed
/// in place. Blocks, so it runs on the update's thread.
pub fn stage_for_loader(step: &dyn Fn(String)) -> Result<(), String> {
   while busy() {
      step("Waiting for the Discord download...".to_owned());
      thread::sleep(Duration::from_millis(500));
   }
   let Some(State::Available(distro)) = check_here() else {
      // Current, staged, or unknown, which the launcher doesn't hold for
      // either.
      return Ok(());
   };
   step(format!(
      "Downloading Discord {} ({:.0} MB)...",
      distro.version,
      mb(distro.size)
   ));
   if !claim(&distro) {
      return Err("a Discord download started meanwhile, try again once it's done".to_owned());
   }
   let version = distro.version.clone();
   run(distro).map_err(|err| format!("downloading Discord {version}: {err}"))
}

/// Marks `distro` as downloading, false when a check or download is running.
fn claim(distro: &Distro) -> bool {
   {
      let mut state = lock();
      if matches!(
         *state,
         State::Checking | State::Downloading { .. } | State::Unpacking(_)
      ) {
         return false;
      }
      *state = State::Downloading {
         distro:  distro.clone(),
         done:    0,
         started: Instant::now(),
      };
   }
   CANCEL.store(false, Ordering::Relaxed);
   phoenix_runtime::refresh_settings();
   true
}

/// Downloads and unpacks a claimed `distro` on this thread.
fn run(distro: Distro) -> Result<(), String> {
   let result = stage(&distro);
   let canceled = CANCEL.load(Ordering::Relaxed);
   if let Some(channel) = distro.switch {
      crate::channel_gate::staged(channel, &distro.version, &result, canceled);
   }
   set(match result.clone() {
      // A switch that couldn't be saved discarded the build.
      Ok(()) if distro.switch.is_some() && !is_staged(&distro.version) => {
         pinned().unwrap_or_else(State::Failed)
      },
      Ok(()) => State::Ready(distro.label),
      Err(_) if canceled && distro.switch.is_some() => pinned().unwrap_or_else(State::Failed),
      Err(_) if canceled => State::Available(distro),
      Err(err) => {
         log::warn!("discord update: {err}");
         State::Failed(err)
      },
   });
   result
}

/// Queries live Phoenix manifests for all channels plus `discord.json`.
#[must_use]
pub fn fetch_manifests() -> ManifestCatalog {
   let mut entries = Vec::new();

   let (channel_results, pinned_result) = thread::scope(|scope| {
      let channel_handles = CHANNELS
         .iter()
         .map(|&channel| (channel, scope.spawn(move || fetch_channel_manifest(channel))))
         .collect::<Vec<_>>();
      let pinned_handle = scope.spawn(fetch_pinned_entry);

      let mut results = Vec::with_capacity(channel_handles.len());
      for (channel, handle) in channel_handles {
         match handle.join() {
            Ok(result) => results.push((channel, result)),
            Err(_) => results.push((channel, Err("manifest worker panicked".to_owned()))),
         }
      }
      let pinned = pinned_handle
         .join()
         .unwrap_or_else(|_| Err("pinned build worker panicked".to_owned()));
      (results, pinned)
   });

   for (channel, result) in channel_results {
      match result {
         Ok(list) => entries.extend(list),
         // Discord serves only some channels at a time (ptb and stable
         // answer 500 today), so a miss is logged rather than shown.
         Err(err) => log::info!("discord manifest {channel}: {err}"),
      }
   }
   match pinned_result {
      Ok(Some(entry)) => entries.push(entry),
      Ok(None) => {},
      Err(err) => log::warn!("discord manifest discord.json: {err}"),
   }

   ManifestCatalog { entries }
}

fn fetch_channel_manifest(channel: &str) -> Result<Vec<ManifestEntry>, String> {
   let url = format!(
      "https://discord.com/api/updates/distributions/phoenix/manifests/latest?channel={channel}&platform={PLATFORM}&arch={ARCH}"
   );
   let body = fetch::get(&url).map_err(|err| err.to_string())?;
   parse_manifest_entries(channel, &body)
}

fn parse_manifest_entries(channel: &str, body: &[u8]) -> Result<Vec<ManifestEntry>, String> {
   let manifest =
      serde_json::from_slice::<ManifestResponse>(body).map_err(|err| err.to_string())?;
   let version = join_version(&manifest.full.host_version)
      .ok_or_else(|| "manifest has an empty host_version".to_owned())?;
   if !allowed_url(&manifest.full.url) {
      return Err("manifest listed an unexpected package URL".to_owned());
   }
   let mut entries = vec![ManifestEntry {
      label: format!("{channel} {version} (latest)"),
      channel: channel.to_owned(),
      version,
      url: manifest.full.url,
      sha256: Some(manifest.full.package_sha256),
      size: None,
      pinned: false,
   }];
   for delta in manifest.deltas {
      let Some(delta_version) = join_version(&delta.host_version) else {
         continue;
      };
      if entries
         .iter()
         .any(|entry| entry.channel == channel && entry.version == delta_version)
      {
         continue;
      }
      entries.push(ManifestEntry {
         label:   format!("{channel} {delta_version} (manifest delta)"),
         channel: channel.to_owned(),
         url:     distro_url(channel, &delta_version),
         version: delta_version,
         sha256:  None,
         size:    None,
         pinned:  false,
      });
   }
   Ok(entries)
}

fn fetch_pinned_entry() -> Result<Option<ManifestEntry>, String> {
   let Some(distro) = discord_pins::fetch()?.pin else {
      return Ok(None);
   };
   Ok(Some(ManifestEntry {
      label:   format!("Pinned {} (Kittycord supported)", distro.version),
      channel: "pinned".to_owned(),
      version: distro.version,
      url:     distro.url,
      sha256:  Some(distro.sha256),
      size:    Some(distro.size),
      pinned:  true,
   }))
}

/// Parses a custom developer spec like `canary 2.0.100809`, `dev/2.0.1`, or
/// `2.0.100805` (defaults to `development`). Reuses any known manifest's hash
/// and size when the target matches.
pub fn parse_custom_manifest(
   input: &str,
   known: &[ManifestEntry],
) -> Result<ManifestEntry, String> {
   let trimmed = input.trim();
   if trimmed.is_empty() {
      return Err("Enter '<channel> <version>', e.g. 'canary 2.0.100809'.".to_owned());
   }
   let (raw_channel, raw_version) = if let Some((ch, ver)) = trimmed
      .split_once(|c: char| c.is_whitespace() || c == '/' || c == ':')
   {
      (Some(ch.trim()), ver.trim())
   } else {
      (None, trimmed)
   };
   let channel = match raw_channel.map(str::to_ascii_lowercase).as_deref() {
      None | Some("dev" | "development") => "development",
      Some("canary") => "canary",
      Some("ptb") => "ptb",
      Some("stable") => "stable",
      Some(other) => {
         return Err(format!(
            "Unknown channel '{other}'. Use canary, development, ptb, or stable."
         ));
      },
   };
   if raw_version.is_empty() || parts(raw_version).is_none_or(|nums| nums.is_empty()) {
      return Err(format!(
         "Invalid version '{raw_version}'. Use a dotted version like 2.0.100809 or 2.0.1."
      ));
   }
   let url = distro_url(channel, raw_version);
   if let Some(matched) = known
      .iter()
      .find(|entry| entry.url.eq_ignore_ascii_case(&url))
   {
      return Ok(matched.clone());
   }
   Ok(ManifestEntry {
      label:   format!("{channel} {raw_version}"),
      channel: channel.to_owned(),
      version: raw_version.to_owned(),
      url,
      sha256:  None,
      size:    None,
      pinned:  false,
   })
}

/// Downloads and stages an explicit developer-picked manifest build into the
/// launcher's `manual` slot, bypassing the downgrade guard on restart.
pub fn install_manifest(entry: ManifestEntry) {
   {
      let mut state = lock();
      if matches!(
         *state,
         State::Checking | State::Downloading { .. } | State::Unpacking(_)
      ) {
         drop(state);
         phoenix_ui_desktop::toast("A Discord download is already in progress.");
         return;
      }
      *state = State::Checking;
   }
   CANCEL.store(false, Ordering::Relaxed);
   phoenix_runtime::refresh_settings();
   thread::spawn(move || {
      let result = (|| -> Result<String, String> {
         if !allowed_url(&entry.url) {
            return Err("Discord package URL is outside Discord's distro host".to_owned());
         }
         let size = match entry.size {
            Some(size) => size,
            None => head_size(&entry.url, &entry.label)?,
         };
         let distro = Distro {
            version: entry.version,
            label:   entry.label,
            url:     entry.url,
            sha256:  entry.sha256,
            size,
            manual:  true,
            switch:  None,
         };
         set(State::Downloading {
            distro:  distro.clone(),
            done:    0,
            started: Instant::now(),
         });
         stage(&distro)?;
         Ok(distro.label)
      })();
      set(match result {
         Ok(label) => State::Ready(label),
         Err(_) if CANCEL.load(Ordering::Relaxed) => {
            pinned().unwrap_or_else(State::Failed)
         },
         Err(err) => {
            log::warn!("discord manifest install: {err}");
            State::Failed(err)
         },
      });
   });
}

fn head_size(url: &str, label: &str) -> Result<u64, String> {
   let response = fetch::send(&fetch::Request {
      url:              url.to_owned(),
      method:           "HEAD".to_owned(),
      headers:          Vec::new(),
      body:             None,
      follow_redirects: true,
   })
   .map_err(|err| format!("Checking {label}: {err}"))?;
   if !(200..300).contains(&response.status) {
      return Err(format!(
         "{label} is not available on Discord's servers (HTTP {})",
         response.status
      ));
   }
   let len = response
      .headers
      .iter()
      .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
      .and_then(|(_, value)| value.trim().parse::<u64>().ok())
      .ok_or_else(|| format!("Discord did not report a package size for {label}"))?;
   if len == 0 || len > MAX_SIZE {
      return Err(format!("Discord reported an invalid package size ({len} bytes)"));
   }
   Ok(len)
}

fn distro_url(channel: &str, version: &str) -> String {
   format!(
      "https://{channel}.dl2.discordapp.net/distro/phoenix/{channel}/{PLATFORM}/{ARCH}/{version}/full.distro"
   )
}

fn join_version(nums: &[u32]) -> Option<String> {
   if nums.is_empty() {
      return None;
   }
   Some(
      nums
         .iter()
         .map(u32::to_string)
         .collect::<Vec<_>>()
         .join("."),
   )
}

fn allowed_url(url: &str) -> bool {
   // A test server `discord.json` was taken from serves its packages too.
   if let Some(origin) = discord_pins::local_origin()
      && let Some(path) = url.strip_prefix(&origin)
   {
      return path.starts_with("/distro/phoenix/");
   }
   let Some(rest) = url.strip_prefix("https://") else {
      return false;
   };
   let Some((host, path)) = rest.split_once('/') else {
      return false;
   };
   host.ends_with(".dl2.discordapp.net") && path.starts_with("distro/phoenix/")
}

pub fn cancel() {
   CANCEL.store(true, Ordering::Relaxed);
}

/// Restarts Discord through the launcher, which installs the staged build
/// while Discord is closed.
pub fn restart() {
   // An older launcher would start Discord without installing it.
   crate::recovery::refresh_launcher();
   if let Err(err) = crate::recovery::restart() {
      phoenix_ui_desktop::toast(&format!("Couldn't restart Discord: {err}"));
   }
}

/// Whether this Discord runs from a build of a Stable, PTB or Canary install,
/// which the launcher starts but leaves to Discord's updater.
#[cfg(windows)]
#[must_use]
pub fn channel_install() -> bool {
   std::env::current_exe()
      .is_ok_and(|exe| exe.parent().and_then(crate::channel::data_dir).is_some())
}

/// Where the launcher looks for staged builds.
#[cfg(windows)]
fn staging() -> Result<PathBuf, String> {
   if channel_install() {
      return Err("Discord's own updater picks this install's builds".to_owned());
   }
   std::env::var_os("LOCALAPPDATA")
      .filter(|dir| !dir.is_empty())
      .map(|dir| PathBuf::from(dir).join("Kittycord").join("phoenix").join("discord"))
      .ok_or_else(|| "LOCALAPPDATA is unset".to_owned())
}

/// Beside the folder `scripts/install-discord.sh` made, on its filesystem, so
/// the launcher's swap is two renames.
#[cfg(target_os = "linux")]
fn staging() -> Result<PathBuf, String> {
   let root = managed_root()
      .ok_or("Kittycord can only update a Discord installed with install-discord.sh")?;
   let mut dir = root.into_os_string();
   dir.push(".update");
   Ok(PathBuf::from(dir))
}

/// The folder `scripts/install-discord.sh` installed this Discord in, found by
/// its marker above the running executable.
#[cfg(target_os = "linux")]
#[must_use]
pub fn managed_root() -> Option<PathBuf> {
   let exe = std::env::current_exe().ok()?;
   exe.ancestors()
      .skip(1)
      .take(3)
      .find(|dir| dir.join(STAMP).is_file())
      .map(Path::to_path_buf)
}

/// The version in the managed folder's marker.
#[cfg(target_os = "linux")]
#[must_use]
pub fn managed_version() -> Option<String> {
   let text = fs::read_to_string(managed_root()?.join(STAMP)).ok()?;
   Some(text.trim().to_owned()).filter(|version| !version.is_empty())
}

fn stage(distro: &Distro) -> Result<(), String> {
   if !allowed_url(&distro.url) || distro.size == 0 || distro.size > MAX_SIZE {
      return Err("Discord package URL or size is invalid".to_owned());
   }
   // Another OS's package unpacks fine and would replace this Discord with
   // files it can't run.
   if !distro.url.contains(&format!("/{PLATFORM}/{ARCH}/")) {
      return Err(format!("{} isn't a build for this computer", distro.label));
   }
   let dir = staging()?;
   fs::create_dir_all(&dir).map_err(|err| format!("{}: {err}", dir.display()))?;
   let stem = if distro.manual {
      MANUAL
   } else {
      distro.version.as_str()
   };
   let package = dir.join(format!("{stem}.distro"));
   let partial = dir.join(format!("{stem}.partial"));
   let ready = dir.join(stem);
   let label_file = dir.join(MANUAL_LABEL);
   // Interrupted runs now, older staged builds only once this one is ready,
   // so a canceled download keeps the build staged before it.
   let clear = |keep: &dyn Fn(&Path) -> bool| {
      for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
         let path = entry.path();
         if !keep(&path) {
            let _ = fs::remove_dir_all(&path).or_else(|_| fs::remove_file(&path));
         }
      }
   };
   clear(&|path| {
      (path.is_dir() && path.extension().is_none_or(|ext| ext != "partial")) || path == label_file
   });
   let staged = (|| {
      fetch_package(distro, &package)?;
      set(State::Unpacking(distro.clone()));
      unpack(&package, &partial)?;
      // The launcher only swaps in a folder carrying the marker, and
      // install-discord.sh reads the version from it.
      #[cfg(target_os = "linux")]
      fs::write(partial.join(STAMP), format!("{}\n", distro.version))
         .map_err(|err| err.to_string())?;
      let _ = fs::remove_dir_all(&ready);
      fs::rename(&partial, &ready).map_err(|err| err.to_string())
   })();
   let _ = fs::remove_file(&package);
   if staged.is_err() {
      let _ = fs::remove_dir_all(&partial);
   } else if distro.manual {
      let _ = fs::write(&label_file, &distro.label);
      clear(&|path| path == ready || path == label_file);
   } else {
      clear(&|path| path == ready);
   }
   staged
}

/// Downloads the package to `to` in ranges, each within one response's
/// limit, and checks it against the expected hash when one is known.
fn fetch_package(distro: &Distro, to: &Path) -> Result<(), String> {
   let mut file = BufWriter::new(File::create(to).map_err(|err| err.to_string())?);
   let mut hash = Sha256::new();
   let mut done = 0;
   let started = Instant::now();
   while done < distro.size {
      if CANCEL.load(Ordering::Relaxed) {
         return Err("canceled".to_owned());
      }
      let range = format!("bytes={done}-{}", (done + CHUNK).min(distro.size) - 1);
      let mut tries = 1..=RETRIES;
      let chunk = loop {
         match fetch::get_with(&distro.url, vec![("Range".to_owned(), range.clone())]) {
            Err(fetch::FetchError::Platform { message, .. }) if tries.next().is_some() => {
               log::warn!("discord update: at {done}: {message}, retrying");
               thread::sleep(RETRY_WAIT);
            },
            result => break result,
         }
      }
      .map_err(|err| format!("Discord's package didn't download: {err}"))?;
      let len = chunk.len() as u64;
      if len == 0 || done + len > distro.size {
         return Err(format!("Discord's server sent {len} bytes at {done}"));
      }
      hash.update(&chunk);
      file.write_all(&chunk).map_err(|err| err.to_string())?;
      done += len;
      set(State::Downloading {
         distro: distro.clone(),
         done,
         started,
      });
   }
   file.flush().map_err(|err| err.to_string())?;
   if let Some(expected) = &distro.sha256
      && !hex(&hash.finalize()).eq_ignore_ascii_case(expected)
   {
      return Err("Discord's package doesn't match the expected SHA-256 hash".to_owned());
   }
   Ok(())
}

/// Unpacks the `files/` of a package, a brotli-compressed tar, into `to`.
fn unpack(package: &Path, to: &Path) -> Result<(), String> {
   let file = File::open(package).map_err(|err| err.to_string())?;
   let reader = brotli_decompressor::Decompressor::new(BufReader::new(file), 1 << 16);
   let mut archive = tar::Archive::new(reader);
   let unpacked = (|| -> std::io::Result<()> {
      for entry in archive.entries()? {
         let mut entry = entry?;
         if !entry.header().entry_type().is_file() {
            continue;
         }
         let path = entry.path()?.into_owned();
         let Ok(rel) = path.strip_prefix("files") else {
            continue;
         };
         if rel.as_os_str().is_empty()
            || !rel
               .components()
               .all(|part| matches!(part, Component::Normal(_)))
         {
            continue;
         }
         let dest = to.join(rel);
         if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
         }
         entry.unpack(&dest)?;
      }
      Ok(())
   })();
   unpacked.map_err(|err| format!("unpacking Discord's package: {err}"))
}

fn hex(bytes: &[u8]) -> String {
   bytes.iter().fold(String::new(), |mut out, byte| {
      let _ = write!(out, "{byte:02x}");
      out
   })
}

/// The row's line, and the fraction downloaded while it downloads.
#[must_use]
pub fn describe(state: &State) -> (String, Option<f32>) {
   let installed = crate::discord_version::installed();
   let summary = discord_pins::last()
      .unwrap_or_default()
      .summary(installed.as_deref());
   let installed = installed.unwrap_or_else(|| "?".to_owned());
   match state {
      State::Unchecked | State::Checking => {
         (
            "Checking for the Discord build Kittycord supports...".to_owned(),
            None,
         )
      },
      State::Current if summary.is_empty() => (format!("Discord {installed} is up to date."), None),
      State::Current => (summary, None),
      #[cfg(target_os = "linux")]
      State::Unmanaged => {
         (
            format!(
               "{summary} Kittycord updates Discord when it was installed with `curl -fsSL \
                https://github.com/KittyCord-Production/Kittycord/releases/download/phoenix-beta/install-discord.sh | sh`. An AppImage \
                can't be updated in place."
            )
            .trim_start()
            .to_owned(),
            None,
         )
      },
      #[cfg(windows)]
      State::ChannelInstall => {
         (
            format!(
               "{summary} Discord's own updater picks this install's builds, so Kittycord can't \
                keep it on one it has tested."
            )
               .trim_start()
               .to_owned(),
            None,
         )
      },
      State::Available(distro) => {
         (
            format!(
               "{summary} Discord {} is a {:.0} MB download.",
               distro.version,
               mb(distro.size)
            )
            .trim_start()
            .to_owned(),
            None,
         )
      },
      State::Downloading {
         distro,
         done,
         started,
      } => {
         let secs = started.elapsed().as_secs_f64().max(0.1);
         #[expect(clippy::cast_possible_truncation, reason = "a fraction in 0..=1")]
         let fraction = (mb(*done) / mb(distro.size).max(f64::EPSILON)) as f32;
         (
            format!(
               "Downloading {}: {:.1} of {:.1} MB ({:.1} MB/s)",
               distro.label,
               mb(*done),
               mb(distro.size),
               mb(*done) / secs
            ),
            Some(fraction),
         )
      },
      State::Unpacking(distro) => {
         (
            format!("Checked. Unpacking {}...", distro.label),
            Some(1.0),
         )
      },
      State::Ready(label) => {
         (
            format!("{label} is downloaded. Restart Discord to install it."),
            None,
         )
      },
      State::Failed(err) => (format!("Discord update failed: {err}"), None),
   }
}

/// `bytes` in MB, for showing.
#[must_use]
pub fn mb(bytes: u64) -> f64 {
   #[expect(
      clippy::cast_precision_loss,
      reason = "a few hundred MB, shown rounded"
   )]
   let bytes = bytes as f64;
   bytes / 1_048_576.0
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn orders_versions() {
      assert!(parts("0.1.0.2383") < parts("0.1.0.2498"));
      assert_eq!(parts("0.1.0.2498.partial"), None);
   }

   #[test]
   fn parses_manifest_and_deduplicates_deltas() {
      let json = br#"{
         "full": {
            "host_version": [2, 0, 100805],
            "package_sha256": "abc123",
            "url": "https://development.dl2.discordapp.net/distro/phoenix/development/win/x64/2.0.100805/full.distro"
         },
         "deltas": [
            { "host_version": [2, 0, 100805] },
            { "host_version": [2, 0, 100789] }
         ]
      }"#;
      let entries = parse_manifest_entries("development", json).unwrap();
      assert_eq!(entries.len(), 2);
      assert_eq!(entries[0].version, "2.0.100805");
      assert_eq!(entries[0].sha256.as_deref(), Some("abc123"));
      assert_eq!(entries[1].version, "2.0.100789");
      assert_eq!(entries[1].sha256, None);
      assert!(allowed_url(&entries[1].url));
   }

   #[test]
   fn parses_custom_manifest_specs_and_reuses_known_hash() {
      let known = vec![ManifestEntry {
         label:   "canary 2.0.100809 (latest)".to_owned(),
         channel: "canary".to_owned(),
         version: "2.0.100809".to_owned(),
         url:     distro_url("canary", "2.0.100809"),
         sha256:  Some("deadbeef".to_owned()),
         size:    Some(123),
         pinned:  false,
      }];
      let matched = parse_custom_manifest("canary 2.0.100809", &known).unwrap();
      assert_eq!(matched.sha256.as_deref(), Some("deadbeef"));
      assert_eq!(matched.size, Some(123));

      let dev = parse_custom_manifest("dev/2.0.1", &known).unwrap();
      assert_eq!(dev.channel, "development");
      assert_eq!(dev.version, "2.0.1");
      assert_eq!(dev.url, distro_url("development", "2.0.1"));

      let bare = parse_custom_manifest("2.0.100789", &known).unwrap();
      assert_eq!(bare.channel, "development");
      assert_eq!(bare.version, "2.0.100789");

      assert!(parse_custom_manifest("canary ../2.0.1", &known).is_err());
      assert!(parse_custom_manifest("beta 2.0.1", &known).is_err());
      assert!(parse_custom_manifest("", &known).is_err());
   }

   #[test]
   fn validates_discord_distro_urls() {
      assert!(allowed_url(
         "https://canary.dl2.discordapp.net/distro/phoenix/canary/win/x64/2.0.100809/full.distro"
      ));
      assert!(!allowed_url(
         "http://canary.dl2.discordapp.net/distro/phoenix/canary/win/x64/2.0.100809/full.distro"
      ));
      assert!(!allowed_url(
         "https://example.com/distro/phoenix/canary/win/x64/2.0.100809/full.distro"
      ));
      assert!(!allowed_url("https://canary.dl2.discordapp.net/other/file"));
   }
}
