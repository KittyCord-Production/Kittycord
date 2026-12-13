use phoenix_runtime::{
   MountSlot,
   Tweak,
};
use plugin_harness::scenario;

scenario!(collapses_the_channel_list_and_brings_it_back, |app| {
   let button = || app.button(MountSlot::HeaderActions);
   assert_eq!(button().label(), "Hide Channel List");

   button().press();
   assert_eq!(app.tweaks(), [Tweak::CollapseChannels]);
   assert_eq!(button().label(), "Show Channel List");

   button().press();
   assert_eq!(app.tweaks(), []);
});

scenario!(stays_collapsed_after_a_restart, |app| {
   app.button(MountSlot::HeaderActions).press();

   app.restart();

   assert_eq!(app.tweaks(), [Tweak::CollapseChannels]);
   assert_eq!(app.button(MountSlot::HeaderActions).label(), "Show Channel List");
});

scenario!(opens_again_after_a_restart_once_remember_is_off, |app| {
   app.button(MountSlot::HeaderActions).press();
   app.setting("remember").switch(false);

   app.restart();

   assert_eq!(app.tweaks(), []);
   assert_eq!(app.button(MountSlot::HeaderActions).label(), "Hide Channel List");
});
