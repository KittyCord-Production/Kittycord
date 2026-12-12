use plugin_harness::{
   Change,
   scenario,
};

scenario!(times_a_call_from_when_i_join, |app| {
   app.change(Change::SignedIn);
   app.change(Change::Voice {
      user:    app.me(),
      channel: Some(500),
   });

   let panel = app.panel().expect("the timer is drawn");
   assert_eq!(panel.title, "In call");
   // A slow run can read it a tick late.
   assert!(panel.subtitle.starts_with("0:0"), "{}", panel.subtitle);
});

scenario!(clears_the_timer_when_i_leave, |app| {
   app.change(Change::SignedIn);
   app.change(Change::Voice {
      user:    app.me(),
      channel: Some(500),
   });
   app.change(Change::Voice {
      user:    app.me(),
      channel: None,
   });

   assert_eq!(app.panel(), None);
});

scenario!(ignores_someone_else_joining, |app| {
   let other = app.user();

   app.change(Change::SignedIn);
   app.change(Change::Voice {
      user:    other.id(),
      channel: Some(500),
   });

   assert_eq!(app.panel(), None);
});
