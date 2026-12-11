//! The host side of `sunbird:plugin/entities`: typed views into a payload the
//! host parsed once. A view is a path into the shared document, so fields a
//! plugin never names pass through as Discord sent them.

use std::{
   borrow::Cow,
   ops::{
      BitAnd,
      BitOr,
   },
   sync::{
      Arc,
      Mutex,
      PoisonError,
      atomic::{
         AtomicBool,
         Ordering,
      },
   },
};

use serde_json::{
   Map,
   Value as Json,
};
use wasmtime::component::Resource;

use crate::wasm::{
   Guest,
   bindings::sunbird::plugin::entities::{
      self,
      AttachmentFlags,
      EditError,
      MessageFlags,
      StickerFormat,
      StickerItem,
   },
};

/// A payload as the guests see it, parsed once and shared down the chain of
/// handlers.
pub struct Doc {
   pub parsed:  Json,
   pub changed: bool,
}

impl Doc {
   #[must_use]
   pub fn shared(parsed: Json) -> Arc<Mutex<Self>> {
      Arc::new(Mutex::new(Self {
         parsed,
         changed: false,
      }))
   }
}

/// One handler call's hold on a document. Views it handed out stop editing
/// once the call returns.
#[derive(Clone)]
pub struct Lease {
   doc:      Arc<Mutex<Doc>>,
   writable: bool,
   live:     Arc<AtomicBool>,
}

impl Lease {
   pub fn new(doc: &Arc<Mutex<Doc>>, writable: bool) -> Self {
      Self {
         doc: Arc::clone(doc),
         writable,
         live: Arc::new(AtomicBool::new(true)),
      }
   }

   #[must_use]
   pub const fn doc(&self) -> &Arc<Mutex<Doc>> {
      &self.doc
   }

   #[must_use]
   pub const fn writable(&self) -> bool {
      self.writable
   }

   pub fn end(&self) {
      self.live.store(false, Ordering::Release);
   }

   #[must_use]
   pub fn root(&self) -> Entity {
      Entity {
         lease: self.clone(),
         path:  Vec::new(),
      }
   }
}

#[derive(Clone)]
pub enum Step {
   Key(Cow<'static, str>),
   Index(usize),
}

/// Every `entities` and `json` resource: a path into a leased document.
#[derive(Clone)]
pub struct Entity {
   lease: Lease,
   path:  Vec<Step>,
}

fn walk<'json>(mut json: &'json Json, path: &[Step]) -> Option<&'json Json> {
   for step in path {
      json = match step {
         Step::Key(key) => json.get(key.as_ref())?,
         Step::Index(index) => json.get(*index)?,
      };
   }
   Some(json)
}

fn walk_mut<'json>(mut json: &'json mut Json, path: &[Step]) -> Option<&'json mut Json> {
   for step in path {
      json = match step {
         Step::Key(key) => json.get_mut(key.as_ref())?,
         Step::Index(index) => json.get_mut(*index)?,
      };
   }
   Some(json)
}

/// Discord sends ids as strings, and some clients send them as numbers.
#[must_use]
pub fn snowflake(json: &Json) -> Option<u64> {
   match json {
      Json::String(text) => text.parse().ok(),
      Json::Number(number) => number.as_u64(),
      _ => None,
   }
}

impl Entity {
   fn at(&self, path: Vec<Step>) -> Self {
      Self {
         lease: self.lease.clone(),
         path,
      }
   }

   #[must_use]
   pub fn child(&self, step: Step) -> Self {
      let mut path = self.path.clone();
      path.push(step);
      self.at(path)
   }

   /// The child at `step`, when the document has one there.
   #[must_use]
   pub fn existing(&self, step: Step) -> Option<Self> {
      let child = self.child(step);
      child.read(|_| Some(())).map(|()| child)
   }

   pub fn read<R>(&self, read: impl FnOnce(&Json) -> Option<R>) -> Option<R> {
      let doc = self
         .lease
         .doc
         .lock()
         .unwrap_or_else(PoisonError::into_inner);
      read(walk(&doc.parsed, &self.path)?)
   }

   fn string(&self, key: &str) -> Option<String> {
      self.read(|json| json.get(key)?.as_str().map(str::to_owned))
   }

   fn id(&self, key: &str) -> Option<u64> {
      self.read(|json| snowflake(json.get(key)?))
   }

   fn number(&self, key: &str) -> u64 {
      self.read(|json| json.get(key)?.as_u64()).unwrap_or(0)
   }

   /// The object at `key`, when there is one.
   fn object(&self, key: &'static str) -> Option<Self> {
      self
         .read(|json| json.get(key)?.is_object().then_some(()))
         .map(|()| self.child(Step::Key(Cow::Borrowed(key))))
   }

   /// Each object in the array at `key`, followed by `then`.
   fn each(&self, key: &'static str, then: &[Step]) -> Vec<Self> {
      let count = self
         .read(|json| json.get(key)?.as_array().map(Vec::len))
         .unwrap_or(0);
      (0..count)
         .map(|index| {
            let mut path = self.path.clone();
            path.extend([Step::Key(Cow::Borrowed(key)), Step::Index(index)]);
            path.extend_from_slice(then);
            self.at(path)
         })
         .filter(|entity| entity.read(|json| json.is_object().then_some(())).is_some())
         .collect()
   }

   pub fn edit(&self, edit: impl FnOnce(&mut Map<String, Json>)) -> Result<(), EditError> {
      self.edit_value(|json| json.as_object_mut().map(edit))
   }

   /// Edits the value this entity points at. `edit` returning None leaves the
   /// document unchanged and reads as too late, like a vanished path.
   pub fn edit_value<R>(&self, edit: impl FnOnce(&mut Json) -> Option<R>) -> Result<R, EditError> {
      if !self.lease.writable {
         return Err(EditError::ReadOnly);
      }
      let mut doc = self
         .lease
         .doc
         .lock()
         .unwrap_or_else(PoisonError::into_inner);
      // Under the lock, so once a hook's lease ends and its caller holds the
      // document, no late edit from that hook lands in it.
      if !self.lease.live.load(Ordering::Acquire) {
         return Err(EditError::TooLate);
      }
      let edited = walk_mut(&mut doc.parsed, &self.path)
         .and_then(edit)
         .ok_or(EditError::TooLate)?;
      doc.changed = true;
      drop(doc);
      Ok(edited)
   }

   /// The JSON this entity points at.
   #[must_use]
   pub fn to_json(&self) -> Option<String> {
      self.read(|json| Some(json.to_string()))
   }

   /// A writable copy in a document of its own, never too late to edit.
   fn detach(&self) -> Option<Self> {
      let copy = self.read(|json| Some(json.clone()))?;
      Some(Lease::new(&Doc::shared(copy), true).root())
   }

   fn set(&self, key: &str, value: Json) -> Result<(), EditError> {
      self.edit(|object| {
         object.insert(key.to_owned(), value);
      })
   }

   /// The messages a REST body holds: the body itself, each in a list, each
   /// in search results' nested lists (each tab's, for `search/tabs`), or each
   /// in pins' `items`.
   #[must_use]
   pub fn messages(&self) -> Vec<Self> {
      let shape = self.read(|json| {
         Some(match json {
            Json::Array(list) => {
               Shape::List(
                  list
                     .iter()
                     .map(|item| item.as_array().map(Vec::len))
                     .collect(),
               )
            },
            Json::Object(object) if object.get("messages").is_some_and(Json::is_array) => {
               Shape::Search(object["messages"].as_array().map_or_else(Vec::new, |list| {
                  list
                     .iter()
                     .map(|item| item.as_array().map(Vec::len))
                     .collect()
               }))
            },
            Json::Object(object) if object.get("items").is_some_and(Json::is_array) => Shape::Pins,
            Json::Object(object) if object.get("tabs").is_some_and(Json::is_object) => {
               Shape::Tabs(
                  object["tabs"]
                     .as_object()
                     .into_iter()
                     .flatten()
                     .map(|(name, tab)| {
                        let inner = tab
                           .get("messages")
                           .and_then(Json::as_array)
                           .map_or_else(Vec::new, |list| {
                              list.iter().map(|item| item.as_array().map(Vec::len)).collect()
                           });
                        (name.clone(), inner)
                     })
                     .collect(),
               )
            },
            Json::Object(_) => Shape::One,
            _ => Shape::None,
         })
      });

      let nested = |base: &[Step], inner: Vec<Option<usize>>| {
         inner
            .into_iter()
            .enumerate()
            .flat_map(|(index, inner)| {
               let mut path = self.path.clone();
               path.extend_from_slice(base);
               path.push(Step::Index(index));
               match inner {
                  Some(count) => {
                     (0..count)
                        .map(|at| {
                           let mut deeper = path.clone();
                           deeper.push(Step::Index(at));
                           self.at(deeper)
                        })
                        .collect::<Vec<_>>()
                  },
                  None => vec![self.at(path)],
               }
            })
            .collect::<Vec<_>>()
      };

      match shape {
         Some(Shape::List(inner)) => nested(&[], inner),
         Some(Shape::Search(inner)) => nested(&[Step::Key(Cow::Borrowed("messages"))], inner),
         Some(Shape::Pins) => self.each("items", &[Step::Key(Cow::Borrowed("message"))]),
         Some(Shape::Tabs(tabs)) => {
            tabs
               .into_iter()
               .flat_map(|(name, inner)| {
                  nested(
                     &[
                        Step::Key(Cow::Borrowed("tabs")),
                        Step::Key(Cow::Owned(name)),
                        Step::Key(Cow::Borrowed("messages")),
                     ],
                     inner,
                  )
               })
               .collect()
         },
         Some(Shape::One) => vec![self.at(self.path.clone())],
         Some(Shape::None) | None => Vec::new(),
      }
      .into_iter()
      .filter(|entity| entity.read(|json| json.is_object().then_some(())).is_some())
      .collect()
   }
}

enum Shape {
   /// A list, with each item's length when the item is itself a list.
   List(Vec<Option<usize>>),
   Search(Vec<Option<usize>>),
   Pins,
   /// `search/tabs`: each tab's name and its `messages` like [`Shape::Search`].
   Tabs(Vec<(String, Vec<Option<usize>>)>),
   One,
   None,
}

impl Guest {
   fn entity(&self, entity: &Resource<Entity>) -> Option<&Entity> {
      self.table.get(entity).ok()
   }

   /// Hands `entities` to the guest, dropping any the table refuses.
   pub fn give(&mut self, entities: Vec<Entity>) -> Vec<Resource<Entity>> {
      entities
         .into_iter()
         .filter_map(|entity| self.table.push(entity).ok())
         .collect()
   }

   pub fn give_one(&mut self, entity: Option<Entity>) -> Option<Resource<Entity>> {
      self.table.push(entity?).ok()
   }

   fn with_entity<R>(
      &self,
      entity: &Resource<Entity>,
      read: impl FnOnce(&Entity) -> R,
   ) -> Option<R> {
      self.entity(entity).map(read)
   }

   fn edit_entity(
      &self,
      entity: &Resource<Entity>,
      edit: impl FnOnce(&Entity) -> Result<(), EditError>,
   ) -> Result<(), EditError> {
      self.entity(entity).map_or(Err(EditError::TooLate), edit)
   }

   fn drop_entity(&mut self, entity: Resource<Entity>) -> wasmtime::Result<()> {
      self.table.delete(entity)?;
      Ok(())
   }
}

impl entities::Host for Guest {}

impl entities::HostUser for Guest {
   fn id(&mut self, user: Resource<Entity>) -> Option<u64> {
      self.with_entity(&user, |user| user.id("id")).flatten()
   }

   fn username(&mut self, user: Resource<Entity>) -> Option<String> {
      self
         .with_entity(&user, |user| user.string("username"))
         .flatten()
   }

   fn bot(&mut self, user: Resource<Entity>) -> bool {
      self
         .with_entity(&user, |user| user.read(|json| json.get("bot")?.as_bool()))
         .flatten()
         .unwrap_or(false)
   }

   fn drop(&mut self, user: Resource<Entity>) -> wasmtime::Result<()> {
      self.drop_entity(user)
   }
}

impl entities::HostChannel for Guest {
   fn id(&mut self, channel: Resource<Entity>) -> Option<u64> {
      self
         .with_entity(&channel, |channel| channel.id("id"))
         .flatten()
   }

   fn nsfw(&mut self, channel: Resource<Entity>) -> bool {
      self
         .with_entity(&channel, |channel| {
            channel.read(|json| json.get("nsfw")?.as_bool())
         })
         .flatten()
         .unwrap_or(false)
   }

   fn drop(&mut self, channel: Resource<Entity>) -> wasmtime::Result<()> {
      self.drop_entity(channel)
   }
}

impl entities::HostMedia for Guest {
   fn url(&mut self, media: Resource<Entity>) -> Option<String> {
      self
         .with_entity(&media, |media| media.string("url"))
         .flatten()
   }

   fn proxy_url(&mut self, media: Resource<Entity>) -> Option<String> {
      self
         .with_entity(&media, |media| media.string("proxy_url"))
         .flatten()
   }

   fn drop(&mut self, media: Resource<Entity>) -> wasmtime::Result<()> {
      self.drop_entity(media)
   }
}

impl entities::HostEmbed for Guest {
   fn kind(&mut self, embed: Resource<Entity>) -> Option<String> {
      self
         .with_entity(&embed, |embed| embed.string("type"))
         .flatten()
   }

   fn url(&mut self, embed: Resource<Entity>) -> Option<String> {
      self
         .with_entity(&embed, |embed| embed.string("url"))
         .flatten()
   }

   fn title(&mut self, embed: Resource<Entity>) -> Option<String> {
      self
         .with_entity(&embed, |embed| embed.string("title"))
         .flatten()
   }

   fn set_title(&mut self, embed: Resource<Entity>, title: String) -> Result<(), EditError> {
      self.edit_entity(&embed, |embed| embed.set("title", Json::String(title)))
   }

   fn image(&mut self, embed: Resource<Entity>) -> Option<Resource<Entity>> {
      let image = self
         .with_entity(&embed, |embed| embed.object("image"))
         .flatten();
      self.give_one(image)
   }

   fn video(&mut self, embed: Resource<Entity>) -> Option<Resource<Entity>> {
      let video = self
         .with_entity(&embed, |embed| embed.object("video"))
         .flatten();
      self.give_one(video)
   }

   fn thumbnail(&mut self, embed: Resource<Entity>) -> Option<Resource<Entity>> {
      let thumbnail = self
         .with_entity(&embed, |embed| embed.object("thumbnail"))
         .flatten();
      self.give_one(thumbnail)
   }

   fn set_thumbnail(&mut self, embed: Resource<Entity>, url: String) -> Result<bool, EditError> {
      let Some(thumbnail) = self
         .with_entity(&embed, |embed| embed.object("thumbnail"))
         .flatten()
      else {
         return Ok(false);
      };
      thumbnail.edit(|object| {
         object.insert("url".to_owned(), Json::String(url.clone()));
         object.insert("proxy_url".to_owned(), Json::String(url));
      })?;
      Ok(true)
   }

   fn drop(&mut self, embed: Resource<Entity>) -> wasmtime::Result<()> {
      self.drop_entity(embed)
   }
}

const MESSAGE_BITS: [(MessageFlags, u64); 19] = [
   (MessageFlags::CROSSPOSTED, 1 << 0),
   (MessageFlags::IS_CROSSPOST, 1 << 1),
   (MessageFlags::SUPPRESS_EMBEDS, 1 << 2),
   (MessageFlags::SOURCE_MESSAGE_DELETED, 1 << 3),
   (MessageFlags::URGENT, 1 << 4),
   (MessageFlags::HAS_THREAD, 1 << 5),
   (MessageFlags::EPHEMERAL, 1 << 6),
   (MessageFlags::LOADING, 1 << 7),
   (MessageFlags::FAILED_TO_MENTION_SOME_ROLES_IN_THREAD, 1 << 8),
   (MessageFlags::GUILD_FEED_HIDDEN, 1 << 9),
   (MessageFlags::SHOULD_SHOW_LINK_NOT_DISCORD_WARNING, 1 << 10),
   (MessageFlags::SUPPRESS_NOTIFICATIONS, 1 << 12),
   (MessageFlags::IS_VOICE_MESSAGE, 1 << 13),
   (MessageFlags::HAS_SNAPSHOT, 1 << 14),
   (MessageFlags::IS_COMPONENTS_V2, 1 << 15),
   (MessageFlags::SENT_BY_SOCIAL_LAYER_INTEGRATION, 1 << 16),
   (MessageFlags::HIDDEN_SUSPENDED_USER, 1 << 17),
   (MessageFlags::IS_FIRST_BOOSTER, 1 << 18),
   (MessageFlags::IS_GUILD_OFFICIAL, 1 << 19),
];

const ATTACHMENT_BITS: [(AttachmentFlags, u64); 8] = [
   (AttachmentFlags::IS_CLIP, 1 << 0),
   (AttachmentFlags::IS_THUMBNAIL, 1 << 1),
   (AttachmentFlags::IS_REMIX, 1 << 2),
   (AttachmentFlags::IS_SPOILER, 1 << 3),
   (AttachmentFlags::CONTAINS_EXPLICIT_MEDIA, 1 << 4),
   (AttachmentFlags::IS_ANIMATED, 1 << 5),
   (AttachmentFlags::CONTAINS_GORE_CONTENT, 1 << 6),
   (AttachmentFlags::CONTAINS_SELF_HARM_CONTENT, 1 << 7),
];

fn decode_flags<F: Copy + BitOr<Output = F>>(raw: u64, none: F, bits: &[(F, u64)]) -> F {
   bits
      .iter()
      .filter(|(_, bit)| raw & bit != 0)
      .fold(none, |flags, &(flag, _)| flags | flag)
}

/// `raw` with the named bits replaced by `flags`, keeping bits without a name.
fn encode_flags<F: Copy + PartialEq + BitAnd<Output = F>>(
   flags: F,
   raw: u64,
   none: F,
   bits: &[(F, u64)],
) -> u64 {
   let named = bits.iter().fold(0, |mask, (_, bit)| mask | bit);
   bits
      .iter()
      .filter(|&&(flag, _)| flags & flag != none)
      .fold(raw & !named, |raw, (_, bit)| raw | bit)
}

impl entities::HostAttachment for Guest {
   fn id(&mut self, attachment: Resource<Entity>) -> Option<u64> {
      self
         .with_entity(&attachment, |attachment| attachment.id("id"))
         .flatten()
   }

   fn filename(&mut self, attachment: Resource<Entity>) -> Option<String> {
      self
         .with_entity(&attachment, |attachment| attachment.string("filename"))
         .flatten()
   }

   fn set_filename(&mut self, attachment: Resource<Entity>, name: String) -> Result<(), EditError> {
      self.edit_entity(&attachment, |attachment| {
         attachment.set("filename", Json::String(name))
      })
   }

   fn uploaded_filename(&mut self, attachment: Resource<Entity>) -> Option<String> {
      self
         .with_entity(&attachment, |attachment| {
            attachment.string("uploaded_filename")
         })
         .flatten()
   }

   fn title(&mut self, attachment: Resource<Entity>) -> Option<String> {
      self
         .with_entity(&attachment, |attachment| attachment.string("title"))
         .flatten()
   }

   fn clear_title(&mut self, attachment: Resource<Entity>) -> Result<(), EditError> {
      self.edit_entity(&attachment, |attachment| {
         attachment.edit(|object| {
            object.remove("title");
         })
      })
   }

   fn content_type(&mut self, attachment: Resource<Entity>) -> Option<String> {
      self
         .with_entity(&attachment, |attachment| attachment.string("content_type"))
         .flatten()
   }

   fn url(&mut self, attachment: Resource<Entity>) -> Option<String> {
      self
         .with_entity(&attachment, |attachment| attachment.string("url"))
         .flatten()
   }

   fn proxy_url(&mut self, attachment: Resource<Entity>) -> Option<String> {
      self
         .with_entity(&attachment, |attachment| attachment.string("proxy_url"))
         .flatten()
   }

   fn flags(&mut self, attachment: Resource<Entity>) -> AttachmentFlags {
      let raw = self
         .with_entity(&attachment, |attachment| attachment.number("flags"))
         .unwrap_or(0);
      decode_flags(raw, AttachmentFlags::empty(), &ATTACHMENT_BITS)
   }

   fn set_flags(
      &mut self,
      attachment: Resource<Entity>,
      value: AttachmentFlags,
   ) -> Result<(), EditError> {
      self.edit_entity(&attachment, |attachment| {
         let raw = encode_flags(
            value,
            attachment.number("flags"),
            AttachmentFlags::empty(),
            &ATTACHMENT_BITS,
         );
         attachment.set("flags", Json::from(raw))
      })
   }

   fn drop(&mut self, attachment: Resource<Entity>) -> wasmtime::Result<()> {
      self.drop_entity(attachment)
   }
}

impl entities::HostMessage for Guest {
   fn id(&mut self, message: Resource<Entity>) -> Option<u64> {
      self
         .with_entity(&message, |message| message.id("id"))
         .flatten()
   }

   fn channel(&mut self, message: Resource<Entity>) -> Option<u64> {
      self
         .with_entity(&message, |message| message.id("channel_id"))
         .flatten()
   }

   fn guild(&mut self, message: Resource<Entity>) -> Option<u64> {
      self
         .with_entity(&message, |message| message.id("guild_id"))
         .flatten()
   }

   fn author(&mut self, message: Resource<Entity>) -> Option<Resource<Entity>> {
      let author = self
         .with_entity(&message, |message| message.object("author"))
         .flatten();
      self.give_one(author)
   }

   fn content(&mut self, message: Resource<Entity>) -> Option<String> {
      self
         .with_entity(&message, |message| message.string("content"))
         .flatten()
   }

   fn set_content(&mut self, message: Resource<Entity>, text: String) -> Result<(), EditError> {
      self.edit_entity(&message, |message| {
         message.set("content", Json::String(text))
      })
   }

   fn flags(&mut self, message: Resource<Entity>) -> MessageFlags {
      let raw = self
         .with_entity(&message, |message| message.number("flags"))
         .unwrap_or(0);
      decode_flags(raw, MessageFlags::empty(), &MESSAGE_BITS)
   }

   fn encode_flags(&mut self, message: Resource<Entity>, value: MessageFlags) -> u64 {
      let raw = self
         .with_entity(&message, |message| message.number("flags"))
         .unwrap_or(0);
      encode_flags(value, raw, MessageFlags::empty(), &MESSAGE_BITS)
   }

   fn set_flags(
      &mut self,
      message: Resource<Entity>,
      value: MessageFlags,
   ) -> Result<(), EditError> {
      self.edit_entity(&message, |message| {
         let raw = encode_flags(
            value,
            message.number("flags"),
            MessageFlags::empty(),
            &MESSAGE_BITS,
         );
         message.set("flags", Json::from(raw))
      })
   }

   fn nonce(&mut self, message: Resource<Entity>) -> Option<String> {
      self
         .with_entity(&message, |message| {
            message.read(|json| {
               match json.get("nonce")? {
                  Json::String(text) => Some(text.clone()),
                  Json::Number(number) => Some(number.to_string()),
                  _ => None,
               }
            })
         })
         .flatten()
   }

   fn embeds(&mut self, message: Resource<Entity>) -> Vec<Resource<Entity>> {
      let embeds = self
         .with_entity(&message, |message| message.each("embeds", &[]))
         .unwrap_or_default();
      self.give(embeds)
   }

   fn remove_embeds(
      &mut self,
      message: Resource<Entity>,
      indices: Vec<u32>,
   ) -> Result<(), EditError> {
      self.edit_entity(&message, |message| {
         message.edit(|object| {
            if let Some(Json::Array(embeds)) = object.get_mut("embeds") {
               let mut index = 0;
               embeds.retain(|_| {
                  let kept = !indices.iter().any(|&drop| drop as usize == index);
                  index += 1;
                  kept
               });
            }
         })
      })
   }

   fn sticker_items(&mut self, message: Resource<Entity>) -> Vec<StickerItem> {
      self
         .with_entity(&message, |message| {
            message.read(|json| {
               json
                  .get("sticker_items")?
                  .as_array()
                  .map(|items| items.iter().filter_map(sticker_item).collect())
            })
         })
         .flatten()
         .unwrap_or_default()
   }

   fn set_sticker_items(
      &mut self,
      message: Resource<Entity>,
      items: Vec<StickerItem>,
   ) -> Result<(), EditError> {
      #[derive(serde::Serialize)]
      struct Item {
         id:          String,
         name:        String,
         format_type: u8,
      }

      let items = items
         .into_iter()
         .map(|item| {
            let format_type = match item.format {
               StickerFormat::Png => 1,
               StickerFormat::Apng => 2,
               StickerFormat::Lottie => 3,
               StickerFormat::Gif => 4,
            };
            Item {
               id: item.id.to_string(),
               name: item.name,
               format_type,
            }
         })
         .collect::<Vec<_>>();
      let items = serde_json::to_value(items).unwrap_or(Json::Null);
      self.edit_entity(&message, |message| message.set("sticker_items", items))
   }

   fn attachments(&mut self, message: Resource<Entity>) -> Vec<Resource<Entity>> {
      let attachments = self
         .with_entity(&message, |message| message.each("attachments", &[]))
         .unwrap_or_default();
      self.give(attachments)
   }

   fn referenced(&mut self, message: Resource<Entity>) -> Option<Resource<Entity>> {
      let referenced = self
         .with_entity(&message, |message| message.object("referenced_message"))
         .flatten();
      self.give_one(referenced)
   }

   fn snapshots(&mut self, message: Resource<Entity>) -> Vec<Resource<Entity>> {
      let snapshots = self
         .with_entity(&message, |message| {
            message.each("message_snapshots", &[Step::Key(Cow::Borrowed("message"))])
         })
         .unwrap_or_default();
      self.give(snapshots)
   }

   fn reply_to(&mut self, message: Resource<Entity>) -> Option<u64> {
      self
         .with_entity(&message, |message| {
            message.read(|json| snowflake(json.get("message_reference")?.get("message_id")?))
         })
         .flatten()
   }

   fn reply_ping(&mut self, message: Resource<Entity>) -> bool {
      self
         .with_entity(&message, |message| {
            message.read(|json| json.get("allowed_mentions")?.get("replied_user")?.as_bool())
         })
         .flatten()
         .unwrap_or(true)
   }

   fn set_reply_ping(&mut self, message: Resource<Entity>, ping: bool) -> Result<(), EditError> {
      self.edit_entity(&message, |message| {
         message.edit(|object| {
            let mentions = object
               .entry("allowed_mentions")
               .or_insert_with(|| Json::Object(Map::new()));
            if !mentions.is_object() {
               *mentions = Json::Object(Map::new());
            }
            if let Some(mentions) = mentions.as_object_mut() {
               mentions.insert("replied_user".to_owned(), Json::Bool(ping));
            }
         })
      })
   }

   fn detach(&mut self, message: Resource<Entity>) -> Result<Resource<Entity>, EditError> {
      let copy = self
         .with_entity(&message, Entity::detach)
         .flatten()
         .ok_or(EditError::TooLate)?;
      self.table.push(copy).map_err(|_| EditError::TooLate)
   }

   fn json(&mut self, message: Resource<Entity>) -> wasmtime::Result<Resource<Entity>> {
      let view = self.table.get(&message)?.clone();
      Ok(self.table.push(view)?)
   }

   fn drop(&mut self, message: Resource<Entity>) -> wasmtime::Result<()> {
      self.drop_entity(message)
   }
}

/// A request or response body, with its bytes for shapes the views miss.
pub struct Body {
   pub root:  Entity,
   /// Shared with the hooks before and after this one.
   pub bytes: Arc<Vec<u8>>,
   /// Whether `bytes` parsed as JSON.
   pub json:  bool,
}

impl entities::HostBody for Guest {
   fn messages(&mut self, body: Resource<Body>) -> Vec<Resource<Entity>> {
      let messages = self
         .table
         .get(&body)
         .map_or_else(|_| Vec::new(), |body| body.root.messages());
      self.give(messages)
   }

   fn uploads(&mut self, body: Resource<Body>) -> Vec<Resource<Entity>> {
      let uploads = self
         .table
         .get(&body)
         .map_or_else(|_| Vec::new(), |body| body.root.each("files", &[]));
      self.give(uploads)
   }

   fn text(&mut self, body: Resource<Body>) -> Option<String> {
      let body = self.table.get(&body).ok()?;
      std::str::from_utf8(&body.bytes).ok().map(str::to_owned)
   }

   fn json(&mut self, body: Resource<Body>) -> Option<Resource<Entity>> {
      let body = self.table.get(&body).ok()?;
      let root = body.json.then(|| body.root.clone());
      self.give_one(root)
   }

   fn drop(&mut self, body: Resource<Body>) -> wasmtime::Result<()> {
      self.table.delete(body)?;
      Ok(())
   }
}

/// The channels a gateway event carries, by its dispatch name.
#[must_use]
pub fn channels(root: &Entity, name: &str) -> Vec<Entity> {
   match name {
      "READY" => {
         let guilds = root
            .read(|json| json.get("guilds")?.as_array().map(Vec::len))
            .unwrap_or(0);
         (0..guilds)
            .flat_map(|index| {
               root
                  .child(Step::Key(Cow::Borrowed("guilds")))
                  .child(Step::Index(index))
                  .each("channels", &[])
            })
            .chain(root.each("private_channels", &[]))
            .collect()
      },
      "GUILD_CREATE" => root.each("channels", &[]),
      "CHANNEL_CREATE" | "CHANNEL_UPDATE" | "THREAD_CREATE" | "THREAD_UPDATE" => {
         vec![root.at(root.path.clone())]
      },
      _ => Vec::new(),
   }
}

/// A `sticker_items` entry, whose id Discord sends as a string.
fn sticker_item(item: &Json) -> Option<StickerItem> {
   let format = match item.get("format_type")?.as_u64()? {
      1 => StickerFormat::Png,
      2 => StickerFormat::Apng,
      3 => StickerFormat::Lottie,
      4 => StickerFormat::Gif,
      _ => return None,
   };
   Some(StickerItem {
      id: item.get("id")?.as_str()?.parse().ok()?,
      name: item.get("name")?.as_str()?.to_owned(),
      format,
   })
}
