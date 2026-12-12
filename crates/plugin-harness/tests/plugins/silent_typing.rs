use plugin_harness::{
   Routine,
   scenario,
};

scenario!(keeps_typing_from_discord, |app| {
   assert!(!app.reports(Routine::Typing));
});

scenario!(shows_typing_again_when_switched_off, |app| {
   app.setting("enabled").switch(false);

   assert!(app.reports(Routine::Typing));
});
