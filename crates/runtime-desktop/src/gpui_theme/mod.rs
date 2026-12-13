//! Theme file helpers and cross-platform `--radius-scale` Scene hook.
//!
//! Color theming is handled natively through [`crate::mana_theme`] (Discord's
//! `SemanticColors` table). This module keeps the `gpui::Scene` draw hook
//! for scaling corner radii and repairing split quad masks when a theme sets
//! `--radius-scale`. Geometry is restored around `draw` so re-presented scenes
//! never compound-scale.

use std::path::{
   Path,
   PathBuf,
};

use phoenix_hook::image::Image;

mod geometry;
mod radius;

/// Whether native libraries' draw callbacks run, as the renderer draw is
/// hooked.
pub fn draw_hooked() -> bool {
   radius::DRAW_HOOKED.load(std::sync::atomic::Ordering::Acquire)
}

/// Installs the cross-platform `--radius-scale` Scene hook during `prepare()`.
pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   radius::install(image, ix);
}

#[must_use]
pub fn is_supported() -> bool {
   crate::mana_theme::is_supported()
}

/// Applies `.theme.css` text live. Returns whether it themes anything.
pub fn set_css(css: &str) -> bool {
   crate::mana_theme::set_css(css)
}

pub fn clear() {
   crate::mana_theme::forget_saved();
   crate::mana_theme::restore_persisted();
}

/// A `.theme.css` or `.theme.json` file in the themes folder.
pub struct ThemeFile {
   pub file:        String,
   pub name:        String,
   pub description: Option<String>,
   pub author:      Option<String>,
   /// Whether it gives settings with `@param` tags.
   pub settings:    bool,
}

/// `*.theme.css` and `*.theme.json` files in `dir`, named by their metadata.
#[must_use]
pub fn list(dir: &Path) -> Vec<ThemeFile> {
   phoenix_themes::list_themes(dir)
      .into_iter()
      .map(|entry| {
         ThemeFile {
            file:        entry.file,
            name:        entry.meta.name,
            description: entry.meta.description,
            author:      entry.meta.author,
            settings:    !entry.meta.params.is_empty(),
         }
      })
      .collect()
}

/// Opens the file at `path` in the system's text editor (`open -t` on macOS,
/// the `.css` handler elsewhere), waiting like [`open_dir`].
pub fn edit_file(path: &Path) {
   let mut opener = if cfg!(windows) {
      std::process::Command::new("explorer")
   } else if cfg!(target_os = "macos") {
      let mut open = std::process::Command::new("open");
      open.arg("-t");
      open
   } else {
      std::process::Command::new("xdg-open")
   };
   let _ = opener.arg(path).status();
}

/// Opens `dir` in the file manager. It waits for the opener, which exits once
/// the file manager starts, so the opener is reaped instead of staying a
/// zombie until Discord exits; every caller runs it on its own thread.
pub fn open_dir(dir: &Path) {
   let _ = std::fs::create_dir_all(dir);
   let opener = if cfg!(windows) {
      "explorer"
   } else if cfg!(target_os = "macos") {
      "open"
   } else {
      "xdg-open"
   };
   let _ = std::process::Command::new(opener)
      .arg(PathBuf::from(dir))
      .status();
}
