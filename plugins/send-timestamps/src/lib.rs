use std::cell::RefCell;

use exports::sunbird::plugin::messages_handler::Verdict;
use sunbird::plugin::{
   host::{
      local_offset,
      now,
   },
   messages::{
      SendHook,
      hook_send,
   },
   types::Place,
};

const DAY_MS: u64 = 86_400_000;

thread_local! {
   static SEND: RefCell<Option<SendHook>> = const { RefCell::new(None) };
}

/// Minutes past local midnight for `13:37`, `1:37pm` or `1:37 PM`.
fn minutes(time: &str) -> Option<u64> {
   let lower = time.to_ascii_lowercase();
   let (clock, meridiem) = match lower.strip_suffix("am").or_else(|| lower.strip_suffix("pm")) {
      Some(clock) => (clock.trim_end(), Some(lower.ends_with("pm"))),
      None => (lower.as_str(), None),
   };
   let (hour, minute) = clock.split_once(':')?;
   let all_digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
   if !(1..=2).contains(&hour.len()) || minute.len() != 2 || !all_digits(hour) || !all_digits(minute)
   {
      return None;
   }
   let (hour, minute) = (hour.parse::<u64>().ok()?, minute.parse::<u64>().ok()?);
   let hour = match meridiem {
      Some(pm) if (1..=12).contains(&hour) => hour % 12 + if pm { 12 } else { 0 },
      None if hour < 24 => hour,
      _ => return None,
   };
   (minute < 60).then_some(hour * 60 + minute)
}

/// Milliseconds since the epoch of the next local `minutes` past midnight,
/// today or tomorrow, read through the offset at that time so a daylight
/// saving change in between is counted.
fn next(minutes: u64) -> Option<u64> {
   let utc = |local: u64| {
      let guess = local.checked_add_signed(-i64::from(local_offset(local)?) * 1000)?;
      local.checked_add_signed(-i64::from(local_offset(guess)?) * 1000)
   };
   let now = now();
   let local_now = now.checked_add_signed(i64::from(local_offset(now)?) * 1000)?;
   let today = local_now - local_now % DAY_MS + minutes * 60_000;
   let at = utc(today)?;
   if at > now { Some(at) } else { utc(today + DAY_MS) }
}

/// `text` with every `` `13:37` `` span as a Discord timestamp.
fn stamp(text: &str) -> Option<String> {
   let mut out = String::with_capacity(text.len());
   let mut rest = text;
   let mut changed = false;
   while let Some(open) = rest.find('`') {
      let after = &rest[open + 1..];
      let Some(close) = after.find('`') else {
         break;
      };
      out.push_str(&rest[..open]);
      match minutes(&after[..close]).and_then(next) {
         Some(at) => {
            out.push_str(&format!("<t:{}:t>", at / 1000));
            changed = true;
         },
         None => out.push_str(&rest[open..=open + 1 + close]),
      }
      rest = &after[close + 1..];
   }
   out.push_str(rest);
   changed.then_some(out)
}

struct SendTimestamps;

#[sunbird_sdk::plugin(
   grants: [messages],
   description: "Turns a time in backticks, like `13:37` or `1:37pm`, into a Discord timestamp when you send it",
   version: "1.0.0",
   author: "amaanq",
)]
impl Plugin for SendTimestamps {
   async fn init() -> Result<(), String> {
      SEND.set(Some(hook_send(0)));
      Ok(())
   }

   fn send(_tag: u32, text: String, _place: Place) -> Verdict {
      stamp(&text).map_or(Verdict::Keep, Verdict::Replace)
   }
}
