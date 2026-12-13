use phoenix_runtime::Tweak;
use plugin_harness::scenario;

scenario!(plays_at_half_until_set_and_never_below_silent, |app| {
   assert_eq!(app.tweaks(), [Tweak::SoundVolume(50)]);

   app.setting("volume").number(12.4);
   assert_eq!(app.tweaks(), [Tweak::SoundVolume(12)]);

   app.setting("volume").number(-3.0);
   assert_eq!(app.tweaks(), [Tweak::SoundVolume(0)]);
});

scenario!(never_plays_above_full, |app| {
   app.setting("volume").number(150.0);
   assert_eq!(app.tweaks(), [Tweak::SoundVolume(100)]);
});

scenario!(keeps_the_chosen_volume_after_a_restart, |app| {
   app.setting("volume").number(30.0);
   app.restart();
   assert_eq!(app.tweaks(), [Tweak::SoundVolume(30)]);
});
