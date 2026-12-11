use std::{
   cell::RefCell,
   collections::{
      HashMap,
      HashSet,
   },
};

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
   discord::get,
   entities::Message,
   host::{
      defer,
      now,
      sleep,
   },
   json::Value,
   log::{
      Level,
      write,
   },
   stores::{
      Cell,
      Rows,
      sql,
   },
   types::{
      Icon,
      Place,
   },
   ui::{
      Align,
      Choice,
      Component,
      Decorator,
      Dialog,
      DialogSize,
      MenuAction,
      MenuTarget,
      MessageAction,
      Mounted,
      Node,
      Piece,
      Rendered,
      Scroll,
      Select,
      SelectEntry,
      Space,
      Stack,
      Text,
      TextStyle,
      add_menu_action,
      add_message_action,
      add_profile_section,
      current_place,
      open_dialog,
      toast,
   },
};

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   Page,
   Section,
   Entry,
   Dialog,
   Watch,
}

const EVERYONE: &str = "@everyone";
const ADMINISTRATOR: u32 = 3;
const VIEW_CHANNEL: u32 = 10;
const READ_MESSAGE_HISTORY: u32 = 16;

const GROUPS: [(&str, &[(u32, &str)]); 3] = [
   ("General", &[
      (10, "View Channels"),
      (4, "Manage Channels"),
      (28, "Manage Roles"),
      (43, "Create Expressions"),
      (30, "Manage Expressions"),
      (7, "View Audit Log"),
      (19, "View Server Insights"),
      (41, "View Server Subscription Insights"),
      (29, "Manage Webhooks"),
      (5, "Manage Server"),
      (0, "Create Invite"),
      (26, "Change Nickname"),
      (27, "Manage Nicknames"),
      (1, "Kick Members"),
      (2, "Ban Members"),
      (40, "Timeout Members"),
      (44, "Create Events"),
      (33, "Manage Events"),
      (3, "Administrator"),
   ]),
   ("Text", &[
      (11, "Send Messages"),
      (38, "Send Messages in Threads"),
      (35, "Create Public Threads"),
      (36, "Create Private Threads"),
      (14, "Embed Links"),
      (15, "Attach Files"),
      (6, "Add Reactions"),
      (18, "Use External Emoji"),
      (37, "Use External Stickers"),
      (17, "Mention @everyone, @here, and All Roles"),
      (13, "Manage Messages"),
      (51, "Pin Messages"),
      (52, "Bypass Slowmode"),
      (34, "Manage Threads"),
      (16, "Read Message History"),
      (12, "Send Text-to-Speech Messages"),
      (46, "Send Voice Messages"),
      (49, "Create Polls"),
      (31, "Use Application Commands"),
      (50, "Use External Apps"),
   ]),
   ("Voice", &[
      (20, "Connect"),
      (21, "Speak"),
      (9, "Video"),
      (39, "Use Activities"),
      (42, "Use Soundboard"),
      (45, "Use External Sounds"),
      (25, "Use Voice Activity"),
      (8, "Priority Speaker"),
      (22, "Mute Members"),
      (23, "Deafen Members"),
      (24, "Move Members"),
      (48, "Set Voice Channel Status"),
      (32, "Request to Speak"),
   ]),
];

#[derive(Clone, Default)]
struct Role {
   id:          u64,
   name:        String,
   position:    u32,
   permissions: u64,
}

#[derive(Default)]
struct Granted {
   value:  u64,
   source: HashMap<u32, String>,
}

struct Permissions {
   roles:  Vec<Role>,
   all:    Option<String>,
   server: Granted,
}

fn name_of(bit: u32) -> Option<&'static str> {
   GROUPS
      .iter()
      .flat_map(|(_, perms)| perms.iter())
      .find(|(key, _)| *key == bit)
      .map(|(_, name)| *name)
}

fn bits_of(value: u64) -> Vec<u32> {
   (0..64).filter(|bit| value & (1 << bit) != 0).collect()
}

fn known(value: u64) -> Vec<u32> {
   bits_of(value)
      .into_iter()
      .filter(|bit| name_of(*bit).is_some())
      .collect()
}

fn parse_cell_text(rows: &Rows, column: &str) -> Option<String> {
   let index = rows.columns.iter().position(|name| name == column)?;
   let cell = rows.rows.first()?.get(index)?;
   match cell {
      Cell::Text(text) => Some(text.clone()),
      Cell::Blob(bytes) => String::from_utf8(bytes.clone()).ok(),
      Cell::Integer(value) => Some(value.to_string()),
      Cell::Real(value) => Some(value.to_string()),
      _ => None,
   }
}

async fn row_value(table: &str, key: &str) -> Result<Option<Value>, String> {
   let rows = sql(
      format!("SELECT CAST(v AS TEXT) AS v FROM {table} WHERE k = ? LIMIT 1"),
      vec![key.to_owned()],
   )
   .await?;
   let Some(text) = parse_cell_text(&rows, "v") else {
      return Ok(None);
   };
   Ok(Some(Value::parse(&text).ok_or("a store row is not JSON")?))
}

fn big(value: &Value) -> u64 {
   value.unsigned().unwrap_or(0)
}

fn big_optional(value: Option<Value>) -> u64 {
   value.as_ref().map(big).unwrap_or(0)
}

fn unpad(key: &str) -> u64 {
   key.trim_start_matches('0').parse().unwrap_or(0)
}

fn pad(id: u64) -> String {
   format!("{id:020}")
}

fn iso_millis(text: &str) -> Option<u64> {
   if text.len() < 19 {
      return None;
   }
   let year: i64 = text.get(0..4)?.parse().ok()?;
   let month: i64 = text.get(5..7)?.parse().ok()?;
   let day: i64 = text.get(8..10)?.parse().ok()?;
   let hour: i64 = text.get(11..13)?.parse().ok()?;
   let minute: i64 = text.get(14..16)?.parse().ok()?;
   let second: i64 = text.get(17..19)?.parse().ok()?;
   let millis = text.get(19..).and_then(|rest| rest.strip_prefix('.')).map_or(0, |fraction| {
      fraction
         .bytes()
         .take_while(u8::is_ascii_digit)
         .chain(std::iter::repeat(b'0'))
         .take(3)
         .fold(0, |value, digit| value * 10 + i64::from(digit - b'0'))
   });
   let offset: i64 = if matches!(text.chars().last(), Some('Z' | 'z')) {
      0
   } else if let Some(pos) = text.rfind(['+', '-']).filter(|pos| *pos > 10) {
      let sign: i64 = if text.as_bytes()[pos] == b'-' { -1 } else { 1 };
      let hours: i64 = text.get(pos + 1..pos + 3)?.parse().ok()?;
      let minutes: i64 = text.get(pos + 4..pos + 6)?.parse().ok()?;
      sign * (hours * 3600 + minutes * 60)
   } else {
      0
   };
   let days = unix_days(year, month, day)?;
   let seconds = days * 86_400 + hour * 3600 + minute * 60 + second - offset;
   u64::try_from(seconds * 1000 + millis).ok()
}

fn unix_days(year: i64, month: i64, day: i64) -> Option<i64> {
   if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
      return None;
   }
   let shift = (14 - month) / 12;
   let years = year + 4800 - shift;
   let months = month + 12 * shift - 3;
   let julian =
      day + (153 * months + 2) / 5 + 365 * years + years / 4 - years / 100 + years / 400 - 32045;
   Some(julian - 2_440_588)
}

fn roles_of(guild: &Value) -> Vec<Role> {
   let list = match guild.get("roles") {
      Some(value) if value.kind() == sunbird::plugin::json::Kind::Array => value.items(),
      Some(value) if value.kind() == sunbird::plugin::json::Kind::Object => {
         value
            .entries()
            .into_iter()
            .map(|(_, value)| value)
            .collect()
      },
      _ => Vec::new(),
   };
   list
      .iter()
      .filter_map(|item| {
         let id = big(&item.get("id")?);
         let permissions = big(&item.get("permissions")?);
         let name = item
            .get("name")
            .and_then(|value| value.text())
            .unwrap_or_default();
         let position = item
            .get("position")
            .and_then(|value| value.unsigned())
            .unwrap_or(0) as u32;
         Some(Role {
            id,
            name,
            position,
            permissions,
         })
      })
      .collect()
}

fn compute(
   guild_id: u64,
   user_id: u64,
   guild: &Value,
   member: &Value,
   now_ms: u64,
) -> Permissions {
   let all_roles = roles_of(guild);

   let everyone = all_roles.iter().find(|role| role.id == guild_id).cloned();

   let member_role_ids: HashSet<u64> = member
      .get("roles")
      .filter(|roles| roles.kind() == sunbird::plugin::json::Kind::Array)
      .map(|roles| roles.items().iter().map(big).collect())
      .unwrap_or_default();

   let mut roles: Vec<Role> = member_role_ids
      .into_iter()
      .filter(|id| *id != guild_id)
      .filter_map(|id| all_roles.iter().find(|role| role.id == id).cloned())
      .collect();
   roles.sort_by_key(|role| std::cmp::Reverse(role.position));

   let mut server = Granted::default();
   if let Some(everyone) = &everyone {
      for bit in bits_of(everyone.permissions & !server.value) {
         server.source.insert(bit, EVERYONE.to_owned());
      }
      server.value |= everyone.permissions;
   }
   for role in &roles {
      for bit in bits_of(role.permissions & !server.value) {
         server.source.insert(bit, role.name.clone());
      }
      server.value |= role.permissions;
   }

   let owner_id = guild
      .get("properties")
      .and_then(|properties| properties.get("owner_id"))
      .or_else(|| guild.get("owner_id"))
      .map(|owner| big(&owner))
      .filter(|owner| *owner != 0);

   let mut all = None;
   if owner_id == Some(user_id) {
      all = Some("Server owner".to_owned());
   } else if server.value & (1 << ADMINISTRATOR) != 0 {
      let source = server
         .source
         .get(&ADMINISTRATOR)
         .cloned()
         .unwrap_or_else(|| EVERYONE.to_owned());
      all = Some(format!("Administrator (via {source})"));
   }

   let timed_out = member
      .get("communication_disabled_until")
      .and_then(|until| until.text())
      .and_then(|until| iso_millis(&until))
      .is_some_and(|until| until > now_ms);

   if all.is_none() && timed_out {
      timeout(&mut server);
   }
   Permissions { roles, all, server }
}

fn timeout(granted: &mut Granted) {
   granted.value &= (1 << VIEW_CHANNEL) | (1 << READ_MESSAGE_HISTORY);
   granted
      .source
      .retain(|bit, _| granted.value & (1 << bit) != 0);
}

struct Entry {
   label: String,
   allow: u64,
   deny:  Option<u64>,
}

struct Open {
   _dialog: Mounted,
   scroll:  Node,
   list:    Node,
   entries: Vec<Entry>,
}

const SUMMARY_TTL_MS: u64 = 30_000;
const SUMMARY_LIMIT: usize = 256;
const WATCH_MS: u32 = 1_000;
const LIST_HEIGHT: u32 = 420;

thread_local! {
   static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
   static ACTIONS: RefCell<Vec<sunbird::plugin::ui::Action>> = const { RefCell::new(Vec::new()) };
   static SECTION: RefCell<Option<Decorator>> = const { RefCell::new(None) };
   static SUMMARY: RefCell<HashMap<(u64, u64), (String, u64)>> = RefCell::new(HashMap::new());
   static PENDING: RefCell<HashSet<(u64, u64)>> = RefCell::new(HashSet::new());
   static HERE: RefCell<(Option<u64>, Option<u64>)> = const { RefCell::new((None, None)) };
}

const fn stack(gap: Space, align: Align) -> Stack {
   Stack {
      gap,
      align,
      wrap: false,
   }
}

fn node(tag: u32, component: &Component) -> Result<Node, String> {
   Node::create(tag, component).map_err(|err| err.name().to_owned())
}

fn text(value: &str, style: TextStyle) -> Result<Node, String> {
   node(
      0,
      &Component::Text(Text {
         value: value.to_owned(),
         style,
         color: None,
      }),
   )
}

fn permission_list(entry: Option<&Entry>) -> Result<Node, String> {
   let list = node(0, &Component::Column(stack(Space::Lg, Align::Stretch)))?;
   let Some(entry) = entry else {
      list.insert(&text("No permissions to display.", TextStyle::Muted)?, None);
      return Ok(list);
   };
   for (group, perms) in GROUPS {
      let rows: Vec<(bool, &str)> = perms
         .iter()
         .filter_map(|(bit, name)| {
            let mask = 1 << bit;
            let allowed = entry.allow & mask != 0;
            entry
               .deny
               .is_none_or(|deny| allowed || deny & mask != 0)
               .then_some((allowed, *name))
         })
         .collect();
      if rows.is_empty() {
         continue;
      }
      let section = node(0, &Component::Column(stack(Space::Sm, Align::Stretch)))?;
      section.insert(&text(group, TextStyle::Label)?, None);
      for (allowed, name) in rows {
         let row = node(0, &Component::Row(stack(Space::Sm, Align::Center)))?;
         let icon = if allowed { "CheckmarkSmall" } else { "XSmall" };
         row.insert(&node(0, &Component::Icon(Icon::Mana(icon.to_owned())))?, None);
         row.insert(&text(name, TextStyle::Body)?, None);
         section.insert(&row, None);
      }
      list.insert(&section, None);
   }
   Ok(list)
}

fn open(header: &str, entries: Vec<Entry>) -> Result<(), String> {
   let root = node(
      u32::from(Hook::Dialog),
      &Component::Column(stack(Space::Lg, Align::Stretch)),
   )?;
   if !entries.is_empty() {
      let select = Node::create_select(u32::from(Hook::Entry), &Select {
         entries:  entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
               SelectEntry {
                  value: index.to_string(),
                  label: entry.label.clone(),
               }
            })
            .collect(),
         selected: Some("0".to_owned()),
      })
      .map_err(|err| err.name().to_owned())?;
      root.insert(&select, None);
   }
   let scroll = node(
      0,
      &Component::Scroll(Scroll {
         max_height: Some(LIST_HEIGHT),
         columns:    1,
      }),
   )?;
   let list = permission_list(entries.first())?;
   scroll.insert(&list, None);
   root.insert(&scroll, None);
   let dialog = open_dialog(
      &Dialog {
         title:    format!("{header} Permissions"),
         subtitle: None,
         size:     DialogSize::Medium,
      },
      &root,
      None,
   )
   .map_err(|err| err.name().to_owned())?;
   OPEN.set(Some(Open {
      _dialog: dialog,
      scroll,
      list,
      entries,
   }));
   Ok(())
}

fn pick(index: Option<usize>) {
   OPEN.with_borrow_mut(|open| {
      let Some(open) = open.as_mut() else {
         return;
      };
      let Ok(list) = permission_list(index.and_then(|index| open.entries.get(index))) else {
         return;
      };
      open.scroll.remove(&open.list);
      open.scroll.insert(&list, None);
      open.list = list;
   });
}

async fn guild_of(channel: u64) -> Option<u64> {
   let rows = sql(
      "SELECT k FROM channels WHERE k LIKE ? LIMIT 1".to_owned(),
      vec![format!("%:{}", pad(channel))],
   )
   .await
   .ok()?;
   Some(unpad(parse_cell_text(&rows, "k")?.split(':').next()?)).filter(|guild| *guild != 0)
}

async fn watch() {
   loop {
      let channel = current_place().channel;
      if HERE.with_borrow(|here| here.0) != channel {
         let guild = match channel {
            Some(channel) => guild_of(channel).await,
            None => None,
         };
         HERE.set((channel, guild));
      }
      sleep(WATCH_MS).await;
   }
}

async fn guild(guild_id: u64) -> Result<Value, String> {
   row_value("guilds", &pad(guild_id))
      .await?
      .ok_or_else(|| "This server is not in Phoenix's cache.".to_owned())
}

fn ranked(guild: &Value) -> Vec<Role> {
   let mut roles = roles_of(guild);
   roles.sort_by_key(|role| std::cmp::Reverse(role.position));
   roles
}

fn role_entry(role: &Role) -> Entry {
   Entry {
      label: role.name.clone(),
      allow: role.permissions,
      deny:  None,
   }
}

async fn member(guild_id: u64, user_id: u64) -> Option<Value> {
   let key = format!("{}:{}", pad(guild_id), pad(user_id));
   if let Ok(Some(member)) = row_value("members", &key).await {
      return Some(member);
   }
   let response = get(format!("/guilds/{guild_id}/members/{user_id}"))
      .await
      .ok()?;
   (response.status == 200)
      .then(|| Value::parse(&response.body))
      .flatten()
}

async fn user_name(user_id: u64, member: Option<&Value>) -> String {
   if let Some(nick) = member
      .and_then(|member| member.get("nick")?.text())
      .filter(|nick| !nick.is_empty())
   {
      return nick;
   }
   let user = match row_value("users", &pad(user_id)).await.ok().flatten() {
      Some(user) => Some(user),
      None => member.and_then(|member| member.get("user")),
   };
   let field = |key: &str| {
      user.as_ref()?
         .get(key)?
         .text()
         .filter(|value| !value.is_empty())
   };
   field("global_name")
      .or_else(|| field("username"))
      .unwrap_or_else(|| user_id.to_string())
}

async fn show_user(guild_id: u64, user_id: u64) -> Result<(), String> {
   let guild = guild(guild_id).await?;
   let member = member(guild_id, user_id)
      .await
      .ok_or("This person is not in this server.")?;
   let held: HashSet<u64> = member
      .get("roles")
      .filter(|roles| roles.kind() == sunbird::plugin::json::Kind::Array)
      .map(|roles| roles.items().iter().map(big).collect())
      .unwrap_or_default();
   let mut entries: Vec<Entry> = ranked(&guild)
      .iter()
      .filter(|role| role.id == guild_id || held.contains(&role.id))
      .map(role_entry)
      .collect();
   let owner = guild
      .get("properties")
      .and_then(|properties| properties.get("owner_id"))
      .map(|owner| big(&owner));
   if owner == Some(user_id) {
      entries.push(Entry {
         label: "@owner".to_owned(),
         allow: u64::MAX,
         deny:  None,
      });
   }
   open(&user_name(user_id, Some(&member)).await, entries)
}

async fn show_channel(channel_id: u64) -> Result<(), String> {
   let rows = sql(
      "SELECT k, CAST(v AS TEXT) AS v FROM channels WHERE k LIKE ? LIMIT 1".to_owned(),
      vec![format!("%:{}", pad(channel_id))],
   )
   .await?;
   let key = parse_cell_text(&rows, "k").ok_or("This channel is not in Phoenix's cache.")?;
   let guild_id = unpad(key.split(':').next().unwrap_or(""));
   let channel = Value::parse(&parse_cell_text(&rows, "v").unwrap_or_default())
      .ok_or("This channel is not in Phoenix's cache.")?;
   let roles = roles_of(&guild(guild_id).await?);
   let overwrites = channel
      .get("permission_overwrites")
      .filter(|value| value.kind() == sunbird::plugin::json::Kind::Array)
      .map(|value| value.items())
      .unwrap_or_default();
   let mut by_role = Vec::new();
   let mut by_member = Vec::new();
   for overwrite in &overwrites {
      let id = big_optional(overwrite.get("id"));
      let allow = big_optional(overwrite.get("allow"));
      let deny = Some(big_optional(overwrite.get("deny")));
      if overwrite.get("type").and_then(|kind| kind.unsigned()) == Some(1) {
         by_member.push(Entry {
            label: user_name(id, None).await,
            allow,
            deny,
         });
      } else {
         let role = roles.iter().find(|role| role.id == id);
         by_role.push((role.map_or(0, |role| role.position), Entry {
            label: role.map_or_else(|| "Unknown Role".to_owned(), |role| role.name.clone()),
            allow,
            deny,
         }));
      }
   }
   by_role.sort_by_key(|(position, _)| std::cmp::Reverse(*position));
   let name = channel
      .get("name")
      .and_then(|name| name.text())
      .unwrap_or_else(|| channel_id.to_string());
   open(
      &name,
      by_role
         .into_iter()
         .map(|(_, entry)| entry)
         .chain(by_member)
         .collect(),
   )
}

async fn show_guild(guild_id: u64) -> Result<(), String> {
   let guild = guild(guild_id).await?;
   let name = guild
      .get("properties")
      .and_then(|properties| properties.get("name")?.text())
      .unwrap_or_else(|| guild_id.to_string());
   open(&name, ranked(&guild).iter().map(role_entry).collect())
}

async fn cached_author(message_id: u64) -> Option<u64> {
   let rows = sql(
      "SELECT json_extract(CAST(v AS TEXT), '$.author.id') AS a FROM messages WHERE k LIKE ? LIMIT 1"
         .to_owned(),
      vec![format!("%:{}", pad(message_id))],
   )
   .await
   .ok()?;
   parse_cell_text(&rows, "a")?
      .parse()
      .ok()
      .filter(|id| *id != 0)
}

async fn load(channel_id: u64, user_id: u64, now_ms: u64) -> Result<Permissions, String> {
   let guild_id = guild_of(channel_id)
      .await
      .ok_or("Permissions only exist in servers.")?;
   let guild = guild(guild_id).await?;
   let member = row_value("members", &format!("{}:{}", pad(guild_id), pad(user_id)))
      .await?
      .ok_or("This member is not in Phoenix's cache yet.")?;
   Ok(compute(guild_id, user_id, &guild, &member, now_ms))
}

fn profile_text(permissions: &Permissions) -> String {
   let names: Vec<&str> = permissions
      .roles
      .iter()
      .map(|role| role.name.as_str())
      .collect();
   let shown = if names.is_empty() {
      EVERYONE.to_owned()
   } else {
      let shown = names[..names.len().min(3)].join(" · ");
      if names.len() > 3 {
         format!("{shown} · +{}", names.len() - 3)
      } else {
         shown
      }
   };
   match &permissions.all {
      Some(all) => format!("{shown} · {all}"),
      None => {
         format!(
            "{shown} · {} permissions",
            known(permissions.server.value).len()
         )
      },
   }
}

struct PermissionsViewer;

#[sunbird_sdk::plugin(
   grants: [gateway, discord_read],
   tags: Hook,
   description: "Shows the permissions of a person, a channel or a server's roles",
   version: "1.1.0",
   author: "yuax",
)]
impl Plugin for PermissionsViewer {
   async fn init() -> Result<(), String> {
      let row = MessageAction {
         row:         Choice {
            label:  "View Permissions".to_owned(),
            icon:   Some(Icon::Mana("PaperLock".to_owned())),
            danger: false,
         },
         priority:    0,
         conditional: false,
         children:    vec![],
      };
      let mut actions =
         vec![add_message_action(u32::from(Hook::Page), &row).map_err(|err| err.name())?];
      for target in [MenuTarget::User, MenuTarget::Channel, MenuTarget::Guild] {
         let menu: &MenuAction = &MessageAction {
            conditional: target == MenuTarget::User,
            ..row.clone()
         };
         match add_menu_action(u32::from(Hook::Page), target, menu) {
            Ok(action) => actions.push(action),
            Err(err) => write(Level::Warn, &format!("permissions-viewer: {}", err.name())),
         }
      }
      ACTIONS.set(actions);
      let section = add_profile_section(u32::from(Hook::Section), "Permissions", 0)
         .map_err(|err| err.name())?;
      SECTION.set(Some(section));
      defer(u32::from(Hook::Watch), 0);
      Ok(())
   }

   async fn ui_event(tag: Hook, event: Event, _place: Place) {
      match (tag, event) {
         (Hook::Entry, Event::Input(value)) => pick(value.parse().ok()),
         (Hook::Dialog, Event::Dismissed) => OPEN.set(None),
         _ => {},
      }
   }

   async fn message_action(_tag: Hook, _child: Option<u32>, message: &Message) {
      let author = match message.author().and_then(|author| author.id()) {
         Some(author) => Some(author),
         None => {
            match message.id() {
               Some(id) => cached_author(id).await,
               None => None,
            }
         },
      };
      let guild = match current_place().channel {
         Some(channel) => guild_of(channel).await,
         None => None,
      };
      let result = match (guild, author) {
         (Some(guild), Some(author)) => show_user(guild, author).await,
         (None, _) => Err("Permissions only exist in servers.".to_owned()),
         (_, None) => Err("This message is not cached.".to_owned()),
      };
      if let Err(reason) = result {
         toast(&reason);
      }
   }

   fn menu_action_visible(_tag: Hook, _target: MenuTarget, _id: u64) -> bool {
      HERE.with_borrow(|here| here.1.is_some())
   }

   async fn menu_action(_tag: Hook, _child: Option<u32>, target: MenuTarget, id: u64) {
      let result = match target {
         MenuTarget::Channel => show_channel(id).await,
         MenuTarget::Guild => show_guild(id).await,
         MenuTarget::User => {
            match HERE.with_borrow(|here| here.1) {
               Some(guild) => show_user(guild, id).await,
               None => Err("Open a server first.".to_owned()),
            }
         },
      };
      if let Err(reason) = result {
         toast(&reason);
      }
   }

   fn render(_tag: Hook, id: u64) -> Option<Rendered> {
      let key = (current_place().channel?, id);
      let summary = SUMMARY.with_borrow(|summary| summary.get(&key).cloned());
      let stale = summary
         .as_ref()
         .is_none_or(|(_, at)| now().saturating_sub(*at) > SUMMARY_TTL_MS);
      if stale && PENDING.with_borrow_mut(|pending| pending.insert(key)) {
         defer(u32::from(Hook::Section), id);
      }
      let (text, _) = summary?;
      if text.is_empty() {
         return None;
      }
      Some(Rendered {
         pieces: vec![Piece {
            text,
            color: None,
            icons: Vec::new(),
         }],
         tint:   None,
      })
   }

   async fn deferred(tag: Hook, id: u64) {
      if tag == Hook::Watch {
         watch().await;
         return;
      }
      let Some(channel_id) = current_place().channel else {
         return;
      };
      let key = (channel_id, id);
      let text = match load(channel_id, id, now()).await {
         Ok(permissions) => profile_text(&permissions),
         Err(err) => {
            write(Level::Warn, &format!("permissions-viewer: {err}"));
            SUMMARY
               .with_borrow(|summary| summary.get(&key).map(|(text, _)| text.clone()))
               .unwrap_or_default()
         },
      };
      SUMMARY.with_borrow_mut(|summary| {
         let oldest = summary
            .iter()
            .min_by_key(|(_, (_, at))| *at)
            .map(|(place, _)| *place);
         if summary.len() >= SUMMARY_LIMIT
            && !summary.contains_key(&key)
            && let Some(oldest) = oldest
         {
            summary.remove(&oldest);
         }
         summary.insert(key, (text, now()));
      });
      PENDING.with_borrow_mut(|pending| pending.remove(&key));
      SECTION.with_borrow(|section| {
         if let Some(section) = section.as_ref() {
            section.invalidate(Some(id));
         }
      });
   }
}
