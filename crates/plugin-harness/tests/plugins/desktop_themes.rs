use phoenix_runtime::Look;
use plugin_harness::scenario;

scenario!(puts_a_preset_on_and_takes_it_off, |app| {
   assert!(app.looks().is_empty());

   app.setting("theme").pick("Midnight");
   let looks = app.looks();
   let [Look::ThemeCss(css)] = &looks[..] else {
      panic!("one theme is on, not {looks:?}");
   };
   assert!(css.contains("--"), "{css}");

   app.setting("theme").pick("off");
   assert!(app.looks().is_empty());
});

scenario!(swaps_one_preset_for_another, |app| {
   app.setting("theme").pick("Midnight");
   let midnight = app.looks();

   app.setting("theme").pick("Catppuccin Latte");

   let latte = app.looks();
   assert_eq!(latte.len(), 1);
   assert_ne!(format!("{latte:?}"), format!("{midnight:?}"));
});
