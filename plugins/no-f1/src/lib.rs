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

thread_local! {
   static HELD: RefCell<Option<Held>> = const { RefCell::new(None) };
}

struct NoF1;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [],
   description: "Stops F1 from opening Discord's help page (Desktop)",
   version: "0.1.0",
   author: "Rum1ka",
)]
impl Plugin for NoF1 {
   async fn init() -> Result<(), String> {
      match take(Tweak::NoF1.name()) {
         Ok(held) => HELD.set(Some(held)),
         Err(err) => {
            write(
               Level::Warn,
               &format!("F1 stays with Discord here: {}", err.name()),
            )
         },
      }
      Ok(())
   }
}
