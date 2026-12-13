//! The statements and declarations of a stylesheet, each with where it
//! starts, so that a mistake is reported at its line.

use std::ops::Range;

/// `head;` or `head { body }`, with the byte offsets they start at.
pub struct Statement<'a> {
   pub head: &'a str,
   pub at:   usize,
   pub body: Option<(&'a str, usize)>,
}

/// Line numbers by byte offset.
#[derive(Default)]
pub struct Lines(Vec<usize>);

impl Lines {
   pub fn of(text: &str) -> Self {
      Self(text.match_indices('\n').map(|(at, _)| at).collect())
   }

   pub fn at(&self, offset: usize) -> usize {
      self.0.partition_point(|&newline| newline < offset) + 1
   }
}

/// Past what starts at byte `at`: a string, an unquoted `url(…)`, whose
/// address is anything up to its `)`, or that byte alone. One that does not
/// close on its line is neither, so a mistake spoils no more than it must.
/// `unclosed` keeps how far each close was looked for in vain, since no later
/// start before there finds one either.
fn past(bytes: &[u8], at: usize, unclosed: &mut [usize; 3]) -> usize {
   let (close, unclosed) = match bytes[at] {
      b'"' => (b'"', &mut unclosed[0]),
      b'\'' => (b'\'', &mut unclosed[1]),
      b'u' | b'U' if unquoted_url(bytes, at) => (b')', &mut unclosed[2]),
      _ => return at + 1,
   };
   if at < *unclosed {
      return at + 1;
   }
   let mut end = at + 1;
   while let Some(&byte) = bytes.get(end) {
      end += match byte {
         b'\\' => 2,
         b'\n' => break,
         _ if byte == close => return end + 1,
         _ => 1,
      };
   }
   *unclosed = end;
   at + 1
}

fn unquoted_url(bytes: &[u8], at: usize) -> bool {
   let in_name = bytes[..at].last().is_some_and(|byte| {
      byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_') || !byte.is_ascii()
   });
   !in_name
      && starts(&bytes[at..], b"url(")
      && !matches!(bytes[at + 4..].trim_ascii_start(), [b'"' | b'\'', ..])
}

fn starts(text: &[u8], word: &[u8]) -> bool {
   text
      .get(..word.len())
      .is_some_and(|start| start.eq_ignore_ascii_case(word))
}

/// Where each comment of `css` is, also one that is never closed. The code of
/// a `@shader` block has `//` comments too, which may hold a lone brace.
pub fn comments(css: &str) -> impl Iterator<Item = Range<usize>> + '_ {
   let bytes = css.as_bytes();
   let mut at = 0;
   let mut shader = None;
   let mut unclosed = [0; 3];
   std::iter::from_fn(move || {
      while let Some(&byte) = bytes.get(at) {
         let start = at;
         let rest = &bytes[at..];
         let close = match (byte, shader) {
            (b'/', _) if rest.starts_with(b"/*") => Some("*/"),
            (b'/', Some(1..)) if rest.starts_with(b"//") => Some("\n"),
            _ => None,
         };
         if let Some(close) = close {
            let inside = start + 2;
            at = css[inside..]
               .find(close)
               .map_or(css.len(), |len| inside + len + close.len());
            return Some(start..at);
         }
         shader = match (byte, shader) {
            (b'@', None) if starts(rest, b"@shader") => Some(0_usize),
            (b'{', Some(open)) => Some(open + 1),
            (b'}', Some(open)) => open.checked_sub(1).filter(|&open| open > 0),
            _ => shader,
         };
         at = past(bytes, at, &mut unclosed);
      }
      None
   })
}

/// `css` with each comment made spaces, newlines kept, and where a comment
/// that is never closed starts.
pub fn blank_comments(css: &str) -> (String, Option<usize>) {
   let mut out = String::with_capacity(css.len());
   let mut unclosed = None;
   let mut kept = 0;
   for at in comments(css) {
      out.push_str(&css[kept..at.start]);
      kept = at.end;
      let comment = &css[at];
      if comment
         .strip_prefix("/*")
         .is_some_and(|inside| !inside.ends_with("*/"))
      {
         unclosed = Some(out.len());
      }
      out.extend(comment.chars().map(|c| if c == '\n' { '\n' } else { ' ' }));
   }
   out.push_str(&css[kept..]);
   (out, unclosed)
}

/// Each byte of `text` outside strings and parentheses, a `)` that closes
/// none, and each brace outside strings: a `(` that is never closed ends with
/// its block.
pub fn bare(text: &str) -> impl Iterator<Item = (usize, u8)> + '_ {
   let bytes = text.as_bytes();
   let mut next = 0;
   let mut depth = 0usize;
   let mut unclosed = [0; 3];
   std::iter::from_fn(move || {
      while let Some(&byte) = bytes.get(next) {
         let at = next;
         next = past(bytes, at, &mut unclosed);
         match byte {
            b'"' | b'\'' => {},
            b'(' => depth += 1,
            b')' if depth > 0 => depth -= 1,
            b'{' | b'}' => {
               depth = 0;
               return Some((at, byte));
            },
            _ if depth == 0 => return Some((at, byte)),
            _ => {},
         }
      }
      None
   })
}

/// The parts of a value, split by whitespace outside quotes and parentheses,
/// so that `rgb(1, 2, 3)` is one.
pub fn words(text: &str) -> Vec<&str> {
   let mut start = 0;
   let cuts = bare(text)
      .filter(|(_, byte)| byte.is_ascii_whitespace())
      .map(|(at, _)| at);
   cuts
      .chain([text.len()])
      .filter_map(|end| {
         let word = &text[start..end];
         start = end + 1;
         (!word.is_empty()).then_some(word)
      })
      .collect()
}

/// `text` before and after its first `byte` outside strings and parentheses:
/// after a `(`, its `)`.
pub fn split_once(text: &str, byte: u8) -> Option<(&str, &str)> {
   let (at, _) = bare(text).find(|&(_, found)| found == byte)?;
   Some((&text[..at], &text[at + 1..]))
}

/// The items of a comma-separated list, split outside strings and
/// parentheses.
pub fn list(text: &str) -> impl Iterator<Item = &str> {
   let mut rest = Some(text);
   std::iter::from_fn(move || {
      let (item, after) = split_once(rest?, b',').map_or((rest?, None), |(a, b)| (a, Some(b)));
      rest = after;
      Some(item.trim())
   })
}

/// The statements of `text`, which starts at byte `base` of its file, and
/// where a block that is never closed starts.
pub fn statements(text: &str, base: usize) -> (Vec<Statement<'_>>, Option<usize>) {
   let mut found = Vec::new();
   let mut start = 0;
   let mut depth = 0usize;
   let mut open = 0;
   for (at, byte) in bare(text) {
      match byte {
         b';' if depth == 0 => {
            push(&mut found, text, base, start, at, None);
            start = at + 1;
         },
         b'{' => {
            if depth == 0 {
               open = at;
            }
            depth += 1;
         },
         b'}' if depth > 0 => {
            depth -= 1;
            if depth == 0 {
               let body = (&text[open + 1..at], base + open + 1);
               push(&mut found, text, base, start, open, Some(body));
               start = at + 1;
            }
         },
         _ => {},
      }
   }
   if depth > 0 {
      let body = (&text[open + 1..], base + open + 1);
      push(&mut found, text, base, start, open, Some(body));
      return (found, Some(base + open));
   }
   if !text[start..].trim().is_empty() {
      push(&mut found, text, base, start, text.len(), None);
   }
   (found, None)
}

fn push<'a>(
   found: &mut Vec<Statement<'a>>,
   text: &'a str,
   base: usize,
   start: usize,
   end: usize,
   body: Option<(&'a str, usize)>,
) {
   let raw = &text[start..end];
   let head = raw.trim();
   if head.is_empty() && body.is_none() {
      return;
   }
   let at = base + start + (raw.len() - raw.trim_start().len());
   found.push(Statement { head, at, body });
}

/// One declaration of a block, where it starts: its name and value, or why
/// it is none.
pub struct Said<'a> {
   pub at:   usize,
   pub said: Result<(&'a str, &'a str), String>,
}

/// The declarations of a block body starting at byte `base`. A block inside
/// it is none, whatever it holds.
pub fn declarations(body: &str, base: usize) -> impl Iterator<Item = Said<'_>> {
   let (found, _) = statements(body, base);
   found.into_iter().map(|Statement { head, at, body }| {
      let said = match head.split_once(':') {
         _ if body.is_some() => {
            Err("a block holds declarations, not rules: there is no nesting".to_owned())
         },
         Some((name, value)) if !name.trim().is_empty() && !value.trim().is_empty() => {
            Ok((name.trim(), value.trim()))
         },
         _ => Err(format!("{head:?} is not `property: value`")),
      };
      Said { at, said }
   })
}
