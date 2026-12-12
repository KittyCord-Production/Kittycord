use phoenix_runtime::Tweak;
use plugin_harness::scenario;

scenario!(holds_both_tweaks_until_one_is_switched_off, |app| {
   assert_eq!(app.tweaks(), [
      Tweak::SpotifyKeepActivityWhenIdle,
      Tweak::SpotifyKeepPlayingInVoice
   ]);

   app.setting("keepPlayingInVoice").switch(false);

   assert_eq!(app.tweaks(), [Tweak::SpotifyKeepActivityWhenIdle]);
});
