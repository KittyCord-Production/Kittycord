use plugin_harness::{
   Event,
   Message,
   scenario,
};

scenario!(strips_trackers_every_site_uses, |app| {
   assert_eq!(
      app.send("https://example.com/post?utm_source=mail&id=3")
         .as_deref(),
      Some("https://example.com/post?id=3")
   );
});

scenario!(strips_a_share_id_only_where_it_tracks, |app| {
   assert_eq!(
      app.send("https://x.com/sunbird/status/1?s=20&t=abc")
         .as_deref(),
      Some("https://x.com/sunbird/status/1")
   );
   assert_eq!(
      app.send("https://youtu.be/abc?t=42&si=xyz").as_deref(),
      Some("https://youtu.be/abc?t=42")
   );
});

scenario!(keeps_a_link_with_nothing_to_strip, |app| {
   assert_eq!(
      app.send("see https://example.com/post?id=3").as_deref(),
      Some("see https://example.com/post?id=3")
   );
});

scenario!(strips_trackers_from_a_message_someone_else_sent, |app| {
   let message = Message::new(900).saying("https://example.com/post?utm_source=mail&id=3");

   let shown = app
      .receive(Event::MessageCreate, &message)
      .expect("Discord takes the message");

   assert_eq!(shown.content(), "https://example.com/post?id=3");
});
