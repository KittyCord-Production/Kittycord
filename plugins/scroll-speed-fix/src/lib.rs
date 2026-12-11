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

struct ScrollSpeedFix;

#[sunbird_sdk::plugin(
   platform: "linux",
   grants: [],
   description: "Fixes slow mouse wheel scrolling in messages and DMs when Discord is zoomed in \
                 (Linux desktop)",
   version: "0.1.0",
   author: "nukoyaki",
)]
impl Plugin for ScrollSpeedFix {
   async fn init() -> Result<(), String> {
      match take(Tweak::WheelLineHeight.name()) {
         Ok(held) => HELD.set(Some(held)),
         Err(err) => write(
            Level::Warn,
            &format!("wheel scrolling cannot follow the zoom on this build: {}", err.name()),
         ),
      }
      Ok(())
   }
}
