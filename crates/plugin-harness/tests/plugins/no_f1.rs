use phoenix_runtime::Tweak;
use plugin_harness::scenario;

scenario!(keeps_f1_from_opening_discords_help, |app| {
   assert_eq!(app.tweaks(), [Tweak::NoF1]);
});
