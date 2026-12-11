use std::{
   cell::RefCell,
   collections::{
      BTreeMap,
      HashMap,
      VecDeque,
   },
};

use sunbird::plugin::{
   discord,
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   host::{
      current_user,
      defer,
      now,
      sleep,
   },
   json::Value,
   log::{
      Level,
      write,
   },
   regex::{
      Pattern,
      PatternFlags,
   },
   settings::{
      Choice as SettingChoice,
      Kind,
      Select,
      Spec,
      SwitchSpec,
      Value as SettingValue,
      define as define_page,
      get as get_setting,
   },
   storage,
   stores::{
      Cell,
      Rows,
      sql,
   },
   ui::{
      copy,
      notify,
      open_url,
      toast,
   },
};
use sunbird_sdk::Event;

const DISCORD_EPOCH: u64 = 1_420_070_400_000;
// Discord's search index lags new messages a little, so each catch-up reaches
// back this far.
const SEARCH_OVERLAP_MS: u64 = 15 * 60 * 1000;
const SEARCH_PAGE: usize = 25;
const SEARCH_MAX_PAGES: usize = 40;
const SEARCH_GAP_MS: u32 = 6_000;
const CATCH_UP_NOTIFY_MAX: usize = 3;
const HISTORY_MAX: usize = 50;
const SEEN_MAX: usize = 2000;
const SNIPPET_MAX: usize = 140;
// A server missing from the list rereads the cache at most this often.
const GUILD_RELOAD_MS: u64 = 60_000;
// Plugin requests fail with no session until Discord has made one of its own.
const API_TRIES: u32 = 3;
const API_RETRY_MS: u32 = 2_000;

#[derive(Clone, Copy, sunbird_sdk::Tag)]
enum Hook {
   MessageCreate,
   ReadySupplemental,
   CatchUp,
   GuildCreate,
   GuildDelete,
}

#[derive(Clone, Debug, sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
struct Match {
   at:      u64,
   keyword: String,
   text:    String,
   guild:   String,
   channel: String,
   message: String,
   place:   String,
   author:  String,
   snippet: String,
}

struct Keyword {
   line:    String,
   pattern: Pattern,
}

/// What a message needs for matching, read from a gateway payload or a search
/// result.
struct Seen {
   id:        String,
   channel:   String,
   author_id: Option<String>,
   bot:       bool,
   author:    String,
   content:   String,
}

#[derive(Default)]
struct State {
   keywords:      Vec<Keyword>,
   errors:        Vec<String>,
   guild_names:   BTreeMap<String, String>,
   guilds_read:   Option<u64>,
   channel_names: HashMap<String, String>,
   seen:          VecDeque<String>,
   subscriptions: Vec<Subscription>,
}

thread_local! {
   static STATE: RefCell<State> = RefCell::new(State::default());
}

fn plain(id: &str) -> Option<String> {
   let text = id.rsplit(':').next().unwrap_or(id);
   if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
      return None;
   }
   let stripped = text.trim_start_matches('0');
   Some(if stripped.is_empty() { "0" } else { stripped }.to_owned())
}

fn snowflake_ms(id: &str) -> Option<u64> {
   Some((id.parse::<u64>().ok()? >> 22) + DISCORD_EPOCH)
}

fn when(at: u64) -> String {
   let secs = at / 1000;
   let (days, rem) = (secs / 86_400, secs % 86_400);
   let z = days + 719_468;
   let era = z / 146_097;
   let doe = z % 146_097;
   let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
   let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
   let mp = (5 * doy + 2) / 153;
   let day = doy - (153 * mp + 2) / 5 + 1;
   let month = if mp < 10 { mp + 3 } else { mp - 9 };
   let year = yoe + era * 400 + u64::from(month <= 2);
   format!(
      "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
      rem / 3600,
      rem % 3600 / 60
   )
}

fn escape(text: &str) -> String {
   let mut out = String::with_capacity(text.len());
   for letter in text.chars() {
      if "\\^$.*+?()[]{}|/".contains(letter) {
         out.push('\\');
      }
      out.push(letter);
   }
   out
}

fn regex_flags(letters: &str) -> Result<PatternFlags, String> {
   letters
      .chars()
      .try_fold(PatternFlags::empty(), |flags, letter| {
         let flag = match letter {
            // `g` and `y` only change where a reused JS RegExp starts, which
            // `find` never does.
            'g' | 'y' => PatternFlags::empty(),
            'i' => PatternFlags::IGNORE_CASE,
            'm' => PatternFlags::MULTILINE,
            's' => PatternFlags::DOT_ALL,
            'u' => PatternFlags::UNICODE,
            _ => return Err(format!("unsupported flag '{letter}'")),
         };
         Ok(flags | flag)
      })
}

fn parse_keywords(text: &str, whole_words: bool) -> (Vec<Keyword>, Vec<String>) {
   let (mut keywords, mut errors) = (Vec::new(), Vec::new());
   for raw in text.lines() {
      let line = raw.trim();
      if line.is_empty() || line.starts_with('#') {
         continue;
      }
      let regex = line
         .strip_prefix('/')
         .and_then(|rest| rest.rsplit_once('/'))
         .filter(|(source, letters)| {
            !source.is_empty() && letters.bytes().all(|byte| byte.is_ascii_lowercase())
         });
      let pattern = match regex {
         Some((source, letters)) => {
            regex_flags(letters).and_then(|flags| Pattern::parse(source, flags))
         },
         None => {
            let word = escape(line);
            let source = if whole_words {
               format!("(?<![\\p{{L}}\\p{{N}}_]){word}(?![\\p{{L}}\\p{{N}}_])")
            } else {
               word
            };
            Pattern::parse(&source, PatternFlags::IGNORE_CASE | PatternFlags::UNICODE)
         },
      };
      match pattern {
         Ok(pattern) => {
            keywords.push(Keyword {
               line: line.to_owned(),
               pattern,
            });
         },
         Err(err) => errors.push(format!("{line}: {err}")),
      }
   }
   (keywords, errors)
}

fn first_hit(content: &str) -> Option<(String, String)> {
   STATE.with_borrow(|state| {
      state.keywords.iter().find_map(|keyword| {
         let found = keyword.pattern.find(content).into_iter().next()?;
         let text = content.get(found.whole.start as usize..found.whole.end as usize)?;
         Some((keyword.line.clone(), text.to_owned()))
      })
   })
}

fn text_setting(key: &str) -> Option<String> {
   match get_setting(key) {
      SettingValue::Text(text) => Some(text),
      _ => None,
   }
}

fn switch_setting(key: &str) -> Option<bool> {
   match get_setting(key) {
      SettingValue::Switch(on) => Some(on),
      _ => None,
   }
}

fn every_server() -> bool {
   text_setting("scope").as_deref() == Some("all")
}

fn picked(guild: &str) -> bool {
   switch_setting(&format!("server-{guild}")) == Some(true)
}

fn watched(guild: &str) -> bool {
   every_server() || picked(guild)
}

fn history() -> Vec<Match> {
   storage::get("history")
      .and_then(|text| Vec::<Match>::parse(&text))
      .unwrap_or_default()
}

fn save(key: &str, json: &str) {
   if let Err(err) = storage::set(key, json) {
      write(Level::Warn, &format!("saving {key}: {err:?}"));
   }
}

fn remember(id: &str) {
   let json = STATE.with_borrow_mut(|state| {
      state.seen.push_back(id.to_owned());
      if state.seen.len() > SEEN_MAX {
         state.seen.pop_front();
      }
      state.seen.iter().cloned().collect::<Vec<_>>().to_json()
   });
   save("seen", &json);
}

fn switch(key: String, title: String, description: Option<String>, default: bool) -> Spec {
   Spec {
      key,
      title,
      description,
      kind: Kind::Switch(SwitchSpec {
         default,
         holds: None,
      }),
   }
}

fn select(key: &str, title: &str, description: Option<String>, options: &[(&str, &str)]) -> Spec {
   Spec {
      key: key.to_owned(),
      title: title.to_owned(),
      description,
      kind: Kind::Select(Select {
         options: options
            .iter()
            .map(|(value, label)| {
               SettingChoice {
                  value: (*value).to_owned(),
                  label: (*label).to_owned(),
               }
            })
            .collect(),
         default: options[0].0.to_owned(),
      }),
   }
}

fn button(key: String, title: String, description: String) -> Spec {
   Spec {
      key,
      title,
      description: Some(description),
      kind: Kind::Button(None),
   }
}

fn define_settings() {
   let (errors, guilds) =
      STATE.with_borrow(|state| (state.errors.join("; "), state.guild_names.clone()));
   let all = every_server();
   let watching = if all {
      guilds.len()
   } else {
      guilds.keys().filter(|id| picked(id)).count()
   };

   let mut specs = vec![
      Spec {
         key:         "keywords".to_owned(),
         title:       "Keywords".to_owned(),
         description: Some(if errors.is_empty() {
            "One per line, matched in any case. Wrap a line in slashes for a regex, like \
             /nix(os)?-rebuild/i. Lines starting with # are skipped."
               .to_owned()
         } else {
            format!("Not used, as they don't compile: {errors}")
         }),
         kind:        Kind::Multiline(String::new()),
      },
      switch(
         "wholeWords".to_owned(),
         "Whole words only".to_owned(),
         Some(
            "\"cat\" matches \"cat\" but not \"category\". Regexes are matched as written."
               .to_owned(),
         ),
         true,
      ),
      select(
         "catchUp",
         "Catch up on missed messages",
         Some(
            "Reads what was posted in the watched servers since the last check through Discord's \
             search, one request every few seconds per page. Automated search runs as your \
             account, so it is off by default."
               .to_owned(),
         ),
         &[
            ("0", "Never, live messages only"),
            ("20", "Every 20 minutes"),
            ("60", "Every hour"),
         ],
      ),
      select(
         "scope",
         "Servers",
         Some(if guilds.is_empty() {
            "Your servers show up here once Discord has loaded them.".to_owned()
         } else {
            format!("Watching {watching} of your {} servers.", guilds.len())
         }),
         &[
            ("picked", "Only the servers picked below"),
            ("all", "Every server"),
         ],
      ),
   ];
   if !all {
      for (id, name) in &guilds {
         specs.push(switch(format!("server-{id}"), name.clone(), None, false));
      }
   }

   let past = history();
   specs.push(button(
      "history".to_owned(),
      if past.is_empty() {
         "Matches".to_owned()
      } else {
         format!("Matches ({})", past.len())
      },
      if past.is_empty() {
         "Nothing yet.".to_owned()
      } else {
         "Newest first. Press one to open the message. Press here to clear them.".to_owned()
      },
   ));
   for (index, found) in past.iter().enumerate() {
      specs.push(button(
         format!("match-{index}"),
         format!("\"{}\" in {}", found.text, found.place),
         format!("{} · {}: {}", when(found.at), found.author, found.snippet),
      ));
   }
   define_page(&specs);
}

fn refresh_keywords() {
   let text = text_setting("keywords").unwrap_or_default();
   let (keywords, errors) = parse_keywords(&text, switch_setting("wholeWords") != Some(false));
   STATE.with_borrow_mut(|state| {
      state.keywords = keywords;
      state.errors = errors;
   });
}

fn cell(rows: &Rows, row: usize, column: usize) -> Option<String> {
   match rows.rows.get(row)?.get(column)? {
      Cell::Text(text) => Some(text.clone()),
      Cell::Integer(value) => Some(value.to_string()),
      _ => None,
   }
}

/// Adds the names in Discord's cache to the ones already known. Desktop reads
/// only what Discord has checkpointed into the file, so a server joined since
/// can be missing there while GUILD_CREATE or the API already named it.
async fn load_guilds() -> Result<(), String> {
   STATE.with_borrow_mut(|state| state.guilds_read = Some(now()));
   let rows = sql(
      "SELECT k, json_extract(CAST(v AS TEXT), '$.properties.name') AS name FROM guilds".to_owned(),
      Vec::new(),
   )
   .await?;
   let names = (0..rows.rows.len())
      .filter_map(|row| {
         let id = plain(&cell(&rows, row, 0)?)?;
         Some((id, cell(&rows, row, 1).filter(|name| !name.is_empty())?))
      })
      .collect::<BTreeMap<_, _>>();
   STATE.with_borrow_mut(|state| state.guild_names.extend(names));
   Ok(())
}

async fn reload_guilds() {
   if let Err(err) = load_guilds().await {
      write(
         Level::Warn,
         &format!("could not read the server list: {err}"),
      );
   }
}

async fn api_name(path: &str) -> Option<String> {
   let mut tries = 0;
   let response = loop {
      tries += 1;
      match discord::get(path.to_owned()).await {
         Ok(response) => break response,
         Err(_) if tries < API_TRIES => sleep(API_RETRY_MS).await,
         Err(err) => {
            write(Level::Warn, &format!("GET {path}: {err:?}"));
            return None;
         },
      }
   };
   if response.status != 200 {
      write(
         Level::Warn,
         &format!("GET {path}: status {}", response.status),
      );
      return None;
   }
   Value::parse(&response.body)?
      .get("name")?
      .text()
      .filter(|name| !name.is_empty())
}

fn known_guild(id: &str) -> Option<String> {
   STATE.with_borrow(|state| state.guild_names.get(id).cloned())
}

async fn guild_name(id: &str) -> String {
   if let Some(name) = known_guild(id) {
      return name;
   }
   let due = STATE.with_borrow(|state| {
      state
         .guilds_read
         .is_none_or(|at| now().saturating_sub(at) >= GUILD_RELOAD_MS)
   });
   if due {
      reload_guilds().await;
      if let Some(name) = known_guild(id) {
         return name;
      }
   }
   match api_name(&format!("/guilds/{id}")).await {
      Some(name) => {
         STATE.with_borrow_mut(|state| state.guild_names.insert(id.to_owned(), name.clone()));
         name
      },
      None => format!("server {id}"),
   }
}

/// The id and name a GUILD_CREATE carries, from its `properties` when Discord
/// sends the guild in that shape.
fn created_guild(payload: &Payload) -> Option<(String, String)> {
   let json = payload.json();
   let properties = json.get("properties");
   let field = |key: &str| {
      properties
         .as_ref()
         .and_then(|props| props.get(key))
         .or_else(|| json.get(key))
   };
   let id = payload
      .id()
      .or_else(|| field("id")?.unsigned())?
      .to_string();
   let name = field("name")?.text().filter(|name| !name.is_empty())?;
   Some((id, name))
}

async fn channel_name(id: &str) -> String {
   if let Some(name) = STATE.with_borrow(|state| state.channel_names.get(id).cloned()) {
      return name;
   }
   let cached = sql(
      "SELECT json_extract(CAST(v AS TEXT), '$.name') FROM channels WHERE k LIKE ?".to_owned(),
      vec![format!("%:{id:0>20}")],
   )
   .await
   .ok()
   .and_then(|rows| cell(&rows, 0, 0))
   .filter(|name| !name.is_empty());
   // Threads are not in the cache's channel table.
   let name = match cached {
      Some(name) => Some(name),
      None => api_name(&format!("/channels/{id}")).await,
   };
   let Some(name) = name else {
      return "unknown channel".to_owned();
   };
   STATE.with_borrow_mut(|state| state.channel_names.insert(id.to_owned(), name.clone()));
   name
}

fn seen_from_json(message: &Value) -> Option<Seen> {
   let id = message.get("id")?.text()?;
   let channel = message.get("channel_id")?.text()?;
   let author = message.get("author");
   let field = |key: &str| {
      author
         .as_ref()
         .and_then(|author| author.get(key))
         .and_then(|value| value.text())
         .filter(|text| !text.is_empty())
   };
   Some(Seen {
      id,
      channel,
      author_id: field("id"),
      bot: author
         .as_ref()
         .and_then(|author| author.get("bot"))
         .and_then(|value| value.boolean())
         == Some(true),
      author: field("global_name")
         .or_else(|| field("username"))
         .unwrap_or_else(|| "someone".to_owned()),
      content: message.get("content")?.text()?,
   })
}

/// The match, when `message` in `guild` has one and was not reported before.
async fn check(message: &Seen, guild: &str) -> Option<Match> {
   if message.content.is_empty() || message.bot || !watched(guild) {
      return None;
   }
   let me = current_user().map(|id| id.to_string());
   if me.is_some() && message.author_id == me {
      return None;
   }
   if STATE.with_borrow(|state| state.seen.contains(&message.id)) {
      return None;
   }
   let (keyword, text) = first_hit(&message.content)?;
   remember(&message.id);

   let place = format!(
      "{} · #{}",
      guild_name(guild).await,
      channel_name(&message.channel).await
   );
   let flat = message
      .content
      .split_whitespace()
      .collect::<Vec<_>>()
      .join(" ");
   let snippet = match flat.char_indices().nth(SNIPPET_MAX) {
      Some((cut, _)) => format!("{}…", &flat[..cut]),
      None => flat,
   };
   let found = Match {
      at: snowflake_ms(&message.id).unwrap_or_else(now),
      keyword,
      text,
      guild: guild.to_owned(),
      channel: message.channel.clone(),
      message: message.id.clone(),
      place,
      author: message.author.clone(),
      snippet,
   };
   let mut past = history();
   past.insert(0, found.clone());
   past.truncate(HISTORY_MAX);
   save("history", &past.to_json());
   Some(found)
}

fn announce(found: &Match) {
   notify(
      &format!("\"{}\" in {}", found.text, found.place),
      Some(&format!("{}: {}", found.author, found.snippet)),
      true,
   );
}

fn open(found: &Match) {
   let link = format!("{}/{}/{}", found.guild, found.channel, found.message);
   if open_url(&format!("discord://-/channels/{link}")).is_err() {
      copy(&format!("https://discord.com/channels/{link}"));
      toast("Message link copied");
   }
}

fn snowflake_at(ms: u64) -> u64 {
   ms.saturating_sub(DISCORD_EPOCH) << 22
}

/// One page of search results oldest first, so messages posted meanwhile land
/// after it. `None` when the server can't be searched right now.
async fn search_page(guild: &str, min_id: u64, offset: usize) -> Option<Vec<Value>> {
   let path = format!(
      "/guilds/{guild}/messages/search?min_id={min_id}&sort_by=timestamp&sort_order=asc&\
       offset={offset}"
   );
   loop {
      let response = discord::get(path.clone()).await.ok()?;
      sleep(SEARCH_GAP_MS).await;
      let body = Value::parse(&response.body);
      if response.status == 429 {
         let retry = body
            .as_ref()
            .and_then(|body| body.get("retry_after"))
            .and_then(|value| value.number())
            .unwrap_or(10.0);
         sleep((retry * 1000.0) as u32 + SEARCH_GAP_MS).await;
         continue;
      }
      if response.status != 200 {
         return None;
      }
      let hits = body?.get("messages")?.items();
      return Some(
         hits
            .into_iter()
            .filter_map(|hit| hit.items().into_iter().next())
            .collect(),
      );
   }
}

/// Searches every watched server since `since` and returns how far it got.
async fn catch_up(since: u64) -> u64 {
   let mut reached = now();
   let has_keywords = STATE.with_borrow(|state| !state.keywords.is_empty());
   if !has_keywords {
      return reached;
   }
   let min_id = snowflake_at(since.saturating_sub(SEARCH_OVERLAP_MS));
   let guilds = STATE.with_borrow(|state| state.guild_names.keys().cloned().collect::<Vec<_>>());
   let mut found = Vec::new();
   for guild in guilds.iter().filter(|guild| watched(guild)) {
      for page in 0..SEARCH_MAX_PAGES {
         let Some(messages) = search_page(guild, min_id, page * SEARCH_PAGE).await else {
            // Discord answers 202 while it indexes a server, so the next run
            // starts over here.
            reached = reached.min(since);
            break;
         };
         for message in messages.iter().filter_map(seen_from_json) {
            if let Some(hit) = check(&message, guild).await {
               found.push(hit);
            }
            if page + 1 == SEARCH_MAX_PAGES
               && let Some(at) = snowflake_ms(&message.id)
            {
               reached = reached.min(at);
            }
         }
         if messages.len() < SEARCH_PAGE {
            break;
         }
      }
   }

   for hit in found.iter().take(CATCH_UP_NOTIFY_MAX) {
      announce(hit);
   }
   if found.len() > CATCH_UP_NOTIFY_MAX {
      notify(
         &format!("{} more keyword matches", found.len() - CATCH_UP_NOTIFY_MAX),
         Some("Open Keyword Notify's settings to see them."),
         true,
      );
   }
   if !found.is_empty() {
      define_settings();
   }
   reached
}

async fn catch_up_loop() {
   let mut last = storage::get("lastCatchUp")
      .and_then(|text| text.parse::<u64>().ok())
      .unwrap_or_else(now);
   loop {
      let minutes = text_setting("catchUp")
         .and_then(|text| text.parse::<u32>().ok())
         .unwrap_or(0);
      sleep(minutes.max(5) * 60_000).await;
      if minutes == 0 {
         last = now();
         continue;
      }
      last = catch_up(last).await;
      save("lastCatchUp", &last.to_string());
   }
}

struct KeywordNotify;

#[sunbird_sdk::plugin(
   tags: Hook,
   grants: [gateway, discord_read],
   description: "Notifies you when someone says one of your keywords or regexes in the servers you pick",
   version: "1.0.1",
   author: "faukah, amaanq",
)]
impl Plugin for KeywordNotify {
   async fn init() -> Result<(), String> {
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      let mut subscriptions = vec![subscribe(
         Hook::MessageCreate.into(),
         Event::MessageCreate.name(),
         all,
      )?];
      for (tag, event) in [
         (Hook::ReadySupplemental, Event::ReadySupplemental),
         (Hook::GuildCreate, Event::GuildCreate),
         (Hook::GuildDelete, Event::GuildDelete),
      ] {
         if let Ok(subscription) = subscribe(tag.into(), event.name(), all) {
            subscriptions.push(subscription);
         }
      }
      let seen = storage::get("seen")
         .and_then(|text| Vec::<String>::parse(&text))
         .unwrap_or_default();
      STATE.with_borrow_mut(|state| {
         state.subscriptions = subscriptions;
         state.seen = seen.into();
      });

      reload_guilds().await;
      // `get` reads nothing until `define` has named the keys.
      define_settings();
      refresh_keywords();
      define_settings();
      defer(Hook::CatchUp.into(), 0);
      Ok(())
   }

   async fn deferred(tag: Hook, _id: u64) {
      if matches!(tag, Hook::CatchUp) {
         catch_up_loop().await;
      }
   }

   async fn gateway_event(tag: Hook, payload: &Payload) {
      match tag {
         Hook::MessageCreate => {
            let Some(guild) = payload.guild().map(|id| id.to_string()) else {
               return;
            };
            let Some(message) = seen_from_json(&payload.json()) else {
               return;
            };
            if let Some(found) = check(&message, &guild).await {
               announce(&found);
               define_settings();
            }
         },
         Hook::ReadySupplemental => {
            reload_guilds().await;
            define_settings();
         },
         Hook::GuildCreate => {
            let Some((id, name)) = created_guild(payload) else {
               return;
            };
            let changed = STATE.with_borrow_mut(|state| {
               state.guild_names.insert(id, name.clone()).as_ref() != Some(&name)
            });
            if changed {
               define_settings();
            }
         },
         Hook::GuildDelete => {
            let json = payload.json();
            // An outage marks the server unavailable; it is still joined.
            if json.get("unavailable").and_then(|value| value.boolean()) == Some(true) {
               return;
            }
            let Some(id) = payload.id().map(|id| id.to_string()) else {
               return;
            };
            if STATE.with_borrow_mut(|state| state.guild_names.remove(&id).is_some()) {
               define_settings();
            }
         },
         Hook::CatchUp => {},
      }
   }

   async fn setting_changed(key: String, _value: SettingValue) {
      if key == "keywords" || key == "wholeWords" {
         refresh_keywords();
      }
      define_settings();
   }

   async fn setting_pressed(key: String) {
      if key == "history" {
         save("history", "[]");
         define_settings();
         toast("Matches cleared");
         return;
      }
      let Some(index) = key
         .strip_prefix("match-")
         .and_then(|index| index.parse::<usize>().ok())
      else {
         return;
      };
      if let Some(found) = history().get(index) {
         open(found);
      }
   }
}
