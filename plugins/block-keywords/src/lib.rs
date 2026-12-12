use std::{
   cell::RefCell,
   collections::VecDeque,
};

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
   host::{
      current_user,
      now,
   },
   json::{
      Kind,
      Value,
   },
   log::{
      Level,
      write as log_write,
   },
   regex::{
      Pattern,
      PatternFlags,
   },
   rewrite::intercept,
   ui::toast,
};
use sunbird_sdk::{
   Api,
   Event,
};

const OWN_MESSAGES_MAX: usize = 512;
const TOP_UP_PAGES: usize = 3;
const TOP_UP_BUDGET_MS: u64 = 2500;

#[derive(Clone, sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "blockedWords",
      title = "Blocked words",
      description = "One per line (commas also split entries when regex is off; when regex is on, commas stay part of the pattern)",
      default = "",
      multiline
   )]
   blocked_words:        String,
   #[setting(
      key = "useRegex",
      title = "Treat entries as regular expressions",
      description = "Match one regex pattern per line (commas stay inside patterns, e.g. a{2,4})",
      default = false
   )]
   use_regex:            bool,
   #[setting(
      key = "caseSensitive",
      title = "Case sensitive",
      default = false
   )]
   case_sensitive:       bool,
   #[setting(
      key = "checkEmbeds",
      title = "Also check embeds",
      default = true
   )]
   check_embeds:         bool,
   #[setting(
      key = "notifyInvalidRegex",
      title = "Warn on invalid regular expressions",
      description = "Show a toast when regex mode is enabled and an entry cannot be compiled",
      default = true
   )]
   notify_invalid_regex: bool,
}

struct Matcher {
   pattern: Pattern,
}

impl Matcher {
   fn compile(entry: &str, use_regex: bool, case_sensitive: bool) -> Result<Self, String> {
      let case_flags = if case_sensitive {
         PatternFlags::empty()
      } else {
         PatternFlags::IGNORE_CASE
      };
      // Unicode mode is required for \p{L} and \p{N} in literal token boundaries.
      let flags = if use_regex {
         case_flags
      } else {
         case_flags | PatternFlags::UNICODE
      };
      let source = if use_regex {
         entry.to_owned()
      } else {
         let escaped = escape_literal(entry);
         format!(r"(?<![\p{{L}}\p{{N}}_]){escaped}(?![\p{{L}}\p{{N}}_])")
      };
      let pattern = Pattern::parse(&source, flags)?;
      Ok(Self { pattern })
   }

   fn is_match(&self, haystack: &str) -> bool {
      !self.pattern.find(haystack).is_empty()
   }
}

struct State {
   options:                Options,
   matchers:               Vec<Matcher>,
   last_invalid_signature: String,
   current_user_id:        Option<u64>,
   own_messages:           VecDeque<u64>,
   _subscriptions:         Vec<Subscription>,
   _response_interceptor:  Option<Interceptor>,
}

impl State {
   fn new(
      options: Options,
      subscriptions: Vec<Subscription>,
      response_interceptor: Interceptor,
   ) -> Self {
      let mut state = Self {
         options,
         matchers: Vec::new(),
         last_invalid_signature: String::new(),
         current_user_id: current_user(),
         own_messages: VecDeque::new(),
         _subscriptions: subscriptions,
         _response_interceptor: Some(response_interceptor),
      };
      state.rebuild_matchers(false);
      state
   }

   fn resolve_self_id(&mut self) -> Option<u64> {
      if self.current_user_id.is_none() {
         self.current_user_id = current_user();
      }
      self.current_user_id
   }

   fn remember_own_message(&mut self, id: u64) {
      if self.own_messages.contains(&id) {
         return;
      }
      if self.own_messages.len() >= OWN_MESSAGES_MAX {
         self.own_messages.pop_front();
      }
      self.own_messages.push_back(id);
   }

   fn rebuild_matchers(&mut self, show_toast: bool) {
      let use_regex = self.options.use_regex;
      let case_sensitive = self.options.case_sensitive;
      let notify_invalid_regex = self.options.notify_invalid_regex;
      // Regex mode splits only on newlines so quantifiers like `{2,4}` stay intact.
      let entries: Vec<&str> = if use_regex {
         self
            .options
            .blocked_words
            .lines()
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .collect()
      } else {
         self
            .options
            .blocked_words
            .split(['\n', ','])
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .collect()
      };

      if entries.is_empty() {
         self.matchers.clear();
         self.last_invalid_signature.clear();
         return;
      }

      let mut compiled = Vec::with_capacity(entries.len());
      let mut invalid = Vec::new();
      for entry in &entries {
         match Matcher::compile(entry, use_regex, case_sensitive) {
            Ok(matcher) => compiled.push(matcher),
            Err(err) => {
               invalid.push(*entry);
               log(Level::Warn, &format!("Invalid pattern \"{entry}\": {err}"));
            },
         }
      }
      self.matchers = compiled;

      if use_regex && !invalid.is_empty() {
         let signature = format!("{case_sensitive}|{}", invalid.join("\n"));
         if signature != self.last_invalid_signature {
            self.last_invalid_signature = signature;
            if show_toast && notify_invalid_regex {
               toast(&format!(
                  "{} blocked regex pattern(s) invalid",
                  invalid.len()
               ));
            }
         }
      } else {
         self.last_invalid_signature.clear();
      }
   }

   fn should_block(&mut self, message: &Value) -> bool {
      // Pass messages through until identity is known so own messages are never hidden.
      let Some(self_id) = self.resolve_self_id() else {
         return false;
      };

      let msg_id = message_id(message);
      match message_author_id(message) {
         Some(author) if author == self_id => {
            if let Some(id) = msg_id {
               self.remember_own_message(id);
            }
            return false;
         },
         None => {
            // Embed-only MESSAGE_UPDATE frames omit `author`.
            if msg_id.is_some_and(|id| self.own_messages.contains(&id)) {
               return false;
            }
         },
         Some(_) => {},
      }

      if self.matchers.is_empty() {
         return false;
      }

      let haystack = collect_searchable_text(message, self.options.check_embeds);
      if haystack.is_empty() {
         return false;
      }

      self.matchers.iter().any(|matcher| matcher.is_match(&haystack))
   }
}

thread_local! {
   static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn log(level: Level, message: &str) {
   log_write(level, &format!("[Block Keywords] {message}"));
}

fn set_current_user_id(user_id: u64) {
   STATE.with_borrow_mut(|state| {
      if let Some(state) = state.as_mut() {
         state.current_user_id = Some(user_id);
      }
   });
}

fn escape_literal(text: &str) -> String {
   let mut out = String::with_capacity(text.len() * 2);
   for ch in text.chars() {
      if "\\^$.*+?()[]{}|".contains(ch) {
         out.push('\\');
      }
      out.push(ch);
   }
   out
}

fn message_id(message: &Value) -> Option<u64> {
   message.get("id").and_then(|id| id.unsigned())
}

fn message_author_id(message: &Value) -> Option<u64> {
   message
      .get("author")
      .and_then(|author| author.get("id"))
      .and_then(|id| id.unsigned())
}

fn push_non_empty(parts: &mut Vec<String>, value: Option<Value>) {
   if let Some(text) = value.and_then(|v| v.text())
      && !text.is_empty()
   {
      parts.push(text);
   }
}

fn push_content_and_embeds(message: &Value, check_embeds: bool, parts: &mut Vec<String>) {
   push_non_empty(parts, message.get("content"));

   if !check_embeds {
      return;
   }

   if let Some(embeds) = message.get("embeds") {
      for embed in embeds.items() {
         push_non_empty(parts, embed.get("title"));
         push_non_empty(parts, embed.get("description"));
         push_non_empty(parts, embed.get("author").and_then(|author| author.get("name")));
         push_non_empty(parts, embed.get("footer").and_then(|footer| footer.get("text")));
         if let Some(fields) = embed.get("fields") {
            for field in fields.items() {
               push_non_empty(parts, field.get("name"));
               push_non_empty(parts, field.get("value"));
            }
         }
      }
   }
}

fn collect_searchable_text(message: &Value, check_embeds: bool) -> String {
   let mut parts = Vec::new();
   push_content_and_embeds(message, check_embeds, &mut parts);

   if let Some(snapshots) = message.get("message_snapshots") {
      for snapshot in snapshots.items() {
         if let Some(inner) = snapshot.get("message") {
            push_content_and_embeds(&inner, check_embeds, &mut parts);
         }
      }
   }

   parts.join("\n")
}

fn should_block_value(message: &Value) -> bool {
   STATE.with_borrow_mut(|state| {
      state
         .as_mut()
         .is_some_and(|state| state.should_block(message))
   })
}

fn visible(list: &[Value]) -> Vec<String> {
   list
      .iter()
      .filter(|message| !should_block_value(message))
      .map(Value::to_text)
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

fn query_value<'a>(query: &'a [(String, String)], key: &str) -> Option<&'a str> {
   query
      .iter()
      .find(|(existing, _)| existing == key)
      .map(|(_, value)| value.as_str())
}

async fn full_page(
   channel_path: &str,
   direction: &str,
   page_len: usize,
   mut anchor: Option<u64>,
   mut kept: Vec<String>,
) -> Option<Vec<String>> {
   let started = now();
   let mut last_raw_len = page_len;

   for _ in 0..TOP_UP_PAGES {
      if kept.len() >= page_len {
         break;
      }
      if now().saturating_sub(started) > TOP_UP_BUDGET_MS {
         return None;
      }
      let next_anchor = anchor?;
      let response =
         sunbird::plugin::discord::get(format!("{channel_path}?limit=100&{direction}={next_anchor}"))
            .await
            .ok()?;
      if !(200..300).contains(&response.status) {
         return None;
      }
      let more = Value::parse(&response.body)?;
      if more.kind() != Kind::Array {
         return None;
      }
      let items = more.items();
      last_raw_len = items.len();
      anchor = if direction == "before" {
         items.last().and_then(message_id)
      } else {
         items.first().and_then(message_id)
      };
      let more_visible = visible(&items);
      if direction == "before" {
         kept.extend(more_visible);
      } else {
         let mut next = more_visible;
         next.extend(kept);
         kept = next;
      }
      if last_raw_len < 100 {
         break;
      }
   }

   if kept.len() < page_len && last_raw_len == 100 {
      return None;
   }
   if direction == "before" {
      kept.truncate(page_len);
   } else {
      let start = kept.len().saturating_sub(page_len);
      kept = kept[start..].to_vec();
   }
   Some(kept)
}

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   MessageCreate,
   MessageUpdate,
   Ready,
   MessagesGet,
}

struct BlockKeywords;

#[sunbird_sdk::plugin(
   tags: Hook,
   settings: Options,
   grants: [rewrite, discord_write],
   description: "Hides messages containing words or patterns you choose",
   version: "1.0.4",
   author: "Toxin.Zero",
   restart: true,
)]
impl Plugin for BlockKeywords {
   async fn init() -> Result<(), String> {
      let options = Options::load();
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };

      let mut subscriptions = vec![
         intercept(Hook::MessageCreate.into(), Event::MessageCreate.name(), all)?,
         intercept(Hook::MessageUpdate.into(), Event::MessageUpdate.name(), all)?,
      ];
      // READY is absent from the mobile 356207 registry; treat it as best-effort.
      subscriptions.extend(subscribe(Hook::Ready.into(), Event::Ready.name(), all).ok());

      let response_interceptor = intercept_responses(Hook::MessagesGet.into(), &Route {
         method:   Some(Method::Get),
         endpoint: Api::Messages.into(),
      });

      STATE.set(Some(State::new(
         options,
         subscriptions,
         response_interceptor,
      )));
      Ok(())
   }

   fn rewrite(tag: Hook, payload: &Payload) -> rewrite_handler::Verdict {
      if !matches!(tag, Hook::MessageCreate | Hook::MessageUpdate) {
         return rewrite_handler::Verdict::Keep;
      }

      if should_block_value(&payload.json()) {
         rewrite_handler::Verdict::Drop
      } else {
         rewrite_handler::Verdict::Keep
      }
   }

   async fn gateway_event(tag: Hook, payload: &Payload) {
      if tag != Hook::Ready {
         return;
      }

      let user_id = payload
         .json()
         .get("user")
         .and_then(|user| user.get("id"))
         .and_then(|id| id.unsigned());
      if let Some(user_id) = user_id {
         set_current_user_id(user_id);
      }
   }

   async fn discord_rewrite_response(
      tag: Hook,
      request: Request,
      status: u16,
      body: &sunbird::plugin::entities::Body,
   ) -> Option<Response> {
      if tag != Hook::MessagesGet || !(200..300).contains(&status) {
         return None;
      }

      let list = body.json()?;
      if list.kind() != Kind::Array {
         return None;
      }
      let list = list.items();
      let kept = visible(&list);
      if kept.len() == list.len() {
         return None;
      }

      let page_len = list.len();
      let query = &request.query;
      let limit = query_value(query, "limit")
         .and_then(|value| value.parse::<usize>().ok())
         .unwrap_or(50);
      let refill = match request.channel {
         Some(channel) if page_len >= limit && query_value(query, "around").is_none() => {
            let channel_path = format!("/channels/{channel}/messages");
            let direction = if query_value(query, "after").is_some() {
               "after"
            } else {
               "before"
            };
            let anchor = if direction == "before" {
               list.last().and_then(message_id)
            } else {
               list.first().and_then(message_id)
            };
            drop(list);
            full_page(&channel_path, direction, page_len, anchor, kept.clone()).await
         },
         _ => None,
      };

      Some(Response {
         status,
         body: to_array_text(&refill.unwrap_or(kept)),
      })
   }

   async fn setting_changed(_key: OptionsKey, options: Options) {
      STATE.with_borrow_mut(|state| {
         if let Some(state) = state.as_mut() {
            state.options = options;
            state.rebuild_matchers(true);
         }
      });
   }
}
