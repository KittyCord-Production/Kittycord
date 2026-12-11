use std::cell::{
   Cell,
   RefCell,
};

use exports::sunbird::plugin::ui_handler;
use sunbird::plugin::{
   commands::{
      Argument,
      Command,
      Outcome,
      declare,
   },
   discord_write::{
      Write,
      WriteMethod,
      send,
   },
   host::{
      defer,
      sleep,
   },
   log::{
      Level,
      write,
   },
   types::{
      Icon,
      Place,
   },
   ui::{
      Button,
      ButtonStyle,
      Component,
      Mounted,
      Node,
      current_place,
      mount,
      toast,
   },
};
use sunbird_sdk::Slot;

const INTERVAL_MS: u32 = 8_000;

const KEYBOARD: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#000" fill-rule="evenodd" d="M3.5 4.5h17a2.5 2.5 0 0 1 2.5 2.5v10a2.5 2.5 0 0 1-2.5 2.5h-17A2.5 2.5 0 0 1 1 17V7a2.5 2.5 0 0 1 2.5-2.5ZM4 7.5h2v2H4Z M7.5 7.5h2v2h-2Z M11 7.5h2v2h-2Z M14.5 7.5h2v2h-2Z M18 7.5h2v2h-2Z M5.75 11h2v2h-2Z M9.25 11h2v2h-2Z M12.75 11h2v2h-2Z M16.25 11h2v2h-2Z M7 14.5h10v2H7Z"/></svg>"##;

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   Button,
   Slash,
   Loop,
}

struct Toggle {
   node:     Node,
   _mounted: Mounted,
}

thread_local! {
   static CHANNEL: Cell<Option<u64>> = const { Cell::new(None) };
   static RUN: Cell<u64> = const { Cell::new(0) };
   static BUTTON: RefCell<Option<Toggle>> = const { RefCell::new(None) };
   static SLASH: RefCell<Option<Command>> = const { RefCell::new(None) };
}

fn look(on: bool) -> Component {
   Component::Button(Button {
      label:    if on {
         "Ghost typing (on)".to_owned()
      } else {
         "Ghost typing (off)".to_owned()
      },
      icon:     Some(Icon::Svg(KEYBOARD.to_owned())),
      style:    ButtonStyle::Icon,
      active:   on,
      disabled: false,
   })
}

fn flip(channel: u64) -> bool {
   let on = CHANNEL.get() != Some(channel);
   CHANNEL.set(on.then_some(channel));
   RUN.set(RUN.get() + 1);
   BUTTON.with_borrow(|button| {
      if let Some(button) = button {
         let _ = button.node.update(&look(on));
      }
   });
   if on {
      defer(Hook::Loop.into(), RUN.get());
   }
   on
}

struct GhostTyping;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [discord_write],
   description: "Keeps your typing indicator showing in the channel you turn it on in, until you turn it off. It sends typing as you on a timer, so use it with care",
   version: "0.1.0",
   author: "Kittycord",
   enabled: false,
   tags: Hook,
)]
impl Plugin for GhostTyping {
   async fn init() -> Result<(), String> {
      let node = Node::create(Hook::Button.into(), &look(false))?;
      match mount(Slot::ComposerActions.name(), &node) {
         Ok(mounted) => {
            BUTTON.set(Some(Toggle {
               node,
               _mounted: mounted,
            }));
         },
         Err(err) => write(Level::Info, &format!("no composer button: {}", err.name())),
      }
      SLASH.set(
         declare(
            Hook::Slash.into(),
            "ghosttyping",
            "Keep your typing indicator on in this channel",
            None,
            &[],
         )
         .ok(),
      );
      Ok(())
   }

   async fn deferred(_tag: Hook, id: u64) {
      while RUN.get() == id {
         let Some(channel) = CHANNEL.get() else {
            return;
         };
         let _ = send(Write {
            method: WriteMethod::Post,
            path:   format!("/channels/{channel}/typing"),
            body:   None,
         })
         .await;
         sleep(INTERVAL_MS).await;
      }
   }

   async fn command_with(_tag: Hook, _arguments: Vec<Argument>, place: Place) -> Outcome {
      let Some(channel) = place.channel else {
         return Outcome::Reply("Open a channel first.".to_owned());
      };
      Outcome::Reply(
         if flip(channel) {
            "Ghost typing is on here."
         } else {
            "Ghost typing is off."
         }
         .to_owned(),
      )
   }

   async fn ui_event(_tag: Hook, event: ui_handler::Event, _place: Place) {
      if !matches!(event, ui_handler::Event::Press) {
         return;
      }
      match current_place().channel {
         Some(channel) => {
            toast(if flip(channel) {
               "Ghost typing is on here."
            } else {
               "Ghost typing is off."
            });
         },
         None => toast("Open a channel first."),
      }
   }
}
