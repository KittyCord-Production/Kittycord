use phoenix_runtime::MountSlot;
use plugin_harness::scenario;

scenario!(reads_a_server_whose_ping_is_in_a_muted_channel, |app| {
   let quiet = app.server();
   let chatty = app.server();
   chatty.channel().message();
   let pinged = app.server();
   pinged.channel().muted().ping();

   app.button(MountSlot::ServerList).press();

   assert!(!quiet.unread() && !chatty.unread());
   assert_eq!(pinged.mentions(), 0);
   assert_eq!(app.toasts(), ["Marked 2 servers as read"]);
});

scenario!(leaves_unread_dms_alone, |app| {
   let dm = app.dm();
   dm.ping();

   app.button(MountSlot::ServerList).press();

   assert!(dm.unread());
   assert_eq!(app.toasts(), [
      "No unread servers (1 unread DM left untouched)"
   ]);
});
