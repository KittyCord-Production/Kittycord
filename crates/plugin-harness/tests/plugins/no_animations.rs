use phoenix_runtime::Tweak;
use plugin_harness::scenario;

scenario!(stops_the_message_fade_until_switched_off, |app| {
   assert_eq!(app.tweaks(), [Tweak::NoAnimationMessageFade]);

   app.setting("messageFade").switch(false);

   assert_eq!(app.tweaks(), []);
});
