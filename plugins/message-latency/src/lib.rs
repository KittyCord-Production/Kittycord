use std::{
   cell::RefCell,
   collections::{
      HashMap,
      VecDeque,
   },
};

use sunbird::plugin::{
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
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

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "threshold",
      title = "Threshold",
      description = "Seconds a message must take to get marked",
      default = 2.0
   )]
   threshold: f64,
   #[setting(
      key = "showBots",
      title = "Mark bots",
      description = "Also mark messages sent by bots",
      default = false
   )]
   show_bots: bool,
}

#[derive(Clone, Copy, sunbird_sdk::Tag)]
enum Hook {
   Created,
   /// A clock colored by the delay.
   Icon,
   /// The delay in seconds.
   Delay,
}

const DISCORD_EPOCH: u64 = 1_420_070_400_000;
const DAY: u64 = 86_400_000;
/// Messages whose delay is kept, the oldest dropped first.
const KEPT: usize = 4096;
const SLOW_MS: u64 = 5_000;
const VERY_SLOW_MS: u64 = 30_000;
const MUTED: u32 = 0xFF80_848E;
const YELLOW: u32 = 0xFFF0_B232;
const RED: u32 = 0xFFF2_3F43;
const CLOCK: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill-rule="evenodd" d="M12 4.5a7.5 7.5 0 1 0 0 15a7.5 7.5 0 1 0 0-15zM11 8h2v3.6l2.7 2.7l-1.4 1.4L11 12.4z"/></svg>"#;

#[derive(Default)]
struct State {
   delays:  HashMap<u64, u64>,
   order:   VecDeque<u64>,
   created: Option<Subscription>,
   header:  Vec<Decorator>,
}

thread_local! {
   static STATE: RefCell<State> = RefCell::new(State::default());
}

fn sent_at(snowflake: u64) -> u64 {
   (snowflake >> 22) + DISCORD_EPOCH
}

fn digits(text: &str) -> bool {
   text.len() >= 17 && text.len() <= 20 && text.chars().all(|c| c.is_ascii_digit())
}

/// How long `payload`'s message took to send, when over the threshold.
fn delay(payload: &Payload) -> Option<(u64, u64)> {
   let options = Options::load();
   let message = payload.message()?;
   if !options.show_bots && message.author().is_some_and(|author| author.bot()) {
      return None;
   }
   let id = message.id()?;
   let nonce = message.nonce().filter(|nonce| digits(nonce))?.parse().ok()?;
   let delay = sent_at(id).saturating_sub(sent_at(nonce));
   #[expect(
      clippy::cast_possible_truncation,
      clippy::cast_sign_loss,
      reason = "a threshold in seconds, clamped to a day"
   )]
   let threshold = (options.threshold.clamp(0.0, 86_400.0) * 1000.0) as u64;
   (delay >= threshold && delay <= DAY).then_some((id, delay))
}

fn color(delay: u64) -> u32 {
   match delay {
      ..SLOW_MS => MUTED,
      SLOW_MS..VERY_SLOW_MS => YELLOW,
      _ => RED,
   }
}

struct MessageLatency;

#[sunbird_sdk::plugin(
   settings: Options,
   grants: [gateway],
   description: "Marks messages that took long to send with a clock in their header",
   version: "0.3.0",
   author: "amaanq",
   tags: Hook,
)]
impl Plugin for MessageLatency {
   async fn init() -> Result<(), String> {
      let created = subscribe(Hook::Created.into(), Event::MessageCreate.name(), Filter {
         channel: None,
         guild:   None,
         author:  None,
      })?;
      let header = [Hook::Icon, Hook::Delay]
         .into_iter()
         .zip(0..)
         .map(|(hook, priority)| decorate(hook.into(), Decoration::MessageHeader.name(), priority))
         .collect::<Result<Vec<_>, _>>()?;
      STATE.with_borrow_mut(|state| {
         state.created = Some(created);
         state.header = header;
      });
      Ok(())
   }

   async fn gateway_event(_tag: Hook, payload: &Payload) {
      let Some((id, delay)) = delay(payload) else {
         return;
      };
      STATE.with_borrow_mut(|state| {
         if state.delays.insert(id, delay).is_none() {
            state.order.push_back(id);
         }
         while state.order.len() > KEPT {
            if let Some(old) = state.order.pop_front() {
               state.delays.remove(&old);
            }
         }
         for decorator in &state.header {
            decorator.invalidate(Some(id));
         }
      });
   }

   fn render(tag: Hook, id: u64) -> Option<Rendered> {
      let delay = STATE.with_borrow(|state| state.delays.get(&id).copied())?;
      let piece = match tag {
         Hook::Icon => Piece {
            text:  String::new(),
            color: None,
            icons: vec![Glyph {
               art:   GlyphArt::Svg(CLOCK.to_owned()),
               color: Some(color(delay)),
               uri:   None,
            }],
         },
         Hook::Delay => Piece {
            #[expect(clippy::cast_precision_loss, reason = "under a day of milliseconds")]
            text:  format!("{:.1}s", delay as f64 / 1000.0),
            color: Some(color(delay)),
            icons: Vec::new(),
         },
         Hook::Created => return None,
      };
      Some(Rendered {
         pieces: vec![piece],
         tint:   None,
      })
   }
}
