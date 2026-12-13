use phoenix_runtime::Tweak;
use plugin_harness::scenario;

scenario!(puts_the_favorite_star_on_media, |app| {
   assert_eq!(app.tweaks(), [Tweak::FavoriteMedia]);
});
