use phoenix_runtime::CommandOutcome;
use plugin_harness::{
   App,
   Message,
   scenario,
};

const GIF: &str = "https://cdn.discordapp.com/attachments/900/1/party-time.gif";

/// Names the GIF attached to a message through the plugin's naming page.
fn name(app: &App, name: &str) {
   app.action()
      .press(&Message::new(900).file("party-time.gif"));
   let page = app.page();
   page.type_text(0, name);
   page.press(0);
}

scenario!(shows_only_on_a_message_with_a_gif, |app| {
   let row = app.action();
   assert!(row.shown_on(&Message::new(900).file("party-time.gif")));
   assert!(!row.shown_on(&Message::new(901).file("notes.txt")));
});

scenario!(sends_a_named_gif_for_its_name_in_colons, |app| {
   name(app, "jolly");

   assert_eq!(
      app.send("look :jolly:").as_deref(),
      Some(format!("look {GIF}").as_str())
   );
   assert_eq!(app.send("look :other:").as_deref(), Some("look :other:"));
});

scenario!(sends_a_named_gif_from_its_command, |app| {
   name(app, "jolly");

   assert_eq!(
      app.command("namedgif", "jolly"),
      CommandOutcome::Send(GIF.to_owned())
   );
});

scenario!(says_when_no_gif_has_the_name, |app| {
   assert_eq!(app.command("namedgif", "jolly"), CommandOutcome::Nothing);
   assert_eq!(app.toasts(), ["No GIF named :jolly:. /gifs lists yours"]);
});
