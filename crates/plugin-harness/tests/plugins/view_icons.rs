use phoenix_runtime::Tweak;
use plugin_harness::scenario;

scenario!(lets_an_opened_avatar_be_copied_and_saved, |app| {
   assert_eq!(app.tweaks(), [Tweak::SaveAvatars]);
});
