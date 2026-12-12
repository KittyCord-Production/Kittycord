use plugin_harness::scenario;

scenario!(gives_an_upload_ten_random_characters, |app| {
   let names = app.upload(&["holiday-in-rome.png"]);

   let [name] = &names[..] else {
      panic!("one file went up as {names:?}");
   };
   let stem = name.strip_suffix(".png").expect("the extension stays");
   assert_eq!(stem.len(), 10);
   assert!(stem.bytes().all(|byte| byte.is_ascii_alphanumeric()));
});

scenario!(gives_every_upload_the_set_name, |app| {
   app.setting("method").pick("consistent");
   app.setting("prefix").text("up_");

   assert_eq!(app.upload(&["holiday-in-rome.png", "notes.txt"]), [
      "up_image.png",
      "up_image.txt"
   ]);
});
