use std::cell::RefCell;

use exports::sunbird::plugin::ui_handler;
use sunbird::plugin::{
   discord::{
      FavoritesError,
      favorite_gifs,
   },
   discord_write::{
      Write,
      WriteMethod,
      send,
   },
   host::now,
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
use sunbird_sdk::Slot;

const SHUFFLE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#000" d="M10.59 9.17 5.41 4 4 5.41l5.17 5.17 1.42-1.41zM14.5 4l2.04 2.04L4 18.59 5.41 20 17.96 7.46 20 9.5V4h-5.5zm.33 9.41-1.41 1.41 3.13 3.13L14.5 20H20v-5.5l-2.04 2.04-3.13-3.13z"/></svg>"##;

thread_local! {
   static BUTTON: RefCell<Option<(Node, Mounted)>> = const { RefCell::new(None) };
}

/// `text` as a JSON string.
fn quoted(text: &str) -> String {
   let mut out = String::with_capacity(text.len() + 2);
   out.push('"');
   for letter in text.chars() {
      match letter {
         '"' => out.push_str("\\\""),
         '\\' => out.push_str("\\\\"),
         letter if u32::from(letter) < 0x20 => {
            out.push_str(&format!("\\u{:04x}", u32::from(letter)))
         },
         letter => out.push(letter),
      }
   }
   out.push('"');
   out
}

async fn shuffle(channel: u64) -> Result<(), String> {
   let gifs = favorite_gifs().await.map_err(|err| {
      match err {
         FavoritesError::NoSessionYet => "Discord isn't signed in yet",
         FavoritesError::Network => "Couldn't reach Discord for your favorites",
         FavoritesError::Unreadable => "Couldn't read your favorite GIFs",
      }
      .to_owned()
   })?;
   if gifs.is_empty() {
      toast("No favorite GIFs yet");
      return Ok(());
   }
   // Presses are seconds apart, so the clock picks as well as a generator.
   let pick = usize::try_from(now() % gifs.len() as u64).unwrap_or_default();
   let response = send(Write {
      method: WriteMethod::Post,
      path:   format!("/channels/{channel}/messages"),
      body:   Some(format!("{{\"content\":{}}}", quoted(&gifs[pick].url))),
   })
   .await
   .map_err(|err| format!("Couldn't send the GIF ({})", err.name()))?;
   if !(200..300).contains(&response.status) {
      return Err(format!("Discord refused the GIF ({})", response.status));
   }
   Ok(())
}

struct GifShuffle;

#[sunbird_sdk::plugin(
   grants: [discord_write],
   description: "Adds a button to the GIF picker that sends a random favorite GIF",
   version: "0.1.0",
   author: "amaanq",
   // The first loader with the WIT function this calls.
   min_sunbird: "2026.12.11.0121",
)]
impl Plugin for GifShuffle {
   async fn init() -> Result<(), String> {
      let node = Node::create(
         0,
         &Component::Button(Button {
            label:    "Send a random favorite GIF".to_owned(),
            icon:     Some(Icon::Svg(SHUFFLE.to_owned())),
            style:    ButtonStyle::Icon,
            active:   false,
            disabled: false,
         }),
      )?;
      match mount(Slot::GifPicker.name(), &node) {
         Ok(mounted) => BUTTON.set(Some((node, mounted))),
         Err(err) => {
            write(
               Level::Info,
               &format!("no GIF picker button: {}", err.name()),
            )
         },
      }
      Ok(())
   }

   async fn ui_event(_tag: u32, event: ui_handler::Event, place: Place) {
      if !matches!(event, ui_handler::Event::Press) {
         return;
      }
      let Some(channel) = place.channel else {
         toast("Open a channel first");
         return;
      };
      if let Err(err) = shuffle(channel).await {
         write(Level::Warn, &format!("sending a favorite GIF: {err}"));
         toast(&err);
      }
   }
}
