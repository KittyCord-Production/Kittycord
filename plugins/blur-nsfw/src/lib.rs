use std::{
   cell::RefCell,
   collections::HashSet,
};

use exports::sunbird::plugin::rewrite_handler;
use sunbird::plugin::{
   discord::{
      Interceptor,
      Method,
      Request,
      Route,
   },
   discord_write::intercept_responses,
   entities::{
      Attachment,
      AttachmentFlags,
      Body,
      Embed,
      Message,
   },
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   host::current_user,
   log::{
      Level,
      write,
   },
   rewrite::intercept,
   stores::sql,
};
use sunbird_sdk::{
   Api,
   Event,
};

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "blurImages",
      title = "Blur images",
      description = "Conceal images and image link previews in NSFW channels until revealed",
      default = true
   )]
   blur_images:         bool,
   #[setting(
      key = "blurVideos",
      title = "Blur videos",
      description = "Conceal videos and video link previews in NSFW channels until revealed",
      default = true
   )]
   blur_videos:         bool,
   #[setting(
      key = "blurGifs",
      title = "Blur GIFs",
      description = "Conceal GIF files and GIF embeds in NSFW channels until revealed",
      default = true
   )]
   blur_gifs:           bool,
   #[setting(
      key = "ignoreOwnMessages",
      title = "Ignore your own messages",
      description = "Do not conceal media sent by your own account",
      default = false
   )]
   ignore_own_messages: bool,
}

#[derive(Clone, Copy, sunbird_sdk::Tag)]
enum Hook {
   MessageCreate,
   MessageUpdate,
   Ready,
   GuildCreate,
   ChannelCreate,
   ChannelUpdate,
   ChannelMessagesGet,
   ChannelMessagesPost,
   ChannelPinsGet,
   Search,
   MessagePatch,
}

thread_local! {
   static STATE: RefCell<State> = RefCell::new(State::new());
   static HOOKS: RefCell<Vec<Subscription>> = const { RefCell::new(Vec::new()) };
   static RESPONSES: RefCell<Vec<Interceptor>> = const { RefCell::new(Vec::new()) };
}

struct State {
   nsfw:    HashSet<u64>,
   self_id: Option<u64>,
}

impl State {
   fn new() -> State {
      State {
         nsfw:    HashSet::new(),
         self_id: None,
      }
   }

   fn record(&mut self, channel: &sunbird::plugin::entities::Channel) {
      let Some(id) = channel.id() else {
         return;
      };
      if channel.nsfw() {
         self.nsfw.insert(id);
      } else {
         self.nsfw.remove(&id);
      }
   }
}

fn ext_after_dot(url: &str, exts: &[&str]) -> bool {
   let lower = url.to_ascii_lowercase();
   let Some(dot) = lower.rfind('.') else {
      return false;
   };
   let rest = &lower[dot + 1..];
   for ext in exts {
      if rest == *ext {
         return true;
      }
      if let Some(after) = rest.strip_prefix(ext)
         && (after.is_empty() || after.starts_with('?') || after.starts_with('#'))
      {
         return true;
      }
   }
   false
}

fn media_urls(media: &sunbird::plugin::entities::Media) -> Vec<String> {
   let mut out = Vec::new();
   if let Some(url) = media.url()
      && !url.is_empty()
   {
      out.push(url);
   }
   if let Some(url) = media.proxy_url()
      && !url.is_empty()
   {
      out.push(url);
   }
   out
}

fn is_gif_urls(urls: &[String]) -> bool {
   urls.iter().any(|url| {
      let lower = url.to_ascii_lowercase();
      ext_after_dot(url, &["gif", "gifv"])
         || lower.contains("tenor.com/")
         || lower.contains("giphy.com/")
         || lower.contains("klipy.com/")
   })
}

fn attachment_urls(attachment: &Attachment) -> Vec<String> {
   let mut out = Vec::new();
   if let Some(url) = attachment.url()
      && !url.is_empty()
   {
      out.push(url);
   }
   if let Some(url) = attachment.proxy_url()
      && !url.is_empty()
   {
      out.push(url);
   }
   if let Some(filename) = attachment.filename()
      && !filename.is_empty()
   {
      out.push(filename);
   }
   out
}

fn is_gif_attachment(attachment: &Attachment) -> bool {
   if attachment
      .content_type()
      .is_some_and(|content_type| content_type.eq_ignore_ascii_case("image/gif"))
   {
      return true;
   }
   is_gif_urls(&attachment_urls(attachment))
}

fn is_gif_embed(embed: &Embed) -> bool {
   if embed
      .kind()
      .is_some_and(|kind| kind.eq_ignore_ascii_case("gif") || kind.eq_ignore_ascii_case("gifv"))
   {
      return true;
   }
   let mut urls = Vec::new();
   if let Some(url) = embed.url()
      && !url.is_empty()
   {
      urls.push(url);
   }
   for media in [embed.image(), embed.video(), embed.thumbnail()]
      .into_iter()
      .flatten()
   {
      urls.extend(media_urls(&media));
   }
   is_gif_urls(&urls)
}

fn is_kind(attachment: &Attachment, kind: &str) -> bool {
   attachment.content_type().is_some_and(|content_type| {
      content_type
         .to_ascii_lowercase()
         .starts_with(&format!("{kind}/"))
   })
}

fn spoiler_attachment(attachment: &Attachment) -> bool {
   let flags = attachment.flags();
   if flags.contains(AttachmentFlags::IS_SPOILER) {
      return false;
   }
   attachment.set_flags(flags | AttachmentFlags::IS_SPOILER).is_ok()
}

fn spoiler_link(message: &Message, url: &str) -> bool {
   let Some(content) = message.content() else {
      return false;
   };
   if url.is_empty() || !content.contains(url) || content.contains(&format!("|| {url} ||")) {
      return false;
   }
   let new = content
      .split(url)
      .collect::<Vec<_>>()
      .join(&format!("|| {url} ||"));
   message.set_content(&new).is_ok()
}

fn conceal(message: &Message) -> bool {
   if Options::load().ignore_own_messages {
      let self_id = STATE.with_borrow(|state| state.self_id);
      if let Some(self_id) = self_id
         && let Some(author) = message.author()
         && author.id() == Some(self_id)
      {
         return false;
      }
   }
   let mut changed = false;
   for attachment in message.attachments() {
      let options = Options::load();
      let hide = if is_gif_attachment(&attachment) {
         options.blur_gifs
      } else {
         (options.blur_images && is_kind(&attachment, "image"))
            || (options.blur_videos && is_kind(&attachment, "video"))
      };
      if hide && spoiler_attachment(&attachment) {
         changed = true;
      }
   }
   let mut embed_links = Vec::new();
   for embed in message.embeds() {
      let video = embed
         .video()
         .is_some_and(|media| !media_urls(&media).is_empty());
      let image = [embed.image(), embed.thumbnail()]
         .into_iter()
         .flatten()
         .any(|media| !media_urls(&media).is_empty());
      let embed_url = embed.url().unwrap_or_default();
      let options = Options::load();
      let hide = if is_gif_embed(&embed) {
         options.blur_gifs
      } else {
         (options.blur_videos
            && (embed.kind().is_some_and(|kind| kind == "video")
               || video
               || ext_after_dot(&embed_url, &["mp4", "mov", "webm", "mkv", "m4v", "avi"])))
            || (options.blur_images && image)
      };
      if hide {
         embed_links.push(embed_url);
      }
   }
   for embed_url in embed_links {
      if spoiler_link(message, &embed_url) {
         changed = true;
      }
   }
   for snapshot in message.snapshots() {
      if conceal(&snapshot) {
         changed = true;
      }
   }
   changed
}

fn apply(message: &Message) -> bool {
   let Some(channel) = message.channel() else {
      return false;
   };
   if !STATE.with_borrow(|state| state.nsfw.contains(&channel)) {
      return false;
   }
   let replied = message
      .referenced()
      .is_some_and(|referenced| conceal(&referenced));
   conceal(message) || replied
}

fn cache_ids(rows: &sunbird::plugin::stores::Rows) -> Vec<u64> {
   let Some(column) = rows.columns.iter().position(|name| name == "k") else {
      return Vec::new();
   };
   let mut out = Vec::new();
   for row in &rows.rows {
      let Some(cell) = row.get(column) else {
         continue;
      };
      let text = match cell {
         sunbird::plugin::stores::Cell::Text(text) => Some(text.clone()),
         sunbird::plugin::stores::Cell::Blob(bytes) => String::from_utf8(bytes.clone()).ok(),
         sunbird::plugin::stores::Cell::Integer(id) => Some(id.to_string()),
         _ => None,
      };
      // Store keys are `guild:channel`, each id zero-padded to 20 digits.
      if let Some(text) = text
         && let Some(channel) = text.rsplit(':').next()
         && let Ok(id) = channel.parse::<u64>()
      {
         out.push(id);
      }
   }
   out
}

struct BlurNsfw;

#[sunbird_sdk::plugin(
      grants: [rewrite, discord_write],
   description: "Blurs images, videos, and GIFs in NSFW channels until clicked",
   version: "0.3.1",
   author: "toxin.zero",
   tags: Hook,
   settings: Options,
)]
impl Plugin for BlurNsfw {
   async fn init() -> Result<(), String> {
      STATE.with_borrow_mut(|state| {
         state.self_id = current_user();
      });

      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      let mut hooks = vec![
         intercept(Hook::MessageCreate.into(), Event::MessageCreate.name(), all)?,
         intercept(Hook::MessageUpdate.into(), Event::MessageUpdate.name(), all)?,
         subscribe(Hook::GuildCreate.into(), Event::GuildCreate.name(), all)?,
         subscribe(Hook::ChannelCreate.into(), Event::ChannelCreate.name(), all)?,
         subscribe(Hook::ChannelUpdate.into(), Event::ChannelUpdate.name(), all)?,
      ];
      // Mobile Phoenix never passes READY through the gateway, and the
      // channel cache read below covers it there.
      hooks.extend(subscribe(Hook::Ready.into(), Event::Ready.name(), all).ok());
      HOOKS.set(hooks);

      let responses = vec![
         intercept_responses(Hook::ChannelMessagesGet.into(), &Route {
            method:   Some(Method::Get),
            endpoint: Api::Messages.into(),
         }),
         intercept_responses(Hook::ChannelMessagesPost.into(), &Route {
            method:   Some(Method::Post),
            endpoint: Api::Messages.into(),
         }),
         intercept_responses(Hook::ChannelPinsGet.into(), &Route {
            method:   Some(Method::Get),
            endpoint: Api::Pins.into(),
         }),
         intercept_responses(Hook::Search.into(), &Route {
            method:   None,
            endpoint: Api::Search.into(),
         }),
         intercept_responses(Hook::MessagePatch.into(), &Route {
            method:   Some(Method::Patch),
            endpoint: Api::Message.into(),
         }),
      ];

      RESPONSES.set(responses);

      // The channel cache is read once at startup; the hooks read the set
      // synchronously.
      match sql(
         "SELECT k FROM channels WHERE json_extract(CAST(v AS TEXT), '$.nsfw') = 1".to_owned(),
         Vec::new(),
      )
      .await
      {
         Ok(rows) => {
            for id in cache_ids(&rows) {
               STATE.with_borrow_mut(|state| {
                  state.nsfw.insert(id);
               });
            }
         },
         Err(err) => write(Level::Warn, &format!("reading the channel cache: {err}")),
      }
      Ok(())
   }

   fn rewrite(_tag: Hook, payload: &Payload) -> rewrite_handler::Verdict {
      let Some(message) = payload.message() else {
         return rewrite_handler::Verdict::Keep;
      };
      apply(&message);
      rewrite_handler::Verdict::Keep
   }

   async fn gateway_event(tag: Hook, payload: &Payload) {
      match tag {
         Hook::Ready | Hook::GuildCreate | Hook::ChannelCreate | Hook::ChannelUpdate => {
            for channel in payload.channels() {
               STATE.with_borrow_mut(|state| state.record(&channel));
            }
         },
         _ => {},
      }
   }

   async fn discord_rewrite_response(
      _tag: Hook,
      _request: Request,
      status: u16,
      body: &Body,
   ) -> Option<sunbird::plugin::discord::Response> {
      if !(200..300).contains(&status) {
         return None;
      }
      for message in body.messages() {
         apply(&message);
      }
      None
   }
}
