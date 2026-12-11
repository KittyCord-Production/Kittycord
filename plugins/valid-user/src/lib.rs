use std::{
   cell::{
      OnceCell,
      RefCell,
   },
   collections::{
      HashMap,
      HashSet,
      VecDeque,
   },
};

use exports::sunbird::plugin::rewrite_handler;
use sunbird::plugin::{
   discord::{
      Interceptor,
      Method,
      Request,
      Response,
      Route,
      get,
   },
   discord_write::intercept_responses,
   entities::Body,
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   host::{
      current_user,
      defer,
      sleep,
   },
   json::Value,
   log::{
      Level,
      write,
   },
   rewrite::{
      enqueue,
      intercept,
   },
   stores::{
      Cell,
      sql,
   },
   tweaks::{
      Held,
      take,
   },
};
use sunbird_sdk::{
   Api,
   Event,
   Tweak,
};

const USERS_MAX: usize = 20_000;
const MISSES_MAX: usize = 5_000;
const WAITING_MAX: usize = 2_000;
/// Also the most ids one users query binds.
const PENDING_MAX: usize = 500;
// A message with more unknown users than this, like a bot's leaderboard, gets
// what the cache has and never a request of the plugin's own.
const ASK_MAX: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   MessageCreate,
   MessageUpdate,
   MessageDelete,
   MessageDeleteBulk,
   Messages,
   Profile,
   Lookup,
}

#[derive(Clone, sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
struct User {
   id:            String,
   username:      String,
   global_name:   Option<String>,
   discriminator: Option<String>,
   avatar:        Option<String>,
   #[json(skip_if_none)]
   bot:           Option<bool>,
}

#[derive(sunbird_sdk::ToJson)]
struct Update {
   id:         u64,
   channel_id: u64,
   #[json(skip_if_none)]
   guild_id:   Option<u64>,
   mentions:   Vec<User>,
}

/// A message whose mentions wait on `unknown`, by `(channel, message)`.
struct Waiting {
   guild:    Option<u64>,
   mentions: Vec<User>,
   /// How many of `mentions` Discord sent.
   given:    usize,
   unknown:  Vec<u64>,
   added:    bool,
}

// Resolve the account at most once per synchronous batch. It can change
// across callbacks and awaits.
#[derive(Default)]
struct Account(OnceCell<Option<u64>>);

impl Account {
   fn id(&self) -> Option<u64> {
      *self.0.get_or_init(current_user)
   }
}

#[derive(Default)]
struct State {
   users:    HashMap<u64, User>,
   misses:   HashSet<u64>,
   waiting:  HashMap<(u64, u64), Waiting>,
   /// Ids being looked up, and whether the API may be asked for each.
   pending:  HashMap<u64, bool>,
   batch:    Vec<u64>,
   fetch:    VecDeque<u64>,
   fetching: bool,
}

thread_local! {
   static STATE: RefCell<State> = RefCell::new(State::default());
   static HOOKS: RefCell<Vec<Subscription>> = const { RefCell::new(Vec::new()) };
   static INTERCEPTORS: RefCell<Vec<Interceptor>> = const { RefCell::new(Vec::new()) };
   static HELD: RefCell<Option<Held>> = const { RefCell::new(None) };
}

fn mention_ids(text: &str, out: &mut Vec<u64>) {
   for part in text.split("<@").skip(1) {
      let part = part.strip_prefix('!').unwrap_or(part);
      let digits = part.bytes().take_while(u8::is_ascii_digit).count();
      if (17..=20).contains(&digits)
         && part[digits..].starts_with('>')
         && let Ok(id) = part[..digits].parse()
         && !out.contains(&id)
      {
         out.push(id);
      }
   }
}

fn mention_ids_in(value: Option<Value>, out: &mut Vec<u64>) {
   if let Some(text) = value.and_then(|value| value.text()) {
      mention_ids(&text, out);
   }
}

fn items(value: Option<Value>) -> Vec<Value> {
   value.map(|value| value.items()).unwrap_or_default()
}

/// Every id mentioned in the message's text, its embeds and its forwards.
fn mentioned(message: &Value, out: &mut Vec<u64>) {
   mention_ids_in(message.get("content"), out);
   for embed in items(message.get("embeds")) {
      mention_ids_in(embed.get("title"), out);
      mention_ids_in(embed.get("description"), out);
      mention_ids_in(
         embed.get("footer").and_then(|footer| footer.get("text")),
         out,
      );
      mention_ids_in(
         embed.get("author").and_then(|author| author.get("name")),
         out,
      );
      for field in items(embed.get("fields")) {
         mention_ids_in(field.get("name"), out);
         mention_ids_in(field.get("value"), out);
      }
   }
   for snapshot in items(message.get("message_snapshots")) {
      if let Some(inner) = snapshot.get("message") {
         mentioned(&inner, out);
      }
   }
}

/// Updates `message` once no lookup it waits on is running, and keeps it while
/// mentions nobody looked up remain, since a click on one fetches its user.
fn flush(
   channel: u64,
   message: u64,
   entry: &mut Waiting,
   pending: &HashMap<u64, bool>,
   account: &Account,
) -> bool {
   if entry.unknown.iter().any(|unknown| pending.contains_key(unknown)) {
      return true;
   }
   if entry.added {
      // The account can switch while a lookup runs, so the added mentions
      // leave out whoever is signed in when the update goes out.
      let Some(me) = account.id() else {
         return true;
      };
      entry.added = false;
      let mentions = entry
         .mentions
         .iter()
         .enumerate()
         .filter(|&(at, user)| at < entry.given || user.id.parse::<u64>() != Ok(me))
         .map(|(_, user)| user.clone())
         .collect();
      let update = Update {
         id: message,
         channel_id: channel,
         guild_id: entry.guild,
         mentions,
      };
      if let Err(err) = enqueue(Event::MessageUpdate.name(), &update.to_json()) {
         write(Level::Warn, &format!("updating a message: {err:?}"));
      }
   }
   !entry.unknown.is_empty()
}

fn id_of(value: &Value, key: &str) -> Option<u64> {
   value.get(key)?.unsigned()
}

impl State {
   fn learn(&mut self, value: Option<Value>, account: &Account) -> Option<User> {
      let user = User::from_json(value?)?;
      let id = user.id.parse().ok()?;
      self.settle(id, Some(&user), account);
      if self.users.len() >= USERS_MAX {
         self.users.clear();
      }
      self.users.insert(id, user.clone());
      Some(user)
   }

   /// Ends the lookup of `id`, and hands Discord an update for each message
   /// that gained a mention and has no lookup left running.
   fn settle(&mut self, id: u64, user: Option<&User>, account: &Account) {
      self.pending.remove(&id);
      let pending = &self.pending;
      self.waiting.retain(|&(channel, message), entry| {
         let Some(at) = entry.unknown.iter().position(|unknown| *unknown == id) else {
            return true;
         };
         if let Some(user) = user {
            entry.unknown.swap_remove(at);
            entry.mentions.push(user.clone());
            entry.added = true;
         }
         flush(channel, message, entry, pending, account)
      });
   }

   fn miss(&mut self, id: u64, account: &Account) {
      if self.misses.len() >= MISSES_MAX {
         self.misses.clear();
      }
      self.misses.insert(id);
      self.settle(id, None, account);
   }

   /// Queues `id` for a lookup, false once too many are queued.
   fn queue(&mut self, id: u64, ask: bool) -> bool {
      if let Some(may) = self.pending.get_mut(&id) {
         *may |= ask;
         return true;
      }
      if self.pending.len() >= PENDING_MAX {
         return false;
      }
      if self.batch.is_empty() {
         defer(Hook::Lookup.into(), 0);
      }
      self.batch.push(id);
      self.pending.insert(id, ask);
      true
   }

   /// Adds the known users `message` mentions. Returns the mentions it holds
   /// now, how many of them Discord sent, and the ids still unknown.
   fn fill(&mut self, message: &Value, account: &Account) -> (Vec<User>, usize, Vec<u64>) {
      let mut mentions = items(message.get("mentions"))
         .into_iter()
         .filter_map(|value| self.learn(Some(value), account))
         .collect::<Vec<_>>();
      let given = mentions.len();
      let mut ids = Vec::new();
      mentioned(message, &mut ids);
      if ids.is_empty() {
         return (mentions, given, Vec::new());
      }
      let Some(me) = account.id() else {
         return (mentions, given, Vec::new());
      };
      let mut unknown = Vec::new();
      for id in ids {
         // Phoenix already knows the signed-in user. Adding them to mentions
         // would turn a tag in an embed or forward into a native ping.
         if me == id || mentions.iter().any(|user| user.id.parse::<u64>() == Ok(id)) {
            continue;
         }
         if let Some(user) = self.users.get(&id) {
            mentions.push(user.clone());
         } else if !self.misses.contains(&id) {
            unknown.push(id);
         }
      }
      if mentions.len() > given {
         message.set("mentions", &mentions.as_slice().to_json());
      }
      (mentions, given, unknown)
   }

   /// Fills what is known now and waits on the rest, so the message updates
   /// once they arrive.
   fn watch(&mut self, message: &Value, account: &Account) {
      let (Some(id), Some(channel)) = (id_of(message, "id"), id_of(message, "channel_id")) else {
         return;
      };
      self.learn(message.get("author"), account);
      // An update without content, like a pin, keeps what it waits for.
      if message.get("content").is_none() {
         return;
      }
      if let Some(quoted) = message.get("referenced_message") {
         self.fill(&quoted, account);
      }
      let (mentions, given, unknown) = self.fill(message, account);
      self.waiting.remove(&(channel, id));
      // Bot lists and logs mention many people, so their users wait for a
      // click to open one.
      let person = !message
         .get("author")
         .and_then(|author| author.get("bot"))
         .and_then(|bot| bot.boolean())
         .unwrap_or(false)
         && message.get("webhook_id").is_none();
      let ask = person && unknown.len() <= ASK_MAX;
      let unknown = unknown
         .into_iter()
         .filter(|unknown| self.queue(*unknown, ask))
         .collect::<Vec<_>>();
      if unknown.is_empty() {
         return;
      }
      if self.waiting.len() >= WAITING_MAX {
         self.waiting.clear();
      }
      self.waiting.insert((channel, id), Waiting {
         guild: id_of(message, "guild_id"),
         mentions,
         given,
         unknown,
         added: false,
      });
   }
}

/// Phoenix often has the user stored from elsewhere, and one query beats any
/// request.
async fn cached(ids: &[u64]) -> Vec<String> {
   let marks = vec!["?"; ids.len()].join(",");
   let query = format!("SELECT CAST(v AS TEXT) FROM users WHERE k IN ({marks})");
   let keys = ids.iter().map(|id| format!("{id:020}")).collect();
   match sql(query, keys).await {
      Ok(rows) => {
         rows
            .rows
            .into_iter()
            .filter_map(|row| {
               match row.into_iter().next()? {
                  Cell::Text(text) => Some(text),
                  Cell::Blob(bytes) => String::from_utf8(bytes).ok(),
                  _ => None,
               }
            })
            .collect()
      },
      Err(err) => {
         write(Level::Warn, &format!("reading Phoenix's users: {err}"));
         Vec::new()
      },
   }
}

/// One profile at a time, since Discord rate limits them hard. `/users/{id}`
/// answers user accounts with 403, and the profile works for them.
async fn fetch() {
   loop {
      let Some(id) = STATE.with_borrow_mut(|state| {
         let id = state.fetch.pop_front();
         state.fetching = id.is_some();
         id
      }) else {
         return;
      };
      let path = format!("/users/{id}/profile?with_mutual_guilds=false&with_mutual_friends=false");
      let (status, body) = match get(path).await {
         Ok(response) => (response.status, Value::parse(&response.body)),
         Err(_) => (0, None),
      };
      if status == 429 {
         let after = body
            .and_then(|body| body.get("retry_after"))
            .and_then(|after| after.number())
            .unwrap_or(1.0);
         STATE.with_borrow_mut(|state| state.fetch.push_front(id));
         #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped to Discord's retry window"
         )]
         sleep((after.clamp(0.5, 60.0) * 1000.0) as u32).await;
         continue;
      }
      let user = body
         .filter(|_| status == 200)
         .and_then(|body| body.get("user"));
      STATE.with_borrow_mut(|state| {
         let account = Account::default();
         if state.learn(user, &account).is_none() {
            state.miss(id, &account);
         }
      });
   }
}

struct ValidUser;

#[sunbird_sdk::plugin(
   grants: [rewrite, discord_write],
   description: "Fixes mentions of people Phoenix hasn't loaded showing up as @unknown-user",
   version: "1.1.1",
   author: "yuax",
   tags: Hook,
)]
impl Plugin for ValidUser {
   async fn init() -> Result<(), String> {
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      HOOKS.set(vec![
         intercept(Hook::MessageCreate.into(), Event::MessageCreate.name(), all)?,
         intercept(Hook::MessageUpdate.into(), Event::MessageUpdate.name(), all)?,
         subscribe(Hook::MessageDelete.into(), Event::MessageDelete.name(), all)?,
         subscribe(
            Hook::MessageDeleteBulk.into(),
            Event::MessageDeleteBulk.name(),
            all,
         )?,
      ]);
      INTERCEPTORS.set(vec![
         intercept_responses(Hook::Messages.into(), &Route {
            method:   Some(Method::Get),
            endpoint: Api::Messages.into(),
         }),
         intercept_responses(Hook::Profile.into(), &Route {
            method:   Some(Method::Get),
            endpoint: Api::Profile.into(),
         }),
      ]);
      // Clicking a mention of someone unloaded opens their profile, which this
      // plugin learns them from.
      match take(Tweak::OpenUnloadedUsers.name()) {
         Ok(held) => HELD.set(Some(held)),
         Err(err) => {
            write(
               Level::Info,
               &format!("mentions of unloaded users stay unclickable: {}", err.name()),
            );
         },
      }
      Ok(())
   }

   fn rewrite(_tag: Hook, payload: &Payload) -> rewrite_handler::Verdict {
      STATE.with_borrow_mut(|state| state.watch(&payload.json(), &Account::default()));
      rewrite_handler::Verdict::Keep
   }

   async fn gateway_event(tag: Hook, payload: &Payload) {
      let json = payload.json();
      let Some(channel) = id_of(&json, "channel_id") else {
         return;
      };
      let ids = match tag {
         Hook::MessageDelete => id_of(&json, "id").into_iter().collect(),
         Hook::MessageDeleteBulk => {
            items(json.get("ids"))
               .into_iter()
               .filter_map(|id| id.unsigned())
               .collect()
         },
         _ => Vec::new(),
      };
      STATE.with_borrow_mut(|state| {
         for id in ids {
            state.waiting.remove(&(channel, id));
         }
      });
   }

   async fn discord_rewrite_response(
      tag: Hook,
      _request: Request,
      status: u16,
      body: &Body,
   ) -> Option<Response> {
      if status != 200 {
         return None;
      }
      if tag == Hook::Profile {
         let user = body.json()?.get("user");
         STATE.with_borrow_mut(|state| state.learn(user, &Account::default()));
         return None;
      }
      let list = body.json()?.items();
      STATE.with_borrow_mut(|state| {
         let account = Account::default();
         // Authors go first, since a message often mentions someone who wrote
         // further up the same page.
         for message in &list {
            state.learn(message.get("author"), &account);
         }
         for message in &list {
            state.watch(message, &account);
         }
      });
      None
   }

   async fn deferred(tag: Hook, _id: u64) {
      if tag != Hook::Lookup {
         return;
      }
      let ids = STATE.with_borrow_mut(|state| std::mem::take(&mut state.batch));
      let rows = cached(&ids).await;
      let start = STATE.with_borrow_mut(|state| {
         let account = Account::default();
         for text in rows {
            state.learn(Value::parse(&text), &account);
         }
         for id in ids {
            match state.pending.get(&id) {
               Some(true) => state.fetch.push_back(id),
               // Unasked ids give up without a miss, so a message that may ask
               // still can, and a click on the mention still fetches the user.
               Some(false) => state.settle(id, None, &account),
               None => {},
            }
         }
         let start = !state.fetching && !state.fetch.is_empty();
         state.fetching |= start;
         start
      });
      if start {
         fetch().await;
      }
   }
}
