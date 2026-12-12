//! Runs built wasm plugins with no Discord.
//!
//! The runtime starts on the stand-in, which plays one Discord build's
//! gateway, and on a platform that records every call and refuses the ones
//! the client it stands in for lacks. [`Session`] is one plugin started that
//! way, and [`App`] drives one as a user would for a plugin's own tests,
//! written with [`scenario!`] in `tests/plugins/<name>.rs`.

mod app;
mod cache;
mod calls;
mod discord;
mod live;
mod probe;
mod recorder;
mod server;
mod session;

pub use app::{
   Action,
   Api,
   App,
   Banner,
   Button,
   Change,
   Channel,
   Draft,
   Event,
   Message,
   Method,
   Panel,
   Posted,
   Read,
   Received,
   Routine,
   Server,
   User,
   UserAction,
   run,
};
pub use discord::{
   Device,
   Reply,
};
pub use live::Live;
pub use probe::{
   Report,
   buttons,
   canary,
   probe,
   read_all,
   read_state,
};
pub use recorder::Host;
pub use server::{
   serve,
   sign_in,
};
pub use session::{
   Error,
   Paths,
   Session,
};

/// A test of the plugin the enclosing module is named after.
///
/// Module `quick_delete` tests `quick-delete`. The body gets the [`App`] the
/// plugin has started in and runs once as each client the plugin supports,
/// each time in a process of its own.
///
/// ```ignore
/// scenario!(shows_on_my_own_messages, |app| {
///    assert!(app.action("Quick Delete").shown_on(&Message::new(1).by(app.me())));
/// });
/// ```
#[macro_export]
macro_rules! scenario {
   ($name:ident, | $app:ident | $body:block) => {
      #[test]
      fn $name() {
         $crate::run(
            concat!(module_path!(), "::", stringify!($name)),
            |$app: &$crate::App| $body,
         );
      }
   };
}
