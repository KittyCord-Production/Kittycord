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

struct NoHaptics;

#[sunbird_sdk::plugin(
   platform: "mobile",
   grants: [],
   description: "Disables haptic feedback and vibration across the app",
   version: "0.2.0",
   author: "cocomeshy",
   enabled: false,
)]
impl Plugin for NoHaptics {
   async fn init() -> Result<(), String> {
      match take(Tweak::NoHaptics.name()) {
         Ok(held) => HELD.set(Some(held)),
         Err(err) => {
            write(
               Level::Warn,
               &format!("haptics cannot be turned off here: {}", err.name()),
            )
         },
      }
      Ok(())
   }
}
