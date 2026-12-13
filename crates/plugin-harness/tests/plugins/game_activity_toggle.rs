use phoenix_runtime::MountSlot;
use plugin_harness::{
   Change,
   scenario,
};

scenario!(shows_whether_game_activity_is_shared, |app| {
   assert_eq!(
      app.button(MountSlot::AccountActions).label(),
      "Hide game activity"
   );

   app.hide_game_activity();
   app.change(Change::Settings);

   assert_eq!(
      app.button(MountSlot::AccountActions).label(),
      "Show game activity"
   );
});

scenario!(points_to_discords_own_setting, |app| {
   app.button(MountSlot::AccountActions).press();

   assert!(app.shows_game_activity());
   assert_eq!(app.toasts(), [
      "Change game activity in Settings, Activity Privacy"
   ]);
});
