use std::cell::RefCell;

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
   gateway::{
      Filter,
      Payload,
      Subscription,
      online_friends,
      subscribe,
   },
   host::{
      defer,
      sleep,
   },
   log::{
      Level,
      write,
   },
   stores::{
      Cell,
      sql,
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
use sunbird_sdk::{
   Event as Gateway,
   Slot,
};

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   Button,
   Presence,
}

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
   static HOOK: RefCell<Option<Subscription>> = const { RefCell::new(None) };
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

const SERVERS: &str = "SELECT count(*) FROM guilds";

async fn rows(query: &str) -> Option<Vec<Vec<Cell>>> {
   sql(query.to_owned(), Vec::new())
      .await
      .inspect_err(|err| write(Level::Warn, &format!("server-list-indicators: {err}")))
      .ok()
      .map(|rows| rows.rows)
}

async fn count_servers() -> Option<usize> {
   match rows(SERVERS).await?.first()?.first()? {
      Cell::Integer(count) => usize::try_from(*count).ok(),
      _ => None,
   }
}

async fn refresh() {
   let (friends, servers) = match Options::load().mode {
      Mode::Friends => (true, false),
      Mode::Servers => (false, true),
      Mode::Both => (true, true),
   };
   let mut lines = Vec::new();
   if friends {
      lines.push(
         online_friends().map_or_else(|| "? online".to_owned(), |n| format!("{n} online")),
      );
   }
   if servers {
      lines.push(match count_servers().await {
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
   grants: [gateway],
   settings: Options,
   description: "Shows online friend and server counts under Home in the desktop server list",
   version: "1.1.0",
   author: "hadros, Rini",
   tags: Hook,
)]
impl Plugin for ServerListIndicators {
   async fn init() -> Result<(), String> {
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      HOOK.set(subscribe(Hook::Presence.into(), Gateway::PresenceUpdate.name(), all).ok());
      let node = Node::create(Hook::Button.into(), &button("Counts".to_owned()))?;
      match mount(Slot::ServerList.name(), &node) {
         Ok(mounted) => {
            NODE.set(Some((node, mounted)));
            defer(0, 0);
         },
         Err(err) => {
            write(
               Level::Info,
               &format!(
                  "server-list-indicators: no server list button: {}",
                  err.name()
               ),
            );
         },
      }
      Ok(())
   }

   async fn deferred(_tag: Hook, _id: u64) {
      loop {
         refresh().await;
         sleep(30_000).await;
      }
   }

   async fn gateway_event(_tag: Hook, payload: &Payload) {
      // A friend's presence comes without a server, a member's with one.
      if payload.guild().is_none() {
         refresh().await;
      }
   }

   async fn ui_event(_tag: Hook, event: Event, _place: Place) {
      if matches!(event, Event::Press) {
         refresh().await;
      }
   }

   async fn setting_changed(_key: OptionsKey, _options: Options) {
      refresh().await;
   }
}
