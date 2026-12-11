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
const WATCH_MS: u32 = 1_000;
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
   tags:    HashMap<(u64, u64), Option<Role>>,
   loading: HashSet<(u64, u64)>,
   staff:   bool,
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

fn classify(server: &Server, guild: u64, user: u64, member: Option<&Value>) -> Option<Option<Role>> {
   if server.owner == Some(user) {
      return Some(Some(Role::Owner));
   }
   let mut permissions = server.roles.get(&guild).copied().unwrap_or(0);
   permissions |= member?
      .get("roles")
      .filter(|roles| roles.kind() == Kind::Array)
      .map(|roles| roles.items())
      .unwrap_or_default()
      .iter()
      .filter_map(|role| server.roles.get(&role.unsigned()?))
      .fold(0, |all, granted| all | granted);
   Some(if permissions & ADMINISTRATOR != 0 {
      Some(Role::Admin)
   } else if permissions & MODERATOR != 0 {
      Some(Role::Mod)
   } else {
      None
   })
}

async fn load_server(guild: u64) -> Option<()> {
   if !STATE.with_borrow(|state| state.servers.contains_key(&guild)) {
      let loaded = server(guild).await?;
      STATE.with_borrow_mut(|state| state.servers.insert(guild, loaded));
   }
   Some(())
}

async fn tag_of(guild: u64, user: u64) -> Option<Option<Role>> {
   load_server(guild).await?;
   let member = row("members", format!("{}:{}", pad(guild), pad(user))).await;
   STATE.with_borrow(|state| classify(state.servers.get(&guild)?, guild, user, member.as_ref()))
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
   let members = listed_members(json);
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
      let Some(server) = state.servers.get(&guild) else {
         return;
      };
      let found: Vec<(u64, Option<Role>)> = members
         .iter()
         .filter_map(|member| {
            let user = member.get("user")?.get("id")?.unsigned()?;
            Some((user, classify(server, guild, user, Some(member))?))
         })
         .collect();
      if state.tags.len() + found.len() > MAX_MEMBERS {
         state.tags.clear();
      }
      for (user, role) in found {
         if state
            .tags
            .insert((guild, user), role)
            .is_some_and(|old| old != role)
            && state.guild == Some(guild)
         {
            state.invalidate(Some(user));
         }
      }
   });
}

async fn watch() {
   loop {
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
         STATE.with_borrow_mut(|state| {
            state.servers.remove(&guild);
            state.tags.retain(|(server, _), _| *server != guild);
         });
         load_server(guild).await;
         STATE.with_borrow(|state| state.invalidate(None));
         return;
      }
      STATE.with_borrow_mut(|state| {
         if let Some(user) = json
            .get("user")
            .and_then(|user| user.get("id"))
            .and_then(|id| id.unsigned())
         {
            state.tags.remove(&(guild, user));
            state.invalidate(Some(user));
         }
      });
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
         let Some(found) = state.tags.get(&(guild, id)) else {
            if state.loading.insert((guild, id)) {
               defer(tag.into(), id);
            }
            return None;
         };
         let found = (*found)?;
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
      let found = tag_of(guild, id).await;
      STATE.with_borrow_mut(|state| {
         state.loading.remove(&(guild, id));
         let Some(found) = found else {
            return;
         };
         if state.tags.len() >= MAX_MEMBERS {
            state.tags.clear();
         }
         state.tags.insert((guild, id), found);
         if found.is_some() && state.guild == Some(guild) {
            state.invalidate(Some(id));
         }
      });
   }

   async fn setting_changed(_key: OptionsKey, options: Options) {
      STATE.with_borrow_mut(|state| state.apply(&options));
   }
}
