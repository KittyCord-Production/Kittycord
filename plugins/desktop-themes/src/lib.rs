use std::cell::RefCell;

use sunbird::plugin::{
   appearance::{
      Look,
      LookError,
      apply_theme,
      open_themes_folder,
      theme_css,
      themes,
   },
   log::{
      Level,
      write,
   },
   settings::{
      Choice,
      Kind,
      Select,
      Spec,
      Value,
      define,
      get,
   },
};

/// Background tertiary, secondary, primary and elevated, then accent, text, muted text, border.
const PRESETS: [(&str, bool, [&str; 8]); 3] = [
   ("Midnight", false, [
      "#0b0d14", "#0f121c", "#141825", "#191e2e", "#7289da", "#eef1fa", "#9ba5c0", "#252c42",
   ]),
   ("Catppuccin Mocha", false, [
      "#11111b", "#181825", "#1e1e2e", "#313244", "#cba6f7", "#cdd6f4", "#a6adc8", "#45475a",
   ]),
   ("Catppuccin Latte", true, [
      "#dce0e8", "#e6e9ef", "#eff1f5", "#ccd0da", "#8839ef", "#4c4f69", "#6c6f85", "#bcc0cc",
   ]),
];

const VARIABLES: [&str; 8] = [
   "bg-tertiary",
   "bg-secondary",
   "bg-primary",
   "bg-elevated",
   "accent-color",
   "text-normal",
   "text-muted",
   "ui-border-color",
];

thread_local! {
   static SHOWN: RefCell<Option<Look>> = const { RefCell::new(None) };
}

fn css(light: bool, colors: &[&str; 8]) -> String {
   let mut css = String::from(if light { "/* @mode light */ :root {" } else { ":root {" });
   for (name, color) in VARIABLES.iter().zip(colors) {
      css.push_str(&format!(" --{name}: {color};"));
   }
   css.push_str(" }");
   css
}

fn apply(theme: &str) {
   let look = if let Some(file) = theme.strip_prefix("file:") {
      apply_theme(file).map(Some)
   } else if let Some((_, light, colors)) = PRESETS.iter().find(|(name, ..)| *name == theme) {
      theme_css(&css(*light, colors)).map(Some)
   } else {
      Ok(None)
   };
   // The old look goes first, so dropping it cannot take back the new one.
   SHOWN.set(None);
   match look {
      Ok(look) => SHOWN.set(look),
      Err(LookError::Failed(why)) => write(Level::Warn, &why),
      Err(LookError::NotOnThisPlatform) => {},
   }
}

fn define_page(files: Vec<Choice>) {
   let mut options = vec![Choice {
      value: "off".to_owned(),
      label: "Off".to_owned(),
   }];
   options.extend(PRESETS.iter().map(|(name, ..)| {
      Choice {
         value: (*name).to_owned(),
         label: (*name).to_owned(),
      }
   }));
   options.extend(files);
   define(&[
      Spec {
         key:         "theme".to_owned(),
         title:       "Theme".to_owned(),
         description: Some(
            "A preset, or a .theme.css file from the themes folder (reload plugins after adding \
             one)"
               .to_owned(),
         ),
         kind:        Kind::Select(Select {
            options,
            default: "off".to_owned(),
         }),
      },
      Spec {
         key:         "openThemesDir".to_owned(),
         title:       "Open themes folder".to_owned(),
         description: None,
         kind:        Kind::Button(None),
      },
   ]);
}

fn chosen() -> String {
   match get("theme") {
      Value::Text(theme) => theme,
      _ => "off".to_owned(),
   }
}

struct DesktopThemes;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [],
   description: "Live .theme.css themes on Desktop Phoenix",
   version: "0.2.0",
   author: "sh-ayu",
)]
impl Plugin for DesktopThemes {
   async fn init() -> Result<(), String> {
      let files = match themes() {
         Ok(files) => files,
         Err(_) => {
            write(Level::Info, "this Discord build can't be themed");
            return Ok(());
         },
      };
      define_page(
         files
            .into_iter()
            .map(|theme| {
               Choice {
                  value: format!("file:{}", theme.file),
                  label: theme.name,
               }
            })
            .collect(),
      );
      apply(&chosen());
      Ok(())
   }

   async fn setting_changed(key: String, value: Value) {
      if let ("theme", Value::Text(theme)) = (key.as_str(), value) {
         apply(&theme);
      }
   }

   async fn setting_pressed(key: String) {
      if key == "openThemesDir" {
         let _ = open_themes_folder();
      }
   }
}
