use std::{
   cell::RefCell,
   collections::{
      HashMap,
      HashSet,
   },
};

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
   entities::Message,
   host::{
      current_user,
      defer,
      now,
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
      Button,
      ButtonStyle,
      Choice,
      Component,
      Decorator,
      MenuAction,
      MenuTarget,
      MessageAction,
      Mounted,
      Node,
      Piece,
      Rendered,
      Space,
      Stack,
      Text,
      TextStyle,
      add_menu_action,
      add_message_action,
      add_profile_section,
      copy,
      current_place,
      open_page,
      toast,
   },
};

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   Page,
   Copy,
   Section,
}

const EVERYONE: &str = "@everyone";
const ADMINISTRATOR: u32 = 3;
const VIEW_CHANNEL: u32 = 10;
const READ_MESSAGE_HISTORY: u32 = 16;
const THREADS: [u32; 3] = [10, 11, 12];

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

fn name_of(bit: u32) -> Option<&'static str> {
   GROUPS
      .iter()
      .flat_map(|(_, perms)| perms.iter())
      .find(|(key, _)| *key == bit)
      .map(|(_, name)| *name)
}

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
   denied: HashMap<u32, String>,
}

#[derive(Default)]
struct Permissions {
   roles:     Vec<Role>,
   all:       Option<String>,
   server:    Granted,
   channel:   Option<Granted>,
   timed_out: bool,
}

#[derive(Default, sunbird_sdk::FromJson)]
struct Channel {
   name:                  Option<String>,
   r#type:                Option<u32>,
   parent_id:             Option<u64>,
   permission_overwrites: Option<Value>,
}

#[derive(Clone, Default)]
struct Author {
   id:          u64,
   username:    String,
   global_name: Option<String>,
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

fn compute(
   guild_id: u64,
   user_id: u64,
   guild: &Value,
   member: &Value,
   overwrites: Option<&[Value]>,
   now_ms: u64,
) -> Permissions {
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
   let all_roles: Vec<Role> = list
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
      .collect();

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

   if let Some(all) = all {
      return Permissions {
         roles,
         all: Some(all),
         server,
         channel: None,
         timed_out: false,
      };
   }

   let mut channel = overwrites.map(|overwrites| {
      let mut out = Granted {
         value:  server.value,
         source: server.source.clone(),
         denied: HashMap::new(),
      };
      let step = |out: &mut Granted, allow: u64, deny: u64, label: &dyn Fn(u32) -> String| {
         let before = out.value;
         let after = (before & !deny) | allow;
         for bit in bits_of(before & !after) {
            out.denied.insert(bit, label(bit));
            out.source.remove(&bit);
         }
         for bit in bits_of(after & !before) {
            out.source.insert(bit, label(bit));
            out.denied.remove(&bit);
         }
         out.value = after;
      };

      if let Some(everyone) = overwrites
         .iter()
         .find(|o| big_optional(o.get("id")) == guild_id)
      {
         let allow = big_optional(everyone.get("allow"));
         let deny = big_optional(everyone.get("deny"));
         step(&mut out, allow, deny, &|_| {
            format!("overwrite for {EVERYONE}")
         });
      }

      let mut allow = 0;
      let mut deny = 0;
      let mut allowed_by = HashMap::new();
      let mut denied_by = HashMap::new();
      for role in &roles {
         if let Some(o) = overwrites.iter().find(|o| {
            o.get("type").and_then(|ty| ty.unsigned()) == Some(0)
               && big_optional(o.get("id")) == role.id
         }) {
            let role_allow = big_optional(o.get("allow"));
            let role_deny = big_optional(o.get("deny"));
            for bit in bits_of(role_allow) {
               allowed_by.entry(bit).or_insert_with(|| role.name.clone());
            }
            for bit in bits_of(role_deny) {
               denied_by.entry(bit).or_insert_with(|| role.name.clone());
            }
            allow |= role_allow;
            deny |= role_deny;
         }
      }
      step(&mut out, allow, deny, &|bit| {
         format!(
            "overwrite for {}",
            allowed_by
               .get(&bit)
               .cloned()
               .or_else(|| denied_by.get(&bit).cloned())
               .unwrap_or_else(|| EVERYONE.to_owned())
         )
      });

      if let Some(member_overwrite) = overwrites.iter().find(|o| {
         o.get("type").and_then(|ty| ty.unsigned()) == Some(1)
            && big_optional(o.get("id")) == user_id
      }) {
         step(
            &mut out,
            big_optional(member_overwrite.get("allow")),
            big_optional(member_overwrite.get("deny")),
            &|_| "overwrite for this member".to_owned(),
         );
      }

      if out.value & (1 << VIEW_CHANNEL) == 0 {
         return Granted {
            value:  0,
            source: HashMap::new(),
            denied: HashMap::from([(
               VIEW_CHANNEL,
               out.denied
                  .get(&VIEW_CHANNEL)
                  .cloned()
                  .unwrap_or_else(|| "not granted".to_owned()),
            )]),
         };
      }
      out
   });

   if timed_out {
      timeout(&mut server);
      if let Some(channel) = channel.as_mut() {
         timeout(channel);
      }
   }
   Permissions {
      roles,
      all,
      server,
      channel,
      timed_out,
   }
}

fn timeout(granted: &mut Granted) {
   granted.value &= (1 << VIEW_CHANNEL) | (1 << READ_MESSAGE_HISTORY);
   granted
      .source
      .retain(|bit, _| granted.value & (1 << bit) != 0);
}

struct Section {
   title: String,
   text:  String,
}

fn grouped(prefix: &str, granted: &Granted) -> Vec<Section> {
   let mut sections = Vec::new();
   for (group, perms) in GROUPS {
      let lines: Vec<String> = perms
         .iter()
         .filter(|(bit, _)| granted.value & (1 << bit) != 0)
         .map(|(bit, name)| {
            match granted.source.get(bit) {
               Some(source) if source != EVERYONE => format!("✅ {name} ({source})"),
               _ => format!("✅ {name}"),
            }
         })
         .collect();
      if !lines.is_empty() {
         sections.push(Section {
            title: format!("{prefix} · {group} ({})", lines.len()),
            text:  lines.join("\n"),
         });
      }
   }
   if sections.is_empty() {
      sections.push(Section {
         title: prefix.to_owned(),
         text:  "No permissions".to_owned(),
      });
   }
   sections
}

fn build_sections(
   channel_name: &str,
   name: &str,
   permissions: &Permissions,
) -> (String, Vec<Section>) {
   let title = format!("Permissions · {name}");
   let channel_name = format!("#{channel_name}");
   let here = format!("In {channel_name}");
   let mut sections = Vec::new();
   sections.push(Section {
      title: format!("Roles ({})", permissions.roles.len() + 1),
      text:  std::iter::once(EVERYONE)
         .chain(permissions.roles.iter().map(|role| role.name.as_str()))
         .collect::<Vec<_>>()
         .join(" · "),
   });
   if let Some(all) = &permissions.all {
      sections.push(Section {
         title: "Permissions".to_owned(),
         text:  format!("{all}, has every permission"),
      });
   } else {
      sections.extend(grouped("Server", &permissions.server));
      if let Some(channel) = &permissions.channel {
         sections.extend(grouped(&here, channel));
         let denied: Vec<String> = channel
            .denied
            .iter()
            .filter_map(|(bit, why)| name_of(*bit).map(|name| format!("❌ {name} ({why})")))
            .collect();
         if !denied.is_empty() {
            sections.push(Section {
               title: format!("Denied in {channel_name} ({})", denied.len()),
               text:  denied.join("\n"),
            });
         }
      }
      if permissions.timed_out {
         sections.push(Section {
            title: String::new(),
            text:  "Timed out, so only View Channels and Read Message History apply.".to_owned(),
         });
      }
   }
   (title, sections)
}

fn copy_text_for(title: &str, sections: &[Section]) -> String {
   format!(
      "{title}\n\n{}",
      sections
         .iter()
         .map(|section| {
            if section.title.is_empty() {
               section.text.clone()
            } else {
               format!("{}\n{}", section.title, section.text)
            }
         })
         .collect::<Vec<_>>()
         .join("\n\n")
   )
}

struct Page {
   _mounted: Mounted,
   copy:     String,
}

const SUMMARY_TTL_MS: u64 = 30_000;
const SUMMARY_LIMIT: usize = 256;

thread_local! {
   static PAGE: RefCell<Option<Page>> = const { RefCell::new(None) };
   static ACTIONS: RefCell<Vec<sunbird::plugin::ui::Action>> = const { RefCell::new(Vec::new()) };
   static SECTION: RefCell<Option<Decorator>> = const { RefCell::new(None) };
   static SUMMARY: RefCell<HashMap<(u64, u64), (String, u64)>> = RefCell::new(HashMap::new());
   static PENDING: RefCell<HashSet<(u64, u64)>> = RefCell::new(HashSet::new());
}

fn stack(gap: Space, align: Align) -> Stack {
   Stack {
      gap,
      align,
      wrap: false,
   }
}

fn text_node(value: &str, style: TextStyle, tag: u32) -> Result<Node, String> {
   Node::create(
      tag,
      &Component::Text(Text {
         value: value.to_owned(),
         style,
         color: None,
      }),
   )
   .map_err(|err| err.name().to_owned())
}

fn open(title: &str, sections: &[Section]) -> Result<(), String> {
   let root = Node::create(
      u32::from(Hook::Page),
      &Component::Column(stack(Space::Md, Align::Stretch)),
   )
   .map_err(|err| err.name().to_owned())?;
   let button = Node::create(
      u32::from(Hook::Copy),
      &Component::Button(Button {
         label:    "Copy".to_owned(),
         icon:     None,
         style:    ButtonStyle::Secondary,
         active:   false,
         disabled: false,
      }),
   )
   .map_err(|err| err.name().to_owned())?;
   root.insert(&button, None);
   for (index, section) in sections.iter().enumerate() {
      if !section.title.is_empty() {
         root.insert(
            &text_node(&section.title, TextStyle::Label, 100 + index as u32)?,
            None,
         );
      }
      root.insert(
         &text_node(&section.text, TextStyle::Body, 200 + index as u32)?,
         None,
      );
   }
   let mounted = open_page(title, &root).map_err(|err| err.name())?;
   PAGE.set(Some(Page {
      _mounted: mounted,
      copy:     copy_text_for(title, sections),
   }));
   Ok(())
}

async fn show(channel_id: u64, author: Author) {
   let (title, sections) = match load(channel_id, author.id, now()).await {
      Ok(loaded) => {
         let name = member_name(&loaded.member, &author);
         build_sections(
            loaded.channel.name.as_deref().unwrap_or("channel"),
            &name,
            &loaded.permissions,
         )
      },
      Err(reason) => {
         (format!("Permissions · {}", author_name(&author)), vec![Section {
            title: String::new(),
            text:  reason,
         }])
      },
   };
   if let Err(err) = open(&title, &sections) {
      write(
         Level::Warn,
         &format!("permissions-viewer: open page failed: {err}"),
      );
   }
}

async fn cached_user(id: u64) -> Author {
   let user = row_value("users", &pad(id)).await.ok().flatten();
   let field = |key: &str| user.as_ref()?.get(key)?.text();
   Author {
      id,
      username: field("username").unwrap_or_else(|| id.to_string()),
      global_name: field("global_name").filter(|name| !name.is_empty()),
   }
}

fn author_name(author: &Author) -> String {
   author
      .global_name
      .clone()
      .unwrap_or_else(|| author.username.clone())
}

async fn cached_author(message_id: u64) -> Option<Author> {
   let rows = sql(
      "SELECT json_extract(CAST(v AS TEXT), '$.author') AS a FROM messages WHERE k LIKE ? LIMIT 1"
         .to_owned(),
      vec![format!("%:{}", pad(message_id))],
   )
   .await
   .ok()?;
   let text = parse_cell_text(&rows, "a")?;
   let value = Value::parse(&text)?;
   let id = big(&value.get("id")?);
   if id == 0 {
      return None;
   }
   Some(Author {
      id,
      username: value
         .get("username")
         .and_then(|value| value.text())
         .unwrap_or_default(),
      global_name: value.get("global_name").and_then(|value| value.text()),
   })
}

async fn load(channel_id: u64, user_id: u64, now_ms: u64) -> Result<Loaded, String> {
   let rows = sql(
      "SELECT k, CAST(v AS TEXT) AS v FROM channels WHERE k LIKE ? LIMIT 1".to_owned(),
      vec![format!("%:{}", pad(channel_id))],
   )
   .await?;
   let key = parse_cell_text(&rows, "k").ok_or("This channel is not in Phoenix's cache.")?;
   let guild_id = unpad(key.split(':').next().unwrap_or(""));
   if guild_id == 0 {
      return Err("Permissions only exist in servers.".to_owned());
   }
   let channel_raw = parse_cell_text(&rows, "v").unwrap_or_default();
   let parsed = Channel::parse(&channel_raw).ok_or("channel is not JSON")?;
   let mut channel_value = Channel {
      parent_id: parsed.parent_id.filter(|parent| *parent != 0),
      ..parsed
   };

   let guild = row_value("guilds", &pad(guild_id))
      .await?
      .ok_or("This server is not in Phoenix's cache.")?;
   let member = row_value("members", &format!("{}:{}", pad(guild_id), pad(user_id)))
      .await?
      .ok_or(
         "This member is not in Phoenix's cache yet. Open the member list or their profile first.",
      )?;

   let source = if THREADS.contains(&channel_value.r#type.unwrap_or(0)) {
      channel_value.parent_id.unwrap_or(channel_id)
   } else {
      channel_id
   };

   let overwrites = if source == channel_id {
      channel_value.permission_overwrites.take()
   } else {
      row_value("channels", &format!("{}:{}", pad(guild_id), pad(source)))
         .await?
         .and_then(|parent| parent.get("permission_overwrites"))
   }
   .filter(|value| value.kind() == sunbird::plugin::json::Kind::Array)
   .map(|value| value.items())
   .unwrap_or_default();

   let permissions = compute(
      guild_id,
      user_id,
      &guild,
      &member,
      Some(&overwrites),
      now_ms,
   );

   Ok(Loaded {
      channel: channel_value,
      member,
      permissions,
   })
}

struct Loaded {
   channel:     Channel,
   member:      Value,
   permissions: Permissions,
}

fn member_name(member: &Value, author: &Author) -> String {
   member
      .get("nick")
      .and_then(|nick| nick.text())
      .filter(|nick| !nick.is_empty())
      .or_else(|| author.global_name.clone().filter(|name| !name.is_empty()))
      .unwrap_or_else(|| author.username.clone())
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
   grants: [gateway],
   tags: Hook,
   description: "Shows someone's roles and permissions on a server and in a channel",
   version: "1.0.2",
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
      for target in [MenuTarget::User, MenuTarget::Channel] {
         let menu: &MenuAction = &MessageAction {
            conditional: true,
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
      Ok(())
   }

   async fn ui_event(tag: Hook, event: Event, _place: Place) {
      if tag == Hook::Copy && matches!(event, Event::Press) {
         PAGE.with_borrow(|page| {
            if let Some(page) = page.as_ref() {
               copy(&page.copy);
               toast("Copied permissions");
            }
         });
      }
   }

   async fn message_action(_tag: Hook, _child: Option<u32>, message: &Message) {
      let Some(channel_id) = current_place().channel else {
         toast("This message is not cached");
         return;
      };
      let author = match message.author() {
         Some(author) => {
            let username = author.username().unwrap_or_default();
            let global_name = message
               .json()
               .get("author")
               .and_then(|author| author.get("global_name"))
               .and_then(|global_name| global_name.text());
            Some(Author {
               id: author.id().unwrap_or(0),
               username,
               global_name,
            })
            .filter(|author| author.id != 0)
         },
         None => None,
      };
      let author = match author {
         Some(author) => author,
         None => {
            match message.id() {
               Some(id) => {
                  match cached_author(id).await {
                     Some(author) => author,
                     None => {
                        toast("This message is not cached");
                        return;
                     },
                  }
               },
               None => {
                  toast("This message is not cached");
                  return;
               },
            }
         },
      };

      show(channel_id, author).await;
   }

   fn menu_action_visible(_tag: Hook, target: MenuTarget, _id: u64) -> bool {
      target == MenuTarget::Channel || current_place().guild.is_some()
   }

   async fn menu_action(_tag: Hook, _child: Option<u32>, target: MenuTarget, id: u64) {
      let (channel_id, user_id) = match target {
         MenuTarget::Channel => (Some(id), current_user()),
         _ => (current_place().channel, Some(id)),
      };
      let (Some(channel_id), Some(user_id)) = (channel_id, user_id) else {
         toast("Open a server channel first.");
         return;
      };
      show(channel_id, cached_user(user_id).await).await;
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

   async fn deferred(_tag: Hook, id: u64) {
      let Some(channel_id) = current_place().channel else {
         return;
      };
      let key = (channel_id, id);
      let text = match load(channel_id, id, now()).await {
         Ok(loaded) => profile_text(&loaded.permissions),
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
