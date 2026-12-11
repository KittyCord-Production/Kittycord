use std::cell::{
   Cell,
   RefCell,
};

use exports::sunbird::plugin::ui_handler;
use sunbird::plugin::{
   discord_write::command,
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   json::Value,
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
      mount,
      toast,
   },
};
use sunbird_sdk::{
   Event,
   Slot,
};

// Vencord's gameActivityToggle icon.
const GAMEPAD: &str = "M3.06 20.4q-1.53 0-2.37-1.065T.06 16.74l1.26-9q.27-1.8 1.605-2.97T6.06 3.6h11.88q1.8 0 3.135 1.17t1.605 2.97l1.26 9q.21 1.53-.63 2.595T20.94 20.4q-.63 0-1.17-.225T18.78 19.5l-2.7-2.7H7.92l-2.7 2.7q-.45.45-.99.675t-1.17.225Zm14.94-7.2q.51 0 .855-.345T19.2 12q0-.51-.345-.855T18 10.8q-.51 0-.855.345T16.8 12q0 .51.345 .855T18 13.2Zm-2.4-3.6q.51 0 .855-.345T16.8 8.4q0-.51-.345-.855T15.6 7.2q-.51 0-.855.345T14.4 8.4q0 .51.345 .855T15.6 9.6ZM6.9 13.2h1.8v-2.1h2.1v-1.8h-2.1v-2.1h-1.8v2.1h-2.1v1.8h2.1v2.1Z";
const SLASH: &str = r##"<mask id="gap"><rect fill="#fff" width="24" height="24"/><path d="M23.27 4.73 19.27 .73 -.27 20.27 3.73 24.27Z"/></mask><path d="M22.7 2.7a1 1 0 0 0-1.4-1.4l-20 20a1 1 0 1 0 1.4 1.4Z"/>"##;

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   Press,
   Refresh,
}

thread_local! {
   /// None until Discord's value is read, and while a write is in flight.
   static SHOWN: Cell<Option<bool>> = const { Cell::new(None) };
   /// Bumped by each write, so a read that started before one is dropped.
   static WRITES: Cell<u32> = const { Cell::new(0) };
   static STATE: RefCell<Option<(Node, Mounted, Vec<Subscription>)>> = const { RefCell::new(None) };
}

/// The gamepad, slashed and red (like Vencord's) while activity is hidden.
fn button(shown: bool) -> Component {
   let (label, style, slash, mask) = if shown {
      ("Hide game activity", ButtonStyle::Icon, "", "")
   } else {
      ("Show game activity", ButtonStyle::Danger, SLASH, r#" mask="url(#gap)""#)
   };
   Component::Button(Button {
      label: label.to_owned(),
      icon: Some(Icon::Svg(format!(
         r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">{slash}<path{mask} d="{GAMEPAD}"/></svg>"#
      ))),
      style,
      active: false,
      disabled: false,
   })
}

/// Redraws from Discord's own copy of the setting.
async fn refresh() {
   let writes = WRITES.get();
   let Ok(settings) = command("get_settings".to_owned(), "{}".to_owned()).await else {
      return;
   };
   // Commands run off-thread and can finish out of order.
   if WRITES.get() != writes {
      return;
   }
   let Some(shown) = Value::parse(&settings)
      .and_then(|settings| settings.get("show_current_game"))
      .and_then(|shown| shown.boolean())
   else {
      return;
   };
   SHOWN.set(Some(shown));
   STATE.with_borrow(|state| {
      if let Some((node, ..)) = state {
         let _ = node.update(&button(shown));
      }
   });
}

struct GameActivityToggle;

#[sunbird_sdk::plugin(
   grants: [discord_write, gateway],
   description: "Adds a game activity button next to Mute button (Desktop)",
   version: "1.0.0",
   author: "yeongaori",
   platform: "desktop",
   tags: Hook,
)]
impl Plugin for GameActivityToggle {
   async fn init() -> Result<(), String> {
      let node = Node::create(Hook::Press.into(), &button(true))?;
      let mounted = mount(Slot::AccountActions.name(), &node)?;
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      // Builds without USER_SETTINGS_PROTO_UPDATE only catch outside changes at READY.
      let hooks = [Event::Ready, Event::UserSettingsProtoUpdate]
         .into_iter()
         .filter_map(|event| subscribe(Hook::Refresh.into(), event.name(), all).ok())
         .collect();
      STATE.set(Some((node, mounted, hooks)));
      refresh().await;
      Ok(())
   }

   async fn gateway_event(_tag: Hook, _payload: &Payload) {
      refresh().await;
   }

   async fn ui_event(_tag: Hook, event: ui_handler::Event, _place: Place) {
      if !matches!(event, ui_handler::Event::Press) {
         return;
      }
      // Unknown until the first read, and taken until this write is reread.
      let Some(shown) = SHOWN.take() else {
         return;
      };
      WRITES.set(WRITES.get().wrapping_add(1));
      let args = format!(r#"{{"key":"status.show_current_game","value":{}}}"#, !shown);
      match command("set_setting".to_owned(), args).await {
         Ok(_) => refresh().await,
         Err(err) => {
            SHOWN.set(Some(shown));
            toast(&format!("Could not change game activity ({err})"));
         },
      }
   }
}
