use plugin_harness::{
   Change,
   Event,
   Message,
   scenario,
};

fn post(channel: u64) -> Message {
   Message::new(900)
      .in_channel(channel)
      .file("photo.png")
      .file("clip.mp4")
      .file("notes.txt")
}

scenario!(spoilers_media_in_an_age_restricted_channel, |app| {
   app.change(Change::AgeRestricted { channel: 500 });

   let shown = app
      .receive(Event::MessageCreate, &post(500))
      .expect("Discord takes the message");

   assert_eq!(shown.spoilered(), ["photo.png", "clip.mp4"]);
});

scenario!(leaves_other_channels_alone, |app| {
   app.change(Change::AgeRestricted { channel: 500 });

   let shown = app
      .receive(Event::MessageCreate, &post(501))
      .expect("Discord takes the message");

   assert_eq!(shown.spoilered(), [""; 0]);
});

scenario!(leaves_the_kinds_that_are_switched_off, |app| {
   app.change(Change::AgeRestricted { channel: 500 });
   app.setting("blurVideos").switch(false);

   let shown = app
      .receive(Event::MessageCreate, &post(500))
      .expect("Discord takes the message");

   assert_eq!(shown.spoilered(), ["photo.png"]);
});
