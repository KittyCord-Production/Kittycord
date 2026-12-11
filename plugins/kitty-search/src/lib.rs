use std::cell::RefCell;

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
   log::{
      Level,
      write,
   },
   settings::{
      self,
      Kind,
      Spec,
      Value,
   },
   stores::{
      Cell,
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
      Component,
      Dialog,
      DialogSize,
      Input,
      InputStyle,
      Mounted,
      Node,
      Scroll,
      Shortcut,
      Space,
      Stack,
      Text,
      TextStyle,
      add_shortcut,
      open_dialog,
      open_url,
      toast,
   },
};

const SHOW_KEY: &str = "show";
const SHORTCUT_KEY: &str = "shortcut";
const DEFAULT_SHORTCUT: &str = "Ctrl+Shift+K";
const ROOT: u32 = 1;
const FIELD: u32 = 2;
const FIRST_ROW: u32 = 100;
const SHOWN: usize = 30;

const CHANNELS: &str = "SELECT k, json_extract(CAST(v AS TEXT), '$.name'), \
                        json_extract(CAST(v AS TEXT), '$.type'), \
                        COALESCE(json_extract(CAST(v AS TEXT), '$.recipients[0].global_name'), \
                        json_extract(CAST(v AS TEXT), '$.recipients[0].username')) FROM channels";
const GUILDS: &str = "SELECT k, COALESCE(json_extract(CAST(v AS TEXT), '$.properties.name'), \
                      json_extract(CAST(v AS TEXT), '$.name')) FROM guilds";

#[derive(Clone)]
struct Entry {
   label: String,
   hint:  String,
   lower: String,
   link:  String,
}

struct Open {
   _dialog: Mounted,
   scroll:  Node,
   list:    Node,
   entries: Vec<Entry>,
   shown:   Vec<usize>,
}

#[derive(Default)]
struct Held {
   _shortcut: Option<Mounted>,
   open:      Option<Open>,
}

thread_local! {
   static HELD: RefCell<Held> = RefCell::default();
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

fn cell_text(cell: Option<&Cell>) -> Option<String> {
   match cell? {
      Cell::Text(text) if !text.is_empty() => Some(text.clone()),
      _ => None,
   }
}

fn cell_number(cell: Option<&Cell>) -> Option<i64> {
   match cell? {
      Cell::Integer(number) => Some(*number),
      Cell::Real(number) => Some(*number as i64),
      Cell::Text(text) => text.parse().ok(),
      _ => None,
   }
}

fn entry(label: String, hint: &str, link: String) -> Entry {
   Entry {
      lower: label.to_lowercase(),
      label,
      hint: hint.to_owned(),
      link,
   }
}

async fn collect() -> Vec<Entry> {
   let mut guilds = std::collections::HashMap::new();
   let mut entries = Vec::new();
   match sql(GUILDS.to_owned(), Vec::new()).await {
      Ok(rows) => {
         for row in rows.rows {
            let (Some(key), Some(name)) = (cell_text(row.first()), cell_text(row.get(1))) else {
               continue;
            };
            let Ok(id) = key.parse::<u64>() else {
               continue;
            };
            entries.push(entry(
               name.clone(),
               "Server",
               format!("discord://-/channels/{id}"),
            ));
            guilds.insert(id, name);
         }
      },
      Err(err) => write(Level::Warn, &format!("reading servers: {err}")),
   }
   match sql(CHANNELS.to_owned(), Vec::new()).await {
      Ok(rows) => {
         for row in rows.rows {
            let Some(key) = cell_text(row.first()) else {
               continue;
            };
            let Some((guild, channel)) = key.split_once(':') else {
               continue;
            };
            let (Ok(guild), Ok(channel)) = (guild.parse::<u64>(), channel.parse::<u64>()) else {
               continue;
            };
            let kind = cell_number(row.get(2)).unwrap_or(0);
            if kind == 4 {
               continue;
            }
            if guild == 0 {
               let Some(name) = cell_text(row.get(1)).or_else(|| cell_text(row.get(3))) else {
                  continue;
               };
               entries.push(entry(
                  name,
                  "Direct message",
                  format!("discord://-/channels/@me/{channel}"),
               ));
               continue;
            }
            let Some(name) = cell_text(row.get(1)) else {
               continue;
            };
            let place = guilds.get(&guild).cloned().unwrap_or_default();
            let voice = matches!(kind, 2 | 13);
            let label = if voice { name } else { format!("#{name}") };
            entries.push(entry(
               label,
               &place,
               format!("discord://-/channels/{guild}/{channel}"),
            ));
         }
      },
      Err(err) => write(Level::Warn, &format!("reading channels: {err}")),
   }
   entries
}

fn rows(entries: &[Entry], query: &str) -> Result<(Node, Vec<usize>), String> {
   let list = make(0, &Component::Column(stack(Space::Sm, Align::Stretch)))?;
   let needle = query.trim().to_lowercase();
   let shown = entries
      .iter()
      .enumerate()
      .filter(|(_, entry)| !needle.is_empty() && entry.lower.contains(&needle))
      .map(|(index, _)| index)
      .take(SHOWN)
      .collect::<Vec<_>>();
   if shown.is_empty() {
      let note = if needle.is_empty() {
         "Type to search your servers and channels."
      } else {
         "Nothing found."
      };
      list.insert(&text(note, TextStyle::Muted)?, None);
   }
   for (slot, index) in (0u32..).zip(&shown) {
      let entry = &entries[*index];
      let row = make(0, &Component::Row(stack(Space::Md, Align::Center)))?;
      let details = make(0, &Component::Column(stack(Space::Xs, Align::Start)))?;
      details.insert(&text(&entry.label, TextStyle::Heading)?, None);
      details.insert(&text(&entry.hint, TextStyle::Muted)?, None);
      row.insert(&details, None);
      row.insert(
         &make(
            FIRST_ROW + slot,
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
   Ok((list, shown))
}

async fn show() -> Result<(), String> {
   if HELD.with_borrow(|held| held.open.is_some()) {
      return Ok(());
   }
   let entries = collect().await;
   let root = make(ROOT, &Component::Column(stack(Space::Md, Align::Stretch)))?;
   root.insert(
      &make(
         FIELD,
         &Component::Input(Input {
            initial:     String::new(),
            placeholder: "Search servers and channels".to_owned(),
            style:       InputStyle::Search,
            multiline:   false,
         }),
      )?,
      None,
   );
   let scroll = make(
      0,
      &Component::Scroll(Scroll {
         max_height: Some(420),
         columns:    1,
      }),
   )?;
   let (list, shown) = rows(&entries, "")?;
   scroll.insert(&list, None);
   root.insert(&scroll, None);
   let dialog = open_dialog(
      &Dialog {
         title:    "Kitty Search".to_owned(),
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
         entries,
         shown,
      });
   });
   Ok(())
}

fn filter(query: &str) {
   HELD.with_borrow_mut(|held| {
      let Some(open) = held.open.as_mut() else {
         return;
      };
      let Ok((list, shown)) = rows(&open.entries, query) else {
         return;
      };
      open.scroll.remove(&open.list);
      open.scroll.insert(&list, None);
      open.list = list;
      open.shown = shown;
   });
}

fn go(tag: u32) {
   let Some(link) = HELD.with_borrow(|held| {
      let open = held.open.as_ref()?;
      let slot = usize::try_from(tag.checked_sub(FIRST_ROW)?).ok()?;
      Some(open.entries[*open.shown.get(slot)?].link.clone())
   }) else {
      return;
   };
   HELD.with_borrow_mut(|held| held.open = None);
   if open_url(&link).is_err() {
      toast("Couldn't open that.");
   }
}

fn parse_shortcut(text: &str) -> Option<Shortcut> {
   let mut shortcut = Shortcut {
      key:   String::new(),
      ctrl:  false,
      shift: false,
      alt:   false,
   };
   for part in text.split('+').map(str::trim).filter(|part| !part.is_empty()) {
      match part.to_ascii_lowercase().as_str() {
         "ctrl" | "control" | "strg" | "cmd" => shortcut.ctrl = true,
         "shift" | "umschalt" => shortcut.shift = true,
         "alt" => shortcut.alt = true,
         _ if shortcut.key.is_empty() => shortcut.key = part.to_owned(),
         _ => return None,
      }
   }
   (!shortcut.key.is_empty() && (shortcut.ctrl || shortcut.alt)).then_some(shortcut)
}

fn bind(text: &str) {
   HELD.with_borrow_mut(|state| state._shortcut = None);
   if text.trim().is_empty() {
      return;
   }
   let Some(shortcut) = parse_shortcut(text) else {
      toast("That shortcut needs Ctrl or Alt and one key, like Ctrl+Shift+K.");
      return;
   };
   match add_shortcut(0, &shortcut) {
      Ok(held) => HELD.with_borrow_mut(|state| state._shortcut = Some(held)),
      Err(err) => {
         write(Level::Info, &format!("no shortcut: {}", err.name()));
         toast("That key can't be used as a shortcut.");
      },
   }
}

struct KittySearch;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [gateway],
   description: "Find any server or channel and jump straight to it with a keyboard shortcut",
   version: "0.1.0",
   author: "Kittycord",
)]
impl Plugin for KittySearch {
   async fn init() -> Result<(), String> {
      settings::define(&[
         Spec {
            key:         SHOW_KEY.to_owned(),
            title:       "Open Kitty Search".to_owned(),
            description: None,
            kind:        Kind::Button(Some(Icon::Mana("MagnifyingGlass".to_owned()))),
         },
         Spec {
            key:         SHORTCUT_KEY.to_owned(),
            title:       "Shortcut".to_owned(),
            description: Some(
               "Keys that open the search, like Ctrl+Shift+K or Alt+S. Needs Ctrl or Alt. Leave it                 empty to turn the shortcut off."
                  .to_owned(),
            ),
            kind:        Kind::Text(DEFAULT_SHORTCUT.to_owned()),
         },
      ]);
      let text = match settings::get(SHORTCUT_KEY) {
         Value::Text(text) => text,
         _ => DEFAULT_SHORTCUT.to_owned(),
      };
      bind(&text);
      Ok(())
   }

   async fn setting_changed(key: String, value: Value) {
      if key == SHORTCUT_KEY
         && let Value::Text(text) = value
      {
         bind(&text);
      }
   }

   async fn setting_pressed(key: String) {
      if key == SHOW_KEY
         && let Err(err) = show().await
      {
         toast(&format!("Couldn't open search ({err})."));
      }
   }

   async fn ui_event(tag: u32, event: Event, _place: Place) {
      match event {
         Event::Dismissed if tag == ROOT => HELD.with_borrow_mut(|held| held.open = None),
         Event::Input(query) if tag == FIELD => filter(&query),
         Event::Press if tag >= FIRST_ROW => go(tag),
         Event::Press if tag == 0 => {
            if let Err(err) = show().await {
               toast(&format!("Couldn't open search ({err})."));
            }
         },
         _ => {},
      }
   }
}
