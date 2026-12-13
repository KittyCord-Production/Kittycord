use phoenix_runtime::Tweak;
use plugin_harness::scenario;

scenario!(puts_a_picked_gif_in_the_message_box, |app| {
   assert_eq!(app.tweaks(), [Tweak::GifPaste]);
});
