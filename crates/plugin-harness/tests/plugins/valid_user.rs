use plugin_harness::{
   Api,
   App,
   Event,
   Message,
   Received,
   scenario,
};

const WRITER: u64 = 100_000_000_000_000_001;
const STRANGER: u64 = 100_000_000_000_000_002;

fn mentioning(app: &App, message: u64, users: &[u64]) -> Received {
   let content = users
      .iter()
      .map(|user| format!("<@{user}>"))
      .collect::<Vec<String>>()
      .join(" ");
   app.receive(
      Event::MessageCreate,
      &Message::new(message).saying(&content),
   )
   .expect("Discord takes the message")
}

scenario!(names_someone_who_wrote_earlier, |app| {
   let earlier = Message::new(900).by(WRITER).saying("hi");
   app.receive(Event::MessageCreate, &earlier)
      .expect("Discord takes the message");

   assert_eq!(mentioning(app, 901, &[WRITER]).mentions(), [WRITER]);
   assert_eq!(app.requests(), []);
});

scenario!(fetches_someone_unknown_then_updates_the_message, |app| {
   app.reply(Api::Profile { user: STRANGER }, 200);

   assert!(mentioning(app, 901, &[STRANGER]).mentions().is_empty());

   let edited = app.edited().expect("the plugin updates the message");
   assert_eq!(edited.mentions(), [STRANGER]);
   assert_eq!(mentioning(app, 902, &[STRANGER]).mentions(), [STRANGER]);
   assert_eq!(app.requests(), [Api::Profile { user: STRANGER }]);
});

scenario!(asks_once_for_someone_discord_does_not_know, |app| {
   app.reply(Api::Profile { user: STRANGER }, 404);

   assert!(mentioning(app, 901, &[STRANGER]).mentions().is_empty());
   assert!(app.edited().is_none());
   assert!(mentioning(app, 902, &[STRANGER]).mentions().is_empty());
   assert_eq!(app.requests(), [Api::Profile { user: STRANGER }]);
});

scenario!(asks_for_nobody_in_a_message_that_mentions_many, |app| {
   let many = [STRANGER, STRANGER + 1, STRANGER + 2, STRANGER + 3];

   assert!(mentioning(app, 901, &many).mentions().is_empty());
   assert_eq!(app.requests(), []);
});
