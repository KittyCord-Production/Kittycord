use plugin_harness::{
   Api,
   Message,
   scenario,
};

const fn edit(suppressed: bool) -> Api {
   Api::SuppressEmbeds {
      channel: 500,
      message: 900,
      suppressed,
   }
}

scenario!(shows_only_where_embeds_can_change, |app| {
   let row = app.action();
   assert!(row.shown_on(&Message::new(900).embed()));
   assert!(row.shown_on(&Message::new(901).suppressed()));
   assert!(!row.shown_on(&Message::new(902)));
});

scenario!(suppresses_embeds, |app| {
   app.reply(edit(true), 200);
   app.action()
      .press(&Message::new(900).in_channel(500).embed());
   assert_eq!(app.requests(), [edit(true)]);
   assert_eq!(app.toasts(), ["Embeds suppressed"]);
});

scenario!(shows_suppressed_embeds_again, |app| {
   app.reply(edit(false), 200);
   app.action()
      .press(&Message::new(900).in_channel(500).suppressed());
   assert_eq!(app.requests(), [edit(false)]);
   assert_eq!(app.toasts(), ["Embeds unsuppressed"]);
});

scenario!(says_when_permission_is_missing, |app| {
   app.reply(edit(true), 403);
   app.action()
      .press(&Message::new(900).in_channel(500).embed());
   assert_eq!(app.toasts(), [
      "Could not update embeds (missing permission)"
   ]);
});
