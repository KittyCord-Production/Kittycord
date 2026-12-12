use phoenix_runtime::Tweak;
use plugin_harness::scenario;

scenario!(shows_five_until_set_and_at_most_twenty, |app| {
   assert_eq!(app.tweaks(), [Tweak::QuickReactions(5)]);

   app.setting("count").number(8.0);
   assert_eq!(app.tweaks(), [Tweak::QuickReactions(8)]);

   app.setting("count").number(99.0);
   assert_eq!(app.tweaks(), [Tweak::QuickReactions(20)]);
});
