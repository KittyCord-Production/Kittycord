use plugin_harness::{
   Message,
   scenario,
};

scenario!(opens_a_page_with_the_raw_text, |app| {
   app.action().press(&Message::new(900).saying("**hi**"));

   let page = app.page();
   assert_eq!(page.title(), "View Raw · someone");
   assert!(page.texts().contains(&"**hi**"));
   assert_eq!(page.buttons(), [
      "Copy raw message",
      "Copy raw JSON",
      "Copy message ID"
   ]);
});

scenario!(copies_the_message_id, |app| {
   app.action().press(&Message::new(900).saying("**hi**"));

   app.page().press(2);

   assert_eq!(app.copied(), ["900"]);
   assert_eq!(app.toasts(), ["Copied message ID"]);
});

scenario!(offers_no_raw_text_for_a_message_without_any, |app| {
   app.action().press(&Message::new(900));

   assert_eq!(app.page().buttons(), ["Copy raw JSON", "Copy message ID"]);
});
