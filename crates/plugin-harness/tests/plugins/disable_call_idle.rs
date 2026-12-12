use phoenix_runtime::Tweak;
use plugin_harness::scenario;

scenario!(keeps_both_kinds_of_call_until_one_is_switched_off, |app| {
   assert_eq!(app.tweaks(), [Tweak::KeepDmCalls, Tweak::NoAfkMove]);

   app.setting("guildAfk").switch(false);

   assert_eq!(app.tweaks(), [Tweak::KeepDmCalls]);
});
