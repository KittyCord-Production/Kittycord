use plugin_harness::{
   Routine,
   scenario,
};

scenario!(keeps_analytics_and_metrics_from_discord, |app| {
   assert!(!app.reports(Routine::Analytics));
   assert!(!app.reports(Routine::Metrics));
   assert!(app.reports(Routine::Typing));
});

scenario!(lets_through_what_is_switched_off, |app| {
   app.setting("metrics").switch(false);

   assert!(!app.reports(Routine::Analytics));
   assert!(app.reports(Routine::Metrics));
});
