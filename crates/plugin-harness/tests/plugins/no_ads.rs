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
