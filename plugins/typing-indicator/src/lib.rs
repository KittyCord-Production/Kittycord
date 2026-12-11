use std::cell::RefCell;
use std::collections::HashMap;

use sunbird::plugin::{
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   host::{
      current_user,
      now,
      sleep,
   },
   ui::{
      Decorator,
      Frames,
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

const TYPING_MS: u64 = 10_000;
const COLOR: u32 = 0xffdbdee1;
const FRAMES: usize = 24;
const FRAME_MS: u32 = 60;

fn dots() -> Vec<String> {
   (0..FRAMES)
      .map(|frame| {
         let circles = [4, 12, 20]
            .iter()
            .enumerate()
            .map(|(i, cx)| {
               let at = (frame as i64 * i64::from(FRAME_MS) - i as i64 * 160).rem_euclid(1440);
               let pulse = if at < 576 {
                  (at as f64 / 576.0 * std::f64::consts::PI).sin()
               } else {
                  0.0
               };
               format!(
                  r#"<circle cx="{cx}" cy="12" r="{:.2}" opacity="{:.2}"/>"#,
                  2.6 + pulse,
                  0.4 + 0.6 * pulse
               )
            })
            .collect::<String>();
         format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">{circles}</svg>"#)
      })
      .collect()
}

thread_local! {
   static TYPING: RefCell<HashMap<u64, HashMap<u64, u64>>> = RefCell::new(HashMap::new());
   static DECORATOR: RefCell<Option<Decorator>> = const { RefCell::new(None) };
   static HOOKS: RefCell<Vec<Subscription>> = const { RefCell::new(Vec::new()) };
   static SELF_ID: RefCell<Option<u64>> = const { RefCell::new(None) };
}

fn prune(channel_id: u64, user_id: Option<u64>) {
   let empty = TYPING.with_borrow_mut(|typing| {
      let Some(users) = typing.get_mut(&channel_id) else {
         return false;
      };
      let now = now();
      users.retain(|user, until| Some(*user) != user_id && *until > now);
      if users.is_empty() {
         typing.remove(&channel_id);
         true
      } else {
         false
      }
   });
   if empty {
      DECORATOR.with_borrow(|decorator| {
         if let Some(decorator) = decorator {
            decorator.invalidate(Some(channel_id));
         }
      });
   }
}

struct TypingIndicator;

#[sunbird_sdk::plugin(
   platform: "windows",
   grants: [gateway],
   description: "Shows a typing icon at the end of a channel's row in the channel list while someone types in it (Desktop Phoenix on Windows)",
   version: "1.0.0",
   author: "mantikafasi",
)]
impl Plugin for TypingIndicator {
   async fn init() -> Result<(), String> {
      SELF_ID.set(current_user());

      let decorator = decorate(0, Decoration::ChannelEnd.name(), 0)?;
      DECORATOR.set(Some(decorator));

      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      let typing_start = subscribe(0, Event::TypingStart.name(), all)?;
      let message_create = subscribe(0, Event::MessageCreate.name(), all)?;
      HOOKS.set(vec![typing_start, message_create]);
      Ok(())
   }

   fn render(_tag: u32, id: u64) -> Option<Rendered> {
      let typing = TYPING.with_borrow(|typing| typing.get(&id).cloned());
      let users = typing?;
      let now = now();
      let active = users.values().any(|until| *until > now);
      if !active {
         return None;
      }
      Some(Rendered {
         pieces: vec![Piece {
            text:  "...".to_owned(),
            color: None,
            icons: vec![Glyph {
               art:   GlyphArt::Frames(Frames {
                  svgs:     dots(),
                  frame_ms: FRAME_MS,
               }),
               color: Some(COLOR),
               uri:   None,
            }],
         }],
         tint:   None,
      })
   }

   async fn gateway_event(_tag: u32, payload: &Payload) {
      let event = payload.event();
      if event == Event::TypingStart.name() {
         let Some(channel_id) = payload.channel() else {
            return;
         };
         let Some(user_id) = payload.json().get("user_id").and_then(|id| id.unsigned()) else {
            return;
         };
         if SELF_ID.with_borrow(|self_id| *self_id) == Some(user_id) {
            return;
         }
         let is_new = TYPING.with_borrow_mut(|typing| {
            let is_new = !typing.contains_key(&channel_id);
            let users = typing.entry(channel_id).or_default();
            users.insert(user_id, now() + TYPING_MS);
            is_new
         });
         if is_new {
            DECORATOR.with_borrow(|decorator| {
               if let Some(decorator) = decorator {
                  decorator.invalidate(Some(channel_id));
               }
            });
         }
         sleep(TYPING_MS as u32).await;
         prune(channel_id, None);
         return;
      }
      if event == Event::MessageCreate.name()
         && let Some(message) = payload.message()
         && let Some(author) = message.author()
         && let Some(author_id) = author.id()
         && let Some(channel_id) = message.channel()
      {
         prune(channel_id, Some(author_id));
      }
   }
}
