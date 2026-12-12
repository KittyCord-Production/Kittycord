use plugin_harness::{
   Change,
   Event,
   Message,
   scenario,
};

scenario!(keeps_a_blocked_user_out_until_unblocked, |app| {
   let user = app.user().id();
   let message = Message::new(900).by(user);

   app.change(Change::Blocked { user });
   assert!(app.receive(Event::MessageCreate, &message).is_none());

   app.change(Change::Forgiven { user });
   assert!(app.receive(Event::MessageCreate, &message).is_some());
});

scenario!(keeps_an_ignored_user_out_unless_switched_off, |app| {
   let user = app.user().id();
   let message = Message::new(900).by(user);

   app.change(Change::Ignored { user });
   assert!(app.receive(Event::MessageCreate, &message).is_none());

   app.setting("applyToIgnored").switch(false);
   assert!(app.receive(Event::MessageCreate, &message).is_some());
});
