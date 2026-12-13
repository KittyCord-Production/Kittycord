use std::{
   cell::RefCell,
   collections::{
      HashMap,
      HashSet,
   },
};

use exports::sunbird::plugin::ui_handler::Event as UiEvent;
use sunbird::plugin::{
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   host::{
      current_user,
      local_offset,
      now,
   },
   json::Value,
   stores::{
      Cell,
      sql,
   },
   types::Place,
   ui::{
      Action,
      Align,
      Button,
      ButtonStyle,
      Choice,
      Component,
      Dialog,
      DialogSize,
      MenuAction,
      MenuTarget,
      Mounted,
      Node,
      Scroll,
      Space,
      Stack,
      Text,
      TextStyle,
      add_menu_action,
      open_dialog,
      toast,
   },
};
use sunbird_sdk::Event;

const VOICE: u32 = 0;
const BATCH: u32 = 1;
const PASSIVE: u32 = 2;
const SUPPLEMENTAL: u32 = 3;
const MENU: u32 = 4;
const DIALOG: u32 = 5;
const CLEAR: u32 = 6;

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "logJoinLeave",
      title = "Joins, leaves and moves",
      description = "Log when users join, leave or move between voice channels.",
      default = true
   )]
   join_leave: bool,
   #[setting(
      key = "logMuteDeafen",
      title = "Server mute and deafen",
      description = "Log when users are server muted or deafened.",
      default = true
   )]
   mute_deafen: bool,
   #[setting(
      key = "logVideo",
      title = "Camera",
      description = "Log when users turn their camera on or off.",
      default = true
   )]
   video: bool,
   #[setting(
      key = "logStream",
      title = "Screenshare",
      description = "Log when users start or stop screensharing.",
      default = true
   )]
   stream: bool,
}

mod engine {
   #[derive(Clone, Copy, Debug, PartialEq, Eq)]
   pub enum EntryKind {
      Join,
      Leave,
      ServerMute,
      ServerDeafen,
      SelfVideo,
      SelfStream,
   }

   #[derive(Clone, Debug, PartialEq, Eq)]
   pub struct Entry {
      pub at:           u64,
      pub kind:         EntryKind,
      pub user:         u64,
      pub channel:      u64,
      pub enabled:      bool,
      pub from_channel: u64,
   }

   #[derive(Clone, Copy, Debug, PartialEq, Eq)]
   pub struct Flags {
      pub join_leave:  bool,
      pub mute_deafen: bool,
      pub video:       bool,
      pub stream:      bool,
   }

   #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
   pub struct Seat {
      pub mute:   bool,
      pub deaf:   bool,
      pub video:  bool,
      pub stream: bool,
   }

   #[derive(Default)]
   pub struct Engine {
      pub my_channel: Option<u64>,
      pub seats:      std::collections::HashMap<u64, Seat>,
      pub known:      std::collections::HashSet<u64>,
      pub joined_at:  u64,
      pub log:        std::collections::HashMap<u64, Vec<Entry>>,
      pub blocked:    std::collections::HashSet<u64>,
   }

   impl Engine {
      pub fn fresh_join(&self, at: u64) -> bool {
         self.joined_at != 0 && at.saturating_sub(self.joined_at) < 5_000
      }

      fn push(&mut self, entry: Entry) {
         let bucket = self.log.entry(entry.channel).or_default();
         bucket.push(entry);
         if bucket.len() > 200 {
            let excess = bucket.len() - 200;
            bucket.drain(..excess);
         }
      }

      pub fn set_my(&mut self, channel: Option<u64>, me: u64, flags: Flags, at: u64) {
         if channel == self.my_channel {
            return;
         }
         if let Some(old) = self.my_channel {
            if flags.join_leave {
               self.push(Entry {
                  at,
                  kind:         EntryKind::Leave,
                  user:         me,
                  channel:      old,
                  enabled:      false,
                  from_channel: 0,
               });
            }
            self.my_channel = None;
            self.seats.clear();
         }
         if let Some(now_channel) = channel {
            self.my_channel = Some(now_channel);
            self.joined_at = at;
            if flags.join_leave {
               self.push(Entry {
                  at,
                  kind:         EntryKind::Join,
                  user:         me,
                  channel:      now_channel,
                  enabled:      false,
                  from_channel: 0,
               });
            }
         }
      }

      pub fn seat(&mut self, user: u64, channel: Option<u64>, seat: Seat, flags: Flags, at: u64) {
         if user == 0 || self.blocked.contains(&user) {
            return;
         }
         let previous = self.seats.get(&user).copied();
         let known_user = self.known.remove(&user);
         if let (Some(before), Some(target)) = (previous, channel) {
            if self.my_channel == Some(target) {
               if flags.video && seat.video != before.video {
                  self.push(Entry {
                     at,
                     kind:         EntryKind::SelfVideo,
                     user,
                     channel:      target,
                     enabled:      seat.video,
                     from_channel: 0,
                  });
                  return;
               }
               if flags.stream && seat.stream != before.stream {
                  self.push(Entry {
                     at,
                     kind:         EntryKind::SelfStream,
                     user,
                     channel:      target,
                     enabled:      seat.stream,
                     from_channel: 0,
                  });
                  return;
               }
               if flags.mute_deafen {
                  if seat.mute != before.mute {
                     self.push(Entry {
                        at,
                        kind:         EntryKind::ServerMute,
                        user,
                        channel:      target,
                        enabled:      seat.mute,
                        from_channel: 0,
                     });
                  }
                  if seat.deaf != before.deaf {
                     self.push(Entry {
                        at,
                        kind:         EntryKind::ServerDeafen,
                        user,
                        channel:      target,
                        enabled:      seat.deaf,
                        from_channel: 0,
                     });
                  }
                  return;
               }
               return;
            }
            self.seats.insert(user, seat);
            return;
         }
         match (previous, channel) {
            (None, Some(target)) => {
               if !known_user && !self.fresh_join(at) && flags.join_leave && self.my_channel == Some(target) {
                  self.push(Entry {
                     at,
                     kind:         EntryKind::Join,
                     user,
                     channel:      target,
                     enabled:      false,
                     from_channel: 0,
                  });
               }
               self.seats.insert(user, seat);
            },
            (Some(_), None) => {
               if flags.join_leave && let Some(here) = self.my_channel {
                  self.push(Entry {
                     at,
                     kind:         EntryKind::Leave,
                     user,
                     channel:      here,
                     enabled:      false,
                     from_channel: 0,
                  });
               }
               self.seats.remove(&user);
            },
            _ => {},
         }
      }

      pub fn text(kind: EntryKind, enabled: bool) -> &'static str {
         match kind {
            EntryKind::Join => "Joined the channel",
            EntryKind::Leave => "Left the channel",
            EntryKind::ServerMute => if enabled { "Server muted" } else { "Server unmuted" },
            EntryKind::ServerDeafen => if enabled { "Server deafened" } else { "Server undeafened" },
            EntryKind::SelfVideo => if enabled { "Turned on camera" } else { "Turned off camera" },
            EntryKind::SelfStream => if enabled { "Started screensharing" } else { "Stopped screensharing" },
         }
      }
   }

   #[cfg(test)]
   mod tests {
      use super::{
         Engine,
         EntryKind,
         Flags,
         Seat,
      };

      fn flags() -> Flags {
         Flags {
            join_leave:  true,
            mute_deafen: true,
            video:       true,
            stream:      true,
         }
      }

      #[test]
      fn join_logged_once() {
         let mut engine = Engine::default();
         engine.my_channel = Some(10);
         engine.seat(1, Some(10), Seat::default(), flags(), 100_000);
         engine.seat(1, Some(10), Seat::default(), flags(), 200_000);
         let log = engine.log.get(&10).cloned().unwrap_or_default();
         assert_eq!(log.len(), 1);
         assert_eq!(log[0].kind, EntryKind::Join);
      }

      #[test]
      fn video_toggle_logged() {
         let mut engine = Engine::default();
         engine.my_channel = Some(10);
         engine.seat(1, Some(10), Seat::default(), flags(), 100_000);
         let mut camera = Seat::default();
         camera.video = true;
         engine.seat(1, Some(10), camera, flags(), 200_000);
         let log = engine.log.get(&10).cloned().unwrap_or_default();
         assert_eq!(log.last().map(|entry| entry.kind), Some(EntryKind::SelfVideo));
      }

      #[test]
      fn known_user_not_logged() {
         let mut engine = Engine::default();
         engine.my_channel = Some(10);
         engine.seats.insert(1, Seat::default());
         engine.known.insert(1);
         engine.seat(1, None, Seat::default(), flags(), 100_000);
         assert_eq!(engine.log.get(&10).map(|log| log.len()), Some(1));
         engine.seats.insert(2, Seat::default());
         engine.known.insert(2);
         engine.seat(2, Some(10), Seat::default(), flags(), 200_000);
         assert_eq!(engine.log.get(&10).map(|log| log.len()), Some(1));
      }

      #[test]
      fn mute_toggle_logged() {
         let mut engine = Engine::default();
         engine.my_channel = Some(10);
         engine.seat(1, Some(10), Seat::default(), flags(), 100_000);
         let mut muted = Seat::default();
         muted.mute = true;
         engine.seat(1, Some(10), muted, flags(), 200_000);
         let log = engine.log.get(&10).cloned().unwrap_or_default();
         assert_eq!(log.last().map(|entry| entry.kind), Some(EntryKind::ServerMute));
      }
   }
}

struct Open {
   _dialog: Mounted,
   _footer: Node,
   channel: u64,
   scroll:  Node,
   list:    Node,
}

#[derive(Default)]
struct Held {
   engine:  engine::Engine,
   _hooks:  Vec<Subscription>,
   _action: Option<Action>,
   names:   HashMap<u64, String>,
   channels: HashMap<u64, String>,
   open:    Option<Open>,
}

thread_local! {
   static HELD: RefCell<Held> = RefCell::new(Held::default());
}

fn flags() -> engine::Flags {
   let options = Options::load();
   engine::Flags {
      join_leave:  options.join_leave,
      mute_deafen: options.mute_deafen,
      video:       options.video,
      stream:      options.stream,
   }
}

fn pad(id: u64) -> String {
   format!("{id:020}")
}

fn text_cell(cell: Option<&Cell>) -> Option<String> {
   match cell? {
      Cell::Text(text) if !text.is_empty() => Some(text.clone()),
      Cell::Blob(bytes) => String::from_utf8(bytes.clone()).ok(),
      Cell::Integer(value) => Some(value.to_string()),
      _ => None,
   }
}

fn id(json: &Value, key: &str) -> Option<u64> {
   json.get(key)?.unsigned()
}

fn flag(json: &Value, key: &str) -> bool {
   json.get(key).and_then(|value| value.boolean()) == Some(true)
}

fn seat_of(json: &Value) -> engine::Seat {
   engine::Seat {
      mute:   flag(json, "mute"),
      deaf:   flag(json, "deaf"),
      video:  flag(json, "self_video"),
      stream: flag(json, "self_stream"),
   }
}

fn read_state(held: &mut Held, json: &Value, guild: Option<u64>, me: u64) {
   match json.kind() {
      sunbird::plugin::json::Kind::Array => {
         for item in json.items() {
            read_state(held, &item, guild, me);
         }
      },
      sunbird::plugin::json::Kind::Object => {
         let guild = id(json, "guild_id").or_else(|| id(json, "id")).or(guild);
         if let Some(user) = id(json, "user_id") {
            let channel = id(json, "channel_id");
            if user != me {
               held.engine.seat(user, channel, seat_of(json), flags(), now());
            } else {
               held.engine.set_my(channel, me, flags(), now());
            }
         }
         if let Some(states) = json.get("voice_states") {
            read_state(held, &states, guild, me);
         }
         if let Some(guilds) = json.get("guilds") {
            read_state(held, &guilds, None, me);
         }
      },
      _ => {},
   }
}

async fn user_label(held: &mut Held, user_id: u64) -> String {
   if let Some(name) = held.names.get(&user_id).cloned() {
      return name;
   }
   let rows = sql(
      "SELECT COALESCE(NULLIF(json_extract(CAST(v AS TEXT), '$.global_name'), ''), \
       json_extract(CAST(v AS TEXT), '$.username')) AS n FROM users WHERE k = ? LIMIT 1"
         .to_owned(),
      vec![pad(user_id)],
   )
   .await
   .ok();
   let name = rows
      .as_ref()
      .and_then(|rows| rows.rows.first())
      .and_then(|row| text_cell(row.first()))
      .unwrap_or_else(|| user_id.to_string());
   held.names.insert(user_id, name.clone());
   name
}

async fn channel_label(held: &mut Held, channel: u64) -> String {
   if let Some(name) = held.channels.get(&channel).cloned() {
      return name;
   }
   let rows = sql(
      "SELECT json_extract(CAST(v AS TEXT), '$.name') AS n FROM channels WHERE k LIKE ? LIMIT 1".to_owned(),
      vec![format!("%:{}", pad(channel))],
   )
   .await
   .ok();
   let name = rows
      .as_ref()
      .and_then(|rows| rows.rows.first())
      .and_then(|row| text_cell(row.first()))
      .unwrap_or_else(|| channel.to_string());
   held.channels.insert(channel, name.clone());
   name
}

fn time_text(at: u64) -> String {
   let offset = i64::from(local_offset(at).unwrap_or(0));
   let secs = (at / 1000) as i64 + offset;
   let secs = secs.rem_euclid(86_400) as u64;
   format!("{:02}:{:02}", secs / 3600, (secs % 3600) / 60)
}

const fn stack(gap: Space, align: Align) -> Stack {
   Stack {
      gap,
      align,
      wrap: false,
   }
}

fn make(tag: u32, component: &Component) -> Result<Node, String> {
   Node::create(tag, component).map_err(|err| err.name().to_owned())
}

fn text(value: &str, style: TextStyle) -> Result<Node, String> {
   make(
      0,
      &Component::Text(Text {
         value: value.to_owned(),
         style,
         color: None,
      }),
   )
}

fn log_rows(entries: &[engine::Entry], names: &HashMap<u64, String>) -> Result<Node, String> {
   let list = make(0, &Component::Column(stack(Space::Sm, Align::Stretch)))?;
   if entries.is_empty() {
      list.insert(&text("No logs to display.", TextStyle::Muted)?, None);
      return Ok(list);
   }
   for entry in entries.iter().rev().take(200) {
      let who = names
         .get(&entry.user)
         .cloned()
         .unwrap_or_else(|| entry.user.to_string());
      let row = make(0, &Component::Row(stack(Space::Md, Align::Center)))?;
      let details = make(0, &Component::Column(stack(Space::Xs, Align::Start)))?;
      details.insert(
         &text(
            &format!("{who} {}", engine::Engine::text(entry.kind, entry.enabled)),
            TextStyle::Body,
         )?,
         None,
      );
      details.insert(&text(&time_text(entry.at), TextStyle::Muted)?, None);
      row.insert(&details, None);
      list.insert(&row, None);
   }
   Ok(list)
}

async fn snapshot(channel: u64) -> (Vec<engine::Entry>, HashMap<u64, String>, String) {
   let (entries, mut names) = HELD.with_borrow(|held| {
      (
         held.engine.log.get(&channel).cloned().unwrap_or_default(),
         held.names.clone(),
      )
   });
   let title;
   {
      let mut held = HELD.with_borrow_mut(std::mem::take);
      title = channel_label(&mut held, channel).await;
      for entry in &entries {
         let name = user_label(&mut held, entry.user).await;
         names.insert(entry.user, name);
      }
      held.names.extend(names.clone());
      HELD.set(held);
   }
   (entries, names, title)
}

async fn show(channel: u64) -> Result<(), String> {
   let (entries, names, title) = snapshot(channel).await;
   let root = make(DIALOG, &Component::Column(stack(Space::Lg, Align::Stretch)))?;
   let scroll = make(
      0,
      &Component::Scroll(Scroll {
         max_height: Some(420),
         columns:    1,
      }),
   )?;
   let list = log_rows(&entries, &names)?;
   scroll.insert(&list, None);
   root.insert(&scroll, None);
   let footer = make(0, &Component::Row(stack(Space::Md, Align::End)))?;
   footer.insert(
      &make(
         CLEAR,
         &Component::Button(Button {
            label:    "Clear logs".to_owned(),
            icon:     None,
            style:    ButtonStyle::Secondary,
            active:   false,
            disabled: false,
         }),
      )?,
      None,
   );
   let dialog = open_dialog(
      &Dialog {
         title:    format!("{title} logs"),
         subtitle: None,
         size:     DialogSize::Medium,
      },
      &root,
      Some(&footer),
   )
   .map_err(|err| err.name().to_owned())?;
   HELD.with_borrow_mut(|held| {
      held.open = Some(Open {
         _dialog: dialog,
         _footer: footer,
         channel,
         scroll,
         list,
      });
   });
   Ok(())
}

async fn blocked_ids() -> HashSet<u64> {
   let rows = sql(
      "SELECT json_extract(CAST(v AS TEXT), '$.user_id') AS u, \
       json_extract(CAST(v AS TEXT), '$.type') AS t FROM relationships"
         .to_owned(),
      Vec::new(),
   )
   .await;
   let Ok(rows) = rows else {
      return HashSet::new();
   };
   let mut out = HashSet::new();
   for row in &rows.rows {
      if text_cell(row.get(1)).as_deref() != Some("2") {
         continue;
      }
      if let Some(raw) = text_cell(row.first()) {
         let stripped = raw.trim_start_matches('0');
         if let Ok(user_id) = stripped.parse::<u64>()
            && user_id != 0 {
               out.insert(user_id);
            }
      }
   }
   out
}

struct VoiceLog;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [gateway],
   description: "Logs voice channel activity including joins, leaves, mute and camera",
   version: "0.1.0",
   author: "Kittycord",
   settings: Options,
)]
impl Plugin for VoiceLog {
   async fn init() -> Result<(), String> {
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      let mut hooks = vec![subscribe(VOICE, Event::VoiceStateUpdate.name(), all)?];
      for (tag, event) in [
         (BATCH, "VOICE_STATE_UPDATE_BATCH"),
         (PASSIVE, Event::PassiveUpdateV2.name()),
         (SUPPLEMENTAL, Event::ReadySupplemental.name()),
      ] {
         if let Ok(subscription) = subscribe(tag, event, all) {
            hooks.push(subscription);
         }
      }
      let blocked = blocked_ids().await;
      HELD.with_borrow_mut(|held| {
         held._hooks = hooks;
         held.engine.blocked = blocked;
      });
      let action = add_menu_action(
         MENU,
         MenuTarget::Channel,
         &MenuAction {
            row:         Choice {
               label:  "View voice channel logs".to_owned(),
               icon:   None,
               danger: false,
            },
            priority:    0,
            conditional: true,
            children:    Vec::new(),
         },
      )
      .map_err(|err| format!("no menu row on channels: {}", err.name()))?;
      HELD.with_borrow_mut(|held| held._action = Some(action));
      Ok(())
   }

   async fn gateway_event(tag: u32, payload: &Payload) {
      let Some(me) = current_user() else {
         return;
      };
      let json = payload.json();
      let mut changed_channel: Option<u64> = None;
      HELD.with_borrow_mut(|held| {
         let before: HashMap<u64, usize> = held.engine.log.iter().map(|(channel, items)| (*channel, items.len())).collect();
         if tag == SUPPLEMENTAL {
            held.engine.seats.clear();
            held.engine.known.clear();
            held.engine.my_channel = None;
         }
         if tag == PASSIVE {
            if let Some(updated) = json.get("updated_voice_states") {
               read_state(held, &updated, id(&json, "guild_id"), me);
            }
            let removed = json
               .get("removed_voice_states")
               .map(|list| list.items())
               .unwrap_or_default();
            for user in removed.iter().filter_map(Value::unsigned) {
               if user == me {
                  held.engine.set_my(None, me, flags(), now());
               } else {
                  held.engine.seat(user, None, engine::Seat::default(), flags(), now());
               }
            }
         } else {
            read_state(held, &json, None, me);
         }
         for (channel, items) in &held.engine.log {
            if before.get(channel) != Some(&items.len()) {
               changed_channel = Some(*channel);
               break;
            }
         }
      });
      if let Some(channel) = changed_channel {
         let open_channel = HELD.with_borrow(|held| held.open.as_ref().map(|open| open.channel));
         if open_channel == Some(channel) {
            let (entries, names, _) = snapshot(channel).await;
            if let Ok(list) = log_rows(&entries, &names) {
               HELD.with_borrow_mut(|held| {
                  if let Some(open) = held.open.as_mut() {
                     open.scroll.remove(&open.list);
                     open.scroll.insert(&list, None);
                     open.list = list;
                  }
               });
            }
         }
      }
   }

   fn menu_action_visible(_tag: u32, target: MenuTarget, _id: u64) -> bool {
      target == MenuTarget::Channel
   }

   async fn menu_action(_tag: u32, _child: Option<u32>, target: MenuTarget, channel: u64) {
      if target != MenuTarget::Channel {
         return;
      }
      if let Err(err) = show(channel).await {
         toast(&format!("Could not open voice channel logs ({err})."));
      }
   }

   async fn ui_event(tag: u32, event: UiEvent, _place: Place) {
      match (tag, event) {
         (DIALOG, UiEvent::Dismissed) => HELD.with_borrow_mut(|held| held.open = None),
         (CLEAR, UiEvent::Press) => {
            let channel = HELD.with_borrow(|held| held.open.as_ref().map(|open| open.channel));
            if let Some(channel) = channel {
               HELD.with_borrow_mut(|held| held.engine.log.remove(&channel));
               if let Ok(list) = log_rows(&[], &HashMap::new()) {
                  HELD.with_borrow_mut(|held| {
                     if let Some(open) = held.open.as_mut() {
                        open.scroll.remove(&open.list);
                        open.scroll.insert(&list, None);
                        open.list = list;
                     }
                  });
               }
            }
         },
         _ => {},
      }
   }
}
