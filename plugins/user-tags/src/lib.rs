use std::{
   cell::RefCell,
   collections::{
      HashMap,
      HashSet,
   },
};

use exports::sunbird::plugin::rewrite_handler::Verdict;
use sunbird::plugin::{
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   host::{
      defer,
      running_on,
      sleep,
   },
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
   stores::{
      Cell,
      sql,
   },
   types::Platform,
   ui::{
      Decorator,
      Glyph,
      GlyphArt,
      Piece,
      Rendered,
      current_place,
      decorate,
   },
};
use sunbird_sdk::{
   Decoration,
   Event,
};

const MUTED: u32 = 0xFF94_9BA4;
const MEMBER_VIEW: &str = "0 0 24 24";
const HEADER_VIEW: &str = "-2.4 -1.152 28.8 28.8";
const SHIELD: &str = "M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z";
const WATCH_MS: u32 = 250;
const SAVE_TICKS: u32 = 40;
const STORED: &str = "ranks";
const MAX_MEMBERS: usize = 20_000;

const ADMINISTRATOR: u64 = 1 << 3;
const MODERATOR: u64 = (1 << 1)
   | (1 << 2)
   | (1 << 4)
   | (1 << 5)
   | (1 << 13)
   | (1 << 28)
   | (1 << 40);

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "messageHeaders",
      title = "Show in messages",
      description = "After the author's name, on Windows and Linux.",
      default = true
   )]
   message_headers: bool,
   #[setting(
      key = "memberList",
      title = "Show in the member list",
      description = "After each member's name.",
      default = true
   )]
   member_list:     bool,
   #[setting(
      key = "staff",
      title = "Admin and Mod tags",
      description = "Also tag people with admin or moderator permissions, not only the owner.",
      default = true
   )]
   staff:           bool,
}

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   MemberList,
   MessageHeaders,
   Watch,
   Member,
   Guild,
   List,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
   Owner,
   Admin,
   Mod,
}

impl Role {
   const fn label(self) -> &'static str {
      match self {
         Self::Owner => "Owner",
         Self::Admin => "Admin",
         Self::Mod => "Mod",
      }
   }

   const fn paths(self) -> &'static [&'static str] {
      match self {
         Self::Owner => {
            &[
               "M11.562 3.266a.5.5 0 0 1 .876 0L15.39 8.87a1 1 0 0 0 1.516.294L21.183 5.5a.5.5 0 0 1 .798.519l-2.834 10.246a1 1 0 0 1-.956.734H5.81a1 1 0 0 1-.957-.734L2.02 6.02a.5.5 0 0 1 .798-.519l4.276 3.664a1 1 0 0 0 1.516-.294z",
               "M5 21h14",
            ]
         },
         Self::Admin => &[SHIELD],
         Self::Mod => &[SHIELD, "M12 22V2"],
      }
   }

   fn svg(self, view: &str) -> String {
      let paths: String = self
         .paths()
         .iter()
         .map(|path| format!(r#"<path d="{path}"/>"#))
         .collect();
      format!(
         r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{view}" fill="none" stroke="#000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">{paths}</svg>"##
      )
   }
}

struct Server {
   owner: Option<u64>,
   roles: HashMap<u64, u64>,
}

#[derive(Default)]
struct State {
   hooks:   Vec<Subscription>,
   members: Option<Decorator>,
   headers: Option<Decorator>,
   channel: Option<u64>,
   guild:   Option<u64>,
   servers: HashMap<u64, Server>,
   ranks:   HashMap<(u64, u64), Vec<u64>>,
   loading: HashSet<(u64, u64)>,
   staff:   bool,
   dirty:   bool,
}

thread_local! {
   static STATE: RefCell<State> = RefCell::default();
}

impl State {
   fn invalidate(&self, user: Option<u64>) {
      for decorator in [&self.members, &self.headers].into_iter().flatten() {
         decorator.invalidate(user);
      }
   }

   fn show(&mut self, place: Hook, enabled: bool) {
      let (slot, decoration) = match place {
         Hook::MessageHeaders => (&mut self.headers, Decoration::AuthorName),
         _ => (&mut self.members, Decoration::MemberName),
      };
      if !enabled {
         *slot = None;
      } else if slot.is_none() {
         match decorate(place.into(), decoration.name(), -1) {
            Ok(decorator) => *slot = Some(decorator),
            Err(err) => {
               write(
                  Level::Warn,
                  &format!("{} tags are off: {err:?}", decoration.name()),
               )
            },
         }
      }
   }

   fn apply(&mut self, options: &Options) {
      let headers = matches!(running_on(), Platform::Windows | Platform::Linux);
      self.show(Hook::MessageHeaders, headers && options.message_headers);
      self.show(Hook::MemberList, options.member_list);
      self.staff = options.staff;
      self.invalidate(None);
   }

   fn remember(&mut self, guild: u64, user: u64, roles: Vec<u64>) {
      if self.ranks.get(&(guild, user)) == Some(&roles) {
         return;
      }
      if self.ranks.len() >= MAX_MEMBERS {
         self.ranks.clear();
      }
      self.ranks.insert((guild, user), roles);
      self.dirty = true;
      if self.guild == Some(guild) {
         self.invalidate(Some(user));
      }
   }

   fn role(&self, guild: u64, user: u64) -> Result<Option<Role>, ()> {
      let server = self.servers.get(&guild).ok_or(())?;
      if server.owner == Some(user) {
         return Ok(Some(Role::Owner));
      }
      let held = self.ranks.get(&(guild, user)).ok_or(())?;
      let permissions = held
         .iter()
         .chain([&guild])
         .filter_map(|role| server.roles.get(role))
         .fold(0, |all, granted| all | granted);
      Ok(if permissions & ADMINISTRATOR != 0 {
         Some(Role::Admin)
      } else if permissions & MODERATOR != 0 {
         Some(Role::Mod)
      } else {
         None
      })
   }
}

fn load_ranks() -> HashMap<(u64, u64), Vec<u64>> {
   let Some(json) = storage::get(STORED).and_then(|raw| Value::parse(&raw)) else {
      return HashMap::new();
   };
   json.entries()
      .into_iter()
      .filter_map(|(key, roles)| {
         let (guild, user) = key.split_once(':')?;
         let roles = roles.items().iter().filter_map(Value::unsigned).collect();
         Some(((guild.parse().ok()?, user.parse().ok()?), roles))
      })
      .collect()
}

fn save_ranks() {
   let json = STATE.with_borrow_mut(|state| {
      if !std::mem::take(&mut state.dirty) {
         return None;
      }
      let kept: Vec<String> = state
         .ranks
         .iter()
         .filter(|&(&(guild, user), _)| state.role(guild, user).is_ok_and(|role| role.is_some()))
         .map(|((guild, user), roles)| {
            let roles: Vec<String> = roles.iter().map(|role| format!("\"{role}\"")).collect();
            format!("\"{guild}:{user}\":[{}]", roles.join(","))
         })
         .collect();
      Some(format!("{{{}}}", kept.join(",")))
   });
   if let Some(json) = json
      && let Err(err) = storage::set(STORED, &json)
   {
      write(Level::Warn, &format!("saving tags failed: {err:?}"));
   }
}

fn pad(id: u64) -> String {
   format!("{id:020}")
}

fn first_text(rows: &sunbird::plugin::stores::Rows, column: &str) -> Option<String> {
   let at = rows.columns.iter().position(|name| name == column)?;
   match rows.rows.first()?.get(at)? {
      Cell::Text(text) => Some(text.clone()),
      Cell::Blob(bytes) => String::from_utf8(bytes.clone()).ok(),
      _ => None,
   }
}

async fn row(table: &str, key: String) -> Option<Value> {
   let rows = sql(
      format!("SELECT CAST(v AS TEXT) AS v FROM {table} WHERE k = ? LIMIT 1"),
      vec![key],
   )
   .await
   .ok()?;
   Value::parse(&first_text(&rows, "v")?)
}

async fn guild_of(channel: u64) -> Option<u64> {
   let rows = sql(
      "SELECT k FROM channels WHERE k LIKE ? LIMIT 1".to_owned(),
      vec![format!("%:{}", pad(channel))],
   )
   .await
   .ok()?;
   let key = first_text(&rows, "k")?;
   key.split(':')
      .next()?
      .trim_start_matches('0')
      .parse()
      .ok()
}

fn cell_id(cell: Option<&Cell>) -> Option<u64> {
   match cell? {
      Cell::Integer(value) => u64::try_from(*value).ok(),
      Cell::Text(text) => text.parse().ok(),
      _ => None,
   }
}

async fn all_servers() -> HashMap<u64, Server> {
   let mut servers = HashMap::new();
   let Ok(rows) = sql(
      "SELECT g.k, json_extract(CAST(g.v AS TEXT), '$.properties.owner_id'),        json_extract(r.value, '$.id'), json_extract(r.value, '$.permissions') FROM guilds g,        json_each(CAST(g.v AS TEXT), '$.roles') r"
         .to_owned(),
      Vec::new(),
   )
   .await
   else {
      return servers;
   };
   for row in &rows.rows {
      let Some(guild) = cell_id(row.first()) else {
         continue;
      };
      let server = servers.entry(guild).or_insert_with(|| {
         Server {
            owner: cell_id(row.get(1)),
            roles: HashMap::new(),
         }
      });
      if let (Some(role), Some(permissions)) = (cell_id(row.get(2)), cell_id(row.get(3))) {
         server.roles.insert(role, permissions);
      }
   }
   servers
}

async fn server(guild: u64) -> Option<Server> {
   let json = row("guilds", pad(guild)).await?;
   let owner = json
      .get("properties")
      .and_then(|properties| properties.get("owner_id"))
      .or_else(|| json.get("owner_id"))
      .and_then(|owner| owner.unsigned());
   let list = match json.get("roles") {
      Some(roles) if roles.kind() == Kind::Array => roles.items(),
      Some(roles) if roles.kind() == Kind::Object => {
         roles.entries().into_iter().map(|(_, role)| role).collect()
      },
      _ => Vec::new(),
   };
   let roles = list
      .iter()
      .filter_map(|role| {
         Some((
            role.get("id")?.unsigned()?,
            role.get("permissions")?.unsigned()?,
         ))
      })
      .collect();
   Some(Server { owner, roles })
}

fn role_ids(member: &Value) -> Vec<u64> {
   member
      .get("roles")
      .filter(|roles| roles.kind() == Kind::Array)
      .map(|roles| roles.items())
      .unwrap_or_default()
      .iter()
      .filter_map(Value::unsigned)
      .collect()
}

async fn load_server(guild: u64) -> Option<()> {
   if !STATE.with_borrow(|state| state.servers.contains_key(&guild)) {
      let loaded = server(guild).await?;
      STATE.with_borrow_mut(|state| state.servers.insert(guild, loaded));
   }
   Some(())
}

fn listed_members(json: &Value) -> Vec<Value> {
   if let Some(members) = json.get("members").filter(|members| members.kind() == Kind::Array) {
      return members.items();
   }
   json
      .get("ops")
      .filter(|ops| ops.kind() == Kind::Array)
      .map(|ops| ops.items())
      .unwrap_or_default()
      .iter()
      .flat_map(|op| {
         op.get("items")
            .filter(|items| items.kind() == Kind::Array)
            .map(|items| items.items())
            .unwrap_or_else(|| op.get("item").into_iter().collect())
      })
      .filter_map(|item| item.get("member"))
      .collect()
}

fn read_list(guild: u64, json: &Value) {
   let members: Vec<(u64, Vec<u64>)> = listed_members(json)
      .iter()
      .filter_map(|member| Some((member.get("user")?.get("id")?.unsigned()?, role_ids(member))))
      .collect();
   let synced = json
      .get("ops")
      .filter(|ops| ops.kind() == Kind::Array)
      .is_some_and(|ops| {
         ops.items()
            .iter()
            .any(|op| op.get("op").and_then(|op| op.text()).as_deref() == Some("SYNC"))
      });
   STATE.with_borrow_mut(|state| {
      if synced && state.guild != Some(guild) {
         state.guild = Some(guild);
         state.invalidate(None);
      }
      for (user, roles) in members {
         state.remember(guild, user, roles);
      }
   });
}

async fn watch() {
   let mut ticks = 0;
   loop {
      ticks += 1;
      if ticks % SAVE_TICKS == 0 {
         save_ranks();
      }
      let channel = current_place().channel;
      if channel != STATE.with_borrow(|state| state.channel) {
         let guild = match channel {
            Some(channel) => guild_of(channel).await,
            None => None,
         };
         STATE.with_borrow_mut(|state| {
            state.channel = channel;
            if state.guild != guild {
               state.guild = guild;
               state.invalidate(None);
            }
         });
      }
      sleep(WATCH_MS).await;
   }
}

struct UserTags;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [gateway, rewrite],
   description: "Shows a crown for the owner and a shield for admins and mods next to names in the server you have open",
   version: "0.1.0",
   author: "Kittycord",
   tags: Hook,
   settings: Options,
)]
impl Plugin for UserTags {
   async fn init() -> Result<(), String> {
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      let mut hooks = Vec::new();
      for (hook, event) in [
         (Hook::Member, Event::GuildMemberUpdate.name()),
         (Hook::Guild, Event::GuildCreate.name()),
      ] {
         match subscribe(hook.into(), event, all) {
            Ok(subscription) => hooks.push(subscription),
            Err(err) => write(Level::Warn, &format!("{event} is not tracked: {err:?}")),
         }
      }
      for event in ["GUILD_MEMBER_LIST_UPDATE", "GUILD_MEMBERS_CHUNK"] {
         match intercept(Hook::List.into(), event, all) {
            Ok(subscription) => hooks.push(subscription),
            Err(err) => write(Level::Warn, &format!("{event} is not tracked: {err:?}")),
         }
      }
      let servers = all_servers().await;
      let options = Options::load();
      STATE.with_borrow_mut(|state| {
         state.hooks = hooks;
         state.servers = servers;
         state.ranks = load_ranks();
         state.apply(&options);
      });
      defer(Hook::Watch.into(), 0);
      Ok(())
   }

   async fn gateway_event(tag: Hook, payload: &Payload) {
      let json = payload.json();
      let Some(guild) = json
         .get("guild_id")
         .or_else(|| json.get("id"))
         .and_then(|id| id.unsigned())
      else {
         return;
      };
      if tag == Hook::Guild {
         STATE.with_borrow_mut(|state| state.servers.remove(&guild));
         load_server(guild).await;
         STATE.with_borrow(|state| state.invalidate(None));
         return;
      }
      if let Some(user) = json
         .get("user")
         .and_then(|user| user.get("id"))
         .and_then(|id| id.unsigned())
      {
         STATE.with_borrow_mut(|state| state.remember(guild, user, role_ids(&json)));
      }
   }

   fn rewrite(_tag: Hook, payload: &Payload) -> Verdict {
      let json = payload.json();
      if let Some(guild) = json.get("guild_id").and_then(|id| id.unsigned()) {
         read_list(guild, &json);
      }
      Verdict::Keep
   }

   fn render(tag: Hook, id: u64) -> Option<Rendered> {
      let role = STATE.with_borrow_mut(|state| {
         let guild = state.guild?;
         let Ok(found) = state.role(guild, id) else {
            if state.loading.insert((guild, id)) {
               defer(tag.into(), id);
            }
            return None;
         };
         let found = found?;
         (found == Role::Owner || state.staff).then_some(found)
      })?;
      let view = if tag == Hook::MessageHeaders {
         HEADER_VIEW
      } else {
         MEMBER_VIEW
      };
      Some(Rendered {
         pieces: vec![Piece {
            text:  role.label().to_owned(),
            color: Some(MUTED),
            icons: vec![Glyph {
               art:   GlyphArt::Svg(role.svg(view)),
               color: Some(MUTED),
               uri:   None,
            }],
         }],
         tint:   None,
      })
   }

   async fn deferred(tag: Hook, id: u64) {
      if tag == Hook::Watch {
         watch().await;
         return;
      }
      let Some(guild) = STATE.with_borrow(|state| state.guild) else {
         return;
      };
      load_server(guild).await;
      let roles = row("members", format!("{}:{}", pad(guild), pad(id)))
         .await
         .map(|member| role_ids(&member))
         .unwrap_or_default();
      STATE.with_borrow_mut(|state| {
         state.loading.remove(&(guild, id));
         if !state.servers.contains_key(&guild) {
            return;
         }
         if !state.ranks.contains_key(&(guild, id)) {
            state.remember(guild, id, roles);
         }
         if state.guild == Some(guild) {
            state.invalidate(Some(id));
         }
      });
   }

   async fn setting_changed(_key: OptionsKey, options: Options) {
      STATE.with_borrow_mut(|state| state.apply(&options));
   }
}
