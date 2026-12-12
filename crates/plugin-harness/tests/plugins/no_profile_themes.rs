use plugin_harness::{
   Event,
   Message,
   scenario,
};

scenario!(strips_the_decoration_from_someone_else, |app| {
   let shown = app
      .receive(Event::MessageCreate, &Message::new(900).decorated())
      .expect("Discord takes the message");

   assert!(!shown.decorated());
});

scenario!(keeps_my_own_decoration_unless_switched_off, |app| {
   let mine = Message::new(900).by(app.me()).decorated();

   let kept = app
      .receive(Event::MessageCreate, &mine)
      .expect("Discord takes the message");
   assert!(kept.decorated());

   app.setting("keepOwn").switch(false);
   let stripped = app
      .receive(Event::MessageCreate, &mine)
      .expect("Discord takes the message");
   assert!(!stripped.decorated());
});
