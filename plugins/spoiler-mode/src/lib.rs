use std::cell::RefCell;

use exports::sunbird::plugin::{
   discord_write_handler,
   messages_handler,
   ui_handler,
};
use sunbird::plugin::{
   discord::{
      Interceptor,
      Method,
      Request,
      Route,
   },
   discord_write::intercept_requests,
   entities::{
      Body,
      Message,
   },
   host::running_on,
   log::{
      Level,
      write,
   },
   messages::{
      SendHook,
      hook_send,
   },
   storage,
   types::{
      Icon,
      Place,
      Platform,
   },
   ui::{
      Button,
      ButtonStyle,
      Component,
      Mounted,
      Node,
      mount,
      toast,
   },
};
use sunbird_sdk::{
   Api,
   Slot,
};

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "enabled",
      title = "Spoiler mode",
      description = "Wrap outgoing messages and attachments in spoilers automatically",
      default = false
   )]
   enabled: bool,
}

const KEY: &str = "enabled";
const LIMIT: usize = 2000;
const EYE: &str = concat!(
   "M12 4.5C6.9 4.5 3 7.9 1.3 11.3a1.6 1.6 0 0 0 0 1.4C3 16.1 6.9 19.5 12 19.5s9-3.4 10.7-6.8a1.6 \
    1.6 0 0 0 0-1.4C21 7.9 17.1 4.5 12 4.5Z",
   "M12 16.5a4.5 4.5 0 1 1 0-9 4.5 4.5 0 0 1 0 9Z",
   "M12 14.5a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5Z",
);

fn glyph(path: &str, struck: bool) -> String {
   let (open, line) = if struck {
      (
         r##"<defs><mask id="cut"><rect width="24" height="24" fill="#fff"/><path d="M3 3 21 21" stroke="#000" stroke-width="5" stroke-linecap="round"/></mask></defs><g mask="url(#cut)">"##,
         r##"<path d="M3 3 21 21" stroke="#000" stroke-width="2" stroke-linecap="round"/>"##,
      )
   } else {
      ("<g>", "")
   };
   format!(
      r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><g>{open}<path fill="#000" fill-rule="evenodd" d="{path}"/></g>{line}</g></svg>"##
   )
}

fn desktop() -> bool {
   matches!(
      running_on(),
      Platform::Windows | Platform::Linux | Platform::Macos
   )
}

fn icon(on: bool) -> Icon {
   if desktop() {
      Icon::Svg(glyph(EYE, !on))
   } else {
      Icon::Mana("ImageSpoiler".to_owned())
   }
}

fn look(on: bool) -> Component {
   let label = if on {
      "Spoiler mode (on)"
   } else {
      "Spoiler mode (off)"
   };
   Component::Button(Button {
      label:    label.to_owned(),
      icon:     Some(icon(on)),
      style:    ButtonStyle::Icon,
      active:   on,
      disabled: false,
   })
}

fn wrap_text(text: &str) -> Option<String> {
   if text.trim().is_empty() || text.contains("||") {
      return None;
   }
   if text.len() + 4 > LIMIT {
      toast("Message too long to wrap in spoilers");
      return None;
   }
   Some(format!("||{text}||"))
}

fn spoilerize(message: &Message) {
   if let Some(content) = message.content()
      && let Some(wrapped) = wrap_text(&content)
   {
      let _ = message.set_content(&wrapped);
   }
   for attachment in message.attachments() {
      let Some(filename) = attachment.filename() else {
         continue;
      };
      if !filename.starts_with("SPOILER_") {
         let _ = attachment.set_filename(&format!("SPOILER_{filename}"));
      }
   }
}

struct Toggle {
   node:     Node,
   _mounted: Mounted,
}

struct Hooks {
   _send:        SendHook,
   _interceptor: Interceptor,
}

struct State {
   on:     bool,
   button: Option<Toggle>,
   hooks:  Option<Hooks>,
}

impl State {
   fn set(&mut self, on: bool) {
      self.on = on;
      if let Err(err) = storage::set(KEY, if on { "true" } else { "false" }) {
         write(Level::Warn, &format!("saving {KEY}: {}", err.name()));
      }
      if let Some(button) = &self.button {
         let _ = button.node.update(&look(on));
      }
   }
}

thread_local! {
   static STATE: RefCell<State> = const { RefCell::new(State {
      on:     false,
      button: None,
      hooks:  None,
   }) };
}

struct SpoilerMode;

#[sunbird_sdk::plugin(settings: Options, grants: [discord_write, messages], description: "Adds a toggle to automatically spoiler everything you send", version: "1.4.0", author: "cmdr-chara")]
impl Plugin for SpoilerMode {
   async fn init() -> Result<(), String> {
      let saved = storage::get(KEY).is_some_and(|json| json == "true");
      let on = Options::load().enabled || saved;
      STATE.with_borrow_mut(|state| state.on = on);

      let node = Node::create(0, &look(on))?;
      match mount(Slot::ComposerActions.name(), &node) {
         Ok(mounted) => {
            STATE.with_borrow_mut(|state| {
               state.button = Some(Toggle {
                  node,
                  _mounted: mounted,
               });
            });
         },
         Err(err) => write(Level::Info, &format!("no composer button: {}", err.name())),
      }

      STATE.with_borrow_mut(|state| {
         state.hooks = Some(Hooks {
            _send:        hook_send(0),
            _interceptor: intercept_requests(0, &Route {
               method:   Some(Method::Post),
               endpoint: Api::Messages.into(),
            }),
         });
      });
      Ok(())
   }

   fn send(_tag: u32, text: String, _place: Place) -> messages_handler::Verdict {
      let on = STATE.with_borrow(|state| state.on);
      if !on {
         return messages_handler::Verdict::Keep;
      }
      match wrap_text(&text) {
         Some(wrapped) => messages_handler::Verdict::Replace(wrapped),
         None => messages_handler::Verdict::Keep,
      }
   }

   fn discord_request(
      _tag: u32,
      _request: Request,
      body: &Body,
   ) -> discord_write_handler::RequestVerdict {
      let on = STATE.with_borrow(|state| state.on);
      if !on {
         return discord_write_handler::RequestVerdict::Keep;
      }
      for message in body.messages() {
         spoilerize(&message);
      }
      discord_write_handler::RequestVerdict::Keep
   }

   async fn setting_changed(_key: OptionsKey, options: Options) {
      STATE.with_borrow_mut(|state| state.set(options.enabled));
   }

   async fn ui_event(_tag: u32, event: ui_handler::Event, _place: Place) {
      if let ui_handler::Event::Press = event {
         let on = STATE.with_borrow(|state| state.on);
         STATE.with_borrow_mut(|state| state.set(!on));
      }
   }
}
