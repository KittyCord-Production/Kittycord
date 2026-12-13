use std::{
   cell::RefCell,
   collections::HashMap,
};

use exports::sunbird::plugin::rewrite_handler::Verdict;
use sunbird::plugin::{
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   host::current_user,
   json::Value,
   rewrite::intercept,
   storage,
   stores::{
      Cell,
      sql,
   },
   ui::{
      Action,
      Choice,
      MenuAction,
      MenuTarget,
      add_menu_action,
      toast,
   },
};
use sunbird_sdk::Event;

const STORED: &str = "servers";
const SILENCED_STORED: &str = "silencedUsers";

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "everywhere",
      title = "Also hide @everyone and @here everywhere",
      description = "Hides them on every server, not only the ones you picked.",
      default = false
   )]
   everywhere: bool,
   #[setting(
      key = "servers",
      title = "Server IDs",
      description = "Servers where pings stay hidden, separated by commas. Right click a server to \
                     pick one instead.",
      default = ""
   )]
   servers:    String,
   #[setting(
      key = "silencedUserIds",
      title = "Silenced user IDs",
      description = "Users whose pings stay hidden everywhere, separated by commas. Right click a person to pick one instead.",
      default = ""
   )]
   silenced:   String,
}

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   Create,
   Update,
   Roles,
   Member,
   Menu,
   UserMenu,
}

#[derive(Default)]
struct State {
   hooks:      Vec<Subscription>,
   action:     Option<Action>,
   user_action: Option<Action>,
   roles:      HashMap<u64, Vec<u64>>,
}

thread_local! {
   static STATE: RefCell<State> = RefCell::default();
}

fn picked() -> Vec<u64> {
   storage::get(STORED)
      .and_then(|raw| Vec::<u64>::parse(&raw))
      .unwrap_or_default()
}

fn hidden(guild: u64) -> bool {
   picked().contains(&guild)
      || Options::load()
         .servers
         .split(|c: char| !c.is_ascii_digit())
         .filter_map(|id| id.parse::<u64>().ok())
         .any(|id| id == guild)
}

fn silenced_picked() -> Vec<u64> {
   storage::get(SILENCED_STORED)
      .and_then(|raw| Vec::<u64>::parse(&raw))
      .unwrap_or_default()
}

fn silenced(author: Option<u64>) -> bool {
   let Some(author) = author else {
      return false;
   };
   silenced_picked().contains(&author)
      || Options::load()
         .silenced
         .split(|c: char| !c.is_ascii_digit())
         .filter_map(|id| id.parse::<u64>().ok())
         .any(|id| id == author)
}

fn silenced_list() -> Vec<u64> {
   let mut list = silenced_picked();
   for id in Options::load()
      .silenced
      .split(|c: char| !c.is_ascii_digit())
      .filter_map(|id| id.parse::<u64>().ok())
   {
      if !list.contains(&id) {
         list.push(id);
      }
   }
   list
}

fn toggle_silenced(user: u64) {
   let mut list = silenced_picked();
   let on = !list.contains(&user);
   if on {
      list.push(user);
   } else {
      list.retain(|id| *id != user);
   }
   if storage::set(SILENCED_STORED, &list.to_json()).is_err() {
      toast("Couldn't save that.");
      return;
   }
   toast(if on { "Pings from this person are now hidden." } else { "Pings from this person are shown again." });
}

fn silence(json: &Value) {
   json.set("mention_everyone", "false");
   json.set("mention_roles", "[]");
   json.set("mentions", "[]");
}

fn toggle(guild: u64) {
   let mut list = picked();
   let on = !list.contains(&guild);
   if on {
      list.push(guild);
   } else {
      list.retain(|id| *id != guild);
   }
   if storage::set(STORED, &list.to_json()).is_err() {
      toast("Couldn't save that.");
      return;
   }
   toast(if on {
      "Anti Ping is on for this server."
   } else {
      "Anti Ping is off for this server."
   });
}

async fn load_roles() {
   let Some(me) = current_user() else {
      return;
   };
   let query = "SELECT k, json_extract(CAST(v AS TEXT), '$.roles') FROM members WHERE k LIKE ?";
   let Ok(rows) = sql(query.to_owned(), vec![format!("%:{me:020}")]).await else {
      return;
   };
   STATE.with_borrow_mut(|state| {
      for row in rows.rows {
         let [Cell::Text(key), Cell::Text(roles)] = row.as_slice() else {
            continue;
         };
         let Some(guild) = key.split_once(':').and_then(|(guild, _)| guild.parse().ok()) else {
            continue;
         };
         let roles = Value::parse(roles)
            .map(|list| list.items().iter().filter_map(Value::unsigned).collect())
            .unwrap_or_default();
         state.roles.insert(guild, roles);
      }
   });
}

fn quiet(json: &Value, guild: u64, me: u64, all: bool) {
   if all && json.get("mention_everyone").and_then(|flag| flag.boolean()) == Some(true) {
      json.set("mention_everyone", "false");
   }
   if !hidden(guild) {
      return;
   }
   json.set("mention_everyone", "false");
   if let Some(mentions) = json.get("mentions") {
      let kept = mentions
         .items()
         .iter()
         .filter(|user| user.get("id").and_then(|id| id.unsigned()) != Some(me))
         .map(Value::to_text)
         .collect::<Vec<_>>();
      json.set("mentions", &format!("[{}]", kept.join(",")));
   }
   if let Some(mentioned) = json.get("mention_roles") {
      let mine = STATE
         .with_borrow(|state| state.roles.get(&guild).cloned())
         .unwrap_or_default();
      let kept = mentioned
         .items()
         .iter()
         .filter(|role| role.unsigned().is_none_or(|role| !mine.contains(&role)))
         .map(Value::to_text)
         .collect::<Vec<_>>();
      json.set("mention_roles", &format!("[{}]", kept.join(",")));
   }
}

struct AntiPing;

#[sunbird_sdk::plugin(
   platform: "desktop",
   settings: Options,
   grants: [gateway, rewrite],
   description: "Hides ping badges, sounds and popups on chosen servers or from chosen people instead of muting them",
   version: "0.2.0",
   author: "Kittycord",
   tags: Hook,
)]
impl Plugin for AntiPing {
   async fn init() -> Result<(), String> {
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      let mut hooks = vec![
         intercept(Hook::Create.into(), Event::MessageCreate.name(), all)?,
         intercept(Hook::Update.into(), Event::MessageUpdate.name(), all)?,
         subscribe(Hook::Roles.into(), Event::GuildCreate.name(), all)?,
         subscribe(Hook::Member.into(), Event::GuildMemberUpdate.name(), all)?,
      ];
      hooks.extend(subscribe(
         Hook::Roles.into(),
         Event::ReadySupplemental.name(),
         all,
      ));
      let row = MenuAction {
         row:         Choice {
            label:  "Toggle Anti Ping".to_owned(),
            icon:   None,
            danger: false,
         },
         priority:    0,
         conditional: false,
         children:    Vec::new(),
      };
      let action = add_menu_action(Hook::Menu.into(), MenuTarget::Guild, &row)
         .map_err(|err| format!("no menu row on servers: {}", err.name()))?;
      let user_row = MenuAction {
         row:         Choice {
            label:  "Toggle silenced pings".to_owned(),
            icon:   None,
            danger: false,
         },
         priority:    0,
         conditional: false,
         children:    Vec::new(),
      };
      let user_action = add_menu_action(Hook::UserMenu.into(), MenuTarget::User, &user_row)
         .map_err(|err| format!("no menu row on people: {}", err.name()))?;
      STATE.with_borrow_mut(|state| {
         state.hooks = hooks;
         state.action = Some(action);
         state.user_action = Some(user_action);
      });
      load_roles().await;
      Ok(())
   }

   fn rewrite(_tag: Hook, payload: &Payload) -> Verdict {
      let Some(me) = current_user() else {
         return Verdict::Keep;
      };
      if payload.author() == Some(me) {
         return Verdict::Keep;
      }
      if silenced(payload.author()) {
         silence(&payload.json());
         return Verdict::Keep;
      }
      let Some(guild) = payload.guild() else {
         return Verdict::Keep;
      };
      quiet(&payload.json(), guild, me, Options::load().everywhere);
      Verdict::Keep
   }

   fn menu_children(tag: Hook, target: MenuTarget, id: u64) -> Vec<Choice> {
      if tag != Hook::UserMenu || target != MenuTarget::User {
         return Vec::new();
      }
      let on = silenced_list().contains(&id);
      vec![Choice {
         label:  if on { "Silenced".to_owned() } else { "Not silenced".to_owned() },
         icon:   None,
         danger: false,
      }]
   }

   async fn gateway_event(tag: Hook, payload: &Payload) {
      match tag {
         Hook::Member => {
            let json = payload.json();
            let Some(guild) = payload.guild() else {
               return;
            };
            let mine = json
               .get("user")
               .and_then(|user| user.get("id")?.unsigned())
               == current_user();
            if mine {
               let roles = json
                  .get("roles")
                  .map(|list| list.items().iter().filter_map(Value::unsigned).collect())
                  .unwrap_or_default();
               STATE.with_borrow_mut(|state| state.roles.insert(guild, roles));
            }
         },
         _ => load_roles().await,
      }
   }

   async fn menu_action(tag: Hook, _child: Option<u32>, target: MenuTarget, id: u64) {
      match (tag, target) {
         (Hook::UserMenu, MenuTarget::User) => toggle_silenced(id),
         (_, MenuTarget::Guild) => toggle(id),
         _ => {},
      }
   }
}
