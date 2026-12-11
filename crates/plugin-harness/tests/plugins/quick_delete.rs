use plugin_harness::{
   Api,
   Message,
   scenario,
};

const DELETE: Api = Api::DeleteMessage {
   channel: 500,
   message: 900,
};

scenario!(shows_only_on_my_own_messages, |app| {
   let row = app.action();
   assert_eq!(row.label(), "Quick Delete");
   assert!(row.shown_on(&Message::new(900).by(app.me())));
   assert!(!row.shown_on(&Message::new(901)));
});

scenario!(deletes_without_a_toast, |app| {
   app.reply(DELETE, 204);
   app.action()
      .press(&Message::new(900).in_channel(500).by(app.me()));
   assert_eq!(app.requests(), [DELETE]);
   assert_eq!(app.toasts(), [""; 0]);
});

scenario!(says_when_discord_refuses, |app| {
   app.reply(DELETE, 403);
   app.action()
      .press(&Message::new(900).in_channel(500).by(app.me()));
   assert_eq!(app.toasts(), ["Delete failed: Discord returned HTTP 403"]);
});
