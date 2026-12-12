use plugin_harness::{
   Draft,
   scenario,
};

scenario!(stops_a_reply_from_pinging, |app| {
   let sent = app
      .post(Draft::new("on it").replying_to(900))
      .expect("the reply is sent");

   assert!(!sent.pings_reply());
   assert_eq!(sent.content(), "on it");
});
