use std::{
   cell::RefCell,
   collections::HashMap,
};

use sunbird::plugin::{
   discord::{
      Method,
      Request as DiscordRequest,
      Response,
      Route,
   },
   discord_write::intercept_responses,
   entities::{
      Body,
      Embed,
      Message,
   },
   gateway::{
      Filter,
      Payload,
      Subscription,
   },
   http::{
      Method as HttpMethod,
      Request as HttpRequest,
   },
   log::{
      Level,
      write,
   },
   rewrite::enqueue_update,
};
use sunbird_sdk::{
   Api,
   Event,
};

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "titles",
      title = "Replace titles",
      description = "Use crowdsourced titles from DeArrow",
      default = true
   )]
   titles:     bool,
   #[setting(
      key = "thumbnails",
      title = "Replace thumbnails",
      description = "Use crowdsourced thumbnails from DeArrow",
      default = true
   )]
   thumbnails: bool,
}

#[derive(sunbird_sdk::FromJson)]
struct Branding {
   #[json(default)]
   titles:     Vec<CrowdTitle>,
   #[json(default)]
   thumbnails: Vec<CrowdThumbnail>,
}

#[derive(sunbird_sdk::FromJson)]
struct CrowdTitle {
   title:    String,
   original: bool,
   votes:    i64,
   locked:   bool,
}

impl CrowdTitle {
   fn trusted(&self) -> bool {
      !self.original && (self.votes >= 0 || self.locked)
   }
}

#[derive(sunbird_sdk::FromJson)]
struct CrowdThumbnail {
   /// Seconds into the video, fractional.
   timestamp: Option<f64>,
   original:  bool,
   votes:     i64,
   locked:    bool,
}

impl CrowdThumbnail {
   fn trusted(&self) -> bool {
      !self.original && (self.votes >= 0 || self.locked)
   }

   fn url(&self, video_id: &VideoId) -> Option<String> {
      let timestamp = self.timestamp?;
      Some(format!(
         "https://dearrow-thumb.ajay.app/api/v1/getThumbnail?videoID={}&time={timestamp}",
         video_id.0
      ))
   }
}

impl Branding {
   fn trusted_title(&self) -> Option<&CrowdTitle> {
      self.titles.iter().find(|entry| entry.trusted())
   }

   fn trusted_thumbnail(&self) -> Option<&CrowdThumbnail> {
      self.thumbnails.iter().find(|entry| entry.trusted())
   }
}

#[derive(Default, Clone)]
struct Replacement {
   title:     Option<String>,
   thumbnail: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct VideoId(String);

impl VideoId {
   fn from_url(url: &str) -> Option<Self> {
      let lower = url.to_ascii_lowercase();
      let (after, watch) = if let Some(at) = lower.find("youtube.com/watch") {
         (at + "youtube.com/watch".len(), true)
      } else if let Some(at) = lower.find("youtube.com/shorts/") {
         (at + "youtube.com/shorts/".len(), false)
      } else {
         let at = lower.find("youtu.be/")?;
         (at + "youtu.be/".len(), false)
      };
      let rest = url.get(after..)?;
      let id = if watch {
         let query = rest.strip_prefix('?').unwrap_or(rest);
         let at = query.find("v=")?;
         let rest = &query[at + 2..];
         let end = rest.find(['&', '?', '#', '/']).unwrap_or(rest.len());
         &rest[..end]
      } else {
         let end = rest.find(['?', '#', '/']).unwrap_or(rest.len());
         &rest[..end]
      };
      (id.len() == 11).then(|| Self(id.to_owned()))
   }
}

fn strip_gt(text: &str) -> String {
   let bytes = text.as_bytes();
   let mut out = String::with_capacity(text.len());
   let mut at = 0;
   while at < bytes.len() {
      if bytes[at] == b'>' {
         let prev = if at == 0 { b' ' } else { bytes[at - 1] };
         let next = bytes.get(at + 1).copied();
         if let Some(next) = next
            && (at == 0 || prev.is_ascii_whitespace())
            && !next.is_ascii_whitespace()
         {
            if at > 0 {
               out.push(prev as char);
            }
            out.push(next as char);
            at += 2;
            continue;
         }
      }
      out.push(bytes[at] as char);
      at += 1;
   }
   out
}

struct Cache(HashMap<VideoId, Replacement>);

impl Cache {
   fn get(&self, id: &VideoId) -> Option<Replacement> {
      self.0.get(id).cloned()
   }

   fn insert(&mut self, id: VideoId, replacement: Replacement) {
      if self.0.len() >= 512
         && let Some(oldest) = self.0.keys().next().cloned()
      {
         self.0.remove(&oldest);
      }
      self.0.insert(id, replacement);
   }
}

thread_local! {
   static CACHE: RefCell<Cache> = RefCell::new(Cache(HashMap::new()));
   static HOOKS: RefCell<Option<(Subscription, Subscription, Interceptor)>> = const { RefCell::new(None) };
}

type Interceptor = sunbird::plugin::discord::Interceptor;

async fn lookup(id: &VideoId) -> Replacement {
   if let Some(cached) = CACHE.with_borrow(|cache| cache.get(id)) {
      return cached;
   }
   let response = http_fetch(id).await;
   let replacement = match response {
      Ok(branding) => {
         let title = branding.trusted_title().map(|entry| strip_gt(&entry.title));
         let thumbnail = branding.trusted_thumbnail().and_then(|entry| entry.url(id));
         Replacement { title, thumbnail }
      },
      Err(err) => {
         write(Level::Warn, &format!("dearrow {}: {err}", id.0));
         Replacement::default()
      },
   };
   CACHE.with_borrow_mut(|cache| cache.insert(id.clone(), replacement.clone()));
   replacement
}

async fn http_fetch(id: &VideoId) -> Result<Branding, String> {
   let response = sunbird::plugin::http::fetch(HttpRequest {
      method:  HttpMethod::Get,
      url:     format!("https://sponsor.ajay.app/api/branding?videoID={}", id.0),
      headers: vec![],
      body:    None,
   })
   .await?;
   if response.status != 200 {
      return Ok(Branding {
         titles:     vec![],
         thumbnails: vec![],
      });
   }
   let text = String::from_utf8(response.body).map_err(|err| err.to_string())?;
   Branding::parse(&text).ok_or_else(|| "unparseable branding".to_owned())
}

async fn apply(embeds: &[Embed]) -> bool {
   let mut changed = false;
   for embed in embeds {
      let Some(url) = embed.url() else {
         continue;
      };
      let Some(id) = VideoId::from_url(&url) else {
         continue;
      };
      let replacement = lookup(&id).await;
      let options = Options::load();
      let titles_on = options.titles;
      let thumbnails_on = options.thumbnails;
      if let Some(title) = replacement.title.as_deref()
         && titles_on
         && embed.title().as_deref() != Some(title)
      {
         let _ = embed.set_title(title);
         changed = true;
      }
      if let Some(thumbnail) = replacement.thumbnail.as_deref()
         && thumbnails_on
         && embed.thumbnail().and_then(|media| media.url()).as_deref() != Some(thumbnail)
      {
         let _ = embed.set_thumbnail(thumbnail);
         changed = true;
      }
   }
   changed
}

async fn rebrand(message: &Message) {
   let Ok(copy) = message.detach() else {
      return;
   };
   let embeds = copy.embeds();
   if !apply(&embeds).await {
      return;
   }
   let _ = enqueue_update(&copy);
}

struct Dearrow;

#[sunbird_sdk::plugin(settings: Options, grants: [rewrite, discord_write, http], description: "Replaces YouTube titles and thumbnails in embeds using DeArrow", version: "0.2.1", author: "amaanq")]
impl Plugin for Dearrow {
   async fn init() -> Result<(), String> {
      let all = || {
         Filter {
            channel: None,
            guild:   None,
            author:  None,
         }
      };
      let create = sunbird::plugin::gateway::subscribe(0, Event::MessageCreate.name(), all())?;
      let update = sunbird::plugin::gateway::subscribe(0, Event::MessageUpdate.name(), all())?;
      let interceptor = intercept_responses(0, &Route {
         method:   Some(Method::Get),
         endpoint: Api::Messages.into(),
      });
      HOOKS.set(Some((create, update, interceptor)));
      Ok(())
   }

   async fn gateway_event(_tag: u32, payload: &Payload) {
      let Some(message) = payload.message() else {
         return;
      };
      rebrand(&message).await;
   }

   async fn discord_rewrite_response(
      _tag: u32,
      _request: DiscordRequest,
      status: u16,
      body: &Body,
   ) -> Option<Response> {
      if status != 200 {
         return None;
      }
      let text = body.text()?;
      if !(text.contains("youtu.be") || text.contains("youtube")) {
         return None;
      }
      let embeds = body
         .messages()
         .into_iter()
         .flat_map(|message| message.embeds())
         .collect::<Vec<_>>();
      if !apply(&embeds).await {
         return None;
      }
      None
   }
}
