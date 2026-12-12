use phoenix_runtime::Decoration;
use plugin_harness::{
   App,
   scenario,
};

fn tooltip(app: &App, server: u64) -> Vec<String> {
   app.decorations(Decoration::ServerTooltip, server)
      .iter()
      .map(|drawn| drawn.text())
      .collect()
}

scenario!(draws_who_is_online_and_how_many_members, |app| {
   let server = app.server().population(12_345, 678);
   let empty = app.server();

   assert_eq!(tooltip(app, server.id()), ["678  12,345"]);
   assert_eq!(tooltip(app, empty.id()), ["0  0"]);
});

scenario!(groups_digits_the_way_the_language_does, |app| {
   app.language("de");
   let server = app.server().population(12_345, 678);

   assert_eq!(tooltip(app, server.id()), ["678  12.345"]);
});
