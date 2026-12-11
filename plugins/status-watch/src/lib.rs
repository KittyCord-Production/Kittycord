use std::{
   cell::RefCell,
   collections::HashMap,
};

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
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
   json::{
      Kind as JsonKind,
      Value as Json,
   },
   settings::{
      self,
      Kind,
      Spec,
      SwitchSpec,
      Value,
   },
   storage,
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
      notify,
      open_dialog,
      toast,
   },
};
use sunbird_sdk::Event as Dispatch;

const STORED: &str = "watched";
const SHOW_KEY: &str = "show";
const ONLINE_KEY: &str = "online";
const IDLE_KEY: &str = "idle";
const OFFLINE_KEY: &str = "offline";
const QUIET_MS: u64 = 10_000;
const FLAP_MS: u64 = 30_000;
const WATCH: u32 = 1;
const UNWATCH: u32 = 2;
const ROOT: u32 = 3;
const FIRST_ROW: u32 = 100;

#[derive(Clone, PartialEq, Debug, sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
struct Watched {
   id:   u64,
   name: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
   Online,
   Idle,
   Dnd,
   Offline,
}

impl Status {
   fn parse(text: &str) -> Option<Self> {
      match text {
         "online" => Some(Self::Online),
         "idle" => Some(Self::Idle),
         "dnd" => Some(Self::Dnd),
         "offline" | "invisible" => Some(Self::Offline),
         _ => None,
      }
   }

   const fn phrase(self) -> &'static str {
      match self {
         Self::Online => "is online",
         Self::Idle => "is idle",
         Self::Dnd => "is on do not disturb",
         Self::Offline => "is offline",
      }
   }
}

struct Open {
   _dialog: Mounted,
   scroll:  Node,
   list:    Node,
   ids:     Vec<u64>,
}

#[derive(Default)]
struct Held {
   watched:     Vec<Watched>,
   statuses:    HashMap<u64, Status>,
   last_notice: HashMap<u64, u64>,
   quiet_until: u64,
   _actions:    Vec<Action>,
   _hooks:      Vec<Subscription>,
   open:        Option<Open>,
}

thread_local! {
   static HELD: RefCell<Held> = RefCell::new(Held::default());
}

fn load() -> Vec<Watched> {
   storage::get(STORED)
      .and_then(|raw| Vec::<Watched>::parse(&raw))
      .unwrap_or_default()
}

fn save() -> bool {
   let items = HELD.with_borrow(|held| held.watched.clone());
   storage::set(STORED, &items.to_json()).is_ok()
}

fn flag(key: &str, default: bool) -> bool {
   match settings::get(key) {
      Value::Switch(on) => on,
      _ => default,
   }
}

fn wanted(status: Status) -> bool {
   match status {
      Status::Online => flag(ONLINE_KEY, true),
      Status::Idle => flag(IDLE_KEY, false),
      Status::Dnd => false,
      Status::Offline => flag(OFFLINE_KEY, true),
   }
}

fn label(item: &Watched) -> String {
   item.name.clone().unwrap_or_else(|| item.id.to_string())
}

fn user_id(raw: &Json) -> Option<u64> {
   raw.get("user")
      .and_then(|user| user.get("id"))
      .or_else(|| raw.get("user_id"))
      .and_then(|id| id.text())
      .and_then(|id| id.parse().ok())
}

fn read(raw: &Json) {
   if raw.kind() != JsonKind::Object {
      return;
   }
   let (Some(id), Some(status)) = (
      user_id(raw),
      raw.get("status")
         .and_then(|status| status.text())
         .and_then(|status| Status::parse(&status)),
   ) else {
      return;
   };
   let name = raw
      .get("user")
      .and_then(|user| user.get("username"))
      .and_then(|name| name.text());
   let current = now();
   let alert = HELD.with_borrow_mut(|held| {
      let item = held.watched.iter_mut().find(|item| item.id == id)?;
      let learned = name.is_some() && item.name != name;
      if learned {
         item.name = name;
      }
      let display = label(item);
      let before = held.statuses.insert(id, status);
      let quiet = current < held.quiet_until;
      let previous = before.unwrap_or(Status::Offline);
      let fresh = previous != status
         && !quiet
         && held
            .last_notice
            .get(&id)
            .is_none_or(|at| current.saturating_sub(*at) >= FLAP_MS);
      if fresh {
         held.last_notice.insert(id, current);
      }
      Some((display, learned, fresh))
   });
   let Some((display, learned, fresh)) = alert else {
      return;
   };
   if learned {
      save();
   }
   if fresh && wanted(status) {
      notify(&format!("{display} {}", status.phrase()), None, false);
   }
}

fn read_all(raw: &Json) {
   match raw.kind() {
      JsonKind::Array => {
         for item in raw.items() {
            read(&item);
         }
      },
      JsonKind::Object => {
         if let Some(presences) = raw
            .get("presences")
            .filter(|presences| presences.kind() == JsonKind::Array)
         {
            for item in presences.items() {
               read(&item);
            }
         } else if let Some(merged) = raw.get("merged_presences") {
            if let Some(friends) = merged.get("friends") {
               for item in friends.items() {
                  read(&item);
               }
            }
            if let Some(guilds) = merged.get("guilds") {
               for guild in guilds.items() {
                  for item in guild.items() {
                     read(&item);
                  }
               }
            }
         } else {
            read(raw);
         }
      },
      _ => {},
   }
}

const fn stack(gap: Space, align: Align) -> Stack {
   Stack {
      gap,
      align,
      wrap: false,
   }
}

fn text(value: &str, style: TextStyle) -> Result<Node, String> {
   Node::create(
      0,
      &Component::Text(Text {
         value: value.to_owned(),
         style,
         color: None,
      }),
   )
   .map_err(|err| err.name().to_owned())
}

fn column(gap: Space, align: Align) -> Result<Node, String> {
   Node::create(0, &Component::Column(stack(gap, align))).map_err(|err| err.name().to_owned())
}

fn rows(items: &[Watched]) -> Result<Node, String> {
   let list = column(Space::Md, Align::Stretch)?;
   if items.is_empty() {
      list.insert(&text("You are not watching anyone.", TextStyle::Muted)?, None);
   }
   for (index, item) in (0u32..).zip(items) {
      let row = Node::create(0, &Component::Row(stack(Space::Md, Align::Center)))
         .map_err(|err| err.name().to_owned())?;
      let details = column(Space::Xs, Align::Start)?;
      details.insert(&text(&label(item), TextStyle::Heading)?, None);
      row.insert(&details, None);
      row.insert(
         &Node::create(
            FIRST_ROW + index,
            &Component::Button(Button {
               label:    "Stop watching".to_owned(),
               icon:     None,
               style:    ButtonStyle::Secondary,
               active:   false,
               disabled: false,
            }),
         )
         .map_err(|err| err.name().to_owned())?,
         None,
      );
      list.insert(&row, None);
   }
   Ok(list)
}

fn show() -> Result<(), String> {
   let items = HELD.with_borrow(|held| held.watched.clone());
   let root = Node::create(ROOT, &Component::Column(stack(Space::Md, Align::Stretch)))
      .map_err(|err| err.name().to_owned())?;
   let scroll = Node::create(
      0,
      &Component::Scroll(Scroll {
         max_height: Some(480),
         columns:    1,
      }),
   )
   .map_err(|err| err.name().to_owned())?;
   let list = rows(&items)?;
   scroll.insert(&list, None);
   root.insert(&scroll, None);
   let dialog = open_dialog(
      &Dialog {
         title:    "Watched people".to_owned(),
         subtitle: None,
         size:     DialogSize::Medium,
      },
      &root,
      None,
   )
   .map_err(|err| err.name().to_owned())?;
   HELD.with_borrow_mut(|held| {
      held.open = Some(Open {
         _dialog: dialog,
         scroll,
         list,
         ids: items.iter().map(|item| item.id).collect(),
      });
   });
   Ok(())
}

fn redraw() {
   let items = HELD.with_borrow(|held| held.watched.clone());
   let Ok(list) = rows(&items) else {
      return;
   };
   HELD.with_borrow_mut(|held| {
      if let Some(open) = held.open.as_mut() {
         open.scroll.remove(&open.list);
         open.scroll.insert(&list, None);
         open.list = list;
         open.ids = items.iter().map(|item| item.id).collect();
      }
   });
}

fn watch(id: u64, on: bool) {
   HELD.with_borrow_mut(|held| {
      held.watched.retain(|item| item.id != id);
      if on {
         held.watched.push(Watched { id, name: None });
      } else {
         held.statuses.remove(&id);
         held.last_notice.remove(&id);
      }
   });
   if !save() {
      toast("Could not save watched people.");
      return;
   }
   redraw();
   toast(if on {
      "Watching their status."
   } else {
      "No longer watching their status."
   });
}

fn is_watched(id: u64) -> bool {
   HELD.with_borrow(|held| held.watched.iter().any(|item| item.id == id))
}

fn row(label: &str) -> MenuAction {
   MenuAction {
      row:         Choice {
         label:  label.to_owned(),
         icon:   None,
         danger: false,
      },
      priority:    0,
      conditional: true,
      children:    Vec::new(),
   }
}

fn switch(key: &str, title: &str, default: bool) -> Spec {
   Spec {
      key:         key.to_owned(),
      title:       title.to_owned(),
      description: None,
      kind:        Kind::Switch(SwitchSpec {
         default,
         holds: None,
      }),
   }
}

struct StatusWatch;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [gateway],
   description: "Get a notification when someone you watch comes online, goes idle or goes offline",
   version: "0.1.0",
   author: "Kittycord",
)]
impl Plugin for StatusWatch {
   async fn init() -> Result<(), String> {
      settings::define(&[
         switch(ONLINE_KEY, "Notify when online", true),
         switch(IDLE_KEY, "Notify when idle", false),
         switch(OFFLINE_KEY, "Notify when offline", true),
         Spec {
            key:         SHOW_KEY.to_owned(),
            title:       "Show watched people".to_owned(),
            description: Some("Lists the people you watch.".to_owned()),
            kind:        Kind::Button(None),
         },
      ]);
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      let hooks = [
         "PRESENCE_UPDATE",
         "PRESENCES_REPLACE",
         Dispatch::Ready.name(),
         Dispatch::ReadySupplemental.name(),
      ]
      .into_iter()
      .filter_map(|event| subscribe(0, event, all).ok())
      .collect();
      let actions = [(WATCH, "Watch status"), (UNWATCH, "Stop watching")]
         .into_iter()
         .filter_map(|(tag, label)| add_menu_action(tag, MenuTarget::User, &row(label)).ok())
         .collect::<Vec<_>>();
      if actions.is_empty() {
         return Err("no menu row on people".to_owned());
      }
      HELD.with_borrow_mut(|held| {
         held.watched = load();
         held.quiet_until = now() + QUIET_MS;
         held._hooks = hooks;
         held._actions = actions;
      });
      Ok(())
   }

   async fn gateway_event(_tag: u32, payload: &Payload) {
      let event = payload.event();
      if event == Dispatch::Ready.name()
         || event == Dispatch::ReadySupplemental.name()
         || event == "PRESENCES_REPLACE"
      {
         HELD.with_borrow_mut(|held| held.quiet_until = now() + QUIET_MS);
      }
      if event == Dispatch::Ready.name() {
         return;
      }
      read_all(&payload.json());
   }

   fn menu_action_visible(tag: u32, target: MenuTarget, id: u64) -> bool {
      target == MenuTarget::User
         && current_user() != Some(id)
         && is_watched(id) == (tag == UNWATCH)
   }

   async fn menu_action(tag: u32, _child: Option<u32>, _target: MenuTarget, id: u64) {
      watch(id, tag == WATCH);
   }

   async fn setting_pressed(key: String) {
      if key == SHOW_KEY
         && let Err(err) = show()
      {
         toast(&format!("Could not open watched people ({err})."));
      }
   }

   async fn ui_event(tag: u32, event: Event, _place: Place) {
      match event {
         Event::Dismissed if tag == ROOT => HELD.with_borrow_mut(|held| held.open = None),
         Event::Press => {
            let Some(index) = tag.checked_sub(FIRST_ROW) else {
               return;
            };
            let id = HELD.with_borrow(|held| {
               held
                  .open
                  .as_ref()?
                  .ids
                  .get(usize::try_from(index).ok()?)
                  .copied()
            });
            if let Some(id) = id {
               watch(id, false);
            }
         },
         _ => {},
      }
   }
}

#[cfg(test)]
mod tests {
   use super::Status;

   #[test]
   fn reads_statuses() {
      assert!(Status::parse("dnd") == Some(Status::Dnd));
      assert!(Status::parse("invisible") == Some(Status::Offline));
      assert!(Status::parse("nope").is_none());
   }
}
