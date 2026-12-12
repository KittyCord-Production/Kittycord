//! Checks a theme a user imports from a file or a link and saves it into the
//! themes folder under a safe name.

use std::{
   fs,
   io::{
      self,
      Write as _,
   },
   path::Path,
};

use crate::{
   spec::ThemeSpec,
   store::valid_theme_file,
};

/// The largest theme accepted. Real themes are a few kilobytes of variables.
pub const MAX_THEME_BYTES: usize = 1 << 20;

/// File stems longer than this are cut, so a long URL cannot make a name the
/// file system refuses.
const MAX_STEM: usize = 64;

#[derive(Debug, flub::Error)]
pub enum ImportError {
   #[error("the theme is larger than {MAX_THEME_BYTES} bytes")]
   TooLarge,
   #[error("the theme is not UTF-8 text")]
   NotUtf8,
   #[error("{reason}")]
   Invalid { reason: String },
   #[error("the theme sets no colors Kittycord can apply")]
   NoTokens,
   #[error("saving {file}: {source}")]
   Save {
      file:   String,
      #[source]
      source: io::Error,
   },
   #[error("deleting {file}: {source}")]
   Delete {
      file:   String,
      #[source]
      source: io::Error,
   },
   #[error("{file} is not a theme file name")]
   BadName { file: String },
}

/// A theme that parsed and themes something, ready to save as `file`.
#[derive(Debug)]
pub struct Imported {
   pub file: String,
   pub text: String,
   pub spec: ThemeSpec,
}

/// The file name a link or a picked path ends in, without its query or
/// fragment.
#[must_use]
pub fn source_name(source: &str) -> &str {
   let end = source.find(['?', '#']).unwrap_or(source.len());
   let path = &source[..end];
   path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Keeps letters, digits, `-` and `_`, turns spaces and dots into single
/// dashes, and drops everything else.
fn slug(text: &str) -> String {
   let mut out = String::new();
   for c in text.chars() {
      if c.is_alphanumeric() || c == '_' {
         out.push(c);
      } else if matches!(c, '-' | ' ' | '.') && !out.is_empty() && !out.ends_with('-') {
         out.push('-');
      }
   }
   let trimmed = out.trim_matches(['-', '_']);
   let mut cut = trimmed
      .char_indices()
      .nth(MAX_STEM)
      .map_or(trimmed, |(at, _)| &trimmed[..at]);
   cut = cut.trim_end_matches(['-', '_']);
   cut.to_owned()
}

/// Whether `name` holds a JSON manifest rather than a stylesheet.
fn is_json(name: &str) -> bool {
   name.to_ascii_lowercase().ends_with(".json")
}

/// A safe `<stem>.theme.css` or `<stem>.theme.json` name for a theme imported
/// as `name`, falling back to the theme's own `@name` and then to `theme`.
#[must_use]
pub fn theme_file_name(name: &str, meta_name: &str) -> String {
   let lower = name.to_ascii_lowercase();
   let stem_len = [".theme.css", ".theme.json", ".css", ".json"]
      .iter()
      .find(|ext| lower.ends_with(*ext))
      .map_or(name.len(), |ext| name.len() - ext.len());
   let ext = if is_json(name) {
      "theme.json"
   } else {
      "theme.css"
   };
   let stem = [&name[..stem_len], meta_name]
      .into_iter()
      .map(slug)
      .find(|stem| !stem.is_empty())
      .unwrap_or_else(|| "theme".to_owned());
   format!("{stem}.{ext}")
}

/// Parses `bytes` imported as `name` (a file name or link) and names it, or
/// says why it is not a theme.
pub fn prepare(name: &str, bytes: &[u8]) -> Result<Imported, ImportError> {
   if bytes.len() > MAX_THEME_BYTES {
      return Err(ImportError::TooLarge);
   }
   let text = std::str::from_utf8(bytes).map_err(|_| ImportError::NotUtf8)?;
   let name = source_name(name);
   let kind = if is_json(name) {
      "import.theme.json"
   } else {
      "import.theme.css"
   };
   let spec =
      ThemeSpec::parse_file(kind, text).map_err(|reason| ImportError::Invalid { reason })?;
   if !spec.is_active() {
      return Err(ImportError::NoTokens);
   }
   let file = theme_file_name(name, &spec.meta.name);
   Ok(Imported {
      file,
      text: text.to_owned(),
      spec,
   })
}

/// Writes `theme` into `dir` through a temporary file, replacing a theme of
/// the same name. Returns whether one was replaced.
pub fn save(dir: &Path, theme: &Imported) -> Result<bool, ImportError> {
   let file = &theme.file;
   if !valid_theme_file(file) {
      return Err(ImportError::BadName { file: file.clone() });
   }
   let saving = |source| {
      ImportError::Save {
         file: file.clone(),
         source,
      }
   };
   fs::create_dir_all(dir).map_err(saving)?;
   let target = dir.join(file);
   let replaced = target.is_file();
   let tmp = dir.join(format!(".{file}.{}.tmp", std::process::id()));
   let written = fs::File::create(&tmp).and_then(|mut out| {
      out.write_all(theme.text.as_bytes())?;
      out.sync_all()
   });
   if let Err(err) = written.and_then(|()| fs::rename(&tmp, &target)) {
      let _ = fs::remove_file(&tmp);
      return Err(saving(err));
   }
   Ok(replaced)
}

/// Removes theme `file` from `dir`.
pub fn delete(dir: &Path, file: &str) -> Result<(), ImportError> {
   if !valid_theme_file(file) {
      return Err(ImportError::BadName {
         file: file.to_owned(),
      });
   }
   fs::remove_file(dir.join(file)).map_err(|source| {
      ImportError::Delete {
         file: file.to_owned(),
         source,
      }
   })
}

#[cfg(test)]
mod tests {
   use std::time::{
      SystemTime,
      UNIX_EPOCH,
   };

   use super::*;
   use crate::store::list_themes;

   const DRACULA: &str = "/**\n * @name Dracula\n * @author zeno\n * @description Dark purple\n \
                          */\n:root { --bg-primary: #282a36; }";

   #[test]
   fn names_imports_safely() {
      assert_eq!(
         source_name("https://x.dev/a/b/nord.theme.css?raw=1#top"),
         "nord.theme.css"
      );
      assert_eq!(source_name("C:\\Users\\me\\My Theme.css"), "My Theme.css");
      assert_eq!(theme_file_name("nord.theme.css", "Nord"), "nord.theme.css");
      assert_eq!(theme_file_name("My Theme.css", ""), "My-Theme.theme.css");
      assert_eq!(
         theme_file_name("solar.v2.THEME.JSON", ""),
         "solar-v2.theme.json"
      );
      assert_eq!(
         theme_file_name("../../etc.css", "Fallback"),
         "etc.theme.css"
      );
      assert_eq!(
         theme_file_name(".css", "Catppuccin Mocha"),
         "Catppuccin-Mocha.theme.css"
      );
      assert_eq!(theme_file_name("", "!!!"), "theme.theme.css");
      assert_eq!(theme_file_name("main", ""), "main.theme.css");
      let long = theme_file_name(&"a".repeat(300), "");
      assert_eq!(long.len(), MAX_STEM + ".theme.css".len());
      for name in [
         "../x.css",
         "a/b.css",
         "-.css",
         "x\0y.css",
         ". .css",
         "日本.css",
      ] {
         assert!(valid_theme_file(&theme_file_name(name, "")), "{name}");
      }
   }

   #[test]
   fn reads_metadata_and_refuses_non_themes() {
      let theme = prepare("https://example.com/raw/dracula.css", DRACULA.as_bytes())
         .expect("dracula parses");
      assert_eq!(theme.file, "dracula.theme.css");
      assert_eq!(theme.spec.meta.name, "Dracula");
      assert_eq!(theme.spec.meta.author.as_deref(), Some("zeno"));
      assert_eq!(theme.spec.meta.description.as_deref(), Some("Dark purple"));

      let unnamed = prepare("https://example.com/raw", DRACULA.as_bytes()).expect("unnamed");
      assert_eq!(unnamed.file, "raw.theme.css");

      assert!(matches!(
         prepare("a.css", b"body { color: red }"),
         Err(ImportError::NoTokens)
      ));
      assert!(matches!(
         prepare("a.css", &[0xFF, 0xFE]),
         Err(ImportError::NotUtf8)
      ));
      assert!(matches!(
         prepare("a.theme.json", b"{"),
         Err(ImportError::Invalid { .. })
      ));
      assert!(
         prepare(
            "unsupported.json",
            br##"{"spec":2,"semanticColors":{"TEXT_NORMAL":["#fff"]},"rawColors":{"RED":"#f00"}}"##,
         )
         .is_err()
      );
      let huge = vec![b' '; MAX_THEME_BYTES + 1];
      assert!(matches!(
         prepare("a.css", &huge),
         Err(ImportError::TooLarge)
      ));

      let json = prepare(
         "nord.json",
         br##"{"name":"Nord","tokens":{"bg-primary":"#2e3440"}}"##,
      )
      .expect("json manifest");
      assert_eq!(json.file, "nord.theme.json");
   }

   #[test]
   fn saves_lists_and_deletes() {
      let stamp = SystemTime::now()
         .duration_since(UNIX_EPOCH)
         .expect("clock")
         .as_nanos();
      let dir = std::env::temp_dir().join(format!(
         "phoenix-themes-import-{}-{stamp}",
         std::process::id()
      ));
      let themes = dir.join("themes");

      let theme = prepare("dracula.theme.css", DRACULA.as_bytes()).expect("parses");
      assert!(!save(&themes, &theme).expect("first save"));
      assert!(save(&themes, &theme).expect("second save"));
      let listed = list_themes(&themes);
      assert_eq!(listed.len(), 1);
      assert_eq!(listed[0].file, "dracula.theme.css");
      assert_eq!(listed[0].meta.name, "Dracula");
      assert_eq!(listed[0].meta.author.as_deref(), Some("zeno"));

      assert!(matches!(
         delete(&themes, "../themes.json"),
         Err(ImportError::BadName { .. })
      ));
      delete(&themes, "dracula.theme.css").expect("delete");
      assert_eq!(list_themes(&themes).len(), 0);
      assert!(matches!(
         delete(&themes, "dracula.theme.css"),
         Err(ImportError::Delete { .. })
      ));

      let _ = fs::remove_dir_all(&dir);
   }
}
