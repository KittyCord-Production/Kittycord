use phoenix_runtime::Tweak;
use plugin_harness::scenario;

scenario!(expands_profile_roles, |app| {
   assert_eq!(app.tweaks(), [Tweak::ExpandProfileRoles]);
});
