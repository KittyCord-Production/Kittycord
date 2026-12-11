use std::{
   borrow::Cow,
   cell::RefCell,
   collections::{
      HashMap,
      VecDeque,
   },
   ops::Range,
};

use exports::sunbird::plugin::{
   discord_write_handler::RequestVerdict,
   messages_handler,
   rewrite_handler,
};
use sunbird::plugin::{
   discord::{
      Endpoint,
      Interceptor,
      Method,
      Pattern as PathPattern,
      Request,
      Response,
      Route,
      get,
   },
   discord_write::{
      Write,
      WriteMethod,
      intercept_requests,
      intercept_responses,
      send,
   },
   entities::{
      Body,
      Message,
      StickerFormat,
      StickerItem,
   },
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
      running_on,
      sleep,
   },
   json::{
      Kind,
      Value,
   },
   log::{
      Level,
      write,
   },
   messages::{
      PickHook,
      SendHook,
      hook_emoji_picks,
      hook_send,
      hook_sticker_picks,
   },
   regex::{
      Found,
      Pattern,
      PatternFlags,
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
   types::{
      Place,
      Platform,
   },
   ui::toast,
};
use sunbird_sdk::{
   Api,
   Event,
};

#[derive(Clone, Copy, sunbird_sdk::Choice)]
enum EmojiSize {
   #[choice(value = "48", label = "48")]
   Px48,
   #[choice(value = "32", label = "32")]
   Px32,
   #[choice(value = "64", label = "64")]
   Px64,
   #[choice(value = "96", label = "96")]
   Px96,
   #[choice(value = "128", label = "128")]
   Px128,
   #[choice(value = "160", label = "160")]
   Px160,
}

#[derive(Clone, Copy, sunbird_sdk::Choice)]
enum StickerSize {
   #[choice(value = "160", label = "160")]
   Px160,
   #[choice(value = "80", label = "80")]
   Px80,
   #[choice(value = "320", label = "320")]
   Px320,
   #[choice(value = "512", label = "512")]
   Px512,
}

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "enableStreamQualityBypass",
      title = "Unlock Nitro stream quality",
      description = "Allow streaming in 1080p, 1440p, Source, and 60 FPS without Nitro",
      default = true,
      tweak = UnlockStreamQuality
   )]
   #[expect(
      dead_code,
      reason = "the host holds the stream unlock while the switch is on"
   )]
   stream_quality:       bool,
   #[setting(
      key = "enableAppearanceBypass",
      title = "Unlock Nitro themes and app icons",
      description = "Allow Nitro color themes and app icons in Settings, Appearance, on this \
                     device",
      default = true
   )]
   appearance:           bool,
   #[setting(key = "emojiSize", title = "Emoji size", default = EmojiSize::Px48)]
   emoji_size:           EmojiSize,
   #[setting(
      key = "useHyperLinks",
      title = "Hide links behind the name",
      description = "Send [name](link) instead of the bare link",
      default = true
   )]
   use_hyper_links:      bool,
   #[setting(
      key = "hyperLinkText",
      title = "Link text",
      description = "{{NAME}} is replaced with the emoji or sticker name",
      default = "{{NAME}}"
   )]
   hyper_link_text:      String,
   #[setting(key = "stickerSize", title = "Sticker size", default = StickerSize::Px160)]
   sticker_size:         StickerSize,
   #[setting(
      key = "renderFakeEmojis",
      title = "Render fake emojis",
      description = "Display fake Nitro emoji links as real custom emojis",
      default = true
   )]
   render_fake_emojis:   bool,
   #[setting(
      key = "renderFakeStickers",
      title = "Render fake stickers",
      description = "Display fake Nitro sticker links as real stickers",
      default = true
   )]
   render_fake_stickers: bool,
   #[setting(
      key = "renderFakeGifs",
      title = "Render fake GIFs",
      description = "Display hyperlinked GIFs as clean native GIF embeds",
      default = true
   )]
   render_fake_gifs:     bool,
   #[setting(
      key = "renderOwnMessages",
      title = "Include your own messages",
      description = "Also render fake emojis, stickers, and GIFs in your own messages",
      default = false
   )]
   render_own_messages:  bool,
   #[setting(
      key = "forceFake",
      title = "Always spoof emojis",
      description = "Send external and animated emojis as links even when you have Nitro (useful \
                     when external emojis are blocked)",
      default = false
   )]
   force_fake:           bool,
}

impl Options {
   const fn rendering(&self) -> bool {
      self.render_fake_emojis || self.render_fake_stickers || self.render_fake_gifs
   }

   /// `url`, or `[text](url)` with the name in the link text.
   fn linked(&self, name: &str, url: String) -> String {
      if !self.use_hyper_links {
         return url;
      }
      let mut out = String::from("[");
      out.push_str(&self.hyper_link_text.replace("{{NAME}}", name));
      out.push_str("](");
      out.push_str(&url);
      out.push(')');
      out
   }
}

#[derive(Clone, Copy, sunbird_sdk::Tag)]
enum Hook {
   Message,
   GuildCreate,
   ChannelCreate,
   EmojisUpdate,
   StickersUpdate,
   Ready,
   UserUpdate,
   ReadySupplemental,
   Reload,
   Tier,
   Sticker,
   Perks,
   SettingsProto,
   SettingsPush,
}

/// Desktop writes servers to its cache for minutes after READY_SUPPLEMENTAL (26
/// of 100 at first on build 2233), so reads repeat for the 5 minutes after it,
/// and after that while each read finds more servers.
const SETTLE_MS: u64 = 300_000;
const RELOAD_GAP_MS: u64 = 15_000;
const PARSE_CHUNK: usize = 10;
const TRANSFORMED_LIMIT: usize = 2048;

#[derive(sunbird_sdk::FromJson)]
struct RawEmoji {
   id:        Option<u64>,
   name:      Option<String>,
   animated:  Option<bool>,
   available: Option<bool>,
}

#[derive(sunbird_sdk::FromJson)]
struct RawSticker {
   id:          Option<u64>,
   name:        Option<String>,
   format_type: Option<u8>,
   available:   Option<bool>,
}

#[derive(sunbird_sdk::FromJson)]
struct Ided {
   id: Option<u64>,
}

/// A cached guild row, a GUILD_CREATE, or a GUILD_EMOJIS_UPDATE or
/// GUILD_STICKERS_UPDATE.
#[derive(sunbird_sdk::FromJson)]
struct Guild {
   id:       Option<u64>,
   guild_id: Option<u64>,
   #[json(default)]
   emojis:   Vec<RawEmoji>,
   #[json(default)]
   stickers: Vec<RawSticker>,
   #[json(default)]
   channels: Vec<Ided>,
}

#[derive(sunbird_sdk::FromJson)]
struct Account {
   id:           Option<u64>,
   premium_type: Option<u64>,
}

#[derive(sunbird_sdk::FromJson)]
struct Ready {
   user: Option<Account>,
}

#[derive(sunbird_sdk::ToJson)]
struct Outgoing {
   content: String,
}

struct Emoji {
   id:        u64,
   name:      String,
   animated:  bool,
   available: bool,
   guild:     u64,
}

struct Sticker {
   name:      String,
   format:    StickerFormat,
   available: bool,
   guild:     u64,
}

#[derive(Default)]
struct State {
   emojis:           HashMap<u64, Emoji>,
   by_name:          HashMap<String, Vec<u64>>,
   stickers:         HashMap<u64, Sticker>,
   channel_guild:    HashMap<u64, u64>,
   /// The emoji last picked for each name, which `:name:` in the message box
   /// means.
   picked:           HashMap<String, u64>,
   /// The emoji and sticker ids of messages we rewrote, so delayed embed-only
   /// MESSAGE_UPDATE frames drop their fake embeds too.
   transformed:      HashMap<u64, Vec<u64>>,
   transformed_by:   VecDeque<u64>,
   /// The real tier before any spoofing, from the app's cache. None until the
   /// account has synced there once.
   premium:          Option<u64>,
   /// The unspoofed tier recorded for an account on mobile, where synthetic
   /// USER_UPDATE frames advertise Nitro to unlock the App Icon page.
   real_premium:     Option<(u64, u64)>,
   user:             Option<u64>,
   settle_by:        u64,
   loaded_guilds:    Option<usize>,
   loaded_at:        u64,
   growing:          bool,
   fetching_me:      bool,
   /// The account's own user from READY, USER_UPDATE or the app's cache, by
   /// id, before any perks were granted.
   base_user:        Option<(u64, String)>,
   /// Sticker picks waiting for `deferred` to post them, by sticker to channel.
   pending_stickers: HashMap<u64, u64>,
}

impl State {
   fn add_emojis(&mut self, guild: u64, list: &[RawEmoji]) {
      for raw in list {
         let (Some(id), Some(name)) = (raw.id, raw.name.as_deref()) else {
            continue;
         };
         if name.is_empty() {
            continue;
         }

         let previous = self.emojis.get(&id).map(|known| known.name.as_str());
         if previous != Some(name) {
            if let Some(stale) = previous
               && let Some(ids) = self.by_name.get_mut(stale)
            {
               ids.retain(|&known| known != id);
               if ids.is_empty() {
                  self.by_name.remove(stale);
               }
            }
            self.by_name.entry(name.to_owned()).or_default().push(id);
         }

         self.emojis.insert(id, Emoji {
            id,
            name: name.to_owned(),
            animated: raw.animated.unwrap_or(false),
            available: raw.available != Some(false),
            guild,
         });
      }
   }

   fn add_stickers(&mut self, guild: u64, list: &[RawSticker]) {
      for raw in list {
         let (Some(id), Some(name), Some(format)) = (
            raw.id,
            raw.name.as_deref(),
            raw.format_type.and_then(sticker_format),
         ) else {
            continue;
         };
         if name.is_empty() {
            continue;
         }
         self.stickers.insert(id, Sticker {
            name: name.to_owned(),
            format,
            available: raw.available != Some(false),
            guild,
         });
      }
   }

   fn add_guild(&mut self, guild: u64, blob: &Guild) {
      self.add_emojis(guild, &blob.emojis);
      self.add_stickers(guild, &blob.stickers);
   }

   fn guild_of(&self, place: &Place) -> Option<u64> {
      place
         .channel
         .and_then(|channel| self.channel_guild.get(&channel).copied())
         .or(place.guild)
   }

   /// What Discord lets a non-Nitro user send: the server's own static emojis.
   /// With Nitro, anything (external emoji permission is not checked). While
   /// the tier is unknown, emojis go out untouched rather than as links for
   /// Nitro users.
   fn usable(&self, emoji: &Emoji, guild: Option<u64>, options: &Options) -> bool {
      emoji.available
         && ((!options.force_fake && self.premium.unwrap_or(1) > 0)
            || (!emoji.animated && Some(emoji.guild) == guild))
   }

   fn usable_sticker(&self, sticker: &Sticker, guild: Option<u64>) -> bool {
      sticker.available && (self.premium.unwrap_or(1) > 0 || Some(sticker.guild) == guild)
   }

   fn remember(&mut self, message: u64, ids: Vec<u64>) {
      if self.transformed.insert(message, ids).is_none() {
         self.transformed_by.push_back(message);
      }
      if self.transformed.len() > TRANSFORMED_LIMIT
         && let Some(oldest) = self.transformed_by.pop_front()
      {
         self.transformed.remove(&oldest);
      }
   }
}

struct Patterns {
   /// `<a:name:id>` tokens and `:name:` shortcodes.
   mention:      Pattern,
   code:         Pattern,
   emoji_link:   Pattern,
   sticker_link: Pattern,
   /// The id and extension of a CDN asset url, or of an embed's.
   asset:        Pattern,
   gif_link:     Pattern,
   gif_url:      Pattern,
}

impl Patterns {
   fn parse() -> Result<Self, String> {
      let global = PatternFlags::GLOBAL;
      let links = PatternFlags::GLOBAL | PatternFlags::IGNORE_CASE;
      Ok(Self {
         mention:      Pattern::parse(r"(?<!\\)<a?:(\w+):(\d+)>|(?<![\\<]):(\w+):(?!\d)", global)?,
         code:         Pattern::parse(r"```[\s\S]*?```|`[^`\n]+`", global)?,
         emoji_link:   Pattern::parse(&cdn_links("emojis", "png|jpe?g|webp|gif"), links)?,
         sticker_link: Pattern::parse(&cdn_links("stickers", "png|webp|gif|apng|json"), links)?,
         asset:        Pattern::parse(
            r"/(emojis|stickers)/(\d{15,22})\.(\w+)",
            PatternFlags::IGNORE_CASE,
         )?,
         gif_link:     Pattern::parse(r"\[([^\]\n]*)\]\((https?://[^\s)<>]+)\)", global)?,
         gif_url:      Pattern::parse(
            r"^https?://(?:(?:www\.)?(?:tenor\.com/view/|giphy\.com/gifs/|klipy\.com/gifs/)|(?:media\d*|c|i)\.tenor\.com/|(?:media\d*|i)\.giphy\.com/|static\.klipy\.com/|[^\s?#]+\.gif(?:[?#]|$))",
            PatternFlags::IGNORE_CASE,
         )?,
      })
   }

   /// The id and lowercased extension of a CDN emoji or sticker url.
   fn asset(&self, url: &str) -> Option<(u64, String)> {
      let hit = self.asset.find(url).into_iter().next()?;
      let id = group(url, &hit, 1)?.parse().ok()?;
      Some((id, group(url, &hit, 2)?.to_ascii_lowercase()))
   }

   fn gif(&self, url: &str) -> bool {
      !self.gif_url.find(url).is_empty()
   }
}

/// `[label](url)` or a bare url (not inside `<...>`, `(...)` or `[...]`) to a CDN asset.
fn cdn_links(path: &str, extensions: &str) -> String {
   let mut url = String::from(r"https?://(?:cdn\.discordapp\.com|media\.discordapp\.net)/");
   url.push_str(path);
   url.push_str(r"/\d{15,22}\.(?:");
   url.push_str(extensions);
   url.push_str(r")(?:[?#][^\s)<>]*)?");
   let mut source = String::from(r"\[([^\]\n]*)\]\((");
   source.push_str(&url);
   source.push_str(r")\)|(?<![<(\[])(");
   source.push_str(&url);
   source.push(')');
   source
}

struct Live {
   patterns:      Patterns,
   _hooks:        Vec<Subscription>,
   _interceptors: Vec<Interceptor>,
   _send:         SendHook,
   _picks:        [PickHook; 2],
}

thread_local! {
   static STATE: RefCell<State> = RefCell::new(State::default());
   static LIVE: RefCell<Option<Live>> = const { RefCell::new(None) };
}

const fn sticker_format(number: u8) -> Option<StickerFormat> {
   match number {
      1 => Some(StickerFormat::Png),
      2 => Some(StickerFormat::Apng),
      3 => Some(StickerFormat::Lottie),
      4 => Some(StickerFormat::Gif),
      _ => None,
   }
}

/// Capture group `index` of `hit`, counting from 1.
fn group<'a>(text: &'a str, hit: &Found, index: usize) -> Option<&'a str> {
   let span = (*hit.groups.get(index - 1)?)?;
   text.get(span.start as usize..span.end as usize)
}

/// `text` with each match of `pattern` replaced by what `each` returns, or kept
/// on `None`.
fn replace_found(
   pattern: &Pattern,
   text: &str,
   mut each: impl FnMut(&str, &Found) -> Option<String>,
) -> String {
   let mut out = String::with_capacity(text.len());
   let mut last = 0;
   for hit in pattern.find(text) {
      let (start, end) = (hit.whole.start as usize, hit.whole.end as usize);
      let (Some(before), Some(replacement)) = (text.get(last..start), each(text, &hit)) else {
         continue;
      };
      out.push_str(before);
      out.push_str(&replacement);
      last = end;
   }
   out.push_str(text.get(last..).unwrap_or_default());
   out
}

/// `text` with `each` applied to every stretch outside code spans and blocks.
fn outside_code(code: &Pattern, text: &str, mut each: impl FnMut(&str) -> String) -> String {
   let mut out = String::with_capacity(text.len());
   let mut last = 0;
   for hit in code.find(text) {
      let (start, end) = (hit.whole.start as usize, hit.whole.end as usize);
      let (Some(before), Some(block)) = (text.get(last..start), text.get(start..end)) else {
         continue;
      };
      out.push_str(&each(before));
      out.push_str(block);
      last = end;
   }
   out.push_str(&each(text.get(last..).unwrap_or_default()));
   out
}

/// Runs of two or more spaces and tabs as one space, trimmed.
fn tidy(text: &str) -> String {
   let mut out = String::with_capacity(text.len());
   let mut run = String::new();
   for character in text.chars() {
      if matches!(character, ' ' | '\t') {
         run.push(character);
         continue;
      }
      out.push_str(if run.chars().count() > 1 { " " } else { &run });
      run.clear();
      out.push(character);
   }
   out.push_str(if run.chars().count() > 1 { " " } else { &run });
   out.trim().to_owned()
}

/// As JavaScript's `encodeURIComponent`.
fn encode_component(text: &str, out: &mut String) {
   const HEX: &[u8; 16] = b"0123456789ABCDEF";
   for byte in text.bytes() {
      if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
         out.push(char::from(byte));
      } else {
         out.push('%');
         out.push(char::from(HEX[usize::from(byte >> 4)]));
         out.push(char::from(HEX[usize::from(byte & 15)]));
      }
   }
}

/// `+` as space and `%XX` escapes decoded, or `text` as is when an escape is
/// malformed.
fn decode_component(text: &str) -> String {
   let bytes = text.as_bytes();
   let mut out = Vec::with_capacity(bytes.len());
   let mut at = 0;
   while at < bytes.len() {
      match bytes[at] {
         b'%' => {
            let Some(byte) = text
               .get(at + 1..at + 3)
               .and_then(|hex| u8::from_str_radix(hex, 16).ok())
            else {
               return text.to_owned();
            };
            out.push(byte);
            at += 3;
         },
         b'+' => {
            out.push(b' ');
            at += 1;
         },
         byte => {
            out.push(byte);
            at += 1;
         },
      }
   }
   String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

/// The last value of query parameter `key` in `url`, matched
/// case-insensitively.
fn query_param(url: &str, key: &str) -> Option<String> {
   let (_, query) = url.split_once('?')?;
   let query = query.split('#').next().unwrap_or_default();
   query
      .split('&')
      .filter(|part| !part.is_empty())
      .filter_map(|part| {
         let (name, value) = part.split_once('=').unwrap_or((part, ""));
         decode_component(name)
            .eq_ignore_ascii_case(key)
            .then(|| decode_component(value))
      })
      .next_back()
}

fn emoji_name(raw: &str) -> Option<String> {
   let cleaned = raw
      .trim_matches(':')
      .chars()
      .filter(|character| character.is_ascii_alphanumeric() || *character == '_')
      .take(32)
      .collect::<String>();
   (cleaned.len() >= 2).then_some(cleaned)
}

const fn invisible(character: char) -> bool {
   matches!(
      character,
      '\u{200B}'..='\u{200F}' | '\u{2060}' | '\u{2800}' | '\u{FEFF}'
   )
}

fn sticker_name(raw: &str) -> Option<String> {
   let cleaned = raw
      .chars()
      .filter(|character| !invisible(*character))
      .collect::<String>();
   let name = cleaned.trim().chars().take(32).collect::<String>();
   (!name.is_empty()).then_some(name)
}

/// A GIF link label that shows nothing.
fn blank_label(label: &str) -> bool {
   label.chars().all(|character| {
      character.is_whitespace() || invisible(character) || matches!(character, '.' | '_' | '-')
   })
}

fn whitespace_at(character: Option<char>) -> bool {
   character.is_some_and(char::is_whitespace)
}

fn emoji_link(emoji: &Emoji, options: &Options) -> String {
   let mut url = String::from("https://cdn.discordapp.com/emojis/");
   url.push_str(&emoji.id.to_string());
   url.push_str(if emoji.animated {
      ".gif?size="
   } else {
      ".webp?size="
   });
   url.push_str(options.emoji_size.as_str());
   url.push_str("&name=");
   encode_component(&emoji.name, &mut url);
   url.push_str("&lossless=true");
   options.linked(&emoji.name, url)
}

/// A link shows an animated PNG sticker's first frame only.
fn sticker_link(id: u64, sticker: &Sticker, options: &Options) -> String {
   let mut url = String::from("https://media.discordapp.net/stickers/");
   url.push_str(&id.to_string());
   url.push_str(if matches!(sticker.format, StickerFormat::Gif) {
      ".gif?size="
   } else {
      ".png?size="
   });
   url.push_str(options.sticker_size.as_str());
   url.push_str("&name=");
   encode_component(&sticker.name, &mut url);
   options.linked(&sticker.name, url)
}

/// Rewrites `<a:name:id>` tokens and `:name:` shortcodes the sender can't use
/// into links. A shortcode with a usable emoji stays: Phoenix turns a picked
/// emoji's `:name:` into its token itself after the send hook, by name, and
/// would land inside a token put there. Links need whitespace around them to
/// embed, one space between adjacent ones. A `:name:` shared by several servers
/// picks the first one seen when none of them is usable here. Until Phoenix has
/// resolved the message box's picks (`resolved`), a shortcode only means a
/// custom emoji when our picker put it there: a picked default emoji is also
/// `:name:` then, and a custom one sharing its name would replace it.
fn link_emojis(text: &str, guild: Option<u64>, resolved: bool) -> Option<String> {
   let options = Options::load();
   let rewritten = LIVE.with_borrow(|live| {
      let patterns = &live.as_ref()?.patterns;
      STATE.with_borrow(|state| {
         let mut linked = None;
         let out = replace_found(&patterns.mention, text, |whole, hit| {
            let emoji = if let Some(id) = group(whole, hit, 2) {
               let emoji = state.emojis.get(&id.parse().ok()?)?;
               if state.usable(emoji, guild, &options) {
                  return None;
               }
               emoji
            } else {
               let name = group(whole, hit, 3)?;
               let candidates = match state.picked.get(name) {
                  Some(id) => vec![*id],
                  None if resolved => state.by_name.get(name).cloned().unwrap_or_default(),
                  None => return None,
               };
               let emojis = candidates
                  .iter()
                  .filter_map(|id| state.emojis.get(id))
                  .collect::<Vec<_>>();
               if emojis
                  .iter()
                  .any(|emoji| state.usable(emoji, guild, &options))
               {
                  return None;
               }
               emojis.into_iter().find(|emoji| emoji.available)?
            };
            let (start, end) = (hit.whole.start as usize, hit.whole.end as usize);
            let mut out = String::new();
            if start > 0
               && linked != Some(start)
               && !whitespace_at(whole.get(..start)?.chars().next_back())
            {
               out.push(' ');
            }
            out.push_str(&emoji_link(emoji, &options));
            if end < whole.len() && !whitespace_at(whole.get(end..)?.chars().next()) {
               out.push(' ');
            }
            linked = Some(end);
            Some(out)
         });
         Some(out)
      })
   })?;
   (rewritten != text).then_some(rewritten)
}

/// Turns fake emoji and sticker links outside code into real ones, and unwraps
/// hyperlinked GIFs.
struct Render<'a> {
   options:  &'a Options,
   patterns: &'a Patterns,
   state:    &'a mut State,
   me:       Option<u64>,
}

impl Render<'_> {
   fn message(&mut self, message: &Message) {
      self.single(message);
      if let Some(referenced) = message.referenced() {
         self.message(&referenced);
      }
      for snapshot in message.snapshots() {
         self.message(&snapshot);
      }
   }

   fn single(&mut self, message: &Message) {
      if !self.options.render_own_messages
         && self.me.is_some()
         && message.author().and_then(|author| author.id()) == self.me
      {
         return;
      }
      // Embed-only MESSAGE_UPDATE frames carry no content.
      let Some(content) = message.content() else {
         if let Some(id) = message.id()
            && let Some(ids) = self.state.transformed.get(&id)
         {
            self.strip_embeds(message, ids);
         }
         return;
      };
      if !content.contains("http") {
         return;
      }

      let (mut ids, mut found) = (Vec::new(), Vec::new());
      let rendered = self.content(&content, &mut ids, &mut found);
      if rendered != content {
         let _ = message.set_content(&rendered);
      }

      if !found.is_empty() {
         let mut items = message.sticker_items();
         let existing = items.len();
         for item in found {
            if !items.iter().any(|kept| kept.id == item.id) {
               items.push(item);
            }
         }
         if items.len() > existing {
            let _ = message.set_sticker_items(&items);
         }
      }
      if !ids.is_empty() {
         self.strip_embeds(message, &ids);
         if let Some(id) = message.id() {
            self.state.remember(id, ids);
         }
      }
   }

   /// Drops the image embeds Discord made for links turned into emojis or
   /// stickers.
   fn strip_embeds(&self, message: &Message, ids: &[u64]) {
      let fake = |url: Option<String>| {
         url.and_then(|url| self.patterns.asset(&url))
            .is_some_and(|(id, _)| ids.contains(&id))
      };
      let indices = (0u32..)
         .zip(message.embeds())
         .filter(|(_, embed)| {
            fake(embed.url())
               || fake(embed.image().and_then(|media| media.url()))
               || fake(embed.thumbnail().and_then(|media| media.url()))
         })
         .map(|(index, _)| index)
         .collect::<Vec<_>>();
      if !indices.is_empty() {
         let _ = message.remove_embeds(&indices);
      }
   }

   fn content(&self, content: &str, ids: &mut Vec<u64>, found: &mut Vec<StickerItem>) -> String {
      let (options, patterns) = (self.options, self.patterns);
      let mut text = outside_code(&patterns.code, content, |part| {
         if !part.contains("http") {
            return part.to_owned();
         }
         let mut out = Cow::Borrowed(part);
         if options.render_fake_emojis {
            out = Cow::Owned(replace_found(&patterns.emoji_link, &out, |whole, hit| {
               self.emoji_token(whole, hit, ids)
            }));
         }
         if options.render_fake_stickers {
            out = Cow::Owned(replace_found(&patterns.sticker_link, &out, |whole, hit| {
               self.sticker_item(whole, hit, ids, found)
            }));
         }
         out.into_owned()
      });
      if !found.is_empty() {
         text = tidy(&text);
      }

      if options.render_fake_gifs && text.contains("](") {
         // A message that is only a hyperlinked GIF shows as the GIF alone when
         // the link is bare.
         let trimmed = text.trim();
         if let Some(hit) = patterns.gif_link.find(trimmed).first()
            && hit.whole.start == 0
            && hit.whole.end as usize == trimmed.len()
            && let Some(url) = group(trimmed, hit, 2)
            && patterns.gif(url)
         {
            return url.to_owned();
         }
         // Invisible-label GIF links beside text only hide the GIF's url; its
         // embed stays.
         let unwrapped = outside_code(&patterns.code, &text, |part| {
            replace_found(&patterns.gif_link, part, |whole, hit| {
               let (label, url) = (group(whole, hit, 1)?, group(whole, hit, 2)?);
               (patterns.gif(url) && blank_label(label)).then(String::new)
            })
         });
         if unwrapped != text {
            text = tidy(&unwrapped);
         }
      }
      text
   }

   fn emoji_token(&self, whole: &str, hit: &Found, ids: &mut Vec<u64>) -> Option<String> {
      let label = group(whole, hit, 1);
      let url = group(whole, hit, 2).or_else(|| group(whole, hit, 3))?;
      let (id, extension) = self.patterns.asset(url)?;
      let known = self.state.emojis.get(&id);
      let flag = query_param(url, "animated").map(|flag| flag.to_ascii_lowercase());
      let animated = extension == "gif"
         || matches!(flag.as_deref(), Some("true" | "1"))
         || (flag.as_deref() != Some("false") && known.is_some_and(|emoji| emoji.animated));
      if !ids.contains(&id) {
         ids.push(id);
      }
      let name = query_param(url, "name")
         .and_then(|name| emoji_name(&name))
         .or_else(|| known.map(|emoji| emoji.name.clone()))
         .or_else(|| label.and_then(emoji_name))
         .unwrap_or_else(|| "emoji".to_owned());
      let mut token = String::from(if animated { "<a:" } else { "<:" });
      token.push_str(&name);
      token.push(':');
      token.push_str(&id.to_string());
      token.push('>');
      Some(token)
   }

   fn sticker_item(
      &self,
      whole: &str,
      hit: &Found,
      ids: &mut Vec<u64>,
      found: &mut Vec<StickerItem>,
   ) -> Option<String> {
      let label = group(whole, hit, 1);
      let url = group(whole, hit, 2).or_else(|| group(whole, hit, 3))?;
      let (id, extension) = self.patterns.asset(url)?;
      if !ids.contains(&id) {
         ids.push(id);
      }
      if found.iter().any(|item| item.id == id) {
         return Some(String::new());
      }
      let known = self.state.stickers.get(&id);
      let name = known
         .map(|sticker| sticker.name.clone())
         .or_else(|| query_param(url, "name").and_then(|name| sticker_name(&name)))
         .or_else(|| label.and_then(sticker_name))
         .unwrap_or_else(|| "Sticker".to_owned());
      let format = known.map_or_else(
         || {
            match extension.as_str() {
               "gif" => StickerFormat::Gif,
               "json" => StickerFormat::Lottie,
               "apng" => StickerFormat::Apng,
               _ if query_param(url, "animated")
                  .is_some_and(|flag| flag.eq_ignore_ascii_case("true")) =>
               {
                  StickerFormat::Apng
               },
               _ => StickerFormat::Png,
            }
         },
         |sticker| sticker.format,
      );
      found.push(StickerItem { id, name, format });
      Some(String::new())
   }
}

fn render(message: &Message) {
   let options = Options::load();
   if !options.rendering() {
      return;
   }
   let me = current_user();
   LIVE.with_borrow(|live| {
      let Some(live) = live else {
         return;
      };
      STATE.with_borrow_mut(|state| {
         Render {
            options: &options,
            patterns: &live.patterns,
            state,
            me,
         }
         .message(message);
      });
   });
}

fn refresh() {
   let at = now();
   let due = STATE.with_borrow_mut(|state| {
      let due = (state.growing || at < state.settle_by)
         && at.saturating_sub(state.loaded_at) > RELOAD_GAP_MS;
      if due {
         state.loaded_at = at;
      }
      due
   });
   if due {
      defer(Hook::Reload.into(), 0);
   }
}

fn cell_text(cell: &Cell) -> Option<&str> {
   match cell {
      Cell::Text(text) => Some(text),
      Cell::Blob(bytes) => std::str::from_utf8(bytes).ok(),
      _ => None,
   }
}

/// Cache keys hold ids zero-padded to 20 digits.
fn unpad(cell: &Cell) -> Option<u64> {
   cell_text(cell)?.parse().ok()
}

async fn load_cached_assets<T: FromJson>(query: &str, add: fn(&mut State, u64, &[T])) {
   let Ok(rows) = sql(query.to_owned(), Vec::new()).await else {
      return;
   };
   for chunk in rows.rows.chunks(PARSE_CHUNK) {
      STATE.with_borrow_mut(|state| {
         for row in chunk {
            if let [key, value] = row.as_slice()
               && let Some(guild) = unpad(key)
               && let Some(list) = cell_text(value).and_then(Vec::<T>::parse)
            {
               add(state, guild, &list);
            }
         }
      });
      sleep(0).await;
   }
}

/// Phoenix loads guilds lazily and never hands READY to plugins on mobile:
/// guilds and their emojis and stickers live in its cache.
async fn load() {
   let query = "SELECT k AS g, json_extract(CAST(v AS TEXT), '$.emojis') AS e, \
                json_extract(CAST(v AS TEXT), '$.stickers') AS s FROM guilds";
   let guilds = match sql(query.to_owned(), Vec::new()).await {
      Ok(rows) => {
         // A reload of 100 servers held the plugin for 50 ms on the Fold,
         // and its render hooks wait for it, so it yields between chunks.
         for chunk in rows.rows.chunks(PARSE_CHUNK) {
            STATE.with_borrow_mut(|state| {
               for row in chunk {
                  let [key, emojis, stickers] = row.as_slice() else {
                     continue;
                  };
                  let Some(guild) = unpad(key) else {
                     continue;
                  };
                  if let Some(text) = cell_text(emojis)
                     && let Some(list) = Vec::<RawEmoji>::parse(text)
                  {
                     state.add_emojis(guild, &list);
                  }
                  if let Some(text) = cell_text(stickers)
                     && let Some(list) = Vec::<RawSticker>::parse(text)
                  {
                     state.add_stickers(guild, &list);
                  }
               }
            });
            sleep(0).await;
         }
         rows.rows.len()
      },
      // Older Android SQLite builds lack json_extract.
      Err(_) => {
         let query = "SELECT k AS g, CAST(v AS TEXT) AS v FROM guilds";
         let rows = sql(query.to_owned(), Vec::new())
            .await
            .map(|rows| rows.rows)
            .unwrap_or_default();
         for chunk in rows.chunks(PARSE_CHUNK) {
            STATE.with_borrow_mut(|state| {
               for row in chunk {
                  if let [key, value] = row.as_slice()
                     && let Some(guild) = unpad(key)
                     && let Some(text) = cell_text(value)
                     && let Some(blob) = Guild::parse(text)
                  {
                     state.add_guild(guild, &blob);
                  }
               }
            });
            sleep(0).await;
         }
         rows.len()
      },
   };
   // Recent Phoenix builds cache these arrays separately and leave the inline fields empty.
   load_cached_assets("SELECT k, CAST(v AS TEXT) FROM guild_emojis", State::add_emojis).await;
   load_cached_assets("SELECT k, CAST(v AS TEXT) FROM guild_stickers", State::add_stickers).await;

   let growing = STATE.with_borrow_mut(|state| {
      state.growing = state.loaded_guilds.is_none_or(|loaded| guilds > loaded);
      state.loaded_guilds = Some(guilds);
      state.growing
   });

   // `guild:channel` keys: Android keeps them in `channel_stubs`, Desktop in
   // `channels`. One row per guild keeps this under the 10000-row limit.
   for table in ["channel_stubs", "channels"] {
      let mut query =
         String::from("SELECT substr(k, 1, 20) AS g, group_concat(substr(k, 22)) AS c FROM ");
      query.push_str(table);
      query.push_str(" WHERE k NOT LIKE '00000000000000000000:%' GROUP BY 1");
      let Ok(rows) = sql(query, Vec::new()).await else {
         continue;
      };
      STATE.with_borrow_mut(|state| {
         for row in &rows.rows {
            let [key, channels] = row.as_slice() else {
               continue;
            };
            let (Some(guild), Some(channels)) = (unpad(key), cell_text(channels)) else {
               continue;
            };
            for channel in channels.split(',').filter_map(|id| id.parse().ok()) {
               state.channel_guild.insert(channel, guild);
            }
         }
      });
   }

   if growing {
      let line = STATE.with_borrow(|state| {
         format!(
            "{} emojis, {} stickers in {guilds} servers, {} channels",
            state.emojis.len(),
            state.stickers.len(),
            state.channel_guild.len(),
         )
      });
      write(Level::Info, &line);
   }
}

fn is_mobile() -> bool {
   matches!(running_on(), Platform::Android | Platform::Ios)
}

fn apply_user(account: &Account) {
   let Some(user) = account.id else {
      return;
   };
   let switched = STATE.with_borrow_mut(|state| {
      let switched = state.user.is_some_and(|previous| previous != user);
      // Only trust a recorded unspoofed tier when it belongs to this account.
      let real_premium = state
         .real_premium
         .filter(|&(id, _)| id == user)
         .map(|(_, tier)| tier);
      state.premium = match real_premium.or(account.premium_type) {
         Some(tier) => Some(tier),
         None if switched => Some(0),
         None => state.premium.or(Some(0)),
      };
      state.user = Some(user);
      if switched {
         // Desktop switches accounts without reloading plugins.
         let base_user = state.base_user.take().filter(|&(id, _)| id == user);
         *state = State {
            premium: state.premium,
            real_premium: real_premium.map(|tier| (user, tier)),
            user: state.user,
            settle_by: now() + SETTLE_MS,
            loaded_at: now(),
            growing: true,
            base_user,
            ..State::default()
         };
      }
      switched
   });
   if switched {
      defer(Hook::Reload.into(), 0);
   }
}

async fn fetch_me(force: bool) {
   let skip = STATE.with_borrow_mut(|state| {
      let skip = state.fetching_me || (!force && state.premium.is_some());
      state.fetching_me = true;
      skip
   });
   if skip {
      return;
   }
   let account = get("/users/@me".to_owned())
      .await
      .ok()
      .filter(|response| (200..300).contains(&response.status))
      .and_then(|response| Account::parse(&response.body));
   match account {
      Some(account) => {
         STATE.with_borrow_mut(|state| {
            if let Some(id) = account.id {
               state.real_premium = Some((id, account.premium_type.unwrap_or(0)));
            }
            state.fetching_me = false;
         });
         apply_user(&account);
      },
      None => STATE.with_borrow_mut(|state| state.fetching_me = false),
   }
}

async fn read_tier() {
   let query = "SELECT CAST(v AS TEXT) FROM meta WHERE k = 'me'";
   match sql(query.to_owned(), Vec::new()).await {
      Ok(rows) => {
         let account = rows
            .rows
            .first()
            .and_then(|row| row.first())
            .and_then(cell_text)
            .inspect(|&text| remember_cached_user(text))
            .and_then(Account::parse);
         match account {
            Some(account) => {
               let mobile = is_mobile();
               let known_real = account.id.is_some_and(|id| {
                  STATE.with_borrow(|state| {
                     state.real_premium.is_some_and(|(known, _)| known == id)
                  })
               });
               if mobile && account.premium_type == Some(2) && !known_real {
                  // A cached `premium_type: 2` on mobile can be our own spoofed
                  // USER_UPDATE from an earlier session; ask `/users/@me` once
                  // so emoji and sticker fallbacks still follow the real tier.
                  if let Some(id) = account.id {
                     STATE.with_borrow_mut(|state| {
                        if state.user.is_none() {
                           state.user = Some(id);
                        }
                     });
                  }
                  fetch_me(true).await;
                  return;
               }
               if mobile
                  && !known_real
                  && let Some(id) = account.id
               {
                  let real = account.premium_type.unwrap_or(0);
                  STATE.with_borrow_mut(|state| state.real_premium = Some((id, real)));
               }
               apply_user(&account);
            },
            None => fetch_me(false).await,
         }
      },
      Err(err) => {
         write(Level::Warn, &format!("reading the account: {err}"));
         fetch_me(false).await;
      },
   }
}

async fn send_sticker(id: u64) {
   let options = Options::load();
   let Some((channel, name, link)) = STATE.with_borrow_mut(|state| {
      let channel = state.pending_stickers.remove(&id)?;
      let sticker = state.stickers.get(&id)?;
      Some((
         channel,
         sticker.name.clone(),
         sticker_link(id, sticker, &options),
      ))
   }) else {
      return;
   };
   let body = Outgoing { content: link }.to_json();
   let request = Write {
      method: WriteMethod::Post,
      path:   format!("/channels/{channel}/messages"),
      body:   Some(body),
   };
   match send(request).await {
      Ok(response) if (200..300).contains(&response.status) => {},
      Ok(response) => {
         toast(&format!(
            "Couldn't send {name}: Discord answered {}",
            response.status
         ));
      },
      Err(err) => {
         write(
            Level::Warn,
            &format!("sending sticker {id}: {}", err.name()),
         )
      },
   }
}

/// Themes (perk 17) and app icons (perk 27) only check
/// `user.perks.active_perks_bitmask` on desktop, so granting them leaves
/// `premium_type` alone there. Mobile also gates the App Icon page on
/// `premium_type`, so mobile advertises Nitro while the appearance bypass is
/// on. Discord strips `client_theme_settings` (field 3 of `appearance`,
/// field 13) from the settings proto of accounts without Nitro, so the picked
/// theme is kept in storage and put back into responses and READY.
const APPEARANCE_PERKS: [u32; 2] = [17, 27];
const APPEARANCE_FIELD: u64 = 13;
const CLIENT_THEME_FIELD: u64 = 3;
const SETTINGS_PROTO: &str = "/users/@me/settings-proto/1";
/// The bitmask's first word is a JSON number, exact only up to 2^53.
const MAX_SAFE: u64 = (1 << 53) - 1;

/// Desktop switches accounts without reloading plugins, so each account keeps
/// its own theme.
fn theme_key(user: Option<u64>) -> String {
   let mut key = String::from("clientThemeSettings:");
   if let Some(user) = user {
      key.push_str(&user.to_string());
   }
   key
}

/// Grants the appearance perks on `user` in place, and drops any promotional
/// config that caps them to some presets or icons.
fn grant_perks(user: &Value) -> bool {
   let Some(perks) = user.get("perks") else {
      return false;
   };
   let Some(words) = perks
      .get("active_perks_bitmask")
      .filter(|words| words.kind() == Kind::Array)
   else {
      return false;
   };
   let items = words.items();
   let mut first = items.first().map_or(Some(0), Value::unsigned);
   let config = perks.get("config_by_perk");
   let mut changed = false;
   let mut grew = false;
   for perk in APPEARANCE_PERKS {
      let bit = 1 << perk;
      if let Some(word) = first
         && word & bit == 0
         && word + bit <= MAX_SAFE
      {
         first = Some(word + bit);
         grew = true;
      }
      if config
         .as_ref()
         .is_some_and(|config| config.remove(&perk.to_string()))
      {
         changed = true;
      }
   }
   if grew && let Some(word) = first {
      let rest = items.iter().skip(1).map(Value::to_text);
      let list = std::iter::once(word.to_string())
         .chain(rest)
         .collect::<Vec<_>>();
      changed |= perks.set("active_perks_bitmask", &format!("[{}]", list.join(",")));
   }
   changed
}

fn revoke_perks(user: &Value) {
   let Some(perks) = user.get("perks") else {
      return;
   };
   let Some(words) = perks.get("active_perks_bitmask") else {
      return;
   };
   let items = words.items();
   let Some(first) = items.first().and_then(Value::unsigned) else {
      return;
   };
   let mask = APPEARANCE_PERKS.iter().fold(0, |mask, perk| mask | 1 << perk);
   let rest = items.iter().skip(1).map(Value::to_text);
   let list = std::iter::once((first & !mask).to_string())
      .chain(rest)
      .collect::<Vec<_>>();
   perks.set("active_perks_bitmask", &format!("[{}]", list.join(",")));
}

/// Remembers `user` as the account's own, then grants it the perks when on.
fn patch_user(user: &Value, appearance: bool) {
   let id = user.get("id").and_then(|id| id.unsigned());
   let mobile = is_mobile();
   if mobile && let Some(id) = id {
      let real = user
         .get("premium_type")
         .and_then(|premium| premium.unsigned())
         .unwrap_or(0);
      STATE.with_borrow_mut(|state| state.real_premium = Some((id, real)));
   }
   // Captured before spoofing, so turning the setting off hands the app the
   // real user back.
   if let Some(id) = id
      && user.get("perks").is_some()
   {
      let text = user.to_text();
      STATE.with_borrow_mut(|state| state.base_user = Some((id, text)));
   }
   if appearance {
      if mobile {
         set_tier(user, NITRO);
      }
      grant_perks(user);
   }
}

/// Mobile gates the App Icon page on `premium_type` too, so the appearance
/// bypass advertises a plan there.
const NITRO: u64 = 2;

fn set_tier(user: &Value, tier: u64) {
   user.set("premium_type", &tier.to_string());
   if tier == 0 {
      user.remove("premium_tier");
   } else {
      user.set("premium_tier", &tier.to_string());
   }
}

/// The app's cached user carries `perks`, where `GET /users/@me` omits them.
fn remember_cached_user(text: &str) {
   let Some(user) = Value::parse(text) else {
      return;
   };
   let Some(id) = user.get("id").and_then(|id| id.unsigned()) else {
      return;
   };
   if user.get("perks").is_none() {
      return;
   }
   STATE.with_borrow_mut(|state| {
      if state.base_user.is_none() {
         state.base_user = Some((id, text.to_owned()));
      }
   });
}

/// Hands Phoenix the account's user again, with the perks when `appearance`.
async fn sync_perks(appearance: bool) {
   if STATE.with_borrow(|state| state.base_user.is_none()) {
      if !appearance {
         return;
      }
      // Loaded after READY, so start from the app's cached user.
      read_tier().await;
   }
   let (base, real) = STATE.with_borrow(|state| {
      let base = state.base_user.clone();
      let real = base
         .as_ref()
         .and_then(|&(id, _)| state.real_premium.filter(|&(known, _)| known == id))
         .map(|(_, tier)| tier);
      (base, real)
   });
   let Some((_, text)) = base else {
      return;
   };
   let Some(user) = Value::parse(&text) else {
      return;
   };
   let mobile = is_mobile();
   if appearance {
      if mobile {
         set_tier(&user, NITRO);
      }
      grant_perks(&user);
   } else {
      if mobile && let Some(real) = real {
         set_tier(&user, real);
      }
      // The cached snapshot can carry the perks an earlier session granted.
      let tier = if mobile { real } else { STATE.with_borrow(|state| state.premium) };
      if tier == Some(0) {
         revoke_perks(&user);
      }
   }
   if let Err(err) = enqueue(Event::UserUpdate.name(), &user.to_text()) {
      write(Level::Warn, &format!("syncing perks: {}", err.name()));
   }
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn to_base64(bytes: &[u8]) -> String {
   let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
   for chunk in bytes.chunks(3) {
      let word = chunk.iter().enumerate().fold(0u32, |word, (at, &byte)| {
         word | u32::from(byte) << (16 - 8 * at)
      });
      for at in 0..4 {
         if at <= chunk.len() {
            out.push(char::from(BASE64[(word >> (18 - 6 * at)) as usize & 63]));
         } else {
            out.push('=');
         }
      }
   }
   out
}

fn from_base64(text: &str) -> Option<Vec<u8>> {
   let mut out = Vec::with_capacity(text.len() / 4 * 3);
   let mut word = 0u32;
   let mut bits = 0;
   for &byte in text.as_bytes().iter().take_while(|&&byte| byte != b'=') {
      let value = BASE64.iter().position(|&known| known == byte)?;
      word = word << 6 | u32::try_from(value).ok()?;
      bits += 6;
      if bits >= 8 {
         bits -= 8;
         out.push(u8::try_from(word >> bits & 0xFF).ok()?);
      }
   }
   Some(out)
}

/// A top-level protobuf field, with `data` on length-delimited ones.
struct Field {
   number: u64,
   start:  usize,
   end:    usize,
   data:   Option<Range<usize>>,
}

fn varint(bytes: &[u8], at: &mut usize) -> Result<u64, &'static str> {
   let mut value = 0u64;
   for shift in (0..64).step_by(7) {
      let byte = *bytes.get(*at).ok_or("truncated varint")?;
      *at += 1;
      value |= u64::from(byte & 0x7F) << shift;
      if byte < 0x80 {
         return Ok(value);
      }
   }
   Err("overlong varint")
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
   while value > 0x7F {
      out.push(u8::try_from(value & 0x7F).unwrap_or_default() | 0x80);
      value >>= 7;
   }
   out.push(u8::try_from(value).unwrap_or_default());
}

fn parse_proto(bytes: &[u8]) -> Result<Vec<Field>, &'static str> {
   let mut fields = Vec::new();
   let mut at = 0;
   while at < bytes.len() {
      let start = at;
      let tag = varint(bytes, &mut at)?;
      let mut data = None;
      match tag % 8 {
         0 => {
            varint(bytes, &mut at)?;
         },
         1 => at += 8,
         5 => at += 4,
         2 => {
            let len = usize::try_from(varint(bytes, &mut at)?).map_err(|_| "field too long")?;
            data = Some(at..at.saturating_add(len));
            at = at.saturating_add(len);
         },
         _ => return Err("unsupported wire type"),
      }
      if at > bytes.len() {
         return Err("truncated field");
      }
      fields.push(Field {
         number: tag / 8,
         start,
         end: at,
         data,
      });
   }
   Ok(fields)
}

fn length_delimited(out: &mut Vec<u8>, field: u64, data: &[u8]) {
   put_varint(out, field * 8 + 2);
   put_varint(out, data.len() as u64);
   out.extend_from_slice(data);
}

fn appearance_of(proto: &[u8]) -> Result<Option<Field>, &'static str> {
   Ok(parse_proto(proto)?
      .into_iter()
      .find(|field| field.number == APPEARANCE_FIELD && field.data.is_some()))
}

/// Stores the theme the user picked in `settings`, or forgets it when they
/// picked a default one.
fn remember_theme(settings: &str, key: &str) -> Result<(), &'static str> {
   let proto = from_base64(settings).ok_or("settings are not base64")?;
   let Some(range) = appearance_of(&proto)?.and_then(|field| field.data) else {
      return Ok(());
   };
   let appearance = &proto[range];
   let inner = parse_proto(appearance)?;
   let theme = inner
      .iter()
      .find(|field| field.number == CLIENT_THEME_FIELD && field.data.is_some());
   match theme
      .and_then(|field| field.data.clone())
      .filter(|data| !data.is_empty())
   {
      Some(data) => {
         let saved = format!("\"{}\"", to_base64(&appearance[data]));
         storage::set(key, &saved).map_err(|_| "storage refused the theme")?;
      },
      // A default theme sends an empty `client_theme_settings` or only field 1
      // (`theme`).
      None if theme.is_some() || inner.iter().any(|field| field.number == 1) => {
         storage::delete(key);
      },
      None => {},
   }
   Ok(())
}

/// `settings` with the stored theme put back, when Discord left it out.
fn restore_theme(settings: &str, key: &str) -> Result<Option<String>, &'static str> {
   let Some(saved) = storage::get(key)
      .and_then(|json| Value::parse(&json)?.text())
      .and_then(|text| from_base64(&text))
   else {
      return Ok(None);
   };
   let proto = from_base64(settings).ok_or("settings are not base64")?;
   let appearance = appearance_of(&proto)?;
   let data = appearance
      .as_ref()
      .and_then(|field| field.data.clone())
      .map_or(&[][..], |range| &proto[range]);
   let old = parse_proto(data)?
      .into_iter()
      .find(|field| field.number == CLIENT_THEME_FIELD);
   if old
      .as_ref()
      .and_then(|field| field.data.as_ref())
      .is_some_and(|range| !range.is_empty())
   {
      return Ok(None);
   }
   let mut inner = match &old {
      Some(field) => [&data[..field.start], &data[field.end..]].concat(),
      None => data.to_vec(),
   };
   length_delimited(&mut inner, CLIENT_THEME_FIELD, &saved);
   let mut out = Vec::with_capacity(proto.len() + saved.len() + 8);
   match &appearance {
      Some(field) => {
         out.extend_from_slice(&proto[..field.start]);
         length_delimited(&mut out, APPEARANCE_FIELD, &inner);
         out.extend_from_slice(&proto[field.end..]);
      },
      None => {
         out.extend_from_slice(&proto);
         length_delimited(&mut out, APPEARANCE_FIELD, &inner);
      },
   }
   Ok(Some(to_base64(&out)))
}

fn remember_sent_theme(body: &Body) {
   if !Options::load().appearance {
      return;
   }
   let Some(settings) = body.json().and_then(|json| json.get("settings")?.text()) else {
      return;
   };
   let key = theme_key(STATE.with_borrow(|state| state.user));
   if let Err(err) = remember_theme(&settings, &key) {
      write(Level::Warn, &format!("reading the sent theme: {err}"));
   }
}

/// Discord echoes each settings change over the gateway without the theme a
/// free account may not have, and that echo can land after the HTTP response.
fn restore_pushed_theme(update: &Value) {
   if !Options::load().appearance {
      return;
   }
   let Some(settings) = update
      .get("settings")
      .filter(|settings| settings.get("type").and_then(|kind| kind.unsigned()) == Some(1))
   else {
      return;
   };
   let Some(proto) = settings.get("proto").and_then(|proto| proto.text()) else {
      return;
   };
   let key = theme_key(STATE.with_borrow(|state| state.user));
   match restore_theme(&proto, &key) {
      Ok(Some(restored)) => {
         settings.set("proto", &format!("\"{restored}\""));
      },
      Ok(None) => {},
      Err(err) => write(Level::Warn, &format!("restoring the pushed theme: {err}")),
   }
}

fn restore_received_theme(body: &Body) {
   if !Options::load().appearance {
      return;
   }
   let Some(json) = body.json() else {
      return;
   };
   let Some(settings) = json.get("settings").and_then(|settings| settings.text()) else {
      return;
   };
   let key = theme_key(STATE.with_borrow(|state| state.user));
   match restore_theme(&settings, &key) {
      Ok(Some(restored)) => {
         json.set("settings", &format!("\"{restored}\""));
      },
      Ok(None) => {},
      Err(err) => write(Level::Warn, &format!("restoring the theme: {err}")),
   }
}

/// READY with the perks granted and the stored theme back in its settings.
fn patch_ready(ready: &Value) {
   let appearance = Options::load().appearance;
   let user = ready.get("user");
   if let Some(user) = &user {
      patch_user(user, appearance);
   }
   if !appearance {
      return;
   }
   let Some(proto) = ready
      .get("user_settings_proto")
      .and_then(|proto| proto.text())
   else {
      return;
   };
   // `apply_user` runs after this, so the state can still hold the previous
   // account.
   let id = user.and_then(|user| user.get("id")?.unsigned());
   match restore_theme(&proto, &theme_key(id)) {
      Ok(Some(restored)) => {
         ready.set("user_settings_proto", &format!("\"{restored}\""));
      },
      Ok(None) => {},
      Err(err) => write(Level::Warn, &format!("restoring the theme at READY: {err}")),
   }
}

struct Fakenitro;

#[sunbird_sdk::plugin(
   tags: Hook,
   settings: Options,
   grants: [rewrite, discord_write, messages],
   description: "Unlocks Nitro stream quality, themes and app icons, sends custom emojis and \
                 stickers as links, and renders fake emojis, stickers, and GIFs as real ones",
   version: "0.7.8",
   author: "mantikafasi",
)]
impl Plugin for Fakenitro {
   async fn init() -> Result<(), String> {
      let all = || {
         Filter {
            channel: None,
            guild:   None,
            author:  None,
         }
      };
      let message = Hook::Message.into();
      let mut hooks = vec![
         intercept(message, Event::MessageCreate.name(), all())?,
         intercept(message, Event::MessageUpdate.name(), all())?,
      ];
      // READY skips the event registry on mobile, so it only arrives on
      // desktop.
      hooks.extend(
         [
            (Hook::Ready, Event::Ready.name()),
            (Hook::UserUpdate, Event::UserUpdate.name()),
            (Hook::SettingsPush, Event::UserSettingsProtoUpdate.name()),
         ]
         .into_iter()
         .filter_map(|(tag, event)| intercept(tag.into(), event, all()).ok()),
      );
      let typed = [
         (Hook::GuildCreate, Event::GuildCreate.name()),
         (Hook::EmojisUpdate, Event::GuildEmojisUpdate.name()),
         (Hook::Ready, Event::Ready.name()),
         (Hook::UserUpdate, Event::UserUpdate.name()),
      ];
      hooks.extend(
         typed
            .into_iter()
            .filter_map(|(tag, event)| subscribe(tag.into(), event, all()).ok()),
      );
      let raw = [
         (Hook::ChannelCreate, Event::ChannelCreate.name()),
         (Hook::StickersUpdate, Event::GuildStickersUpdate.name()),
         (Hook::ReadySupplemental, Event::ReadySupplemental.name()),
      ];
      hooks.extend(
         raw.into_iter()
            .filter_map(|(tag, name)| subscribe(tag.into(), name, all()).ok()),
      );

      let route = |method, endpoint| {
         Route {
            method: Some(method),
            endpoint,
         }
      };
      let mut interceptors = vec![
         intercept_requests(message, &route(Method::Post, Api::Messages.into())),
         intercept_requests(message, &route(Method::Patch, Api::Message.into())),
         intercept_responses(message, &route(Method::Get, Api::Messages.into())),
         intercept_responses(message, &route(Method::Post, Api::Messages.into())),
         intercept_responses(message, &route(Method::Patch, Api::Message.into())),
         intercept_responses(message, &route(Method::Get, Api::Pins.into())),
         intercept_responses(message, &Route {
            method:   None,
            endpoint: Api::Search.into(),
         }),
      ];
      let settings_proto = |method| {
         route(
            method,
            Endpoint::Path(PathPattern {
               prefix: SETTINGS_PROTO.to_owned(),
               suffix: None,
            }),
         )
      };
      let proto = Hook::SettingsProto.into();
      interceptors.extend([
         intercept_requests(proto, &settings_proto(Method::Patch)),
         intercept_responses(proto, &settings_proto(Method::Patch)),
         intercept_responses(proto, &settings_proto(Method::Get)),
      ]);

      LIVE.set(Some(Live {
         patterns:      Patterns::parse()?,
         _hooks:        hooks,
         _interceptors: interceptors,
         _send:         hook_send(message),
         _picks:        [hook_emoji_picks(message), hook_sticker_picks(message)],
      }));
      let at = now();
      STATE.with_borrow_mut(|state| {
         state.settle_by = at + SETTLE_MS;
         state.loaded_at = at;
         state.growing = true;
      });
      defer(Hook::Reload.into(), 0);
      defer(Hook::Tier.into(), 0);
      defer(Hook::Perks.into(), 0);
      Ok(())
   }

   async fn deferred(tag: Hook, id: u64) {
      match tag {
         Hook::Reload => load().await,
         Hook::Tier => read_tier().await,
         Hook::Sticker => send_sticker(id).await,
         Hook::Perks => sync_perks(Options::load().appearance).await,
         _ => {},
      }
   }

   async fn setting_changed(key: OptionsKey, options: Options) {
      if matches!(key, OptionsKey::Appearance) {
         sync_perks(options.appearance).await;
      }
   }

   async fn gateway_event(tag: Hook, payload: &Payload) {
      match tag {
         Hook::GuildCreate | Hook::EmojisUpdate | Hook::StickersUpdate => {
            let Some(guild) = Guild::from_json(payload.json()) else {
               return;
            };
            let Some(id) = (if matches!(tag, Hook::GuildCreate) {
               guild.id
            } else {
               guild.guild_id
            }) else {
               return;
            };
            STATE.with_borrow_mut(|state| {
               state.add_guild(id, &guild);
               for channel in guild.channels.iter().filter_map(|channel| channel.id) {
                  state.channel_guild.insert(channel, id);
               }
            });
         },
         Hook::ChannelCreate => {
            if let Some(channel) = Guild::from_json(payload.json())
               && let (Some(id), Some(guild)) = (channel.id, channel.guild_id)
            {
               STATE.with_borrow_mut(|state| state.channel_guild.insert(id, guild));
            }
         },
         Hook::Ready => {
            if let Some(Ready {
               user: Some(account),
            }) = Ready::from_json(payload.json())
            {
               apply_user(&account);
            }
         },
         Hook::UserUpdate => {
            if let Some(account) = Account::from_json(payload.json()) {
               apply_user(&account);
            }
         },
         // A first login fills the cache by now. A tier bought or lost
         // mid-session shows on the next sync.
         Hook::ReadySupplemental => {
            let at = now();
            STATE.with_borrow_mut(|state| {
               state.settle_by = at + SETTLE_MS;
               state.loaded_at = at;
            });
            read_tier().await;
            load().await;
         },
         Hook::Message
         | Hook::Reload
         | Hook::Tier
         | Hook::Sticker
         | Hook::Perks
         | Hook::SettingsProto
         | Hook::SettingsPush => {},
      }
   }

   fn rewrite(tag: Hook, payload: &Payload) -> rewrite_handler::Verdict {
      match tag {
         Hook::Ready => patch_ready(&payload.json()),
         Hook::UserUpdate => patch_user(&payload.json(), Options::load().appearance),
         Hook::SettingsPush => restore_pushed_theme(&payload.json()),
         _ => {
            refresh();
            if let Some(message) = payload.message() {
               render(&message);
            }
         },
      }
      rewrite_handler::Verdict::Keep
   }

   /// Sends and edits the composer hook missed, like a picked emoji the mirror
   /// didn't see, and shortcodes Phoenix left after resolving its picks. Text
   /// the send hook already rewrote comes through unchanged.
   fn discord_request(tag: Hook, request: Request, body: &Body) -> RequestVerdict {
      if matches!(tag, Hook::SettingsProto) {
         remember_sent_theme(body);
         return RequestVerdict::Keep;
      }
      let Some(message) = body.messages().into_iter().next() else {
         return RequestVerdict::Keep;
      };
      let Some(content) = message.content().filter(|content| content.contains(':')) else {
         return RequestVerdict::Keep;
      };
      let guild = request
         .channel
         .and_then(|channel| STATE.with_borrow(|state| state.channel_guild.get(&channel).copied()));
      if let Some(linked) = link_emojis(&content, guild, true) {
         let _ = message.set_content(&linked);
      }
      STATE.with_borrow_mut(|state| state.picked.clear());
      RequestVerdict::Keep
   }

   /// History loads pass through here on every channel open, so pages with
   /// nothing to render are left unparsed.
   async fn discord_rewrite_response(
      tag: Hook,
      _request: Request,
      status: u16,
      body: &Body,
   ) -> Option<Response> {
      if matches!(tag, Hook::SettingsProto) {
         if (200..300).contains(&status) {
            restore_received_theme(body);
         }
         return None;
      }
      if !(200..300).contains(&status) || !Options::load().rendering() {
         return None;
      }
      let worth = body.text().is_some_and(|text| {
         text.contains("/emojis/") || text.contains("/stickers/") || text.contains("](")
      });
      if worth {
         for message in body.messages() {
            render(&message);
         }
      }
      None
   }

   /// The tier and account are re-read for the next send, so the first send
   /// after an account switch still uses the last one's.
   fn send(_tag: Hook, text: String, place: Place) -> messages_handler::Verdict {
      defer(Hook::Tier.into(), 0);
      refresh();
      if !text.contains(':') {
         return messages_handler::Verdict::Keep;
      }
      let guild = STATE.with_borrow(|state| state.guild_of(&place));
      let linked = link_emojis(&text, guild, false);
      // A pick means `:name:` for one message only.
      STATE.with_borrow_mut(|state| state.picked.clear());
      linked.map_or(
         messages_handler::Verdict::Keep,
         messages_handler::Verdict::Replace,
      )
   }

   /// Phoenix answers a press on a locked emoji with a Nitro ad. Put `:name:`
   /// in the message box instead, like an unlocked pick, and remember which
   /// emoji it was, since several servers can have one by that name.
   fn emoji_picked(_tag: Hook, emoji: u64, place: Place) -> Option<String> {
      let options = Options::load();
      STATE.with_borrow_mut(|state| {
         let found = state.emojis.get(&emoji)?;
         if state.usable(found, state.guild_of(&place), &options) {
            return None;
         }
         let name = found.name.clone();
         let mut text = String::from(":");
         text.push_str(&name);
         text.push_str(": ");
         state.picked.insert(name, emoji);
         Some(text)
      })
   }

   /// Phoenix answers a press on a sticker it won't send with a Nitro ad.
   /// Lottie stickers have no image a link could show.
   fn sticker_picked(_tag: Hook, sticker: u64, place: Place) -> bool {
      let Some(channel) = place.channel else {
         return false;
      };
      let taken = STATE.with_borrow_mut(|state| {
         let Some(found) = state.stickers.get(&sticker) else {
            return false;
         };
         if matches!(found.format, StickerFormat::Lottie)
            || state.usable_sticker(found, state.guild_of(&place))
         {
            return false;
         }
         state.pending_stickers.insert(sticker, channel);
         true
      });
      if taken {
         defer(Hook::Sticker.into(), sticker);
      }
      taken
   }
}
