use std::{
   cell::RefCell,
   collections::HashMap,
};

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
   host::{
      current_user,
      now,
   },
   http::{
      Method as HttpMethod,
      Request as HttpRequest,
   },
   settings::{
      self,
      Kind,
      Spec,
   },
   stores::{
      Cell,
      sql,
   },
   types::{
      Icon,
      Place,
   },
   ui::{
      Align,
      Button,
      ButtonStyle,
      Component,
      Dialog,
      DialogSize,
      Mounted,
      Node,
      Scroll,
      Space,
      Stack,
      Text,
      TextStyle,
      open_dialog,
   },
};

const API: &str = "https://kittycord-analytics.hell-bullet-hb.workers.dev/invites/leaderboard";
const SHOW_KEY: &str = "show";
const LIMIT: usize = 25;
const DAY_MS: u64 = 86_400_000;
const ROOT: u32 = 1;
const MONTH: u32 = 2;
const ALL: u32 = 3;
const RETRY: u32 = 4;

#[derive(Clone, sunbird_sdk::FromJson)]
struct Entry {
   id: String,
   n:  u64,
}

#[derive(Clone, sunbird_sdk::FromJson)]
struct Season {
   label: String,
   end:   u64,
}

#[derive(sunbird_sdk::FromJson)]
struct Response {
   leaderboard: Vec<Entry>,
   season:      Option<Season>,
}

struct Board {
   entries: Vec<(Entry, String)>,
   season:  Option<Season>,
}

struct Open {
   _dialog: Mounted,
   root:    Node,
   content: Option<Node>,
   monthly: bool,
   turn:    u32,
}

thread_local! {
   static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
}

const fn stack(gap: Space, align: Align) -> Stack {
   Stack {
      gap,
      align,
      wrap: false,
   }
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

fn button(tag: u32, label: &str, active: bool) -> Result<Node, String> {
   Node::create(
      tag,
      &Component::Button(Button {
         label: label.to_owned(),
         icon: None,
         style: ButtonStyle::Secondary,
         active,
         disabled: false,
      }),
   )
   .map_err(|err| err.name().to_owned())
}

fn column(gap: Space, align: Align) -> Result<Node, String> {
   Node::create(0, &Component::Column(stack(gap, align))).map_err(|err| err.name().to_owned())
}

fn row(gap: Space, align: Align) -> Result<Node, String> {
   Node::create(0, &Component::Row(stack(gap, align))).map_err(|err| err.name().to_owned())
}

fn snowflake(id: &str) -> bool {
   (17..=20).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_digit())
}

fn days_left(end: u64, current: u64) -> u64 {
   end.saturating_sub(current).div_ceil(DAY_MS)
}

fn invites(count: u64) -> String {
   format!("{count} invite{}", if count == 1 { "" } else { "s" })
}

fn season_line(season: &Season, current: u64) -> String {
   let days = days_left(season.end, current);
   format!(
      "{}, {days} day{} left",
      season.label,
      if days == 1 { "" } else { "s" }
   )
}

fn cell_text(cell: &Cell) -> Option<String> {
   match cell {
      Cell::Text(text) => Some(text.clone()),
      Cell::Blob(bytes) => String::from_utf8(bytes.clone()).ok(),
      _ => None,
   }
}

async fn names(entries: &[Entry]) -> HashMap<String, String> {
   if entries.is_empty() {
      return HashMap::new();
   }
   let marks = vec!["?"; entries.len()].join(",");
   let rows = sql(
      format!(
         "SELECT k, json_extract(CAST(v AS TEXT), '$.global_name') AS global_name, \
          json_extract(CAST(v AS TEXT), '$.username') AS username FROM users WHERE k IN ({marks})"
      ),
      entries
         .iter()
         .filter_map(|entry| Some(format!("{:020}", entry.id.parse::<u64>().ok()?)))
         .collect(),
   )
   .await;
   let Ok(rows) = rows else {
      return HashMap::new();
   };
   let at = |name: &str| rows.columns.iter().position(|column| column == name);
   let (Some(key), Some(global), Some(user)) = (at("k"), at("global_name"), at("username")) else {
      return HashMap::new();
   };
   rows
      .rows
      .iter()
      .filter_map(|cells| {
         let id = cell_text(cells.get(key)?)?.trim_start_matches('0').to_owned();
         let name = cells
            .get(global)
            .and_then(cell_text)
            .filter(|name| !name.is_empty())
            .or_else(|| cells.get(user).and_then(cell_text))?;
         Some((id, name))
      })
      .collect()
}

async fn load(monthly: bool) -> Result<Board, String> {
   let season = if monthly { "&season=current" } else { "" };
   let response = sunbird::plugin::http::fetch(HttpRequest {
      method:  HttpMethod::Get,
      url:     format!("{API}?limit={LIMIT}{season}"),
      headers: vec![],
      body:    None,
   })
   .await
   .map_err(|_| "request failed".to_owned())?;
   if response.status != 200 {
      return Err(format!("status {}", response.status));
   }
   let parsed = Response::parse(&String::from_utf8_lossy(&response.body))
      .ok_or_else(|| "bad response".to_owned())?;
   let entries = parsed
      .leaderboard
      .into_iter()
      .filter(|entry| snowflake(&entry.id))
      .take(LIMIT)
      .collect::<Vec<_>>();
   let known = names(&entries).await;
   Ok(Board {
      entries: entries
         .into_iter()
         .map(|entry| {
            let name = known
               .get(&entry.id)
               .cloned()
               .unwrap_or_else(|| entry.id.clone());
            (entry, name)
         })
         .collect(),
      season: parsed.season,
   })
}

fn tabs(monthly: bool) -> Result<Node, String> {
   let tabs = row(Space::Sm, Align::Center)?;
   tabs.insert(&button(MONTH, "This month", monthly)?, None);
   tabs.insert(&button(ALL, "All time", !monthly)?, None);
   Ok(tabs)
}

fn list(board: &Board) -> Result<Node, String> {
   let me = current_user().map(|id| id.to_string());
   let list = column(Space::Sm, Align::Stretch)?;
   for (rank, (entry, name)) in (1..).zip(&board.entries) {
      let line = row(Space::Md, Align::Center)?;
      let you = if me.as_deref() == Some(entry.id.as_str()) {
         " (you)"
      } else {
         ""
      };
      line.insert(&text(&rank.to_string(), TextStyle::Muted)?, None);
      line.insert(&text(&format!("{name}{you}"), TextStyle::Heading)?, None);
      line.insert(&text(&invites(entry.n), TextStyle::Body)?, None);
      list.insert(&line, None);
   }
   let scroll = Node::create(
      0,
      &Component::Scroll(Scroll {
         max_height: Some(480),
         columns:    1,
      }),
   )
   .map_err(|err| err.name().to_owned())?;
   scroll.insert(&list, None);
   Ok(scroll)
}

fn body(monthly: bool, result: Option<&Result<Board, String>>) -> Result<Node, String> {
   let content = column(Space::Md, Align::Stretch)?;
   content.insert(&tabs(monthly)?, None);
   match result {
      None => content.insert(&text("Loading", TextStyle::Muted)?, None),
      Some(Err(_)) => {
         content.insert(
            &text("Couldn't load the leaderboard.", TextStyle::Muted)?,
            None,
         );
         content.insert(&button(RETRY, "Retry", false)?, None);
      },
      Some(Ok(board)) => {
         if monthly && let Some(season) = &board.season {
            content.insert(&text(&season_line(season, now()), TextStyle::Muted)?, None);
         }
         if board.entries.is_empty() {
            let empty = if monthly {
               "No invites this month yet."
            } else {
               "Nobody on the board yet."
            };
            content.insert(&text(empty, TextStyle::Muted)?, None);
         } else {
            content.insert(&list(board)?, None);
         }
      },
   }
   Ok(content)
}

fn draw(monthly: bool, result: Option<&Result<Board, String>>) {
   let Ok(content) = body(monthly, result) else {
      return;
   };
   OPEN.with_borrow_mut(|open| {
      if let Some(open) = open.as_mut() {
         if let Some(old) = open.content.take() {
            open.root.remove(&old);
         }
         open.root.insert(&content, None);
         open.content = Some(content);
      }
   });
}

async fn refresh(monthly: bool) {
   let turn = OPEN.with_borrow_mut(|open| {
      let open = open.as_mut()?;
      open.monthly = monthly;
      open.turn += 1;
      Some(open.turn)
   });
   let Some(turn) = turn else {
      return;
   };
   draw(monthly, None);
   let result = load(monthly).await;
   if OPEN.with_borrow(|open| open.as_ref().is_some_and(|open| open.turn == turn)) {
      draw(monthly, Some(&result));
   }
}

async fn show() -> Result<(), String> {
   let root = Node::create(ROOT, &Component::Column(stack(Space::Md, Align::Stretch)))
      .map_err(|err| err.name().to_owned())?;
   let dialog = open_dialog(
      &Dialog {
         title:    "Invite leaderboard".to_owned(),
         subtitle: None,
         size:     DialogSize::Large,
      },
      &root,
      None,
   )
   .map_err(|err| err.name().to_owned())?;
   OPEN.with_borrow_mut(|open| {
      *open = Some(Open {
         _dialog: dialog,
         root,
         content: None,
         monthly: true,
         turn: 0,
      });
   });
   refresh(true).await;
   Ok(())
}

struct InviteLeaderboard;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [gateway, http],
   description: "Shows the Kittycord invite leaderboard for this month and all time",
   version: "0.1.0",
   author: "Kittycord",
)]
impl Plugin for InviteLeaderboard {
   async fn init() -> Result<(), String> {
      settings::define(&[Spec {
         key:         SHOW_KEY.to_owned(),
         title:       "Show leaderboard".to_owned(),
         description: Some("Lists the people who invited the most users to Kittycord.".to_owned()),
         kind:        Kind::Button(Some(Icon::Mana("Trophy".to_owned()))),
      }]);
      Ok(())
   }

   async fn setting_pressed(key: String) {
      if key == SHOW_KEY {
         let _ = show().await;
      }
   }

   async fn ui_event(tag: u32, event: Event, _place: Place) {
      match event {
         Event::Dismissed if tag == ROOT => OPEN.with_borrow_mut(|open| *open = None),
         Event::Press => match tag {
            MONTH => refresh(true).await,
            ALL => refresh(false).await,
            RETRY => {
               let monthly = OPEN.with_borrow(|open| open.as_ref().is_none_or(|open| open.monthly));
               refresh(monthly).await;
            },
            _ => {},
         },
         _ => {},
      }
   }
}

#[cfg(test)]
mod tests {
   use super::{
      days_left,
      invites,
      snowflake,
   };

   #[test]
   fn counts_invites() {
      assert_eq!(invites(1), "1 invite");
      assert_eq!(invites(17), "17 invites");
   }

   #[test]
   fn rounds_days_up() {
      assert_eq!(days_left(86_400_001, 0), 2);
      assert_eq!(days_left(10, 20), 0);
   }

   #[test]
   fn checks_snowflakes() {
      assert!(snowflake("123456789012345678"));
      assert!(!snowflake("12345"));
      assert!(!snowflake("12345678901234567x"));
   }
}
