use std::cell::{
   Cell,
   RefCell,
};

use exports::sunbird::plugin::{
   discord_write_handler,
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
   entities::Body,
   host::running_on,
   log::{
      Level,
      write,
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
   },
};
use sunbird_sdk::{
   Api,
   Slot,
};

const KEY: &str = "enabled";

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "enabled",
      title = "Silent typing",
      description = "Keep others from seeing that you are typing",
      default = true
   )]
   enabled:     bool,
   #[setting(
      key = "show_button",
      title = "Chat bar button",
      description = "Show the Silent typing button in the chat bar",
      default = true
   )]
   show_button: bool,
}

// A filled glyph filling the chat bar's 20px box, a little past Mana's 16px
// since an outline reads lighter, or the same struck through with a gap cut
// around the line, as Discord draws its off states.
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

// Five keys, four keys offset under them, then the space bar.
const KEYBOARD: &str = concat!(
   "M3.5 4.5h17a2.5 2.5 0 0 1 2.5 2.5v10a2.5 2.5 0 0 1-2.5 2.5h-17A2.5 2.5 0 0 1 1 17V7a2.5 2.5 ",
   "0 0 1 2.5-2.5Z",
   "M4 7.5h2v2H4Z M7.5 7.5h2v2h-2Z M11 7.5h2v2h-2Z M14.5 7.5h2v2h-2Z M18 7.5h2v2h-2Z",
   "M5.75 11h2v2h-2Z M9.25 11h2v2h-2Z M12.75 11h2v2h-2Z M16.25 11h2v2h-2Z",
   "M7 14.5h10v2H7Z",
);

/// The composer button while it is drawn. Struck through while typing is
/// hidden, the way others see it.
fn look(on: bool) -> Component {
   let label = if on {
      "Silent typing (on)"
   } else {
      "Silent typing (off)"
   };
   Component::Button(Button {
      label:    label.to_owned(),
      icon:     Some(Icon::Svg(glyph(KEYBOARD, on))),
      style:    ButtonStyle::Icon,
      active:   on,
      disabled: false,
   })
}

fn mount_button(on: bool) -> Result<(), String> {
   if matches!(
      running_on(),
      Platform::Windows | Platform::Linux | Platform::Macos
   ) {
      let node = Node::create(0, &look(on))?;
      match mount(Slot::ComposerActions.name(), &node) {
         Ok(mounted) => {
            BUTTON.set(Some(Toggle {
               node,
               _mounted: mounted,
            }));
         },
         Err(err) => write(Level::Info, &format!("no composer button: {}", err.name())),
      }
   }
   Ok(())
}

/// The composer button and the mount that keeps it drawn.
struct Toggle {
   node:     Node,
   _mounted: Mounted,
}

thread_local! {
   static ON: Cell<bool> = const { Cell::new(true) };
   static BUTTON: RefCell<Option<Toggle>> = const { RefCell::new(None) };
   static TYPING: RefCell<Option<Interceptor>> = const { RefCell::new(None) };
}

fn set(on: bool) {
   ON.set(on);
   if let Err(err) = storage::set(KEY, if on { "true" } else { "false" }) {
      write(Level::Warn, &format!("saving {KEY}: {}", err.name()));
   }
   BUTTON.with_borrow(|button| {
      if let Some(button) = button {
         let _ = button.node.update(&look(on));
      }
   });
}

struct SilentTyping;

#[sunbird_sdk::plugin(
   settings: Options,
   grants: [discord_write],
   description: "Prevents Discord from sending typing indicators",
   version: "1.3.0",
   author: "mantikafasi, TANK-49",
)]
impl Plugin for SilentTyping {
   async fn init() -> Result<(), String> {
      let options = Options::load();
      ON.set(options.enabled);

      if options.show_button {
         mount_button(options.enabled)?;
      }

      TYPING.set(Some(intercept_requests(0, &Route {
         method:   Some(Method::Post),
         endpoint: Api::Typing.into(),
      })));
      Ok(())
   }

   fn discord_request(
      _tag: u32,
      _request: Request,
      _body: &Body,
   ) -> discord_write_handler::RequestVerdict {
      if ON.get() {
         discord_write_handler::RequestVerdict::Drop
      } else {
         discord_write_handler::RequestVerdict::Keep
      }
   }

   async fn setting_changed(_key: OptionsKey, options: Options) {
      set(options.enabled);

      let shown = BUTTON.with_borrow(|button| button.is_some());
      if options.show_button && !shown {
         let _ = mount_button(ON.get());
      } else if !options.show_button && shown {
         BUTTON.with_borrow_mut(|button| drop(button.take()));
      }
   }

   async fn ui_event(_tag: u32, event: ui_handler::Event, _place: Place) {
      if let ui_handler::Event::Press = event {
         set(!ON.get());
      }
   }
}
