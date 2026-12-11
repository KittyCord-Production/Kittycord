//! The host targets declared in a plugin manifest or catalog entry.

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize)]
#[serde(untagged)]
pub enum PluginPlatform {
   /// Older plugins omit the field and can run everywhere.
   #[default]
   #[serde(skip)]
   All,
   One(String),
   AnyOf(Vec<String>),
}

impl PluginPlatform {
   #[must_use]
   pub fn supported(&self) -> bool {
      let (os, arch) = crate::platform().map_or(
         (std::env::consts::OS, std::env::consts::ARCH),
         <dyn crate::Platform>::host,
      );
      self.matches(os, arch)
   }

   fn matches(&self, os: &str, arch: &str) -> bool {
      let matches = |target: &str| {
         let Some((system, cpu)) = target.split_once('-') else {
            return match target {
               "mobile" => matches!(os, "android" | "ios"),
               "desktop" => matches!(os, "windows" | "linux" | "macos"),
               _ => target == os,
            };
         };
         system == os
            && match cpu {
               "x86" => matches!(arch, "x86" | "x86_64"),
               "arm" => matches!(arch, "arm" | "aarch64"),
               "arm64" | "aarch64" => arch == "aarch64",
               "armv7" => arch == "arm",
               "i686" => arch == "x86",
               "x86_64" => arch == "x86_64",
               _ => false,
            }
      };
      match self {
         Self::All => true,
         Self::One(target) => matches(target),
         Self::AnyOf(targets) => targets.iter().any(|target| matches(target)),
      }
   }

   pub(crate) const fn unrestricted(&self) -> bool {
      matches!(self, Self::All)
   }
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn family_os_and_cpu_match_the_client_process() {
      for (target, os, arch, expected) in [
         ("mobile", "ios", "aarch64", true),
         ("desktop", "android", "aarch64", false),
         ("desktop", "macos", "x86_64", true),
         ("android", "android", "arm", true),
         ("linux-x86", "linux", "x86_64", true),
         ("linux-arm", "linux", "aarch64", true),
         ("linux-arm64", "linux", "x86_64", false),
         ("linux-x86_64", "windows", "x86_64", false),
         ("android-armv7", "android", "aarch64", false),
         ("linux arm", "linux", "aarch64", false),
         ("unknown", "windows", "x86_64", false),
      ] {
         assert_eq!(
            PluginPlatform::One(target.into()).matches(os, arch),
            expected,
            "{target}"
         );
      }
      let header = crate::Header::from("// @platform android,linux-x86_64");
      assert!(header.platform.matches("android", "aarch64"));
      assert!(header.platform.matches("linux", "x86_64"));
      assert!(!header.platform.matches("linux", "aarch64"));
      assert!(crate::Header::from("").platform.supported());
      assert!(!crate::Header::from("// @platform").platform.supported());
   }
}
