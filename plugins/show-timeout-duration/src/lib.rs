use std::{
   cell::RefCell,
   collections::{
      HashMap,
      HashSet,
   },
};

use sunbird::plugin::{
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   host::{
      defer,
      now,
   },
   stores::{
      Cell,
      sql,
   },
   ui::{
      Decorator,
      Glyph,
      GlyphArt,
      Piece,
      Rendered,
      decorate,
   },
};
use sunbird_sdk::{
   Decoration,
   Event,
};

const RED: u32 = 0xFFED4245;
const CLOCK: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill-rule="evenodd" d="M12 2a10 10 0 1 0 0 20a10 10 0 1 0 0-20zm-1 5h2v5.4l3.6 2.1l-1 1.7L11 13.6z"/></svg>"#;
const CLOCK_PNG: &str =
   "res://design_components_icon_native_redesign_generated_images_clockwarningicon";

#[derive(Clone, Copy, sunbird_sdk::Tag)]
enum Hook {
   Header,
   MessageCreate,
   MessageUpdate,
   MemberUpdate,
}

#[derive(sunbird_sdk::FromJson)]
struct User {
   id: Option<u64>,
}

#[derive(sunbird_sdk::FromJson)]
struct Member {
   user:                         Option<User>,
   user_id:                      Option<u64>,
   guild_id:                     Option<u64>,
   communication_disabled_until: Option<String>,
}

#[derive(sunbird_sdk::FromJson)]
struct Message {
   author:   Option<User>,
   guild_id: Option<u64>,
   member:   Option<Member>,
}

#[derive(Clone, Copy)]
struct Author {
   user:  u64,
   guild: Option<u64>,
}

#[derive(Default)]
struct State {
   authors: HashMap<u64, Author>,
   /// When each `(guild, user)` timeout ends, in Unix ms.
   ends:    HashMap<(u64, u64), u64>,
   /// Messages whose cache rows were read already.
   read:    HashSet<u64>,
}

thread_local! {
   static STATE: RefCell<State> = RefCell::new(State::default());
   static HEADER: RefCell<Option<Decorator>> = const { RefCell::new(None) };
   static SUBSCRIPTIONS: RefCell<Vec<Subscription>> = const { RefCell::new(Vec::new()) };
}

/// `2026-11-30T10:00:00.000000+00:00` as Unix ms. Discord sends UTC.
fn unix_ms(stamp: &str) -> Option<u64> {
   let number = |range: std::ops::Range<usize>| stamp.get(range)?.parse::<u64>().ok();
   let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
   let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
   let year = if month <= 2 { year - 1 } else { year };
   let era = year / 400;
   let of_era = year % 400;
   let shifted = if month > 2 { month - 3 } else { month + 9 };
   let of_year = (153 * shifted + 2) / 5 + day - 1;
   let days = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468;
   Some(((days * 24 + hour) * 60 + minute) * 60_000 + second * 1000)
}

fn remember_member(state: &mut State, member: &Member, guild: Option<u64>, user: Option<u64>) {
   let Some(user) = user
      .or(member.user_id)
      .or_else(|| member.user.as_ref().and_then(|user| user.id))
   else {
      return;
   };
   let key = (guild.or(member.guild_id).unwrap_or(0), user);
   match member
      .communication_disabled_until
      .as_deref()
      .and_then(unix_ms)
   {
      Some(end) if end > now() => state.ends.insert(key, end),
      _ => state.ends.remove(&key),
   };
}

fn remember_message(id: u64, message: &Message) {
   let Some(user) = message.author.as_ref().and_then(|author| author.id) else {
      return;
   };
   STATE.with_borrow_mut(|state| {
      state.authors.insert(id, Author {
         user,
         guild: message.guild_id,
      });
      if let Some(member) = &message.member {
         remember_member(state, member, message.guild_id, Some(user));
      }
   });
}

fn left(ms: u64) -> String {
   let total = ms.div_ceil(1000);
   let parts = [
      (total / 86_400, 'd'),
      (total % 86_400 / 3600, 'h'),
      (total % 3600 / 60, 'm'),
      (total % 60, 's'),
   ];
   let Some(first) = parts.iter().position(|(value, _)| *value > 0) else {
      return "0s".to_owned();
   };
   parts[first..parts.len().min(first + 2)]
      .iter()
      .filter(|(value, _)| *value > 0)
      .map(|(value, unit)| format!("{value}{unit}"))
      .collect::<Vec<_>>()
      .join(" ")
}

async fn first_text(query: &str, key: String) -> Option<String> {
   let rows = sql(query.to_owned(), vec![key]).await.ok()?;
   match rows.rows.into_iter().next()?.into_iter().next()? {
      Cell::Text(text) => Some(text),
      Cell::Blob(bytes) => String::from_utf8(bytes).ok(),
      _ => None,
   }
}

/// Reads message `id` and its author's member row from the client's cache.
/// Member keys are `guild:user`, both zero-padded to 20 digits.
async fn read_cache(id: u64) {
   if !STATE.with_borrow(|state| state.authors.contains_key(&id)) {
      let query = "SELECT CAST(v AS TEXT) FROM messages WHERE k LIKE ? LIMIT 1";
      if let Some(text) = first_text(query, format!("%:{id:020}")).await
         && let Some(message) = Message::parse(&text)
      {
         remember_message(id, &message);
      }
   }
   let Some(Author {
      user,
      guild: Some(guild),
   }) = STATE.with_borrow(|state| state.authors.get(&id).copied())
   else {
      return;
   };
   if STATE.with_borrow(|state| state.ends.contains_key(&(guild, user))) {
      return;
   }
   let query = "SELECT CAST(v AS TEXT) FROM members WHERE k = ? LIMIT 1";
   if let Some(text) = first_text(query, format!("{guild:020}:{user:020}")).await
      && let Some(member) = Member::parse(&text)
   {
      STATE.with_borrow_mut(|state| remember_member(state, &member, Some(guild), Some(user)));
   }
}

fn redraw(id: Option<u64>) {
   HEADER.with_borrow(|header| {
      if let Some(header) = header {
         header.invalidate(id);
      }
   });
}

struct ShowTimeoutDuration;

#[sunbird_sdk::plugin(
   tags: Hook,
   grants: [gateway],
   description: "Shows remaining timeout duration beside usernames",
   version: "0.2.0",
   author: "hakuxyz, port of Valenced \"Show Timeout Duration\" by Palm",
)]
impl Plugin for ShowTimeoutDuration {
   async fn init() -> Result<(), String> {
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      let subscriptions = vec![
         subscribe(Hook::MessageCreate.into(), Event::MessageCreate.name(), all)?,
         subscribe(Hook::MessageUpdate.into(), Event::MessageUpdate.name(), all)?,
         subscribe(Hook::MemberUpdate.into(), "GUILD_MEMBER_UPDATE", all)?,
      ];
      SUBSCRIPTIONS.set(subscriptions);
      let header = decorate(Hook::Header.into(), Decoration::MessageHeader.name(), 0)
         .map_err(|err| err.name().to_owned())?;
      HEADER.set(Some(header));
      Ok(())
   }

   async fn gateway_event(tag: Hook, payload: &Payload) {
      let json = payload.json();
      match tag {
         Hook::MessageCreate | Hook::MessageUpdate => {
            let (Some(id), Some(message)) = (payload.id(), Message::from_json(json)) else {
               return;
            };
            remember_message(id, &message);
         },
         Hook::MemberUpdate => {
            let Some(member) = Member::from_json(json) else {
               return;
            };
            STATE.with_borrow_mut(|state| remember_member(state, &member, None, None));
            redraw(None);
         },
         Hook::Header => {},
      }
   }

   fn render(_tag: Hook, id: u64) -> Option<Rendered> {
      let at = now();
      let end = STATE.with_borrow_mut(|state| {
         let author = state.authors.get(&id).copied();
         let end = author.and_then(|author| state.ends.get(&(author.guild?, author.user)).copied());
         if end.is_none() && state.read.insert(id) {
            defer(Hook::Header.into(), id);
         }
         end
      })?;
      if end <= at {
         return None;
      }
      Some(Rendered {
         pieces: vec![Piece {
            text:  left(end - at),
            color: Some(RED),
            icons: vec![Glyph {
               art:   GlyphArt::Svg(CLOCK.to_owned()),
               color: Some(RED),
               uri:   Some(CLOCK_PNG.to_owned()),
            }],
         }],
         tint:   None,
      })
   }

   async fn deferred(_tag: Hook, id: u64) {
      read_cache(id).await;
      if STATE.with_borrow(|state| state.authors.contains_key(&id)) {
         redraw(Some(id));
      }
   }
}
