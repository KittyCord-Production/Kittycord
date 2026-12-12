use plugin_harness::scenario;

scenario!(hides_both_call_buttons_until_one_is_switched_off, |app| {
   let mut hidden = app.hidden();
   hidden.sort_unstable();
   assert_eq!(hidden, ["dm.call", "dm.video"]);

   app.setting("video").switch(false);

   assert_eq!(app.hidden(), ["dm.call"]);
});
