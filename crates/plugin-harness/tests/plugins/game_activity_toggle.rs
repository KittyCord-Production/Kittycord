use phoenix_runtime::MountSlot;
use plugin_harness::scenario;

scenario!(hides_game_activity_and_shows_it_again, |app| {
   assert_eq!(
      app.button(MountSlot::AccountActions).label(),
      "Hide game activity"
   );

   app.button(MountSlot::AccountActions).press();
   assert!(!app.shows_game_activity());
   assert_eq!(
      app.button(MountSlot::AccountActions).label(),
      "Show game activity"
   );

   app.button(MountSlot::AccountActions).press();
   assert!(app.shows_game_activity());
});
