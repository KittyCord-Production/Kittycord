use phoenix_runtime::Tweak;
use plugin_harness::scenario;

scenario!(plays_at_half_until_set_and_never_below_silent, |app| {
   assert_eq!(app.tweaks(), [Tweak::SoundVolume(50)]);

   app.setting("volume").number(12.4);
   assert_eq!(app.tweaks(), [Tweak::SoundVolume(12)]);

   app.setting("volume").number(-3.0);
   assert_eq!(app.tweaks(), [Tweak::SoundVolume(0)]);
});
