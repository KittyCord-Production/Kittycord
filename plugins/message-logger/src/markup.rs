//! Message content as Discord shows it, in plain text: mentions as names,
//! custom emojis as `:name:`, timestamps as dates and markdown without its
//! markers. Decorations draw one run of text, so this is the closest an earlier
//! version gets to the message it was.

/// What a mention in a message points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mention {
   User(u64),
   Channel(u64),
   Role(u64),
}

/// Names for mentions, `None` while one is not known.
pub trait Names {
   fn user(&self, id: u64) -> Option<&str>;
   fn channel(&self, id: u64) -> Option<&str>;
   fn role(&self, id: u64) -> Option<&str>;
}

/// The mentions in `text`, in order (code included, which only costs a lookup).
pub fn mentions(text: &str) -> Vec<Mention> {
   let mut found = Vec::new();
   for (at, _) in text.match_indices('<') {
      if let Some((_, Token::Mention(mention))) = token(&text[at..]) {
         found.push(mention);
      }
   }
   found
}

/// `text` as Discord draws it, as plain text. `now` (ms since the epoch) dates
/// relative timestamps.
pub fn plain(text: &str, names: &impl Names, now: u64) -> String {
   let mut out = String::with_capacity(text.len());
   let mut rest = text;
   while !rest.is_empty() {
      let Some((start, body, end)) = code_block(rest) else {
         prose(rest, names, now, &mut out);
         break;
      };
      prose(&rest[..start], names, now, &mut out);
      if !out.is_empty() && !out.ends_with('\n') {
         out.push('\n');
      }
      out.push_str(body);
      rest = &rest[end..];
      if !rest.is_empty() && !rest.starts_with('\n') {
         out.push('\n');
      }
   }
   out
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
   Some((start, body.trim_matches('\n'), inner + len + 3))
}

/// Text outside fenced blocks: block quotes, headings and list markers come off
/// each line, then the inline formatting.
fn prose(text: &str, names: &impl Names, now: u64, out: &mut String) {
   let lines = text
      .split('\n')
      .map(|line| {
         let mut line = line;
         for quote in [">>> ", "> "] {
            if let Some(rest) = line.strip_prefix(quote) {
               line = rest;
               break;
            }
         }
         for heading in ["### ", "## ", "# ", "-# "] {
            if let Some(rest) = line.strip_prefix(heading) {
               return rest.to_owned();
            }
         }
         let indent = line.len() - line.trim_start_matches(' ').len();
         let item = &line[indent..];
         match item.strip_prefix("- ").or_else(|| item.strip_prefix("* ")) {
            Some(rest) => format!("{}• {rest}", &line[..indent]),
            None => line.to_owned(),
         }
      })
      .collect::<Vec<_>>()
      .join("\n");
   inline(&lines, names, now, out);
}

const MARKS: [&str; 6] = ["**", "__", "~~", "||", "*", "_"];

fn inline(text: &str, names: &impl Names, now: u64, out: &mut String) {
   // Where a search for each mark's closing last failed. One that fails finds
   // nothing from any later start either, so unmatched marks never rescan the
   // rest of the text.
   let mut unclosed = [usize::MAX; MARKS.len()];
   let mut at = 0;
   'scan: while let Some(c) = text[at..].chars().next() {
      let rest = &text[at..];
      match c {
         '\\' => {
            if let Some(next) = rest[1..].chars().next()
               && next.is_ascii_punctuation()
            {
               out.push(next);
               at += 1 + next.len_utf8();
               continue;
            }
         },
         '`' => {
            let ticks = if rest.starts_with("``") { 2 } else { 1 };
            if let Some(len) = rest[ticks..].find(&rest[..ticks])
               && len > 0
            {
               out.push_str(rest[ticks..ticks + len].trim());
               at += ticks + len + ticks;
               continue;
            }
         },
         '<' => {
            if let Some((len, token)) = token(rest) {
               token.write(names, now, out);
               at += len;
               continue;
            }
         },
         '[' => {
            if let Some((label, len)) = masked_link(rest) {
               inline(label, names, now, out);
               at += len;
               continue;
            }
         },
         _ => {},
      }
      for (n, mark) in MARKS.into_iter().enumerate() {
         if !rest.starts_with(mark) || !opens(text, at, mark) || at > unclosed[n] {
            continue;
         }
         match closing(text, at, mark) {
            Some(len) => {
               inline(
                  &text[at + mark.len()..at + mark.len() + len],
                  names,
                  now,
                  out,
               );
               at += len + 2 * mark.len();
               continue 'scan;
            },
            None => unclosed[n] = unclosed[n].min(at),
         }
      }
      out.push(c);
      at += c.len_utf8();
   }
}

const fn word(b: u8) -> bool {
   b.is_ascii_alphanumeric() || b == b'_'
}

/// Whether `mark` at `at` may open a run the way Discord's parser wants: `*`
/// italics hugging their text, and `_` italics on a word's edge.
fn opens(text: &str, at: usize, mark: &str) -> bool {
   let bytes = text.as_bytes();
   let next = bytes.get(at + mark.len());
   match mark {
      "*" => next.is_some_and(|b| *b != b'*' && !b.is_ascii_whitespace()),
      "_" => next != Some(&b'_') && (at == 0 || !word(bytes[at - 1])),
      _ => true,
   }
}

/// The length of what `mark` at `at` wraps, never empty, when a mark closes it.
fn closing(text: &str, at: usize, mark: &str) -> Option<usize> {
   let bytes = text.as_bytes();
   let start = at + mark.len();
   let single = mark.len() == 1;
   let lead = mark.as_bytes()[0];
   let mut i = start;
   while i < bytes.len() {
      if bytes[i] == b'\\' {
         i += 2;
         continue;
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
            _ => after != Some(lead),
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
   if label.is_empty() || label.contains('\n') {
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

enum Token<'a> {
   Mention(Mention),
   Emoji(&'a str),
   Time(i64, u8),
   Command(&'a str),
   Text(&'static str),
   Link(&'a str),
}

impl Token<'_> {
   fn write(&self, names: &impl Names, now: u64, out: &mut String) {
      match *self {
         Self::Mention(Mention::User(id)) => {
            out.push('@');
            out.push_str(names.user(id).unwrap_or("unknown-user"));
         },
         Self::Mention(Mention::Role(id)) => {
            let name = names.role(id).unwrap_or("deleted-role");
            // `@everyone` is a role named with its `@`.
            if !name.starts_with('@') {
               out.push('@');
            }
            out.push_str(name);
         },
         Self::Mention(Mention::Channel(id)) => {
            out.push('#');
            out.push_str(names.channel(id).unwrap_or("unknown"));
         },
         Self::Emoji(name) => {
            out.push(':');
            out.push_str(name);
            out.push(':');
         },
         Self::Time(secs, style) => out.push_str(&timestamp(secs, style, now)),
         Self::Command(name) => {
            out.push('/');
            out.push_str(name);
         },
         Self::Text(text) => out.push_str(text),
         Self::Link(url) => out.push_str(url),
      }
   }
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
   let token = if let Some(id) = inner.strip_prefix("@&") {
      Token::Mention(Mention::Role(snowflake(id)?))
   } else if let Some(id) = inner.strip_prefix('@') {
      Token::Mention(Mention::User(snowflake(
         id.strip_prefix('!').unwrap_or(id),
      )?))
   } else if let Some(id) = inner.strip_prefix('#') {
      Token::Mention(Mention::Channel(snowflake(id)?))
   } else if let Some(emoji) = inner.strip_prefix("a:").or_else(|| inner.strip_prefix(':')) {
      let (name, id) = emoji.split_once(':')?;
      snowflake(id)?;
      if name.is_empty() || !name.bytes().all(word) {
         return None;
      }
      Token::Emoji(name)
   } else if let Some(time) = inner.strip_prefix("t:") {
      let (secs, style) = match time.split_once(':') {
         Some((secs, style)) if style.len() == 1 && b"tTdDfFR".contains(&style.as_bytes()[0]) => {
            (secs, style.as_bytes()[0])
         },
         Some(_) => return None,
         None => (time, b'f'),
      };
      Token::Time(secs.parse().ok()?, style)
   } else if let Some(command) = inner.strip_prefix('/') {
      let (name, id) = command.rsplit_once(':')?;
      snowflake(id)?;
      if name.is_empty() {
         return None;
      }
      Token::Command(name)
   } else {
      Token::Text(match inner.strip_prefix("id:")? {
         "customize" => "Channels & Roles",
         "browse" => "Browse Channels",
         "guide" => "Server Guide",
         "linked-roles" => "Linked Roles",
         _ => return None,
      })
   };
   Some((len, token))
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
   (
      yoe + era * 400 + if month <= 2 { 1 } else { 0 },
      month as usize,
      day,
   )
}

/// A `<t:secs:style>` timestamp in Discord's English formats. Plugins cannot
/// read the local time zone, so dates and times are UTC and say so.
fn timestamp(secs: i64, style: u8, now: u64) -> String {
   if style == b'R' {
      return relative(secs, now);
   }
   let days = secs.div_euclid(86_400);
   let of_day = secs.rem_euclid(86_400);
   let (year, month, day) = civil(days);
   let month_name = MONTHS[month - 1];
   let weekday = DAYS[days.rem_euclid(7) as usize];
   let (hour, minute, second) = (of_day / 3600, of_day / 60 % 60, of_day % 60);
   match style {
      b't' => format!("{hour:02}:{minute:02} UTC"),
      b'T' => format!("{hour:02}:{minute:02}:{second:02} UTC"),
      b'd' => format!("{month:02}/{day:02}/{year}"),
      b'D' => format!("{month_name} {day}, {year}"),
      b'F' => format!("{weekday}, {month_name} {day}, {year} {hour:02}:{minute:02} UTC"),
      _ => format!("{month_name} {day}, {year} {hour:02}:{minute:02} UTC"),
   }
}

fn relative(secs: i64, now: u64) -> String {
   let now = i64::try_from(now / 1000).unwrap_or(i64::MAX);
   let delta = secs.saturating_sub(now);
   let span = delta.unsigned_abs();
   let (count, unit) = match span {
      0..60 => (span, "second"),
      60..3600 => (span / 60, "minute"),
      3600..86_400 => (span / 3600, "hour"),
      86_400..2_592_000 => (span / 86_400, "day"),
      2_592_000..31_536_000 => (span / 2_592_000, "month"),
      _ => (span / 31_536_000, "year"),
   };
   let plural = if count == 1 { "" } else { "s" };
   if delta >= 0 {
      format!("in {count} {unit}{plural}")
   } else {
      format!("{count} {unit}{plural} ago")
   }
}

#[cfg(test)]
mod tests {
   use super::*;

   struct Known;

   impl Names for Known {
      fn user(&self, id: u64) -> Option<&str> {
         (id == 1).then_some("Ada")
      }

      fn channel(&self, id: u64) -> Option<&str> {
         (id == 2).then_some("general")
      }

      fn role(&self, id: u64) -> Option<&str> {
         match id {
            3 => Some("Mods"),
            4 => Some("@everyone"),
            _ => None,
         }
      }
   }

   fn show(text: &str) -> String {
      plain(text, &Known, 1_765_000_000_000)
   }

   #[test]
   fn mentions_show_names() {
      assert_eq!(show("hi <@1> and <@!1>"), "hi @Ada and @Ada");
      assert_eq!(show("<#2> <@&3> <@&4>"), "#general @Mods @everyone");
      assert_eq!(
         show("<@9> <#9> <@&9>"),
         "@unknown-user #unknown @deleted-role"
      );
      assert_eq!(mentions("<@1> `<@2>` <#2> <@&3>"), vec![
         Mention::User(1),
         Mention::User(2),
         Mention::Channel(2),
         Mention::Role(3),
      ]);
   }

   #[test]
   fn tokens() {
      assert_eq!(show("<:blob:123> <a:party:456>"), ":blob: :party:");
      assert_eq!(show("</ban user:789>"), "/ban user");
      assert_eq!(show("<id:customize>"), "Channels & Roles");
      assert_eq!(show("<https://example.com/a>"), "https://example.com/a");
      assert_eq!(show("a < b > c"), "a < b > c");
      assert_eq!(show("<t:0:F>"), "Thursday, January 1, 1970 00:00 UTC");
      assert_eq!(show("<t:1765000000>"), "December 6, 2025 05:46 UTC");
      assert_eq!(show("<t:1765000000:d>"), "12/06/2025");
      assert_eq!(show("<t:1764996400:R>"), "1 hour ago");
      assert_eq!(show("<t:1765172800:R>"), "in 2 days");
   }

   #[test]
   fn markdown() {
      assert_eq!(
         show("**bold** *it* _it_ __u__ ~~s~~ ||sp||"),
         "bold it it u s sp"
      );
      assert_eq!(show("***both***"), "both");
      assert_eq!(
         show("snake_case_name 2*3*4 a * b * c"),
         "snake_case_name 234 a * b * c"
      );
      assert_eq!(show("`<@1> **x**` \\*no\\*"), "<@1> **x** *no*");
      assert_eq!(show("[site](https://example.com) [x](y)"), "site [x](y)");
      assert_eq!(
         show("# Title\n> quote **<@1>**\n- item\n-# small"),
         "Title\nquote @Ada\n• item\nsmall"
      );
      assert_eq!(
         show("before\n```rs\nlet x = *y*;\n```\nafter"),
         "before\nlet x = *y*;\nafter"
      );
      assert_eq!(show("**unclosed"), "**unclosed");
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
         "<t:99999999999999:R>",
         "||<@1>||",
         "> ",
         ">>> **a\nb**",
         "  - é",
      ] {
         let _ = show(text);
         let _ = mentions(text);
      }
      assert_eq!(show("*é*"), "é");
      let stars = "*a ".repeat(4000);
      assert!(show(&stars) == stars);
   }
}
