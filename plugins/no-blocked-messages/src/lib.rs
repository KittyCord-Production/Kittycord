use std::cell::RefCell;

use exports::sunbird::plugin::rewrite_handler;
use sunbird::plugin::{
   discord::{
      Interceptor,
      Method,
      Request,
      Response,
      Route,
   },
   discord_write::intercept_responses,
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   host::now,
   json::Value,
   log::{
      Level,
      write,
   },
   rewrite::{
      enqueue,
      intercept,
   },
   storage,
   stores::{
      Cell,
      sql,
   },
};
use sunbird_sdk::{
   Api,
   Event,
};

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "applyToIgnored",
      title = "Also hide ignored users",
      description = "Hide messages from users you marked as Ignored (Discord Ignore), not only \
                     Blocked",
      default = true
   )]
   apply_to_ignored: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   MessageCreate,
   MessageUpdate,
   RelationshipAdd,
   RelationshipUpdate,
   RelationshipRemove,
   RelationshipsGet,
   MessagesGet,
}

const REL_BLOCKED: u64 = 2;
const CACHE_KEY: &str = "relationships";
const TOP_UP_PAGES: usize = 3;
const TOP_UP_BUDGET_MS: u64 = 2500;
const RETRY_MS: u64 = 5_000;
const RETRY_MAX_MS: u64 = 300_000;

thread_local! {
   static STATE: RefCell<State> = RefCell::new(State::new());
   static HOOKS: RefCell<Vec<Subscription>> = const { RefCell::new(Vec::new()) };
   static INTERCEPTORS: RefCell<Vec<Interceptor>> = const { RefCell::new(Vec::new()) };
}

#[derive(sunbird_sdk::ToJson)]
struct Cache {
   blocked: Vec<String>,
   ignored: Vec<String>,
}

#[derive(Clone, Copy)]
struct Retry {
   at:    u64,
   delay: u64,
}

struct State {
   blocked: Vec<String>,
   ignored: Vec<String>,
   retry:   Option<Retry>,
}

impl State {
   fn new() -> State {
      State {
         blocked: Vec::new(),
         ignored: Vec::new(),
         retry:   None,
      }
   }

   fn should_hide(&self, user_id: Option<&str>) -> bool {
      let Some(user_id) = user_id else {
         return false;
      };
      self.blocked.iter().any(|id| id == user_id)
         || (Options::load().apply_to_ignored && self.ignored.iter().any(|id| id == user_id))
   }

   /// Every user whose messages are hidden now.
   fn hidden(&self) -> Vec<String> {
      let mut ids = self.blocked.clone();
      if Options::load().apply_to_ignored {
         ids.extend(self.ignored.iter().cloned());
      }
      ids
   }

   fn apply_relationship(&mut self, rel: &Value) {
      let Some(id) = relationship_id(rel) else {
         return;
      };
      let blocked = rel.get("type").and_then(|v| v.unsigned()) == Some(REL_BLOCKED);
      self.blocked.retain(|existing| existing != &id);
      if blocked {
         self.blocked.push(id.clone());
      }
      let ignored = rel
         .get("user_ignored")
         .and_then(|v| v.boolean())
         .unwrap_or(false);
      self.ignored.retain(|existing| existing != &id);
      if ignored {
         self.ignored.push(id);
      }
   }

   fn remove_relationship(&mut self, rel: &Value) {
      let Some(id) = relationship_id(rel) else {
         return;
      };
      self.blocked.retain(|existing| existing != &id);
      self.ignored.retain(|existing| existing != &id);
   }

   fn replace_from_list(&mut self, list: &[Value]) {
      self.retry = None;
      self.blocked.clear();
      self.ignored.clear();
      for rel in list {
         self.apply_relationship(rel);
      }
      let _ = storage::set(
         CACHE_KEY,
         &Cache {
            blocked: self.blocked.clone(),
            ignored: self.ignored.clone(),
         }
         .to_json(),
      );
   }

   fn read_cache(&mut self) {
      let Some(cached) = storage::get(CACHE_KEY) else {
         return;
      };
      let Some(cached) = Value::parse(&cached) else {
         return;
      };
      if let Some(blocked) = cached.get("blocked") {
         for id in blocked.items() {
            if let Some(id) = id.text() {
               self.blocked.push(id);
            }
         }
      }
      if let Some(ignored) = cached.get("ignored") {
         for id in ignored.items() {
            if let Some(id) = id.text() {
               self.ignored.push(id);
            }
         }
      }
   }
}

fn snowflake_str(value: &Value) -> Option<String> {
   if value.kind() == sunbird::plugin::json::Kind::Text {
      return value.text();
   }
   value.unsigned().map(|id| id.to_string())
}

fn relationship_id(rel: &Value) -> Option<String> {
   snowflake_str(&rel.get("id")?).or_else(|| {
      rel.get("user")
         .and_then(|user| user.get("id"))
         .and_then(|id| snowflake_str(&id))
   })
}

fn author_id(message: &Value) -> Option<String> {
   message
      .get("author")
      .and_then(|author| author.get("id"))
      .and_then(|id| snowflake_str(&id))
}

fn text_author_id(text: &str) -> Option<String> {
   author_id(&Value::parse(text)?)
}

fn text_id(text: &str) -> Option<String> {
   Value::parse(text).and_then(|v| v.get("id").and_then(|id| snowflake_str(&id)))
}

fn raw_visible(raw: &[String]) -> Vec<String> {
   raw.iter()
      .filter(|text| {
         !STATE.with(|state| state.borrow().should_hide(text_author_id(text).as_deref()))
      })
      .cloned()
      .collect()
}

fn visible(list: &[Value]) -> Vec<String> {
   list
      .iter()
      .filter(|message| {
         !STATE.with(|state| state.borrow().should_hide(author_id(message).as_deref()))
      })
      .map(|message| message.to_text())
      .collect()
}

fn to_array_text(items: &[String]) -> String {
   let mut out = String::from("[");
   for (index, item) in items.iter().enumerate() {
      if index > 0 {
         out.push(',');
      }
      out.push_str(item);
   }
   out.push(']');
   out
}

fn query_value(query: &[(String, String)], key: &str) -> Option<String> {
   query
      .iter()
      .find(|(existing, _)| existing == key)
      .map(|(_, value)| value.clone())
}

/// Relationships as Phoenix stores them. Ignoring someone who is not a friend
/// leaves a type 0 entry that READY carries but `/users/@me/relationships`
/// leaves out, so the API alone never sees most ignored users.
async fn stored_relationships() -> Vec<Value> {
   let rows = match sql(
      "SELECT CAST(v AS TEXT) FROM relationships".to_owned(),
      Vec::new(),
   )
   .await
   {
      Ok(rows) => rows,
      Err(err) => {
         write(
            Level::Warn,
            &format!("reading Phoenix's relationships: {err}"),
         );
         return Vec::new();
      },
   };
   rows
      .rows
      .into_iter()
      .filter_map(|row| {
         match row.into_iter().next()? {
            Cell::Text(text) => Value::parse(&text),
            Cell::Blob(bytes) => Value::parse(&String::from_utf8(bytes).ok()?),
            _ => None,
         }
      })
      .collect()
}

/// Replaces the state with `fetched` plus the stored relationships it lacks.
async fn replace_relationships(fetched: Vec<Value>) {
   let mut list = fetched;
   for rel in stored_relationships().await {
      let id = relationship_id(&rel);
      if id.is_some() && !list.iter().any(|known| relationship_id(known) == id) {
         list.push(rel);
      }
   }
   STATE.with_borrow_mut(|state| state.replace_from_list(&list));
}

async fn load_relationships() -> Result<(), String> {
   let fetched = async {
      let response = sunbird::plugin::discord::get("/users/@me/relationships".to_owned()).await?;
      if !(200..300).contains(&response.status) {
         return Err(format!("relationships HTTP {}", response.status));
      }
      let Some(data) = Value::parse(&response.body) else {
         return Err("relationships JSON".to_owned());
      };
      if data.kind() != sunbird::plugin::json::Kind::Array {
         return Err("relationships is not a JSON array".to_owned());
      }
      Ok(data.items())
   }
   .await;
   match fetched {
      Ok(list) => {
         replace_relationships(list).await;
         Ok(())
      },
      Err(err) => {
         // Phoenix's store still knows them before the session is up.
         let stored = stored_relationships().await;
         if !stored.is_empty() {
            STATE.with_borrow_mut(|state| {
               let retry = state.retry;
               state.replace_from_list(&stored);
               state.retry = retry;
            });
         }
         Err(err)
      },
   }
}

/// Drops what Phoenix already holds from `users`, which the hooks never saw:
/// messages cached or drawn before the user was blocked or ignored, or before
/// the plugin started. Phoenix keeps each message under `<channel>:<message>`.
async fn purge(users: Vec<String>) {
   if users.is_empty() {
      return;
   }
   let marks = vec!["?"; users.len()].join(",");
   let query = format!(
      "SELECT k FROM messages WHERE CAST(json_extract(CAST(v AS TEXT), '$.author.id') AS TEXT) IN \
       ({marks})"
   );
   let rows = match sql(query, users).await {
      Ok(rows) => rows,
      Err(err) => {
         write(Level::Warn, &format!("reading Phoenix's messages: {err}"));
         return;
      },
   };
   let mut dropped = 0;
   for row in rows.rows {
      let key = match row.into_iter().next() {
         Some(Cell::Text(text)) => text,
         Some(Cell::Blob(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
         _ => continue,
      };
      let Some((channel, message)) = key.split_once(':') else {
         continue;
      };
      let (Ok(channel), Ok(message)) = (channel.parse::<u64>(), message.parse::<u64>()) else {
         continue;
      };
      let delete = format!(r#"{{"id":"{message}","channel_id":"{channel}"}}"#);
      match enqueue(Event::MessageDelete.name(), &delete) {
         Ok(()) => dropped += 1,
         Err(err) => {
            write(Level::Warn, &format!("dropping a cached message: {err:?}"));
            return;
         },
      }
   }
   if dropped > 0 {
      write(Level::Info, &format!("dropped {dropped} cached messages"));
   }
}

async fn full_page(channel_path: &str, direction: &str, page: &[Value]) -> Option<Vec<String>> {
   let texts: Vec<String> = page.iter().map(|value| value.to_text()).collect();
   let started = now();
   let mut kept = visible(page);
   let mut raw: Vec<String> = texts;
   for _ in 0..TOP_UP_PAGES {
      if kept.len() >= page.len() {
         break;
      }
      if now() - started > TOP_UP_BUDGET_MS {
         return None;
      }
      let anchor = if direction == "before" {
         raw.last().and_then(|text| text_id(text))
      } else {
         raw.first().and_then(|text| text_id(text))
      };
      let anchor = anchor?;
      let response =
         sunbird::plugin::discord::get(format!("{channel_path}?limit=100&{direction}={anchor}"))
            .await
            .ok()?;
      if !(200..300).contains(&response.status) {
         return None;
      }
      let more = Value::parse(&response.body)?;
      if more.kind() != sunbird::plugin::json::Kind::Array {
         return None;
      }
      let more: Vec<String> = more.items().iter().map(|item| item.to_text()).collect();
      raw = more;
      let more_visible: Vec<String> = raw_visible(&raw);
      if direction == "before" {
         kept.extend(more_visible);
      } else {
         let mut next = more_visible;
         next.extend(kept);
         kept = next;
      }
      if raw.len() < 100 {
         break;
      }
   }
   if kept.len() < page.len() && raw.len() == 100 {
      return None;
   }
   if direction == "before" {
      kept.truncate(page.len());
   } else {
      let start = kept.len().saturating_sub(page.len());
      kept = kept[start..].to_vec();
   }
   Some(kept)
}

struct NoBlockedMessages;

#[sunbird_sdk::plugin(
      grants: [rewrite, discord_write],
   description: "Hides messages from blocked (and optionally ignored) users completely",
   version: "1.2.0",
   author: "Nachtasyl",
   restart: true,
   tags: Hook,
   settings: Options,
)]
impl Plugin for NoBlockedMessages {
   async fn init() -> Result<(), String> {
      STATE.with_borrow_mut(|state| state.read_cache());
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      let mut hooks = Vec::new();
      hooks.push(intercept(
         Hook::MessageCreate.into(),
         Event::MessageCreate.name(),
         all,
      )?);
      hooks.push(intercept(
         Hook::MessageUpdate.into(),
         Event::MessageUpdate.name(),
         all,
      )?);
      for (tag, name) in [
         (Hook::RelationshipAdd, Event::RelationshipAdd.name()),
         (Hook::RelationshipUpdate, Event::RelationshipUpdate.name()),
         (Hook::RelationshipRemove, Event::RelationshipRemove.name()),
      ] {
         hooks.push(subscribe(tag.into(), name, all)?);
      }
      HOOKS.set(hooks);
      let interceptors = vec![
         intercept_responses(Hook::RelationshipsGet.into(), &Route {
            method:   Some(Method::Get),
            endpoint: Api::Relationships.into(),
         }),
         intercept_responses(Hook::MessagesGet.into(), &Route {
            method:   Some(Method::Get),
            endpoint: Api::Messages.into(),
         }),
      ];
      INTERCEPTORS.set(interceptors);
      if let Err(err) = load_relationships().await {
         write(Level::Warn, &format!("loading relationships: {err}"));
         STATE.with_borrow_mut(|state| {
            state.retry = Some(Retry {
               at:    0,
               delay: RETRY_MS,
            });
         });
      }
      purge(STATE.with(|state| state.borrow().hidden())).await;
      Ok(())
   }

   async fn setting_changed(_key: OptionsKey, _options: Options) {
      purge(STATE.with(|state| state.borrow().hidden())).await;
   }

   async fn gateway_event(tag: Hook, payload: &Payload) {
      let json = payload.json();
      let was = STATE.with(|state| state.borrow().hidden());
      match tag {
         Hook::RelationshipAdd | Hook::RelationshipUpdate => {
            STATE.with_borrow_mut(|state| state.apply_relationship(&json));
         },
         Hook::RelationshipRemove => {
            STATE.with_borrow_mut(|state| state.remove_relationship(&json));
         },
         _ => return,
      }
      let mut now = STATE.with(|state| state.borrow().hidden());
      now.retain(|id| !was.contains(id));
      purge(now).await;
   }

   fn rewrite(tag: Hook, payload: &Payload) -> rewrite_handler::Verdict {
      let json = payload.json();
      match tag {
         Hook::MessageCreate | Hook::MessageUpdate => {
            if STATE.with(|state| state.borrow().should_hide(author_id(&json).as_deref())) {
               rewrite_handler::Verdict::Drop
            } else {
               rewrite_handler::Verdict::Keep
            }
         },
         _ => rewrite_handler::Verdict::Keep,
      }
   }

   async fn discord_rewrite_response(
      tag: Hook,
      request: Request,
      status: u16,
      body: &sunbird::plugin::entities::Body,
   ) -> Option<Response> {
      if tag == Hook::RelationshipsGet {
         if !(200..300).contains(&status) {
            return None;
         }
         let text = body.text()?;
         let data = Value::parse(&text)?;
         if data.kind() == sunbird::plugin::json::Kind::Array {
            replace_relationships(data.items()).await;
         }
         return None;
      }
      if tag != Hook::MessagesGet {
         return None;
      }
      let due = STATE.with_borrow_mut(|state| {
         let retry = state.retry.filter(|retry| now() >= retry.at)?;
         state.retry = Some(Retry {
            at:    now() + retry.delay,
            delay: (retry.delay * 2).min(RETRY_MAX_MS),
         });
         Some(())
      });
      if due.is_some()
         && let Err(err) = load_relationships().await
      {
         write(Level::Warn, &format!("loading relationships: {err}"));
      }
      if !(200..300).contains(&status) {
         return None;
      }
      let text = body.text()?;
      let list = Value::parse(&text)?;
      if list.kind() != sunbird::plugin::json::Kind::Array {
         return None;
      }
      let list = list.items();
      let kept = visible(&list);
      if kept.len() == list.len() {
         return None;
      }
      let query = &request.query;
      let limit = query_value(query, "limit")
         .and_then(|value| value.parse::<usize>().ok())
         .unwrap_or(50);
      let refill = match request.channel {
         Some(channel) if list.len() >= limit && query_value(query, "around").is_none() => {
            let channel_path = format!("/channels/{channel}/messages");
            let direction = if query_value(query, "after").is_some() {
               "after"
            } else {
               "before"
            };
            full_page(&channel_path, direction, &list).await
         },
         _ => None,
      };
      Some(Response {
         status,
         body: to_array_text(&refill.unwrap_or(kept)),
      })
   }
}
