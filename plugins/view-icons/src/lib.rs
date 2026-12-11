use std::cell::RefCell;

use sunbird::plugin::{
   log::{
      Level,
      write,
   },
   tweaks::{
      Held,
      take,
   },
};
use sunbird_sdk::Tweak;

// Like Vencord's ViewIcons. A profile's avatar opens in Discord's media viewer
// without the copy and save its menu and buttons offer for an attachment.
// The unlock gives them back for as long as the plugin is on.

thread_local! {
   static HELD: RefCell<Option<Held>> = const { RefCell::new(None) };
}

struct ViewIcons;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [],
   description: "Lets you copy and save avatars opened in the media viewer (Desktop)",
   version: "1.1.0",
   author: "acasamit",
)]
impl Plugin for ViewIcons {
   async fn init() -> Result<(), String> {
      match take(Tweak::SaveAvatars.name()) {
         Ok(held) => HELD.set(Some(held)),
         Err(err) => {
            write(
               Level::Warn,
               &format!(
                  "the avatar viewer is unavailable on this build of Phoenix: {}",
                  err.name()
               ),
            )
         },
      }
      Ok(())
   }
}
