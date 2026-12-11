use std::{
   cell::RefCell,
   str::FromStr,
};

use exports::sunbird::plugin::messages_handler::Verdict;
use sunbird::plugin::{
   messages::{
      SendHook,
      hook_send,
   },
   regex::{
      Pattern,
      PatternFlags,
   },
   types::Place,
   ui::toast,
};

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "rules",
      title = "Rules",
      description = "One per line, find=>replace. A find of /pattern/flags is a regex.",
      default = "",
      multiline
   )]
   rules: String,
}

/// One `find=>replace` line. A literal find becomes an escaped global regex, so
/// `$&` works in both forms.
struct Rule {
   pattern: Pattern,
   replace: String,
}

impl FromStr for Rule {
   type Err = String;

   fn from_str(line: &str) -> Result<Self, Self::Err> {
      let at = line.rfind("=>").ok_or("missing '=>'")?;
      let find = line[..at].trim();
      let pattern = match find
         .strip_prefix('/')
         .and_then(|rest| rest.rsplit_once('/'))
         .filter(|(source, letters)| {
            !source.is_empty() && letters.chars().all(|letter| letter.is_ascii_lowercase())
         }) {
         Some((source, letters)) => Pattern::parse(source, flags(letters)?)?,
         None => Pattern::parse(&escape(find), PatternFlags::GLOBAL)?,
      };
      Ok(Self {
         pattern,
         replace: line[at + 2..].to_owned(),
      })
   }
}

fn flags(letters: &str) -> Result<PatternFlags, String> {
   letters
      .chars()
      .try_fold(PatternFlags::empty(), |flags, letter| {
         let flag = match letter {
            'g' => PatternFlags::GLOBAL,
            'i' => PatternFlags::IGNORE_CASE,
            'm' => PatternFlags::MULTILINE,
            's' => PatternFlags::DOT_ALL,
            'u' => PatternFlags::UNICODE,
            _ => return Err(format!("unsupported flag '{letter}'")),
         };
         Ok(flags | flag)
      })
}

fn escape(text: &str) -> String {
   let mut out = String::with_capacity(text.len());
   for letter in text.chars() {
      if "\\^$.*+?()[]{}|".contains(letter) {
         out.push('\\');
      }
      out.push(letter);
   }
   out
}

/// Every line with a `=>`, compiled. Broken rules stay out, and their count is
/// returned.
struct Rules(Vec<Rule>);

impl Rules {
   fn parse(text: &str) -> (Self, usize) {
      let mut broken = 0;
      let rules = text
         .lines()
         .filter(|line| line.contains("=>"))
         .filter_map(|line| line.parse().inspect_err(|_| broken += 1).ok())
         .collect();
      (Self(rules), broken)
   }

   fn apply(&self, text: &str) -> Option<String> {
      let out = self.0.iter().fold(text.to_owned(), |out, rule| {
         rule.pattern.replace(&out, &rule.replace)
      });
      (out != text).then_some(out)
   }
}

struct State {
   rules: Rules,
   _send: SendHook,
}

thread_local! {
   static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

struct TextReplace;

#[sunbird_sdk::plugin(
   settings: Options,
   grants: [messages],
   description: "Rewrites your outgoing messages by find and replace rules",
   version: "0.3.0",
   author: "amaanq",
)]
impl Plugin for TextReplace {
   async fn init() -> Result<(), String> {
      let (rules, _) = Rules::parse(&Options::load().rules);
      STATE.set(Some(State {
         rules,
         _send: hook_send(0),
      }));
      Ok(())
   }

   fn send(_tag: u32, text: String, _place: Place) -> Verdict {
      STATE
         .with_borrow(|state| state.as_ref()?.rules.apply(&text))
         .map_or(Verdict::Keep, Verdict::Replace)
   }

   async fn setting_changed(_key: OptionsKey, options: Options) {
      let (rules, broken) = Rules::parse(&options.rules);
      STATE.with_borrow_mut(|state| {
         if let Some(state) = state {
            state.rules = rules;
         }
      });
      if broken > 0 {
         toast(&format!("{broken} rule(s) have an invalid regex"));
      }
   }
}
