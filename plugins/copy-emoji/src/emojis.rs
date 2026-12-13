pub fn custom_markdown(name: &str, id: u64, animated: bool) -> String {
   let name = strip_suffix_number(name);
   if animated {
      format!("<a:{name}:{id}>")
   } else {
      format!("<:{name}:{id}>")
   }
}

fn strip_suffix_number(name: &str) -> &str {
   if let Some(at) = name.rfind('~') {
      let tail = &name[at + 1..];
      if !tail.is_empty() && tail.bytes().all(|byte| byte.is_ascii_digit()) {
         return &name[..at];
      }
   }
   name
}

fn emoji_start(ch: char) -> bool {
   let value = ch as u32;
   (0x1F000..=0x1FAFF).contains(&value)
      || (0x2600..=0x26FF).contains(&value)
      || (0x2700..=0x27BF).contains(&value)
      || (0x2194..=0x2199).contains(&value)
      || (0x23E9..=0x23F3).contains(&value)
      || (0x23F8..=0x23FA).contains(&value)
      || (0x2B05..=0x2B07).contains(&value)
      || matches!(
         value,
         0x00A9
            | 0x00AE
            | 0x203C
            | 0x2049
            | 0x2122
            | 0x2139
            | 0x21A9
            | 0x21AA
            | 0x231A
            | 0x231B
            | 0x2328
            | 0x2388
            | 0x23CF
            | 0x24C2
            | 0x25AA
            | 0x25AB
            | 0x25B6
            | 0x25C0
            | 0x25FA
            | 0x2934
            | 0x2935
            | 0x2B1B
            | 0x2B1C
            | 0x2B50
            | 0x2B55
            | 0x3030
            | 0x303D
            | 0x3297
            | 0x3299
      )
}

fn joins(ch: char) -> bool {
   let value = ch as u32;
   value == 0x200D
      || value == 0xFE0E
      || value == 0xFE0F
      || value == 0x20E3
      || (0x1F3FB..=0x1F3FF).contains(&value)
      || (0xE0020..=0xE007F).contains(&value)
}

fn regional(ch: char) -> bool {
   (0x1F1E6..=0x1F1FF).contains(&(ch as u32))
}

fn cluster_end(chars: &[(usize, char)], start: usize) -> usize {
   let mut at = start + 1;
   let mut flags = usize::from(regional(chars[start].1));
   while at < chars.len() {
      let ch = chars[at].1;
      let pair = flags == 1 && regional(ch);
      if !(chars[at - 1].1 == '\u{200d}' || joins(ch) || pair) {
         break;
      }
      flags += usize::from(regional(ch));
      at += 1;
   }
   at
}

fn custom_token(chars: &[(usize, char)], start: usize) -> Option<(String, usize)> {
   let mut at = start + 1;
   let animated = chars.get(at).is_some_and(|(_, ch)| *ch == 'a');
   if animated {
      at += 1;
   }
   if !chars.get(at).is_some_and(|(_, ch)| *ch == ':') {
      return None;
   }
   at += 1;
   let name_start = at;
   while chars
      .get(at)
      .is_some_and(|(_, ch)| ch.is_ascii_alphanumeric() || *ch == '_')
   {
      at += 1;
   }
   if at == name_start || !chars.get(at).is_some_and(|(_, ch)| *ch == ':') {
      return None;
   }
   let name: String = chars[name_start..at].iter().map(|(_, ch)| *ch).collect();
   at += 1;
   let id_start = at;
   while chars.get(at).is_some_and(|(_, ch)| ch.is_ascii_digit()) {
      at += 1;
   }
   if at == id_start || !chars.get(at).is_some_and(|(_, ch)| *ch == '>') {
      return None;
   }
   let id: String = chars[id_start..at].iter().map(|(_, ch)| *ch).collect();
   Some((format!("<{}:{name}:{id}>", if animated { "a" } else { "" }), at + 1))
}

fn shortcode(chars: &[(usize, char)], start: usize) -> Option<usize> {
   let mut at = start + 1;
   let first = chars.get(at)?.1;
   if !(first.is_ascii_alphabetic() || first == '_') {
      return None;
   }
   while chars
      .get(at)
      .is_some_and(|(_, ch)| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '+'))
   {
      at += 1;
   }
   if at - start < 3 || !chars.get(at).is_some_and(|(_, ch)| *ch == ':') {
      return None;
   }
   Some(at + 1)
}

pub fn scan(content: &str) -> Vec<String> {
   let chars: Vec<(usize, char)> = content.char_indices().collect();
   let mut found = Vec::new();
   let mut at = 0;
   while at < chars.len() {
      let ch = chars[at].1;
      if ch == '<' {
         if let Some((text, next)) = custom_token(&chars, at) {
            found.push(text);
            at = next;
            continue;
         }
      } else if ch == ':' {
         let prev_ok = at == 0
            || !(chars[at - 1].1.is_ascii_alphanumeric() || chars[at - 1].1 == ':');
         if prev_ok
            && let Some(next) = shortcode(&chars, at)
         {
            found.push(chars[at..next].iter().map(|(_, ch)| *ch).collect());
            at = next;
            continue;
         }
      } else if emoji_start(ch) {
         let next = cluster_end(&chars, at);
         found.push(chars[at..next].iter().map(|(_, ch)| *ch).collect());
         at = next;
         continue;
      } else if (ch.is_ascii_digit() || ch == '#' || ch == '*') && keycap(&chars, at) {
         let next = cluster_end(&chars, at + 1 + usize::from(chars.get(at + 1).is_some_and(|(_, next_ch)| *next_ch == '\u{fe0f}')));
         found.push(chars[at..next].iter().map(|(_, ch)| *ch).collect());
         at = next;
         continue;
      }
      at += 1;
   }
   found
}

fn keycap(chars: &[(usize, char)], start: usize) -> bool {
   let mut at = start + 1;
   if chars.get(at).is_some_and(|(_, ch)| *ch == '\u{fe0f}') {
      at += 1;
   }
   chars.get(at).is_some_and(|(_, ch)| *ch == '\u{20e3}')
}

#[cfg(test)]
mod tests {
   use super::{
      custom_markdown,
      scan,
   };

   #[test]
   fn formats_custom_markdown() {
      assert_eq!(custom_markdown("blobcatcozy", 1026533070955872337, false), "<:blobcatcozy:1026533070955872337>");
      assert_eq!(custom_markdown("wave", 42, true), "<a:wave:42>");
      assert_eq!(custom_markdown("party~2", 42, false), "<:party:42>");
   }

   #[test]
   fn scans_a_mixed_message() {
      let found = scan("hi <:blob:123> and <a:wave:42> wow 😀 :joy: 12:30 keycap 1️⃣ flag 🇩🇪");
      assert_eq!(found, vec!["<:blob:123>", "<a:wave:42>", "😀", ":joy:", "1️⃣", "🇩🇪"]);
   }

   #[test]
   fn scans_zwj_sequences_as_one() {
      assert_eq!(scan("family 👨‍👩‍👧 done"), vec!["👨‍👩‍👧"]);
      assert_eq!(scan("skin 👋🏽"), vec!["👋🏽"]);
   }

   #[test]
   fn ignores_plain_text() {
      assert!(scan("no emoji here, 3:30 pm").is_empty());
   }
}
