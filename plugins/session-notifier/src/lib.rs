use sunbird::plugin::{
   discord::{
      RequestError,
      get,
   },
   host::{
      current_user,
      defer,
      sleep,
   },
   log::{
      Level,
      write,
   },
   storage,
   ui::notify,
};

/// The sessions already seen, by `id_hash`, under `seen:<user id>` for each
/// account.
const SEEN: &str = "seen:";
/// Before Phoenix's first request of its own there is no session to ask with.
const NOT_READY_RETRY_MS: u32 = 15_000;
const MIN_INTERVAL_MIN: f64 = 5.0;
const MAX_INTERVAL_MIN: f64 = 60.0;
const DEFAULT_INTERVAL_MIN: f64 = 20.0;
/// Host `sleep` caps one call at one hour; chunking normal waits at one minute
/// also lets interval setting edits take effect promptly.
const SLEEP_SLICE_MS: u64 = 60_000;
const MAX_SLEEP_MS: u64 = 3_600_000;
const MAX_COOLDOWN_MS: u64 = 86_400_000;

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "interval",
      title = "Check every (minutes)",
      description = "How often to look for new sessions, from 5 to 60",
      default = 20.0
   )]
   interval: f64,
}

#[derive(sunbird_sdk::FromJson)]
struct Sessions {
   user_sessions: Vec<Session>,
}

#[derive(sunbird_sdk::FromJson)]
struct Session {
   id_hash:     String,
   client_info: Option<ClientInfo>,
}

#[derive(sunbird_sdk::FromJson)]
struct ClientInfo {
   os:       Option<String>,
   platform: Option<String>,
   location: Option<String>,
}

#[derive(sunbird_sdk::FromJson)]
struct RateLimit {
   retry_after: f64,
}

#[derive(sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
struct Seen {
   ids: Vec<String>,
}

enum Checked {
   Done,
   NotReady,
   /// Discord's cooldown in milliseconds.
   RateLimited(u64),
}

/// Like "Windows · Discord Client · Berlin, Germany", skipping what Discord
/// left out.
fn describe(info: Option<&ClientInfo>) -> String {
   let parts = info
      .map(|client| [&client.os, &client.platform, &client.location])
      .into_iter()
      .flatten()
      .filter_map(|part| part.as_deref())
      .filter(|part| !part.is_empty())
      .collect::<Vec<_>>();
   if parts.is_empty() {
      "Unknown device".to_owned()
   } else {
      parts.join(" · ")
   }
}

#[expect(
   clippy::cast_possible_truncation,
   clippy::cast_sign_loss,
   reason = "clamped to 5 to 60 minutes"
)]
fn interval_ms(minutes: f64) -> u64 {
   let clamped = if minutes.is_finite() {
      minutes.clamp(MIN_INTERVAL_MIN, MAX_INTERVAL_MIN)
   } else {
      DEFAULT_INTERVAL_MIN
   };
   (clamped * 60_000.0) as u64
}

#[expect(
   clippy::cast_possible_truncation,
   clippy::cast_sign_loss,
   reason = "clamped to 0..=MAX_COOLDOWN_MS"
)]
fn cooldown_ms(retry_after: f64) -> u64 {
   if !retry_after.is_finite() || retry_after <= 0.0 {
      return 0;
   }
   (retry_after * 1000.0).ceil().min(MAX_COOLDOWN_MS as f64) as u64
}

async fn sleep_chunks(mut remaining: u64, slice: u64) {
   while remaining > 0 {
      let step = remaining.min(slice);
      #[expect(clippy::cast_possible_truncation, reason = "slice fits in u32")]
      sleep(step as u32).await;
      remaining -= step;
   }
}

async fn wait_interval() {
   let mut elapsed = 0u64;
   loop {
      let target = interval_ms(Options::load().interval);
      let Some(remaining) = target.checked_sub(elapsed).filter(|&left| left > 0) else {
         break;
      };
      let step = remaining.min(SLEEP_SLICE_MS);
      sleep(step as u32).await;
      elapsed += step;
   }
}

async fn check() -> Checked {
   let Some(me) = current_user() else {
      return Checked::NotReady;
   };
   let response = match get("/auth/sessions".to_owned()).await {
      Ok(response) => response,
      Err(RequestError::NoSessionYet) => return Checked::NotReady,
      Err(err) => {
         write(
            Level::Warn,
            &format!("session-notifier: listing sessions: {err:?}"),
         );
         return Checked::Done;
      },
   };
   if response.status == 429 {
      let cooldown = RateLimit::parse(&response.body)
         .map_or(0, |limit| cooldown_ms(limit.retry_after));
      write(
         Level::Warn,
         "session-notifier: listing sessions: rate limited",
      );
      return Checked::RateLimited(cooldown);
   }
   if response.status != 200 {
      write(
         Level::Warn,
         &format!(
            "session-notifier: listing sessions: HTTP {}",
            response.status
         ),
      );
      return Checked::Done;
   }
   let Some(sessions) = Sessions::parse(&response.body) else {
      write(Level::Warn, "session-notifier: unexpected sessions body");
      return Checked::Done;
   };
   if sessions.user_sessions.is_empty() {
      write(Level::Warn, "session-notifier: empty sessions response");
      return Checked::Done;
   }
   // An account switch during the request leaves a reply that belongs to the
   // previous account.
   if current_user() != Some(me) {
      return Checked::NotReady;
   }
   let key = format!("{SEEN}{me}");
   let stored = storage::get(&key).and_then(|text| {
      let parsed = Seen::parse(&text).filter(|seen| !seen.ids.is_empty());
      if parsed.is_none() {
         write(
            Level::Warn,
            "session-notifier: stored sessions unreadable, starting over",
         );
      }
      parsed
   });
   // The first check on an account only records what is there, so turning the
   // plugin on doesn't announce every device already signed in.
   if let Some(stored) = stored {
      for session in sessions
         .user_sessions
         .iter()
         .filter(|session| !stored.ids.contains(&session.id_hash))
      {
         notify(
            "New login to your account",
            Some(&describe(session.client_info.as_ref())),
            true,
         );
      }
   }
   // Only current sessions are kept, so ended ones don't pile up.
   let current = Seen {
      ids: sessions
         .user_sessions
         .into_iter()
         .map(|session| session.id_hash)
         .collect(),
   };
   if let Err(err) = storage::set(&key, &current.to_json()) {
      write(
         Level::Warn,
         &format!("session-notifier: saving sessions: {err:?}"),
      );
   }
   Checked::Done
}

struct SessionNotifier;

#[sunbird_sdk::plugin(
   grants: [discord_read],
   settings: Options,
   description: "Notifies you when your account signs in on a new device",
   version: "1.0.0",
   author: "andruhan123YT, amia",
)]
impl Plugin for SessionNotifier {
   async fn init() -> Result<(), String> {
      defer(0, 0);
      Ok(())
   }

   async fn deferred(_tag: u32, _id: u64) {
      loop {
         match check().await {
            Checked::Done => wait_interval().await,
            Checked::NotReady => sleep(NOT_READY_RETRY_MS).await,
            Checked::RateLimited(cooldown) => {
               let wait = cooldown.max(interval_ms(Options::load().interval));
               sleep_chunks(wait, MAX_SLEEP_MS).await;
            },
         }
      }
   }
}
