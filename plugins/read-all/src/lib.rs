use std::cell::{
   Cell,
   RefCell,
};

use exports::sunbird::plugin::ui_handler;
use sunbird::plugin::{
   discord_write::mark_read,
   log::{
      Level,
      write,
   },
   stores::{
      self,
      sql,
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

fn plural(count: usize, word: &str) -> String {
   let ending = if count == 1 { "" } else { "s" };
   format!("{count} {word}{ending}")
}

/// The server, or `None` for a DM, of each channel with messages past its
/// read state or a mention in it.
const UNREAD: &str = "SELECT json_extract(CAST(c.v AS TEXT), '$.guild_id') FROM channels c JOIN \
                      read_states r ON r.k = substr(c.k, -20) WHERE CAST(json_extract(CAST(c.v AS \
                      TEXT), '$.last_message_id') AS INTEGER) > CAST(json_extract(CAST(r.v AS \
                      TEXT), '$.ack_message_id') AS INTEGER) OR json_extract(CAST(r.v AS TEXT), \
                      '$.mention_count') > 0";

/// Servers muted until a time still to come, or for good.
const MUTED: &str = "SELECT k FROM user_guild_settings WHERE json_extract(CAST(v AS TEXT), \
                     '$.muted') = 1 AND coalesce(json_extract(CAST(v AS TEXT), \
                     '$.mute_config.end_time'), '9') > strftime('%Y-%m-%dT%H:%M:%S', 'now')";

fn id(cell: &stores::Cell) -> Option<u64> {
   match cell {
      stores::Cell::Text(text) => text.parse().ok(),
      stores::Cell::Integer(id) => u64::try_from(*id).ok(),
      _ => None,
   }
}

async fn ids(query: &str) -> Result<Vec<Option<u64>>, String> {
   let rows = sql(query.to_owned(), Vec::new()).await?;
   Ok(rows
      .rows
      .iter()
      .map(|row| row.first().and_then(id))
      .collect())
}

async fn read_all() -> Result<(), String> {
   let unread = ids(UNREAD).await?;
   let dms = unread.iter().filter(|server| server.is_none()).count();
   let mut servers = unread.into_iter().flatten().collect::<Vec<u64>>();
   servers.sort_unstable();
   servers.dedup();

   let options = Options::load();
   let blacklist = options
      .blacklisted_guild_ids
      .split(',')
      .filter_map(|id| id.trim().parse::<u64>().ok())
      .collect::<Vec<_>>();
   let muted_servers = if options.include_muted {
      Vec::new()
   } else {
      ids(MUTED).await?.into_iter().flatten().collect()
   };
   let blacklisted = servers.iter().filter(|id| blacklist.contains(id)).count();
   let eligible = servers
      .iter()
      .copied()
      .filter(|id| !blacklist.contains(id) && !muted_servers.contains(id))
      .collect::<Vec<_>>();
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
   mark_read(eligible).await?;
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
   grants: [discord_write, gateway],
   settings: Options,
   description: "Adds a button under Home in the server list that marks every server as read (Desktop)",
   version: "1.2.0",
   author: "acasamit, toxin.zero",
)]
impl Plugin for ReadAll {
   async fn init() -> Result<(), String> {
      let node = Node::create(0, &look())?;
      match mount(Slot::ServerList.name(), &node) {
         Ok(mounted) => BUTTON.set(Some(mounted)),
         Err(err) => {
            write(
               Level::Info,
               &format!("read-all: no server list button: {}", err.name()),
            )
         },
      }
      Ok(())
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
