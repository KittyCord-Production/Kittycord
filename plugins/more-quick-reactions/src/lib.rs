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

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "count",
      title = "Quick reactions",
      description = "How many of your most used emojis the message hover bar shows, from 1 to 20",
      default = 5.0
   )]
   count: f64,
}

thread_local! {
   static HELD: RefCell<Option<Held>> = const { RefCell::new(None) };
}

fn apply(count: f64) {
   #[expect(
      clippy::cast_possible_truncation,
      clippy::cast_sign_loss,
      reason = "clamped to 1..=20 first"
   )]
   let count = count.round().clamp(1.0, 20.0) as u8;
   match take(&sunbird_sdk::quick_reactions(count)) {
      Ok(held) => HELD.set(Some(held)),
      Err(err) => write(Level::Warn, &format!("quick reactions: {}", err.name())),
   }
}

struct MoreQuickReactions;

#[sunbird_sdk::plugin(
   platform: "desktop",
   settings: Options,
   grants: [],
   description: "Shows more quick reactions in the message hover bar",
   version: "0.1.0",
   author: "MLB-11",
)]
impl Plugin for MoreQuickReactions {
   async fn init() -> Result<(), String> {
      apply(Options::load().count);
      Ok(())
   }

   async fn setting_changed(_key: OptionsKey, options: Options) {
      apply(options.count);
   }
}
