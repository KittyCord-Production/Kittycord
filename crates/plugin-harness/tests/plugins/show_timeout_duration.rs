use phoenix_runtime::Decoration;
use plugin_harness::{
   Event,
   Message,
   scenario,
};

scenario!(reads_a_timeout_from_the_cache, |app| {
   let server = app.server();
   let user = app.user();
   server
      .member(user)
      .time_out_until("2099-01-01T00:00:00.000000+00:00");

   let message = Message::new(900).by(user.id()).in_server(server);
   app.gateway(Event::MessageCreate, &message);

   assert_eq!(app.decorations(Decoration::MessageHeader, 900).len(), 1);
});

scenario!(leaves_a_member_who_is_not_timed_out_alone, |app| {
   let server = app.server();
   let user = app.user();
   server.member(user);

   let message = Message::new(900).by(user.id()).in_server(server);
   app.gateway(Event::MessageCreate, &message);

   assert_eq!(app.decorations(Decoration::MessageHeader, 900), []);
});
