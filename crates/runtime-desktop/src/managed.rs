//! Whether the running loader is the one Sunbird's launcher installed, which
//! an in-app update replaces, or a development build (`dev.ps1 -Desktop`,
//! `phoenix-inject` with a local DLL, `LD_PRELOAD` of a local library, a dylib
//! injected from `target/`) that every restart loads again. Offering the site's
//! loader to one of those would promise a restart that changes nothing.
//!
//! It also remembers which loader an in-app update installed, so the next
//! start can tell the user why a restart did not load it.

use std::{
   path::{
      Path,
      PathBuf,
   },
   sync::OnceLock,
};

use phoenix_runtime::update::{
   Channel,
   LoaderUpdates,
   VERSION,
};

/// `crates/inject` keeps the installed loader's version here.
#[cfg(windows)]
pub const STAMP: &str = "version.txt";
/// `sunbird-{linux,macos}.sh` keep the installed loader's version here.
#[cfg(unix)]
pub const STAMP: &str = "version";

/// What an in-app update installed, beside the managed loader, until a start
/// runs it.
const MARKER: &str = "in-app-update";

/// Where the running loader came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Loader {
   /// The launcher's own copy, at this path.
   Managed(PathBuf),
   /// Anything else, from this path when the OS says.
   Development(Option<PathBuf>),
}

impl Loader {
   pub fn updates(&self) -> LoaderUpdates {
      match self {
         Self::Managed(_) => LoaderUpdates::InApp,
         Self::Development(path) => LoaderUpdates::Development(path.clone()),
      }
   }
}

/// The running loader's origin, read once.
pub fn loader() -> &'static Loader {
   static LOADER: OnceLock<Loader> = OnceLock::new();

   LOADER.get_or_init(|| {
      let path = loaded_path()
         .inspect_err(|err| log::warn!("loader path: {err}"))
         .ok();
      let origin = classify(path, managed_path());
      if let Loader::Development(path) = &origin {
         log::info!(
            "development build ({}), loader updates are off",
            path
               .as_deref()
               .map_or_else(|| "unknown path".into(), Path::to_string_lossy)
         );
      }
      origin
   })
}

/// The managed loader's path, when this is it.
pub fn managed() -> Option<&'static Path> {
   match loader() {
      Loader::Managed(path) => Some(path),
      Loader::Development(_) => None,
   }
}

/// `loaded` is managed when it is the file at `managed` and the launcher's
/// version file sits beside it.
fn classify(loaded: Option<PathBuf>, managed: Option<PathBuf>) -> Loader {
   match (loaded, managed) {
      (Some(loaded), Some(managed))
         if same_file(&loaded, &managed) && managed.with_file_name(STAMP).is_file() =>
      {
         Loader::Managed(loaded)
      },
      (loaded, _) => Loader::Development(loaded),
   }
}

/// Whether `a` and `b` name one existing file, through links, `..`, short
/// names and case on Windows.
fn same_file(a: &Path, b: &Path) -> bool {
   a.canonicalize()
      .ok()
      .zip(b.canonicalize().ok())
      .is_some_and(|(a, b)| a == b)
}

/// Where the launcher keeps the loader it installs.
#[cfg(windows)]
fn managed_path() -> Option<PathBuf> {
   let local = std::env::var_os("LOCALAPPDATA").filter(|dir| !dir.is_empty())?;
   Some(PathBuf::from(local).join("Kittycord").join("phoenix").join("phoenix.dll"))
}

/// Where the launcher keeps the loader it installs: its `home`, which the
/// installer took from `XDG_DATA_HOME` when it ran.
#[cfg(target_os = "linux")]
fn managed_path() -> Option<PathBuf> {
   let named = phoenix_ui_desktop::launcher()
      .and_then(|launcher| std::fs::read_to_string(launcher).ok())
      .and_then(|text| crate::recovery::script_value(&text, "home"))
      .map(PathBuf::from);
   let home = named.or_else(|| {
      let data = std::env::var_os("XDG_DATA_HOME")
         .filter(|dir| !dir.is_empty())
         .map(PathBuf::from)
         .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))?;
      Some(data.join("sunbird"))
   })?;
   Some(home.join("libphoenix.so"))
}

/// Where `sunbird-macos.sh` keeps the loader its `Sunbird.app` copy loads.
#[cfg(target_os = "macos")]
fn managed_path() -> Option<PathBuf> {
   let home = std::env::var_os("HOME").filter(|dir| !dir.is_empty())?;
   Some(PathBuf::from(home).join("Library/Application Support/Sunbird/libphoenix.dylib"))
}

/// The file this loader was mapped from.
#[cfg(windows)]
pub fn loaded_path() -> Result<PathBuf, String> {
   use std::{
      ffi::{
         OsString,
         c_void,
      },
      os::windows::ffi::OsStringExt as _,
   };

   const FROM_ADDRESS: u32 = 0x4;
   const UNCHANGED_REFCOUNT: u32 = 0x2;

   #[link(name = "kernel32")]
   unsafe extern "system" {
      fn GetModuleHandleExW(flags: u32, name: *const u16, module: *mut *mut c_void) -> i32;
      fn GetModuleFileNameW(module: *mut c_void, name: *mut u16, size: u32) -> u32;
   }

   let mut module = std::ptr::null_mut();
   // SAFETY: with `FROM_ADDRESS` the name is an address inside this module,
   // and `UNCHANGED_REFCOUNT` takes no reference that would need releasing.
   let found = unsafe {
      GetModuleHandleExW(
         FROM_ADDRESS | UNCHANGED_REFCOUNT,
         (loaded_path as *const ()).cast::<u16>(),
         &raw mut module,
      )
   } != 0;
   if !found {
      return Err(format!(
         "GetModuleHandleExW: {}",
         std::io::Error::last_os_error()
      ));
   }
   let mut name = vec![0u16; 32_768];
   let capacity = u32::try_from(name.len()).unwrap_or(u32::MAX);
   // SAFETY: `module` is this loaded module and `name` holds `capacity` units.
   let len = unsafe { GetModuleFileNameW(module, name.as_mut_ptr(), capacity) };
   if len == 0 || len >= capacity {
      return Err(format!(
         "GetModuleFileNameW: {}",
         std::io::Error::last_os_error()
      ));
   }
   name.truncate(len as usize);
   Ok(PathBuf::from(OsString::from_wide(&name)))
}

/// The file this loader was mapped from.
#[cfg(unix)]
pub fn loaded_path() -> Result<PathBuf, String> {
   use std::os::unix::ffi::OsStrExt as _;

   let mut info = std::mem::MaybeUninit::<libc::Dl_info>::zeroed();
   // SAFETY: queries the image that holds this function.
   let ok = unsafe { libc::dladdr(loaded_path as *const libc::c_void, info.as_mut_ptr()) };
   // SAFETY: `info` was zeroed, so every field reads either way.
   let info = unsafe { info.assume_init() };
   if ok == 0 || info.dli_fname.is_null() {
      return Err("dladdr found no file for the loader".to_owned());
   }
   // SAFETY: `dli_fname` is a NUL-terminated path from the dynamic linker.
   let path = unsafe { std::ffi::CStr::from_ptr(info.dli_fname) };
   Ok(PathBuf::from(std::ffi::OsStr::from_bytes(path.to_bytes())))
}

/// How the last in-app loader update fared at this start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Applied {
   /// None was waiting for this start.
   Nothing,
   /// This start runs it, or a newer loader from the same channel.
   Took,
   /// This start still runs another loader than update `version`.
   Kept { version: String, why: Kept },
}

/// Why a restart did not load an in-app update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
   /// The launcher put loader `by` where the update was. With auto update on
   /// it installs the site's loader for its channel and the Discord build on
   /// every start; with it off, only when `launcher.conf` names another
   /// channel than the installed loader's.
   Replaced {
      by:          String,
      auto_update: bool,
   },
   /// The update is still in place, yet this start loaded `running`.
   NotLoaded { running: String },
}

impl Kept {
   /// A sentence for the notification and the update page.
   pub fn describe(&self) -> String {
      match self {
         Self::Replaced {
            by,
            auto_update: true,
         } => {
            format!(
               "Kittycord's launcher replaced it with {by} when Discord restarted, the loader the \
                site lists for the {} channel and this Discord build (auto update is on in \
                launcher.conf)",
               Channel::of_version(by).label()
            )
         },
         Self::Replaced {
            by,
            auto_update: false,
         } => {
            format!(
               "Kittycord's launcher replaced it with {by} when Discord restarted. Auto update is \
                off in launcher.conf, so the launcher only does that when the channel there \
                differs from the installed loader's"
            )
         },
         Self::NotLoaded { running } => {
            format!(
               "it is installed, but Discord started with {running}. Quit Discord from the tray \
                and open Kittycord again"
            )
         },
      }
   }
}

/// Compares the update an earlier start installed (`marker`), the version the
/// launcher records for its loader (`stamp`) and the `running` one.
fn diagnose(
   marker: Option<&str>,
   stamp: Option<&str>,
   running: &str,
   auto_update: bool,
) -> Applied {
   let Some(version) = marker.map(str::trim).filter(|version| !version.is_empty()) else {
      return Applied::Nothing;
   };
   // Versions sort by date as strings, and only within a channel: a stable
   // build is a prefix of a prerelease one from the same commit.
   let newer = running > version && Channel::of_version(running) == Channel::of_version(version);
   if running == version || newer {
      return Applied::Took;
   }
   let why = match stamp.map(str::trim) {
      Some(by) if !by.is_empty() && by != version => {
         Kept::Replaced {
            by: by.to_owned(),
            auto_update,
         }
      },
      _ => {
         Kept::NotLoaded {
            running: running.to_owned(),
         }
      },
   };
   Applied::Kept {
      version: version.to_owned(),
      why,
   }
}

/// How the last in-app update fared, read once per start. A development
/// build has no update of its own.
pub fn applied() -> &'static Applied {
   static APPLIED: OnceLock<Applied> = OnceLock::new();

   APPLIED.get_or_init(|| {
      let Some(path) = managed() else {
         return Applied::Nothing;
      };
      let marker = path.with_file_name(MARKER);
      let read = |path: &Path| std::fs::read_to_string(path).ok();
      let applied = diagnose(
         read(&marker).as_deref(),
         read(&path.with_file_name(STAMP)).as_deref(),
         VERSION,
         crate::config::load().auto_update,
      );
      match &applied {
         Applied::Nothing => {},
         Applied::Took => {
            let _ = std::fs::remove_file(&marker);
         },
         Applied::Kept { version, why } => {
            log::warn!("loader update {version} did not apply: {}", why.describe());
         },
      }
      applied
   })
}

/// The reason in-app update `version` did not load at this start, when it
/// was installed before and did not.
pub fn kept(version: &str) -> Option<&'static Kept> {
   match applied() {
      Applied::Kept { version: kept, why } if kept == version => Some(why),
      _ => None,
   }
}

/// Remembers that an in-app update put loader `version` beside the managed
/// loader at `dest`, for the next start's [`applied`].
pub fn record_installed(dest: &Path, version: &str) {
   // Read before this start's own update replaces what it compares.
   let _ = applied();
   let marker = dest.with_file_name(MARKER);
   if let Err(err) = std::fs::write(&marker, format!("{version}\n")) {
      log::warn!("write {}: {err}", marker.display());
   }
}

#[cfg(test)]
mod tests {
   use std::{
      fs,
      path::PathBuf,
   };

   use super::*;

   fn scratch(name: &str) -> PathBuf {
      let dir = std::env::temp_dir().join(format!("sunbird-managed-{name}-{}", std::process::id()));
      let _ = fs::remove_dir_all(&dir);
      fs::create_dir_all(&dir).unwrap();
      dir
   }

   #[test]
   fn compares_canonical_paths() {
      let dir = scratch("paths");
      let home = dir.join("Kittycord").join("phoenix");
      fs::create_dir_all(&home).unwrap();
      let loader = home.join("loader.bin");
      fs::write(&loader, b"loader").unwrap();
      let other = dir.join("loader.bin");
      fs::write(&other, b"loader").unwrap();
      assert!(same_file(&loader, &loader));
      assert!(same_file(&home.join("../phoenix/./loader.bin"), &loader));
      assert!(!same_file(&other, &loader));
      assert!(!same_file(
         &home.join("missing.bin"),
         &home.join("missing.bin")
      ));
      #[cfg(unix)]
      {
         let link = dir.join("link.bin");
         std::os::unix::fs::symlink(&loader, &link).unwrap();
         assert!(same_file(&link, &loader));
      }
      fs::remove_dir_all(dir).unwrap();
   }

   #[test]
   fn tells_managed_loaders_from_development_builds() {
      let dir = scratch("classify");
      let home = dir.join("Kittycord").join("phoenix");
      let target = dir.join("target");
      fs::create_dir_all(&home).unwrap();
      fs::create_dir_all(&target).unwrap();
      let installed = home.join("loader.bin");
      let built = target.join("loader.bin");
      fs::write(&installed, b"installed").unwrap();
      fs::write(&built, b"built").unwrap();

      // Without the launcher's version file even its own path is not managed.
      assert_eq!(
         classify(Some(installed.clone()), Some(installed.clone())),
         Loader::Development(Some(installed.clone()))
      );
      fs::write(home.join(STAMP), "2026.12.07.1200-abc1234\n").unwrap();
      assert_eq!(
         classify(Some(installed.clone()), Some(installed.clone())),
         Loader::Managed(installed.clone())
      );
      assert_eq!(
         classify(
            Some(home.join("../phoenix/loader.bin")),
            Some(installed.clone())
         ),
         Loader::Managed(home.join("../phoenix/loader.bin"))
      );
      // A local build, even with a version file beside it.
      fs::write(target.join(STAMP), "2026.12.07.1200-abc1234\n").unwrap();
      assert_eq!(
         classify(Some(built.clone()), Some(installed.clone())),
         Loader::Development(Some(built.clone()))
      );
      assert_eq!(
         classify(Some(built.clone()), None),
         Loader::Development(Some(built.clone()))
      );
      assert_eq!(
         classify(None, Some(installed.clone())),
         Loader::Development(None)
      );
      assert_eq!(Loader::Managed(installed).updates(), LoaderUpdates::InApp);
      assert_eq!(
         Loader::Development(Some(built.clone())).updates(),
         LoaderUpdates::Development(Some(built))
      );
      fs::remove_dir_all(dir).unwrap();
   }

   /// Every combination of what the marker, the launcher's version file and
   /// the running loader say, with auto update on and off.
   #[test]
   fn tells_why_an_update_did_not_apply() {
      const OLD: &str = "2026.12.01.0900-0123456";
      const NEW: &str = "2026.12.08.0900-def5678";
      const NEWER: &str = "2026.12.09.0900-fedcba9";
      const PRE: &str = "2026.12.08.0900-def5678-pre.42";
      for auto_update in [true, false] {
         // Nothing installed in-app.
         assert_eq!(
            diagnose(None, Some(OLD), OLD, auto_update),
            Applied::Nothing
         );
         assert_eq!(
            diagnose(Some("\n"), Some(OLD), OLD, auto_update),
            Applied::Nothing
         );
         // The restart loaded it, or the launcher has moved on since.
         assert_eq!(
            diagnose(
               Some("2026.12.08.0900-def5678\n"),
               Some(NEW),
               NEW,
               auto_update
            ),
            Applied::Took
         );
         assert_eq!(
            diagnose(Some(NEW), Some(NEWER), NEWER, auto_update),
            Applied::Took
         );
         // The launcher put the old loader back.
         assert_eq!(
            diagnose(Some(NEW), Some(OLD), OLD, auto_update),
            Applied::Kept {
               version: NEW.to_owned(),
               why:     Kept::Replaced {
                  by: OLD.to_owned(),
                  auto_update,
               },
            }
         );
         // A switch to stable from a prerelease of the same commit is no
         // newer build, though it sorts after it.
         assert_eq!(
            diagnose(Some(NEW), Some(PRE), PRE, auto_update),
            Applied::Kept {
               version: NEW.to_owned(),
               why:     Kept::Replaced {
                  by: PRE.to_owned(),
                  auto_update,
               },
            }
         );
         // The file is the update, but this start loaded another.
         assert_eq!(
            diagnose(Some(NEW), Some(NEW), OLD, auto_update),
            Applied::Kept {
               version: NEW.to_owned(),
               why:     Kept::NotLoaded {
                  running: OLD.to_owned(),
               },
            }
         );
         assert_eq!(diagnose(Some(NEW), None, OLD, auto_update), Applied::Kept {
            version: NEW.to_owned(),
            why:     Kept::NotLoaded {
               running: OLD.to_owned(),
            },
         });
      }
      let on = Kept::Replaced {
         by:          OLD.to_owned(),
         auto_update: true,
      };
      assert!(
         on.describe().contains("auto update is on"),
         "{}",
         on.describe()
      );
      let off = Kept::Replaced {
         by:          OLD.to_owned(),
         auto_update: false,
      };
      assert!(
         off.describe().contains("Auto update is off"),
         "{}",
         off.describe()
      );
   }
}
