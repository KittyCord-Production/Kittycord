//! Discord message markup, parsed into lines of styled spans.
//!
//! It covers mentions, custom and unicode emojis, timestamps and markdown, for
//! a platform to draw, with the names and colors those spans show (read from
//! Phoenix's cache) and the dates timestamps show in the local time zone.

use std::{
   collections::{
      HashMap,
      HashSet,
   },
   fmt::Write as _,
   path::Path,
};

use crate::store::{
   self,
   Cell,
};

/// What a mention points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mention {
   User(u64),
   Channel(u64),
   Role(u64),
   Everyone,
   Here,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Emoji {
   /// `<:name:id>`, or `<a:name:id>` when animated.
   Custom {
      name:     String,
      id:       u64,
      animated: bool,
   },
   /// One emoji's characters, joiners and modifiers included.
   Unicode(String),
}

impl Emoji {
   /// The picture Discord's CDN serves for a custom emoji, `px` square.
   #[must_use]
   pub fn url(&self, px: u32) -> Option<String> {
      match self {
         Self::Custom {
            id, animated, ..
         } => {
            let ext = if *animated { "gif" } else { "png" };
            Some(format!(
               "https://cdn.discordapp.com/emojis/{id}.{ext}?size={px}"
            ))
         },
         Self::Unicode(_) => None,
      }
   }
}

/// A `<t:secs:style>` timestamp's style letter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeStyle {
   /// `t`, like 4:20 PM.
   ShortTime,
   /// `T`, like 4:20:30 PM.
   LongTime,
   /// `d`, like 12/08/2026.
   ShortDate,
   /// `D`, like December 8, 2026.
   LongDate,
   /// `f`, the default.
   ShortDateTime,
   /// `F`, with the weekday.
   LongDateTime,
   /// `R`, like 2 hours ago.
   Relative,
}

impl TimeStyle {
   const fn from_letter(letter: u8) -> Option<Self> {
      Some(match letter {
         b't' => Self::ShortTime,
         b'T' => Self::LongTime,
         b'd' => Self::ShortDate,
         b'D' => Self::LongDate,
         b'f' => Self::ShortDateTime,
         b'F' => Self::LongDateTime,
         b'R' => Self::Relative,
         _ => return None,
      })
   }
}

/// The markdown a span sits in, as bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Style(u8);

impl Style {
   pub const NONE: Self = Self(0);
   pub const BOLD: Self = Self(1);
   pub const ITALIC: Self = Self(1 << 1);
   pub const UNDERLINE: Self = Self(1 << 2);
   pub const STRIKE: Self = Self(1 << 3);
   pub const SPOILER: Self = Self(1 << 4);
   /// Inline code, whose text is taken as it is.
   pub const CODE: Self = Self(1 << 5);
   /// A link, bare or masked.
   pub const LINK: Self = Self(1 << 6);

   #[must_use]
   pub const fn has(self, other: Self) -> bool {
      self.0 & other.0 == other.0
   }

   #[must_use]
   pub const fn with(self, other: Self) -> Self {
      Self(self.0 | other.0)
   }

   #[must_use]
   pub const fn is_plain(self) -> bool {
      self.0 == 0
   }
}

/// What a span shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
   Text(String),
   Mention(Mention),
   Emoji(Emoji),
   Time {
      secs:  i64,
      style: TimeStyle,
   },
   /// `</name:id>`, a slash command's name.
   Command(String),
   /// `<id:customize>` and the like: a server page's name.
   Page(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
   pub item:  Item,
   pub style: Style,
}

/// How a line is set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineKind {
   #[default]
   Text,
   /// `#`, `##` or `###`: 1, 2 or 3.
   Heading(u8),
   /// `-#`, small and muted.
   Subtext,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line {
   pub spans:  Vec<Span>,
   pub kind:   LineKind,
   /// In a block quote.
   pub quote:  bool,
   /// A list item's depth, from 1, or 0 outside a list.
   pub bullet: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
   Line(Line),
   /// A fenced code block, its language line taken off.
   Code {
      text:  String,
      quote: bool,
   },
}

/// Parsed markup, and whether Discord would draw its emojis large: a message
/// of nothing but up to 30 emojis.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Markup {
   pub blocks: Vec<Block>,
   pub jumbo:  bool,
}

/// Emojis a message may hold and still draw them large.
const JUMBO_LIMIT: usize = 30;

/// Parses `text` as Discord message markup.
#[must_use]
pub fn parse(text: &str) -> Markup {
   let mut blocks = Vec::new();
   let mut rest = text;
   // `>>> ` quotes everything after it, code blocks included.
   let mut quoted = false;
   while !rest.is_empty() {
      let Some((start, body, end)) = code_block(rest) else {
         prose(rest, &mut quoted, &mut blocks);
         break;
      };
      let before = rest[..start].trim_end_matches(' ');
      if !before.is_empty() {
         prose(before.strip_suffix('\n').unwrap_or(before), &mut quoted, &mut blocks);
      }
      blocks.push(Block::Code {
         text:  body.to_owned(),
         quote: quoted,
      });
      rest = &rest[end..];
      rest = rest.strip_prefix('\n').unwrap_or(rest);
   }
   let jumbo = is_jumbo(&blocks);
   Markup { blocks, jumbo }
}

fn is_jumbo(blocks: &[Block]) -> bool {
   let mut emojis = 0;
   for block in blocks {
      let Block::Line(line) = block else {
         return false;
      };
      if line.kind != LineKind::Text || line.quote || line.bullet > 0 {
         return false;
      }
      for span in &line.spans {
         if !span.style.is_plain() {
            return false;
         }
         match &span.item {
            Item::Emoji(_) => emojis += 1,
            Item::Text(text) if text.trim().is_empty() => {},
            _ => return false,
         }
      }
   }
   (1..=JUMBO_LIMIT).contains(&emojis)
}

/// The first fenced block in `text`: where it starts, its code without the
/// language line, and where it ends.
fn code_block(text: &str) -> Option<(usize, &str, usize)> {
   let start = text.find("```")?;
   let inner = start + 3;
   let len = text[inner..].find("```")?;
   let mut body = &text[inner..inner + len];
   if let Some((first, code)) = body.split_once('\n')
      && !first.is_empty()
      && first
         .bytes()
         .all(|b| b.is_ascii_alphanumeric() || b"_+-.#".contains(&b))
   {
      body = code;
   }
   if body.trim().is_empty() {
      return None;
   }
   Some((start, body.trim_matches('\n'), inner + len + 3))
}

/// Text outside fenced blocks, line by line: quotes, headings and list markers
/// first, then the inline markup.
fn prose(text: &str, quoted: &mut bool, out: &mut Vec<Block>) {
   for raw in text.split('\n') {
      let mut line = raw;
      let mut quote = *quoted;
      if let Some(rest) = line.strip_prefix(">>> ") {
         *quoted = true;
         quote = true;
         line = rest;
      } else if let Some(rest) = line.strip_prefix("> ") {
         quote = true;
         line = rest;
      }
      let mut kind = LineKind::Text;
      for (mark, heading) in [
         ("### ", LineKind::Heading(3)),
         ("## ", LineKind::Heading(2)),
         ("# ", LineKind::Heading(1)),
         ("-# ", LineKind::Subtext),
      ] {
         if let Some(rest) = line.strip_prefix(mark)
            && !rest.trim().is_empty()
         {
            kind = heading;
            line = rest;
            break;
         }
      }
      let mut bullet = 0;
      if kind == LineKind::Text {
         let indent = line.len() - line.trim_start_matches(' ').len();
         let item = &line[indent..];
         if let Some(rest) = item.strip_prefix("- ").or_else(|| item.strip_prefix("* ")) {
            bullet = u8::try_from(indent / 2 + 1).unwrap_or(u8::MAX).min(3);
            line = rest;
         }
      }
      let mut spans = Vec::new();
      Inline {
         text: line,
         out:  &mut spans,
      }
      .run(Style::default());
      out.push(Block::Line(Line {
         spans: split_emojis(spans),
         kind,
         quote,
         bullet,
      }));
   }
}

const MARKS: [(&str, Style); 7] = [
   ("***", Style(Style::BOLD.0 | Style::ITALIC.0)),
   ("**", Style::BOLD),
   ("__", Style::UNDERLINE),
   ("~~", Style::STRIKE),
   ("||", Style::SPOILER),
   ("*", Style::ITALIC),
   ("_", Style::ITALIC),
];

struct Inline<'a, 'o> {
   text: &'a str,
   out:  &'o mut Vec<Span>,
}

impl Inline<'_, '_> {
   fn text(&mut self, text: &str, style: Style) {
      if text.is_empty() {
         return;
      }
      if let Some(Span {
         item: Item::Text(last),
         style: last_style,
      }) = self.out.last_mut()
         && *last_style == style
      {
         last.push_str(text);
         return;
      }
      self.out.push(Span {
         item: Item::Text(text.to_owned()),
         style,
      });
   }

   fn item(&mut self, item: Item, style: Style) {
      self.out.push(Span { item, style });
   }

   fn run(mut self, style: Style) {
      self.scan(0, self.text.len(), style);
   }

   /// Parses `text[from..to]` in `style`.
   fn scan(&mut self, from: usize, to: usize, style: Style) {
      let text = self.text;
      // Where a search for each mark's closing last failed. One that fails
      // finds nothing from any later start either, so unmatched marks never
      // rescan the rest of the text.
      let mut unclosed = [usize::MAX; MARKS.len()];
      let mut at = from;
      let mut plain = from;
      'scan: while at < to {
         let Some(c) = text[at..to].chars().next() else {
            break;
         };
         let rest = &text[at..to];
         let flush = |this: &mut Self, at: usize| this.text(&text[plain..at], style);
         match c {
            '\\' => {
               if let Some(next) = rest[1..].chars().next()
                  && next.is_ascii_punctuation()
               {
                  flush(self, at);
                  plain = at + 1;
                  at += 1 + next.len_utf8();
                  continue;
               }
            },
            '`' => {
               let ticks = if rest.starts_with("``") { 2 } else { 1 };
               if let Some(len) = rest[ticks..].find(&rest[..ticks])
                  && !rest[ticks..ticks + len].trim().is_empty()
               {
                  flush(self, at);
                  let code = rest[ticks..ticks + len].trim();
                  self.text(code, style.with(Style::CODE));
                  at += ticks + len + ticks;
                  plain = at;
                  continue;
               }
            },
            '<' => {
               if let Some((len, item)) = token(rest) {
                  flush(self, at);
                  match item {
                     Token::Item(item) => self.item(item, style),
                     Token::Link(url) => self.text(url, style.with(Style::LINK)),
                  }
                  at += len;
                  plain = at;
                  continue;
               }
            },
            '[' => {
               if let Some((label, len)) = masked_link(rest) {
                  flush(self, at);
                  self.scan(at + 1, at + 1 + label.len(), style.with(Style::LINK));
                  at += len;
                  plain = at;
                  continue;
               }
            },
            '@' => {
               for (name, mention) in [("@everyone", Mention::Everyone), ("@here", Mention::Here)] {
                  if rest.starts_with(name) {
                     flush(self, at);
                     self.item(Item::Mention(mention), style);
                     at += name.len();
                     plain = at;
                     continue 'scan;
                  }
               }
            },
            'h' => {
               if let Some(len) = bare_link(text, at, to) {
                  flush(self, at);
                  self.text(&text[at..at + len], style.with(Style::LINK));
                  at += len;
                  plain = at;
                  continue;
               }
            },
            _ => {},
         }
         for (n, (mark, adds)) in MARKS.into_iter().enumerate() {
            if !rest.starts_with(mark) || !opens(text, at, to, mark) || at > unclosed[n] {
               continue;
            }
            match closing(text, at, to, mark) {
               Some(len) => {
                  flush(self, at);
                  let inner = at + mark.len();
                  self.scan(inner, inner + len, style.with(adds));
                  at = inner + len + mark.len();
                  plain = at;
                  continue 'scan;
               },
               None => unclosed[n] = unclosed[n].min(at),
            }
         }
         at += c.len_utf8();
      }
      self.text(&text[plain..to], style);
   }
}

const fn word(b: u8) -> bool {
   b.is_ascii_alphanumeric() || b == b'_'
}

/// Whether `mark` at `at` may open a run the way Discord's parser wants: `*`
/// italics hugging their text, and `_` italics on a word's edge.
fn opens(text: &str, at: usize, to: usize, mark: &str) -> bool {
   let bytes = &text.as_bytes()[..to];
   let next = bytes.get(at + mark.len());
   match mark {
      "*" => next.is_some_and(|b| *b != b'*' && !b.is_ascii_whitespace()),
      "_" => next != Some(&b'_') && (at == 0 || !word(bytes[at - 1])),
      _ => true,
   }
}

/// The length of what `mark` at `at` wraps, never empty, when a mark closes it
/// before `to`.
fn closing(text: &str, at: usize, to: usize, mark: &str) -> Option<usize> {
   let bytes = &text.as_bytes()[..to];
   let start = at + mark.len();
   let single = mark.len() == 1;
   let lead = mark.as_bytes()[0];
   let mut i = start;
   while i < bytes.len() {
      if bytes[i] == b'\\' {
         i += 2;
         continue;
      }
      if bytes[i] == b'`' {
         // Code spans hide their marks.
         let ticks = if bytes[i..].starts_with(b"``") { 2 } else { 1 };
         if let Some(len) = text[i + ticks..to].find(&text[i..i + ticks]) {
            i += ticks + len + ticks;
            continue;
         }
      }
      if single && bytes[i] == lead && bytes.get(i + 1) == Some(&lead) {
         i += 2;
         continue;
      }
      if bytes[i..].starts_with(mark.as_bytes()) && i > start {
         let after = bytes.get(i + mark.len()).copied();
         let ok = match mark {
            "*" => !bytes[i - 1].is_ascii_whitespace(),
            "_" => after.is_none_or(|b| !word(b)),
            _ => after != Some(lead) || mark.len() == 3,
         };
         if ok {
            return Some(i - start);
         }
      }
      i += 1;
   }
   None
}

/// `[label](https://...)`: its label and length.
fn masked_link(text: &str) -> Option<(&str, usize)> {
   let close = text.find("](")?;
   let label = &text[1..close];
   if label.is_empty() || label.contains(['\n', '[']) {
      return None;
   }
   let url = &text[close + 2..];
   let end = url.find(')')?;
   let target = url[..end].trim_matches(|c| c == '<' || c == '>');
   if !(target.starts_with("https://") || target.starts_with("http://"))
      || target.contains(char::is_whitespace)
   {
      return None;
   }
   Some((label, close + 2 + end + 1))
}

/// The length of a bare `http(s)://` link at `at`, which must start a word,
/// without the punctuation that usually ends a sentence after it.
fn bare_link(text: &str, at: usize, to: usize) -> Option<usize> {
   let rest = &text[at..to];
   let scheme = if rest.starts_with("https://") {
      8
   } else if rest.starts_with("http://") {
      7
   } else {
      return None;
   };
   if at > 0 && text.as_bytes()[at - 1].is_ascii_alphanumeric() {
      return None;
   }
   let end = rest.find(|c: char| c.is_whitespace() || c == '<').unwrap_or(rest.len());
   let len = rest[..end].trim_end_matches(['.', ',', ':', ';', '!', '?', ')', '"', '\'']).len();
   (len > scheme).then_some(len)
}

enum Token<'a> {
   Item(Item),
   /// `<https://...>`, a link without its embed.
   Link(&'a str),
}

fn snowflake(text: &str) -> Option<u64> {
   if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
      return None;
   }
   text.parse().ok()
}

/// The `<...>` token `text` opens with, and its length.
fn token(text: &str) -> Option<(usize, Token<'_>)> {
   let end = text.find('>')?;
   let inner = &text[1..end];
   let len = end + 1;
   if let Some(link) = inner
      .strip_prefix("https://")
      .or_else(|| inner.strip_prefix("http://"))
      && !link.is_empty()
      && !inner.contains(char::is_whitespace)
   {
      return Some((len, Token::Link(inner)));
   }
   let item = if let Some(id) = inner.strip_prefix("@&") {
      Item::Mention(Mention::Role(snowflake(id)?))
   } else if let Some(id) = inner.strip_prefix('@') {
      Item::Mention(Mention::User(snowflake(id.strip_prefix('!').unwrap_or(id))?))
   } else if let Some(id) = inner.strip_prefix('#') {
      Item::Mention(Mention::Channel(snowflake(id)?))
   } else if let Some((animated, emoji)) = inner
      .strip_prefix("a:")
      .map(|emoji| (true, emoji))
      .or_else(|| inner.strip_prefix(':').map(|emoji| (false, emoji)))
   {
      let (name, id) = emoji.split_once(':')?;
      if name.is_empty() || !name.bytes().all(word) {
         return None;
      }
      Item::Emoji(Emoji::Custom {
         name: name.to_owned(),
         id: snowflake(id)?,
         animated,
      })
   } else if let Some(time) = inner.strip_prefix("t:") {
      let (secs, style) = match time.split_once(':') {
         Some((secs, style)) if style.len() == 1 => {
            (secs, TimeStyle::from_letter(style.as_bytes()[0])?)
         },
         Some(_) => return None,
         None => (time, TimeStyle::ShortDateTime),
      };
      let secs = secs.parse::<i64>().ok()?;
      // Discord takes dates within about 270,000 years of 1970.
      if secs.unsigned_abs() > 8_640_000_000_000 {
         return None;
      }
      Item::Time { secs, style }
   } else if let Some(command) = inner.strip_prefix('/') {
      let (name, id) = command.rsplit_once(':')?;
      snowflake(id)?;
      if name.is_empty() {
         return None;
      }
      Item::Command(name.to_owned())
   } else {
      Item::Page(match inner.strip_prefix("id:")? {
         "customize" => "Channels & Roles",
         "browse" => "Browse Channels",
         "guide" => "Server Guide",
         "linked-roles" => "Linked Roles",
         _ => return None,
      })
   };
   Some((len, Token::Item(item)))
}

/// Whether `c` starts an emoji on its own, without a variation selector.
const fn emoji_start(c: char) -> bool {
   matches!(
      c as u32,
      0x1F000..=0x1F0FF
         | 0x1F170..=0x1F251
         | 0x1F300..=0x1FAFF
         | 0x2600..=0x27BF
         | 0x2B05..=0x2B07
         | 0x2B1B..=0x2B1C
         | 0x2B50
         | 0x2B55
         | 0x231A..=0x231B
         | 0x23E9..=0x23F3
         | 0x23F8..=0x23FA
   )
}

/// What may follow an emoji's first character inside the same emoji: a
/// variation selector, a skin tone, a keycap or a tag.
const fn emoji_modifier(c: char) -> bool {
   matches!(c as u32, 0xFE0F | 0x1F3FB..=0x1F3FF | 0x20E3 | 0xE0020..=0xE007F)
}

const fn regional(c: char) -> bool {
   matches!(c as u32, 0x1F1E6..=0x1F1FF)
}

/// The length of the emoji `text` opens with.
fn emoji_len(text: &str) -> Option<usize> {
   let mut chars = text.char_indices().peekable();
   let (_, first) = chars.next()?;
   let mut next = || chars.peek().map(|&(at, c)| (at, c));
   let keycap = matches!(first, '0'..='9' | '#' | '*');
   let second = next();
   let starts = emoji_start(first)
      || second.is_some_and(|(_, c)| c == '\u{FE0F}' || (keycap && c == '\u{20E3}'));
   if !starts || (keycap && second.is_none_or(|(_, c)| !matches!(c, '\u{FE0F}' | '\u{20E3}'))) {
      return None;
   }
   if regional(first) {
      return Some(match second {
         Some((at, c)) if regional(c) => at + c.len_utf8(),
         _ => first.len_utf8(),
      });
   }
   let mut end = first.len_utf8();
   let mut chars = text[end..].chars();
   let mut joined = false;
   while let Some(c) = chars.next() {
      if emoji_modifier(c) {
         end += c.len_utf8();
         joined = false;
      } else if c == '\u{200D}' {
         match chars.clone().next() {
            Some(after) if emoji_start(after) => {
               end += c.len_utf8() + after.len_utf8();
               chars.next();
               joined = true;
            },
            _ => break,
         }
      } else {
         break;
      }
   }
   let _ = joined;
   Some(end)
}

/// Splits unicode emojis out of plain text spans, so they can be drawn larger.
fn split_emojis(spans: Vec<Span>) -> Vec<Span> {
   let mut out = Vec::with_capacity(spans.len());
   for span in spans {
      let Item::Text(text) = &span.item else {
         out.push(span);
         continue;
      };
      if span.style.has(Style::CODE) || text.is_ascii() {
         out.push(span);
         continue;
      }
      let mut plain = 0;
      let mut at = 0;
      while at < text.len() {
         if let Some(len) = emoji_len(&text[at..]) {
            if plain < at {
               out.push(Span {
                  item:  Item::Text(text[plain..at].to_owned()),
                  style: span.style,
               });
            }
            out.push(Span {
               item:  Item::Emoji(Emoji::Unicode(text[at..at + len].to_owned())),
               style: span.style,
            });
            at += len;
            plain = at;
         } else {
            at += text[at..].chars().next().map_or(1, char::len_utf8);
         }
      }
      if plain < text.len() {
         out.push(Span {
            item:  Item::Text(text[plain..].to_owned()),
            style: span.style,
         });
      }
   }
   out
}

impl Markup {
   /// Every mention, in order, each once.
   #[must_use]
   pub fn mentions(&self) -> Vec<Mention> {
      let mut seen = HashSet::new();
      self
         .blocks
         .iter()
         .filter_map(|block| {
            match block {
               Block::Line(line) => Some(&line.spans),
               Block::Code { .. } => None,
            }
         })
         .flatten()
         .filter_map(|span| {
            match span.item {
               Item::Mention(mention) => Some(mention),
               _ => None,
            }
         })
         .filter(|mention| seen.insert(*mention))
         .collect()
   }
}

/// A role's name and color (`0xRRGGBB`, `None` for none).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Role {
   pub name:  String,
   pub color: Option<u32>,
}

/// The names mentions show, from one server's view.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Names {
   pub users:    HashMap<u64, String>,
   pub channels: HashMap<u64, String>,
   pub roles:    HashMap<u64, Role>,
}

impl Names {
   /// What `mention` shows, like `@Ada` or `#general`.
   #[must_use]
   pub fn label(&self, mention: Mention) -> String {
      match mention {
         Mention::User(id) => {
            format!(
               "@{}",
               self.users.get(&id).map_or("unknown-user", String::as_str)
            )
         },
         Mention::Channel(id) => {
            format!(
               "#{}",
               self.channels.get(&id).map_or("unknown", String::as_str)
            )
         },
         Mention::Role(id) => {
            let name = self.roles.get(&id).map_or("deleted-role", |role| role.name.as_str());
            // `@everyone` is a role named with its `@`.
            if name.starts_with('@') {
               name.to_owned()
            } else {
               format!("@{name}")
            }
         },
         Mention::Everyone => "@everyone".to_owned(),
         Mention::Here => "@here".to_owned(),
      }
   }

   /// A role mention's color, where the role has one.
   #[must_use]
   pub fn color(&self, mention: Mention) -> Option<u32> {
      match mention {
         Mention::Role(id) => self.roles.get(&id)?.color,
         _ => None,
      }
   }

   /// Reads the names `mentions` show in server `guild` (`None` outside one)
   /// from Phoenix's cache: server nicknames over display names over
   /// usernames, and role colors.
   #[must_use]
   pub fn read(database: &Path, mentions: &[Mention], guild: Option<u64>) -> Self {
      /// Channels looked up one by one, at most, per message.
      const CHANNELS: usize = 8;
      let mut names = Self::default();
      let users = mentions
         .iter()
         .filter_map(|mention| {
            match mention {
               Mention::User(id) => Some(*id),
               _ => None,
            }
         })
         .collect::<Vec<_>>();
      if !users.is_empty() {
         let marks = vec!["?"; users.len()].join(",");
         let sql = format!(
            "SELECT k, json_extract(CAST(v AS TEXT), '$.global_name'), \
             json_extract(CAST(v AS TEXT), '$.username') FROM users WHERE k IN ({marks})"
         );
         let keys = users.iter().map(|id| format!("{id:020}")).collect::<Vec<_>>();
         for row in rows(database, &sql, &keys) {
            if let Some(id) = text(row.first()).and_then(|key| key.parse().ok())
               && let Some(name) = text(row.get(1)).or_else(|| text(row.get(2)))
            {
               names.users.insert(id, name);
            }
         }
         if let Some(guild) = guild {
            let sql = format!(
               "SELECT k, json_extract(CAST(v AS TEXT), '$.nick') FROM members WHERE k IN \
                ({marks})"
            );
            let keys = users
               .iter()
               .map(|id| format!("{guild:020}:{id:020}"))
               .collect::<Vec<_>>();
            for row in rows(database, &sql, &keys) {
               if let Some(id) =
                  text(row.first()).and_then(|key| key.split_once(':')?.1.parse().ok())
                  && let Some(nick) = text(row.get(1))
               {
                  names.users.insert(id, nick);
               }
            }
         }
      }
      if let Some(guild) = guild
         && mentions
            .iter()
            .any(|mention| matches!(mention, Mention::Role(_)))
      {
         let sql = "SELECT json_extract(CAST(v AS TEXT), '$.roles') FROM guilds WHERE k = ? LIMIT 1";
         let roles = rows(database, sql, &[format!("{guild:020}")])
            .first()
            .and_then(|row| text(row.first()))
            .and_then(|json| serde_json::from_str::<serde_json::Value>(&json).ok());
         // Phoenix keeps a server's roles as a list or by id.
         let roles = match roles {
            Some(serde_json::Value::Array(list)) => list,
            Some(serde_json::Value::Object(map)) => map.into_iter().map(|(_, role)| role).collect(),
            _ => Vec::new(),
         };
         for role in roles {
            let id = match role.get("id") {
               Some(serde_json::Value::String(id)) => id.parse().ok(),
               Some(id) => id.as_u64(),
               None => None,
            };
            let (Some(id), Some(name)) = (id, role.get("name").and_then(|name| name.as_str()))
            else {
               continue;
            };
            let color = role
               .get("colors")
               .and_then(|colors| colors.get("primary_color"))
               .or_else(|| role.get("color"))
               .and_then(serde_json::Value::as_u64)
               .and_then(|color| u32::try_from(color).ok())
               .filter(|&color| color != 0);
            names.roles.insert(id, Role {
               name: name.to_owned(),
               color,
            });
         }
      }
      let sql = "SELECT json_extract(CAST(v AS TEXT), '$.name') FROM channels WHERE k LIKE ? LIMIT 1";
      for mention in mentions.iter().take(CHANNELS) {
         if let Mention::Channel(id) = *mention
            && let Some(name) = rows(database, sql, &[format!("%:{id:020}")])
               .first()
               .and_then(|row| text(row.first()))
         {
            names.channels.insert(id, name);
         }
      }
      names
   }
}

fn rows(database: &Path, sql: &str, args: &[String]) -> Vec<Vec<Cell>> {
   match store::query(database, sql, args) {
      Ok(rows) => rows.rows,
      Err(err) => {
         log::debug!("markup: reading names: {err}");
         Vec::new()
      },
   }
}

fn text(cell: Option<&Cell>) -> Option<String> {
   match cell? {
      Cell::Text(text) => Some(text.clone()),
      Cell::Blob(bytes) => String::from_utf8(bytes.clone()).ok(),
      _ => None,
   }
   .filter(|text| !text.is_empty())
}

/// The channel and server message `id` sits in, from Phoenix's cache, which
/// keys messages `<channel>:<message>`.
#[must_use]
pub fn message_place(database: &Path, id: u64) -> Option<(u64, Option<u64>)> {
   let found = store::query(
      database,
      "SELECT k FROM messages WHERE k LIKE ? LIMIT 1",
      &[format!("%:{id:020}")],
   )
   .ok()?;
   let channel = found.first("k")?.text()?.split_once(':')?.0.parse().ok()?;
   Some((channel, channel_guild(database, channel)))
}

/// The server `channel` is in, from the `<guild>:<channel>` key Phoenix keeps
/// it under, where DMs have server 0.
#[must_use]
pub fn channel_guild(database: &Path, channel: u64) -> Option<u64> {
   let rows = store::query(
      database,
      "SELECT k FROM channels WHERE k LIKE ? LIMIT 1",
      &[format!("%:{channel:0>20}")],
   )
   .ok()?;
   let guild = rows.first("k")?.text()?.split_once(':')?.0.parse().ok()?;
   (guild != 0).then_some(guild)
}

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

/// From 1970-01-01, a Thursday.
const DAYS: [&str; 7] = [
   "Thursday",
   "Friday",
   "Saturday",
   "Sunday",
   "Monday",
   "Tuesday",
   "Wednesday",
];

/// Year, month (1 to 12) and day of `days` since 1970-01-01, after Howard
/// Hinnant's `civil_from_days`.
const fn civil(days: i64) -> (i64, usize, i64) {
   let z = days + 719_468;
   let era = z.div_euclid(146_097);
   let doe = z.rem_euclid(146_097);
   let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
   let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
   let mp = (5 * doy + 2) / 153;
   let day = doy - (153 * mp + 2) / 5 + 1;
   let month = if mp < 10 { mp + 3 } else { mp - 9 };
   #[expect(clippy::cast_sign_loss, clippy::cast_possible_truncation, reason = "1 to 12")]
   (
      yoe + era * 400 + if month <= 2 { 1 } else { 0 },
      month as usize,
      day,
   )
}

/// How a clock reads.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
   /// 4:20 PM rather than 16:20.
   pub hour12: bool,
   /// Seconds east of UTC at a given moment.
   pub offset: fn(i64) -> i64,
}

impl Clock {
   /// The local time zone, read through the OS for each date so daylight
   /// saving shifts with it.
   #[must_use]
   pub const fn local(hour12: bool) -> Self {
      Self {
         hour12,
         offset: local_offset,
      }
   }

   /// UTC, for tests.
   #[must_use]
   pub const fn utc(hour12: bool) -> Self {
      Self {
         hour12,
         offset: |_| 0,
      }
   }

   fn time(&self, hour: i64, minute: i64, second: Option<i64>, out: &mut String) {
      let seconds = second.map_or_default(|second| format!(":{second:02}"));
      if self.hour12 {
         let (shown, half) = match hour {
            0 => (12, "AM"),
            1..12 => (hour, "AM"),
            12 => (12, "PM"),
            _ => (hour - 12, "PM"),
         };
         let _ = write!(out, "{shown}:{minute:02}{seconds} {half}");
      } else {
         let _ = write!(out, "{hour:02}:{minute:02}{seconds}");
      }
   }

   /// `secs` in `style`, like Discord's English formats. `now` (seconds since
   /// the epoch) dates relative timestamps.
   #[must_use]
   pub fn format(&self, secs: i64, style: TimeStyle, now: i64) -> String {
      if style == TimeStyle::Relative {
         return relative(secs, now);
      }
      let local = secs.saturating_add((self.offset)(secs));
      let days = local.div_euclid(86_400);
      let of_day = local.rem_euclid(86_400);
      let (year, month, day) = civil(days);
      let month_name = MONTHS[month - 1];
      #[expect(clippy::cast_possible_truncation, reason = "0 to 6")]
      let weekday = DAYS[days.rem_euclid(7) as usize];
      let (hour, minute, second) = (of_day / 3600, of_day / 60 % 60, of_day % 60);
      let mut out = String::new();
      match style {
         TimeStyle::ShortTime => self.time(hour, minute, None, &mut out),
         TimeStyle::LongTime => self.time(hour, minute, Some(second), &mut out),
         TimeStyle::ShortDate => {
            let _ = write!(out, "{month:02}/{day:02}/{year}");
         },
         TimeStyle::LongDate => {
            let _ = write!(out, "{month_name} {day}, {year}");
         },
         TimeStyle::ShortDateTime => {
            let _ = write!(out, "{month_name} {day}, {year} at ");
            self.time(hour, minute, None, &mut out);
         },
         TimeStyle::LongDateTime => {
            let _ = write!(out, "{weekday}, {month_name} {day}, {year} at ");
            self.time(hour, minute, None, &mut out);
         },
         TimeStyle::Relative => {},
      }
      out
   }
}

fn relative(secs: i64, now: i64) -> String {
   const DAY: u64 = 86_400;
   let delta = secs.saturating_sub(now);
   let span = delta.unsigned_abs();
   let round = |unit: u64| span.saturating_add(unit / 2) / unit;
   // moment.js's wording and thresholds, which Discord's timestamps use.
   let text = match span {
      0..45 => "a few seconds".to_owned(),
      45..90 => "a minute".to_owned(),
      90..2_700 => format!("{} minutes", round(60)),
      2_700..5_400 => "an hour".to_owned(),
      5_400..79_200 => format!("{} hours", round(3_600)),
      79_200..129_600 => "a day".to_owned(),
      129_600..2_246_400 => format!("{} days", round(DAY)),
      2_246_400..3_888_000 => "a month".to_owned(),
      3_888_000..27_648_000 => format!("{} months", round(30 * DAY)),
      27_648_000..47_347_200 => "a year".to_owned(),
      _ => format!("{} years", round(365 * DAY)),
   };
   if delta >= 0 { format!("in {text}") } else { format!("{text} ago") }
}

/// Seconds east of UTC in the local time zone at `secs`, 0 where unknown.
#[must_use]
pub fn local_offset(secs: i64) -> i64 {
   u64::try_from(secs)
      .ok()
      .and_then(|secs| secs.checked_mul(1000))
      .and_then(utc_offset)
      .map_or(0, i64::from)
}

#[cfg(not(any(unix, windows)))]
#[must_use]
pub const fn utc_offset(_at: u64) -> Option<i32> {
   None
}

/// Seconds east of UTC in the local time zone at `at`, in milliseconds since
/// the epoch.
#[cfg(unix)]
#[must_use]
pub fn utc_offset(at: u64) -> Option<i32> {
   let secs = libc::time_t::try_from(at / 1000).ok()?;
   // SAFETY: `tm` is plain integers and a pointer, all zero being valid.
   let mut tm = unsafe { std::mem::zeroed::<libc::tm>() };
   // SAFETY: both pointers are to live locals for the call.
   if unsafe { libc::localtime_r(&raw const secs, &raw mut tm) }.is_null() {
      return None;
   }
   #[allow(clippy::useless_conversion, reason = "`c_long` is 32 bits on armv7 and 64 elsewhere")]
   i32::try_from(tm.tm_gmtoff).ok()
}

#[cfg(windows)]
#[must_use]
pub fn utc_offset(at: u64) -> Option<i32> {
   /// `SYSTEMTIME`, eight `WORD`s.
   type SystemTime = [u16; 8];

   #[link(name = "kernel32")]
   unsafe extern "system" {
      fn FileTimeToSystemTime(file: *const u64, system: *mut SystemTime) -> i32;
      fn SystemTimeToTzSpecificLocalTime(
         zone: *const std::ffi::c_void,
         utc: *const SystemTime,
         local: *mut SystemTime,
      ) -> i32;
      fn SystemTimeToFileTime(system: *const SystemTime, file: *mut u64) -> i32;
   }

   /// 100 ns ticks from 1601, where `FILETIME` counts from, to 1970.
   const EPOCH_TICKS: u64 = 116_444_736_000_000_000;

   let utc_ticks = at.checked_mul(10_000)?.checked_add(EPOCH_TICKS)?;
   let (mut utc, mut local, mut local_ticks) = ([0; 8], [0; 8], 0);
   // SAFETY: every pointer is to a live local of the type the call takes, and
   // a null zone is the current one with its daylight rules for that year.
   let converted = unsafe {
      FileTimeToSystemTime(&raw const utc_ticks, &raw mut utc) != 0
         && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &raw const utc, &raw mut local) != 0
         && SystemTimeToFileTime(&raw const local, &raw mut local_ticks) != 0
   };
   if !converted {
      return None;
   }
   let delta = i64::try_from(local_ticks).ok()? - i64::try_from(utc_ticks).ok()?;
   i32::try_from(delta / 10_000_000).ok()
}

#[cfg(windows)]
mod windows {
   #[link(name = "kernel32")]
   unsafe extern "system" {
      fn GetLocaleInfoEx(name: *const u16, kind: u32, data: *mut u16, len: i32) -> i32;
   }

   /// `LOCALE_STIMEFORMAT`, like `h:mm:ss tt`.
   const TIME_FORMAT: u32 = 0x1003;

   /// Whether the user's time format counts hours to 12 (`h`) or 24 (`H`).
   pub fn hour12() -> Option<bool> {
      let mut format = [0u16; 80];
      // SAFETY: a null name means the user's locale, and the call writes at
      // most `len` units into `format`.
      let len = unsafe {
         GetLocaleInfoEx(
            std::ptr::null(),
            TIME_FORMAT,
            format.as_mut_ptr(),
            i32::try_from(format.len()).ok()?,
         )
      };
      let format = String::from_utf16_lossy(&format[..usize::try_from(len).ok()?]);
      format
         .chars()
         .find(|c| matches!(c, 'h' | 'H'))
         .map(|c| c == 'h')
   }
}

/// The server a message is in, as far as the caller knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Server {
   /// Whatever server Phoenix's cache files the message under.
   Unknown,
   /// A DM or group DM.
   Direct,
   In(u64),
}

/// The names `markup` shows under message `id` in `server`.
#[must_use]
pub fn names_for(markup: &Markup, id: u64, server: Server) -> Names {
   let mentions = markup.mentions();
   if !mentions
      .iter()
      .any(|mention| matches!(mention, Mention::User(_) | Mention::Channel(_) | Mention::Role(_)))
   {
      return Names::default();
   }
   let Some(database) = crate::state().and_then(|state| store::database(&state.files_dir()).ok())
   else {
      return Names::default();
   };
   let guild = match server {
      Server::Unknown => message_place(&database, id).and_then(|(_, guild)| guild),
      Server::Direct => None,
      Server::In(guild) => Some(guild),
   };
   Names::read(&database, &mentions, guild)
}

/// Whether clocks read 4:20 PM rather than 16:20 here, from the locale's
/// time format, and 12-hour where it cannot be read, as Discord's English is.
#[must_use]
pub fn hour12() -> bool {
   #[cfg(windows)]
   {
      windows::hour12().unwrap_or(true)
   }
   #[cfg(not(windows))]
   {
      let locale = ["LC_ALL", "LC_TIME", "LANG"]
         .into_iter()
         .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()));
      locale.is_none_or(|locale| hour12_locale(&locale))
   }
}

/// Whether `locale` (like `en_US.UTF-8`) reads clocks in 12 hours.
#[cfg_attr(windows, allow(dead_code))]
fn hour12_locale(locale: &str) -> bool {
   let tag = locale
      .split(['.', '@'])
      .next()
      .unwrap_or_default()
      .replace('-', "_");
   if tag == "C" || tag == "POSIX" {
      return true;
   }
   matches!(
      tag.as_str(),
      "en_US" | "en_CA" | "en_AU" | "en_NZ" | "en_IN" | "en_PH" | "es_US" | "es_MX" | "hi_IN"
         | "ar_EG" | "ar_SA" | "ko_KR" | "zh_TW" | "bn_BD" | "ur_PK" | "fil_PH"
   ) || tag == "en"
}

/// `markup` as one run of plain text, the way phones show it.
///
/// Mentions show as names, custom emojis as `:name:`, timestamps as dates and
/// markdown without its markers. `now` (seconds since the epoch) dates
/// relative timestamps.
#[must_use]
pub fn plain(markup: &Markup, names: &Names, clock: &Clock, now: i64) -> String {
   let mut out = String::new();
   for (n, block) in markup.blocks.iter().enumerate() {
      if n > 0 {
         out.push('\n');
      }
      let line = match block {
         Block::Code { text, .. } => {
            out.push_str(text);
            continue;
         },
         Block::Line(line) => line,
      };
      if line.bullet > 0 {
         for _ in 1..line.bullet {
            out.push_str("  ");
         }
         out.push_str("• ");
      }
      for span in &line.spans {
         match &span.item {
            Item::Text(text) => out.push_str(text),
            Item::Mention(mention) => out.push_str(&names.label(*mention)),
            Item::Emoji(Emoji::Custom { name, .. }) => {
               let _ = write!(out, ":{name}:");
            },
            Item::Emoji(Emoji::Unicode(emoji)) => out.push_str(emoji),
            Item::Time { secs, style } => out.push_str(&clock.format(*secs, *style, now)),
            Item::Command(name) => {
               let _ = write!(out, "/{name}");
            },
            Item::Page(name) => out.push_str(name),
         }
      }
   }
   out
}

#[cfg(test)]
mod tests {
   use super::*;

   fn names() -> Names {
      Names {
         users:    HashMap::from([(1, "Ada".to_owned())]),
         channels: HashMap::from([(2, "general".to_owned())]),
         roles:    HashMap::from([
            (3, Role {
               name:  "Mods".to_owned(),
               color: Some(0x00E6_7E22),
            }),
            (4, Role {
               name:  "@everyone".to_owned(),
               color: None,
            }),
         ]),
      }
   }

   const NOW: i64 = 1_765_000_000;

   fn show(text: &str) -> String {
      plain(&parse(text), &names(), &Clock::utc(true), NOW)
   }

   fn spans(text: &str) -> Vec<Span> {
      match parse(text).blocks.into_iter().next() {
         Some(Block::Line(line)) => line.spans,
         other => panic!("{other:?}"),
      }
   }

   fn text(text: &str, style: Style) -> Span {
      Span {
         item: Item::Text(text.to_owned()),
         style,
      }
   }

   fn item(item: Item) -> Span {
      Span {
         item,
         style: Style::default(),
      }
   }

   #[test]
   fn mentions() {
      assert_eq!(spans("hi <@1> <@!1>"), vec![
         text("hi ", Style::default()),
         item(Item::Mention(Mention::User(1))),
         text(" ", Style::default()),
         item(Item::Mention(Mention::User(1))),
      ]);
      assert_eq!(
         show("<#2> <@&3> <@&4> @everyone @here"),
         "#general @Mods @everyone @everyone @here"
      );
      assert_eq!(
         show("<@9> <#9> <@&9>"),
         "@unknown-user #unknown @deleted-role"
      );
      assert_eq!(parse("<@1> `<@2>` <#2> <@&3> <@1> @here").mentions(), vec![
         Mention::User(1),
         Mention::Channel(2),
         Mention::Role(3),
         Mention::Here,
      ]);
      assert_eq!(names().color(Mention::Role(3)), Some(0x00E6_7E22));
      assert_eq!(names().color(Mention::Role(4)), None);
      assert_eq!(show("<@x> <@> <#> <@&-1>"), "<@x> <@> <#> <@&-1>");
   }

   #[test]
   fn custom_emojis() {
      assert_eq!(spans("<:blob:123><a:party:456>"), vec![
         item(Item::Emoji(Emoji::Custom {
            name:     "blob".to_owned(),
            id:       123,
            animated: false,
         })),
         item(Item::Emoji(Emoji::Custom {
            name:     "party".to_owned(),
            id:       456,
            animated: true,
         })),
      ]);
      assert_eq!(show("<:blob:123> <a:party:456>"), ":blob: :party:");
      assert_eq!(
         Emoji::Custom {
            name:     "party".to_owned(),
            id:       456,
            animated: true,
         }
         .url(48)
         .as_deref(),
         Some("https://cdn.discordapp.com/emojis/456.gif?size=48")
      );
      assert_eq!(show("<:b-lob:1> <:blob:x>"), "<:b-lob:1> <:blob:x>");
      assert!(parse("<:blob:1> <a:party:2>").jumbo);
   }

   #[test]
   fn unicode_emojis() {
      let unicode = |emoji: &str| item(Item::Emoji(Emoji::Unicode(emoji.to_owned())));
      assert_eq!(spans("hi 👋🏽!"), vec![
         text("hi ", Style::default()),
         unicode("👋🏽"),
         text("!", Style::default()),
      ]);
      assert_eq!(spans("👨‍👩‍👧🇫🇷❤️1️⃣"), vec![
         unicode("👨‍👩‍👧"),
         unicode("🇫🇷"),
         unicode("❤️"),
         unicode("1️⃣"),
      ]);
      assert_eq!(spans("12 é ©"), vec![text("12 é ©", Style::default())]);
      assert!(parse("🎉 🎉").jumbo);
      assert!(!parse("🎉 yay").jumbo);
      assert!(!parse(&"🎉".repeat(31)).jumbo);
      assert!(!parse("").jumbo);
   }

   #[test]
   fn timestamps() {
      assert_eq!(spans("<t:1765000000:R>"), vec![item(Item::Time {
         secs:  1_765_000_000,
         style: TimeStyle::Relative,
      })]);
      assert_eq!(show("<t:0:F>"), "Thursday, January 1, 1970 at 12:00 AM");
      assert_eq!(show("<t:1765000000>"), "December 6, 2025 at 5:46 AM");
      assert_eq!(show("<t:1765000000:f>"), "December 6, 2025 at 5:46 AM");
      assert_eq!(show("<t:1765000000:t>"), "5:46 AM");
      assert_eq!(show("<t:1765000000:T>"), "5:46:40 AM");
      assert_eq!(show("<t:1765000000:d>"), "12/06/2025");
      assert_eq!(show("<t:1765000000:D>"), "December 6, 2025");
      assert_eq!(show("<t:1764996400:R>"), "an hour ago");
      assert_eq!(show("<t:1765172800:R>"), "in 2 days");
      assert_eq!(show("<t:1:x> <t:> <t:99999999999999999>"), "<t:1:x> <t:> <t:99999999999999999>");
      let clock = Clock::utc(false);
      assert_eq!(clock.format(1_765_000_000, TimeStyle::ShortTime, NOW), "05:46");
      assert_eq!(clock.format(1_765_043_200, TimeStyle::LongTime, NOW), "17:46:40");
      let east = Clock {
         hour12: true,
         offset: |_| 3600,
      };
      assert_eq!(east.format(1_765_000_000, TimeStyle::ShortTime, NOW), "6:46 AM");
      assert_eq!(Clock::utc(true).format(1_765_022_000, TimeStyle::ShortTime, NOW), "11:53 AM");
      assert_eq!(
         Clock::utc(true).format(1_765_022_000 + 3600, TimeStyle::ShortTime, NOW),
         "12:53 PM"
      );
      assert!(hour12_locale("en_US.UTF-8"));
      assert!(hour12_locale("C"));
      assert!(!hour12_locale("en_GB.UTF-8"));
      assert!(!hour12_locale("de_DE@euro"));
   }

   #[test]
   fn other_tokens() {
      assert_eq!(show("</ban user:789>"), "/ban user");
      assert_eq!(show("<id:customize> <id:nope>"), "Channels & Roles <id:nope>");
      assert_eq!(spans("<https://example.com/a>"), vec![text(
         "https://example.com/a",
         Style::LINK
      )]);
      assert_eq!(show("a < b > c"), "a < b > c");
   }

   #[test]
   fn markdown() {
      assert_eq!(spans("**b** *i* _i_ __u__ ~~s~~ ||sp|| `c`"), vec![
         text("b", Style::BOLD),
         text(" ", Style::default()),
         text("i", Style::ITALIC),
         text(" ", Style::default()),
         text("i", Style::ITALIC),
         text(" ", Style::default()),
         text("u", Style::UNDERLINE),
         text(" ", Style::default()),
         text("s", Style::STRIKE),
         text(" ", Style::default()),
         text("sp", Style::SPOILER),
         text(" ", Style::default()),
         text("c", Style::CODE),
      ]);
      assert_eq!(spans("***both***"), vec![text(
         "both",
         Style::BOLD.with(Style::ITALIC)
      )]);
      assert_eq!(spans("**bold <@1> *it***"), vec![
         text("bold ", Style::BOLD),
         Span {
            item:  Item::Mention(Mention::User(1)),
            style: Style::BOLD,
         },
         text(" ", Style::BOLD),
         text("it", Style::BOLD.with(Style::ITALIC)),
      ]);
      assert_eq!(
         show("snake_case_name 2*3*4 a * b * c"),
         "snake_case_name 234 a * b * c"
      );
      assert_eq!(show("`<@1> **x**` \\*no\\*"), "<@1> **x** *no*");
      assert_eq!(spans("**a `b**` c**"), vec![
         text("a ", Style::BOLD),
         text("b**", Style::BOLD.with(Style::CODE)),
         text(" c", Style::BOLD),
      ]);
      assert_eq!(show("**unclosed"), "**unclosed");
   }

   #[test]
   fn links() {
      assert_eq!(spans("[site](https://example.com) [x](y)"), vec![
         text("site", Style::LINK),
         text(" [x](y)", Style::default()),
      ]);
      assert_eq!(spans("see https://example.com/a?b=1, ok"), vec![
         text("see ", Style::default()),
         text("https://example.com/a?b=1", Style::LINK),
         text(", ok", Style::default()),
      ]);
      assert_eq!(spans("xhttps://a.b"), vec![text("xhttps://a.b", Style::default())]);
   }

   #[test]
   fn lines() {
      let markup = parse("# Title\n> quote **<@1>**\n- item\n  - nested\n-# small\n>>> a\nb");
      let kinds = markup
         .blocks
         .iter()
         .map(|block| {
            match block {
               Block::Line(line) => (line.kind, line.quote, line.bullet),
               Block::Code { .. } => panic!("no code here"),
            }
         })
         .collect::<Vec<_>>();
      assert_eq!(kinds, vec![
         (LineKind::Heading(1), false, 0),
         (LineKind::Text, true, 0),
         (LineKind::Text, false, 1),
         (LineKind::Text, false, 2),
         (LineKind::Subtext, false, 0),
         (LineKind::Text, true, 0),
         (LineKind::Text, true, 0),
      ]);
      assert_eq!(
         show("# Title\n> quote **<@1>**\n- item\n-# small"),
         "Title\nquote @Ada\n• item\nsmall"
      );
      assert_eq!(show("#notaheading\n# "), "#notaheading\n# ");
   }

   #[test]
   fn code_blocks() {
      let markup = parse("before\n```rs\nlet x = *y*;\n```\nafter");
      assert_eq!(markup.blocks[1], Block::Code {
         text:  "let x = *y*;".to_owned(),
         quote: false,
      });
      assert_eq!(markup.blocks.len(), 3);
      assert_eq!(
         show("before\n```rs\nlet x = *y*;\n```\nafter"),
         "before\nlet x = *y*;\nafter"
      );
      assert!(matches!(
         parse(">>> q\n```\ncode\n```").blocks[1],
         Block::Code { quote: true, .. }
      ));
      assert!(matches!(parse("``` ```").blocks[..], [Block::Line(_)]));
   }

   #[test]
   fn odd_input_never_panics() {
      for text in [
         "",
         "<",
         ">",
         "<@",
         "<@>",
         "<t:>",
         "<t:1:x>",
         "<:a:>",
         "[",
         "[a](",
         "`",
         "``",
         "```",
         "*é*",
         "_é_",
         "é_x_",
         "\\",
         "\\é",
         "**é**é",
         "<t:-99999999999999:F>",
         "<t:99999999999:R>",
         "||<@1>||",
         "> ",
         ">>> **a\nb**",
         "  - é",
         "\u{200D}",
         "👋\u{200D}",
         "1\u{FE0F}",
         "#\u{20E3}",
         "🇫",
         "http://",
         "***",
         "~~~~",
      ] {
         let _ = show(text);
      }
      assert_eq!(show("*é*"), "é");
      let stars = "*a ".repeat(4000);
      assert_eq!(show(&stars), stars);
   }
}
