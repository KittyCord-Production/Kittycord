use phoenix_runtime::{
   MountSlot,
   Tweak,
};
use plugin_harness::{
   Host,
   scenario,
};

scenario!(holds_super_reactions_until_switched_off, |app| {
   assert_eq!(app.tweaks(), [Tweak::SuperReactions]);

   app.setting("enabled").switch(false);

   assert_eq!(app.tweaks(), []);
});

scenario!(switches_off_from_the_chat_bar, |app| {
   // Phones have no chat bar button.
   if matches!(app.host(), Host::Android | Host::Ios) {
      return;
   }
   let button = || app.button(MountSlot::ComposerActions);
   assert_eq!(button().label(), "Always super (on)");

   button().press();

   assert_eq!(button().label(), "Always super (off)");
   assert_eq!(app.tweaks(), []);
});
