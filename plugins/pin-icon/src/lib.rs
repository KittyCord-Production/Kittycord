use std::cell::RefCell;

use sunbird::plugin::{
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   host::defer,
   log::{
      Level,
      write,
   },
   stores::find_message,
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

#[derive(Clone, Copy, sunbird_sdk::Tag)]
enum Hook {
   Watch,
   Header,
}

const PIN: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M19.38 11.38a3 3 0 0 0 4.24 0l.03-.03a.5.5 0 0 0 0-.7L13.35.35a.5.5 0 0 0-.7 0l-.03.03a3 3 0 0 0 0 4.24L13 5l-2.92 2.92-3.65-.34a2 2 0 0 0-1.6.58l-.62.63a1 1 0 0 0 0 1.42l9.58 9.58a1 1 0 0 0 1.42 0l.63-.63a2 2 0 0 0 .58-1.6l-.34-3.64L19 11l.38.38ZM9.07 17.07a.5.5 0 0 1-.08.77l-5.15 3.43a.5.5 0 0 1-.63-.06l-.42-.42a.5.5 0 0 1-.06-.63L6.16 15a.5.5 0 0 1 .77-.08l2.14 2.14Z"/></svg>"##;
const MUTED: u32 = 0xFF80848E;

struct State {
   pinned:    Vec<u64>,
   decorator: Option<Decorator>,
   heard:     Vec<Subscription>,
}

thread_local! {
   static STATE: RefCell<State> = const { RefCell::new(State {
      pinned:    Vec::new(),
      decorator: None,
      heard:     Vec::new(),
   }) };
}

fn remember(id: Option<u64>, pinned: bool) {
   let Some(id) = id else {
      return;
   };
   STATE.with_borrow_mut(|state| {
      let known = state.pinned.contains(&id);
      if pinned && !known {
         state.pinned.push(id);
         if let Some(decorator) = state.decorator.as_ref() {
            decorator.invalidate(Some(id));
         }
      } else if !pinned && known {
         state.pinned.retain(|existing| *existing != id);
         if let Some(decorator) = state.decorator.as_ref() {
            decorator.invalidate(Some(id));
         }
      }
   });
}

fn pinned_field(json: &sunbird::plugin::json::Value) -> Option<bool> {
   json.get("pinned")?.boolean()
}

struct PinIcon;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [gateway],
   description: "Shows a pin next to pinned messages",
   version: "0.1.0",
   author: "Kittycord",
   tags: Hook,
)]
impl Plugin for PinIcon {
   async fn init() -> Result<(), String> {
      let decorator = decorate(Hook::Header.into(), Decoration::MessageHeader.name(), 0)?;
      let heard = [Event::MessageCreate, Event::MessageUpdate]
         .into_iter()
         .filter_map(|event| {
            subscribe(Hook::Watch.into(), event.name(), Filter {
               channel: None,
               guild:   None,
               author:  None,
            })
            .ok()
         })
         .collect();
      STATE.with_borrow_mut(|state| {
         state.decorator = Some(decorator);
         state.heard = heard;
      });
      Ok(())
   }

   async fn gateway_event(_tag: Hook, payload: &Payload) {
      let Some(message) = payload.message() else {
         return;
      };
      if let Some(pinned) = pinned_field(&message.json()) {
         remember(message.id(), pinned);
      }
   }

   fn render(_tag: Hook, id: u64) -> Option<Rendered> {
      let pinned = STATE.with_borrow(|state| state.pinned.contains(&id));
      if pinned {
         return Some(Rendered {
            pieces: vec![Piece {
               text:  String::new(),
               color: None,
               icons: vec![Glyph {
                  art:   GlyphArt::Svg(PIN.to_owned()),
                  color: Some(MUTED),
                  uri:   None,
               }],
            }],
            tint:   None,
         });
      }
      defer(Hook::Watch.into(), id);
      None
   }

   async fn deferred(_tag: Hook, id: u64) {
      let Some(message) = find_message(id).await else {
         return;
      };
      match pinned_field(&message.json()) {
         Some(pinned) => remember(Some(id), pinned),
         None => write(Level::Debug, &format!("pin state unknown for {id}")),
      }
   }
}
