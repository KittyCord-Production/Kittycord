use std::cell::RefCell;

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
   discord_write::command,
   host::{
      defer,
      sleep,
   },
   json::Value,
   log::{
      Level,
      write,
   },
   types::Place,
   ui::{
      Button,
      ButtonStyle,
      Component,
      Mounted,
      Node,
      mount,
   },
};
use sunbird_sdk::Slot;

#[derive(Clone, Copy, sunbird_sdk::Choice)]
enum Mode {
   #[choice(value = "friends", label = "Online friends")]
   Friends,
   #[choice(value = "servers", label = "Servers")]
   Servers,
   #[choice(value = "both", label = "Online friends and servers")]
   Both,
}

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(key = "mode", title = "Show in server list", default = Mode::Friends)]
   mode: Mode,
}

thread_local! {
   static NODE: RefCell<Option<(Node, Mounted)>> = const { RefCell::new(None) };
}

fn button(label: String) -> Component {
   Component::Button(Button {
      label,
      icon: None,
      style: ButtonStyle::Secondary,
      active: false,
      disabled: false,
   })
}

async fn count(name: &str, args: &str) -> Option<usize> {
   let raw = command(name.to_owned(), args.to_owned())
      .await
      .inspect_err(|err| write(Level::Warn, &format!("server-list-indicators: {err}")))
      .ok()?;
   Some(Value::parse(&raw)?.items().len())
}

async fn commands_ready() -> bool {
   for _ in 0..20 {
      if command("list_guilds".to_owned(), "{}".to_owned()).await.is_ok() {
         return true;
      }
      sleep(3_000).await;
   }
   false
}

async fn refresh() {
   let (friends, servers) = match Options::load().mode {
      Mode::Friends => (true, false),
      Mode::Servers => (false, true),
      Mode::Both => (true, true),
   };
   let mut lines = Vec::new();
   if friends {
      let online = count("list_relationships", r#"{"filter":"online"}"#).await;
      lines.push(online.map_or_else(|| "? online".to_owned(), |n| format!("{n} online")));
   }
   if servers {
      lines.push(match count("list_guilds", "{}").await {
         Some(1) => "1 server".to_owned(),
         Some(n) => format!("{n} servers"),
         None => "? servers".to_owned(),
      });
   }
   NODE.with_borrow(|node| {
      if let Some((node, _)) = node
         && let Err(err) = node.update(&button(lines.join("\n")))
      {
         write(Level::Warn, &format!("server-list-indicators: {err}"));
      }
   });
}

struct ServerListIndicators;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [discord_write],
   settings: Options,
   description: "Shows online friend and server counts under Home in the desktop server list",
   version: "1.0.0",
   author: "hadros, Rini",
)]
impl Plugin for ServerListIndicators {
   async fn init() -> Result<(), String> {
      defer(0, 0);
      Ok(())
   }

   async fn deferred(_tag: u32, _id: u64) {
      if !commands_ready().await {
         write(
            Level::Info,
            "server-list-indicators: this Discord build has no command layer",
         );
         return;
      }
      let Ok(node) = Node::create(0, &button("Counts".to_owned())) else {
         return;
      };
      match mount(Slot::ServerList.name(), &node) {
         Ok(mounted) => NODE.set(Some((node, mounted))),
         Err(err) => {
            write(
               Level::Info,
               &format!(
                  "server-list-indicators: no server list button: {}",
                  err.name()
               ),
            );
            return;
         },
      }
      loop {
         refresh().await;
         sleep(30_000).await;
      }
   }

   async fn ui_event(_tag: u32, event: Event, _place: Place) {
      if matches!(event, Event::Press) {
         refresh().await;
      }
   }

   async fn setting_changed(_key: OptionsKey, _options: Options) {
      refresh().await;
   }
}
