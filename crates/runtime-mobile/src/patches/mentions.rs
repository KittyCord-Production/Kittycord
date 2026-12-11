//! Presses on mentions of users Phoenix has not loaded, which it answers with
//! "You don't have access to this link". While a plugin holds
//! `Tweak::OpenUnloadedUsers`, the press fetches that user's profile instead
//! and hands it to the `onResponse` hooks, so the plugin teaches Phoenix the
//! user and the mention redraws with a name that opens the profile.

use std::sync::{
   Mutex,
   PoisonError,
   atomic::{
      AtomicBool,
      Ordering,
   },
};

use phoenix_runtime::{
   discord,
   store,
};
use phoenix_ui_mobile::{
   ViewKind,
   get_prop,
   prop,
};
use phoenix_wire::{
   Key,
   Value,
};
use serde::Deserialize;

use crate::{
   bridge,
   patches::{
      Patches,
      Place,
      aids,
      emoji::give_back,
      here,
   },
};

static ON: AtomicBool = AtomicBool::new(false);
static HOLDS: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// What Phoenix draws for a mention of a user it has not loaded, untranslated
/// like Discord's other clients.
const UNLOADED: &str = "@unknown-user";

pub const LINK_PRESS: Key = prop!("linkPress").key();

pub fn take() -> u64 {
   let handle = bridge::next_handle();
   HOLDS
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .push(handle);
   ON.store(true, Ordering::Release);
   handle
}

/// Releases `handle`, false when it is not a hold of this tweak.
pub fn release(handle: u64) -> bool {
   let mut holds = HOLDS.lock().unwrap_or_else(PoisonError::into_inner);
   let Some(at) = holds.iter().position(|held| *held == handle) else {
      return false;
   };
   holds.swap_remove(at);
   ON.store(!holds.is_empty(), Ordering::Release);
   true
}

pub fn on() -> bool {
   ON.load(Ordering::Acquire)
}

/// A press on the `nth` unloaded user's pill in a message row.
pub struct Press {
   pub place: Place,
   pub nth:   usize,
}

impl Patches {
   /// The pill a `linkPress` on text `node` hit, when it is an unloaded
   /// user's mention in a message row.
   pub fn mention_press(&self, node: i32, payload: &Value) -> Option<Press> {
      let link = payload.field(prop!("url").key())?.as_str()?;
      let spans = self.spans(node)?;
      let pressed = spans
         .iter()
         .position(|span| span.field(prop!("link").key()).and_then(Value::as_str) == Some(link))?;
      if !unloaded_pill(&spans[pressed]) {
         return None;
      }
      // iOS draws a message's author in a sibling of its content, and rows
      // grouped under one author hold no id, so they are placed by the rows
      // around them.
      let mut row = node;
      let place = loop {
         if let Some(hit) = self
            .mirror
            .find_down(row, &|aid| aids::message_id(aid).is_some(), 8)
         {
            break Place::Message(aids::message_id(self.mirror.accessibility_id(hit)?)?.to_owned());
         }
         let parent = self.mirror.parent(row)?;
         if self.mirror.is_row_list(parent) {
            break self.row_place(parent, self.mirror.row_index(parent, row)?)?;
         }
         row = parent;
      };
      let nth = self.pills_before(row, node, pressed)?;
      Some(Press { place, nth })
   }

   fn spans(&self, node: i32) -> Option<&[Value]> {
      if self.mirror.kind(node) != Some(&ViewKind::Text) {
         return None;
      }
      match get_prop(self.mirror.props(node)?, prop!("spans"))? {
         Value::Arr(spans) => Some(spans),
         _ => None,
      }
   }

   /// How many unloaded users' pills come before span `pressed` of `node`,
   /// walking `row` in drawing order.
   fn pills_before(&self, row: i32, node: i32, pressed: usize) -> Option<usize> {
      let mut count = 0;
      let mut stack = vec![row];
      while let Some(at) = stack.pop() {
         if let Some(spans) = self.spans(at) {
            for (index, span) in spans.iter().enumerate() {
               if at == node && index == pressed {
                  return Some(count);
               }
               count += usize::from(unloaded_pill(span));
            }
         }
         stack.extend(self.mirror.kids(at).iter().rev());
      }
      None
   }
}

/// Phoenix wraps the pill's text in Unicode isolates (U+2068, U+2069).
fn unloaded_pill(span: &Value) -> bool {
   span.field(prop!("link").key()).is_some()
      && span.field(prop!("bg").key()).is_some()
      && span
         .field(prop!("text").key())
         .and_then(Value::as_str)
         .is_some_and(|text| text.trim_matches(['\u{2068}', '\u{2069}']) == UNLOADED)
}

#[derive(Deserialize)]
struct Message {
   id:       String,
   #[serde(default)]
   content:  String,
   #[serde(default)]
   embeds:   Vec<Embed>,
   #[serde(default)]
   mentions: Vec<Mentioned>,
}

#[derive(Deserialize)]
struct Mentioned {
   id: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Embed {
   author:      Option<Named>,
   title:       Option<String>,
   description: Option<String>,
   fields:      Vec<Field>,
   footer:      Option<Footer>,
}

#[derive(Deserialize)]
struct Named {
   #[serde(default)]
   name: String,
}

#[derive(Deserialize)]
struct Field {
   #[serde(default)]
   name:  String,
   #[serde(default)]
   value: String,
}

#[derive(Deserialize)]
struct Footer {
   #[serde(default)]
   text: String,
}

impl Message {
   /// Every user mention in drawing order, repeats kept, as Phoenix draws a
   /// pill for each.
   fn drawn_mentions(&self) -> Vec<String> {
      let mut texts = vec![self.content.as_str()];
      for embed in &self.embeds {
         texts.extend(embed.author.as_ref().map(|author| author.name.as_str()));
         texts.extend(embed.title.as_deref());
         texts.extend(embed.description.as_deref());
         for field in &embed.fields {
            texts.push(&field.name);
            texts.push(&field.value);
         }
         texts.extend(embed.footer.as_ref().map(|footer| footer.text.as_str()));
      }
      let mut ids = Vec::new();
      for text in texts {
         for part in text.split("<@").skip(1) {
            let part = part.strip_prefix('!').unwrap_or(part);
            let digits = part.bytes().take_while(u8::is_ascii_digit).count();
            if (17..=20).contains(&digits) && part[digits..].starts_with('>') {
               ids.push(part[..digits].to_owned());
            }
         }
      }
      ids
   }
}

/// Phoenix stores only some messages, so the rest are fetched.
fn message(channel: &str, place: &Place) -> Option<Message> {
   let path = match place {
      Place::Message(id) => {
         if let Some(stored) = stored_message(id) {
            return Some(stored);
         }
         format!("/channels/{channel}/messages?around={id}&limit=1")
      },
      Place::MessageNear { anchor, offset } => {
         let side = if *offset > 0 { "after" } else { "before" };
         format!(
            "/channels/{channel}/messages?{side}={anchor}&limit={}",
            offset.unsigned_abs()
         )
      },
      _ => return None,
   };
   let response = discord::send("GET", &path, Vec::new(), Vec::new())
      .inspect_err(|err| log::warn!("unloaded users: {path}: {err}"))
      .ok()?;
   let mut page: Vec<Message> = serde_json::from_slice(&response.body).ok()?;
   match place {
      Place::Message(id) => page.into_iter().find(|message| message.id == *id),
      Place::MessageNear { offset, .. } if page.len() != offset.unsigned_abs() as usize => None,
      // Discord answers newest first, so the row furthest from the anchor is
      // first after it and last before it.
      Place::MessageNear { offset, .. } if *offset > 0 => page.into_iter().next(),
      _ => page.pop(),
   }
}

fn stored_message(id: &str) -> Option<Message> {
   let database = store::database(&phoenix_runtime::state()?.files_dir()).ok()?;
   let rows = store::query(
      &database,
      "SELECT CAST(v AS TEXT) AS v FROM messages WHERE k LIKE ? LIMIT 1",
      &[format!("%:{id:0>20}")],
   )
   .ok()?;
   serde_json::from_str(rows.first("v")?.text()?).ok()
}

fn stored_users(ids: &[String]) -> Vec<String> {
   let Some(database) =
      phoenix_runtime::state().and_then(|state| store::database(&state.files_dir()).ok())
   else {
      return Vec::new();
   };
   let marks = vec!["?"; ids.len()].join(",");
   let keys = ids
      .iter()
      .map(|id| format!("{id:0>20}"))
      .collect::<Vec<_>>();
   let Ok(rows) = store::query(
      &database,
      &format!("SELECT k FROM users WHERE k IN ({marks})"),
      &keys,
   ) else {
      return Vec::new();
   };
   rows
      .rows
      .iter()
      .filter_map(|row| Some(row.first()?.text()?.trim_start_matches('0').to_owned()))
      .collect()
}

/// Fetches the profile of the user `press` hit and runs the response hooks on
/// it. Phoenix gets the press back when that user cannot be told apart or has
/// no profile, and shows its own dialog.
pub fn open(press: &Press, frame: &[u8]) {
   let Some(user) = unloaded_user(press) else {
      give_back(frame);
      return;
   };
   let path = format!("/users/{user}/profile?with_mutual_guilds=false&with_mutual_friends=false");
   match discord::send("GET", &path, Vec::new(), Vec::new()) {
      Ok(response) if response.status == 200 => {
         let url = format!("https://discord.com/api/v9{path}");
         if let Some(in_flight) = discord::watch_response("GET", &url) {
            let _ = discord::run_response_hooks(in_flight, response.status, response.body);
         }
      },
      Ok(response) => {
         log::info!("unloaded users: profile answered {}", response.status);
         give_back(frame);
      },
      Err(err) => {
         log::warn!("unloaded users: {err}");
         give_back(frame);
      },
   }
}

/// The user drawn as the `nth` unloaded pill.
fn unloaded_user(press: &Press) -> Option<String> {
   let channel = here().channel?;
   let message = message(&channel, &press.place)?;
   let mut drawn = message.drawn_mentions();
   drawn.retain(|id| !message.mentions.iter().any(|known| known.id == *id));
   let mut distinct = drawn.clone();
   distinct.sort_unstable();
   distinct.dedup();
   let stored = stored_users(&distinct);
   drawn.retain(|id| !stored.contains(id));
   drawn.into_iter().nth(press.nth)
}
