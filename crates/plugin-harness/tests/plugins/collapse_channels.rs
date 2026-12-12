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
