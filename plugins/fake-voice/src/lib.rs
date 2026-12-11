use std::cell::{
   Cell,
   RefCell,
};

use exports::sunbird::plugin::{
   gateway_send_handler::Verdict,
   ui_handler,
};
use sunbird::plugin::{
   gateway_send::{
      SendHook,
      intercept,
   },
   json::Value,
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
      mount,
      toast,
   },
};
use sunbird_sdk::{
   SendOp,
   Slot,
};

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "mute",
      title = "Fake mute",
      description = "Others see you muted while your microphone keeps working.",
      default = true
   )]
   mute:   bool,
   #[setting(
      key = "deafen",
      title = "Fake deafen",
      description = "Others see you deafened while you keep hearing them.",
      default = true
   )]
   deafen: bool,
   #[setting(
      key = "camera",
      title = "Fake camera",
      description = "Others see your camera as on.",
      default = false
   )]
   camera: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   Button,
   Voice,
}

struct Toggle {
   node:     Node,
   _mounted: Mounted,
}

thread_local! {
   static ON: Cell<bool> = const { Cell::new(false) };
   static BUTTON: RefCell<Option<Toggle>> = const { RefCell::new(None) };
   static SEND: RefCell<Option<SendHook>> = const { RefCell::new(None) };
}

fn look(on: bool) -> Component {
   Component::Button(Button {
      label:    if on {
         "Fake voice (on)".to_owned()
      } else {
         "Fake voice (off)".to_owned()
      },
      icon:     Some(Icon::Mana("EyeSlash".to_owned())),
      style:    ButtonStyle::Icon,
      active:   on,
      disabled: false,
   })
}

fn faked(d: &str, options: &Options) -> Option<String> {
   let json = Value::parse(d)?;
   json.get("channel_id")?.unsigned()?;
   let mut changed = false;
   for (key, wanted) in [
      ("self_mute", options.mute),
      ("self_deaf", options.deafen),
      ("self_video", options.camera),
   ] {
      if wanted && json.get(key).and_then(|value| value.boolean()) != Some(true) {
         changed |= json.set(key, "true");
      }
   }
   changed.then(|| json.to_text())
}

struct FakeVoice;

#[sunbird_sdk::plugin(
   platform: "desktop",
   settings: Options,
   grants: [gateway_send],
   description: "Shows you as muted, deafened or with your camera on to others while you keep talking and listening. Use the button next to Mute",
   version: "0.1.0",
   author: "Kittycord",
   enabled: false,
   tags: Hook,
)]
impl Plugin for FakeVoice {
   async fn init() -> Result<(), String> {
      let send = intercept(Hook::Voice.into(), SendOp::VoiceStateUpdate.op())
         .map_err(|err| format!("voice updates can't be changed: {err:?}"))?;
      SEND.set(Some(send));
      let node = Node::create(Hook::Button.into(), &look(false))?;
      match mount(Slot::AccountActions.name(), &node) {
         Ok(mounted) => {
            BUTTON.set(Some(Toggle {
               node,
               _mounted: mounted,
            }));
         },
         Err(err) => write(Level::Warn, &format!("no account button: {}", err.name())),
      }
      Ok(())
   }

   fn gateway_send(_tag: Hook, _op: u32, d: String) -> Verdict {
      if !ON.get() {
         return Verdict::Keep;
      }
      faked(&d, &Options::load()).map_or(Verdict::Keep, Verdict::Replace)
   }

   async fn ui_event(_tag: Hook, event: ui_handler::Event, _place: Place) {
      if !matches!(event, ui_handler::Event::Press) {
         return;
      }
      let on = !ON.get();
      ON.set(on);
      BUTTON.with_borrow(|button| {
         if let Some(button) = button {
            let _ = button.node.update(&look(on));
         }
      });
      toast(if on {
         "Fake voice is on. Mute and unmute once so others see it."
      } else {
         "Fake voice is off. Mute and unmute once so others see your real state."
      });
   }
}
