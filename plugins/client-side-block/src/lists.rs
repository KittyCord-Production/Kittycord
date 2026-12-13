pub fn parse_ids(raw: &str) -> Vec<String> {
   let mut ids: Vec<String> = Vec::new();
   for part in raw.split([',', '\n', ';']) {
      let part = part.trim();
      if !part.is_empty()
         && part.bytes().all(|b| b.is_ascii_digit())
         && !ids.iter().any(|id| id == part)
      {
         ids.push(part.to_owned());
      }
   }
   ids
}

pub fn guild_allows(guild: Option<u64>, blacklist: &[String], whitelist: &[String]) -> bool {
   let Some(guild) = guild else {
      return whitelist.is_empty();
   };
   let id = guild.to_string();
   if blacklist.iter().any(|entry| entry == &id) {
      return false;
   }
   if !whitelist.is_empty() && !whitelist.iter().any(|entry| entry == &id) {
      return false;
   }
   true
}

#[cfg(test)]
mod tests {
   use super::{
      guild_allows,
      parse_ids,
   };

   #[test]
   fn parses_mixed_separators() {
      assert_eq!(parse_ids("1, 2\n3;4"), ["1", "2", "3", "4"]);
      assert_eq!(parse_ids(" 1 ,1, x, ,2 "), ["1", "2"]);
      assert!(parse_ids("").is_empty());
   }

   #[test]
   fn applies_black_and_white_lists() {
      let black = parse_ids("5");
      let white = parse_ids("7");
      assert!(!guild_allows(Some(5), &black, &[]));
      assert!(!guild_allows(Some(6), &[], &white));
      assert!(guild_allows(Some(7), &black, &white));
      assert!(guild_allows(None, &black, &[]));
      assert!(!guild_allows(None, &black, &white));
   }
}
