use std::cell::RefCell;

use sunbird::plugin::{
   appearance::{
      Face,
      Look,
      LookError,
      fonts,
      import_font,
      restart,
      set_face,
      set_fonts,
   },
   log::{
      Level,
      write,
   },
   settings::{
      self,
      Kind,
      Select,
      Spec,
      Value,
      define,
      get,
   },
   storage,
   ui::{
      Choice,
      choose,
      toast,
   },
};

/// The two font slots desktop has, by setting and storage key.
const SLOTS: [(&str, &str); 2] = [("main", "Main font"), ("mono", "Code font")];

thread_local! {
   static FAMILIES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
   static SHOWN: RefCell<Option<Look>> = const { RefCell::new(None) };
}

fn failed(err: &LookError) {
   if let LookError::Failed(why) = err {
      write(Level::Warn, why);
      toast(why);
   }
}

fn row(label: &str) -> Choice {
   Choice {
      label:  label.to_owned(),
      icon:   None,
      danger: false,
   }
}

/// Storage holds JSON, so a family is kept as a JSON string.
fn quoted(text: &str) -> String {
   format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

fn unquoted(json: &str) -> Option<String> {
   let inner = json.strip_prefix('"')?.strip_suffix('"')?;
   Some(inner.replace("\\\"", "\"").replace("\\\\", "\\"))
}

fn show_fonts() {
   let picked = |slot| {
      storage::get(slot)
         .as_deref()
         .and_then(unquoted)
         .unwrap_or_default()
   };
   let look = set_fonts(&picked("main"), &picked("mono"));
   SHOWN.set(None);
   match look {
      Ok(look) => SHOWN.set(Some(look)),
      Err(err) => failed(&err),
   }
}

/// The setting holds the search, and the family picked from its matches is stored.
async fn search(slot: &str, query: &str) {
   let wanted = query.trim().to_lowercase();
   if wanted.is_empty() {
      storage::delete(slot);
      return show_fonts();
   }
   let matches = FAMILIES.with_borrow(|families| {
      families
         .iter()
         .find(|name| name.to_lowercase() == wanted)
         .map_or_else(
            || {
               families
                  .iter()
                  .filter(|name| name.to_lowercase().contains(&wanted))
                  .cloned()
                  .collect()
            },
            |exact| vec![exact.clone()],
         )
   });
   let font = match matches.as_slice() {
      [] => {
         let _ = choose(
            Some("No fonts found".to_owned()),
            Some(query.to_owned()),
            vec![row("OK")],
         )
         .await;
         return;
      },
      [only] => only.clone(),
      many => {
         let shown = &many[..many.len().min(30)];
         let rows = shown.iter().map(|name| row(name)).collect();
         let title = format!("{} fonts", many.len());
         let Some(index) = choose(Some(title), None, rows).await else {
            return;
         };
         let Some(font) = shown.get(index as usize) else {
            return;
         };
         font.clone()
      },
   };
   let _ = storage::set(slot, &quoted(&font));
   show_fonts();
}

fn define_desktop() {
   define(
      &SLOTS
         .map(|(key, title)| {
            Spec {
               key:         key.to_owned(),
               title:       title.to_owned(),
               description: Some("Font name to search for, empty for default".to_owned()),
               kind:        Kind::Text(String::new()),
            }
         }),
   );
}

fn define_phone() {
   let option = |value: &str, label: &str| {
      settings::Choice {
         value: value.to_owned(),
         label: label.to_owned(),
      }
   };
   define(&[
      Spec {
         key:         "font".to_owned(),
         title:       "Font".to_owned(),
         description: Some("Discord's default text on Android.".to_owned()),
         kind:        Kind::Select(Select {
            options: vec![
               option("discord", "Discord"),
               option("system", "System"),
               option("imported", "Imported font"),
            ],
            default: "discord".to_owned(),
         }),
      },
      Spec {
         key:         "import".to_owned(),
         title:       "Import font".to_owned(),
         description: Some("Choose a TTF or OTF file and use it.".to_owned()),
         kind:        Kind::Button(None),
      },
   ]);
}

fn face(value: &str) -> Face {
   match value {
      "system" => Face::System,
      "imported" => Face::Imported,
      _ => Face::Discord,
   }
}

/// Text already on screen keeps its font until Discord restarts, so a live pick offers one.
async fn select(face: Face, live: bool) {
   if let Err(err) = set_face(face).await {
      return failed(&err);
   }
   if !live {
      return;
   }
   let picked = choose(
      Some("Restart Discord?".to_owned()),
      Some("Restart to use the new font everywhere.".to_owned()),
      vec![row("Restart"), row("Later")],
   )
   .await;
   if picked == Some(0)
      && let Err(err) = restart()
   {
      failed(&err);
   }
}

struct FontChanger;

#[sunbird_sdk::plugin(
   platform: ["android", "desktop"],
   grants: [],
   description: "Change Discord's fonts on desktop or import a font on Android",
   version: "0.2.0",
   author: "klfnn",
)]
impl Plugin for FontChanger {
   async fn init() -> Result<(), String> {
      match fonts() {
         Ok(families) => {
            FAMILIES.set(families);
            define_desktop();
            show_fonts();
         },
         Err(LookError::NotOnThisPlatform) => {
            define_phone();
            if let Value::Text(saved) = get("font")
               && saved != "discord"
            {
               select(face(&saved), false).await;
            }
         },
         Err(err) => failed(&err),
      }
      Ok(())
   }

   async fn setting_changed(key: String, value: Value) {
      let Value::Text(text) = value else {
         return;
      };
      match key.as_str() {
         "font" => select(face(&text), true).await,
         slot @ ("main" | "mono") => search(slot, &text).await,
         _ => {},
      }
   }

   async fn setting_pressed(key: String) {
      if key != "import" {
         return;
      }
      match import_font().await {
         Ok(true) => select(Face::Imported, true).await,
         Ok(false) => {},
         Err(err) => failed(&err),
      }
   }
}
