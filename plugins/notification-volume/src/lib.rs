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
      key = "volume",
      title = "Volume",
      description = "How loud notification, call and other app sounds play, from 0 to 100 percent",
      default = 50.0
   )]
   volume: f64,
}

thread_local! {
   static HELD: RefCell<Option<Held>> = const { RefCell::new(None) };
}

fn apply(volume: f64) {
   #[expect(
      clippy::cast_possible_truncation,
      clippy::cast_sign_loss,
      reason = "clamped to 0..=100 first"
   )]
   let percent = volume.round().clamp(0.0, 100.0) as u8;
   match take(&sunbird_sdk::sound_volume(percent)) {
      Ok(held) => HELD.set(Some(held)),
      Err(err) => write(Level::Warn, &format!("notification volume: {}", err.name())),
   }
}

struct NotificationVolume;

#[sunbird_sdk::plugin(
   platform: "desktop",
   settings: Options,
   grants: [],
   description: "Plays notification, call and other app sounds quieter",
   version: "0.1.0",
   author: "verstummter",
)]
impl Plugin for NotificationVolume {
   async fn init() -> Result<(), String> {
      apply(Options::load().volume);
      Ok(())
   }

   async fn setting_changed(_key: OptionsKey, options: Options) {
      apply(options.volume);
   }
}
