use plugin_harness::scenario;

scenario!(remembers_an_ignored_dm_after_a_restart, |app| {
   let dm = app.dm().open();
   drop(app.command("ignorecalls", ""));

   app.restart();
   drop(app.command("ignorecalls", "list"));

   assert_eq!(app.toasts(), [
      "Added this DM to the ignore list, so its calls won't ring".to_owned(),
      format!("Ignoring calls from {}", dm.id()),
   ]);
});

scenario!(ignores_no_server_channel, |app| {
   let _channel = app.server().channel().open();
   drop(app.command("ignorecalls", ""));
   drop(app.command("ignorecalls", "list"));

   assert_eq!(app.toasts(), [
      "Open a DM or group DM to ignore its calls",
      "No calls are ignored from here yet",
   ]);
});

scenario!(takes_a_dm_off_the_list_when_run_again, |app| {
   let _dm = app.dm().open();
   drop(app.command("ignorecalls", ""));
   drop(app.command("ignorecalls", ""));
   drop(app.command("ignorecalls", "list"));

   assert_eq!(app.toasts()[1..], [
      "Took this DM off the ignore list",
      "No calls are ignored from here yet",
   ]);
});
