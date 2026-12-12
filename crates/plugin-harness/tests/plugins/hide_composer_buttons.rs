use plugin_harness::scenario;

scenario!(hides_the_buttons_that_are_switched_on, |app| {
   assert_eq!(app.hidden(), ["composer.gift"]);

   app.setting("voice").switch(true);
   app.setting("gift").switch(false);

   assert_eq!(app.hidden(), ["Record Voice Message"]);
});
