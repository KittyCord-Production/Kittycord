//! Android website selections and migration of plugins embedded by older
//! patchers. Completion belongs to app data so removing an installed file never
//! opts it in again.

use std::{
   collections::BTreeMap,
   fs,
   io::ErrorKind,
   path::Path,
   sync::{
      Mutex,
      MutexGuard,
      PoisonError,
   },
   thread,
};

use crate::{
   Code,
   Error,
   Plugin,
   atomic_file,
   io_error,
   update::Site,
};

const RECORD: &str = "initial-plugins.json";

#[derive(Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
   Pending,
   Complete,
}

type Record = BTreeMap<String, Status>;

/// Serialize the final file operation with manual installs, updates and
/// removals. Network access and permission prompts run outside this lock.
pub(crate) fn file_lock() -> MutexGuard<'static, ()> {
   static FILES: Mutex<()> = Mutex::new(());
   FILES.lock().unwrap_or_else(PoisonError::into_inner)
}

fn record(home: &Path) -> Result<Record, Error> {
   let path = home.join(RECORD);
   match fs::read(&path) {
      Ok(bytes) => {
         serde_json::from_slice(&bytes).map_err(|err| Error::PluginSetup(err.to_string()))
      },
      Err(err) if err.kind() == ErrorKind::NotFound => Ok(Record::new()),
      Err(err) => Err(io_error(&path)(err)),
   }
}

fn save(home: &Path, entries: &Record) -> Result<(), Error> {
   let path = home.join(RECORD);
   let bytes = serde_json::to_vec(entries).map_err(|err| Error::PluginSetup(err.to_string()))?;
   atomic_file::write_if_changed(&path, &bytes).map_err(io_error(&path))
}

fn present(home: &Path, name: &str) -> Result<bool, Error> {
   for ext in ["js", "wasm"] {
      let path = home.join("plugins").join(format!("{name}.{ext}"));
      if path.try_exists().map_err(io_error(&path))? {
         return Ok(true);
      }
   }
   Ok(false)
}

fn catalog_name(name: &str) -> bool {
   !name.is_empty()
      && name
         .bytes()
         .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Called before either engine scans the plugin directory. Existing local
/// copies take precedence even when a plugin switched between JS and Wasm.
pub fn prepare(home: &Path, selected: Vec<String>, legacy: Vec<Plugin>) -> Result<(), Error> {
   if selected.is_empty() && legacy.is_empty() {
      return Ok(());
   }
   let _guard = file_lock();
   let mut entries = record(home)?;
   for name in selected {
      if !catalog_name(&name) {
         return Err(Error::PluginSetup("invalid catalog plugin name".into()));
      }
      let status = entries.entry(name.clone()).or_insert(Status::Pending);
      if *status == Status::Pending && present(home, &name)? {
         *status = Status::Complete;
      }
   }
   for Plugin { name, code } in legacy {
      if name.is_empty() || name.contains(['/', '\\', '\0']) || matches!(name.as_str(), "." | "..")
      {
         return Err(Error::PluginSetup("invalid embedded plugin name".into()));
      }
      if entries.get(&name) == Some(&Status::Complete) {
         continue;
      }
      if !present(home, &name)? {
         let (ext, bytes) = match code {
            Code::Js(source) => ("js", source.into_bytes()),
            Code::Wasm(bytes) => ("wasm", bytes),
         };
         let path = home.join("plugins").join(format!("{name}.{ext}"));
         atomic_file::replace(&path, &bytes).map_err(io_error(&path))?;
      }
      entries.insert(name, Status::Complete);
   }
   save(home, &entries)
}

/// A manual removal supersedes an outstanding first-launch download.
pub(crate) fn finish_pending(home: &Path, name: &str) -> Result<(), Error> {
   let mut entries = record(home)?;
   if entries.get(name) == Some(&Status::Pending) {
      entries.insert(name.to_owned(), Status::Complete);
      save(home, &entries)?;
   }
   Ok(())
}

fn finish_download(
   home: &Path,
   name: &str,
   install: impl FnOnce() -> Result<(), Error>,
) -> Result<(), Error> {
   let _guard = file_lock();
   let mut entries = record(home)?;
   if entries.get(name) != Some(&Status::Pending) {
      return Ok(());
   }
   if !present(home, name)? {
      install()?;
      log::info!("installed selected plugin {name}");
   }
   entries.insert(name.to_owned(), Status::Complete);
   save(home, &entries)
}

fn download_pending(home: &Path) -> Result<(), String> {
   let entries = record(home).map_err(|err| err.to_string())?;
   let mut pending = entries
      .into_iter()
      .filter(|(_, status)| *status == Status::Pending)
      .peekable();
   if pending.peek().is_none() {
      return Ok(());
   }
   let site = Site::fetch()?;
   for (name, _) in pending {
      if !catalog_name(&name) {
         log::warn!("skipping invalid pending catalog plugin name");
         continue;
      }
      let result = site.selected(&name).and_then(|code| {
         finish_download(home, &name, || {
            match code {
               Code::Js(source) => {
                  crate::installer::check(&name, &source)?;
                  let choices = crate::wasm::choices(&home.join("plugins.json"), &name)
                     .map_err(Error::Wasm)?;
                  let enabled = choices
                     .enabled
                     .unwrap_or_else(|| !crate::Header::from(source.as_str()).default_off);
                  crate::save_source_locked(&name, source, enabled)
               },
               Code::Wasm(bytes) => crate::save_wasm_locked(&name, &bytes),
            }
         })
         .map_err(|err| err.to_string())
      });
      match result {
         Ok(()) => crate::refresh_settings(),
         Err(err) => log::warn!("initial plugin {name}: {err}, will retry on next launch"),
      }
   }
   Ok(())
}

/// Resume after both engines are ready, including after an offline first
/// launch.
pub fn start_downloads() {
   let Some(state) = crate::state() else { return };
   if state.home.join(RECORD).is_file() {
      thread::spawn(move || {
         if let Err(err) = download_pending(&state.home) {
            log::warn!("initial plugins: {err}, will retry on next launch");
         }
      });
   }
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn selections_survive_offline_start_and_uninstall_wins_over_a_download() {
      let home = std::env::temp_dir().join(format!("sunbird-selected-{}", std::process::id()));
      let name = "no-haptics";
      let setup = || prepare(&home, vec![name.to_owned()], Vec::new()).unwrap();
      setup();
      assert!(finish_download(&home, name, || Err(Error::NotStarted)).is_err());
      setup();
      let path = home.join("plugins/no-haptics.wasm");
      finish_download(&home, name, || {
         atomic_file::replace(&path, b"fixture").map_err(io_error(&path))
      })
      .unwrap();
      fs::remove_file(&path).unwrap();
      setup();
      finish_download(&home, name, || panic!("restored after uninstall")).unwrap();
      assert!(!path.exists());

      prepare(&home, vec!["manual".into()], Vec::new()).unwrap();
      finish_pending(&home, "manual").unwrap();
      finish_download(&home, "manual", || {
         panic!("uninstall lost to a pending download")
      })
      .unwrap();
      assert!(prepare(&home, vec!["../bad".into()], Vec::new()).is_err());
      fs::remove_dir_all(home).unwrap();
   }

   #[test]
   fn legacy_files_migrate_once_and_preserve_existing_overrides() {
      let home = std::env::temp_dir().join(format!("sunbird-legacy-{}", std::process::id()));
      let local = home.join("plugins/override.js");
      atomic_file::replace(&local, b"local edit").unwrap();
      let migrate = || {
         let plugin = |name: &str| {
            Plugin {
               name: name.into(),
               code: Code::Wasm(vec![1, 2]),
            }
         };
         prepare(&home, Vec::new(), vec![
            plugin("legacy"),
            plugin("override"),
         ])
         .unwrap();
      };
      migrate();
      let saved = home.join("plugins/legacy.wasm");
      assert_eq!(fs::read(&saved).unwrap(), [1, 2]);
      assert_eq!(fs::read(&local).unwrap(), b"local edit");
      assert!(!home.join("plugins/override.wasm").exists());
      fs::remove_file(&saved).unwrap();
      migrate();
      assert!(!saved.exists());
      fs::remove_dir_all(home).unwrap();
   }
}
