//! The Themes tab: the themes folder's files with a switch each, and the
//! buttons that import, edit, delete and reveal them. One theme shows at a time, as
//! `themes.json` keeps one, so turning one on turns the others off. A theme
//! with `@param` tags gets a gear, whose dialog saves what is picked in
//! `themes.json`.

use std::{
   collections::BTreeMap,
   io::Read as _,
   sync::{
      Arc,
      Mutex,
      OnceLock,
      PoisonError,
      atomic::{
         AtomicBool,
         AtomicU64,
         Ordering,
      },
   },
   time::Duration,
};

use phoenix_runtime::{
   Align,
   DialogSize,
   PageControl,
   PageEvent,
   PageKind,
   PageNode,
   Platform as _,
   SelectEntry,
   Space,
   TextStyle,
   fetch::{
      self,
      Request,
   },
};
use phoenix_themes::{
   Param,
   ParamKind,
   Picked,
   ThemeSpec,
   import::{
      self,
      MAX_THEME_BYTES,
   },
   params::{
      parse_hex,
      to_hex,
   },
   read_contained_theme,
};
use serde_json::Value;

use super::{
   Action,
   BtnSize,
   BtnVariant,
   Builder,
   RawDiv,
   plugins::{
      GEAR_SVG,
      card_text,
      frame,
      grid,
   },
};
use crate::{
   gpui_theme::{
      self,
      ThemeFile,
   },
   looks::{
      self,
      Owner,
   },
   mana_theme,
};

/// What the last action did, shown above the themes until the next one.
enum Notice {
   Done(String),
   Failed(String),
}

static NOTICE: Mutex<Option<Notice>> = Mutex::new(None);

/// Shows `result` on the tab, and a failure as a toast too in case the page
/// is gone, then redraws the page.
fn report(result: Result<String, String>) {
   let notice = match result {
      Ok(done) => {
         log::info!("sunbird themes: {done}");
         Notice::Done(done)
      },
      Err(err) => {
         log::warn!("sunbird themes: {err}");
         phoenix_ui_desktop::toast(&err);
         Notice::Failed(err)
      },
   };
   *NOTICE.lock().unwrap_or_else(PoisonError::into_inner) = Some(notice);
   crate::settings::refresh();
}

/// Turns `file` on, replacing the theme showing, or off, back to Discord's
/// own colors. Applying writes `themes.json`, so it runs off the UI thread.
pub(super) fn toggle(file: String, on: bool) {
   std::thread::spawn(move || {
      let result = if on {
         looks::apply_file(Owner::Settings, &file).map(|()| format!("Theme {file} on"))
      } else if looks::active_file().as_deref() == Some(file.as_str()) {
         looks::clear_theme();
         Ok(format!("Theme {file} off"))
      } else {
         Ok(format!("Theme {file} is off"))
      };
      report(result);
   });
}

fn delete(file: String) {
   std::thread::spawn(move || {
      if looks::active_file().as_deref() == Some(file.as_str()) {
         looks::clear_theme();
      }
      // Held until the file is gone, so the theme's dialog closes here, or
      // one opening meanwhile finds the file missing and never shows.
      let opening = OPENING.lock().unwrap_or_else(PoisonError::into_inner);
      let shown = {
         let mut slot = SETTINGS.lock().unwrap_or_else(PoisonError::into_inner);
         if slot.as_ref().is_some_and(|settings| settings.file == file) {
            slot.take()
         } else {
            None
         }
      };
      if let Some(shown) = shown {
         crate::modal::close_page(shown.shown);
         crate::modal::recycle_sliders(shown.tree);
      }
      let forgot = {
         // After any save in flight and before the next, so a theme imported
         // again under this name starts from its defaults.
         let _turn = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
         UNSAVED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&file);
         if mana_theme::theme_settings(&file).is_empty() {
            Ok(())
         } else {
            mana_theme::set_theme_settings(&file, Picked::new()).inspect_err(|_| {
               // Saved again later, like a pick whose save failed.
               UNSAVED
                  .lock()
                  .unwrap_or_else(PoisonError::into_inner)
                  .insert(file.clone(), Picked::new());
            })
         }
      };
      let deleted = import::delete(&looks::themes_dir(), &file);
      drop(opening);
      if forgot.is_err() {
         save_soon();
      }
      let result = deleted
         .map_err(|err| err.to_string())
         .and_then(|()| {
            forgot.map_err(|err| {
               format!("Deleted {file}, but its settings stay in themes.json for now: {err}")
            })
         })
         .map(|()| format!("Deleted {file}"));
      report(result);
   });
}

/// Checks `bytes` imported as `name` and saves them into the themes folder.
fn save(name: &str, bytes: &[u8]) -> Result<String, String> {
   let theme = import::prepare(name, bytes).map_err(|err| format!("Not imported: {err}"))?;
   let replaced = import::save(&looks::themes_dir(), &theme).map_err(|err| err.to_string())?;
   let verb = if replaced { "Updated" } else { "Imported" };
   Ok(format!("{verb} {}", theme.file))
}

pub(super) fn import_file() {
   std::thread::spawn(|| {
      let Some(path) = phoenix_ui_desktop::pick_path(&phoenix_ui_desktop::Pick::THEME) else {
         return;
      };
      let name = path
         .file_name()
         .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
      // One byte past the cap is enough to refuse it without reading it all.
      let mut bytes = Vec::new();
      let read = std::fs::File::open(&path).and_then(|file| {
         file
            .take(MAX_THEME_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
      });
      let result = match read {
         Ok(_) => save(&name, &bytes),
         Err(err) => Err(format!("Reading {name}: {err}")),
      };
      report(result);
   });
}

/// Asks for a link and imports the theme it serves, over HTTPS only and
/// without Discord's session.
pub(super) fn import_url() {
   crate::modal::open_prompt(crate::modal::Prompt {
      title:     "Theme link (https://.../name.theme.css)".to_owned(),
      on_submit: Arc::new(|url| report(download(&url))),
   });
}

fn download(url: &str) -> Result<String, String> {
   if !url.starts_with("https://") {
      return Err("Theme links must start with https://".to_owned());
   }
   let request = Request {
      url:              url.to_owned(),
      method:           "GET".to_owned(),
      headers:          Vec::new(),
      body:             None,
      follow_redirects: false,
   };
   let response = fetch::send_within(request, |next| next.starts_with("https://"))
      .map_err(|err| format!("Downloading the theme: {err}"))?;
   if !(200..300).contains(&response.status) {
      return Err(format!("Downloading the theme: HTTP {}", response.status));
   }
   save(url, &response.body)
}

const PENCIL_SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\"><path \
                          d=\"M4 16.5 L15.5 5 L19 8.5 L7.5 20 H4Z M16.9 3.6 L18.3 2.2 A1.4 1.4 0 \
                          0 1 20.3 2.2 L21.8 3.7 A1.4 1.4 0 0 1 21.8 5.7 L20.4 7.1Z\"/></svg>";

const TRASH_SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\"><path \
                         d=\"M9 2 H15 V4 H20 V6 H4 V4 H9Z M5.5 7.5 H18.5 L17.4 20.2 A2 2 0 0 1 \
                         15.4 22 H8.6 A2 2 0 0 1 6.6 20.2Z\"/></svg>";

/// Asks before deleting `file`: only importing it again brings it back.
pub(super) fn confirm_delete(file: String) {
   use crate::modal::{
      ModalButton,
      ModalSection,
      PageModalSpec,
   };

   let page_id = Arc::new(OnceLock::<u64>::new());
   let close_id = Arc::clone(&page_id);
   let id = crate::modal::open_page(PageModalSpec {
      title:    format!("Delete {file}?"),
      sections: vec![
         ModalSection::Text {
            title: None,
            text:  "The file is removed from the themes folder. Import it again to get it back."
               .to_owned(),
         },
         ModalSection::Footer(vec![ModalButton {
            label:    "Delete".to_owned(),
            danger:   true,
            primary:  false,
            on_press: Arc::new(move || {
               if let Some(&id) = close_id.get() {
                  crate::modal::close_page(id);
               }
               delete(file.clone());
            }),
         }]),
      ],
   });
   let _ = page_id.set(id);
}

/// The theme watcher applies what the editor saves to the theme in effect.
pub(super) fn edit(file: String) {
   if !phoenix_themes::valid_theme_file(&file) {
      return;
   }
   let path = looks::themes_dir().join(file);
   std::thread::spawn(move || gpui_theme::edit_file(&path));
}

pub(super) fn open_folder() {
   let dir = looks::themes_dir();
   std::thread::spawn(move || gpui_theme::open_dir(&dir));
}

/// The settings dialog on screen.
struct Settings {
   /// The modal page showing it.
   shown:  u64,
   /// What its tree is drawn as, apart from every other page's.
   tree:   u64,
   file:   String,
   /// The theme's name.
   title:  String,
   params: Vec<Param>,
   picked: Picked,
}

static SETTINGS: Mutex<Option<Settings>> = Mutex::new(None);
/// Tree ids for settings dialogs, far above the ones wasm pages count up
/// from 1, so their sliders and fields never meet.
static NEXT_TREE: AtomicU64 = AtomicU64::new(1 << 62);
/// Taken while a settings dialog opens and takes [`SETTINGS`], so two quick
/// clicks can't leave one dialog on screen with the other's settings, and
/// while a theme is deleted, so its dialog can't open past that.
static OPENING: Mutex<()> = Mutex::new(());
/// What was picked and not saved yet, by theme file. A pick leaves once
/// `themes.json` holds it, so a failed save stays here to be tried again.
static UNSAVED: Mutex<BTreeMap<String, Picked>> = Mutex::new(BTreeMap::new());
/// Whether the save worker runs, which takes every pick made meanwhile.
static SAVING: AtomicBool = AtomicBool::new(false);
/// Counts the saves asked for, so the worker sees one asked while it wrote.
static ASKED: AtomicU64 = AtomicU64::new(0);
/// Taken while picks are saved or a deleted theme's are forgotten, so a save
/// in flight can't bring back the settings of a theme just deleted.
static WRITING: Mutex<()> = Mutex::new(());
/// How long a save waits for more picks, so dragging a slider writes
/// `themes.json` a few times a second rather than on every frame.
const SAVE_AFTER: Duration = Duration::from_millis(150);
/// Node keys per parameter, so a key tells which one it belongs to.
const KEYS: u32 = 8;

/// Opens the dialog of `file`'s `@param` settings, read from the file now.
pub(super) fn open_settings(file: String) {
   std::thread::spawn(move || {
      if !crate::modal::hooked() {
         return report(Err(
            "Theme settings need Discord's dialogs, which this build doesn't have".to_owned(),
         ));
      }
      let read = read_contained_theme(&looks::themes_dir(), &file)
         .and_then(|raw| ThemeSpec::parse_file(&file, &raw));
      let spec = match read {
         Ok(spec) if !spec.meta.params.is_empty() => spec,
         Ok(_) => return report(Err(format!("{file} has no settings"))),
         Err(err) => return report(Err(format!("Reading {file}: {err}"))),
      };
      let tree = NEXT_TREE.fetch_add(1, Ordering::Relaxed);
      let opening = OPENING.lock().unwrap_or_else(PoisonError::into_inner);
      // Delete holds the lock until the file is gone: a file still here
      // means delete comes later and closes this dialog.
      if !looks::themes_dir().join(&file).is_file() {
         return report(Err(format!("{file} was deleted")));
      }
      // A pick not saved yet, or being saved, is newer than `themes.json`.
      let unsaved = UNSAVED
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .get(&file)
         .cloned();
      let mut settings = Settings {
         shown: 0,
         tree,
         picked: unsaved.unwrap_or_else(|| mana_theme::theme_settings(&file)),
         title: if spec.meta.name.is_empty() {
            file.clone()
         } else {
            spec.meta.name
         },
         file,
         params: spec.meta.params,
      };
      crate::modal::refill_page_fields();
      let closed: Arc<dyn Fn() + Send + Sync> = Arc::new(move || close(tree));
      settings.shown = crate::modal::open_page_closing(dialog(&settings), Some(closed));
      let older = SETTINGS
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .replace(settings);
      drop(opening);
      if let Some(older) = older {
         crate::modal::recycle_sliders(older.tree);
      }
   });
}

/// Forgets the dialog drawn as `tree` once it closed.
fn close(tree: u64) {
   let mut slot = SETTINGS.lock().unwrap_or_else(PoisonError::into_inner);
   if slot.as_ref().is_some_and(|settings| settings.tree == tree) {
      *slot = None;
   }
   drop(slot);
   crate::modal::recycle_sliders(tree);
   // Closing tries again a save that failed, with no new pick needed.
   if !UNSAVED
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .is_empty()
   {
      save_soon();
   }
}

/// Closes the dialog drawn as `tree`, from its Done button.
fn done(tree: u64) {
   let shown = SETTINGS
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .as_ref()
      .filter(|settings| settings.tree == tree)
      .map(|settings| settings.shown);
   if let Some(shown) = shown {
      crate::modal::close_page(shown);
   }
   close(tree);
}

/// Picks what `event` on the dialog drawn as `tree` says, then draws it
/// again and saves it soon. `reset` puts every setting back to its default.
fn change(tree: u64, event: Option<PageEvent>) {
   let reset = event.is_none();
   let mut slot = SETTINGS.lock().unwrap_or_else(PoisonError::into_inner);
   let Some(settings) = slot.as_mut().filter(|settings| settings.tree == tree) else {
      return;
   };
   let changed = if let Some(event) = event {
      pick(settings, event)
   } else {
      let had = !settings.picked.is_empty();
      settings.picked.clear();
      had
   };
   if !changed {
      return;
   }
   UNSAVED
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .insert(settings.file.clone(), settings.picked.clone());
   let (shown, page) = (settings.shown, dialog(settings));
   drop(slot);
   if reset {
      // The text boxes show what they were created with until refilled.
      crate::modal::refill_page_fields();
   }
   crate::modal::replace_page(shown, page);
   save_soon();
}

/// What `event` picks for one of `settings`' parameters. False when it
/// picks nothing new, as text that isn't a value yet.
fn pick(settings: &mut Settings, event: PageEvent) -> bool {
   let (key, value) = match event {
      PageEvent::Typed(key, text) => (key, Value::String(text)),
      PageEvent::Toggled(key, on) => (key, Value::Bool(on)),
      PageEvent::Pressed(_) | PageEvent::Dismissed => return false,
   };
   let Some(param) = (key / KEYS)
      .checked_sub(1)
      .and_then(|index| settings.params.get(index as usize))
   else {
      return false;
   };
   let value = match (&param.kind, value) {
      (ParamKind::Number { min, max, .. }, Value::String(text)) => {
         let Ok(number) = text.trim().parse::<f64>() else {
            return false;
         };
         // Only a slider snaps: a field keeps what was typed.
         let number = match (min, max) {
            (Some(min), Some(max)) if slides(*min, *max) => snap(number, *min, *max),
            _ => number,
         };
         serde_json::Number::from_f64(number).map(Value::Number)
      },
      (ParamKind::Color { .. }, Value::String(text)) => {
         // Six digits only: "#123" on the way to "#123456" would apply #112233.
         let digits = text.trim();
         let digits = digits.strip_prefix('#').unwrap_or(digits);
         if digits.len() != 6 {
            return false;
         }
         Some(Value::String(format!("#{digits}")))
      },
      (_, value) => Some(value),
   };
   let Some(value) = value.and_then(|value| param.accept(&value)) else {
      return false;
   };
   if param.value(&settings.picked) == value {
      return false;
   }
   settings.picked.insert(param.name.clone(), value);
   true
}

/// Saves what was picked once picks stop for [`SAVE_AFTER`]. One worker
/// saves at a time and takes the picks made while it writes too.
fn save_soon() {
   ASKED.fetch_add(1, Ordering::AcqRel);
   if SAVING.swap(true, Ordering::AcqRel) {
      return;
   }
   std::thread::spawn(|| {
      loop {
         std::thread::sleep(SAVE_AFTER);
         let asked = ASKED.load(Ordering::Acquire);
         save_unsaved();
         if ASKED.load(Ordering::Acquire) != asked {
            continue;
         }
         SAVING.store(false, Ordering::Release);
         // A save asked for between the check and the store saw this worker
         // still running, so it goes on, unless a new worker took over.
         if ASKED.load(Ordering::Acquire) == asked || SAVING.swap(true, Ordering::AcqRel) {
            break;
         }
      }
   });
}

/// Writes every pick [`UNSAVED`] holds. A pick leaves it once saved,
/// unless a newer one for the same theme came meanwhile.
fn save_unsaved() {
   let _turn = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
   let unsaved = UNSAVED
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .clone();
   for (file, picked) in unsaved {
      if let Err(err) = mana_theme::set_theme_settings(&file, picked.clone()) {
         report(Err(format!("Saving {file}'s settings: {err}")));
         continue;
      }
      let mut unsaved = UNSAVED.lock().unwrap_or_else(PoisonError::into_inner);
      if unsaved.get(&file) == Some(&picked) {
         unsaved.remove(&file);
      }
   }
}

/// A slider's step over `min..max`: a hundredth of it.
fn slider_step(min: f64, max: f64) -> f64 {
   (max - min) / 100.0
}

/// `number` on the slider over `min..max`, which sends an f32: snapped to
/// its step, with the decimals the step has and two more, or as many as
/// `min` and `max` are written with, so 0.125..100.125 keeps 1.125.
fn snap(number: f64, min: f64, max: f64) -> f64 {
   let step = slider_step(min, max);
   let snapped = ((number - min) / step).round().mul_add(step, min);
   let places = (decimals(step) + 2)
      .max(written_decimals(min))
      .max(written_decimals(max));
   format!("{snapped:.places$}").parse().unwrap_or(snapped)
}

/// The decimals `number` is written with: 3 for 0.125, 0 for 100.
fn written_decimals(number: f64) -> usize {
   number
      .to_string()
      .split_once('.')
      .map_or(0, |(_, decimals)| decimals.len())
}

/// The decimals it takes to show `step`'s first digit: 1 for 0.25, 3 for
/// 0.001, 0 for 5.
#[expect(
   clippy::cast_possible_truncation,
   clippy::cast_sign_loss,
   reason = "clamped to 0..=400 before the cast"
)]
fn decimals(step: f64) -> usize {
   if step.is_finite() && step > 0.0 {
      (-step.log10()).ceil().clamp(0.0, 400.0) as usize
   } else {
      0
   }
}

/// Whether a slider, which takes f32, can still tell the steps of
/// `min..max` apart: 1..1.00000001 collapses to one value, so it gets a
/// field instead.
fn slider_fits(min: f64, max: f64) -> bool {
   let (low, high) = (single(min), single(max));
   let step = single(slider_step(min, max));
   low.is_finite() && high.is_finite() && low < high && step > 0.0 && low + step > low
}

/// Whether a number over `min..max` gets a slider here rather than a field.
fn slides(min: f64, max: f64) -> bool {
   slider_fits(min, max) && drawn(PageControl::Slider)
}

/// `number` for a field: 1e40 rather than its 41 digits.
fn written(number: f64) -> String {
   let size = number.abs();
   if size >= 1.0e16 || (size > 0.0 && size < 1.0e-6) {
      format!("{number:e}")
   } else {
      number.to_string()
   }
}

/// `number` as a slider takes it.
#[expect(clippy::cast_possible_truncation, reason = "the slider takes f32")]
const fn single(number: f64) -> f32 {
   number as f32
}

/// The dialog of `settings`, a control per parameter showing what is picked.
fn dialog(settings: &Settings) -> crate::modal::PageModalSpec {
   let mut root = node(0, PageKind::Column {
      gap:   Space::Lg,
      align: Align::Stretch,
   });
   for (index, param) in (1..).zip(&settings.params) {
      root
         .children
         .push(setting(index * KEYS, param, &param.value(&settings.picked)));
   }
   let tree = settings.tree;
   let on_event: Arc<dyn Fn(PageEvent) + Send + Sync> =
      Arc::new(move |event| change(tree, Some(event)));
   crate::modal::PageModalSpec {
      title:    settings.title.clone(),
      sections: vec![
         crate::modal::ModalSection::Tree {
            page: tree,
            root,
            on_event,
         },
         crate::modal::ModalSection::Dialog {
            subtitle: Some("Changes show right away and stay with this theme.".to_owned()),
            size:     DialogSize::Small,
         },
         crate::modal::ModalSection::Footer(vec![
            crate::modal::ModalButton {
               label:    "Reset".to_owned(),
               danger:   false,
               primary:  false,
               on_press: Arc::new(move || change(tree, None)),
            },
            crate::modal::ModalButton {
               label:    "Done".to_owned(),
               danger:   false,
               primary:  true,
               on_press: Arc::new(move || done(tree)),
            },
         ]),
      ],
   }
}

/// `param`'s label and control, its nodes keyed from `key`.
fn setting(key: u32, param: &Param, value: &Value) -> PageNode {
   let control = match &param.kind {
      ParamKind::Switch { .. } => {
         // A switch row carries its own label.
         return node(key + 1, PageKind::Toggle {
            label: param.label.clone(),
            on:    value.as_bool().unwrap_or_default(),
         });
      },
      ParamKind::Number {
         min: Some(min),
         max: Some(max),
         ..
      } if slides(*min, *max) => {
         node(key + 1, PageKind::Slider {
            min:   single(*min),
            max:   single(*max),
            step:  single(slider_step(*min, *max)),
            value: single(value.as_f64().unwrap_or(*min)),
            marks: Vec::new(),
         })
      },
      ParamKind::Number { default, .. } => {
         field(
            key + 1,
            value.as_f64().map_or_else(String::new, written),
            written(*default),
         )
      },
      ParamKind::Color { default } => {
         let hex = value.as_str().unwrap_or_default().to_owned();
         let [r, g, b] = parse_hex(&hex).unwrap_or(*default);
         let mut row = node(key + 2, PageKind::Row {
            gap:   Space::Sm,
            align: Align::Center,
            wrap:  false,
         });
         // The swatch shows the color where this build has Discord's badge.
         if drawn(PageControl::Badge) {
            row.children.push(node(key + 3, PageKind::Badge {
               text:  hex.clone(),
               color: Some(u32::from_be_bytes([0, r, g, b])),
            }));
         }
         row.children.push(field(key + 1, hex, to_hex(*default)));
         row
      },
      ParamKind::Select { options } => {
         let entries = options
            .iter()
            .map(|option| {
               SelectEntry {
                  value: option.clone(),
                  label: option.clone(),
               }
            })
            .collect();
         let selected = value.as_str().map(str::to_owned);
         // A few options read best side by side, as Discord lays them out,
         // where this build has its segmented control.
         let kind = if options.len() <= 3 && drawn(PageControl::Segmented) {
            PageKind::Segmented { entries, selected }
         } else {
            PageKind::Select { entries, selected }
         };
         node(key + 1, kind)
      },
   };
   let mut column = node(key, PageKind::Column {
      gap:   Space::Xs,
      align: Align::Stretch,
   });
   column.children = vec![
      node(key + 4, PageKind::Text {
         text:  param.label.clone(),
         style: TextStyle::Label,
         color: None,
      }),
      control,
   ];
   column
}

/// A text box holding `text`, or `text` alone where this build can't draw
/// one, so the setting still shows its value instead of a bare label.
fn field(key: u32, text: String, placeholder: String) -> PageNode {
   if crate::modal::has_entities() {
      node(key, PageKind::Input {
         text,
         placeholder,
         search: false,
         multiline: false,
      })
   } else {
      let value = if text.is_empty() { placeholder } else { text };
      node(key, PageKind::Text {
         text:  format!("{value} (this Discord build can't edit it here)"),
         style: TextStyle::Muted,
         color: None,
      })
   }
}

/// Whether this Discord build draws `control`, which a setting otherwise
/// swaps for a field or a select, as a plugin's page would.
fn drawn(control: PageControl) -> bool {
   crate::Desktop.page_control(control).is_ok()
}

const fn node(key: u32, kind: PageKind) -> PageNode {
   PageNode {
      key,
      kind,
      children: Vec::new(),
   }
}

/// The import buttons and the last action's result, then a card per theme.
pub(super) fn render_tab(b: &Builder, root: RawDiv) -> RawDiv {
   let supported = mana_theme::is_supported();
   let root = super::general::section(
      b,
      root,
      "Themes",
      "One theme shows at a time. Turning it off brings back Discord's colors.",
   );
   let root = b.push_div(root, toolbar(b, supported));
   let active = looks::active_file();
   let cards = gpui_theme::list(&looks::themes_dir())
      .into_iter()
      .map(|theme| card(b, theme, active.as_deref(), supported))
      .collect();
   b.push_div(
      root,
      grid(
         b,
         cards,
         "Import a .theme.css file or link, or put one in the themes folder.",
      ),
   )
}

/// What the switches do, the import and folder buttons, and the last
/// action's result.
fn toolbar(b: &Builder, supported: bool) -> RawDiv {
   let mut bar = b.card(10.0, 12.0, 10.0, 0.22);
   let mut row = b.h_row(10.0, true);
   let mut actions = b.h_row(6.0, false);
   for (id, label, variant, action) in [
      (
         "sunbird-theme-import-file",
         "+ File",
         BtnVariant::Secondary,
         Action::ImportThemeFile,
      ),
      (
         "sunbird-theme-import-url",
         "+ URL",
         BtnVariant::Secondary,
         Action::ImportThemeUrl,
      ),
      (
         "sunbird-theme-folder",
         "Open Folder",
         BtnVariant::Secondary,
         Action::OpenThemesFolder,
      ),
   ] {
      actions = b.push_button(actions, id, label, variant, BtnSize::Small, action);
   }
   row = b.push_div(row, actions);
   bar = b.push_div(bar, row);

   let notice = NOTICE
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .as_ref()
      .map(|notice| {
         match notice {
            Notice::Done(text) => (text.clone(), b.theme.positive),
            Notice::Failed(text) => (text.clone(), b.theme.danger),
         }
      });
   let unsupported = (!supported).then(|| {
      (
         "This Discord build can't be themed, so themes can be managed but not shown.".to_owned(),
         b.theme.danger,
      )
   });
   for (text, color) in unsupported.into_iter().chain(notice) {
      if let Some(line) = b.text_line(&text, color, 13.0) {
         bar = b.push_div(bar, line);
      }
   }
   bar
}

/// A theme's name, description, author and file, with its delete button and
/// switch.
fn card(b: &Builder, theme: ThemeFile, active: Option<&str>, supported: bool) -> RawDiv {
   let mut desc = theme.description.unwrap_or_default();
   for part in theme
      .author
      .map(|author| format!("by {author}"))
      .into_iter()
      .chain([theme.file.clone()])
   {
      if !desc.is_empty() {
         desc.push_str(" · ");
      }
      desc.push_str(&part);
   }
   let text = card_text(b, &theme.name, &desc, None);
   let mut controls = b.h_row(8.0, false);
   if theme.settings
      && let Some(gear) = b.icon_button(
         GEAR_SVG,
         "\u{2699}",
         Action::ThemeSettings(theme.file.clone()),
      )
   {
      controls = b.push_div(controls, gear);
   }
   for (svg, fallback, color, action) in [
      (PENCIL_SVG, "Edit", b.theme.muted, Action::EditTheme(theme.file.clone())),
      (TRASH_SVG, "Delete", b.theme.danger, Action::DeleteTheme(theme.file.clone())),
   ] {
      if let Some(icon) = b.tinted_icon_button(svg, fallback, color, action) {
         controls = b.push_div(controls, icon);
      }
   }
   if supported {
      controls = b.push_div(
         controls,
         b.switch_row(
            &format!("sunbird-theme-{}", theme.file),
            "",
            None,
            active == Some(theme.file.as_str()),
            Action::ToggleTheme(theme.file),
         ),
      );
   }
   frame(b, text, controls)
}

#[cfg(test)]
mod tests {
   use super::{
      decimals,
      slider_fits,
      snap,
      written,
      written_decimals,
   };

   #[test]
   fn fields_write_huge_and_tiny_numbers_short() {
      assert_eq!(written(1.0e40), "1e40");
      assert_eq!(written(-5.0e-7), "-5e-7");
      assert_eq!(written(1.5), "1.5");
      assert_eq!(written(0.0), "0");
   }

   #[test]
   fn slider_values_keep_their_step_decimals() {
      assert_eq!(decimals(0.25), 1);
      assert_eq!(decimals(0.001), 3);
      assert_eq!(decimals(5.0), 0);
      assert_eq!(decimals(0.0), 0);
      // What a slider over 0..1 sends for 0.3.
      assert!((snap(f64::from(0.3_f32), 0.0, 1.0) - 0.3).abs() < f64::EPSILON);
      assert!((snap(12.0, 0.0, 100.0) - 12.0).abs() < f64::EPSILON);
      // A tiny range keeps its values rather than rounding them to zero.
      let tiny = snap(0.000_000_05, 0.0, 0.000_000_1);
      assert!((tiny - 0.000_000_05).abs() < 1.0e-18);
      // A range that starts off the step keeps the decimals it starts with.
      assert!((snap(1.125, 0.125, 100.125) - 1.125).abs() < f64::EPSILON);
      assert_eq!(written_decimals(0.125), 3);
      assert_eq!(written_decimals(100.0), 0);
   }

   #[test]
   fn sliders_need_ranges_f32_can_tell_apart() {
      assert!(slider_fits(0.0, 1.0));
      assert!(slider_fits(0.0, 0.000_000_01));
      // Both ends round to the same f32.
      assert!(!slider_fits(1.0, 1.000_000_01));
      assert!(!slider_fits(0.0, f64::MAX));
   }
}
