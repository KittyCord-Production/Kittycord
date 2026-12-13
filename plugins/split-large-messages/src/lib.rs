mod split;

use std::{
   cell::RefCell,
   collections::HashMap,
};

use exports::sunbird::plugin::messages_handler::Verdict;
use split::{
   SplitMode,
   can_split,
   send_delay_ms,
   split_message,
};
use sunbird::plugin::{
   discord::get,
   discord_write::{
      Write,
      WriteMethod,
      send,
   },
   host::{
      defer,
      sleep,
   },
   json::Value,
   messages::{
      SendHook,
      hook_send,
   },
   types::Place,
   ui::{
      copy,
      current_place,
      insert_composer,
      toast,
   },
};
const MESSAGE_LIMIT: usize = 2000;
const NITRO_MESSAGE_LIMIT: usize = 4000;

#[derive(Clone, Copy, sunbird_sdk::Choice)]
enum SplitKind {
   #[choice(value = "newlines", label = "Newlines")]
   Newlines,
   #[choice(value = "spaces", label = "Spaces")]
   Spaces,
   #[choice(value = "characters", label = "Characters")]
   Characters,
}

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "sendDelay",
      title = "Delay between chunks",
      description = "Seconds to wait between each part",
      default = 1.0
   )]
   send_delay:        f64,
   #[setting(
      key = "splitMode",
      title = "Split at",
      description = "Preferred boundary when splitting",
      default = SplitKind::Newlines
   )]
   split_mode:        SplitKind,
   #[setting(
      key = "splitInSlowmode",
      title = "Split in slowmode channels",
      description = "Allow splitting when the channel has slowmode",
      default = false
   )]
   split_in_slowmode: bool,
   #[setting(
      key = "slowmodeMax",
      title = "Max slowmode to split in",
      description = "Longest slowmode in seconds that still splits",
      default = 5.0
   )]
   slowmode_max:      f64,
}

impl Options {
   fn mode(&self) -> SplitMode {
      match self.split_mode {
         SplitKind::Newlines => SplitMode::Newlines,
         SplitKind::Spaces => SplitMode::Spaces,
         SplitKind::Characters => SplitMode::Characters,
      }
   }

   fn slowmode_max_secs(&self) -> u64 {
      self.slowmode_max.clamp(0.0, 3600.0).round().max(1.0) as u64
   }
}

struct Job {
   channel: u64,
   text:    String,
}

thread_local! {
   static SEND: RefCell<Option<SendHook>> = const { RefCell::new(None) };
   static LIMIT: RefCell<Option<usize>> = const { RefCell::new(None) };
   static JOBS: RefCell<HashMap<u64, Job>> = RefCell::new(HashMap::new());
   static NEXT: RefCell<u64> = const { RefCell::new(0) };
}

async fn fetch_limit() {
   if LIMIT.with_borrow(|limit| limit.is_some()) {
      return;
   }
   let Ok(response) = get("/users/@me".to_owned()).await else {
      return;
   };
   if !(200..300).contains(&response.status) {
      return;
   }
   let premium = Value::parse(&response.body)
      .and_then(|user| user.get("premium_type"))
      .and_then(|kind| kind.unsigned())
      .unwrap_or(0);
   LIMIT.set(Some(if premium == 2 {
      NITRO_MESSAGE_LIMIT
   } else {
      MESSAGE_LIMIT
   }));
}

async fn channel_slowmode(channel: u64) -> u64 {
   let Ok(response) = get(format!("/channels/{channel}")).await else {
      return 0;
   };
   if !(200..300).contains(&response.status) {
      return 0;
   }
   Value::parse(&response.body)
      .and_then(|body| body.get("rate_limit_per_user"))
      .and_then(|value| value.unsigned())
      .unwrap_or(0)
}

async fn post_chunk(channel: u64, chunk: &str) -> bool {
   let request = Write {
      method: WriteMethod::Post,
      path:   format!("/channels/{channel}/messages"),
      body:   Some(format!("{{\"content\":{}}}", crate::ToJson::to_json(chunk))),
   };
   matches!(send(request).await, Ok(response) if (200..300).contains(&response.status))
}

fn restore(channel: u64, chunks: &[String], sent: usize) {
   let unsent: String = chunks[sent..].concat();
   if unsent.is_empty() {
      return;
   }
   if current_place().channel == Some(channel) && insert_composer(&unsent).is_ok() {
      return;
   }
   copy(&unsent);
   toast("Unsent message parts copied to your clipboard.");
}

struct SplitLargeMessages;

#[sunbird_sdk::plugin(
   platform: "desktop",
   settings: Options,
   grants: [discord_read, discord_write, messages],
   description: "Splits messages over the limit into parts and sends them one after another",
   version: "0.1.0",
   author: "Kittycord",
   enabled: false,
)]
impl Plugin for SplitLargeMessages {
   async fn init() -> Result<(), String> {
      SEND.set(Some(hook_send(0)));
      fetch_limit().await;
      Ok(())
   }

   fn send(_tag: u32, text: String, place: Place) -> Verdict {
      let known = LIMIT.with_borrow(|limit| *limit).unwrap_or(MESSAGE_LIMIT);
      if text.chars().count() <= known && text.len() <= known {
         return Verdict::Keep;
      }
      let Some(channel) = place.channel else {
         return Verdict::Keep;
      };
      let id = NEXT.with_borrow_mut(|next| {
         *next += 1;
         *next
      });
      JOBS.with_borrow_mut(|jobs| {
         jobs.insert(id, Job { channel, text });
      });
      defer(0, id);
      Verdict::Drop
   }

   async fn deferred(_tag: u32, id: u64) {
      let Some(job) = JOBS.with_borrow_mut(|jobs| jobs.remove(&id)) else {
         return;
      };
      fetch_limit().await;
      let limit = LIMIT.with_borrow(|limit| *limit).unwrap_or(MESSAGE_LIMIT);
      let options = Options::load();
      if job.text.chars().count() <= limit && job.text.len() <= limit {
         if !post_chunk(job.channel, &job.text).await {
            restore(job.channel, std::slice::from_ref(&job.text), 0);
         }
         return;
      }
      let slowmode = channel_slowmode(job.channel).await;
      if !can_split(
         slowmode,
         options.split_in_slowmode,
         options.slowmode_max_secs(),
      ) {
         toast("Cannot split this message because of the channel slowmode.");
         restore(job.channel, std::slice::from_ref(&job.text), 0);
         return;
      }
      let chunks = split_message(&job.text, limit, options.mode());
      let delay = send_delay_ms(options.send_delay, slowmode);
      let mut sent = 0;
      for (index, chunk) in chunks.iter().enumerate() {
         if !post_chunk(job.channel, chunk).await {
            break;
         }
         sent += 1;
         if index + 1 < chunks.len() {
            sleep(delay).await;
         }
      }
      if sent != chunks.len() {
         restore(job.channel, &chunks, sent);
         toast(&format!(
            "Only {sent} of {} message parts were sent.",
            chunks.len()
         ));
      }
   }
}
