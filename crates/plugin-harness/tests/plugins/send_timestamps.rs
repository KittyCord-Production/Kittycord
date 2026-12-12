use std::time::{
   SystemTime,
   UNIX_EPOCH,
};

use plugin_harness::scenario;

scenario!(stamps_the_next_time_of_day, |app| {
   let sent = app.send("meet at `13:37`").expect("the message is sent");

   let at = sent
      .strip_prefix("meet at <t:")
      .and_then(|rest| rest.strip_suffix(":t>"))
      .and_then(|seconds| seconds.parse::<u64>().ok())
      .unwrap_or_else(|| panic!("no timestamp in {sent:?}"));
   let now = SystemTime::now()
      .duration_since(UNIX_EPOCH)
      .expect("the clock is past 1970")
      .as_secs();
   assert!(
      (now..=now + 86_400).contains(&at),
      "{at} is not within a day of {now}"
   );
});

scenario!(leaves_other_code_alone, |app| {
   assert_eq!(
      app.send("run `cargo build`").as_deref(),
      Some("run `cargo build`")
   );
});
