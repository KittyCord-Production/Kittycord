//! Keeps Sunbird's update channel and Discord's build together.
//!
//! Turning the Updater tab's Prerelease Channel switch on first reads
//! prerelease's `discord.json` (`discord_pins::fetch_for`). When the installed
//! Discord is older than its pin, the channel stays where it is until that
//! build is downloaded, checked and staged (`discord_update`), so the restart
//! installs Discord and the prerelease loader together: on Windows and Linux
//! Sunbird offers the download, on macOS Discord's own updater has to. Going
//! back to Stable always works and never downgrades Discord.
//!
//! A prerelease start compares the installed Discord with prerelease's pin
//! too. With updates on and a Discord Sunbird can stage, it downloads the pin
//! by itself (the launcher keeps the loader it has until then), and otherwise
//! asks once per pin in a banner that stays until closed.

use std::{
   sync::{
      Mutex,
      MutexGuard,
      PoisonError,
   },
   thread,
   time::Duration,
};

use phoenix_runtime::update::Channel;

use crate::{
   discord_pins::{
      self,
      Pin,
      Pins,
      parts,
   },
   notices::{
      self,
      Notice,
      NoticeAction,
   },
};

/// In Sunbird's home, the last prerelease pin a start asked to download.
/// Apart from `discord_prompt`'s record, so a stable offer never hides it.
const PROMPTED: &str = "discord-prerelease.prompted";
/// In Sunbird's home, the last prerelease pin a start warned was older than
/// the installed Discord.
const WARNED: &str = "discord-prerelease.warned";
const INSTALL_DISCORD: &str = "curl -fsSL https://github.com/KittyCord-Production/Kittycord/releases/download/phoenix-beta/install-discord.sh \
                               | sh -s -- --channel prerelease";
/// Discord's warning yellow.
const WARNING: u32 = 0xFFF0_B232;
/// How long a start's banner waits for the overlay hook.
const BANNER_WAIT: Duration = Duration::from_secs(60);

/// How this Discord gets the build a channel needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Updater {
   /// Sunbird downloads and stages it for the launcher (Windows, and Linux
   /// in a folder `scripts/install-discord.sh` made).
   Sunbird,
   /// Linux outside such a folder, like an `AppImage`, which can't be
   /// replaced in place.
   #[cfg_attr(
      not(any(windows, target_os = "linux", test)),
      expect(dead_code, reason = "only Windows and Linux stage Discord builds")
   )]
   Unmanaged,
   /// Discord's own updater (macOS, and Windows channel installs).
   #[cfg_attr(
      not(any(target_os = "macos", windows, test)),
      expect(dead_code, reason = "Linux never leaves Discord to its own updater")
   )]
   Discord,
}

/// What turning the switch to a channel does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
   /// Switch on the next start.
   Switch,
   /// Switch, though the channel is tested with an older Discord than the
   /// installed one, which is never downgraded.
   SwitchUntested { pin: String },
   /// Switch: the channel's build is staged already, and the restart
   /// installs it.
   SwitchStaged { pin: String },
   /// Download the channel's build first, and switch once it is staged.
   Download(Pin),
   /// Stay, saying why.
   Refuse(String),
}

/// Whether to switch to `target` with `installed` Discord, given `target`'s
/// pins. Stable is the way back from a prerelease that misbehaves, so it is
/// never refused, even offline.
pub fn decide(
   target: Channel,
   installed: Option<&str>,
   pins: Result<&Pins, &str>,
   updater: Updater,
   staged: impl Fn(&str) -> bool,
) -> Verdict {
   let label = target.label();
   let pins = match (target, pins) {
      (Channel::Stable, Err(_)) => return Verdict::Switch,
      (Channel::Prerelease, Err(err)) => {
         return Verdict::Refuse(format!(
            "Couldn't check which Discord build {label} needs ({err}). Kittycord stays on Stable; \
             try again when you're online."
         ));
      },
      (_, Ok(pins)) => pins,
   };
   let Some(pin) = &pins.pin else {
      return Verdict::Switch;
   };
   let Some(pinned) = parts(&pin.version) else {
      return match target {
         Channel::Stable => Verdict::Switch,
         Channel::Prerelease => {
            Verdict::Refuse(format!("{label}'s discord.json has no valid Discord version."))
         },
      };
   };
   let installed_parts = installed.and_then(parts);
   if target == Channel::Stable {
      return match installed_parts {
         Some(installed) if installed > pinned => {
            Verdict::SwitchUntested {
               pin: pin.version.clone(),
            }
         },
         _ => Verdict::Switch,
      };
   }
   let Some(installed_parts) = installed_parts else {
      return Verdict::Refuse(format!(
         "Kittycord can't read which Discord build is installed, so it can't check it against \
          Discord {}, which {label} needs.",
         pin.version
      ));
   };
   if installed_parts >= pinned {
      return Verdict::Switch;
   }
   if updater == Updater::Sunbird && staged(&pin.version) {
      return Verdict::SwitchStaged {
         pin: pin.version.clone(),
      };
   }
   match updater {
      Updater::Sunbird => Verdict::Download(pin.clone()),
      Updater::Unmanaged | Updater::Discord => {
         Verdict::Refuse(update_first(updater, &pin.version))
      },
   }
}

/// Why a Discord Sunbird can't download has to be updated by hand first.
fn update_first(updater: Updater, version: &str) -> String {
   match updater {
      Updater::Unmanaged => {
         format!(
            "Prerelease needs Discord {version}, and Kittycord can only update a Discord that \
             install-discord.sh installed. Update this one to {version} first, or install it \
             with `{INSTALL_DISCORD}`."
         )
      },
      Updater::Discord | Updater::Sunbird => {
         format!(
            "Prerelease needs Discord {version}. Update Discord to {version} or newer first \
             (Discord's own updater does), then turn this on again."
         )
      },
   }
}

#[cfg(any(windows, target_os = "linux"))]
fn updater() -> Updater {
   #[cfg(windows)]
   if crate::discord_update::channel_install() {
      return Updater::Discord;
   }
   if crate::discord_update::can_download() {
      Updater::Sunbird
   } else {
      Updater::Unmanaged
   }
}

#[cfg(not(any(windows, target_os = "linux")))]
const fn updater() -> Updater {
   Updater::Discord
}

#[cfg(any(windows, target_os = "linux"))]
fn is_staged(version: &str) -> bool {
   crate::discord_update::is_staged(version)
}

#[cfg(not(any(windows, target_os = "linux")))]
const fn is_staged(_version: &str) -> bool {
   false
}

/// Removes a staged build the channel switched away from needed.
#[cfg(any(windows, target_os = "linux"))]
fn discard_staged() {
   crate::discord_update::discard_staged();
}

#[cfg(not(any(windows, target_os = "linux")))]
const fn discard_staged() {}

/// Where the switch is, for the Updater tab.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Gate {
   #[default]
   Idle,
   /// Reading prerelease's pins.
   Checking,
   /// Prerelease needs this build: Download or Cancel.
   Offer(Pin),
   /// Downloading it, as `discord_update`'s state shows.
   #[cfg_attr(
      not(any(windows, target_os = "linux")),
      expect(dead_code, reason = "only Windows and Linux stage Discord builds")
   )]
   Staging(Pin),
   /// The switch didn't happen, and why.
   Refused(String),
   /// The switch happened, with this to know about it.
   Note(String),
}

impl Gate {
   /// Whether a switch to prerelease is waiting on the user or a download.
   #[must_use]
   pub const fn pending(&self) -> bool {
      matches!(self, Self::Checking | Self::Offer(_) | Self::Staging(_))
   }
}

/// The gate and a count bumped on every change from the user, so a check
/// that finishes after a cancel is dropped.
static GATE: Mutex<(u64, Gate)> = Mutex::new((0, Gate::Idle));

fn lock() -> MutexGuard<'static, (u64, Gate)> {
   GATE.lock().unwrap_or_else(PoisonError::into_inner)
}

#[must_use]
pub fn gate() -> Gate {
   lock().1.clone()
}

/// Starts a new step, which outdates any check still running.
fn start(gate: Gate) -> u64 {
   let generation = {
      let mut state = lock();
      state.0 += 1;
      state.1 = gate;
      state.0
   };
   phoenix_runtime::refresh_settings();
   generation
}

/// Moves `generation`'s step on, unless the user started another since.
fn advance(generation: u64, gate: Gate) -> bool {
   {
      let mut state = lock();
      if state.0 != generation {
         return false;
      }
      state.1 = gate;
   }
   phoenix_runtime::refresh_settings();
   true
}

/// The switch was turned to `target`.
pub fn request(target: Channel) {
   let chosen = crate::config::load().channel;
   if target == Channel::Stable {
      if gate().pending() {
         cancel();
         return;
      }
      if chosen == Channel::Stable {
         return;
      }
      let generation = start(Gate::Idle);
      thread::spawn(move || back_to_stable(generation));
      return;
   }
   if chosen == target {
      return;
   }
   #[cfg(any(windows, target_os = "linux"))]
   if crate::discord_update::busy() {
      start(Gate::Refused(
         "A Discord download is running. Turn this on again once it's done.".to_owned(),
      ));
      return;
   }
   let generation = start(Gate::Checking);
   thread::spawn(move || {
      let pins = discord_pins::fetch_for(target);
      let installed = crate::discord_version::installed();
      let verdict = decide(
         target,
         installed.as_deref(),
         pins.as_ref().map_err(String::as_str),
         updater(),
         is_staged,
      );
      log::info!(
         "update channel: {} with Discord {}: {verdict:?}",
         target.name(),
         installed.as_deref().unwrap_or("?")
      );
      apply(generation, target, verdict);
   });
}

fn apply(generation: u64, target: Channel, verdict: Verdict) {
   if lock().0 != generation {
      return;
   }
   match verdict {
      Verdict::Switch => {
         let gate = crate::config::save_channel(target)
            .map_or_else(|err| Gate::Refused(not_saved(&err)), |()| Gate::Idle);
         advance(generation, gate);
      },
      Verdict::SwitchStaged { pin } => {
         let gate = crate::config::save_channel(target).map_or_else(
            |err| Gate::Refused(not_saved(&err)),
            |()| Gate::Note(format!("Discord {pin} is downloaded. Restart Discord to install it.")),
         );
         advance(generation, gate);
      },
      Verdict::SwitchUntested { pin } => {
         let gate = crate::config::save_channel(target).map_or_else(
            |err| Gate::Refused(not_saved(&err)),
            |()| Gate::Note(untested_stable(&pin)),
         );
         advance(generation, gate);
      },
      Verdict::Download(pin) => {
         let (title, body) = offer_text(&pin);
         if advance(generation, Gate::Offer(pin)) {
            ask_download(&title, &body);
         }
      },
      Verdict::Refuse(why) => {
         advance(generation, Gate::Refused(why));
      },
   }
}

fn not_saved(err: &str) -> String {
   format!("Couldn't save the channel: {err}")
}

fn untested_stable(pin: &str) -> String {
   let installed = crate::discord_version::installed().unwrap_or_else(|| "?".to_owned());
   format!(
      "Stable is tested with Discord {pin}, older than the installed {installed}, so some \
       features may be off until Stable catches up. Kittycord never downgrades Discord."
   )
}

/// The Updater's and the dialog's lines for a download prerelease
/// needs.
#[must_use]
pub fn offer_text(pin: &Pin) -> (String, String) {
   let installed = crate::discord_version::installed().unwrap_or_else(|| "?".to_owned());
   (
      format!("Prerelease needs Discord {} ({:.0} MB)", pin.version, pin.mb()),
      format!(
         "Discord {installed} is installed. Kittycord stays on Stable until Discord {} is \
          downloaded and checked, and the next restart installs both.",
         pin.version
      ),
   )
}

/// Asks in a dialog over the Updater tab, whose row offers the same
/// buttons once it is closed. Its bar shows the download.
#[cfg(any(windows, target_os = "linux"))]
fn ask_download(title: &str, body: &str) {
   use crate::discord_prompt::Answer;

   let title = title.to_owned();
   let body = body.to_owned();
   thread::spawn(move || {
      match crate::discord_prompt::ask(&title, &body, &["Download", "Cancel"]) {
         Answer::Pressed(0) => download(),
         Answer::Pressed(_) => cancel(),
         Answer::Closed | Answer::NotShown => {},
      }
   });
}

#[cfg(not(any(windows, target_os = "linux")))]
const fn ask_download(_title: &str, _body: &str) {}

/// Downloads the build the switch offered.
pub fn download() {
   let (generation, Gate::Offer(pin)) = ({
      let state = lock();
      (state.0, state.1.clone())
   }) else {
      return;
   };
   #[cfg(any(windows, target_os = "linux"))]
   {
      advance(generation, Gate::Staging(pin.clone()));
      let distro = crate::discord_update::Distro::pinned(pin, Some(Channel::Prerelease));
      if !crate::discord_update::download_distro(distro) {
         advance(
            generation,
            Gate::Refused("A Discord download is running. Try again once it's done.".to_owned()),
         );
      }
   }
   #[cfg(not(any(windows, target_os = "linux")))]
   let _ = (generation, pin);
}

/// Stops a switch to prerelease before it happens. A download stops at its
/// next chunk and reports back through [`staged`].
pub fn cancel() {
   match gate() {
      #[cfg(any(windows, target_os = "linux"))]
      Gate::Staging(_) => crate::discord_update::cancel(),
      Gate::Checking | Gate::Offer(_) | Gate::Refused(_) | Gate::Note(_) => {
         start(Gate::Idle);
      },
      _ => {},
   }
}

/// How the download for a switch to `channel` ended. Runs on its thread,
/// before `discord_update` shows the outcome.
#[cfg(any(windows, target_os = "linux"))]
pub fn staged(channel: Channel, version: &str, result: &Result<(), String>, canceled: bool) {
   let generation = lock().0;
   let gate = match result {
      Ok(()) => {
         match crate::config::save_channel(channel) {
            Ok(()) => {
               Gate::Note(format!(
                  "Discord {version} is downloaded. Restart Discord to install it with Kittycord {}.",
                  channel.label()
               ))
            },
            Err(err) => {
               // Installing it without the channel would put the stable
               // loader on a build it isn't tested with.
               discard_staged();
               Gate::Refused(format!("{} The download was removed.", not_saved(&err)))
            },
         }
      },
      Err(_) if canceled => Gate::Idle,
      Err(err) => {
         Gate::Refused(format!(
            "Discord {version} didn't download: {err}. Kittycord stays on Stable."
         ))
      },
   };
   advance(generation, gate);
}

/// Saves stable, then removes a build staged for prerelease and says when
/// stable's pin is older than the installed Discord.
fn back_to_stable(generation: u64) {
   if let Err(err) = crate::config::save_channel(Channel::Stable) {
      advance(generation, Gate::Refused(not_saved(&err)));
      return;
   }
   discard_staged();
   let pins = discord_pins::fetch_for(Channel::Stable);
   let installed = crate::discord_version::installed();
   let verdict = decide(
      Channel::Stable,
      installed.as_deref(),
      pins.as_ref().map_err(String::as_str),
      updater(),
      is_staged,
   );
   let gate = match verdict {
      Verdict::SwitchUntested { pin } => Gate::Note(untested_stable(&pin)),
      _ => Gate::Idle,
   };
   advance(generation, gate);
}

/// What a prerelease start finds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Startup {
   /// Discord is prerelease's pin, or there is nothing to compare.
   Current,
   /// Older than the pin, `previous` included.
   Older(Pin),
   /// Newer than the pin, or a version that doesn't read as one.
   Untested { installed: String, pin: String },
}

/// Compares `installed` with prerelease's pin.
#[must_use]
pub fn startup(installed: Option<&str>, pins: &Pins) -> Startup {
   let (Some(pin), Some(installed)) = (&pins.pin, installed) else {
      return Startup::Current;
   };
   let Some(pinned) = parts(&pin.version) else {
      return Startup::Current;
   };
   match parts(installed) {
      Some(installed) if installed == pinned => Startup::Current,
      Some(installed) if installed < pinned => Startup::Older(pin.clone()),
      _ => {
         Startup::Untested {
            installed: installed.to_owned(),
            pin:       pin.version.clone(),
         }
      },
   }
}

/// Whether this start runs or will update from prerelease.
#[must_use]
pub fn on_prerelease() -> bool {
   Channel::of_build() == Channel::Prerelease
      || phoenix_runtime::update::channel() == Channel::Prerelease
}

/// Checks the installed Discord against prerelease's pin at startup, and
/// asks or warns once per pin. Offline, it only logs. Blocks on the network.
pub fn check_on_start() {
   let pins = match discord_pins::fetch_for(Channel::Prerelease) {
      Ok(pins) => pins,
      Err(err) => {
         log::info!("prerelease discord check: {err}");
         return;
      },
   };
   // Brings the Updater tab's Discord row up to date without its own offer.
   #[cfg(any(windows, target_os = "linux"))]
   let _ = crate::discord_update::check_here();
   let installed = crate::discord_version::installed();
   match startup(installed.as_deref(), &pins) {
      Startup::Current => {},
      Startup::Older(pin) => {
         log::warn!(
            "prerelease discord check: running {}, prerelease needs {}",
            installed.as_deref().unwrap_or("?"),
            pin.version
         );
         // The launcher keeps the loader it has until this build is staged,
         // as on stable.
         if updater() == Updater::Sunbird
            && !is_staged(&pin.version)
            && crate::config::load().auto_update
         {
            download_on_start(pin);
         } else if discord_pins::once_per_pin(PROMPTED, &pin.version) {
            show(older_notice(&pin, installed.as_deref().unwrap_or("?")));
         }
      },
      Startup::Untested { installed, pin } => {
         log::warn!("prerelease discord check: running {installed}, tested with {pin}");
         if discord_pins::once_per_pin(WARNED, &pin) {
            show(untested_notice(&installed, &pin));
         }
      },
   }
}

fn sticky(title: &str, body: &str, actions: Vec<NoticeAction>) -> Notice {
   Notice {
      accent: Some(WARNING),
      duration: None,
      actions,
      ..Notice::plain("Kittycord", title, Some(body))
   }
}

/// Shows `notice` until it is closed, or as an OS notification when banners
/// can't draw on this build.
fn show(notice: Notice) {
   let (title, body) = (notice.title.clone(), notice.body.clone());
   if notices::show_when_ready(notice, BANNER_WAIT).is_none() {
      let body = format!(
         "{} Open User Settings -> Kittycord -> Updater.",
         body.unwrap_or_default()
      );
      phoenix_ui_desktop::notify(&title, Some(&body));
   }
}

fn older_notice(pin: &Pin, installed: &str) -> Notice {
   let switch_back = NoticeAction::new("Switch to Stable", false, switch_to_stable);
   let updater = updater();
   if updater == Updater::Sunbird && is_staged(&pin.version) {
      return sticky(
         &format!("Kittycord Prerelease needs Discord {}", pin.version),
         "It's downloaded. Restart Discord to install it, or switch back to Stable.",
         vec![NoticeAction::new("Restart", true, restart_for_discord), switch_back],
      );
   }
   if updater != Updater::Sunbird {
      return sticky(
         &format!("Kittycord Prerelease needs Discord {}", pin.version),
         &format!(
            "Discord {installed} is installed. {} Or switch back to Stable.",
            update_first(updater, &pin.version)
         ),
         vec![switch_back],
      );
   }
   let download = {
      let pin = pin.clone();
      NoticeAction::new("Download", true, move || download_for_start(pin.clone()))
   };
   sticky(
      &format!(
         "Kittycord Prerelease needs Discord {} ({:.0} MB)",
         pin.version,
         pin.mb()
      ),
      &format!(
         "Discord {installed} is installed, and this prerelease is tested with {}. Download \
          it, or switch back to Stable.",
         pin.version
      ),
      vec![download, switch_back],
   )
}

fn untested_notice(installed: &str, pin: &str) -> Notice {
   let failed = crate::health::snapshot().feature_failures().len();
   let patches = match failed {
      0 => String::new(),
      1 => " 1 patch is off on this Discord build.".to_owned(),
      n => format!(" {n} patches are off on this Discord build."),
   };
   sticky(
      &format!("Discord {installed} isn't tested with this prerelease"),
      &format!("Some features may be off. Kittycord Prerelease is tested with Discord {pin}.{patches}"),
      Vec::new(),
   )
}

#[cfg(any(windows, target_os = "linux"))]
fn download_for_start(pin: Pin) {
   use crate::discord_update;
   if discord_update::busy() {
      phoenix_ui_desktop::toast("A Discord download is already running.");
      return;
   }
   crate::discord_prompt::follow();
   if !discord_update::download_distro(discord_update::Distro::pinned(pin, None)) {
      phoenix_ui_desktop::toast("A Discord download is already running.");
   }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn download_for_start(_pin: Pin) {}

#[cfg(any(windows, target_os = "linux"))]
fn download_on_start(pin: Pin) {
   crate::discord_prompt::fetch(crate::discord_update::Distro::pinned(pin, None));
}

#[cfg(not(any(windows, target_os = "linux")))]
fn download_on_start(_pin: Pin) {}

#[cfg(any(windows, target_os = "linux"))]
fn restart_for_discord() {
   crate::discord_update::restart();
}

#[cfg(not(any(windows, target_os = "linux")))]
const fn restart_for_discord() {}

/// Saves stable from a start's banner, and offers the restart that puts
/// the stable loader back.
fn switch_to_stable() {
   discard_staged();
   switch_from_banner(Channel::Stable);
}

/// Saves prerelease from a banner on a Discord build prerelease is tested
/// with, and offers the restart that brings its loader.
pub fn switch_to_prerelease() {
   switch_from_banner(Channel::Prerelease);
}

fn switch_from_banner(channel: Channel) {
   if let Err(err) = crate::config::save_channel(channel) {
      phoenix_ui_desktop::toast(&not_saved(&err));
      return;
   }
   start(Gate::Idle);
   crate::settings::refresh();
   show(Notice {
      accent: None,
      ..sticky(
         &format!("Kittycord switches to {} when Discord restarts", channel.label()),
         &format!("The launcher brings the {} loader.", channel.label()),
         vec![NoticeAction::new("Restart", true, crate::restart_after_update)],
      )
   });
}

#[cfg(test)]
mod tests {
   use super::*;

   fn pins(version: &str) -> Pins {
      Pins {
         pin:       Some(Pin {
            version:  version.to_owned(),
            url:      "u".to_owned(),
            sha256:   "s".to_owned(),
            size:     230 << 20,
            previous: Some(discord_pins::Previous {
               version: "0.1.0.2498".to_owned(),
            }),
         }),
         supported: None,
      }
   }

   fn to_prerelease(installed: Option<&str>, pins: Result<&Pins, &str>, updater: Updater) -> Verdict {
      decide(Channel::Prerelease, installed, pins, updater, |_| false)
   }

   #[test]
   fn prerelease_waits_for_an_older_discord() {
      let pins = pins("2.0.100825");
      let older = to_prerelease(Some("0.1.0.2498"), Ok(&pins), Updater::Sunbird);
      assert_eq!(older, Verdict::Download(pins.pin.clone().unwrap()));
      assert_eq!(
         to_prerelease(Some("2.0.100825"), Ok(&pins), Updater::Sunbird),
         Verdict::Switch
      );
      assert_eq!(
         to_prerelease(Some("2.0.100900"), Ok(&pins), Updater::Sunbird),
         Verdict::Switch
      );
      // Staged by an earlier switch or the Updater row: the restart installs it.
      assert_eq!(
         decide(
            Channel::Prerelease,
            Some("0.1.0.2498"),
            Ok(&pins),
            Updater::Sunbird,
            |version| version == "2.0.100825"
         ),
         Verdict::SwitchStaged {
            pin: "2.0.100825".to_owned(),
         }
      );
   }

   #[test]
   fn prerelease_refuses_what_it_cant_check_or_download() {
      let pins = pins("2.0.100825");
      assert!(matches!(
         to_prerelease(Some("0.1.0.2498"), Err("HTTP 404"), Updater::Sunbird),
         Verdict::Refuse(why) if why.contains("HTTP 404")
      ));
      assert!(matches!(
         to_prerelease(Some("0.1.0.2498"), Ok(&pins), Updater::Discord),
         Verdict::Refuse(why) if why.contains("Update Discord to 2.0.100825")
      ));
      assert!(matches!(
         to_prerelease(Some("0.1.0.2498"), Ok(&pins), Updater::Unmanaged),
         Verdict::Refuse(why) if why.contains("--channel prerelease")
      ));
      // macOS that is already current switches.
      assert_eq!(
         to_prerelease(Some("2.0.100825"), Ok(&pins), Updater::Discord),
         Verdict::Switch
      );
      assert!(matches!(
         to_prerelease(None, Ok(&pins), Updater::Sunbird),
         Verdict::Refuse(_)
      ));
      assert!(matches!(
         to_prerelease(Some("0.1.0.2498"), Ok(&self::pins("2.0.x")), Updater::Sunbird),
         Verdict::Refuse(_)
      ));
      // Nothing pinned for this OS: nothing to wait for.
      assert_eq!(
         to_prerelease(Some("0.1.0.2498"), Ok(&Pins::default()), Updater::Sunbird),
         Verdict::Switch
      );
   }

   #[test]
   fn stable_never_refuses_or_downgrades() {
      let pins = pins("0.1.0.2498");
      let to_stable = |installed, pins, updater| {
         decide(Channel::Stable, installed, pins, updater, |_| false)
      };
      assert_eq!(
         to_stable(Some("2.0.100825"), Ok(&pins), Updater::Sunbird),
         Verdict::SwitchUntested {
            pin: "0.1.0.2498".to_owned(),
         }
      );
      assert_eq!(
         to_stable(Some("0.1.0.2498"), Ok(&pins), Updater::Discord),
         Verdict::Switch
      );
      // Older than stable's pin: the Updater row offers it after the restart.
      assert_eq!(
         to_stable(Some("0.1.0.2383"), Ok(&pins), Updater::Sunbird),
         Verdict::Switch
      );
      assert_eq!(
         to_stable(Some("2.0.100825"), Err("offline"), Updater::Sunbird),
         Verdict::Switch
      );
      assert_eq!(to_stable(None, Ok(&pins), Updater::Unmanaged), Verdict::Switch);
   }

   #[test]
   fn prerelease_start_compares_with_the_pin() {
      let pins = pins("2.0.100825");
      assert_eq!(startup(Some("2.0.100825"), &pins), Startup::Current);
      // `previous` is older than the pin too.
      assert_eq!(
         startup(Some("0.1.0.2498"), &pins),
         Startup::Older(pins.pin.clone().unwrap())
      );
      assert_eq!(
         startup(Some("2.0.100900"), &pins),
         Startup::Untested {
            installed: "2.0.100900".to_owned(),
            pin:       "2.0.100825".to_owned(),
         }
      );
      assert!(matches!(
         startup(Some("2.0.x"), &pins),
         Startup::Untested { .. }
      ));
      assert_eq!(startup(None, &pins), Startup::Current);
      assert_eq!(startup(Some("0.1.0.2498"), &Pins::default()), Startup::Current);
   }
}
