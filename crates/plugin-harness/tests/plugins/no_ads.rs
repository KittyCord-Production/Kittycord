use plugin_harness::scenario;

scenario!(hides_every_ad_until_one_is_switched_off, |app| {
   assert_eq!(app.hidden(), [
      "dm.nitro",
      "dm.shop",
      "dm.quests",
      "composer.gift"
   ]);

   app.setting("shop").switch(false);

   assert_eq!(app.hidden(), ["dm.nitro", "dm.quests", "composer.gift"]);
});

scenario!(hides_a_row_again_once_switched_back_on, |app| {
   app.setting("shop").switch(false);
   app.setting("gift").switch(false);
   assert_eq!(app.hidden(), ["dm.nitro", "dm.quests"]);

   app.setting("shop").switch(true);
   assert_eq!(app.hidden(), ["dm.nitro", "dm.quests", "dm.shop"]);
});
