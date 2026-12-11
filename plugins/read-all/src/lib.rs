use std::cell::{
   Cell,
   RefCell,
};

use exports::sunbird::plugin::ui_handler;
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

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "includeMuted",
      title = "Include muted servers",
      description = "When off, muted servers are skipped",
      default = true
   )]
   include_muted:         bool,
   #[setting(
      key = "blacklistedGuildIds",
      title = "Blacklisted server IDs",
      description = "Comma-separated server IDs to skip",
      default = ""
   )]
   blacklisted_guild_ids: String,
}

#[derive(sunbird_sdk::ToJson)]
struct Args {
   guild_ids: Vec<String>,
}

#[derive(sunbird_sdk::ToJson)]
struct GuildArg {
   guild_id: String,
}

thread_local! {
   static BUTTON: RefCell<Option<Mounted>> = const { RefCell::new(None) };
   static BUSY: Cell<bool> = const { Cell::new(false) };
}

fn look() -> Component {
   Component::Button(Button {
      label:    "Read All".to_owned(),
      icon:     None,
      style:    ButtonStyle::Secondary,
      active:   false,
      disabled: false,
   })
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

fn plural(count: usize, word: &str) -> String {
   let ending = if count == 1 { "" } else { "s" };
   format!("{count} {word}{ending}")
}

async fn is_muted(guild_id: &str) -> Result<bool, String> {
   let args = GuildArg {
      guild_id: guild_id.to_owned(),
   }
   .to_json();
   let raw = command("guild_mute_settings".to_owned(), args).await?;
   let state = Value::parse(&raw)
      .ok_or("mute settings are not JSON")?
      .get("state");
   let flag = |name: &str| {
      state
         .as_ref()
         .and_then(|state| state.get(name))
         .and_then(|value| value.boolean())
   };
   Ok(flag("muted") == Some(true) && flag("expired") != Some(true))
}

async fn read_all() -> Result<(), String> {
   // `list_unread_channels` leaves out muted channels and servers, pinged or
   // not, so it cannot say which servers to mark.
   let raw = command("list_guilds".to_owned(), "{}".to_owned()).await?;
   let servers = Value::parse(&raw)
      .ok_or("servers are not JSON")?
      .items()
      .into_iter()
      .filter(|server| {
         let unread = server.get("unread").and_then(|unread| unread.boolean()) == Some(true);
         unread
            || server
               .get("mentions")
               .and_then(|mentions| mentions.unsigned())
               .is_some_and(|mentions| mentions > 0)
      })
      .filter_map(|server| server.get("id")?.text())
      .collect::<Vec<String>>();

   let raw = command("list_unread_channels".to_owned(), "{}".to_owned()).await?;
   let dms = Value::parse(&raw)
      .ok_or("unread channels are not JSON")?
      .items()
      .iter()
      .filter(|entry| {
         entry
            .get("guild_id")
            .and_then(|id| id.text())
            .is_none_or(|id| id.is_empty())
      })
      .count();

   let options = Options::load();
   let blacklist = options
      .blacklisted_guild_ids
      .split(',')
      .map(str::trim)
      .filter(|id| !id.is_empty())
      .collect::<Vec<_>>();
   let candidates = servers
      .iter()
      .filter(|id| !blacklist.contains(&id.as_str()))
      .cloned()
      .collect::<Vec<_>>();
   let blacklisted = servers.len() - candidates.len();

   let mut eligible = Vec::with_capacity(candidates.len());
   for guild_id in candidates {
      if options.include_muted || !is_muted(&guild_id).await? {
         eligible.push(guild_id);
      }
   }
   let muted = servers.len() - blacklisted - eligible.len();

   let skipped = [(blacklisted, "blacklisted"), (muted, "muted")]
      .into_iter()
      .filter(|&(count, _)| count > 0)
      .map(|(count, why)| format!("{count} {why}"))
      .collect::<Vec<_>>()
      .join(", ");

   if eligible.is_empty() {
      if !skipped.is_empty() {
         toast(&format!("No servers marked as read ({skipped})"));
      } else if dms > 0 {
         toast(&format!(
            "No unread servers ({} left untouched)",
            plural(dms, "unread DM")
         ));
      } else {
         toast("No unread servers");
      }
      return Ok(());
   }

   let count = eligible.len();
   command(
      "ack_guilds".to_owned(),
      Args {
         guild_ids: eligible,
      }
      .to_json(),
   )
   .await?;
   let suffix = if skipped.is_empty() {
      String::new()
   } else {
      format!(" ({skipped} skipped)")
   };
   toast(&format!(
      "Marked {} as read{suffix}",
      plural(count, "server")
   ));
   Ok(())
}

struct ReadAll;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [discord_write],
   settings: Options,
   description: "Adds a button under Home in the server list that marks every server as read (Desktop)",
   version: "1.1.1",
   author: "acasamit, toxin.zero",
)]
impl Plugin for ReadAll {
   async fn init() -> Result<(), String> {
      defer(0, 0);
      Ok(())
   }

   async fn deferred(_tag: u32, _id: u64) {
      if !commands_ready().await {
         write(Level::Info, "read-all: this Discord build has no command layer");
         return;
      }
      let Ok(node) = Node::create(0, &look()) else {
         return;
      };
      match mount(Slot::ServerList.name(), &node) {
         Ok(mounted) => BUTTON.set(Some(mounted)),
         Err(err) => {
            write(
               Level::Info,
               &format!("read-all: no server list button: {}", err.name()),
            )
         },
      }
   }

   async fn ui_event(_tag: u32, event: ui_handler::Event, _place: sunbird::plugin::types::Place) {
      if !matches!(event, ui_handler::Event::Press) || BUSY.replace(true) {
         return;
      }
      if let Err(err) = read_all().await {
         write(Level::Warn, &format!("read-all: {err}"));
         toast("Couldn't mark servers as read");
      }
      BUSY.set(false);
   }
}
