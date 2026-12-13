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
      Input,
      InputStyle,
      MessageAction,
      Mounted,
      Node,
      Scroll,
      Select,
      SelectEntry,
      Space,
      Stack,
      Text,
      TextStyle,
      add_message_action,
      open_dialog,
      open_url,
      toast,
   },
};

const STORED: &str = "bookmarks";
const FOLDERS_KEY: &str = "folders";
const SHOW_KEY: &str = "show";
const LIMIT: usize = 500;
const PREVIEW: usize = 200;
const MAX_FOLDERS: usize = 20;
const MAX_NAME: usize = 24;
const ROOT: u32 = 1;
const SAVE: u32 = 2;
const REMOVE: u32 = 3;
const SEARCH: u32 = 4;
const FOLDER_SELECT: u32 = 5;
const NEW_FOLDER: u32 = 6;
const CREATE_FOLDER: u32 = 7;
const DELETE_FOLDER: u32 = 8;
const FIRST_ROW: u32 = 100;

#[derive(Clone, PartialEq, Debug, sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
struct Bookmark {
   id:      u64,
   channel: u64,
   guild:   Option<u64>,
   author:  String,
   preview: String,
   saved:   u64,
   folder:  Option<String>,
}

struct Open {
   _dialog: Mounted,
   scroll:  Node,
   list:    Node,
   ids:     Vec<u64>,
   query:   String,
   folder:  String,
}

#[derive(Default)]
struct Held {
   _save:       Option<Action>,
   _remove:     Option<Action>,
   open:        Option<Open>,
   new_folder:  String,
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

fn load_names() -> Vec<String> {
   storage::get(FOLDERS_KEY)
      .and_then(|raw| Vec::<String>::parse(&raw))
      .unwrap_or_default()
}

fn save_names(names: &[String]) -> bool {
   storage::set(FOLDERS_KEY, &names.to_json()).is_ok()
}

fn merge_names(stored: &[String], items: &[Bookmark]) -> Vec<String> {
   let mut names = Vec::<String>::new();
   for name in stored
      .iter()
      .filter_map(|name| clean_name(name))
      .chain(items.iter().filter_map(|item| item.folder.clone()))
   {
      if !names.contains(&name) {
         names.push(name);
      }
   }
   names
}

fn clean_name(raw: &str) -> Option<String> {
   let name = raw.trim().chars().take(MAX_NAME).collect::<String>();
   (!name.is_empty()).then_some(name)
}

fn folder_entries(names: &[String], selected: &str) -> Vec<(String, String)> {
   let mut entries = vec![(String::new(), "All bookmarks".to_owned())];
   entries.extend(
      names
         .iter()
         .map(|name| (name.clone(), name.clone())),
   );
   if !selected.is_empty() && !names.iter().any(|name| name == selected) {
      entries.push((selected.to_owned(), selected.to_owned()));
   }
   entries
}

fn matches(item: &Bookmark, needle: &str, folder: &str) -> bool {
   if !folder.is_empty() && item.folder.as_deref() != Some(folder) {
      return false;
   }
   needle.is_empty()
      || item.author.to_lowercase().contains(needle)
      || item.preview.to_lowercase().contains(needle)
      || item
         .folder
         .as_deref()
         .is_some_and(|name| name.to_lowercase().contains(needle))
}

fn visible<'a>(items: &'a [Bookmark], query: &str, folder: &str) -> Vec<&'a Bookmark> {
   let needle = query.trim().to_lowercase();
   items
      .iter()
      .filter(|item| matches(item, &needle, folder))
      .collect()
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
      list.insert(&text("No bookmarks match.", TextStyle::Muted)?, None);
   }
   for (index, item) in (0u32..).zip(items) {
      let row = Node::create(0, &Component::Row(stack(Space::Md, Align::Center)))
         .map_err(|err| err.name().to_owned())?;
      let details = column(Space::Xs, Align::Start)?;
      details.insert(&text(&item.author, TextStyle::Heading)?, None);
      details.insert(&text(&item.preview, TextStyle::Body)?, None);
      let mut meta = date(item.saved);
      if let Some(folder) = &item.folder {
         meta.push_str("  ");
         meta.push_str(folder);
      }
      details.insert(&text(&meta, TextStyle::Muted)?, None);
      row.insert(&details, None);
      row.insert(&button(FIRST_ROW + index * 3, "Open")?, None);
      let folder_label = if item.folder.is_some() {
         "Remove from folder"
      } else {
         "Add to folder"
      };
      row.insert(&button(FIRST_ROW + index * 3 + 1, folder_label)?, None);
      row.insert(&button(FIRST_ROW + index * 3 + 2, "Remove")?, None);
      list.insert(&row, None);
   }
   Ok(list)
}

fn show() -> Result<(), String> {
   let items = load();
   let names = merge_names(&load_names(), &items);
   let (query, folder) = HELD.with_borrow(|held| {
      held
         .open
         .as_ref()
         .map_or_else(|| (String::new(), String::new()), |open| (open.query.clone(), open.folder.clone()))
   });
   let shown: Vec<Bookmark> = visible(&items, &query, &folder)
      .into_iter()
      .cloned()
      .collect();
   let root = Node::create(ROOT, &Component::Column(stack(Space::Md, Align::Stretch)))
      .map_err(|err| err.name().to_owned())?;
   let search = Node::create(
      SEARCH,
      &Component::Input(Input {
         initial:    query.clone(),
         placeholder: "Search bookmarks".to_owned(),
         style:      InputStyle::Plain,
         multiline:  false,
      }),
   )
   .map_err(|err| err.name().to_owned())?;
   root.insert(&search, None);
   if !names.is_empty() {
      let select = Node::create_select(
         FOLDER_SELECT,
         &Select {
            entries:  folder_entries(&names, &folder)
               .into_iter()
               .map(|(value, label)| SelectEntry { value, label })
               .collect(),
            selected: Some(folder.clone()),
         },
      )
      .map_err(|err| err.name().to_owned())?;
      root.insert(&select, None);
   }
   let folder_row = Node::create(0, &Component::Row(stack(Space::Md, Align::Center)))
      .map_err(|err| err.name().to_owned())?;
   let new_folder = Node::create(
      NEW_FOLDER,
      &Component::Input(Input {
         initial:    String::new(),
         placeholder: "New folder name".to_owned(),
         style:      InputStyle::Plain,
         multiline:  false,
      }),
   )
   .map_err(|err| err.name().to_owned())?;
   folder_row.insert(&new_folder, None);
   folder_row.insert(&button(CREATE_FOLDER, "Create folder")?, None);
   if !folder.is_empty() {
      folder_row.insert(&button(DELETE_FOLDER, "Delete folder")?, None);
   }
   root.insert(&folder_row, None);
   let scroll = Node::create(
      0,
      &Component::Scroll(Scroll {
         max_height: Some(480),
         columns:    1,
      }),
   )
   .map_err(|err| err.name().to_owned())?;
   let list = rows(&shown)?;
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
         ids: shown.iter().map(|item| item.id).collect(),
         query,
         folder,
      });
   });
   Ok(())
}

fn redraw() {
   let items = load();
   let (query, folder) = HELD.with_borrow(|held| {
      held
         .open
         .as_ref()
         .map_or_else(|| (String::new(), String::new()), |open| (open.query.clone(), open.folder.clone()))
   });
   let shown: Vec<Bookmark> = visible(&items, &query, &folder)
      .into_iter()
      .cloned()
      .collect();
   let Ok(list) = rows(&shown) else {
      return;
   };
   HELD.with_borrow_mut(|held| {
      if let Some(open) = held.open.as_mut() {
         open.scroll.remove(&open.list);
         open.scroll.insert(&list, None);
         open.list = list;
         open.ids = shown.iter().map(|item| item.id).collect();
      }
   });
}

fn reopen() {
   HELD.with_borrow_mut(|held| held.open = None);
   if let Err(err) = show() {
      toast(&format!("Could not open bookmarks ({err})."));
   }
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
         .get(usize::try_from(offset / 3).ok()?)
         .copied()
   }) else {
      return;
   };
   let mut items = load();
   let Some(at) = items.iter().position(|item| item.id == id) else {
      return;
   };
   match offset % 3 {
      0 => {
         let item = &items[at];
         if open_url(&link(item.guild, item.channel, item.id)).is_err() {
            toast("Could not open that bookmark.");
         }
      },
      1 => {
         if items[at].folder.is_some() {
            items[at].folder = None;
            if save(&items) {
               toast("Removed from folder.");
               redraw();
            } else {
               toast("Could not save bookmarks.");
            }
            return;
         }
         let folder = HELD.with_borrow(|held| {
            held.open.as_ref().map_or_else(String::new, |open| open.folder.clone())
         });
         if folder.is_empty() {
            toast("Pick a folder above, then add this bookmark.");
            return;
         }
         items[at].folder = Some(folder);
         if save(&items) {
            toast("Added to folder.");
            redraw();
         } else {
            toast("Could not save bookmarks.");
         }
      },
      _ => {
         items.remove(at);
         if save(&items) {
            redraw();
            toast("Bookmark removed.");
         } else {
            toast("Could not save bookmarks.");
         }
      },
   }
}

fn create_folder() {
   let raw = HELD.with_borrow(|held| held.new_folder.clone());
   let Some(name) = clean_name(&raw) else {
      toast("Type a folder name first.");
      return;
   };
   let items = load();
   let mut names = merge_names(&load_names(), &items);
   if names.contains(&name) {
      toast("That folder already exists.");
      return;
   }
   if names.len() >= MAX_FOLDERS {
      toast("You already have 20 folders.");
      return;
   }
   names.push(name);
   if save_names(&names) {
      HELD.with_borrow_mut(|held| held.new_folder.clear());
      reopen();
      toast("Folder created.");
   } else {
      toast("Could not save folders.");
   }
}

fn delete_folder() {
   let folder = HELD.with_borrow(|held| {
      held.open.as_ref().map_or_else(String::new, |open| open.folder.clone())
   });
   if folder.is_empty() {
      return;
   }
   let mut names = load_names();
   names.retain(|name| name != &folder);
   let mut items = load();
   for item in &mut items {
      if item.folder.as_deref() == Some(folder.as_str()) {
         item.folder = None;
      }
   }
   if save_names(&names) && save(&items) {
      HELD.with_borrow_mut(|held| {
         if let Some(open) = held.open.as_mut() {
            open.folder.clear();
         }
      });
      reopen();
      toast("Folder deleted.");
   } else {
      toast("Could not delete that folder.");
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
         folder: None,
      });
      items.truncate(LIMIT);
   }
   if !save(&items) {
      toast("Could not save bookmarks.");
      return;
   }
   toast(if adding { "Bookmarked." } else { "Bookmark removed." });
   if HELD.with_borrow(|held| held.open.is_some()) {
      redraw();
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
   description: "Save messages privately, search them, and group them into folders",
   version: "0.2.0",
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
         Event::Input(value) if tag == SEARCH => {
            HELD.with_borrow_mut(|held| {
               if let Some(open) = held.open.as_mut() {
                  open.query = value;
               }
            });
            redraw();
         },
         Event::Input(value) if tag == NEW_FOLDER => {
            HELD.with_borrow_mut(|held| held.new_folder = value);
         },
         Event::Input(value) if tag == FOLDER_SELECT => {
            HELD.with_borrow_mut(|held| {
               if let Some(open) = held.open.as_mut() {
                  open.folder = value;
               }
            });
            redraw();
         },
         Event::Press if tag == CREATE_FOLDER => create_folder(),
         Event::Press if tag == DELETE_FOLDER => delete_folder(),
         Event::Press => row_pressed(tag),
         _ => {},
      }
   }
}

#[cfg(test)]
mod tests {
   use super::{
      Bookmark,
      civil,
      clean_name,
      folder_entries,
      link,
      merge_names,
      preview,
      visible,
   };

   fn sample(author: &str, preview: &str, folder: Option<&str>) -> Bookmark {
      Bookmark {
         id: 1,
         channel: 2,
         guild: None,
         author: author.to_owned(),
         preview: preview.to_owned(),
         saved: 0,
         folder: folder.map(ToOwned::to_owned),
      }
   }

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

   #[test]
   fn searches_author_preview_and_folder() {
      let items = vec![
         sample("Ada", "hello world", Some("Work")),
         sample("Ben", "other text", None),
      ];
      assert_eq!(visible(&items, "ada", "").len(), 1);
      assert_eq!(visible(&items, "WORLD", "").len(), 1);
      assert_eq!(visible(&items, "work", "").len(), 1);
      assert_eq!(visible(&items, "", "Work").len(), 1);
      assert_eq!(visible(&items, "missing", "").len(), 0);
   }

   #[test]
   fn cleans_and_merges_folder_names() {
      assert_eq!(clean_name("  Ideas  "), Some("Ideas".to_owned()));
      assert_eq!(clean_name("   "), None);
      let items = vec![sample("Ada", "x", Some("Work"))];
      assert_eq!(
         merge_names(&["Later".to_owned(), "Work".to_owned()], &items),
         ["Later", "Work"]
      );
      let entries = folder_entries(&["Work".to_owned()], "");
      assert_eq!(entries[0].0, "");
      assert_eq!(entries[1].0, "Work");
   }
}
