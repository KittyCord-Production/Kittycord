//! `appearance`: themes and fonts, through the platform.

use std::time::Duration;

use wasmtime::component::{
   Accessor,
   HasSelf,
   Resource,
};

use crate::{
   Face,
   LookError,
   wasm::{
      Guest,
      bindings::sunbird::plugin::appearance::{
         self,
         Theme,
      },
      imports::{
         flush,
         next_id,
         owner,
      },
      session::off_thread,
   },
};

/// Colors or fonts a plugin set, taken back when it drops them.
pub struct Look(u64);

impl Drop for Look {
   fn drop(&mut self) {
      if let Some(platform) = crate::platform() {
         platform.drop_look(self.0);
      }
   }
}

impl From<LookError> for appearance::LookError {
   fn from(err: LookError) -> Self {
      match err {
         LookError::NotOnThisPlatform => Self::NotOnThisPlatform,
         LookError::Failed(why) => Self::Failed(why),
      }
   }
}

fn platform() -> Result<&'static dyn crate::Platform, appearance::LookError> {
   crate::platform().ok_or(appearance::LookError::NotOnThisPlatform)
}

impl Guest {
   fn look(&mut self, look: &crate::Look) -> Result<Resource<Look>, appearance::LookError> {
      let id = next_id();
      platform()?.set_look(id, look)?;
      self
         .table
         .push(Look(id))
         .map_err(|err| appearance::LookError::Failed(err.to_string()))
   }
}

impl appearance::Host for Guest {
   fn themes(&mut self) -> Result<Vec<Theme>, appearance::LookError> {
      Ok(platform()?
         .themes()?
         .into_iter()
         .map(|theme| {
            Theme {
               file:        theme.file,
               name:        theme.name,
               description: theme.description,
               author:      theme.author,
            }
         })
         .collect())
   }

   fn apply_theme(&mut self, file: String) -> Result<Resource<Look>, appearance::LookError> {
      self.look(&crate::Look::ThemeFile(file))
   }

   fn theme_css(&mut self, css: String) -> Result<Resource<Look>, appearance::LookError> {
      self.look(&crate::Look::ThemeCss(css))
   }

   fn open_themes_folder(&mut self) -> Result<(), appearance::LookError> {
      Ok(platform()?.open_themes_folder()?)
   }

   fn fonts(&mut self) -> Result<Vec<String>, appearance::LookError> {
      Ok(platform()?.font_families()?)
   }

   fn set_fonts(
      &mut self,
      main: String,
      mono: String,
   ) -> Result<Resource<Look>, appearance::LookError> {
      self.look(&crate::Look::Fonts { main, mono })
   }

   fn restart(&mut self) -> Result<(), appearance::LookError> {
      flush(Duration::from_secs(2));
      Ok(platform()?.restart()?)
   }
}

impl appearance::HostLook for Guest {
   fn drop(&mut self, look: Resource<Look>) -> wasmtime::Result<()> {
      self.table.delete(look)?;
      Ok(())
   }
}

impl<T: Send> appearance::HostWithStore<T> for HasSelf<Guest> {
   async fn import_font(accessor: &Accessor<T, Self>) -> Result<bool, appearance::LookError> {
      let plugin = owner(accessor);
      let name = plugin.name.clone();
      off_thread(&plugin, move || Ok(platform()?.import_font(&name)?))
         .await
         .ok_or_else(|| appearance::LookError::Failed("no thread".to_owned()))?
   }

   async fn set_face(
      accessor: &Accessor<T, Self>,
      face: appearance::Face,
   ) -> Result<(), appearance::LookError> {
      let plugin = owner(accessor);
      let name = plugin.name.clone();
      let face = match face {
         appearance::Face::Discord => Face::Discord,
         appearance::Face::System => Face::System,
         appearance::Face::Imported => Face::Imported,
      };
      off_thread(&plugin, move || Ok(platform()?.set_face(&name, face)?))
         .await
         .ok_or_else(|| appearance::LookError::Failed("no thread".to_owned()))?
   }
}
