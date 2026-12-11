//! Keeps a theme with a background shader from leaving Discord see-through.
//!
//! Such a theme makes its surfaces translucent for shader-background's
//! shader under them. Where nothing draws there, GPUI's window clears to
//! transparent and the desktop shows through, so [`drawn`] lets
//! `mana_theme` show the surfaces opaque until a native library says it
//! draws, and [`check`] tells the user once why none does.

use std::{
   collections::BTreeSet,
   sync::{
      Mutex,
      PoisonError,
   },
};

use phoenix_runtime::native::{
   self,
   Backdrop,
};

use crate::notices;

/// The plugin that draws theme background shaders.
const SHADER_PLUGIN: &str = "shader-background";

/// Why no shader draws, each shown once a run.
static SHOWN: Mutex<BTreeSet<Reason>> = Mutex::new(BTreeSet::new());

/// Whether a native library draws behind the window, so translucent
/// surfaces have something opaque under them.
pub fn drawn() -> bool {
   native::backdrop() == Backdrop::Drawn
}

/// After a native library said whether it draws, or the user answered its
/// plugin's native code question.
pub fn changed() {
   crate::mana_theme::backdrop_changed();
   check();
}

/// [`check`] on a thread of its own, for callers that hold Discord's UI
/// thread or a theme lock.
pub fn check_soon() {
   if let Err(err) = std::thread::Builder::new()
      .name("sunbird-backdrop-check".to_owned())
      .spawn(check)
   {
      log::warn!("backdrop: {err}");
   }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Reason {
   /// shader-background is off or not installed.
   PluginOff,
   /// The user didn't let shader-background run its native code.
   Declined,
   /// shader-background failed to start, with its error.
   Failed(String),
   /// Its library stopped drawing, with the reason it gave.
   Stopped(String),
}

impl Reason {
   fn body(&self) -> String {
      let why = match self {
         Self::PluginOff => {
            "shader-background is off, and it draws this theme's background shader.".to_owned()
         },
         Self::Declined => {
            "shader-background's native code isn't allowed, and it draws this theme's background \
             shader."
               .to_owned()
         },
         Self::Failed(err) => format!("shader-background didn't start: {err}"),
         Self::Stopped(reason) => format!("The background shader stopped drawing. {reason}"),
      };
      format!("{why} Until it draws, the theme shows its surfaces opaque.")
   }
}

/// Why no shader draws under the theme showing, when one should and a
/// reason is known. `None` while one draws or is still starting.
fn reason() -> Option<Reason> {
   if !crate::mana_theme::background_shader() || drawn() {
      return None;
   }
   let plugin = phoenix_runtime::plugins()
      .into_iter()
      .find(|plugin| plugin.name == SHADER_PLUGIN);
   let Some(plugin) = plugin.filter(|plugin| plugin.state.is_on()) else {
      return Some(Reason::PluginOff);
   };
   if native::declined(SHADER_PLUGIN) {
      return Some(Reason::Declined);
   }
   if let Some(err) = plugin.state.error() {
      return Some(Reason::Failed(err.to_owned()));
   }
   match native::backdrop() {
      Backdrop::Stopped(reason) => Some(Reason::Stopped(reason)),
      Backdrop::Drawn | Backdrop::Waiting => None,
   }
}

/// Shows why the theme's background shader doesn't draw, once a run for each
/// reason, in a banner that stays until it is closed.
pub fn check() {
   let Some(reason) = reason() else {
      return;
   };
   if !SHOWN
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .insert(reason.clone())
   {
      return;
   }
   log::info!("backdrop: {}", reason.body());
   let actions = match reason {
      Reason::Declined => {
         vec![notices::NoticeAction::new(
            "Allow Native Code",
            true,
            || {
               native::ask_again(SHADER_PLUGIN);
            },
         )]
      },
      _ => Vec::new(),
   };
   let shown = notices::show(notices::Notice {
      source: "Kittycord".to_owned(),
      title: "Theme shader isn't drawing".to_owned(),
      body: Some(reason.body()),
      accent: None,
      duration: None,
      pressable: false,
      picture: None,
      actions,
   });
   if shown.is_none() {
      // Banners can't draw yet, so the next check tries again.
      SHOWN
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .remove(&reason);
   }
}
