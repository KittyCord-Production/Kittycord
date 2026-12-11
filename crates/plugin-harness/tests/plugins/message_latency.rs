use phoenix_runtime::Decoration;
use plugin_harness::{
   Event,
   Message,
   scenario,
};

/// A snowflake made `ms` milliseconds after Discord's epoch.
const fn at(ms: u64) -> u64 {
   ms << 22
}

const SENT: u64 = 100_000_000_000;

scenario!(marks_a_message_that_took_seven_seconds, |app| {
   let id = at(SENT + 7_000);
   app.gateway(Event::MessageCreate, &Message::new(id).nonce(at(SENT)));
   let header = app.decorations(Decoration::MessageHeader, id);
   assert_eq!(header.len(), 2);
   assert_eq!(header[1].text(), "7.0s");
});

scenario!(leaves_a_fast_message_alone, |app| {
   let id = at(SENT + 100);
   app.gateway(Event::MessageCreate, &Message::new(id).nonce(at(SENT)));
   assert_eq!(app.decorations(Decoration::MessageHeader, id), []);
});
