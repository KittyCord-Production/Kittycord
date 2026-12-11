use std::cell::RefCell;

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
   entities::Message,
   settings::{
      self,
      Kind,
      Spec,
      Value,
   },
   storage,
   types::{
      Icon,
      Place,
   },
   ui::{
      Action,
      Align,
      Button,
      ButtonStyle,
      Choice,
      Component,
      Decorator,
      Dialog,
      DialogSize,
      MessageAction,
      Mounted,
      Node,
      Piece,
      Rendered,
      Scroll,
      Space,
      Stack,
      Text,
      TextStyle,
      add_message_action,
      copy,
      decorate,
      open_dialog,
      toast,
   },
};
use sunbird_sdk::Decoration;

const STORED: &str = "tagged";
const TAGS_KEY: &str = "tags";
const SHOW_KEY: &str = "show";
const DEFAULT_TAGS: &str = "TODO, Important, Question, Funny";
const LIMIT: usize = 2000;
const MAX_TAGS: usize = 12;
const MAX_NAME: usize = 24;
const PREVIEW: usize = 200;
const ROOT: u32 = 1;
const DECORATION: u32 = 2;
const ACTION: u32 = 3;
const FIRST_ROW: u32 = 100;
const PALETTE: [u32; 6] = [
   0xFF5865F2, 0xFFF0B232, 0xFF23A55A, 0xFFEB459E, 0xFF3BA5C3, 0xFFF23F43,
];

#[derive(Clone, PartialEq, Debug, sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
struct Tagged {
   id:      u64,
   channel: u64,
   guild:   Option<u64>,
   author:  String,
   preview: String,
   tags:    Vec<String>,
}

struct Open {
   _dialog: Mounted,
   scroll:  Node,
   list:    Node,
   ids:     Vec<u64>,
}

#[derive(Default)]
struct Held {
   items:     Vec<Tagged>,
   action:    Option<Action>,
   decorator: Option<Decorator>,
   open:      Option<Open>,
}

thread_local! {
   static HELD: RefCell<Held> = RefCell::new(Held::default());
}

fn names(raw: &str) -> Vec<String> {
   let mut tags = Vec::<String>::new();
   for name in raw.split(',') {
      let name = name.trim().chars().take(MAX_NAME).collect::<String>();
      if !name.is_empty() && !tags.contains(&name) {
         tags.push(name);
      }
   }
   tags.truncate(MAX_TAGS);
   tags
}

fn configured() -> Vec<String> {
   match settings::get(TAGS_KEY) {
      Value::Text(text) => names(&text),
      _ => names(DEFAULT_TAGS),
   }
}

fn load() -> Vec<Tagged> {
   storage::get(STORED)
      .and_then(|raw| Vec::<Tagged>::parse(&raw))
      .unwrap_or_default()
}

fn save(items: &[Tagged]) -> bool {
   storage::set(STORED, &items.to_json()).is_ok()
}

fn link(guild: Option<u64>, channel: u64, id: u64) -> String {
   let place = guild.map_or_else(|| "@me".to_owned(), |guild| guild.to_string());
   format!("https://discord.com/channels/{place}/{channel}/{id}")
}

fn preview(content: &str) -> String {
   let flat = content.split_whitespace().collect::<Vec<_>>().join(" ");
   if flat.is_empty() {
      "Attachment".to_owned()
   } else {
      flat.chars().take(PREVIEW).collect()
   }
}

fn color(name: &str) -> u32 {
   let hash = name.bytes().fold(0usize, |hash, byte| {
      hash.wrapping_mul(31).wrapping_add(usize::from(byte))
   });
   PALETTE[hash % PALETTE.len()]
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

fn button(tag: u32, label: &str) -> Result<Node, String> {
   Node::create(
      tag,
      &Component::Button(Button {
         label:    label.to_owned(),
         icon:     None,
         style:    ButtonStyle::Secondary,
         active:   false,
         disabled: false,
      }),
   )
   .map_err(|err| err.name().to_owned())
}

fn column(gap: Space, align: Align) -> Result<Node, String> {
   Node::create(0, &Component::Column(stack(gap, align))).map_err(|err| err.name().to_owned())
}

fn rows(items: &[Tagged]) -> Result<Node, String> {
   let list = column(Space::Md, Align::Stretch)?;
   if items.is_empty() {
      list.insert(&text("No tagged messages yet.", TextStyle::Muted)?, None);
   }
   for (index, item) in (0u32..).zip(items) {
      let row = Node::create(0, &Component::Row(stack(Space::Md, Align::Center)))
         .map_err(|err| err.name().to_owned())?;
      let details = column(Space::Xs, Align::Start)?;
      details.insert(
         &text(
            &format!("{}  {}", item.author, item.tags.join(", ")),
            TextStyle::Heading,
         )?,
         None,
      );
      details.insert(&text(&item.preview, TextStyle::Body)?, None);
      row.insert(&details, None);
      row.insert(&button(FIRST_ROW + index * 2, "Copy link")?, None);
      row.insert(&button(FIRST_ROW + index * 2 + 1, "Remove tags")?, None);
      list.insert(&row, None);
   }
   Ok(list)
}

fn show() -> Result<(), String> {
   let items = HELD.with_borrow(|held| held.items.clone());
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
         title:    "Tagged messages".to_owned(),
         subtitle: None,
         size:     DialogSize::Large,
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
   let items = HELD.with_borrow(|held| held.items.clone());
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

fn commit(items: Vec<Tagged>, id: u64) -> bool {
   if !save(&items) {
      toast("Could not save tags.");
      return false;
   }
   HELD.with_borrow_mut(|held| held.items = items);
   HELD.with_borrow(|held| {
      if let Some(decorator) = held.decorator.as_ref() {
         decorator.invalidate(Some(id));
      }
   });
   redraw();
   true
}

fn row_pressed(tag: u32) {
   let Some(offset) = tag.checked_sub(FIRST_ROW) else {
      return;
   };
   let Some(id) = HELD.with_borrow(|held| {
      held
         .open
         .as_ref()?
         .ids
         .get(usize::try_from(offset / 2).ok()?)
         .copied()
   }) else {
      return;
   };
   let mut items = HELD.with_borrow(|held| held.items.clone());
   let Some(at) = items.iter().position(|item| item.id == id) else {
      return;
   };
   if offset % 2 == 0 {
      let item = &items[at];
      copy(&link(item.guild, item.channel, item.id));
      toast("Link copied.");
      return;
   }
   items.remove(at);
   if commit(items, id) {
      toast("Tags removed.");
   }
}

fn tag_message(message: &Message, child: Option<u32>) {
   let (Some(id), Some(channel)) = (message.id(), message.channel()) else {
      toast("Could not identify the message.");
      return;
   };
   let mut items = HELD.with_borrow(|held| held.items.clone());
   let existing = items.iter().position(|item| item.id == id);
   let picked = child
      .and_then(|child| configured().into_iter().nth(usize::try_from(child).ok()?));
   let Some(name) = picked else {
      if let Some(at) = existing {
         items.remove(at);
         if commit(items, id) {
            toast("Tags removed.");
         }
      }
      return;
   };
   let mut entry = existing.map_or_else(
      || {
         Tagged {
            id,
            channel,
            guild: message.guild(),
            author: message
               .author()
               .and_then(|author| author.username())
               .unwrap_or_default(),
            preview: preview(&message.content().unwrap_or_default()),
            tags: Vec::new(),
         }
      },
      |at| items.remove(at),
   );
   let added = if let Some(at) = entry.tags.iter().position(|tag| *tag == name) {
      entry.tags.remove(at);
      false
   } else {
      entry.tags.push(name.clone());
      true
   };
   if !entry.tags.is_empty() {
      items.insert(0, entry);
      items.truncate(LIMIT);
   }
   if commit(items, id) {
      toast(&if added {
         format!("Tagged {name}.")
      } else {
         format!("Removed {name}.")
      });
   }
}

fn register() {
   let mut children = configured()
      .into_iter()
      .map(|label| {
         Choice {
            label,
            icon: None,
            danger: false,
         }
      })
      .collect::<Vec<_>>();
   children.push(Choice {
      label:  "Remove tags".to_owned(),
      icon:   None,
      danger: true,
   });
   let action = add_message_action(ACTION, &MessageAction {
      row: Choice {
         label:  "Tag".to_owned(),
         icon:   Some(Icon::Mana("Tag".to_owned())),
         danger: false,
      },
      priority: 0,
      conditional: false,
      children,
   })
   .ok();
   HELD.with_borrow_mut(|held| held.action = action);
}

struct MessageTags;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [],
   description: "Label messages privately and find them again later",
   version: "0.1.0",
   author: "Kittycord",
)]
impl Plugin for MessageTags {
   async fn init() -> Result<(), String> {
      settings::define(&[
         Spec {
            key:         TAGS_KEY.to_owned(),
            title:       "Tags".to_owned(),
            description: Some("The tag names, separated by commas.".to_owned()),
            kind:        Kind::Text(DEFAULT_TAGS.to_owned()),
         },
         Spec {
            key:         SHOW_KEY.to_owned(),
            title:       "Show tagged messages".to_owned(),
            description: Some("Lists the messages you tagged on this device.".to_owned()),
            kind:        Kind::Button(Some(Icon::Mana("Tag".to_owned()))),
         },
      ]);
      let decorator = decorate(DECORATION, Decoration::MessageContent.name(), 0)
         .map_err(|err| format!("no message decoration: {}", err.name()))?;
      HELD.with_borrow_mut(|held| {
         held.items = load();
         held.decorator = Some(decorator);
      });
      register();
      Ok(())
   }

   fn render(_tag: u32, id: u64) -> Option<Rendered> {
      let tags = HELD.with_borrow(|held| {
         held
            .items
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.tags.clone())
      })?;
      Some(Rendered {
         pieces: tags
            .iter()
            .map(|name| {
               Piece {
                  text:  format!("{name}  "),
                  color: Some(color(name)),
                  icons: Vec::new(),
               }
            })
            .collect(),
         tint:   None,
      })
   }

   async fn setting_changed(key: String, _value: Value) {
      if key == TAGS_KEY {
         HELD.with_borrow_mut(|held| held.action = None);
         register();
      }
   }

   async fn setting_pressed(key: String) {
      if key == SHOW_KEY
         && let Err(err) = show()
      {
         toast(&format!("Could not open tagged messages ({err})."));
      }
   }

   async fn message_action(_tag: u32, child: Option<u32>, message: &Message) {
      tag_message(message, child);
   }

   async fn ui_event(tag: u32, event: Event, _place: Place) {
      match event {
         Event::Dismissed if tag == ROOT => HELD.with_borrow_mut(|held| held.open = None),
         Event::Press => row_pressed(tag),
         _ => {},
      }
   }
}

#[cfg(test)]
mod tests {
   use super::{
      color,
      link,
      names,
      preview,
   };

   #[test]
   fn links_a_server_and_a_dm() {
      assert_eq!(link(Some(1), 2, 3), "https://discord.com/channels/1/2/3");
      assert_eq!(link(None, 2, 3), "https://discord.com/channels/@me/2/3");
   }

   #[test]
   fn previews_text_and_attachments() {
      assert_eq!(preview("  a\n b "), "a b");
      assert_eq!(preview(" \n"), "Attachment");
   }

   #[test]
   fn splits_tag_names() {
      assert_eq!(names(" a, b,,a ,c"), ["a", "b", "c"]);
   }

   #[test]
   fn colors_a_name_the_same_way_each_time() {
      assert_eq!(color("TODO"), color("TODO"));
   }
}
