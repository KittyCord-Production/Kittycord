use phoenix_runtime::MountSlot;
use plugin_harness::{
   Api,
   scenario,
};

const GIF: &str = "https://tenor.com/view/cat-1";

scenario!(sends_the_only_favorite, |app| {
   app.favorite_gif(GIF);
   let channel = app.dm().open();
   let send = Api::SendMessage {
      channel: channel.id(),
      content: GIF.to_owned(),
   };
   app.reply(send.clone(), 200);

   app.button(MountSlot::GifPicker).press();

   assert_eq!(app.requests(), [send]);
   assert_eq!(app.toasts(), [""; 0]);
});

scenario!(says_when_there_are_no_favorites, |app| {
   let _channel = app.dm().open();

   app.button(MountSlot::GifPicker).press();

   assert_eq!(app.requests(), []);
   assert_eq!(app.toasts(), ["No favorite GIFs yet"]);
});

scenario!(asks_for_a_channel_first, |app| {
   app.favorite_gif(GIF);

   app.button(MountSlot::GifPicker).press();

   assert_eq!(app.requests(), []);
   assert_eq!(app.toasts(), ["Open a channel first"]);
});

scenario!(says_when_discord_refuses, |app| {
   app.favorite_gif(GIF);
   let channel = app.dm().open();
   app.reply(
      Api::SendMessage {
         channel: channel.id(),
         content: GIF.to_owned(),
      },
      403,
   );

   app.button(MountSlot::GifPicker).press();

   assert_eq!(app.toasts(), ["Discord refused the GIF (403)"]);
});
