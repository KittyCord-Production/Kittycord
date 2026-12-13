mod lists;

use std::cell::RefCell;

use exports::sunbird::plugin::rewrite_handler;
use sunbird::plugin::{
   discord::{
      Interceptor,
      Method,
      Request,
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
   json::{
      Kind,
      Value,
   },
   log::{
      Level,
      write,
   },
   rewrite::intercept,
   storage,
   ui::{
      Choice,
      MessageAction,
      add_message_action,
      toast,
   },
};
use sunbird_sdk::{
   Api,
   Event,
};

#[derive(Clone, sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "usersToBlock",
      title = "Hidden user IDs",
      description = "User IDs separated by commas. Messages from these users are hidden on this \
                     device only",
      default = "",
      multiline
   )]
   users_to_block:  String,
   #[setting(
      key = "hideBlockedUsers",
      title = "Also hide Discord blocked users",
      description = "Hide messages from users you blocked in Discord",
      default = true
   )]
   hide_blocked:    bool,
   #[setting(
      key = "guildBlackList",
      title = "Disabled server IDs",
      description = "Server IDs where this plugin stays off, separated by commas",
      default = ""
   )]
   guild_blacklist: String,
   #[setting(
      key = "guildWhiteList",
      title = "Enabled server IDs",
      description = "When set, this plugin only runs in these servers, separated by commas",
      default = ""
   )]
   guild_whitelist: String,
}

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   MessageCreate,
   MessageUpdate,
   Ready,
   MessageAction,
   MessagesGet,
   RelationshipsGet,
}

const REL_BLOCKED: u64 = 2;
const HIDDEN_KEY: &str = "hiddenUsers";

struct State {
   manual:     Vec<String>,
   blocked:    Vec<String>,
   self_id:    Option<u64>,
   _hooks:     Vec<Subscription>,
   _responses: Vec<Interceptor>,
   _action:    Option<sunbird::plugin::ui::Action>,
}

thread_local! {
   static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn snowflake_str(value: &Value) -> Option<String> {
   if value.kind() == Kind::Text {
      return value.text();
   }
   value.unsigned().map(|id| id.to_string())
}

fn relationship_blocked(rel: &Value) -> (Option<String>, bool) {
   let id = rel
      .get("id")
      .and_then(|value| snowflake_str(&value))
      .or_else(|| {
         rel.get("user")
            .and_then(|user| user.get("id"))
            .and_then(|id| snowflake_str(&id))
      });
   let blocked = rel.get("type").and_then(|v| v.unsigned()) == Some(REL_BLOCKED);
   (id, blocked)
}

fn apply_relationships(list: &[Value]) {
   STATE.with_borrow_mut(|state| {
      let Some(state) = state.as_mut() else {
         return;
      };
      state.blocked.clear();
      for rel in list {
         let (Some(id), true) = relationship_blocked(rel) else {
            continue;
         };
         if !state.blocked.contains(&id) {
            state.blocked.push(id);
         }
      }
   });
}

fn should_hide(author: Option<u64>, guild: Option<u64>) -> bool {
   let Some(author) = author else {
      return false;
   };
   let options = Options::load();
   let blacklist = lists::parse_ids(&options.guild_blacklist);
   let whitelist = lists::parse_ids(&options.guild_whitelist);
   if !lists::guild_allows(guild, &blacklist, &whitelist) {
      return false;
   }
   let id = author.to_string();
   let manual_setting = lists::parse_ids(&options.users_to_block);
   if manual_setting.iter().any(|entry| entry == &id) {
      return true;
   }
   let stored = STATE.with_borrow(|state| {
      state
         .as_ref()
         .is_some_and(|state| state.manual.iter().any(|entry| entry == &id))
   });
   if stored {
      return true;
   }
   if !options.hide_blocked {
      return false;
   }
   STATE.with_borrow(|state| {
      state
         .as_ref()
         .is_some_and(|state| state.blocked.iter().any(|entry| entry == &id))
   })
}

fn author_of(message: &Value) -> Option<u64> {
   message
      .get("author")
      .and_then(|author| author.get("id"))
      .and_then(|id| id.unsigned())
}

fn guild_of(message: &Value) -> Option<u64> {
   message.get("guild_id").and_then(|id| id.unsigned())
}

fn is_self(message: &Value) -> bool {
   let author = author_of(message);
   let self_id = STATE.with_borrow(|state| state.as_ref().and_then(|state| state.self_id));
   let self_id = self_id.or_else(current_user);
   author.is_some() && author == self_id
}

fn visible_values(list: &[Value]) -> Vec<String> {
   list
      .iter()
      .filter(|message| !should_hide(author_of(message), guild_of(message)))
      .map(Value::to_text)
      .collect()
}

fn to_array_text(items: &[String]) -> String {
   let mut out = String::from("[");
   for (index, item) in items.iter().enumerate() {
      if index > 0 {
         out.push(',');
      }
      out.push_str(item);
   }
   out.push(']');
   out
}

fn toggle_manual(author: u64) {
   let id = author.to_string();
   let mut manual = STATE.with_borrow(|state| {
      state
         .as_ref()
         .map(|state| state.manual.clone())
         .unwrap_or_default()
   });
   let added = if let Some(at) = manual.iter().position(|entry| entry == &id) {
      manual.remove(at);
      false
   } else {
      manual.push(id);
      true
   };
   let joined = manual.join(", ");
   if storage::set(HIDDEN_KEY, &joined).is_err() {
      write(Level::Warn, "saving hidden users failed");
      toast("Could not save hidden users.");
      return;
   }
   STATE.with_borrow_mut(|state| {
      if let Some(state) = state.as_mut() {
         state.manual = manual;
      }
   });
   toast(if added {
      "User hidden on this device."
   } else {
      "User shown again."
   });
}

struct ClientSideBlock;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [rewrite, discord_write, gateway],
   description: "Hides messages from chosen users on this device only",
   version: "0.1.0",
   author: "Kittycord",
   restart: true,
   tags: Hook,
   settings: Options,
)]
impl Plugin for ClientSideBlock {
   async fn init() -> Result<(), String> {
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      let mut hooks = vec![
         intercept(Hook::MessageCreate.into(), Event::MessageCreate.name(), all)?,
         intercept(Hook::MessageUpdate.into(), Event::MessageUpdate.name(), all)?,
      ];
      hooks.extend(subscribe(Hook::Ready.into(), Event::Ready.name(), all).ok());
      let responses = vec![
         intercept_responses(Hook::MessagesGet.into(), &Route {
            method:   Some(Method::Get),
            endpoint: Api::Messages.into(),
         }),
         intercept_responses(Hook::RelationshipsGet.into(), &Route {
            method:   Some(Method::Get),
            endpoint: Api::Relationships.into(),
         }),
      ];
      let action = add_message_action(Hook::MessageAction.into(), &MessageAction {
         row:         Choice {
            label:  "Hide user".to_owned(),
            icon:   None,
            danger: false,
         },
         priority:    0,
         conditional: false,
         children:    vec![],
      })
      .ok();
      STATE.set(Some(State {
         manual:     Vec::new(),
         blocked:    Vec::new(),
         self_id:    current_user(),
         _hooks:     hooks,
         _responses: responses,
         _action:    action,
      }));
      let stored = storage::get(HIDDEN_KEY).unwrap_or_default();
      STATE.with_borrow_mut(|state| {
         if let Some(state) = state.as_mut() {
            state.manual = lists::parse_ids(&stored);
         }
      });
      match sunbird::plugin::discord::get("/users/@me/relationships".to_owned()).await {
         Ok(response) if (200..300).contains(&response.status) => {
            if let Some(data) = Value::parse(&response.body)
               && data.kind() == Kind::Array
            {
               apply_relationships(&data.items());
            }
         },
         Ok(response) => {
            write(
               Level::Warn,
               &format!("relationships HTTP {}", response.status),
            )
         },
         Err(err) => write(Level::Warn, &format!("loading relationships: {err:?}")),
      }
      Ok(())
   }

   fn rewrite(_tag: Hook, payload: &Payload) -> rewrite_handler::Verdict {
      let json = payload.json();
      if is_self(&json) {
         return rewrite_handler::Verdict::Keep;
      }
      if should_hide(author_of(&json), guild_of(&json)) {
         rewrite_handler::Verdict::Drop
      } else {
         rewrite_handler::Verdict::Keep
      }
   }

   async fn gateway_event(tag: Hook, payload: &Payload) {
      if tag != Hook::Ready {
         return;
      }
      let user_id = payload
         .json()
         .get("user")
         .and_then(|user| user.get("id"))
         .and_then(|id| id.unsigned());
      if let Some(user_id) = user_id {
         STATE.with_borrow_mut(|state| {
            if let Some(state) = state.as_mut() {
               state.self_id = Some(user_id);
            }
         });
      }
   }

   async fn message_action(
      _tag: Hook,
      _child: Option<u32>,
      message: &sunbird::plugin::entities::Message,
   ) {
      let Some(author) = message.author().and_then(|user| user.id()) else {
         toast("Could not identify the author.");
         return;
      };
      if Some(author) == current_user() {
         toast("You cannot hide yourself.");
         return;
      }
      toggle_manual(author);
   }

   async fn discord_rewrite_response(
      tag: Hook,
      _request: Request,
      status: u16,
      body: &sunbird::plugin::entities::Body,
   ) -> Option<Response> {
      if !(200..300).contains(&status) {
         return None;
      }
      if tag == Hook::RelationshipsGet {
         let text = body.text()?;
         let data = Value::parse(&text)?;
         if data.kind() == Kind::Array {
            apply_relationships(&data.items());
         }
         return None;
      }
      if tag != Hook::MessagesGet {
         return None;
      }
      let text = body.text()?;
      let list = Value::parse(&text)?;
      if list.kind() != Kind::Array {
         return None;
      }
      let items = list.items();
      let kept = visible_values(&items);
      if kept.len() == items.len() {
         return None;
      }
      Some(Response {
         status,
         body: to_array_text(&kept),
      })
   }
}
