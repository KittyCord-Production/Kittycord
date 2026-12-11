use std::cell::RefCell;

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
   entities::Message,
   host::{
      local_offset,
      now,
   },
   settings::{
      self,
      Kind,
      Spec,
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
      Dialog,
      DialogSize,
      MessageAction,
      Mounted,
      Node,
      Scroll,
      Space,
      Stack,
      Text,
      TextStyle,
      add_message_action,
      copy,
      open_dialog,
      toast,
   },
};

const STORED: &str = "bookmarks";
const SHOW_KEY: &str = "show";
const LIMIT: usize = 500;
const PREVIEW: usize = 200;
const ROOT: u32 = 1;
const SAVE: u32 = 2;
const REMOVE: u32 = 3;
const FIRST_ROW: u32 = 100;

#[derive(Clone, PartialEq, Debug, sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
struct Bookmark {
   id:      u64,
   channel: u64,
   guild:   Option<u64>,
   author:  String,
   preview: String,
   saved:   u64,
}

struct Open {
   _dialog: Mounted,
   scroll:  Node,
   list:    Node,
   ids:     Vec<u64>,
}

#[derive(Default)]
struct Held {
   _save:   Option<Action>,
   _remove: Option<Action>,
   open:    Option<Open>,
}

thread_local! {
   static HELD: RefCell<Held> = RefCell::new(Held::default());
}

fn load() -> Vec<Bookmark> {
   storage::get(STORED)
      .and_then(|raw| Vec::<Bookmark>::parse(&raw))
      .unwrap_or_default()
}

fn save(items: &[Bookmark]) -> bool {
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

fn date(ms: u64) -> String {
   let offset = local_offset(ms).map_or(0, i64::from);
   let seconds = i64::try_from(ms / 1000).unwrap_or(0) + offset;
   let (year, month, day) = civil(seconds.div_euclid(86_400));
   format!("{year}-{month:02}-{day:02}")
}

fn civil(days: i64) -> (i64, i64, i64) {
   let z = days + 719_468;
   let era = z.div_euclid(146_097);
   let day_of_era = z.rem_euclid(146_097);
   let year_of_era =
      (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
   let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
   let shifted = (5 * day_of_year + 2) / 153;
   let day = day_of_year - (153 * shifted + 2) / 5 + 1;
   let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
   (year_of_era + era * 400 + i64::from(month <= 2), month, day)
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

fn rows(items: &[Bookmark]) -> Result<Node, String> {
   let list = column(Space::Md, Align::Stretch)?;
   if items.is_empty() {
      list.insert(&text("No bookmarks yet.", TextStyle::Muted)?, None);
   }
   for (index, item) in (0u32..).zip(items) {
      let row = Node::create(0, &Component::Row(stack(Space::Md, Align::Center)))
         .map_err(|err| err.name().to_owned())?;
      let details = column(Space::Xs, Align::Start)?;
      details.insert(&text(&item.author, TextStyle::Heading)?, None);
      details.insert(&text(&item.preview, TextStyle::Body)?, None);
      details.insert(&text(&date(item.saved), TextStyle::Muted)?, None);
      row.insert(&details, None);
      row.insert(&button(FIRST_ROW + index * 2, "Copy link")?, None);
      row.insert(&button(FIRST_ROW + index * 2 + 1, "Remove")?, None);
      list.insert(&row, None);
   }
   Ok(list)
}

fn show() -> Result<(), String> {
   let items = load();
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
         title:    "Bookmarks".to_owned(),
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

fn redraw(items: &[Bookmark]) {
   let Ok(list) = rows(items) else {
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
   let mut items = load();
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
   if save(&items) {
      redraw(&items);
      toast("Bookmark removed.");
   } else {
      toast("Could not save bookmarks.");
   }
}

fn bookmarked(message: &Message) -> bool {
   message
      .id()
      .is_some_and(|id| load().iter().any(|item| item.id == id))
}

fn toggle(message: &Message, adding: bool) {
   let (Some(id), Some(channel)) = (message.id(), message.channel()) else {
      toast("Could not identify the message.");
      return;
   };
   let mut items = load();
   items.retain(|item| item.id != id);
   if adding {
      items.insert(0, Bookmark {
         id,
         channel,
         guild: message.guild(),
         author: message
            .author()
            .and_then(|author| author.username())
            .unwrap_or_default(),
         preview: preview(&message.content().unwrap_or_default()),
         saved: now(),
      });
      items.truncate(LIMIT);
   }
   if !save(&items) {
      toast("Could not save bookmarks.");
      return;
   }
   toast(if adding { "Bookmarked." } else { "Bookmark removed." });
   if HELD.with_borrow(|held| held.open.is_some()) {
      redraw(&items);
   }
}

fn action(tag: u32, label: &str, icon: &str, danger: bool) -> Option<Action> {
   add_message_action(tag, &MessageAction {
      row:         Choice {
         label: label.to_owned(),
         icon: Some(Icon::Mana(icon.to_owned())),
         danger,
      },
      priority:    0,
      conditional: true,
      children:    Vec::new(),
   })
   .ok()
}

struct Bookmarks;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [],
   description: "Save messages privately beyond the pin limit and find them again later",
   version: "0.1.0",
   author: "Kittycord",
)]
impl Plugin for Bookmarks {
   async fn init() -> Result<(), String> {
      settings::define(&[Spec {
         key:         SHOW_KEY.to_owned(),
         title:       "Show bookmarks".to_owned(),
         description: Some("Lists the messages you saved on this device.".to_owned()),
         kind:        Kind::Button(Some(Icon::Mana("Bookmark".to_owned()))),
      }]);
      HELD.with_borrow_mut(|held| {
         held._save = action(SAVE, "Bookmark", "Bookmark", false);
         held._remove = action(REMOVE, "Remove bookmark", "Trash", true);
      });
      Ok(())
   }

   async fn setting_pressed(key: String) {
      if key == SHOW_KEY
         && let Err(err) = show()
      {
         toast(&format!("Could not open bookmarks ({err})."));
      }
   }

   fn action_visible(tag: u32, message: &Message) -> bool {
      bookmarked(message) == (tag == REMOVE)
   }

   async fn message_action(tag: u32, _child: Option<u32>, message: &Message) {
      toggle(message, tag == SAVE);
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
      civil,
      link,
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
      assert_eq!(preview(&"a".repeat(300)).len(), 200);
   }

   #[test]
   fn reads_dates() {
      assert_eq!(civil(0), (1970, 1, 1));
      assert_eq!(civil(20_089), (2025, 1, 1));
      assert_eq!(civil(-1), (1969, 12, 31));
   }
}
