use phoenix_runtime::Tweak;
use plugin_harness::scenario;

scenario!(turns_off_haptics, |app| {
   assert_eq!(app.tweaks(), [Tweak::NoHaptics]);
});
