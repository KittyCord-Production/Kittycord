use std::{
   cell::RefCell,
   collections::HashSet,
};

use sunbird::plugin::{
   discord_write::{
      Write,
      WriteMethod,
      send,
   },
   entities::Message,
   host::sleep,
   json::Value,
   types::Icon,
   ui::{
      Action,
      Choice,
      MessageAction,
      add_message_action,
      choose,
      toast,
   },
};

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "series",
      title = "Series",
      description = "One per line as Name: emojis. A line starting with ! sends super reactions",
      default = "Fire: 🔥💀😭\nHype: 🔥💯🚀🙌\nSad: 😭💔🥀\nClown: 🤡🎪🎈",
      multiline
   )]
   series: String,
   #[setting(
      key = "words",
      title = "Words to spell",
      description = "Comma-separated",
      default = "W, L, OK, YES, NO"
   )]
   words:  String,
}

/// A message takes 20 different reactions.
const MAX_REACTIONS: usize = 20;
/// Discord takes about four reactions a second in a channel.
const GAP_MS: u32 = 400;

#[derive(Clone)]
struct Series {
   name:  String,
   text:  String,
   burst: bool,
}

impl Series {
   fn choice(&self) -> Choice {
      let label = if self.name == self.text || self.name.starts_with("Spell ") {
         self.name.clone()
      } else {
         format!("{}  {}", self.name, self.text)
      };
      Choice {
         label:  if self.burst {
            format!("Super {label}")
         } else {
            label
         },
         icon:   None,
         danger: false,
      }
   }
}

#[derive(Default)]
struct Held {
   action:  Option<Action>,
   /// What the menu row lists, in order.
   entries: Vec<Series>,
   /// Messages being reacted to, so a second press waits for the first.
   busy:    HashSet<u64>,
}

thread_local! {
   static HELD: RefCell<Held> = RefCell::default();
}

const ZWJ: char = '\u{200d}';

/// Variation selectors, keycaps, skin tones and tag characters join the emoji
/// before them.
const fn joins(char: char) -> bool {
   matches!(char, '\u{fe0e}' | '\u{fe0f}' | '\u{20e3}' | '\u{1f3fb}'..='\u{1f3ff}' | '\u{e0020}'..='\u{e007f}')
}

const fn flag(char: char) -> bool {
   matches!(char, '\u{1f1e6}'..='\u{1f1ff}')
}

/// The emoji opening `text`, with its joiners, skin tones and flag pair.
fn cluster(text: &str) -> &str {
   let mut chars = text.char_indices();
   let Some((_, first)) = chars.next() else {
      return text;
   };
   let mut end = first.len_utf8();
   let mut last = first;
   let mut flags = usize::from(flag(first));
   for (at, char) in chars {
      let pair = flags == 1 && flag(char);
      if !(last == ZWJ || char == ZWJ || joins(char) || pair) {
         break;
      }
      flags += usize::from(flag(char));
      end = at + char.len_utf8();
      last = char;
   }
   &text[..end]
}

fn emoji_name(text: &str) -> usize {
   text
      .find(|char: char| !(char.is_ascii_alphanumeric() || char == '_' || char == '~'))
      .unwrap_or(text.len())
}

/// `<:name:id>` or `<a:name:id>` opening `text` as the reaction route takes
/// it, and its length.
fn custom(text: &str) -> Option<(String, usize)> {
   let inner = text.strip_prefix('<')?;
   let rest = inner
      .strip_prefix("a:")
      .or_else(|| inner.strip_prefix(':'))?;
   let name = &rest[..emoji_name(rest)];
   let digits = rest[name.len()..].strip_prefix(':')?;
   let id = &digits[..digits.find(|char: char| !char.is_ascii_digit())?];
   if name.is_empty() || id.is_empty() || !digits[id.len()..].starts_with('>') {
      return None;
   }
   let length = text.len() - digits.len() + id.len() + 1;
   Some((format!("{name}:{id}"), length))
}

/// The distinct emojis in `text`, as the reaction route takes them.
fn emojis(text: &str) -> Vec<String> {
   let mut keys = Vec::new();
   let mut rest = text.trim();
   while !rest.is_empty() {
      let (key, length) = custom(rest).unwrap_or_else(|| {
         let emoji = cluster(rest);
         (emoji.to_owned(), emoji.len())
      });
      if !keys.contains(&key) {
         keys.push(key);
      }
      rest = rest[length..].trim_start();
   }
   keys
}

/// A leading `!` asks for super reactions.
fn super_of(text: &str) -> (bool, &str) {
   text
      .strip_prefix('!')
      .map_or((false, text), |rest| (true, rest.trim_start()))
}

fn series_list(options: &Options) -> Vec<Series> {
   options
      .series
      .lines()
      .filter_map(|line| {
         let (burst, text) = super_of(line.trim());
         let (name, list) = match text.split_once(": ") {
            Some((name, list)) if !name.contains(['<', ':']) => (name.trim(), list.trim()),
            _ => (text, text),
         };
         (!list.is_empty()).then(|| {
            Series {
               name: name.to_owned(),
               text: list.to_owned(),
               burst,
            }
         })
      })
      .collect()
}

/// Look-alikes for when a word repeats a letter, since a message takes each
/// emoji once.
const LOOKALIKES: &[(char, &[&str])] = &[
   ('A', &["🅰\u{fe0f}"]),
   ('B', &["🅱\u{fe0f}"]),
   ('C', &["©\u{fe0f}"]),
   ('E', &["📧"]),
   ('H', &["♓"]),
   ('I', &["ℹ\u{fe0f}"]),
   ('M', &["Ⓜ\u{fe0f}", "♏"]),
   ('N', &["♑"]),
   ('O', &["🅾\u{fe0f}", "⭕"]),
   ('P', &["🅿\u{fe0f}"]),
   ('R', &["®\u{fe0f}"]),
   ('S', &["💲"]),
   ('T', &["✝\u{fe0f}"]),
   ('U', &["⛎"]),
   ('V', &["♈"]),
   ('X', &["❌", "✖\u{fe0f}"]),
   ('Z', &["💤"]),
   ('!', &["❗", "❕", "‼\u{fe0f}"]),
   ('?', &["❓", "❔", "⁉\u{fe0f}"]),
   ('#', &["#\u{fe0f}\u{20e3}"]),
   ('*', &["*\u{fe0f}\u{20e3}"]),
   ('+', &["➕"]),
   ('-', &["➖"]),
];

fn letters(char: char) -> Vec<String> {
   let lookalikes = LOOKALIKES
      .iter()
      .find(|(letter, _)| *letter == char)
      .map_or(&[][..], |(_, emojis)| emojis)
      .iter()
      .map(|&emoji| emoji.to_owned());
   let own = if char.is_ascii_uppercase() {
      char::from_u32(0x1F1E6 + u32::from(char) - u32::from('A')).map(String::from)
   } else if char.is_ascii_digit() {
      Some(format!("{char}\u{fe0f}\u{20e3}"))
   } else {
      None
   };
   own.into_iter().chain(lookalikes).collect()
}

/// `word` in letter emojis, or `None` when a letter has none left. Spaces keep
/// regional indicators from pairing into flags.
fn spell(word: &str, burst: bool) -> Option<Series> {
   let word = word.to_uppercase();
   let mut used: Vec<String> = Vec::new();
   for char in word.chars().filter(|char| !char.is_whitespace()) {
      let emoji = letters(char)
         .into_iter()
         .find(|option| !used.contains(option))?;
      used.push(emoji);
   }
   (!used.is_empty()).then(|| {
      Series {
         name: format!("Spell {word}"),
         text: used.join(" "),
         burst,
      }
   })
}

fn encode(text: &str) -> String {
   text
      .bytes()
      .map(|byte| {
         if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b':') {
            char::from(byte).to_string()
         } else {
            format!("%{byte:02X}")
         }
      })
      .collect()
}

/// Adds one reaction, waiting out one rate limit.
async fn put(path: String) -> Result<(), String> {
   let write = || {
      Write {
         method: WriteMethod::Put,
         path:   path.clone(),
         body:   None,
      }
   };
   let mut response = send(write()).await.map_err(|err| format!("{err:?}"))?;
   if response.status == 429 {
      let wait = Value::parse(&response.body)
         .and_then(|body| body.get("retry_after")?.number())
         .unwrap_or(1.0);
      #[expect(
         clippy::cast_possible_truncation,
         clippy::cast_sign_loss,
         reason = "clamped"
      )]
      sleep((wait * 1000.0).clamp(0.0, 60_000.0) as u32).await;
      response = send(write()).await.map_err(|err| format!("{err:?}"))?;
   }
   if (200..300).contains(&response.status) {
      return Ok(());
   }
   Err(
      Value::parse(&response.body)
         .and_then(|body| body.get("message")?.text())
         .unwrap_or_else(|| format!("HTTP {}", response.status)),
   )
}

async fn react(message: &Message, series: &Series) -> Result<(), String> {
   let (Some(channel), Some(id)) = (message.channel(), message.id()) else {
      return Ok(());
   };
   let keys = emojis(&series.text);
   if keys.len() > MAX_REACTIONS {
      toast(&format!("Only the first {MAX_REACTIONS} fit on a message"));
   }
   if !HELD.with_borrow_mut(|held| held.busy.insert(id)) {
      return Err("Still reacting to this message".to_owned());
   }
   let query = if series.burst { "?type=1" } else { "" };
   let total = keys.len().min(MAX_REACTIONS);
   let mut result = Ok(());
   for (index, key) in keys.iter().take(MAX_REACTIONS).enumerate() {
      if index > 0 {
         sleep(GAP_MS).await;
      }
      let path = format!(
         "/channels/{channel}/messages/{id}/reactions/{}/@me{query}",
         encode(key)
      );
      if let Err(err) = put(path).await {
         result = Err(format!("Stopped at {} of {total}: {err}", index + 1));
         break;
      }
   }
   HELD.with_borrow_mut(|held| held.busy.remove(&id));
   result
}

/// Replaces the menu row with one listing the settings' series and words.
fn refresh(options: &Options) {
   let entries: Vec<Series> = series_list(options)
      .into_iter()
      .chain(options.words.split(',').filter_map(|word| {
         let (burst, text) = super_of(word.trim());
         spell(text, burst)
      }))
      .collect();
   let children = entries.iter().map(Series::choice).collect();
   HELD.with_borrow_mut(|held| {
      held.action = None;
      if !entries.is_empty() {
         held.action = add_message_action(0, &MessageAction {
            row: Choice {
               label:  "Add Reaction Series".to_owned(),
               icon:   Some(Icon::Mana("EmojiGrinningFaceWithBigEyes".to_owned())),
               danger: false,
            },
            priority: 0,
            conditional: false,
            children,
         })
         .ok();
      }
      held.entries = entries;
   });
}

/// The row's entry `child`, or one picked from a list on phones, which show no
/// submenus.
async fn entry(child: Option<u32>) -> Option<Series> {
   let child = match child {
      Some(child) => child,
      None => {
         let rows = HELD.with_borrow(|held| held.entries.iter().map(Series::choice).collect());
         choose(Some("Add Reaction Series".to_owned()), None, rows).await?
      },
   };
   HELD.with_borrow(|held| held.entries.get(usize::try_from(child).ok()?).cloned())
}

struct EmojiSpam;

#[sunbird_sdk::plugin(
   settings: Options,
   grants: [discord_write],
   description: "Reacts to a message with a series of emojis, or spells a word in letter emojis",
   version: "1.0.0",
   author: "vimjoyer",
)]
impl Plugin for EmojiSpam {
   async fn init() -> Result<(), String> {
      refresh(&Options::load());
      Ok(())
   }

   async fn setting_changed(_key: OptionsKey, options: Options) {
      refresh(&options);
   }

   async fn message_action(_tag: u32, child: Option<u32>, message: &Message) {
      let Some(series) = entry(child).await else {
         return;
      };
      if let Err(err) = react(message, &series).await {
         toast(&err);
      }
   }
}
