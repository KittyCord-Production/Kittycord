use plugin_harness::scenario;

scenario!(sends_links_through_the_default_mirrors, |app| {
   assert_eq!(
      app.send("https://x.com/sunbird/status/1").as_deref(),
      Some("https://fixupx.com/sunbird/status/1")
   );
   assert_eq!(
      app.send("https://www.instagram.com/reel/abc/").as_deref(),
      Some("https://kkinstagram.com/reel/abc/")
   );
});

scenario!(leaves_a_site_that_is_switched_off, |app| {
   app.setting("twitter").switch(false);

   assert_eq!(
      app.send("https://x.com/sunbird/status/1").as_deref(),
      Some("https://x.com/sunbird/status/1")
   );
});

scenario!(prefers_a_custom_mirror, |app| {
   app.setting("customTwitterDomain").text("example.org");

   assert_eq!(
      app.send("https://twitter.com/sunbird/status/1").as_deref(),
      Some("https://example.org/sunbird/status/1")
   );
});
