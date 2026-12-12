use phoenix_runtime::Tweak;
use plugin_harness::scenario;

scenario!(hides_both_counts_until_one_is_switched_off, |app| {
   assert_eq!(app.tweaks(), [
      Tweak::HideFriendRequestCount,
      Tweak::HideMessageRequestCount
   ]);

   app.setting("friendRequests").switch(false);

   assert_eq!(app.tweaks(), [Tweak::HideMessageRequestCount]);
});
