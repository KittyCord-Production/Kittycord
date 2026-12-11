use std::{
   cell::RefCell,
   collections::{
      BTreeMap,
      HashMap,
      HashSet,
   },
};

use exports::sunbird::plugin::discord_write_handler::RequestVerdict;
use sunbird::plugin::{
   discord::{
      Endpoint,
      Interceptor,
      Method,
      Pattern,
      Request,
      Route,
      observe,
   },
   discord_write::intercept_requests,
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   host::{
      current_user,
      now,
   },
   json::Value,
   log::{
      Level,
      write,
   },
   settings::{
      Kind as SettingsKind,
      Spec,
      SwitchSpec,
      Value as SettingValue,
      define as define_page,
      get as get_setting,
   },
   storage,
   stores::{
      Cell,
      Rows,
      sql,
   },
   ui::{
      PictureShape,
      copy,
      notify,
      notify_picture,
      toast,
   },
};
use sunbird_sdk::Event;

const FRIEND: u64 = 1;
const INCOMING_REQUEST: u64 = 3;
const GROUP_DM: u64 = 3;
// A removal this soon after your own request to remove it is yours, not theirs.
const SELF_ACTION_MS: u64 = 20 * 1000;
const HISTORY_MAX: usize = 50;

#[derive(Clone, Copy, PartialEq, Eq, Debug, sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
enum Kind {
   Friend,
   Request,
   Server,
   Group,
}

const KINDS: [(Kind, &str, &str, &str); 4] = [
   (
      Kind::Friend,
      "No longer friends",
      "is no longer your friend. They removed you or blocked you, or you did it from another \
       device.",
      "left your friends list while Discord was closed.",
   ),
   (
      Kind::Request,
      "Friend request cancelled",
      "cancelled their friend request.",
      "cancelled their friend request while Discord was closed.",
   ),
   (
      Kind::Server,
      "Removed from a server",
      "is no longer in your servers. You were kicked or banned, or left it from another device.",
      "left your servers while Discord was closed.",
   ),
   (
      Kind::Group,
      "Removed from a group",
      "is no longer in your groups. You were removed, or left it from another device.",
      "left your groups while Discord was closed.",
   ),
];

#[derive(Clone, Debug, Default, sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
struct Snapshot {
   #[json(default)]
   friends: BTreeMap<String, String>,
   #[json(default)]
   servers: BTreeMap<String, String>,
   #[json(default)]
   groups:  BTreeMap<String, String>,
}

#[derive(Clone, Debug, sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
struct Entry {
   at:      u64,
   kind:    Kind,
   name:    String,
   offline: bool,
}

#[derive(Clone)]
struct Person {
   typ:  u64,
   name: String,
}

struct SelfAction {
   at:   u64,
   done: bool,
   /// A removal that arrived before the request's response, reported if it fails.
   held: Option<(Kind, String)>,
}

#[derive(Default)]
struct State {
   people:       HashMap<String, Person>,
   servers:      HashMap<String, String>,
   groups:       HashMap<String, String>,
   /// Avatars and icons by `user:`, `server:` or `group:` and the id, kept
   /// after a removal so its banner can show the picture.
   pictures:     HashMap<String, String>,
   self_actions: HashMap<String, SelfAction>,
   me:           Option<String>,
   previous:     HashMap<String, Option<Snapshot>>,
   checked:      HashSet<String>,
}

thread_local! {
   static STATE: RefCell<State> = RefCell::new(State::default());
   static SUBSCRIPTIONS: RefCell<Vec<Subscription>> = const { RefCell::new(Vec::new()) };
   static INTERCEPTORS: RefCell<Vec<Interceptor>> = const { RefCell::new(Vec::new()) };
}

#[derive(Clone, Copy, sunbird_sdk::Tag)]
enum Hook {
   RelationshipAdd,
   RelationshipUpdate,
   RelationshipRemove,
   GuildCreate,
   GuildDelete,
   ChannelRecipientRemove,
   ChannelDelete,
   ReadySupplemental,
   GuildMeDelete,
   GuildDeletePath,
   GuildDeletePost,
   RelationshipDelete,
   RelationshipPut,
   ChannelDeletePath,
}

fn plain(id: &str) -> Option<String> {
   let text = id.split(':').next_back().unwrap_or(id);
   if text.is_empty() || !text.chars().all(|c| c.is_ascii_digit()) {
      return None;
   }
   let stripped = text.trim_start_matches('0');
   Some(if stripped.is_empty() {
      "0".to_owned()
   } else {
      stripped.to_owned()
   })
}

fn snowflake_str(value: &Value) -> Option<String> {
   if value.kind() == sunbird::plugin::json::Kind::Text {
      return value.text().and_then(|text| plain(&text));
   }
   value.unsigned().and_then(|n| plain(&n.to_string()))
}

fn string_id(json: &Value, key: &str) -> Option<String> {
   snowflake_str(&json.get(key)?)
}

fn person_name(username: Option<&str>, display: Option<&str>, id: &str) -> String {
   match (display, username) {
      (Some(display), Some(username)) if display != username => format!("{display} (@{username})"),
      (_, Some(username)) => format!("@{username}"),
      (Some(display), _) => display.to_owned(),
      (None, None) => format!("user {id}"),
   }
}

/// What a picture is keyed by for `kind`.
const fn target(kind: Kind) -> &'static str {
   match kind {
      Kind::Friend | Kind::Request => "user",
      Kind::Server => "server",
      Kind::Group => "group",
   }
}

/// The CDN picture of `id` under `target`, from its image `hash`. A user
/// without one gets Discord's default avatar; a server or group, nothing.
fn picture_url(target: &str, id: &str, hash: Option<&str>) -> Option<String> {
   let hash = hash.filter(|hash| {
      !hash.is_empty() && hash.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
   });
   let path = match (target, hash) {
      ("user", Some(hash)) => format!("avatars/{id}/{hash}.png?size=80"),
      ("user", None) => format!("embed/avatars/{}.png", (id.parse::<u64>().ok()? >> 22) % 6),
      ("server", Some(hash)) => format!("icons/{id}/{hash}.png?size=80"),
      ("group", Some(hash)) => format!("channel-icons/{id}/{hash}.png?size=80"),
      _ => return None,
   };
   Some(format!("https://cdn.discordapp.com/{path}"))
}

fn user_name(user: &Value, id: &str) -> String {
   let username = user.get("username").and_then(|value| value.text());
   let display = user.get("global_name").and_then(|value| value.text());
   person_name(username.as_deref(), display.as_deref(), id)
}

fn json_extract(path: &str) -> String {
   format!("json_extract(CAST(v AS TEXT), '$.{path}')")
}

fn cell_opt(rows: &Rows, column: &str, row: usize) -> Option<String> {
   let index = rows.columns.iter().position(|name| name == column)?;
   match rows.rows.get(row)?.get(index)? {
      Cell::Text(text) => Some(text.clone()),
      Cell::Integer(value) => Some(value.to_string()),
      Cell::Real(value) => Some(value.to_string()),
      Cell::Blob(bytes) => String::from_utf8(bytes.clone()).ok(),
      _ => None,
   }
}

async fn load_cache() -> Result<(), String> {
   let users = sql(
      format!(
         "SELECT k, {} AS username, {} AS global_name, {} AS avatar FROM users",
         json_extract("username"),
         json_extract("global_name"),
         json_extract("avatar"),
      ),
      Vec::new(),
   )
   .await?;
   let mut user_names: HashMap<String, (Option<String>, Option<String>)> = HashMap::new();
   let mut pictures: HashMap<String, String> = HashMap::new();
   for i in 0..users.rows.len() {
      let Some(k) = cell_opt(&users, "k", i) else {
         continue;
      };
      let Some(id) = plain(&k) else {
         continue;
      };
      let username = cell_opt(&users, "username", i).filter(|text| !text.is_empty());
      let global = cell_opt(&users, "global_name", i).filter(|text| !text.is_empty());
      let avatar = cell_opt(&users, "avatar", i);
      if let Some(url) = picture_url("user", &id, avatar.as_deref()) {
         pictures.insert(format!("user:{id}"), url);
      }
      user_names.insert(id, (username, global));
   }

   let people_rows = sql(
      format!(
         "SELECT {} AS id, {} AS type FROM relationships",
         json_extract("user_id"),
         json_extract("type"),
      ),
      Vec::new(),
   )
   .await?;
   let mut people: HashMap<String, Person> = HashMap::new();
   for i in 0..people_rows.rows.len() {
      let Some(k) = cell_opt(&people_rows, "id", i) else {
         continue;
      };
      let Some(id) = plain(&k) else {
         continue;
      };
      let Some(type_text) = cell_opt(&people_rows, "type", i) else {
         continue;
      };
      let Some(typ) = type_text.parse::<u64>().ok() else {
         continue;
      };
      let (username, global) = user_names.get(&id).cloned().unwrap_or((None, None));
      let name = person_name(username.as_deref(), global.as_deref(), &id);
      people.insert(id, Person { typ, name });
   }

   let guilds_rows = sql(
      format!(
         "SELECT k, {} AS name, {} AS icon FROM guilds",
         json_extract("properties.name"),
         json_extract("properties.icon"),
      ),
      Vec::new(),
   )
   .await?;
   let mut servers: HashMap<String, String> = HashMap::new();
   for i in 0..guilds_rows.rows.len() {
      let Some(k) = cell_opt(&guilds_rows, "k", i) else {
         continue;
      };
      let Some(id) = plain(&k) else {
         continue;
      };
      let name = cell_opt(&guilds_rows, "name", i).filter(|text| !text.is_empty());
      let icon = cell_opt(&guilds_rows, "icon", i);
      if let Some(url) = picture_url("server", &id, icon.as_deref()) {
         pictures.insert(format!("server:{id}"), url);
      }
      servers.insert(id.clone(), name.unwrap_or_else(|| format!("server {id}")));
   }

   let groups_rows = sql(
      format!(
         "SELECT k, {} AS name, {} AS recipients, {} AS icon FROM channels WHERE {} = {GROUP_DM}",
         json_extract("name"),
         json_extract("recipient_ids"),
         json_extract("icon"),
         json_extract("type"),
      ),
      Vec::new(),
   )
   .await?;
   let mut groups: HashMap<String, String> = HashMap::new();
   for i in 0..groups_rows.rows.len() {
      let Some(k) = cell_opt(&groups_rows, "k", i) else {
         continue;
      };
      let Some(id) = plain(&k) else {
         continue;
      };
      let icon = cell_opt(&groups_rows, "icon", i);
      if let Some(url) = picture_url("group", &id, icon.as_deref()) {
         pictures.insert(format!("group:{id}"), url);
      }
      let name_text = cell_opt(&groups_rows, "name", i).filter(|text| !text.is_empty());
      let mut name = name_text.unwrap_or_default();
      if name.is_empty() {
         let recipients_text = cell_opt(&groups_rows, "recipients", i);
         name = recipients_text
            .and_then(|text| Value::parse(&text))
            .map(|ids| {
               let names: Vec<String> = ids
                  .items()
                  .iter()
                  .take(3)
                  .map(|id| {
                     let plain_id = snowflake_str(id).unwrap_or_default();
                     let (username, global) =
                        user_names.get(&plain_id).cloned().unwrap_or((None, None));
                     person_name(username.as_deref(), global.as_deref(), &plain_id)
                  })
                  .collect();
               format!("group with {}", names.join(", "))
            })
            .unwrap_or_else(|| "a group".to_owned());
      }
      groups.insert(id, name);
   }

   STATE.with_borrow_mut(|state| {
      state.people = people;
      state.servers = servers;
      state.groups = groups;
      state.pictures.extend(pictures);
   });
   Ok(())
}

fn snapshot() -> Snapshot {
   STATE.with_borrow(|state| {
      let friends = state
         .people
         .iter()
         .filter(|(_, person)| person.typ == FRIEND)
         .map(|(id, person)| (id.clone(), person.name.clone()))
         .collect();
      Snapshot {
         friends,
         servers: state.servers.clone().into_iter().collect(),
         groups: state.groups.clone().into_iter().collect(),
      }
   })
}

fn save_snapshot() {
   STATE.with_borrow(|state| {
      let Some(me) = state.me.clone() else {
         return;
      };
      let snap = snapshot();
      let _ = storage::set(&format!("snapshot:{me}"), &snap.to_json());
   });
}

fn history(me: &str) -> Vec<Entry> {
   let Some(text) = storage::get(&format!("history:{me}")) else {
      return Vec::new();
   };
   Vec::<Entry>::parse(&text).unwrap_or_default()
}

fn save_history(me: &str, entries: &Vec<Entry>) {
   let _ = storage::set(&format!("history:{me}"), &entries.to_json());
}

fn when(at: u64) -> String {
   let secs = at / 1000;
   let days = secs / 86_400;
   let rem = secs % 86_400;
   let hour = rem / 3600;
   let minute = (rem % 3600) / 60;
   let (year, month, day) = civil_from_days(days);
   format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

fn civil_from_days(days: u64) -> (u64, u64, u64) {
   let z = days + 719_468;
   let era = z / 146_097;
   let doe = z % 146_097;
   let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
   let y = yoe + era * 400;
   let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
   let mp = (5 * doy + 2) / 153;
   let d = doy - (153 * mp + 2) / 5 + 1;
   let m = if mp < 10 { mp + 3 } else { mp - 9 };
   (if m <= 2 { y + 1 } else { y }, m, d)
}

fn enabled(kind: Kind) -> bool {
   match get_setting(match kind {
      Kind::Friend => "friends",
      Kind::Request => "requests",
      Kind::Server => "servers",
      Kind::Group => "groups",
   }) {
      SettingValue::Switch(on) => on,
      _ => true,
   }
}

fn offline_enabled() -> bool {
   !matches!(get_setting("offline"), SettingValue::Switch(false))
}

fn saved_name(key: &str, id: &str) -> Option<String> {
   STATE.with_borrow(|state| {
      let me = state.me.clone()?;
      let snap = state.previous.get(&me).cloned().flatten()?;
      let map = match key {
         "friends" => &snap.friends,
         "servers" => &snap.servers,
         "groups" => &snap.groups,
         _ => return None,
      };
      map.get(id).cloned()
   })
}

fn report(kind: Kind, id: &str, name: String, offline: bool) {
   if !enabled(kind) {
      return;
   }
   let Some((_, title, live, offline_text)) = KINDS.iter().find(|(k, ..)| *k == kind) else {
      return;
   };
   let body = if offline {
      format!("{name} {offline_text}")
   } else {
      format!("{name} {live}")
   };
   let key = format!("{}:{id}", target(kind));
   match STATE.with_borrow(|state| state.pictures.get(&key).cloned()) {
      Some(url) => {
         let shape = if kind == Kind::Server {
            PictureShape::Square
         } else {
            PictureShape::Circle
         };
         notify_picture(title, Some(&body), true, &url, shape);
      },
      None => notify(title, Some(&body), true),
   }
   let entry = Entry {
      at: now(),
      kind,
      name,
      offline,
   };
   let Some(me) = STATE.with_borrow(|state| state.me.clone()) else {
      return;
   };
   let mut past = history(&me);
   past.insert(0, entry);
   past.truncate(HISTORY_MAX);
   save_history(&me, &past);
   define_settings();
}

fn self_target(tag: Hook, path: &str) -> Option<(&'static str, String)> {
   match tag {
      Hook::GuildMeDelete => Some(("server", last_id(path)?)),
      Hook::GuildDeletePath | Hook::GuildDeletePost => {
         let rest = path.strip_prefix("/guilds/")?;
         let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
         if digits.is_empty() {
            return None;
         }
         match &rest[digits.len()..] {
            "" | "/delete" => Some(("server", plain(&digits)?)),
            _ => None,
         }
      },
      Hook::RelationshipDelete | Hook::RelationshipPut => Some(("user", last_id(path)?)),
      Hook::ChannelDeletePath => {
         let id = path
            .strip_prefix("/channels/")
            .filter(|rest| !rest.contains('/'))
            .and_then(plain)?;
         Some(("group", id))
      },
      _ => None,
   }
}

fn last_id(path: &str) -> Option<String> {
   let text = path.split('?').next().unwrap_or(path);
   let digits: String = text
      .chars()
      .rev()
      .take_while(|c| c.is_ascii_digit())
      .collect::<String>()
      .chars()
      .rev()
      .collect();
   if digits.is_empty() {
      return None;
   }
   plain(&digits)
}

fn self_removal(target: &str, id: &str, kind: Kind, name: &str) -> bool {
   let at = now();
   STATE.with_borrow_mut(|state| {
      let Some(action) = state.self_actions.get_mut(&format!("{target}:{id}")) else {
         return false;
      };
      if at.saturating_sub(action.at) >= SELF_ACTION_MS {
         return false;
      }
      if !action.done {
         action.held = Some((kind, name.to_owned()));
      }
      true
   })
}

fn restore(kind: Kind, id: String, name: String) {
   STATE.with_borrow_mut(|state| {
      match kind {
         Kind::Friend => {
            state.people.insert(id, Person { typ: FRIEND, name });
         },
         Kind::Server => {
            state.servers.insert(id, name);
         },
         Kind::Group => {
            state.groups.insert(id, name);
         },
         Kind::Request => {},
      }
   });
}

struct Current {
   path: &'static str,
   ids:  fn(&Value) -> Vec<String>,
}

fn current_list(kind: Kind) -> Current {
   match kind {
      Kind::Friend => {
         Current {
            path: "/users/@me/relationships",
            ids:  |body| {
               body
                  .items()
                  .iter()
                  .filter(|row| row.get("type").and_then(|v| v.unsigned()) == Some(FRIEND))
                  .filter_map(|row| {
                     string_id_value(row, "id").or_else(|| {
                        row.get("user")
                           .and_then(|user| user.get("id"))
                           .and_then(|id| id.text())
                           .and_then(|text| plain(&text))
                     })
                  })
                  .collect()
            },
         }
      },
      Kind::Server => {
         Current {
            path: "/users/@me/guilds?limit=200",
            ids:  |body| {
               body
                  .items()
                  .iter()
                  .filter_map(|row| string_id_value(row, "id"))
                  .collect()
            },
         }
      },
      Kind::Group => {
         Current {
            path: "/users/@me/channels",
            ids:  |body| {
               body
                  .items()
                  .iter()
                  .filter(|row| row.get("type").and_then(|v| v.unsigned()) == Some(GROUP_DM))
                  .filter_map(|row| string_id_value(row, "id"))
                  .collect()
            },
         }
      },
      Kind::Request => {
         Current {
            path: "/users/@me/relationships",
            ids:  |_| Vec::new(),
         }
      },
   }
}

fn string_id_value(row: &Value, key: &str) -> Option<String> {
   snowflake_str(&row.get(key)?)
}

async fn current(kind: Kind) -> Option<HashSet<String>> {
   let list = current_list(kind);
   let response = sunbird::plugin::discord::get(list.path.to_owned())
      .await
      .ok()?;
   if !(200..300).contains(&response.status) {
      return None;
   }
   let body = Value::parse(&response.body)
      .filter(|body| body.kind() == sunbird::plugin::json::Kind::Array)?;
   Some((list.ids)(&body).into_iter().collect())
}

async fn check_offline(previous: &Snapshot) {
   let now_snap = snapshot();
   let lists = [
      (Kind::Friend, &previous.friends, &now_snap.friends),
      (Kind::Server, &previous.servers, &now_snap.servers),
      (Kind::Group, &previous.groups, &now_snap.groups),
   ];
   for (kind, before, after) in lists {
      let gone: Vec<String> = before
         .keys()
         .filter(|id| !after.contains_key(*id))
         .cloned()
         .collect();
      if gone.is_empty() {
         continue;
      }
      let total = before.len();
      // A list that lost most of its entries is a cache not loaded yet, not
      // real removals.
      if after.is_empty() || gone.len() > total.max(6) / 2 {
         for id in gone {
            if let Some(name) = before.get(&id) {
               restore(kind, id.clone(), name.clone());
            }
         }
         continue;
      }
      let still = current(kind).await;
      for id in gone {
         let Some(name) = before.get(&id) else {
            continue;
         };
         if still.as_ref().is_none_or(|set| set.contains(&id)) {
            restore(kind, id.clone(), name.clone());
         } else {
            report(kind, &id, name.clone(), true);
         }
      }
   }
}

fn define_settings() {
   let mut specs: Vec<Spec> = Vec::new();
   let switches = [
      (
         "friends",
         "Friends",
         "When someone is no longer your friend",
      ),
      (
         "requests",
         "Friend requests",
         "When someone cancels a friend request they sent you",
      ),
      (
         "servers",
         "Servers",
         "When you are kicked or banned from a server",
      ),
      ("groups", "Groups", "When you are removed from a group chat"),
      (
         "offline",
         "While Discord was closed",
         "Check what changed since last time when Discord starts",
      ),
   ];
   for (key, title, description) in switches {
      specs.push(Spec {
         key:         key.to_owned(),
         title:       title.to_owned(),
         description: Some(description.to_owned()),
         kind:        SettingsKind::Switch(SwitchSpec {
            default: true,
            holds:   None,
         }),
      });
   }
   let me = STATE.with_borrow(|state| state.me.clone());
   let past: Vec<Entry> = me.as_deref().map(history).unwrap_or_default();
   specs.push(Spec {
      key:         "clearHistory".to_owned(),
      title:       if past.is_empty() {
         "History".to_owned()
      } else {
         format!("History ({})", past.len())
      },
      description: Some(if past.is_empty() {
         "Nothing yet.".to_owned()
      } else {
         "Newest first. Press an entry to copy the name. Press here to clear it.".to_owned()
      }),
      kind:        SettingsKind::Button(None),
   });
   for (index, entry) in past.iter().enumerate() {
      let Some((_, title, ..)) = KINDS.iter().find(|(k, ..)| *k == entry.kind) else {
         continue;
      };
      specs.push(Spec {
         key:         format!("entry-{index}"),
         title:       format!("{title}: {}", entry.name),
         description: Some(format!(
            "{}{}",
            when(entry.at),
            if entry.offline {
               ", while Discord was closed"
            } else {
               ""
            },
         )),
         kind:        SettingsKind::Button(None),
      });
   }
   define_page(&specs);
}

async fn refresh(check: bool) -> Result<(), String> {
   let me = current_user().map(|id| id.to_string());
   if let Some(me) = &me {
      STATE.with_borrow_mut(|state| {
         state.me = Some(me.clone());
         if !state.previous.contains_key(me) {
            let saved =
               storage::get(&format!("snapshot:{me}")).and_then(|text| Snapshot::parse(&text));
            state.previous.insert(me.clone(), saved);
         }
      });
   }
   load_cache().await?;
   if check && let Some(me) = me {
      let seen = STATE.with_borrow(|state| state.checked.contains(&me));
      let previous = STATE.with_borrow(|state| state.previous.get(&me).cloned().unwrap_or(None));
      if offline_enabled()
         && !seen
         && let Some(prev) = previous
      {
         STATE.with_borrow_mut(|state| {
            state.checked.insert(me.clone());
         });
         check_offline(&prev).await;
      }
   }
   save_snapshot();
   define_settings();
   Ok(())
}

struct RelationshipNotifier;

#[sunbird_sdk::plugin(
   tags: Hook,
   grants: [gateway, discord_read, discord_write],
   description: "Notifies you when you lose a friend, a friend request, a server or a group",
   version: "1.1.0",
   author: "acasamit",
   min_sunbird: "0.6.3",
)]
impl Plugin for RelationshipNotifier {
   async fn init() -> Result<(), String> {
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      let hooks = vec![
         subscribe(Hook::RelationshipAdd.into(), Event::RelationshipAdd.name(), all)?,
         subscribe(Hook::RelationshipUpdate.into(), Event::RelationshipUpdate.name(), all)?,
         subscribe(Hook::RelationshipRemove.into(), Event::RelationshipRemove.name(), all)?,
         subscribe(Hook::GuildCreate.into(), Event::GuildCreate.name(), all)?,
         subscribe(Hook::GuildDelete.into(), Event::GuildDelete.name(), all)?,
         subscribe(
            Hook::ChannelRecipientRemove.into(),
            "CHANNEL_RECIPIENT_REMOVE",
            all,
         )?,
         subscribe(Hook::ChannelDelete.into(), Event::ChannelDelete.name(), all)?,
         subscribe(Hook::ReadySupplemental.into(), Event::ReadySupplemental.name(), all)?,
      ];
      SUBSCRIPTIONS.with_borrow_mut(|slot| *slot = hooks);

      let routes = [
         (Hook::GuildMeDelete, Method::Delete, "/users/@me/guilds/", None),
         (Hook::GuildDeletePath, Method::Delete, "/guilds/", None),
         (Hook::GuildDeletePost, Method::Post, "/guilds/", Some("/delete")),
         (Hook::RelationshipDelete, Method::Delete, "/users/@me/relationships/", None),
         (Hook::RelationshipPut, Method::Put, "/users/@me/relationships/", None),
         (Hook::ChannelDeletePath, Method::Delete, "/channels/", None),
      ];
      let mut interceptors = Vec::new();
      for (tag, method, prefix, suffix) in routes {
         let route = Route {
            method:   Some(method),
            endpoint: Endpoint::Path(Pattern {
               prefix: prefix.to_owned(),
               suffix: suffix.map(str::to_owned),
            }),
         };
         interceptors.push(intercept_requests(tag.into(), &route));
         interceptors.push(observe(tag.into(), &route));
      }
      INTERCEPTORS.with_borrow_mut(|slot| *slot = interceptors);

      if let Err(err) = refresh(false).await {
         write(Level::Warn, &format!("could not read the cache: {err}"));
      }
      Ok(())
   }

   fn discord_request(
      tag: Hook,
      request: Request,
      _body: &sunbird::plugin::entities::Body,
   ) -> RequestVerdict {
      if let Some((target, id)) = self_target(tag, &request.path) {
         STATE.with_borrow_mut(|state| {
            state.self_actions.insert(format!("{target}:{id}"), SelfAction {
               at:   now(),
               done: false,
               held: None,
            });
         });
      }
      RequestVerdict::Keep
   }

   async fn discord_response(
      tag: Hook,
      request: Request,
      status: u16,
      _body: &sunbird::plugin::entities::Body,
   ) {
      let Some((target, id)) = self_target(tag, &request.path) else {
         return;
      };
      let key = format!("{target}:{id}");
      let held = STATE.with_borrow_mut(|state| {
         if (200..300).contains(&status) {
            if let Some(action) = state.self_actions.get_mut(&key) {
               action.done = true;
            }
            return None;
         }
         state.self_actions.remove(&key)?.held
      });
      if let Some((kind, name)) = held {
         report(kind, &id, name, false);
      }
   }

   async fn gateway_event(tag: Hook, payload: &Payload) {
      let json = payload.json();
      match tag {
         Hook::RelationshipAdd => {
            let id = string_id(&json, "id").or_else(|| {
               json
                  .get("user")
                  .and_then(|user| user.get("id"))
                  .and_then(|id| id.text())
                  .and_then(|text| plain(&text))
            });
            if let Some(id) = id {
               let typ = json.get("type").and_then(|v| v.unsigned()).unwrap_or(0);
               let name = json
                  .get("user")
                  .map(|user| user_name(&user, &id))
                  .unwrap_or_else(|| format!("user {id}"));
               let avatar = json
                  .get("user")
                  .and_then(|user| user.get("avatar"))
                  .and_then(|hash| hash.text());
               let picture = picture_url("user", &id, avatar.as_deref());
               STATE.with_borrow_mut(|state| {
                  if let Some(url) = picture {
                     state.pictures.insert(format!("user:{id}"), url);
                  }
                  state.people.insert(id.clone(), Person { typ, name });
               });
               save_snapshot();
            }
         },
         Hook::RelationshipUpdate => {
            let Some(id) = string_id(&json, "id") else {
               return;
            };
            let (typ, name) = STATE.with_borrow(|state| {
               let known = state.people.get(&id);
               let typ = json
                  .get("type")
                  .and_then(|v| v.unsigned())
                  .or_else(|| known.map(|person| person.typ))
                  .unwrap_or(0);
               let name = known
                  .map(|person| person.name.clone())
                  .unwrap_or_else(|| format!("user {id}"));
               (typ, name)
            });
            STATE.with_borrow_mut(|state| {
               state.people.insert(id, Person { typ, name });
            });
            save_snapshot();
         },
         Hook::RelationshipRemove => {
            let Some(id) = string_id(&json, "id") else {
               return;
            };
            let known = STATE.with_borrow(|state| state.people.get(&id).cloned());
            STATE.with_borrow_mut(|state| {
               state.people.remove(&id);
            });
            save_snapshot();
            let typ = json
               .get("type")
               .and_then(|v| v.unsigned())
               .or_else(|| known.as_ref().map(|person| person.typ))
               .unwrap_or(0);
            let name = known
               .as_ref()
               .map(|person| person.name.clone())
               .or_else(|| saved_name("friends", &id))
               .unwrap_or_else(|| format!("user {id}"));
            let kind = match typ {
               FRIEND => Kind::Friend,
               INCOMING_REQUEST => Kind::Request,
               _ => return,
            };
            if !self_removal("user", &id, kind, &name) {
               report(kind, &id, name, false);
            }
         },
         Hook::GuildCreate => {
            let Some(id) = string_id(&json, "id") else {
               return;
            };
            let name = json
               .get("properties")
               .and_then(|props| props.get("name"))
               .or_else(|| json.get("name"))
               .and_then(|text| text.text())
               .or_else(|| STATE.with_borrow(|state| state.servers.get(&id).cloned()))
               .unwrap_or_else(|| format!("server {id}"));
            let icon = json
               .get("properties")
               .and_then(|props| props.get("icon"))
               .or_else(|| json.get("icon"));
            STATE.with_borrow_mut(|state| {
               let key = format!("server:{id}");
               if let Some(icon) = icon {
                  match picture_url("server", &id, icon.text().as_deref()) {
                     Some(url) => state.pictures.insert(key, url),
                     None => state.pictures.remove(&key),
                  };
               }
               state.servers.insert(id, name);
            });
            save_snapshot();
         },
         Hook::GuildDelete => {
            let Some(id) = string_id(&json, "id") else {
               return;
            };
            if json.get("unavailable").and_then(|v| v.boolean()) == Some(true) {
               return;
            }
            let name = STATE
               .with_borrow(|state| state.servers.get(&id).cloned())
               .or_else(|| saved_name("servers", &id))
               .unwrap_or_else(|| format!("server {id}"));
            STATE.with_borrow_mut(|state| {
               state.servers.remove(&id);
            });
            save_snapshot();
            if !self_removal("server", &id, Kind::Server, &name) {
               report(Kind::Server, &id, name, false);
            }
         },
         Hook::ChannelRecipientRemove => {
            let Some(id) = string_id(&json, "channel_id") else {
               return;
            };
            let user = json.get("user").and_then(|value| {
               match value.kind() {
                  sunbird::plugin::json::Kind::Object => {
                     value
                        .get("id")
                        .and_then(|id| id.text())
                        .and_then(|text| plain(&text))
                  },
                  sunbird::plugin::json::Kind::Text => value.text().and_then(|text| plain(&text)),
                  sunbird::plugin::json::Kind::Number => value.unsigned().map(|n| n.to_string()),
                  _ => None,
               }
            });
            let Some(user) = user else {
               return;
            };
            let Some(me) = STATE.with_borrow(|state| state.me.clone()) else {
               return;
            };
            if user != me {
               return;
            }
            let name = STATE
               .with_borrow(|state| state.groups.get(&id).cloned())
               .or_else(|| saved_name("groups", &id))
               .unwrap_or_else(|| "a group".to_owned());
            STATE.with_borrow_mut(|state| {
               state.groups.remove(&id);
            });
            save_snapshot();
            if !self_removal("group", &id, Kind::Group, &name) {
               report(Kind::Group, &id, name, false);
            }
         },
         Hook::ChannelDelete => {
            let Some(id) = string_id(&json, "id") else {
               return;
            };
            let removed = STATE.with_borrow_mut(|state| state.groups.remove(&id));
            if removed.is_some() {
               save_snapshot();
            }
         },
         Hook::ReadySupplemental => {
            if let Err(err) = refresh(true).await {
               write(Level::Warn, &format!("could not read the cache: {err}"));
            }
         },
         Hook::GuildMeDelete
         | Hook::GuildDeletePath
         | Hook::GuildDeletePost
         | Hook::RelationshipDelete
         | Hook::RelationshipPut
         | Hook::ChannelDeletePath => {},
      }
   }

   async fn setting_pressed(key: String) {
      if key == "clearHistory" {
         if let Some(me) = STATE.with_borrow(|state| state.me.clone()) {
            save_history(&me, &Vec::new());
         }
         define_settings();
         toast("History cleared");
         return;
      }
      let Some(index) = key.strip_prefix("entry-") else {
         return;
      };
      let Ok(index) = index.parse::<usize>() else {
         return;
      };
      let name = STATE.with_borrow(|state| {
         let me = state.me.clone()?;
         let past = history(&me);
         past.get(index).map(|entry| entry.name.clone())
      });
      if let Some(name) = name {
         copy(&name);
         toast("Name copied");
      }
   }
}
