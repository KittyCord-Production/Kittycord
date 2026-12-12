use phoenix_runtime::Gesture;
use plugin_harness::{
   Message,
   scenario,
};

scenario!(replies_to_others_and_edits_my_own, |app| {
   assert_eq!(app.double_tap(&Message::new(900)), Some(Gesture::Reply));
   assert_eq!(
      app.double_tap(&Message::new(901).by(app.me())),
      Some(Gesture::Edit)
   );
});

scenario!(replies_to_my_own_when_editing_is_off, |app| {
   app.setting("editOwn").switch(false);

   assert_eq!(
      app.double_tap(&Message::new(900).by(app.me())),
      Some(Gesture::Reply)
   );
});

scenario!(leaves_the_tap_to_discord_with_both_off, |app| {
   app.setting("reply").switch(false);
   app.setting("editOwn").switch(false);

   assert_eq!(app.double_tap(&Message::new(900)), None);
});
