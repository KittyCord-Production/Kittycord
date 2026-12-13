use phoenix_runtime::Tweak;
use plugin_harness::scenario;

scenario!(scales_wheel_scrolling_with_the_zoom, |app| {
   assert_eq!(app.tweaks(), [Tweak::WheelLineHeight]);
});
