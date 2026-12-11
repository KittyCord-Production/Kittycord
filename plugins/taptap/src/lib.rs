use std::cell::RefCell;

use sunbird::plugin::{
   entities::Message,
   host::current_user,
   ui::{
      Gesture,
      Mounted,
      TapModifier,
      add_double_tap_with_modifier,
   },
};

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "reply",
      title = "Double-tap to reply",
      description = "Double-tap any message to start replying to it",
      default = true
   )]
   reply:    bool,
   #[setting(
      key = "editOwn",
      title = "Edit own messages",
      description = "Double-tap your own messages to edit them instead of replying",
      default = true
   )]
   edit_own: bool,
   #[setting(
      key = "modifier",
      title = "Required modifier",
      description = "Hold this key while double-clicking to reply or edit. Desktop only, Ctrl uses Command on macOS.",
      default = Modifier::None
   )]
   modifier: Modifier,
}

#[derive(Clone, Copy, sunbird_sdk::Choice)]
enum Modifier {
   #[choice(value = "none", label = "None")]
   None,
   #[choice(value = "ctrl", label = "Ctrl")]
   Ctrl,
   #[choice(value = "shift", label = "Shift")]
   Shift,
}

fn sync_taps(modifier: Modifier) -> Result<(), String> {
   let required = match modifier {
      Modifier::None => None,
      Modifier::Ctrl => Some(TapModifier::Ctrl),
      Modifier::Shift => Some(TapModifier::Shift),
   };
   let taps = add_double_tap_with_modifier(0, required).map_err(|err| err.name().to_owned())?;
   TAPS.set(Some(taps));
   Ok(())
}

thread_local! {
   static TAPS: RefCell<Option<Mounted>> = const { RefCell::new(None) };
}

struct Taptap;

#[sunbird_sdk::plugin(
   settings: Options,
   grants: [],
   description: "Double-tap a message to reply, or your own to edit",
   version: "1.2.0",
   author: "mantikafasi",
)]
impl Plugin for Taptap {
   async fn init() -> Result<(), String> {
      sync_taps(Options::load().modifier)
   }

   async fn setting_changed(key: OptionsKey, options: Options) {
      if matches!(key, OptionsKey::Modifier)
         && let Err(err) = sync_taps(options.modifier)
      {
         sunbird::plugin::log::write(sunbird::plugin::log::Level::Error, &err);
      }
   }

   fn double_tapped(_tag: u32, message: &Message) -> Option<Gesture> {
      let options = Options::load();
      let own = current_user().is_some_and(|me| {
         message
            .author()
            .and_then(|author| author.id())
            .is_some_and(|author| author == me)
      });
      if own && options.edit_own {
         Some(Gesture::Edit)
      } else {
         options.reply.then_some(Gesture::Reply)
      }
   }
}
