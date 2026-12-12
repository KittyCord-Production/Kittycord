use phoenix_runtime::Look;
use plugin_harness::{
   App,
   Host,
   scenario,
};

/// The main and code fonts that are on. The harness has Inter, Inter Display
/// and JetBrains Mono installed.
fn fonts(app: &App) -> (String, String) {
   let looks = app.looks();
   let [Look::Fonts { main, mono }] = &looks[..] else {
      panic!("one pair of fonts is on, not {looks:?}");
   };
   (main.clone(), mono.clone())
}

scenario!(sets_the_one_font_a_search_matches, |app| {
   // Phones pick a face from a list instead.
   if matches!(app.host(), Host::Android) {
      return;
   }

   app.setting("mono").text("jetbrains");

   assert_eq!(fonts(app), (String::new(), "JetBrains Mono".to_owned()));
});

scenario!(asks_which_font_when_a_search_matches_two, |app| {
   if matches!(app.host(), Host::Android) {
      return;
   }
   app.pick(1);

   app.setting("main").text("int");

   assert_eq!(fonts(app).0, "Inter Display");
});

scenario!(keeps_the_fonts_when_nothing_matches, |app| {
   if matches!(app.host(), Host::Android) {
      return;
   }
   app.setting("main").text("inter display");

   app.setting("main").text("comic sans");

   assert_eq!(fonts(app).0, "Inter Display");
});
