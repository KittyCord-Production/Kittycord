use phoenix_runtime::Tweak;
use plugin_harness::scenario;

scenario!(swaps_discords_window_buttons_for_the_system_titlebar, |app| {
   assert_eq!(app.tweaks(), [Tweak::NativeTitlebar]);
});
