//! The `regex` interface: JavaScript regular expressions through regress.

use regress::{
   Flags,
   Match,
   Regex,
};
use wasmtime::component::Resource;

use crate::wasm::{
   Guest,
   bindings::sunbird::plugin::regex::{
      Found,
      Host,
      HostPattern,
      PatternFlags,
      Span,
   },
};

/// The longest result a replacement may build, since `$'` and `` $` `` can
/// grow it quadratically in host code no epoch deadline stops.
const REPLACED_MAX: usize = 16 << 20;

pub struct Pattern {
   regex:  Regex,
   global: bool,
}

impl Host for Guest {}

impl Guest {
   fn too_long(&self, text: String) -> String {
      log::warn!(
         "[{}] a regex replacement passed {REPLACED_MAX} bytes, text left as it was",
         self.plugin.name
      );
      text
   }
}

impl HostPattern for Guest {
   fn parse(&mut self, source: String, flags: PatternFlags) -> Result<Resource<Pattern>, String> {
      let regex = Regex::with_flags(&source, Flags {
         icase: flags.contains(PatternFlags::IGNORE_CASE),
         multiline: flags.contains(PatternFlags::MULTILINE),
         dot_all: flags.contains(PatternFlags::DOT_ALL),
         unicode: flags.contains(PatternFlags::UNICODE),
         ..Flags::default()
      })
      .map_err(|err| err.text)?;
      let global = flags.contains(PatternFlags::GLOBAL);
      self
         .table
         .push(Pattern { regex, global })
         .map_err(|err| err.to_string())
   }

   fn replace(&mut self, pattern: Resource<Pattern>, text: String, replacement: String) -> String {
      let Ok(pattern) = self.table.get(&pattern) else {
         return text;
      };
      let mut out = String::with_capacity(text.len());
      let mut copied = 0;
      for found in pattern
         .regex
         .find_iter(&text)
         .take(if pattern.global { usize::MAX } else { 1 })
      {
         out.push_str(&text[copied..found.start()]);
         copied = found.end();
         let room = REPLACED_MAX.saturating_sub(out.len());
         let Some(piece) = substitute(&text, &found, &replacement, room) else {
            return self.too_long(text);
         };
         out.push_str(&piece);
      }
      if out.len() + text.len() - copied > REPLACED_MAX {
         return self.too_long(text);
      }
      out.push_str(&text[copied..]);
      out
   }

   fn find(&mut self, pattern: Resource<Pattern>, text: String) -> Vec<Found> {
      let Ok(pattern) = self.table.get(&pattern) else {
         return Vec::new();
      };
      let span = |range: std::ops::Range<usize>| {
         Span {
            start: u32::try_from(range.start).unwrap_or(u32::MAX),
            end:   u32::try_from(range.end).unwrap_or(u32::MAX),
         }
      };
      pattern
         .regex
         .find_iter(&text)
         .take(if pattern.global { usize::MAX } else { 1 })
         .map(|found| {
            Found {
               whole:  span(found.range()),
               groups: found.captures.iter().cloned().map(|group| group.map(span)).collect(),
            }
         })
         .collect()
   }

   fn drop(&mut self, pattern: Resource<Pattern>) -> wasmtime::Result<()> {
      self.table.delete(pattern)?;
      Ok(())
   }
}

/// `replacement` with its `$` forms filled from `found`, per ECMA-262
/// `GetSubstitution`, or `None` once it passes `max` bytes.
fn substitute(text: &str, found: &Match, replacement: &str, max: usize) -> Option<String> {
   let groups = found.captures.len();
   let group = |index: usize| found.group(index).map_or("", |range| &text[range]);
   let mut out = String::with_capacity(replacement.len());
   let mut rest = replacement;
   while let Some(at) = rest.find('$') {
      out.push_str(&rest[..at]);
      let tail = &rest[at + 1..];
      let digit = |offset: usize| {
         tail
            .as_bytes()
            .get(offset)
            .filter(|byte| byte.is_ascii_digit())
            .map(|byte| usize::from(byte - b'0'))
      };
      let filled = match tail.as_bytes().first() {
         Some(b'$') => Some(("$", 1)),
         Some(b'&') => Some((group(0), 1)),
         Some(b'`') => Some((&text[..found.start()], 1)),
         Some(b'\'') => Some((&text[found.end()..], 1)),
         Some(b'<') if found.named_groups().next().is_some() => {
            tail.find('>').map(|close| {
               let range = found.named_group(&tail[1..close]);
               (range.map_or("", |range| &text[range]), close + 1)
            })
         },
         _ => {
            digit(0).and_then(|ones| {
               let tens = digit(1).map(|next| ones * 10 + next);
               match tens {
                  Some(index) if (1..=groups).contains(&index) => Some((group(index), 2)),
                  _ if (1..=groups).contains(&ones) => Some((group(ones), 1)),
                  _ => None,
               }
            })
         },
      };
      if let Some((piece, used)) = filled {
         if out.len() + piece.len() > max {
            return None;
         }
         out.push_str(piece);
         rest = &tail[used..];
      } else {
         out.push('$');
         rest = tail;
      }
   }
   out.push_str(rest);
   (out.len() <= max).then_some(out)
}
