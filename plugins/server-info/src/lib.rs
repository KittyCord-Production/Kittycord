use std::cell::RefCell;

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
   host::local_offset,
   json::Value,
   stores::{
      Cell,
      sql,
   },
   types::Place,
   ui::{
      Action,
      Align,
      Button,
      ButtonStyle,
      Choice,
      Component,
      Dialog,
      DialogSize,
      MenuAction,
      MenuTarget,
      Mounted,
      Node,
      Space,
      Stack,
      Text,
      TextStyle,
      add_menu_action,
      copy,
      open_dialog,
      toast,
   },
};

const ROOT: u32 = 1;
const COPY: u32 = 2;
const DISCORD_EPOCH_MS: u64 = 1_420_070_400_000;
const MONTHS: [&str; 12] = [
   "January",
   "February",
   "March",
   "April",
   "May",
   "June",
   "July",
   "August",
   "September",
   "October",
   "November",
   "December",
];

struct Open {
   _dialog: Mounted,
   id:      u64,
}

thread_local! {
   static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
   static MENU: RefCell<Option<Action>> = const { RefCell::new(None) };
}

fn text(value: &str, style: TextStyle) -> Result<Node, String> {
   Node::create(
      0,
      &Component::Text(Text {
         value: value.to_owned(),
         style,
         color: None,
      }),
   )
   .map_err(|err| err.name().to_owned())
}

const fn stack(gap: Space, align: Align) -> Stack {
   Stack {
      gap,
      align,
      wrap: false,
   }
}

fn cell_text(cell: &Cell) -> Option<String> {
   match cell {
      Cell::Text(text) => Some(text.clone()),
      Cell::Blob(bytes) => String::from_utf8(bytes.clone()).ok(),
      _ => None,
   }
}

fn number(value: Value) -> Option<u64> {
   value.unsigned().or_else(|| value.text()?.parse().ok())
}

fn civil(days: i64) -> (i64, usize, i64) {
   let shifted = days + 719_468;
   let era = shifted.div_euclid(146_097);
   let day_of_era = shifted.rem_euclid(146_097);
   let year_of_era =
      (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
   let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
   let month_index = (5 * day_of_year + 2) / 153;
   let day = day_of_year - (153 * month_index + 2) / 5 + 1;
   let month = if month_index < 10 {
      month_index + 3
   } else {
      month_index - 9
   };
   let year = year_of_era + era * 400 + i64::from(month <= 2);
   (year, month as usize - 1, day)
}

fn created(id: u64) -> String {
   let at = (id >> 22) + DISCORD_EPOCH_MS;
   let seconds = (at / 1000) as i64 + i64::from(local_offset(at).unwrap_or(0));
   let (year, month, day) = civil(seconds.div_euclid(86_400));
   let clock = seconds.rem_euclid(86_400);
   format!(
      "{} {day}, {year} at {:02}:{:02}",
      MONTHS[month],
      clock / 3600,
      clock % 3600 / 60
   )
}

fn verification(level: u64) -> Option<&'static str> {
   Some(match level {
      0 => "None",
      1 => "Low",
      2 => "Medium",
      3 => "High",
      4 => "Highest",
      _ => return None,
   })
}

fn plural(count: u64, one: &str) -> String {
   format!("{count} {one}{}", if count == 1 { "" } else { "s" })
}

async fn count(query: &str, arg: String) -> Option<u64> {
   let rows = sql(query.to_owned(), vec![arg]).await.ok()?;
   match rows.rows.first()?.first()? {
      Cell::Integer(count) => u64::try_from(*count).ok(),
      _ => None,
   }
}

async fn first_text(query: &str, arg: String) -> Option<String> {
   let rows = sql(query.to_owned(), vec![arg]).await.ok()?;
   cell_text(rows.rows.first()?.first()?)
}

async fn owner(id: u64) -> String {
   let query = "SELECT COALESCE(NULLIF(json_extract(CAST(v AS TEXT), '$.global_name'), ''), \
                json_extract(CAST(v AS TEXT), '$.username')) FROM users WHERE k = ?";
   first_text(query, format!("{id:020}"))
      .await
      .unwrap_or_else(|| id.to_string())
}

async fn rows(id: u64) -> Option<Vec<(&'static str, String)>> {
   let key = format!("{id:020}");
   let raw = first_text("SELECT CAST(v AS TEXT) FROM guilds WHERE k = ?", key.clone()).await?;
   let guild = Value::parse(&raw)?;
   let info = guild.get("properties")?;
   let mut rows = Vec::new();
   if let Some(name) = info.get("name").and_then(|name| name.text()) {
      rows.push(("Name", name));
   }
   rows.push(("ID", id.to_string()));
   rows.push(("Created", created(id)));
   if let Some(owner_id) = info.get("owner_id").and_then(number) {
      rows.push(("Owner", owner(owner_id).await));
   }
   if let Some(members) = guild.get("member_count").and_then(number) {
      rows.push(("Members", members.to_string()));
   }
   if let Some(tier) = info.get("premium_tier").and_then(number) {
      let boosts = info
         .get("premium_subscription_count")
         .and_then(number)
         .unwrap_or(0);
      rows.push((
         "Boost",
         format!("Level {tier}, {}", plural(boosts, "boost")),
      ));
   }
   if let Some(level) = info
      .get("verification_level")
      .and_then(number)
      .and_then(verification)
   {
      rows.push(("Verification", level.to_owned()));
   }
   if let Some(roles) = guild.get("roles") {
      rows.push(("Roles", roles.items().len().to_string()));
   }
   if let Some(channels) = count(
      "SELECT count(*) FROM channels WHERE substr(k, 1, 20) = ?",
      key.clone(),
   )
   .await
   {
      rows.push(("Channels", channels.to_string()));
   }
   if let Some(emojis) = guild.get("emojis") {
      rows.push(("Emojis", emojis.items().len().to_string()));
   }
   if let Some(stickers) = first_text(
      "SELECT CAST(v AS TEXT) FROM guild_stickers WHERE k = ?",
      key,
   )
   .await
   .and_then(|raw| Value::parse(&raw))
   {
      rows.push(("Stickers", stickers.items().len().to_string()));
   }
   Some(rows)
}

fn body(rows: &[(&'static str, String)]) -> Result<Node, String> {
   let column = Node::create(0, &Component::Column(stack(Space::Md, Align::Stretch)))
      .map_err(|err| err.name().to_owned())?;
   for (label, value) in rows {
      let line = Node::create(0, &Component::Row(stack(Space::Md, Align::Center)))
         .map_err(|err| err.name().to_owned())?;
      line.insert(&text(label, TextStyle::Muted)?, None);
      line.insert(&text(value, TextStyle::Heading)?, None);
      if *label == "ID" {
         let copy = Node::create(
            COPY,
            &Component::Button(Button {
               label:    "Copy".to_owned(),
               icon:     None,
               style:    ButtonStyle::Secondary,
               active:   false,
               disabled: false,
            }),
         )
         .map_err(|err| err.name().to_owned())?;
         line.insert(&copy, None);
      }
      column.insert(&line, None);
   }
   Ok(column)
}

async fn show(id: u64) {
   let Some(rows) = rows(id).await else {
      toast("Couldn't load this server.");
      return;
   };
   let Ok(content) = body(&rows) else {
      return;
   };
   let Ok(root) = Node::create(ROOT, &Component::Column(stack(Space::Md, Align::Stretch))) else {
      return;
   };
   root.insert(&content, None);
   let dialog = open_dialog(
      &Dialog {
         title:    "Server info".to_owned(),
         subtitle: None,
         size:     DialogSize::Medium,
      },
      &root,
      None,
   );
   if let Ok(dialog) = dialog {
      OPEN.with_borrow_mut(|open| {
         *open = Some(Open {
            _dialog: dialog,
            id,
         });
      });
   }
}

struct ServerInfo;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [gateway],
   description: "Adds Server info to the right click menu of servers, showing when it was made, who owns it and how big it is",
   version: "0.1.0",
   author: "Kittycord",
)]
impl Plugin for ServerInfo {
   async fn init() -> Result<(), String> {
      let action = add_menu_action(0, MenuTarget::Guild, &MenuAction {
         row:         Choice {
            label:  "Server info".to_owned(),
            icon:   None,
            danger: false,
         },
         priority:    0,
         conditional: false,
         children:    Vec::new(),
      })
      .map_err(|err| format!("no menu row on servers: {}", err.name()))?;
      MENU.set(Some(action));
      Ok(())
   }

   async fn menu_action(_tag: u32, _child: Option<u32>, _target: MenuTarget, id: u64) {
      show(id).await;
   }

   async fn ui_event(tag: u32, event: Event, _place: Place) {
      match event {
         Event::Dismissed if tag == ROOT => OPEN.with_borrow_mut(|open| *open = None),
         Event::Press if tag == COPY => {
            if let Some(id) = OPEN.with_borrow(|open| open.as_ref().map(|open| open.id)) {
               copy(&id.to_string());
               toast("Copied.");
            }
         },
         _ => {},
      }
   }
}

#[cfg(test)]
mod tests {
   use super::{
      civil,
      plural,
   };

   #[test]
   fn converts_days_to_dates() {
      assert_eq!(civil(0), (1970, 0, 1));
      assert_eq!(civil(19_723), (2024, 0, 1));
   }

   #[test]
   fn counts_boosts() {
      assert_eq!(plural(1, "boost"), "1 boost");
      assert_eq!(plural(0, "boost"), "0 boosts");
   }
}
