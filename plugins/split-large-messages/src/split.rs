#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitMode {
   Characters,
   Spaces,
   Newlines,
}

fn find_split_index(content: &str, limit: usize, mode: SplitMode) -> usize {
   if mode == SplitMode::Characters || limit == 0 {
      return limit.min(content.len());
   }
   if limit >= content.len() {
      return content.len();
   }
   let boundary = if mode == SplitMode::Newlines {
      '\n'
   } else {
      ' '
   };
   let preferred = content[..limit].rfind(boundary).filter(|at| *at > 0);
   if let Some(at) = preferred {
      return at + boundary.len_utf8();
   }
   if mode == SplitMode::Newlines
      && let Some(at) = content[..limit].rfind(' ').filter(|at| *at > 0)
   {
      return at + 1;
   }
   let mut at = limit;
   while at > 0 && !content.is_char_boundary(at) {
      at -= 1;
   }
   at.max(1)
}

pub fn split_message(content: &str, limit: usize, mode: SplitMode) -> Vec<String> {
   if limit == 0 {
      return Vec::new();
   }
   let mut chunks = Vec::new();
   let mut remaining = content;
   while remaining.len() > limit {
      let split = find_split_index(remaining, limit, mode);
      let split = if split == 0 {
         limit.min(remaining.len())
      } else {
         split
      };
      chunks.push(remaining[..split].to_owned());
      remaining = &remaining[split..];
   }
   if !remaining.is_empty() {
      chunks.push(remaining.to_owned());
   }
   chunks
}

pub fn can_split(slowmode_secs: u64, split_in_slowmode: bool, slowmode_max_secs: u64) -> bool {
   slowmode_secs == 0 || (split_in_slowmode && slowmode_secs <= slowmode_max_secs)
}

pub fn send_delay_ms(configured_secs: f64, slowmode_secs: u64) -> u32 {
   let configured = (configured_secs * 1000.0).clamp(0.0, 60_000.0) as u64;
   let slowmode = slowmode_secs.saturating_mul(1000).saturating_add(250);
   u32::try_from(configured.max(slowmode).min(3_600_000)).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
   use super::{
      SplitMode,
      can_split,
      send_delay_ms,
      split_message,
   };

   #[test]
   fn keeps_short_text_whole() {
      assert_eq!(split_message("hi", 2000, SplitMode::Newlines), vec!["hi"]);
      assert_eq!(
         split_message("", 10, SplitMode::Spaces),
         Vec::<String>::new()
      );
   }

   #[test]
   fn splits_long_word_by_characters() {
      let chunks = split_message(&"a".repeat(25), 10, SplitMode::Characters);
      assert_eq!(chunks.len(), 3);
      assert!(chunks.iter().all(|c| c.len() <= 10));
      assert_eq!(chunks.concat(), "a".repeat(25));
   }

   #[test]
   fn prefers_newlines_then_spaces() {
      let text = format!("{}\n{}", "a".repeat(8), "b".repeat(8));
      let chunks = split_message(&text, 10, SplitMode::Newlines);
      assert_eq!(chunks[0], format!("{}\n", "a".repeat(8)));
      let spaced = format!("{} {}", "a".repeat(8), "b".repeat(8));
      let chunks = split_message(&spaced, 10, SplitMode::Newlines);
      assert_eq!(chunks[0], format!("{} ", "a".repeat(8)));
      let chunks = split_message(&spaced, 10, SplitMode::Spaces);
      assert_eq!(chunks[0], format!("{} ", "a".repeat(8)));
   }

   #[test]
   fn never_splits_mid_codepoint() {
      let text = "é".repeat(30);
      let chunks = split_message(&text, 10, SplitMode::Characters);
      assert!(
         chunks
            .iter()
            .all(|c| c.len() <= 10 && c.is_char_boundary(c.len()))
      );
      assert_eq!(chunks.concat(), text);
   }

   #[test]
   fn gates_slowmode() {
      assert!(can_split(0, false, 5));
      assert!(!can_split(3, false, 5));
      assert!(can_split(3, true, 5));
      assert!(!can_split(9, true, 5));
      assert_eq!(send_delay_ms(1.0, 0), 1000);
      assert_eq!(send_delay_ms(1.0, 5), 5250);
   }
}
