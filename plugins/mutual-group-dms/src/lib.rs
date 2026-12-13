use std::cell::RefCell;

use exports::sunbird::plugin::ui_handler::Event as UiEvent;
use sunbird::plugin::{
   host::current_user,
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
      open_url,
      toast,
   },
};

const MENU: u32 = 0;
const DIALOG: u32 = 1;
const FIRST_ROW: u32 = 100;

thread_local! {
   static HELD: RefCell<Held> = RefCell::new(Held::default());
}

struct Open {
   _dialog:  Mounted,
   channels: Vec<u64>,
}

#[derive(Default)]
struct Held {
   _action: Option<Action>,
   open:    Option<Open>,
}

mod mutual {
   pub fn has(recipients: &[u64], user: u64) -> bool {
      recipients.contains(&user)
   }

   pub fn title(name: Option<&str>, members: &[String]) -> String {
      match name.filter(|text| !text.is_empty()) {
         Some(name) => name.to_owned(),
         None if members.is_empty() => "Group".to_owned(),
         None => members.join(", "),
      }
   }

   pub fn row_at(tag: u32) -> Option<usize> {
      tag.checked_sub(100).map(|value| value as usize)
   }

   #[cfg(test)]
   mod tests {
      use super::{
         has,
         row_at,
         title,
      };

      #[test]
      fn finds_user() {
         assert!(has(&[1, 2, 3], 2));
         assert!(!has(&[1, 2], 9));
      }

      #[test]
      fn names_group() {
         assert_eq!(title(Some("Samstag"), &["Max".to_owned()]), "Samstag");
         assert_eq!(title(None, &["Max".to_owned(), "Sam".to_owned()]), "Max, Sam");
         assert_eq!(title(None, &[]), "Group");
      }

      #[test]
      fn maps_rows() {
         assert_eq!(row_at(100), Some(0));
         assert_eq!(row_at(103), Some(3));
         assert_eq!(row_at(0), None);
      }
   }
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

fn text_cell(cell: Option<&Cell>) -> Option<String> {
   match cell? {
      Cell::Text(text) => Some(text.clone()),
      Cell::Blob(bytes) => String::from_utf8(bytes.clone()).ok(),
      Cell::Integer(value) => Some(value.to_string()),
      _ => None,
   }
}

fn plain_id(raw: &str) -> Option<u64> {
   let stripped = raw.trim_start_matches('0');
   if stripped.is_empty() {
      Some(0)
   } else {
      stripped.parse().ok()
   }
}

fn parse_recipients(raw: &str) -> Vec<u64> {
   let mut out = Vec::new();
   let mut current = String::new();
   for ch in raw.chars() {
      if ch.is_ascii_digit() {
         current.push(ch);
      } else if !current.is_empty() {
         if let Some(id) = plain_id(&current).filter(|id| *id != 0) {
            out.push(id);
         }
         current.clear();
      }
   }
   if !current.is_empty()
      && let Some(id) = plain_id(&current).filter(|id| *id != 0) {
         out.push(id);
      }
   out
}

struct Group {
   id:      u64,
   name:    String,
   members: usize,
}

async fn user_name(id: u64) -> String {
   let rows = sql(
      "SELECT COALESCE(NULLIF(json_extract(CAST(v AS TEXT), '$.global_name'), ''), \
       json_extract(CAST(v AS TEXT), '$.username')) AS n FROM users WHERE k = ? LIMIT 1"
         .to_owned(),
      vec![format!("{id:020}")],
   )
   .await
   .ok();
   rows.as_ref()
      .and_then(|rows| rows.rows.first())
      .and_then(|row| text_cell(row.first()))
      .filter(|name| !name.is_empty())
      .unwrap_or_else(|| id.to_string())
}

async fn groups_of(user_id: u64) -> Vec<Group> {
   let rows = sql(
      "SELECT k, json_extract(CAST(v AS TEXT), '$.name') AS name, \
       json_extract(CAST(v AS TEXT), '$.recipient_ids') AS ids, \
       json_extract(CAST(v AS TEXT), '$.recipients') AS recipients \
       FROM channels WHERE json_extract(CAST(v AS TEXT), '$.type') = 3"
         .to_owned(),
      Vec::new(),
   )
   .await;
   let Ok(rows) = rows else {
      return Vec::new();
   };
   let mut out = Vec::new();
   for row in &rows.rows {
      let Some(key) = text_cell(row.first()) else {
         continue;
      };
      let Some(id) = plain_id(key.split(':').next_back().unwrap_or(&key)) else {
         continue;
      };
      let named = text_cell(row.get(1)).filter(|name| !name.is_empty());
      let mut members = parse_recipients(&text_cell(row.get(2)).unwrap_or_default());
      if members.is_empty() {
         members = parse_recipients(&text_cell(row.get(3)).unwrap_or_default());
      }
      if !mutual::has(&members, user_id) {
         continue;
      }
      let count = members.len();
      let mut names = Vec::new();
      if named.is_none() {
         for member in members.iter().take(4) {
            names.push(user_name(*member).await);
         }
      }
      out.push(Group {
         id,
         name:    mutual::title(named.as_deref(), &names),
         members: count + 1,
      });
   }
   out
}

fn rows(groups: &[Group]) -> Result<Node, String> {
   let list = make(0, &Component::Column(stack(Space::Md, Align::Stretch)))?;
   if groups.is_empty() {
      list.insert(&text("You don't have any group chats in common.", TextStyle::Muted)?, None);
      return Ok(list);
   }
   for (index, group) in (0u32..).zip(groups) {
      let row = make(0, &Component::Row(stack(Space::Md, Align::Center)))?;
      let details = make(0, &Component::Column(stack(Space::Xs, Align::Start)))?;
      details.insert(&text(&group.name, TextStyle::Heading)?, None);
      details.insert(&text(&format!("{} members", group.members), TextStyle::Muted)?, None);
      row.insert(&details, None);
      row.insert(
         &make(
            FIRST_ROW + index,
            &Component::Button(Button {
               label:    "Open".to_owned(),
               icon:     None,
               style:    ButtonStyle::Secondary,
               active:   false,
               disabled: false,
            }),
         )?,
         None,
      );
      list.insert(&row, None);
   }
   Ok(list)
}

async fn show(user_id: u64) -> Result<(), String> {
   let groups = groups_of(user_id).await;
   let root = make(DIALOG, &Component::Column(stack(Space::Lg, Align::Stretch)))?;
   let scroll = make(
      0,
      &Component::Scroll(Scroll {
         max_height: Some(420),
         columns:    1,
      }),
   )?;
   scroll.insert(&rows(&groups)?, None);
   root.insert(&scroll, None);
   let dialog = open_dialog(
      &Dialog {
         title:    "Mutual groups".to_owned(),
         subtitle: None,
         size:     DialogSize::Medium,
      },
      &root,
      None,
   )
   .map_err(|err| err.name().to_owned())?;
   HELD.with_borrow_mut(|held| {
      held.open = Some(Open {
         _dialog:  dialog,
         channels: groups.iter().map(|group| group.id).collect(),
      });
   });
   Ok(())
}

struct MutualGroupDms;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [gateway],
   description: "Shows the group chats you share with someone",
   version: "0.1.0",
   author: "Kittycord",
)]
impl Plugin for MutualGroupDms {
   async fn init() -> Result<(), String> {
      let action = add_menu_action(
         MENU,
         MenuTarget::User,
         &MenuAction {
            row:         Choice {
               label:  "Mutual groups".to_owned(),
               icon:   None,
               danger: false,
            },
            priority:    0,
            conditional: true,
            children:    Vec::new(),
         },
      )
      .map_err(|err| format!("no menu row on people: {}", err.name()))?;
      HELD.with_borrow_mut(|held| held._action = Some(action));
      Ok(())
   }

   fn menu_action_visible(_tag: u32, target: MenuTarget, id: u64) -> bool {
      target == MenuTarget::User && current_user() != Some(id)
   }

   async fn menu_action(_tag: u32, _child: Option<u32>, target: MenuTarget, id: u64) {
      if target != MenuTarget::User {
         return;
      }
      if let Err(err) = show(id).await {
         toast(&format!("Could not open mutual groups ({err})."));
      }
   }

   async fn ui_event(tag: u32, event: UiEvent, _place: Place) {
      match event {
         UiEvent::Dismissed if tag == DIALOG => HELD.with_borrow_mut(|held| held.open = None),
         UiEvent::Press => {
            if let Some(index) = mutual::row_at(tag) {
               let channel = HELD.with_borrow(|held| {
                  held
                     .open
                     .as_ref()
                     .and_then(|open| open.channels.get(index))
                     .copied()
               });
               if let Some(channel) = channel {
                  HELD.with_borrow_mut(|held| held.open = None);
                  if open_url(&format!("discord://-/channels/@me/{channel}")).is_err() {
                     toast("Could not open the group.");
                  }
               }
            }
         },
         _ => {},
      }
   }
}
