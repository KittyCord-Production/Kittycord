use phoenix_runtime::Decoration;
use plugin_harness::{
   App,
   Change,
   Event,
   Message,
   scenario,
};

fn dots(app: &App, channel: u64) -> usize {
   app.decorations(Decoration::ChannelEnd, channel).len()
}

scenario!(draws_dots_until_the_typist_sends, |app| {
   let user = app.user().id();

   app.change(Change::Typing { user, channel: 500 });
   assert_eq!(dots(app, 500), 1);
   assert_eq!(dots(app, 501), 0);

   app.gateway(
      Event::MessageCreate,
      &Message::new(900).in_channel(500).by(user),
   );
   assert_eq!(dots(app, 500), 0);
});

scenario!(ignores_my_own_typing, |app| {
   app.change(Change::Typing {
      user:    app.me(),
      channel: 500,
   });

   assert_eq!(dots(app, 500), 0);
});
