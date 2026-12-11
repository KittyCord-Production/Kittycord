pub const LONGEST_NAME: usize = 32;
pub const LONGEST_DESCRIPTION: usize = 100;
pub const MOST_ARGUMENTS: usize = 25;
pub const TEXT_ARGUMENT: &str = "text";

pub struct Context<'a> {
   pub values:  &'a [(String, String)],
   pub me:      Option<u64>,
   pub channel: Option<u64>,
   pub now_ms:  u64,
   pub offset:  i64,
   pub count:   u64,
   pub seed:    u64,
}

struct Random(u64);

impl Random {
   const fn next(&mut self) -> u64 {
      self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
      let mut mixed = self.0;
      mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
      mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
      mixed ^ (mixed >> 31)
   }

   fn below(&mut self, count: usize) -> usize {
      let count = u64::try_from(count).unwrap_or(1).max(1);
      usize::try_from(self.next() % count).unwrap_or(0)
   }
}

pub fn clean_name(name: &str) -> Result<String, String> {
   let name = name.trim().trim_start_matches('/').to_lowercase();
   if name.is_empty() {
      return Err("Type a name first.".to_owned());
   }
   if name.chars().count() > LONGEST_NAME {
      return Err(format!("Names fit in {LONGEST_NAME} characters."));
   }
   if !name
      .chars()
      .all(|char| char.is_ascii_alphanumeric() || matches!(char, '_' | '-'))
   {
      return Err("Use letters, digits, _ and - only.".to_owned());
   }
   Ok(name)
}

pub fn parse_arguments(text: &str) -> Result<Vec<String>, String> {
   let mut names: Vec<String> = Vec::new();
   for raw in text
      .split([',', ' ', '\n'])
      .filter(|raw| !raw.trim().is_empty())
   {
      let name = clean_name(raw).map_err(|reason| format!("Argument {}: {reason}", raw.trim()))?;
      if names.contains(&name) {
         return Err(format!("{name} is listed twice."));
      }
      names.push(name);
   }
   if names.len() > MOST_ARGUMENTS {
      return Err(format!(
         "A command takes at most {MOST_ARGUMENTS} arguments."
      ));
   }
   Ok(names)
}

pub fn split_steps(text: &str) -> Vec<String> {
   let mut steps = Vec::new();
   let mut current: Vec<&str> = Vec::new();
   for line in text.split('\n') {
      if line.trim() == "---" {
         steps.push(current.join("\n"));
         current.clear();
      } else {
         current.push(line);
      }
   }
   steps.push(current.join("\n"));
   steps
      .into_iter()
      .map(|step| step.trim().to_owned())
      .filter(|step| !step.is_empty())
      .collect()
}

fn token(inner: &str) -> Option<(&str, Option<&str>)> {
   let end = inner
      .find(|char: char| !(char.is_ascii_alphanumeric() || matches!(char, '_' | '.')))
      .unwrap_or(inner.len());
   if end == 0 {
      return None;
   }
   let (key, rest) = inner.split_at(end);
   match rest.chars().next() {
      None => Some((key, None)),
      Some('|' | ':') => Some((key, Some(&rest[1..]))),
      _ => None,
   }
}

fn scan(template: &str, mut resolve: impl FnMut(&str, Option<&str>) -> Option<String>) -> String {
   let mut out = String::with_capacity(template.len());
   let mut rest = template;
   while let Some(start) = rest.find('{') {
      out.push_str(&rest[..start]);
      let after = &rest[start + 1..];
      let found = after
         .find(['{', '}'])
         .filter(|&at| after[at..].starts_with('}'))
         .and_then(|at| Some((at, token(&after[..at])?)));
      match found {
         Some((at, (key, param))) => {
            match resolve(&key.to_ascii_lowercase(), param) {
               Some(value) => out.push_str(&value),
               None => out.push_str(&rest[start..=start + at + 1]),
            }
            rest = &after[at + 1..];
         },
         None => {
            out.push('{');
            rest = after;
         },
      }
   }
   out.push_str(rest);
   out
}

fn keys(template: &str) -> Vec<(String, bool)> {
   let mut found = Vec::new();
   scan(template, |key, param| {
      found.push((key.to_owned(), param.is_some()));
      None
   });
   found
}

fn positional(key: &str) -> Option<usize> {
   (key.len() == 1)
      .then(|| key.parse::<usize>().ok())
      .flatten()
      .filter(|index| (1..=9).contains(index))
}

pub fn uses_text(template: &str) -> bool {
   keys(template).iter().any(|(key, _)| {
      matches!(key.as_str(), "args" | "mentions" | TEXT_ARGUMENT) || positional(key).is_some()
   })
}

pub fn parameters(arguments: &[String], template: &str) -> Vec<(String, bool)> {
   if arguments.is_empty() {
      return if uses_text(template) {
         vec![(TEXT_ARGUMENT.to_owned(), false)]
      } else {
         Vec::new()
      };
   }
   let found = keys(template);
   let mut out: Vec<(String, bool)> = arguments
      .iter()
      .map(|name| {
         let optional = found.iter().any(|(key, fallback)| key == name && *fallback);
         (name.clone(), !optional)
      })
      .collect();
   out.sort_by_key(|(_, required)| !required);
   out
}

fn mentions(text: &str) -> String {
   text
      .split(|char: char| !char.is_ascii_digit())
      .filter(|run| (17..=20).contains(&run.len()))
      .map(|id| format!("<@{id}>"))
      .collect::<Vec<_>>()
      .join(" ")
}

fn roll(spec: &str, random: &mut Random) -> String {
   let spec = spec.trim().to_ascii_lowercase();
   let Some((count, sides)) = spec.split_once('d') else {
      return String::new();
   };
   let digits = |text: &str| text.chars().all(|char| char.is_ascii_digit());
   if !digits(count) || sides.is_empty() || !digits(sides) {
      return String::new();
   }
   let count = count.parse::<u64>().unwrap_or(1).clamp(1, 20);
   let sides = sides.parse::<u64>().unwrap_or(1_000).clamp(2, 1_000);
   let total: u64 = (0..count).map(|_| random.next() % sides + 1).sum();
   total.to_string()
}

pub fn civil(days: i64) -> (i64, i64, i64) {
   let z = days + 719_468;
   let era = z.div_euclid(146_097);
   let day_of_era = z.rem_euclid(146_097);
   let year_of_era =
      (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
   let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
   let shifted = (5 * day_of_year + 2) / 153;
   let day = day_of_year - (153 * shifted + 2) / 5 + 1;
   let month = if shifted < 10 {
      shifted + 3
   } else {
      shifted - 9
   };
   (year_of_era + era * 400 + i64::from(month <= 2), month, day)
}

const WEEKDAYS: [&str; 7] = [
   "Sunday",
   "Monday",
   "Tuesday",
   "Wednesday",
   "Thursday",
   "Friday",
   "Saturday",
];

fn clock(key: &str, context: &Context) -> String {
   let seconds = i64::try_from(context.now_ms / 1000).unwrap_or(0) + context.offset;
   let days = seconds.div_euclid(86_400);
   let of_day = seconds.rem_euclid(86_400);
   match key {
      "date" => {
         let (year, month, day) = civil(days);
         format!("{year}-{month:02}-{day:02}")
      },
      "time" => format!("{:02}:{:02}", of_day / 3600, of_day % 3600 / 60),
      _ => {
         let index = usize::try_from((days + 4).rem_euclid(7)).unwrap_or(0);
         WEEKDAYS[index].to_owned()
      },
   }
}

pub fn expand(template: &str, context: &Context) -> String {
   let template = template.replace("\\n", "\n");
   let text = context
      .values
      .iter()
      .map(|(_, value)| value.trim())
      .filter(|value| !value.is_empty())
      .collect::<Vec<_>>()
      .join(" ");
   let mut random = Random(context.seed);
   scan(&template, |key, param| {
      if let Some((_, value)) = context.values.iter().find(|(name, _)| name == key) {
         let value = value.trim();
         return Some(if value.is_empty() {
            param.unwrap_or_default().to_owned()
         } else {
            value.to_owned()
         });
      }
      if let Some(index) = positional(key) {
         return Some(
            text
               .split_whitespace()
               .nth(index - 1)
               .or(param)
               .unwrap_or_default()
               .to_owned(),
         );
      }
      Some(match key {
         "args" => text.clone(),
         "mentions" => mentions(&text),
         "me" => context.me.map(|id| format!("<@{id}>")).unwrap_or_default(),
         "channel" => {
            context
               .channel
               .map(|id| format!("<#{id}>"))
               .unwrap_or_default()
         },
         "date" | "time" | "weekday" => clock(key, context),
         "count" => context.count.to_string(),
         "random" => {
            let options: Vec<&str> = param
               .unwrap_or_default()
               .split('|')
               .filter(|option| !option.is_empty())
               .collect();
            if options.is_empty() {
               String::new()
            } else {
               options[random.below(options.len())].to_owned()
            }
         },
         "roll" => roll(param.unwrap_or_default(), &mut random),
         "server" | "clipboard" | "reply.author" | "reply.text" => String::new(),
         _ => return None,
      })
   })
   .trim()
   .to_owned()
}

#[cfg(test)]
mod tests {
   use super::*;

   fn context(values: &[(String, String)]) -> Context<'_> {
      Context {
         values,
         me: Some(1),
         channel: Some(2),
         now_ms: 1_765_454_400_000,
         offset: 3600,
         count: 4,
         seed: 7,
      }
   }

   fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
      items
         .iter()
         .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
         .collect()
   }

   #[test]
   fn cleans_names() {
      assert_eq!(clean_name(" /Hello "), Ok("hello".to_owned()));
      assert_eq!(clean_name("a_b-1"), Ok("a_b-1".to_owned()));
      assert!(clean_name("").is_err());
      assert!(clean_name("two words").is_err());
      assert!(clean_name(&"a".repeat(33)).is_err());
   }

   #[test]
   fn parses_arguments() {
      assert_eq!(
         parse_arguments("target, Reason"),
         Ok(vec!["target".to_owned(), "reason".to_owned()])
      );
      assert_eq!(parse_arguments("  "), Ok(Vec::new()));
      assert!(parse_arguments("a, a").is_err());
      assert!(parse_arguments("a, b!").is_err());
   }

   #[test]
   fn splits_steps() {
      assert_eq!(split_steps("one\n---\ntwo\n  ---  \n\n---\nthree"), [
         "one", "two", "three"
      ]);
      assert!(split_steps(" \n---\n").is_empty());
      assert_eq!(split_steps("a --- b"), ["a --- b"]);
   }

   #[test]
   fn expands_named_arguments() {
      let values = pairs(&[("target", "Max"), ("reason", "")]);
      assert_eq!(
         expand(
            "Hi {target}, {reason|no reason} {Target}",
            &context(&values)
         ),
         "Hi Max, no reason Max"
      );
   }

   #[test]
   fn expands_text_and_positions() {
      let values = pairs(&[("text", "  one two  ")]);
      let context = context(&values);
      assert_eq!(
         expand("{args}|{1}|{2}|{3|none}", &context),
         "one two|one|two|none"
      );
      assert_eq!(expand("{text}", &context), "one two");
   }

   #[test]
   fn expands_mentions_and_places() {
      let values = pairs(&[("text", "hey 123456789012345678 and 1 x98765432109876543210")]);
      assert_eq!(
         expand("{mentions} {me} {channel}", &context(&values)),
         "<@123456789012345678> <@98765432109876543210> <@1> <#2>"
      );
   }

   #[test]
   fn expands_dates() {
      let context = context(&[]);
      assert_eq!(
         expand("{date} {time} {weekday}", &context),
         "2025-12-11 13:00 Thursday"
      );
      assert_eq!(expand("{count}", &context), "4");
   }

   #[test]
   fn keeps_unknown_and_broken_tokens() {
      let context = context(&[]);
      assert_eq!(
         expand("{nope} {a b} {open { x}", &context),
         "{nope} {a b} {open { x}"
      );
      assert_eq!(expand("{server}{clipboard}{reply.text}", &context), "");
      assert_eq!(expand("a\\nb", &context), "a\nb");
   }

   #[test]
   fn picks_and_rolls() {
      for seed in 0..50 {
         let seeded = Context {
            seed,
            ..context(&[])
         };
         let picked = expand("{random:a|b|c}", &seeded);
         assert!(["a", "b", "c"].contains(&picked.as_str()));
         let rolled: u64 = expand("{roll:2d6}", &seeded).parse().unwrap();
         assert!((2..=12).contains(&rolled));
      }
      let plain = context(&[]);
      assert_eq!(expand("{roll:x}{random}", &plain), "");
      assert!(["1", "2"].contains(&expand("{roll:d1}", &plain).as_str()));
   }

   #[test]
   fn declares_parameters() {
      assert!(parameters(&[], "Hello").is_empty());
      assert_eq!(parameters(&[], "Hi {1}"), [("text".to_owned(), false)]);
      let names = ["a".to_owned(), "b".to_owned(), "c".to_owned()];
      assert_eq!(parameters(&names, "{a|x} {b} {c}"), [
         ("b".to_owned(), true),
         ("c".to_owned(), true),
         ("a".to_owned(), false),
      ]);
   }

   #[test]
   fn reads_dates() {
      assert_eq!(civil(0), (1970, 1, 1));
      assert_eq!(civil(20_089), (2025, 1, 1));
      assert_eq!(civil(-1), (1969, 12, 31));
   }
}
