//! Asks the client for each place a plugin can put something and says in the
//! log which ones it got, then which of them Discord drew or sent a press to.
//!
//! `plugin-harness probe <host:port> canary` reads those lines off a running
//! client, so a place whose hook no longer lands on a Discord build shows up
//! by name. It draws nothing itself, and its buttons do nothing.

use std::cell::RefCell;

use exports::sunbird::plugin::ui_handler;
use sunbird::plugin::{
   entities::Message,
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   log::{
      Level,
      write,
   },
   stores::sql,
   types::Place,
   ui::{
      Action,
      Button,
      ButtonStyle,
      Choice,
      Component,
      Decorator,
      MessageAction,
      Mounted,
      Node,
      Rendered,
      add_message_action,
      decorate,
      mount,
   },
};
use sunbird_sdk::{
   Decoration,
   Event,
   Slot,
};

const SLOTS: [Slot; 5] = [
   Slot::ComposerActions,
   Slot::AccountActions,
   Slot::HeaderActions,
   Slot::ServerList,
   Slot::GifPicker,
];

const DECORATIONS: [Decoration; 9] = [
   Decoration::MessageContent,
   Decoration::MessageContentMarkup,
   Decoration::MessageHeader,
   Decoration::MessageText,
   Decoration::MemberName,
   Decoration::AuthorName,
   Decoration::ChannelStart,
   Decoration::ChannelEnd,
   Decoration::ServerTooltip,
];

/// Tags below this are an index into [`DECORATIONS`], and from it on into
/// [`SLOTS`].
const BUTTONS: u32 = 100;
const GATEWAY: u32 = 200;

#[derive(Default)]
struct Held {
   _buttons:    Vec<(Node, Mounted)>,
   _decorators: Vec<Decorator>,
   _action:     Option<Action>,
   _heard:      Option<Subscription>,
   /// What was said already, so each line is logged once.
   said:        Vec<String>,
}

thread_local! {
   static HELD: RefCell<Held> = RefCell::new(Held::default());
}

fn say(line: String) {
   let new = HELD.with_borrow_mut(|held| {
      let new = !held.said.contains(&line);
      if new {
         held.said.push(line.clone());
      }
      new
   });
   if new {
      write(Level::Info, &format!("canary: {line}"));
   }
}

fn asked<T>(place: &str, got: Result<T, String>) -> Option<T> {
   match got {
      Ok(got) => {
         say(format!("got {place}"));
         Some(got)
      },
      Err(why) => {
         say(format!("refused {place}: {why}"));
         None
      },
   }
}

fn button(at: usize, slot: Slot) -> Result<(Node, Mounted), String> {
   let tag = BUTTONS + u32::try_from(at).unwrap_or(0);
   let node = Node::create(
      tag,
      &Component::Button(Button {
         label:    "Canary".to_owned(),
         icon:     None,
         style:    ButtonStyle::Secondary,
         active:   false,
         disabled: false,
      }),
   )
   .map_err(|err| err.name().to_owned())?;
   let mounted = mount(slot.name(), &node).map_err(|err| err.name().to_owned())?;
   Ok((node, mounted))
}

struct Canary;

#[sunbird_sdk::plugin(
   grants: [gateway],
   description: "Reports which plugin surfaces this Discord build still has, for Sunbird's own checks",
   version: "0.1.0",
   author: "amaanq",
   enabled: false,
   unlisted: true,
)]
impl Plugin for Canary {
   async fn init() -> Result<(), String> {
      let mut held = Held::default();
      for (at, slot) in SLOTS.into_iter().enumerate() {
         held._buttons.extend(asked(slot.name(), button(at, slot)));
      }
      for (at, decoration) in DECORATIONS.into_iter().enumerate() {
         let tag = u32::try_from(at).unwrap_or(0);
         let got = decorate(tag, decoration.name(), 0).map_err(|err| err.name().to_owned());
         held._decorators.extend(asked(decoration.name(), got));
      }
      held._action = asked(
         "message-action",
         add_message_action(0, &MessageAction {
            row:         Choice {
               label:  "Canary".to_owned(),
               icon:   None,
               danger: false,
            },
            priority:    0,
            conditional: false,
            children:    Vec::new(),
         })
         .map_err(|err| err.name().to_owned()),
      );
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      held._heard = asked(
         "gateway",
         subscribe(GATEWAY, Event::MessageCreate.name(), all).map_err(|err| err.name().to_owned()),
      );

      let said = HELD.with_borrow_mut(|said| std::mem::take(&mut said.said));
      held.said = said;
      HELD.set(held);

      let rows = sql("SELECT k FROM meta WHERE k = 'me'".to_owned(), Vec::new()).await;
      asked("cache", rows.map(|rows| rows.rows.len()));
      Ok(())
   }

   async fn gateway_event(_tag: u32, _payload: &Payload) {
      say("heard gateway".to_owned());
   }

   async fn ui_event(tag: u32, event: ui_handler::Event, _place: Place) {
      let slot = tag
         .checked_sub(BUTTONS)
         .and_then(|at| SLOTS.get(at as usize));
      if let (Some(slot), ui_handler::Event::Press) = (slot, event) {
         say(format!("pressed {}", slot.name()));
      }
   }

   fn render(tag: u32, _id: u64) -> Option<Rendered> {
      if let Some(decoration) = DECORATIONS.get(tag as usize) {
         say(format!("drew {}", decoration.name()));
      }
      None
   }

   async fn message_action(_tag: u32, _child: Option<u32>, _message: &Message) {
      say("pressed message-action".to_owned());
   }
}
