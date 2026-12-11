use std::cell::RefCell;

use exports::sunbird::plugin::rewrite_handler;
use sunbird::plugin::{
   discord::{
      Interceptor,
      Method,
      Response,
      Route,
   },
   discord_write::intercept_responses,
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   host::current_user,
   json::Value,
   rewrite::intercept,
};
use sunbird_sdk::{
   Api,
   Event,
};

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "keepOwn",
      title = "Keep my own",
      description = "Leave your own profile theming in place",
      default = true
   )]
   keep_own: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   Rewrite,
   ReadSelf,
}

const THEMING: [&str; 5] = [
   "avatar_decoration_data",
   "collectibles",
   "display_name_styles",
   "theme_colors",
   "profile_effect",
];

const EVENTS: [&str; 15] = [
   Event::ReadySupplemental.name(),
   "INITIAL_GUILD",
   Event::GuildCreate.name(),
   Event::MessageCreate.name(),
   Event::MessageUpdate.name(),
   "GUILD_MEMBER_ADD",
   "GUILD_MEMBER_UPDATE",
   "GUILD_MEMBERS_CHUNK",
   "GUILD_MEMBER_LIST_UPDATE",
   "PRESENCE_UPDATE",
   "PRESENCES_REPLACE",
   "THREAD_MEMBERS_UPDATE",
   Event::ChannelCreate.name(),
   Event::RelationshipAdd.name(),
   Event::RelationshipUpdate.name(),
];

thread_local! {
   static SELF: RefCell<Option<u64>> = const { RefCell::new(None) };
   static HOOKS: RefCell<Vec<Subscription>> = const { RefCell::new(Vec::new()) };
   static INTERCEPTORS: RefCell<Vec<Interceptor>> = const { RefCell::new(Vec::new()) };
}

/// Strips theming everywhere in `json`, leaving the user's own when they keep
/// it.
fn strip(json: &Value) {
   let keep = Options::load()
      .keep_own
      .then(|| SELF.with_borrow(|own| *own))
      .flatten();
   json.remove_deep(&THEMING.map(str::to_owned), keep);
}

struct NoProfileThemes;

#[sunbird_sdk::plugin(
      grants: [rewrite, discord_write],
   description: "Strips profile themes, effects, avatar decorations, and name styles",
   version: "0.3.0",
   author: "amaanq",
   tags: Hook,
   settings: Options,
)]
impl Plugin for NoProfileThemes {
   async fn init() -> Result<(), String> {
      SELF.set(current_user());
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      let mut hooks = Vec::new();
      for name in EVENTS {
         let hook = intercept(Hook::Rewrite.into(), name, all)?;
         hooks.push(hook);
      }
      let read_self = subscribe(Hook::ReadSelf.into(), Event::ReadySupplemental.name(), all)?;
      hooks.push(read_self);
      HOOKS.set(hooks);
      let interceptors = vec![
         intercept_responses(Hook::Rewrite.into(), &Route {
            method:   Some(Method::Get),
            endpoint: Api::Profile.into(),
         }),
         intercept_responses(Hook::Rewrite.into(), &Route {
            method:   Some(Method::Get),
            endpoint: Api::Messages.into(),
         }),
      ];
      INTERCEPTORS.set(interceptors);
      Ok(())
   }

   fn rewrite(_tag: Hook, payload: &Payload) -> rewrite_handler::Verdict {
      strip(&payload.json());
      rewrite_handler::Verdict::Keep
   }

   async fn gateway_event(tag: Hook, _payload: &Payload) {
      if tag == Hook::ReadSelf {
         SELF.set(current_user());
      }
   }

   async fn discord_rewrite_response(
      _tag: Hook,
      _request: sunbird::plugin::discord::Request,
      status: u16,
      body: &sunbird::plugin::entities::Body,
   ) -> Option<Response> {
      if !(200..300).contains(&status) {
         return None;
      }
      strip(&body.json()?);
      None
   }
}
