use std::{
   cell::RefCell,
   collections::HashSet,
};

use sunbird::plugin::{
   discord_write::{
      Write,
      WriteMethod,
      send,
   },
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   host::{
      current_user,
      now,
      running_on,
   },
   json::Value as Json,
   log::{
      Level,
      write,
   },
   stores::{
      Cell,
      sql,
   },
   types::Platform,
};
use sunbird_sdk::Event;

// Only guilds joined within this window of the local clock count as newly
// joined.
const RECENT_JOIN_MS: u64 = 120_000;

#[derive(Clone, Copy, sunbird_sdk::Choice)]
enum MessageNotifications {
   #[choice(value = "0", label = "All messages")]
   All,
   #[choice(value = "1", label = "Only @mentions")]
   OnlyMentions,
   #[choice(value = "2", label = "Nothing")]
   Nothing,
   #[choice(value = "3", label = "Server default")]
   ServerDefault,
}

impl MessageNotifications {
   const fn api_value(self) -> Option<u8> {
      match self {
         Self::All => Some(0),
         Self::OnlyMentions => Some(1),
         Self::Nothing => Some(2),
         Self::ServerDefault => None,
      }
   }
}

#[expect(
   clippy::struct_excessive_bools,
   reason = "each switch setting is a bool field"
)]
#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "guild",
      title = "Mute new servers",
      description = "Automatically mute servers when you join them",
      default = true
   )]
   guild:               bool,
   #[setting(
      key = "messages",
      title = "Notification level",
      description = "Default message notification level for new servers",
      default = MessageNotifications::ServerDefault
   )]
   messages:            MessageNotifications,
   #[setting(
      key = "everyone",
      title = "Suppress @everyone and @here",
      description = "Suppress @everyone and @here mentions in new servers",
      default = true
   )]
   everyone:            bool,
   #[setting(
      key = "role",
      title = "Suppress role @mentions",
      description = "Suppress all role mentions in new servers",
      default = true
   )]
   role:                bool,
   #[setting(
      key = "highlights",
      title = "Suppress highlights",
      description = "Disable highlight notifications in new servers",
      default = true
   )]
   highlights:          bool,
   #[setting(
      key = "events",
      title = "Mute new events",
      description = "Mute scheduled event notifications in new servers",
      default = true
   )]
   events:              bool,
   #[setting(
      key = "hideMutedChannels",
      title = "Hide muted channels",
      description = "Automatically hide muted channels in new servers",
      default = false
   )]
   hide_muted_channels: bool,
}

#[expect(
   clippy::struct_excessive_bools,
   reason = "matches Discord's user guild settings PATCH payload"
)]
#[derive(sunbird_sdk::ToJson)]
struct GuildSettingsPatch {
   muted:                 bool,
   suppress_everyone:     bool,
   suppress_roles:        bool,
   mute_scheduled_events: bool,
   notify_highlights:     u8,
   hide_muted_channels:   bool,
   #[json(skip_if_none)]
   message_notifications: Option<u8>,
}

#[derive(Clone, Copy, sunbird_sdk::Tag)]
enum Hook {
   Ready,
   GuildCreate,
   GuildDelete,
}

#[derive(Default)]
struct State {
   self_id:          Option<u64>,
   ready_subscribed: bool,
   known_guilds:     HashSet<u64>,
   in_flight:        HashSet<u64>,
}

thread_local! {
   static STATE: RefCell<State> = RefCell::new(State::default());
   static SUBSCRIPTIONS: RefCell<Vec<Subscription>> = const { RefCell::new(Vec::new()) };
}

fn parse_snowflake_text(text: &str) -> Option<u64> {
   let tail = text.split(':').next_back().unwrap_or(text);
   if tail.is_empty() || !tail.bytes().all(|byte| byte.is_ascii_digit()) {
      return None;
   }
   tail.parse::<u64>().ok().filter(|&id| id != 0)
}

fn cell_guild_id(cell: &Cell) -> Option<u64> {
   match cell {
      Cell::Integer(value) => u64::try_from(*value).ok().filter(|&id| id != 0),
      Cell::Text(text) => parse_snowflake_text(text),
      Cell::Blob(bytes) => {
         std::str::from_utf8(bytes)
            .ok()
            .and_then(parse_snowflake_text)
      },
      Cell::Null | Cell::Real(_) => None,
   }
}

fn guild_owner(guild: &Json) -> Option<u64> {
   guild
      .get("properties")
      .and_then(|props| props.get("owner_id"))
      .or_else(|| guild.get("owner_id"))
      .and_then(|owner| owner.unsigned())
      .filter(|&owner| owner != 0)
}

async fn seed_known_guilds_from_cache() {
   let rows = match sql("SELECT k FROM guilds".to_owned(), Vec::new()).await {
      Ok(rows) => rows,
      Err(err) => {
         write(Level::Warn, &format!("could not read guilds cache: {err}"));
         return;
      },
   };
   let Some(col) = rows.columns.iter().position(|name| name == "k") else {
      return;
   };
   STATE.with_borrow_mut(|state| {
      for row in &rows.rows {
         if let Some(id) = row.get(col).and_then(cell_guild_id) {
            state.known_guilds.insert(id);
         }
      }
   });
}

async fn sync_account() {
   if STATE.with_borrow(|state| state.ready_subscribed) {
      return;
   }
   let Some(me) = current_user() else {
      return;
   };
   let switched = STATE.with_borrow_mut(|state| {
      let switched = state.self_id.is_some_and(|prev| prev != me);
      if switched {
         state.known_guilds.clear();
         state.in_flight.clear();
      }
      state.self_id = Some(me);
      switched
   });
   if switched {
      seed_known_guilds_from_cache().await;
   }
}

fn parse_ascii_digits(bytes: &[u8]) -> Option<i64> {
   if bytes.is_empty() {
      return None;
   }
   let mut value = 0i64;
   for &byte in bytes {
      if !byte.is_ascii_digit() {
         return None;
      }
      value = value.checked_mul(10)?.checked_add(i64::from(byte - b'0'))?;
   }
   Some(value)
}

const fn days_in_month(year: i64, month: i64) -> i64 {
   let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
   match month {
      1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
      4 | 6 | 9 | 11 => 30,
      2 if leap => 29,
      2 => 28,
      _ => 0,
   }
}

const fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
   let y = if month <= 2 { year - 1 } else { year };
   let era = y.div_euclid(400);
   let yoe = y - era * 400;
   let m = if month > 2 { month - 3 } else { month + 9 };
   let doy = (153 * m + 2) / 5 + day - 1;
   let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
   era * 146_097 + doe - 719_468
}

fn parse_iso8601_ms(input: &str) -> Option<u64> {
   let b = input.as_bytes();
   if b.len() < 20
      || b[4] != b'-'
      || b[7] != b'-'
      || !matches!(b[10], b'T' | b't' | b' ')
      || b[13] != b':'
      || b[16] != b':'
   {
      return None;
   }
   let year = parse_ascii_digits(&b[0..4])?;
   let month = parse_ascii_digits(&b[5..7])?;
   let day = parse_ascii_digits(&b[8..10])?;
   let hour = parse_ascii_digits(&b[11..13])?;
   let minute = parse_ascii_digits(&b[14..16])?;
   let second = parse_ascii_digits(&b[17..19])?;

   if year < 1970
      || !(1..=12).contains(&month)
      || day < 1
      || day > days_in_month(year, month)
      || hour > 23
      || minute > 59
      || second > 60
   {
      return None;
   }

   let mut rest = &b[19..];
   let mut millis = 0i64;
   if let Some(after_dot) = rest.strip_prefix(b".") {
      rest = after_dot;
      let mut digits = 0usize;
      let mut scale = 100i64;
      while let Some((&byte, tail)) = rest.split_first() {
         if !byte.is_ascii_digit() {
            break;
         }
         if scale > 0 {
            millis += i64::from(byte - b'0') * scale;
            scale /= 10;
         }
         digits += 1;
         rest = tail;
      }
      if digits == 0 {
         return None;
      }
   }

   let offset_secs = match rest {
      [b'Z' | b'z'] => 0,
      [sign @ (b'+' | b'-'), tz @ ..] => {
         let (tz_hour, tz_min) = match tz {
            [h1, h2, b':', m1, m2] | [h1, h2, m1, m2] => {
               (
                  parse_ascii_digits(&[*h1, *h2])?,
                  parse_ascii_digits(&[*m1, *m2])?,
               )
            },
            [h1, h2] => (parse_ascii_digits(&[*h1, *h2])?, 0),
            _ => return None,
         };
         if tz_hour > 23 || tz_min > 59 {
            return None;
         }
         let total = tz_hour * 3600 + tz_min * 60;
         if *sign == b'-' { -total } else { total }
      },
      _ => return None,
   };

   let days = days_from_civil(year, month, day);
   let secs = days
      .checked_mul(86_400)?
      .checked_add(hour * 3600 + minute * 60 + second)?
      .checked_sub(offset_secs)?;
   let total_ms = secs.checked_mul(1000)?.checked_add(millis)?;
   u64::try_from(total_ms).ok()
}

async fn apply_guild_settings(guild_id: u64, expected_account: Option<u64>) -> bool {
   let options = Options::load();
   let message_notifications = options.messages.api_value();
   if !options.guild
      && !options.everyone
      && !options.role
      && !options.highlights
      && !options.events
      && !options.hide_muted_channels
      && message_notifications.is_none()
   {
      return true;
   }
   if STATE.with_borrow(|state| state.self_id != expected_account) {
      return false;
   }
   let body = GuildSettingsPatch {
      muted: options.guild,
      suppress_everyone: options.everyone,
      suppress_roles: options.role,
      mute_scheduled_events: options.events,
      // Discord highlight levels: 1 = disabled, 0 = default.
      notify_highlights: u8::from(options.highlights),
      hide_muted_channels: options.hide_muted_channels,
      message_notifications,
   }
   .to_json();

   let request = Write {
      method: WriteMethod::Patch,
      path:   format!("/users/@me/guilds/{guild_id}/settings"),
      body:   Some(body),
   };
   match send(request).await {
      Ok(response) if (200..300).contains(&response.status) => true,
      Ok(response) => {
         write(
            Level::Warn,
            &format!(
               "failed to apply settings to guild {guild_id}: HTTP {}",
               response.status
            ),
         );
         false
      },
      Err(err) => {
         write(
            Level::Warn,
            &format!(
               "failed to apply settings to guild {guild_id}: {}",
               err.name()
            ),
         );
         false
      },
   }
}

struct NewGuildSettings;

#[sunbird_sdk::plugin(
   tags: Hook,
   settings: Options,
   grants: [gateway, discord_write],
   description: "Automatically applies mute and notification settings when joining new servers",
   version: "0.1.0",
   author: "RedBoardDev",
)]
impl Plugin for NewGuildSettings {
   async fn init() -> Result<(), String> {
      STATE.with_borrow_mut(|state| {
         state.self_id = current_user();
      });
      seed_known_guilds_from_cache().await;

      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      let mut hooks = Vec::with_capacity(3);
      // Mobile Phoenix does not expose READY in its gateway registry; account
      // switches are still detected via `current_user()` on guild events.
      let ready_subscribed = if matches!(running_on(), Platform::Android | Platform::Ios) {
         false
      } else {
         hooks.push(subscribe(Hook::Ready.into(), Event::Ready.name(), all)?);
         true
      };
      STATE.with_borrow_mut(|state| {
         state.ready_subscribed = ready_subscribed;
      });
      hooks.push(subscribe(
         Hook::GuildCreate.into(),
         Event::GuildCreate.name(),
         all,
      )?);
      hooks.push(subscribe(
         Hook::GuildDelete.into(),
         Event::GuildDelete.name(),
         all,
      )?);
      SUBSCRIPTIONS.set(hooks);
      Ok(())
   }

   async fn gateway_event(tag: Hook, payload: &Payload) {
      let json = payload.json();
      match tag {
         Hook::Ready => {
            let me = json
               .get("user")
               .and_then(|user| user.get("id"))
               .and_then(|id| id.unsigned())
               .filter(|&id| id != 0);
            STATE.with_borrow_mut(|state| {
               if let Some(me) = me {
                  if state.self_id.is_some_and(|prev| prev != me) {
                     state.known_guilds.clear();
                     state.in_flight.clear();
                  }
                  state.self_id = Some(me);
               }
               if let Some(guilds) = json.get("guilds") {
                  for guild in guilds.items() {
                     if let Some(id) = guild
                        .get("id")
                        .and_then(|value| value.unsigned())
                        .filter(|&id| id != 0)
                     {
                        state.known_guilds.insert(id);
                     }
                  }
               }
            });
         },
         Hook::GuildCreate => {
            sync_account().await;
            if json.get("unavailable").and_then(|value| value.boolean()) == Some(true)
               || json.get("lurker").and_then(|value| value.boolean()) == Some(true)
            {
               return;
            }
            let Some(guild_id) = json
               .get("id")
               .and_then(|value| value.unsigned())
               .or_else(|| payload.guild())
               .filter(|&id| id != 0)
            else {
               return;
            };
            let Some(joined_at) = json.get("joined_at").and_then(|value| value.text()) else {
               return;
            };
            let Some(joined_ms) = parse_iso8601_ms(&joined_at) else {
               return;
            };
            let is_recent = now().abs_diff(joined_ms) <= RECENT_JOIN_MS;
            let owner_id = guild_owner(&json);

            let expected_account = STATE.with_borrow_mut(|state| {
               if state.known_guilds.contains(&guild_id) || state.in_flight.contains(&guild_id) {
                  return None;
               }
               // Mark stale joins and self-created servers as known without
               // patching them.
               if !is_recent || (state.self_id.is_some() && owner_id == state.self_id) {
                  state.known_guilds.insert(guild_id);
                  return None;
               }
               state.in_flight.insert(guild_id);
               Some(state.self_id)
            });
            let Some(expected_account) = expected_account else {
               return;
            };

            let applied = apply_guild_settings(guild_id, expected_account).await;
            STATE.with_borrow_mut(|state| {
               if state.self_id == expected_account {
                  state.in_flight.remove(&guild_id);
                  if applied {
                     state.known_guilds.insert(guild_id);
                  }
               }
            });
         },
         Hook::GuildDelete => {
            sync_account().await;
            if json.get("unavailable").and_then(|value| value.boolean()) == Some(true) {
               return;
            }
            let Some(guild_id) = json
               .get("id")
               .and_then(|value| value.unsigned())
               .or_else(|| payload.guild())
               .filter(|&id| id != 0)
            else {
               return;
            };
            STATE.with_borrow_mut(|state| {
               state.known_guilds.remove(&guild_id);
               state.in_flight.remove(&guild_id);
            });
         },
      }
   }
}
