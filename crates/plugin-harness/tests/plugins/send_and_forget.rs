use phoenix_runtime::Tweak;
use plugin_harness::scenario;

scenario!(stays_in_the_channel_after_forwarding, |app| {
   assert_eq!(app.tweaks(), [Tweak::StayAfterForward]);
});
