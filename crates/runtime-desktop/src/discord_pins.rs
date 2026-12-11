//! `web/discord.json`'s pin for this OS (`distros["<os>-<arch>"]`): the
//! Discord build this Sunbird release is tested with, and `previous`, the
//! build that pin replaced. The check workflow runs `sigscan check` on both,
//! so on any other build some features may be off. Each update channel's
//! build publishes its own copy beside its `version.json`
//! ([`phoenix_runtime::update::discord_builds`]).

use std::{
   collections::HashMap,
   sync::{
      Mutex,
      PoisonError,
   },
};

use phoenix_runtime::update::Channel;

/// This OS's key in `distros`.
pub const KEY: &str = match (
   cfg!(windows),
   cfg!(target_os = "macos"),
   cfg!(target_arch = "aarch64"),
) {
   (true, _, true) => "windows-aarch64",
   (true, _, false) => "windows-x86_64",
   (false, true, true) => "macos-aarch64",
   (false, true, false) => "macos-x86_64",
   (false, false, true) => "linux-aarch64",
   (false, false, false) => "linux-x86_64",
};
/// The key `desktop` lists this OS's build under, which older runtimes read.
const OS: &str = if cfg!(windows) {
   "windows"
} else if cfg!(target_os = "macos") {
   "macos"
} else {
   "linux"
};
/// This Sunbird's release.
pub const SUNBIRD: &str = env!("CARGO_PKG_VERSION");
/// Points the pins at a server on this machine for testing, as `SUNBIRD_SITE`
/// does for the launchers. A `{channel}` in it is replaced by the channel's
/// name, so a test can serve each channel its own pins; without one, every
/// channel reads the same file.
const LOCAL_BUILDS: &str = "SUNBIRD_DISCORD_BUILDS";

#[derive(serde::Deserialize)]
struct Builds {
   #[serde(default)]
   desktop: HashMap<String, String>,
   #[serde(default)]
   distros: HashMap<String, Pin>,
}

/// A Discord package from Discord's updater.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Pin {
   pub version:  String,
   pub url:      String,
   pub sha256:   String,
   pub size:     u64,
   /// The build this pin replaced, still tested.
   #[serde(default)]
   pub previous: Option<Previous>,
}

impl Pin {
   /// The package's size in MB, for showing.
   #[must_use]
   pub fn mb(&self) -> f64 {
      #[expect(
         clippy::cast_precision_loss,
         reason = "a few hundred MB, shown rounded"
      )]
      let bytes = self.size as f64;
      bytes / 1_048_576.0
   }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Previous {
   pub version: String,
}

/// This OS's pin, and the older `desktop` entry for it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pins {
   pub pin:       Option<Pin>,
   pub supported: Option<String>,
}

impl Pins {
   pub fn parse(body: &[u8]) -> Result<Self, String> {
      let mut builds =
         serde_json::from_slice::<Builds>(body).map_err(|err| format!("discord.json: {err}"))?;
      Ok(Self {
         pin:       builds.distros.remove(KEY),
         supported: builds.desktop.remove(OS),
      })
   }

   /// The builds this Sunbird is tested with, newest first.
   pub fn tested(&self) -> Vec<&str> {
      let mut tested = Vec::new();
      if let Some(pin) = &self.pin {
         tested.push(pin.version.as_str());
         tested.extend(
            pin.previous
               .as_ref()
               .map(|previous| previous.version.as_str()),
         );
      }
      tested.extend(self.supported.as_deref());
      let mut seen = Vec::new();
      tested.retain(|version| {
         let fresh = !seen.contains(version);
         seen.push(version);
         fresh
      });
      tested
   }

   pub fn is_tested(&self, installed: &str) -> bool {
      let installed = parts(installed);
      installed.is_some()
         && self
            .tested()
            .into_iter()
            .any(|version| parts(version) == installed)
   }

   /// The Updater tab's line on `installed` and the builds Sunbird is tested
   /// with, empty when `discord.json` pins nothing for this OS.
   pub fn summary(&self, installed: Option<&str>) -> String {
      let tested = self.tested();
      let Some((first, rest)) = tested.split_first() else {
         return installed.map_or_else(String::new, |installed| {
            format!("Discord {installed} is installed.")
         });
      };
      let list = if rest.is_empty() {
         (*first).to_owned()
      } else {
         format!("{first} and {}", rest.join(" and "))
      };
      match installed {
         Some(installed) if self.is_tested(installed) => {
            format!("Discord {installed} is installed, a build Kittycord {SUNBIRD} is tested with.")
         },
         Some(installed) => {
            let kept = phoenix_runtime::update::kept_loader().map_or_else(String::new, |kept| {
               format!(" Kittycord runs its {} loader on it.", kept.release)
            });
            format!(
               "Discord {installed} is installed. Kittycord {SUNBIRD} is tested with {list}, so \
                some features may be off.{kept}"
            )
         },
         None => format!("Kittycord {SUNBIRD} is tested with Discord {list}."),
      }
   }
}

static LAST: Mutex<Option<Pins>> = Mutex::new(None);

/// Reads the running channel's `discord.json`, a few hundred bytes. Blocks on
/// the network.
pub fn fetch() -> Result<Pins, String> {
   let pins = fetch_for(phoenix_runtime::update::channel())?;
   *LAST.lock().unwrap_or_else(PoisonError::into_inner) = Some(pins.clone());
   Ok(pins)
}

/// Reads `channel`'s `discord.json`, which [`last`] doesn't keep. Blocks on
/// the network.
pub fn fetch_for(channel: Channel) -> Result<Pins, String> {
   let body = match local_origin() {
      Some(_) => {
         let url = std::env::var(LOCAL_BUILDS).unwrap_or_default();
         phoenix_runtime::fetch::get(&local_url(&url, channel))
      },
      None => phoenix_runtime::update::discord_builds_of(channel),
   }
   .map_err(|err| err.to_string())?;
   Pins::parse(&body)
}

/// What a [`LOCAL_BUILDS`] URL has in place of the channel's name.
const CHANNEL_SLOT: &str = "{channel}";

/// A [`LOCAL_BUILDS`] URL for `channel`.
fn local_url(url: &str, channel: Channel) -> String {
   url.replace(CHANNEL_SLOT, channel.name())
}

/// Whether to offer `pinned` to someone last offered `last`: the first time,
/// and after that only for a newer pin, so neither a restart nor a pin that
/// went back asks again.
#[must_use]
pub fn should_prompt(last: Option<&str>, pinned: &str) -> bool {
   let Some(pinned) = parts(pinned) else {
      return false;
   };
   last.and_then(parts).is_none_or(|last| pinned > last)
}

/// True once per pinned build for `record`, a file in Sunbird's home holding
/// the last pin shown. It is written first, so a failure past this never
/// asks on every start.
pub fn once_per_pin(record: &str, pinned: &str) -> bool {
   let Some(path) = phoenix_runtime::state().map(|state| state.home.join(record)) else {
      return false;
   };
   let last = std::fs::read_to_string(&path).ok();
   if !should_prompt(last.as_deref().map(str::trim), pinned) {
      return false;
   }
   if let Err(err) = std::fs::write(&path, pinned) {
      log::warn!("discord pins: {}: {err}", path.display());
      return false;
   }
   true
}

/// The pins from the last [`fetch`].
pub fn last() -> Option<Pins> {
   LAST.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// The origin of a [`LOCAL_BUILDS`] server on this machine, whose packages
/// the download also takes.
pub fn local_origin() -> Option<String> {
   origin_of(&std::env::var(LOCAL_BUILDS).ok()?)
}

/// `url`'s origin when it is plain http on this machine with a port.
fn origin_of(url: &str) -> Option<String> {
   let (origin, rest) = ["http://127.0.0.1:", "http://localhost:"]
      .into_iter()
      .find_map(|origin| Some((origin, url.strip_prefix(origin)?)))?;
   let port = rest.split('/').next()?;
   (!port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()))
      .then(|| format!("{origin}{port}"))
}

/// A dotted version's numbers, `None` when it is not one.
pub fn parts(version: &str) -> Option<Vec<u32>> {
   version.split('.').map(|part| part.parse().ok()).collect()
}

#[cfg(test)]
mod tests {
   use super::*;

   fn pins(previous: Option<&str>) -> Pins {
      Pins {
         pin:       Some(Pin {
            version:  "2.0.100825".to_owned(),
            url:      String::new(),
            sha256:   String::new(),
            size:     230 << 20,
            previous: previous.map(|version| {
               Previous {
                  version: version.to_owned(),
               }
            }),
         }),
         supported: Some("2.0.100825".to_owned()),
      }
   }

   #[test]
   fn reads_this_platforms_pin_and_previous() {
      let body = format!(
         r#"{{
            "desktop": {{ "{OS}": "2.0.100825" }},
            "distros": {{
               "{KEY}": {{
                  "version": "2.0.100825", "url": "u", "sha256": "s", "size": 9,
                  "previous": {{ "version": "0.1.0.2498", "url": "p", "sha256": "t", "size": 8 }}
               }},
               "other-arch": {{ "version": "1", "url": "u", "sha256": "s", "size": 1 }}
            }},
            "loaders": {{}}
         }}"#
      );
      let pins = Pins::parse(body.as_bytes()).unwrap();
      assert_eq!(pins.tested(), ["2.0.100825", "0.1.0.2498"]);
      assert_eq!(Pins::parse(b"{}").unwrap(), Pins::default());
   }

   #[test]
   fn tests_the_pin_and_previous_only() {
      let pins = pins(Some("0.1.0.2498"));
      assert!(pins.is_tested("2.0.100825"));
      assert!(pins.is_tested("0.1.0.2498"));
      assert!(!pins.is_tested("0.1.0.2383"));
      assert!(!pins.is_tested("2.0.100900"));
      assert!(!pins.is_tested("unknown"));
      assert!(!self::pins(None).is_tested("0.1.0.2498"));
   }

   #[test]
   fn summarizes_the_tested_builds() {
      let pins = pins(Some("0.1.0.2498"));
      assert_eq!(
         pins.summary(Some("0.1.0.2498")),
         format!("Discord 0.1.0.2498 is installed, a build Kittycord {SUNBIRD} is tested with.")
      );
      assert!(
         pins
            .summary(Some("0.1.0.2383"))
            .contains("tested with 2.0.100825 and 0.1.0.2498, so some features may be off.")
      );
      assert_eq!(
         pins.summary(None),
         format!("Kittycord {SUNBIRD} is tested with Discord 2.0.100825 and 0.1.0.2498.")
      );
      assert_eq!(Pins::default().summary(None), "");
   }

   #[test]
   fn prompts_once_per_pinned_build() {
      assert!(should_prompt(None, "2.0.100825"));
      // Prompted for this build already, on this start or an earlier one.
      assert!(!should_prompt(Some("2.0.100825"), "2.0.100825"));
      // A pin that went back to an older build doesn't ask again.
      assert!(!should_prompt(Some("2.0.100825"), "0.1.0.2498"));
      // A newer pin does.
      assert!(should_prompt(Some("0.1.0.2498"), "2.0.100825"));
      assert!(should_prompt(Some("2.0.100825"), "2.0.100900"));
      // A record that doesn't read is no record; a pin that doesn't read is
      // never offered.
      assert!(should_prompt(Some("garbage"), "2.0.100825"));
      assert!(!should_prompt(None, "2.0.x"));
   }

   #[test]
   fn serves_each_channel_its_own_local_pins() {
      assert_eq!(
         local_url(
            &format!("http://127.0.0.1:8123/{CHANNEL_SLOT}/discord.json"),
            Channel::Prerelease
         ),
         "http://127.0.0.1:8123/prerelease/discord.json"
      );
      assert_eq!(
         local_url("http://127.0.0.1:8123/discord.json", Channel::Prerelease),
         "http://127.0.0.1:8123/discord.json"
      );
      assert_eq!(
         origin_of(&format!("http://127.0.0.1:8123/{CHANNEL_SLOT}.json")).as_deref(),
         Some("http://127.0.0.1:8123")
      );
   }

   #[test]
   fn takes_only_local_test_servers() {
      assert_eq!(
         origin_of("http://127.0.0.1:8123/discord.json").as_deref(),
         Some("http://127.0.0.1:8123")
      );
      assert_eq!(
         origin_of("http://localhost:80/x").as_deref(),
         Some("http://localhost:80")
      );
      assert_eq!(origin_of("http://127.0.0.1.evil.com/discord.json"), None);
      assert_eq!(origin_of("http://127.0.0.1:/discord.json"), None);
      assert_eq!(origin_of("https://example.com:443/discord.json"), None);
   }
}
