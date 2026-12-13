use std::cell::RefCell;

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
   entities::Message,
   log::{
      Level,
      write,
   },
   settings::{
      self,
      Kind,
      Spec,
      SwitchSpec,
      Value,
   },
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
      open_url,
      toast,
   },
};

const ROOT: u32 = 1;
const JUMP: u32 = 2;
const FIRST_ROW: u32 = 100;
const SHOW: usize = 30;
const PREVIEW: usize = 180;

const INCLUDE_PINGS: &str = "includePings";
const INCLUDE_AUTHOR: &str = "includeAuthor";
const HIDE_BUTTON: &str = "hideButtonIfNoReply";

fn enabled(key: &str) -> bool {
   matches!(settings::get(key), Value::Switch(true))
}

fn targets(message: &Message) -> Option<(u64, u64, Option<u64>)> {
   Some((message.id()?, message.channel()?, message.author().and_then(|author| author.id())))
}

fn cell_text(cell: Option<&Cell>) -> Option<String> {
   match cell? {
      Cell::Text(text) if !text.is_empty() => Some(text.clone()),
      Cell::Blob(bytes) => String::from_utf8(bytes.clone()).ok().filter(|text| !text.is_empty()),
      _ => None,
   }
}

#[derive(Clone)]
struct Reply {
   id:      u64,
   author:  String,
   preview: String,
}

fn preview(content: &str) -> String {
   let flat = content.split_whitespace().collect::<Vec<_>>().join(" ");
   if flat.is_empty() {
      "Attachment".to_owned()
   } else {
      flat.chars().take(PREVIEW).collect()
   }
}

fn pad(id: u64) -> String {
   format!("{id:020}")
}

fn unpad(part: &str) -> u64 {
   part.trim_start_matches('0').parse().unwrap_or(0)
}

fn link(guild: Option<u64>, channel: u64, message: u64) -> String {
   match guild {
      Some(guild) if guild != 0 => format!("discord://-/channels/{guild}/{channel}/{message}"),
      _ => format!("discord://-/channels/@me/{channel}/{message}"),
   }
}

async fn guild_of(channel: u64) -> Option<u64> {
   let rows = sql(
      "SELECT k FROM channels WHERE k LIKE ? LIMIT 1".to_owned(),
      vec![format!("%:{}", pad(channel))],
   )
   .await
   .ok()?;
   Some(unpad(cell_text(rows.rows.first()?.first())?.split(':').next()?)).filter(|guild| *guild != 0)
}

async fn replies(id: u64, channel: u64, author: Option<u64>) -> Vec<Reply> {
   let include_pings = enabled(INCLUDE_PINGS);
   let include_author = enabled(INCLUDE_AUTHOR);
   let query = "SELECT CAST(v AS TEXT) FROM messages WHERE substr(k, 1, 20) = ? \
                AND CAST(json_extract(CAST(v AS TEXT), '$.id') AS INTEGER) > ? \
                ORDER BY CAST(json_extract(CAST(v AS TEXT), '$.id') AS INTEGER) ASC LIMIT 10000"
      .to_owned();
   let Ok(rows) = sql(query, vec![pad(channel), id.to_string()]).await else {
      return Vec::new();
   };
   let mut found = Vec::new();
   for row in &rows.rows {
      let Some(text) = cell_text(row.first()) else {
         continue;
      };
      let Some(data) = sunbird::plugin::json::Value::parse(&text) else {
         continue;
      };
      let Some(other) = data.get("id").and_then(|value| value.unsigned()) else {
         continue;
      };
      let referenced = data
         .get("message_reference")
         .and_then(|reference| reference.get("message_id"))
         .and_then(|value| value.unsigned());
      let mut hit = referenced == Some(id);
      if !hit && include_pings
         && let Some(author) = author
      {
         let needle = format!("<@{author}>");
         hit = data
            .get("content")
            .and_then(|value| value.text())
            .is_some_and(|content| content.contains(&needle));
      }
      if !hit && include_author
         && let Some(author) = author
         && let Some(referenced_id) = referenced
      {
         hit = referenced_author(referenced_id, channel).await == Some(author);
      }
      if hit {
         let name = data
            .get("author")
            .and_then(|value| value.get("username"))
            .and_then(|value| value.text())
            .unwrap_or_default();
         let text_content = data.get("content").and_then(|value| value.text()).unwrap_or_default();
         found.push(Reply {
            id: other,
            author: name,
            preview: preview(&text_content),
         });
      }
   }
   found
}

async fn referenced_author(message: u64, channel: u64) -> Option<u64> {
   let rows = sql(
      "SELECT json_extract(CAST(v AS TEXT), '$.author.id') FROM messages WHERE k = ? LIMIT 1".to_owned(),
      vec![format!("{}:{}", pad(channel), pad(message))],
   )
   .await
   .ok()?;
   cell_text(rows.rows.first()?.first())?.parse().ok()
}

struct Open {
   _dialog: Mounted,
   _scroll: Node,
   _list:   Node,
   channel: u64,
   guild:   Option<u64>,
   ids:     Vec<u64>,
}

#[derive(Default)]
struct Held {
   _action: Option<Action>,
   open:    Option<Open>,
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

fn rows(items: &[Reply]) -> Result<Node, String> {
   let list = Node::create(0, &Component::Column(stack(Space::Md, Align::Stretch)))
      .map_err(|err| err.name().to_owned())?;
   if items.is_empty() {
      list.insert(&text("No replies found in the cached messages.", TextStyle::Muted)?, None);
   }
   for (index, item) in items.iter().enumerate() {
      let row = Node::create(0, &Component::Row(stack(Space::Md, Align::Center)))
         .map_err(|err| err.name().to_owned())?;
      let details = Node::create(0, &Component::Column(stack(Space::Xs, Align::Start)))
         .map_err(|err| err.name().to_owned())?;
      details.insert(&text(&item.author, TextStyle::Heading)?, None);
      details.insert(&text(&item.preview, TextStyle::Body)?, None);
      row.insert(&details, None);
      row.insert(&button(FIRST_ROW + u32::try_from(index).unwrap_or(0), "Jump")?, None);
      list.insert(&row, None);
   }
   Ok(list)
}

async fn show(found: Vec<Reply>, channel: u64, guild: Option<u64>) {
   let dialog_root = match Node::create(ROOT, &Component::Column(stack(Space::Md, Align::Stretch))) {
      Ok(node) => node,
      Err(err) => {
         toast(&format!("Couldn't open replies ({})", err.name()));
         return;
      },
   };
   let scroll = match Node::create(
      0,
      &Component::Scroll(Scroll {
         max_height: Some(420),
         columns:    1,
      }),
   ) {
      Ok(node) => node,
      Err(err) => {
         toast(&format!("Couldn't open replies ({})", err.name()));
         return;
      },
   };
   let list = match rows(&found[..found.len().min(SHOW)]) {
      Ok(node) => node,
      Err(err) => {
         toast(&format!("Couldn't open replies ({err})."));
         return;
      },
   };
   scroll.insert(&list, None);
   dialog_root.insert(&scroll, None);
   match open_dialog(
      &Dialog {
         title:    "Replies".to_owned(),
         subtitle: None,
         size:     DialogSize::Medium,
      },
      &dialog_root,
      None,
   ) {
      Ok(dialog) => {
         HELD.with_borrow_mut(|held| {
            held.open = Some(Open {
               _dialog: dialog,
               _scroll: scroll,
               _list:   list,
               channel,
               guild,
               ids: found.iter().map(|item| item.id).collect(),
            })
         });
      },
      Err(err) => toast(&format!("Couldn't open replies ({})", err.name())),
   }
}

fn go(message: u64) {
   let place = HELD.with_borrow(|held| held.open.as_ref().map(|open| (open.guild, open.channel)));
   let Some((guild, channel)) = place else {
      return;
   };
   HELD.with_borrow_mut(|held| held.open = None);
   if open_url(&link(guild, channel, message)).is_err() {
      write(Level::Warn, "could not open the reply link");
      copy(&format!(
         "https://discord.com/channels/{}/{channel}/{message}",
         guild.map_or_else(|| "@me".to_owned(), |guild| guild.to_string())
      ));
      toast("Link copied.");
   }
}

struct FindReply;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [gateway],
   description: "Jump to replies to a message from the message menu",
   version: "0.1.0",
   author: "Kittycord",
)]
impl Plugin for FindReply {
   async fn init() -> Result<(), String> {
      settings::define(&[
         Spec {
            key:         INCLUDE_PINGS.to_owned(),
            title:       "Also find direct mentions".to_owned(),
            description: Some("Also search for messages that mention the author directly.".to_owned()),
            kind:        Kind::Switch(SwitchSpec {
               default: false,
               holds:   None,
            }),
         },
         Spec {
            key:         INCLUDE_AUTHOR.to_owned(),
            title:       "Also find replies to the author".to_owned(),
            description: Some("Also search for messages that reply to the author in general.".to_owned()),
            kind:        Kind::Switch(SwitchSpec {
               default: false,
               holds:   None,
            }),
         },
         Spec {
            key:         HIDE_BUTTON.to_owned(),
            title:       "Hide when there are no replies".to_owned(),
            description: Some("Only show Jump to reply when a reply is cached.".to_owned()),
            kind:        Kind::Switch(SwitchSpec {
               default: true,
               holds:   None,
            }),
         },
      ]);
      let action = add_message_action(JUMP, &MessageAction {
         row:         Choice {
            label:  "Jump to reply".to_owned(),
            icon:   None,
            danger: false,
         },
         priority:    0,
         conditional: true,
         children:    Vec::new(),
      })
      .map_err(|err| err.name())?;
      HELD.with_borrow_mut(|held| held._action = Some(action));
      Ok(())
   }

   fn action_visible(_tag: u32, message: &Message) -> bool {
      if !enabled(HIDE_BUTTON) {
         return true;
      }
      targets(message).is_some()
   }

   async fn message_action(_tag: u32, _child: Option<u32>, message: &Message) {
      let Some((id, channel, author)) = targets(message) else {
         toast("Couldn't identify the message.");
         return;
      };
      let found = replies(id, channel, author).await;
      if found.is_empty() {
         toast("No replies found in the cached messages.");
         return;
      }
      let guild = guild_of(channel).await;
      show(found, channel, guild).await;
   }

   async fn ui_event(tag: u32, event: Event, _place: Place) {
      match event {
         Event::Dismissed if tag == ROOT => HELD.with_borrow_mut(|held| held.open = None),
         Event::Press if tag >= FIRST_ROW => {
            let slot = usize::try_from(tag - FIRST_ROW).unwrap_or(usize::MAX);
            let message = HELD.with_borrow(|held| held.open.as_ref().and_then(|open| open.ids.get(slot).copied()));
            if let Some(message) = message {
               go(message);
            }
         },
         _ => {},
      }
   }
}

#[cfg(test)]
mod tests {
   use super::{
      link,
      preview,
   };

   #[test]
   fn builds_guild_and_dm_links() {
      assert_eq!(link(Some(1), 2, 3), "discord://-/channels/1/2/3");
      assert_eq!(link(None, 2, 3), "discord://-/channels/@me/2/3");
   }

   #[test]
   fn previews_text_and_attachments() {
      assert_eq!(preview("  a\n b "), "a b");
      assert_eq!(preview(" \n"), "Attachment");
   }
}
