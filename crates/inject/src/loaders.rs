//! `version.json`'s `discord_loaders` (`web/tools/bundle-plugins.ts`): a
//! Discord build the site's newest loader no longer runs on, mapped to the
//! last release's loader that did, which the site keeps at
//! `loaders/<release>/<file>`. Read without a JSON parser, like the rest of
//! `version.json` here, but only inside that map, whose keys never repeat a
//! loader's file name. Also the Discord build the channel's `discord.json`
//! pins, which its newest loader waits for, and the newest builds Discord's
//! manifests list, which the launcher installs.

/// The loader the site keeps for one Discord build on one platform.
#[derive(Debug, PartialEq, Eq)]
pub struct Mapped<'a> {
   /// The release it shipped in, which names its folder under `loaders/`.
   pub release: &'a str,
   /// Its `phoenix-version:` marker, which `version.txt` records.
   pub version: &'a str,
   pub crc:     u32,
}

/// `build`'s entry for `platform` (`windows-x86_64`), or `None` when the
/// site's newest loader is the one for it.
pub fn mapped<'a>(manifest: &'a str, build: &str, platform: &str) -> Option<Mapped<'a>> {
   let map = object_after(manifest, "\"discord_loaders\"")?;
   let entry = object_after(map, &format!("\"{build}\""))?;
   let crcs = object_after(entry, "\"crcs\"")?;
   let release = string_after(entry, "\"release\"")?;
   let version = string_after(entry, "\"version\"")?;
   // Both end up in a URL and a file name.
   let tag = release.strip_prefix('v')?;
   if tag.is_empty()
      || !tag
         .bytes()
         .all(|byte| byte.is_ascii_digit() || byte == b'.')
   {
      return None;
   }
   if version.is_empty()
      || !version
         .bytes()
         .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
   {
      return None;
   }
   let crc = value_after(crcs, &format!("\"{platform}\""))?;
   let end = crc.find(|c: char| !c.is_ascii_digit()).unwrap_or(crc.len());
   Some(Mapped {
      release,
      version,
      crc: crc[..end].parse().ok()?,
   })
}

/// The Discord build `discord.json` pins for `platform` (`windows-x86_64`).
pub fn pinned<'a>(pins: &'a str, platform: &str) -> Option<&'a str> {
   let distros = object_after(pins, "\"distros\"")?;
   let entry = object_after(distros, &format!("\"{platform}\""))?;
   let version = own_string(entry, "\"version\"")?;
   parts(version).map(|_| version)
}

/// A Discord package from `discord.json` or one of Discord's manifests.
#[derive(Debug, PartialEq, Eq)]
pub struct Package {
   pub version: String,
   pub url:     String,
   pub sha256:  String,
   /// Only pins list it.
   pub size:    Option<u64>,
}

/// The package `discord.json` pins for `platform` (`windows-x86_64`).
pub fn pin(pins: &str, platform: &str) -> Option<Package> {
   let distros = object_after(pins, "\"distros\"")?;
   let entry = object_after(distros, &format!("\"{platform}\""))?;
   let version = own_string(entry, "\"version\"")?;
   parts(version)?;
   let size = own_value(entry, "\"size\"")?;
   let end = size
      .find(|c: char| !c.is_ascii_digit())
      .unwrap_or(size.len());
   Some(Package {
      version: version.to_owned(),
      url:     own_string(entry, "\"url\"")?.to_owned(),
      sha256:  own_string(entry, "\"sha256\"")?.to_owned(),
      size:    Some(size[..end].parse().ok()?),
   })
}

/// The full package a Discord manifest
/// (`discord.com/api/updates/distributions/phoenix/manifests/latest`) lists.
pub fn latest(manifest: &str) -> Option<Package> {
   let full = object_after(manifest, "\"full\"")?;
   let numbers = value_after(full, "\"host_version\"")?.strip_prefix('[')?;
   let numbers = numbers
      .get(..numbers.find(']')?)?
      .split(',')
      .map(|part| part.trim().parse::<u32>().ok().map(|part| part.to_string()))
      .collect::<Option<Vec<_>>>()?;
   if numbers.is_empty() {
      return None;
   }
   Some(Package {
      version: numbers.join("."),
      url:     string_after(full, "\"url\"")?.to_owned(),
      sha256:  string_after(full, "\"package_sha256\"")?.to_owned(),
      size:    None,
   })
}

/// Whether Discord `build` is older than `pin`. Unreadable versions never
/// are.
pub fn older(build: &str, pin: &str) -> bool {
   matches!((parts(build), parts(pin)), (Some(build), Some(pin)) if build < pin)
}

fn parts(version: &str) -> Option<Vec<u32>> {
   version.split('.').map(|part| part.parse().ok()).collect()
}

/// The string `key` holds in `body`, an object's inside, passing over the
/// objects nested in it (a pin's `previous` has a `version` of its own).
fn own_string<'a>(body: &'a str, key: &str) -> Option<&'a str> {
   let rest = own_value(body, key)?.strip_prefix('"')?;
   rest.get(..rest.find('"')?)
}

/// What follows `key` and its colon in `body`, outside the objects nested in
/// it.
fn own_value<'a>(body: &'a str, key: &str) -> Option<&'a str> {
   let mut depth = 0u32;
   let mut quoted = false;
   let mut escaped = false;
   for (at, byte) in body.bytes().enumerate() {
      match byte {
         _ if escaped => escaped = false,
         b'\\' if quoted => escaped = true,
         b'"' if !quoted && depth == 0 => {
            if body[at..].starts_with(key)
               && let Some(found) = value_after(&body[at..], key)
            {
               return Some(found);
            }
            quoted = true;
         },
         b'"' => quoted = !quoted,
         b'{' if !quoted => depth += 1,
         b'}' if !quoted => depth = depth.checked_sub(1)?,
         _ => {},
      }
   }
   None
}

/// What follows `key` and its colon.
fn value_after<'a>(text: &'a str, key: &str) -> Option<&'a str> {
   let rest = &text[text.find(key)? + key.len()..];
   Some(rest.trim_start().strip_prefix(':')?.trim_start())
}

fn string_after<'a>(text: &'a str, key: &str) -> Option<&'a str> {
   let rest = value_after(text, key)?.strip_prefix('"')?;
   rest.get(..rest.find('"')?)
}

/// The inside of the object `key` names, up to its matching brace.
fn object_after<'a>(text: &'a str, key: &str) -> Option<&'a str> {
   let body = value_after(text, key)?.strip_prefix('{')?;
   let mut depth = 0u32;
   let mut quoted = false;
   let mut escaped = false;
   for (at, byte) in body.bytes().enumerate() {
      match byte {
         _ if escaped => escaped = false,
         b'\\' if quoted => escaped = true,
         b'"' => quoted = !quoted,
         b'{' if !quoted => depth += 1,
         b'}' if !quoted => {
            if depth == 0 {
               return body.get(..at);
            }
            depth -= 1;
         },
         _ => {},
      }
   }
   None
}

#[cfg(test)]
mod tests {
   use super::*;

   const MANIFEST: &str = r#"{
  "loader": "2026.12.09.1200-abcdef0",
  "loader_crcs": {
    "phoenix-windows-x86_64.dll": 11
  },
  "plugins": {
    "a{b": 3
  },
  "discord_loaders": {
    "0.1.0.2383": {
      "release": "v0.6.2",
      "version": "2026.12.02.2308-0123456",
      "crcs": {
        "linux-x86_64": 1,
        "windows-x86_64": 22
      }
    },
    "0.1.0.2498": {
      "release": "v0.7.1",
      "version": "2026.12.06.1934-bb475f2",
      "crcs": {
        "windows-aarch64": 33
      }
    }
  }
}"#;

   #[test]
   fn finds_a_mapped_build() {
      assert_eq!(
         mapped(MANIFEST, "0.1.0.2383", "windows-x86_64"),
         Some(Mapped {
            release: "v0.6.2",
            version: "2026.12.02.2308-0123456",
            crc:     22,
         })
      );
      assert_eq!(
         mapped(MANIFEST, "0.1.0.2498", "windows-aarch64").map(|found| found.release),
         Some("v0.7.1")
      );
   }

   #[test]
   fn leaves_other_builds_to_the_newest_loader() {
      // Not mapped, mapped for another platform, and no map at all.
      assert_eq!(mapped(MANIFEST, "0.1.0.2600", "windows-x86_64"), None);
      assert_eq!(mapped(MANIFEST, "0.1.0.2498", "windows-x86_64"), None);
      assert_eq!(mapped(MANIFEST, "0.1.0", "windows-x86_64"), None);
      assert_eq!(
         mapped(
            r#"{"loader": "1", "loader_crcs": {}}"#,
            "0.1.0.2383",
            "windows-x86_64"
         ),
         None
      );
      assert_eq!(
         mapped(r#"{"discord_loaders": {}}"#, "0.1.0.2383", "windows-x86_64"),
         None
      );
   }

   const PINS: &str = r#"{
  "desktop": {
    "windows": "2.0.100825"
  },
  "distros": {
    "windows-x86_64": {
      "previous": {
        "version": "0.1.0.2498",
        "size": 2
      },
      "url": "https://example.invalid/version",
      "version": "2.0.100825",
      "size": 1
    },
    "windows-aarch64": {
      "version": "2.0.bad"
    }
  }
}"#;

   #[test]
   fn reads_a_platforms_pin() {
      // Its own version, after `previous` and a value that reads like the key.
      assert_eq!(pinned(PINS, "windows-x86_64"), Some("2.0.100825"));
      assert_eq!(pinned(PINS, "windows-aarch64"), None);
      assert_eq!(pinned(PINS, "linux-x86_64"), None);
      assert_eq!(pinned(&PINS[..PINS.len() / 2], "windows-x86_64"), None);
      assert_eq!(pinned(MANIFEST, "windows-x86_64"), None);
   }

   #[test]
   fn reads_a_pinned_package() {
      let only_previous = PINS.replace("\"size\": 2\n", "\"sha256\": \"old\", \"size\": 2\n");
      let pins =
         only_previous.replace("\"size\": 1\n", "\"sha256\": \"ab\", \"size\": 230097030\n");
      assert_eq!(
         pin(&pins, "windows-x86_64"),
         Some(Package {
            version: "2.0.100825".to_owned(),
            url:     "https://example.invalid/version".to_owned(),
            sha256:  "ab".to_owned(),
            size:    Some(230_097_030),
         })
      );
      // Only `previous` has a sha256, which is not the pin's.
      assert_eq!(pin(&only_previous, "windows-x86_64"), None);
      assert_eq!(pin(&pins, "windows-aarch64"), None);
   }

   #[test]
   fn reads_a_manifests_full_package() {
      let manifest = r#"{"modules": {}, "full": {"host_version": [2, 0, 101497], "package_sha256": "97dd", "url": "https://development.dl2.discordapp.net/distro/phoenix/development/win/x64/2.0.101497/full.distro"}, "deltas": [{"host_version": [2, 0, 101495], "package_sha256": "d459", "url": "https://x/from/2.0.101495"}], "required_modules": []}"#;
      assert_eq!(
         latest(manifest),
         Some(Package {
            version: "2.0.101497".to_owned(),
            url:     "https://development.dl2.discordapp.net/distro/phoenix/development/win/x64/2.0.101497/full.distro".to_owned(),
            sha256:  "97dd".to_owned(),
            size:    None,
         })
      );
      assert_eq!(latest(r#"{"full": {"host_version": []}}"#), None);
      assert_eq!(latest(r#"{"message": "500: Internal Server Error"}"#), None);
   }

   #[test]
   fn compares_discord_builds() {
      assert!(older("0.1.0.2498", "2.0.100825"));
      assert!(older("2.0.100824", "2.0.100825"));
      assert!(!older("2.0.100825", "2.0.100825"));
      assert!(!older("2.0.100826", "2.0.100825"));
      assert!(!older("", "2.0.100825"));
      assert!(!older("0.1.0.2498", "2.0.x"));
   }

   #[test]
   fn refuses_paths_in_a_release_or_version() {
      let bad_release = MANIFEST.replace("v0.6.2", "v0.6.2/../..");
      assert_eq!(mapped(&bad_release, "0.1.0.2383", "windows-x86_64"), None);
      let bad_version = MANIFEST.replace("2026.12.02.2308-0123456", "a/b");
      assert_eq!(mapped(&bad_version, "0.1.0.2383", "windows-x86_64"), None);
      // Cut off mid-object.
      assert_eq!(
         mapped(
            &MANIFEST[..MANIFEST.len() / 2],
            "0.1.0.2498",
            "windows-aarch64"
         ),
         None
      );
   }
}
