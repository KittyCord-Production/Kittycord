use plugin_harness::{
   App,
   Device,
   scenario,
};

const BERLIN: Device = Device {
   os:     "Windows",
   client: "Discord Client",
   place:  "Berlin, Germany",
};

/// The devices the plugin has announced, checking once more first. It
/// checks as it starts, then every 20 minutes.
fn announced(app: &App) -> Vec<String> {
   app.restart();
   app.banners()
      .into_iter()
      .inspect(|banner| assert_eq!(banner.title, "New login to your account"))
      .map(|banner| banner.body)
      .collect()
}

scenario!(announces_a_device_that_signs_in_once, |app| {
   assert!(announced(app).is_empty());

   app.sign_in(BERLIN);

   assert_eq!(announced(app), [
      "Windows · Discord Client · Berlin, Germany"
   ]);
   assert_eq!(announced(app).len(), 1);
});

scenario!(names_a_device_discord_knows_nothing_of, |app| {
   app.sign_in(Device {
      os:     "",
      client: "",
      place:  "",
   });

   assert_eq!(announced(app), ["Unknown device"]);
});
