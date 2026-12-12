//! Who set the theme showing, so a plugin stopping takes back only its own,
//! and the theme files Sunbird's home keeps. The same rules as desktop's
//! `looks`: applying a file saves it for the next start, CSS a plugin passes
//! lasts until something replaces it, and clearing forgets the saved file.

use std::{
   path::PathBuf,
   sync::{
      Mutex,
      PoisonError,
   },
};

use phoenix_themes::{
   Param,
   Picked,
   ThemeConfig,
   ThemeSpec,
   import,
   list_themes,
   load_active_spec,
   load_config,
   read_contained_theme,
   save_config,
};

#[derive(Clone, PartialEq, Eq)]
pub enum Owner {
   /// The Themes page, which no plugin can release.
   Settings,
   Js(String),
   /// The id of the look a wasm plugin holds.
   Wasm(u64),
}

struct Held {
   owner: Owner,
   /// The themes folder file, `None` for CSS a plugin passed.
   file:  Option<String>,
}

static HELD: Mutex<Option<Held>> = Mutex::new(None);

fn home() -> Option<PathBuf> {
   phoenix_runtime::state().map(|state| state.home.clone())
}

pub fn themes_dir() -> PathBuf {
   home().map_or_else(|| PathBuf::from("themes"), |home| super::themes_dir(&home))
}

fn config() -> ThemeConfig {
   home().map_or_else(ThemeConfig::default, |home| {
      load_config(&super::config_path(&home))
   })
}

fn save(config: &ThemeConfig) {
   let Some(home) = home() else {
      return;
   };
   if let Err(err) = save_config(&super::config_path(&home), config) {
      log::warn!("themes: saving themes.json: {err}");
   }
}

/// Shows `file` from the themes folder and saves it for the next start.
pub fn apply_file(owner: Owner, file: &str) -> Result<(), String> {
   super::ready().map_err(|off| off.to_string())?;
   let raw = read_contained_theme(&themes_dir(), file)?;
   if !ThemeSpec::parse_file(file, &raw)?.is_active() {
      return Err(format!("theme {file} sets no colors"));
   }
   let mut config = config();
   config.active = Some(file.to_owned());
   save(&config);
   hold(Some(Held {
      owner,
      file: Some(file.to_owned()),
   }));
   show(load_active_spec(&themes_dir(), &config).as_slice());
   Ok(())
}

/// Shows `css` until something replaces it. Returns whether it themes
/// anything, and changes nothing on a build theming is off on.
pub fn set_css(owner: Owner, css: &str) -> bool {
   if super::ready().is_err() {
      return false;
   }
   let spec = ThemeSpec::parse_css(css);
   let active = spec.is_active();
   forget_saved();
   hold(Some(Held { owner, file: None }));
   show(&[spec]);
   active
}

pub fn owns_file(owner: &Owner) -> bool {
   HELD
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .as_ref()
      .is_some_and(|held| &held.owner == owner && held.file.is_some())
}

/// Reads the active file again, for a plugin that edited it.
pub fn reload() -> Result<(), String> {
   super::show(load_active_spec(&themes_dir(), &config()).as_slice())
      .map_err(|off| off.to_string())?;
   crate::settings::refresh();
   Ok(())
}

/// What was picked for `file`'s `@param`s.
pub fn picked(file: &str) -> Picked {
   config().picked(file)
}

/// Saves `picked` for `file`'s `@param`s in `themes.json`, forgetting them
/// when empty, and shows them when `file` is the theme showing.
pub fn set_picked(file: &str, picked: Picked) {
   let mut config = config();
   if picked.is_empty() {
      config.settings.remove(file);
   } else {
      config.settings.insert(file.to_owned(), picked);
   }
   save(&config);
   if active_file().as_deref() == Some(file) {
      show(load_active_spec(&themes_dir(), &config).as_slice());
   }
}

pub fn quick_css() -> String {
   config().quick_css
}

/// Brings back Discord's colors, or quick CSS alone, and forgets the saved
/// theme.
pub fn clear() {
   hold(None);
   forget_saved();
   show(load_active_spec(&themes_dir(), &config()).as_slice());
}

fn hold(held: Option<Held>) {
   *HELD.lock().unwrap_or_else(PoisonError::into_inner) = held;
}

/// Shows `layers` once who holds them is known, so every open page lists the
/// theme showing.
fn show(layers: &[ThemeSpec]) {
   if let Err(off) = super::show(layers) {
      log::warn!("themes: {off}");
   }
   crate::settings::refresh();
}

fn forget_saved() {
   let mut config = config();
   if config.active.take().is_some() {
      save(&config);
   }
}

/// Clears the theme where `owner` set it last.
pub fn release(owner: &Owner) {
   let held = HELD
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .as_ref()
      .is_some_and(|held| &held.owner == owner);
   if held {
      clear();
   }
}

/// The file showing, whether a plugin applied it or Discord started with it.
pub fn active_file() -> Option<String> {
   let held = HELD
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .as_ref()
      .map(|held| held.file.clone());
   held.unwrap_or_else(|| config().active)
}

/// Checks `bytes` imported as `name` and saves them into the themes folder.
pub fn import(name: &str, bytes: &[u8]) -> Result<String, String> {
   let theme = import::prepare(name, bytes).map_err(|err| format!("Not imported: {err}"))?;
   let replaced = import::save(&themes_dir(), &theme).map_err(|err| err.to_string())?;
   if !replaced {
      return Ok(format!("Imported {}", theme.file));
   }
   if active_file().as_deref() == Some(theme.file.as_str()) {
      reload().map_err(|err| format!("Updated {}, but not shown: {err}", theme.file))?;
   }
   Ok(format!("Updated {}", theme.file))
}

/// Imports the theme `url` serves, over HTTPS only (every redirect too) and
/// without Discord's session.
pub fn download(url: &str) -> Result<String, String> {
   if !url.starts_with("https://") {
      return Err("Theme links must start with https://".to_owned());
   }
   let request = phoenix_runtime::fetch::Request {
      url:              url.to_owned(),
      method:           "GET".to_owned(),
      headers:          Vec::new(),
      body:             None,
      follow_redirects: false,
   };
   let response = phoenix_runtime::fetch::send_within(request, |next| next.starts_with("https://"))
      .map_err(|err| format!("Downloading the theme: {err}"))?;
   if !(200..300).contains(&response.status) {
      return Err(format!("Downloading the theme: HTTP {}", response.status));
   }
   import(url, &response.body)
}

/// Deletes `file`, clearing it first when it is showing.
pub fn delete(file: &str) -> Result<String, String> {
   if active_file().as_deref() == Some(file) {
      clear();
   }
   import::delete(&themes_dir(), file).map_err(|err| err.to_string())?;
   Ok(format!("Deleted {file}"))
}

/// A theme file in the themes folder.
pub struct Listed {
   pub file:        String,
   pub name:        String,
   pub description: Option<String>,
   pub author:      Option<String>,
   /// The settings its `@param` tags give.
   pub params:      Vec<Param>,
}

/// Installed Sunbird stylesheets and JSON manifests.
pub fn list() -> Vec<Listed> {
   list_themes(&themes_dir())
      .into_iter()
      .map(|theme| {
         Listed {
            file:        theme.file,
            name:        theme.meta.name,
            description: theme.meta.description,
            author:      theme.meta.author,
            params:      theme.meta.params,
         }
      })
      .collect()
}
