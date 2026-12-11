use std::cell::RefCell;

use exports::sunbird::plugin::messages_handler::Verdict;
use sunbird::plugin::{
   messages::{
      SendHook,
      hook_send,
   },
   types::Place,
};

const LIMIT: usize = 2000;

thread_local! {
   static SEND: RefCell<Option<SendHook>> = const { RefCell::new(None) };
}

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "text",
      title = "Signature",
      description = "Added to the end of every message you send. Leave empty to turn it off.",
      default = ""
   )]
   text:       String,
   #[setting(
      key = "blankLine",
      title = "Add a blank line before it",
      description = "Puts an empty line between your message and the signature.",
      default = false
   )]
   blank_line: bool,
}

fn signed(text: &str, signature: &str, blank_line: bool) -> Option<String> {
   let signature = signature.trim();
   if signature.is_empty()
      || text.trim().is_empty()
      || text.starts_with('/')
      || text.ends_with(signature)
   {
      return None;
   }
   let gap = if blank_line { "\n\n" } else { "\n" };
   let length = text.chars().count() + gap.len() + signature.chars().count();
   (length <= LIMIT).then(|| format!("{text}{gap}{signature}"))
}

struct Signature;

#[sunbird_sdk::plugin(
   platform: "desktop",
   settings: Options,
   grants: [messages],
   description: "Adds your signature line to the end of every message you send",
   version: "0.1.0",
   author: "Kittycord",
)]
impl Plugin for Signature {
   async fn init() -> Result<(), String> {
      SEND.set(Some(hook_send(0)));
      Ok(())
   }

   fn send(_tag: u32, text: String, _place: Place) -> Verdict {
      let options = Options::load();
      signed(&text, &options.text, options.blank_line).map_or(Verdict::Keep, Verdict::Replace)
   }
}

#[cfg(test)]
mod tests {
   use super::signed;

   #[test]
   fn appends_on_a_new_line() {
      assert_eq!(signed("hi", "-- me", false).as_deref(), Some("hi\n-- me"));
   }

   #[test]
   fn appends_after_a_blank_line() {
      assert_eq!(signed("hi", "-- me", true).as_deref(), Some("hi\n\n-- me"));
   }

   #[test]
   fn skips_empty_commands_and_signed() {
      assert_eq!(signed("hi", "", false), None);
      assert_eq!(signed("  ", "-- me", false), None);
      assert_eq!(signed("/shrug", "-- me", false), None);
      assert_eq!(signed("hi\n-- me", "-- me", false), None);
   }

   #[test]
   fn skips_when_too_long() {
      assert_eq!(signed(&"a".repeat(1995), "-- me", false), None);
      assert!(signed(&"a".repeat(1994), "-- me", false).is_some());
   }
}
