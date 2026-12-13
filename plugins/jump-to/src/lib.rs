use std::cell::RefCell;

use sunbird::plugin::{
   log::{
      Level,
      write,
   },
   stores::{
      Cell,
      sql,
   },
   ui::{
      Action,
      Choice,
      MenuAction,
      MenuTarget,
      add_menu_action,
      copy,
      open_url,
      toast,
   },
};

const FIRST: u32 = 0;
const LAST: u32 = 1;

fn pad(id: u64) -> String {
   format!("{id:020}")
}

fn unpad(part: &str) -> u64 {
   part.trim_start_matches('0').parse().unwrap_or(0)
}

fn link(guild: Option<u64>, channel: u64, message: u64) -> String {
   match guild {
      Some(guild) if guild != 0 => format!("discord://-/channels/{guild}/{channel}/{message}"),
      _ => format!("discord://-/channels/@me/{channel}/{message}"),
   }
}

fn cell_text(cell: Option<&Cell>) -> Option<String> {
   match cell? {
      Cell::Text(text) if !text.is_empty() => Some(text.clone()),
      Cell::Blob(bytes) => String::from_utf8(bytes.clone()).ok().filter(|text| !text.is_empty()),
      _ => None,
   }
}

async fn guild_of(channel: u64) -> Option<u64> {
   let rows = sql(
      "SELECT k FROM channels WHERE k LIKE ? LIMIT 1".to_owned(),
      vec![format!("%:{}", pad(channel))],
   )
   .await
   .ok()?;
   Some(unpad(cell_text(rows.rows.first()?.first())?.split(':').next()?)).filter(|guild| *guild != 0)
}

async fn message_edge(channel: u64, first: bool) -> Option<u64> {
   let order = if first { "ASC" } else { "DESC" };
   let query = format!(
      "SELECT k FROM messages WHERE substr(k, 1, 20) = ? ORDER BY substr(k, 22) {order} LIMIT 1"
   );
   let rows = sql(query, vec![pad(channel)]).await.ok()?;
   let key = cell_text(rows.rows.first()?.first())?;
   let id = unpad(key.split(':').nth(1)?);
   (id != 0).then_some(id)
}

thread_local! {
   static MENU: RefCell<Vec<Action>> = const { RefCell::new(Vec::new()) };
}

fn row(tag: u32, label: &str) -> Result<Action, String> {
   add_menu_action(tag, MenuTarget::Channel, &MenuAction {
      row:         Choice {
         label:  label.to_owned(),
         icon:   None,
         danger: false,
      },
      priority:    0,
      conditional: false,
      children:    Vec::new(),
   })
   .map_err(|err| format!("no menu row on channels: {}", err.name()))
}

struct JumpTo;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [gateway],
   description: "Jump to the first or last message of a channel or DM from its right click menu",
   version: "0.1.0",
   author: "Kittycord",
)]
impl Plugin for JumpTo {
   async fn init() -> Result<(), String> {
      let actions = [row(FIRST, "Jump to first message"), row(LAST, "Jump to last message")]
         .into_iter()
         .collect::<Result<Vec<_>, _>>()?;
      MENU.set(actions);
      Ok(())
   }

   async fn menu_action(tag: u32, _child: Option<u32>, target: MenuTarget, id: u64) {
      if target != MenuTarget::Channel {
         return;
      }
      match message_edge(id, tag == FIRST).await {
         Some(message) => {
            let guild = guild_of(id).await;
            if open_url(&link(guild, id, message)).is_err() {
               write(Level::Warn, "could not open the jump link");
               copy(&format!(
                  "https://discord.com/channels/{}/{id}/{message}",
                  guild.map_or_else(|| "@me".to_owned(), |guild| guild.to_string())
               ));
               toast("Link copied.");
            }
         },
         None => toast("No messages are cached for this channel yet."),
      }
   }
}

#[cfg(test)]
mod tests {
   use super::{
      link,
      unpad,
   };

   #[test]
   fn builds_guild_and_dm_links() {
      assert_eq!(link(Some(1), 2, 3), "discord://-/channels/1/2/3");
      assert_eq!(link(None, 2, 3), "discord://-/channels/@me/2/3");
      assert_eq!(link(Some(0), 2, 3), "discord://-/channels/@me/2/3");
   }

   #[test]
   fn unpads_keys() {
      assert_eq!(unpad("00000000000000000042"), 42);
      assert_eq!(unpad("0"), 0);
   }
}
