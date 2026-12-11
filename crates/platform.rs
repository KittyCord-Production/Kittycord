//! Target groups the desktop crates gate on, emitted as cfgs by their build
//! scripts since `cfg` has no aliases.

use std::env;

pub fn aliases() {
   println!("cargo::rerun-if-changed=build.rs");
   println!("cargo::rerun-if-changed=../platform.rs");
   let arch = env::var("CARGO_CFG_TARGET_ARCH").expect("set by cargo");
   let os = env::var("CARGO_CFG_TARGET_OS").expect("set by cargo");
   let x86_desktop = arch == "x86_64" && matches!(os.as_str(), "windows" | "linux" | "macos");
   let arm64_desktop = arch == "aarch64" && matches!(os.as_str(), "macos" | "linux" | "windows");
   let desktop_locators = arch == "x86_64" || os == "macos" || arm64_desktop;
   let inline_hooks = x86_desktop
      || arm64_desktop
      || (os == "android" && matches!(arch.as_str(), "aarch64" | "arm"));
   for (name, on) in [
      ("x86_desktop", x86_desktop),
      ("arm64_desktop", arm64_desktop),
      ("desktop_locators", desktop_locators),
      ("inline_hooks", inline_hooks),
   ] {
      println!("cargo::rustc-check-cfg=cfg({name})");
      if on {
         println!("cargo::rustc-cfg={name}");
      }
   }
}
