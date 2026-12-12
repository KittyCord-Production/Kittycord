use std::time::Duration;

use plugin_harness::{
   Api,
   Message,
   scenario,
};

fn react(emoji: &str, burst: bool) -> Api {
   Api::React {
      channel: 500,
      message: 900,
      emoji: emoji.to_owned(),
      burst,
   }
}

scenario!(adds_a_series_one_reaction_at_a_time, |app| {
   app.setting("series").text("Doom: 🔥💀");
   app.reply(react("🔥", false), 204);
   app.reply(react("💀", false), 204);

   app.action()
      .press_row(0, &Message::new(900).in_channel(500));
   // The plugin spaces its reactions 400 ms apart.
   app.elapse(Duration::from_millis(600));

   assert_eq!(app.requests(), [react("🔥", false), react("💀", false)]);
   assert_eq!(app.toasts(), [""; 0]);
});

scenario!(
   sends_super_reactions_for_a_line_starting_with_a_bang,
   |app| {
      app.setting("series").text("!Doom: 🔥");
      app.reply(react("🔥", true), 204);

      app.action()
         .press_row(0, &Message::new(900).in_channel(500));

      assert_eq!(app.requests(), [react("🔥", true)]);
   }
);

scenario!(stops_at_the_reaction_discord_refuses, |app| {
   app.setting("series").text("Doom: 🔥💀");
   app.reply(react("🔥", false), 403);

   app.action()
      .press_row(0, &Message::new(900).in_channel(500));

   assert_eq!(app.requests(), [react("🔥", false)]);
   assert_eq!(app.toasts(), ["Stopped at 1 of 2: HTTP 403"]);
});
