use plugin_harness::{
   Draft,
   scenario,
};

scenario!(leaves_messages_alone_while_off, |app| {
   let sent = app
      .post(Draft::new("secret").attachment("cat.png"))
      .expect("the message is sent");

   assert_eq!(sent.content(), "secret");
   assert_eq!(sent.attachments(), ["cat.png"]);
});

scenario!(spoilers_text_and_files_while_on, |app| {
   app.setting("enabled").switch(true);

   let sent = app
      .post(Draft::new("secret").attachment("cat.png"))
      .expect("the message is sent");

   assert_eq!(sent.content(), "||secret||");
   assert_eq!(sent.attachments(), ["SPOILER_cat.png"]);
});

scenario!(keeps_spoilers_the_user_wrote, |app| {
   app.setting("enabled").switch(true);

   let sent = app
      .post(Draft::new("the ||butler|| did it"))
      .expect("the message is sent");

   assert_eq!(sent.content(), "the ||butler|| did it");
});
