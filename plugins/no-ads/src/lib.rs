//! Hides the Nitro, Shop and Quests rows in the DM list and the Gift button in
//! the message box.

use std::cell::RefCell;

use sunbird::plugin::{
   log::{
      Level,
      write,
   },
   tweaks::{
      Held,
      hide,
   },
};

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(key = "nitro", title = "Hide the Nitro row", default = true)]
   nitro:  bool,
   #[setting(key = "shop", title = "Hide the Shop row", default = true)]
   shop:   bool,
   #[setting(key = "quests", title = "Hide the Quests row", default = true)]
   quests: bool,
   #[setting(key = "gift", title = "Hide the Gift button", default = true)]
   gift:   bool,
}

thread_local! {
   static HELD: RefCell<Vec<(&'static str, Held)>> = const { RefCell::new(Vec::new()) };
}

fn sync(options: &Options) {
   let wanted: Vec<&str> = [
      (options.nitro, "dm.nitro"),
      (options.shop, "dm.shop"),
      (options.quests, "dm.quests"),
      (options.gift, "composer.gift"),
   ]
   .into_iter()
   .filter_map(|(on, id)| on.then_some(id))
   .collect();

   HELD.with_borrow_mut(|held| {
      held.retain(|(id, _)| wanted.contains(id));
      for id in wanted {
         if held.iter().any(|(known, _)| *known == id) {
            continue;
         }
         match hide(id) {
            Ok(handle) => held.push((id, handle)),
            Err(err) => write(Level::Info, &format!("{id}: {}", err.name())),
         }
      }
   });
}

struct NoAds;

#[sunbird_sdk::plugin(
   settings: Options,
   grants: [],
   description: "Hides Nitro, Shop and Quests in the DM list and the Gift button in the message box",
   version: "0.1.0",
   author: "Jack",
)]
impl Plugin for NoAds {
   async fn init() -> Result<(), String> {
      sync(&Options::load());
      Ok(())
   }

   async fn setting_changed(_key: OptionsKey, options: Options) {
      sync(&options);
   }
}
