//! `messages.hook-emoji-picks` and `hook-sticker-picks`: presses in the
//! picker under the message box, asked of wasm plugins.

use std::sync::{
   Mutex,
   Weak,
};

use wasmtime::component::Resource;

use crate::{
   Picker,
   wasm::{
      Guest,
      bindings::sunbird::plugin::{
         messages,
         types::Place,
      },
      imports::next_id,
      lock,
      session::Session,
   },
};

struct Pick {
   id:      u64,
   picker:  Picker,
   session: Weak<Session>,
   tag:     u32,
}

static PICKS: Mutex<Vec<Pick>> = Mutex::new(Vec::new());

pub struct PickHook(u64);

/// Both ends hold `PICKS` while they switch the platform's picker, so a last
/// drop racing a first hook can't leave it off.
impl Drop for PickHook {
   fn drop(&mut self) {
      let mut picks = lock(&PICKS);
      let Some(at) = picks.iter().position(|pick| pick.id == self.0) else {
         return;
      };
      let picker = picks.remove(at).picker;
      if !picks.iter().any(|pick| pick.picker == picker)
         && let Some(platform) = crate::platform()
      {
         platform.pickers(picker, false);
      }
   }
}

impl Guest {
   pub(crate) fn hook_picks(
      &mut self,
      picker: Picker,
      tag: u32,
   ) -> wasmtime::Result<Resource<PickHook>> {
      let id = next_id();
      {
         let mut picks = lock(&PICKS);
         if !picks.iter().any(|pick| pick.picker == picker)
            && let Some(platform) = crate::platform()
         {
            platform.pickers(picker, true);
         }
         picks.push(Pick {
            id,
            picker,
            session: self.session.clone(),
            tag,
         });
      }
      Ok(self.table.push(PickHook(id))?)
   }
}

impl messages::HostPickHook for Guest {
   fn drop(&mut self, hook: Resource<PickHook>) -> wasmtime::Result<()> {
      self.table.delete(hook)?;
      Ok(())
   }
}

fn hooks(picker: Picker) -> Vec<(Weak<Session>, u32)> {
   lock(&PICKS)
      .iter()
      .filter(|pick| pick.picker == picker)
      .map(|pick| (pick.session.clone(), pick.tag))
      .collect()
}

/// What the first plugin to answer puts in the message box for a press on
/// custom emoji `emoji`.
#[must_use]
pub fn emoji(emoji: u64, channel: Option<u64>) -> Option<String> {
   let place = Place {
      channel,
      guild: None,
   };
   hooks(Picker::Emoji).into_iter().find_map(|(session, tag)| {
      session
         .upgrade()?
         .blocking(async |accessor, exports| {
            match exports.messages.as_ref() {
               Some(handler) => handler.call_on_emoji_pick(accessor, tag, emoji, place).await,
               None => Ok(None),
            }
         })
         .flatten()
   })
}

/// Whether a plugin took the pick of sticker `sticker`.
#[must_use]
pub fn sticker(sticker: u64, channel: Option<u64>) -> bool {
   let place = Place {
      channel,
      guild: None,
   };
   hooks(Picker::Sticker).into_iter().any(|(session, tag)| {
      session.upgrade().is_some_and(|session| {
         session
            .blocking(async |accessor, exports| {
               match exports.messages.as_ref() {
                  Some(handler) => {
                     handler
                        .call_on_sticker_pick(accessor, tag, sticker, place)
                        .await
                  },
                  None => Ok(false),
               }
            })
            .unwrap_or(false)
      })
   })
}
