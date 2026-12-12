use std::cell::{
   Cell,
   RefCell,
};

use exports::sunbird::plugin::voice_join_handler::Verdict;
use sunbird::plugin::{
   host,
   ui::{
      Mounted,
      hook_voice_join_requests,
      toast,
   },
};

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "windowMs",
      title = "Double-click window (ms)",
      description = "Maximum time between two clicks on the same voice channel to join it",
      default = 500.0
   )]
   window_ms: f64,
   #[setting(
      key = "showHint",
      title = "Show hint on single click",
      description = "Show a short toast when a single click on a voice channel is ignored",
      default = false
   )]
   show_hint: bool,
}

thread_local! {
   static HOOK: RefCell<Option<Mounted>> = const { RefCell::new(None) };
   /// The channel last clicked once, and when.
   static LAST_CLICK: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
}

struct DoubleClickVoiceChannel;

#[sunbird_sdk::plugin(
   platform: "desktop",
   settings: Options,
   grants: [],
   description: "Requires double-clicking a voice channel to join it instead of a single click",
   version: "0.1.0",
   author: "BitokuSH",
   // The first loader with the WIT function this calls.
   min_sunbird: "2026.12.11.1614",
)]
impl Plugin for DoubleClickVoiceChannel {
   async fn init() -> Result<(), String> {
      let hook = hook_voice_join_requests(0).map_err(|err| {
         format!(
            "voice channels still join on a single click here: {}",
            err.name()
         )
      })?;
      HOOK.set(Some(hook));
      Ok(())
   }

   fn voice_join_requested(_tag: u32, channel: u64) -> Verdict {
      let options = Options::load();
      let window = options.window_ms.clamp(1.0, 5_000.0) as u64;
      let now = host::now();
      // `host::now` is wall-clock time, so a clock set back never counts as a double click.
      let double = LAST_CLICK.take().is_some_and(|(last, at)| {
         last == channel && now.checked_sub(at).is_some_and(|elapsed| elapsed <= window)
      });
      if double {
         return Verdict::Keep;
      }
      LAST_CLICK.set(Some((channel, now)));
      if options.show_hint {
         toast("Double-click to join voice channel");
      }
      Verdict::Drop
   }
}
