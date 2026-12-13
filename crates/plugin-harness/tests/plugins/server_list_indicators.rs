use phoenix_runtime::MountSlot;
use plugin_harness::{
   Change,
   scenario,
};

scenario!(counts_online_friends, |app| {
   app.user().befriend();
   app.user().befriend();
   app.change(Change::Presences);

   app.button(MountSlot::ServerList).press();

   assert_eq!(app.button(MountSlot::ServerList).label(), "2 online");
});

scenario!(counts_servers_when_set_to, |app| {
   let _server = app.server();
   app.user().befriend();
   app.change(Change::Presences);

   app.setting("mode").pick("both");

   assert_eq!(
      app.button(MountSlot::ServerList).label(),
      "1 online\n1 server"
   );
});
