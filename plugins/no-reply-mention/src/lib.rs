use std::cell::RefCell;

use exports::sunbird::plugin::discord_write_handler;
use sunbird::plugin::{
   discord::{
      Interceptor,
      Method,
      Request,
      Route,
   },
   discord_write::intercept_requests,
   entities::Body,
};
use sunbird_sdk::Api;

thread_local! {
   static HOOK: RefCell<Option<Interceptor>> = const { RefCell::new(None) };
}

struct NoReplyMention;

#[sunbird_sdk::plugin(grants: [discord_write], description: "Stops your replies from pinging the person you reply to", version: "0.2.0", author: "amaanq")]
impl Plugin for NoReplyMention {
   async fn init() -> Result<(), String> {
      let hook = intercept_requests(0, &Route {
         method:   Some(Method::Post),
         endpoint: Api::Messages.into(),
      });
      HOOK.set(Some(hook));
      Ok(())
   }

   fn discord_request(
      _tag: u32,
      _request: Request,
      body: &Body,
   ) -> discord_write_handler::RequestVerdict {
      for message in body.messages() {
         if message.reply_to().is_none() {
            continue;
         }
         if !message.reply_ping() {
            continue;
         }
         let _ = message.set_reply_ping(false);
      }
      discord_write_handler::RequestVerdict::Keep
   }
}
