use std::cell::RefCell;

use exports::sunbird::plugin::messages_handler;
use sunbird::plugin::{
   messages::{
      SendHook,
      hook_send,
   },
   types::Place,
};

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "twitter",
      title = "X / Twitter",
      description = "Rewrite x.com and twitter.com links",
      default = true
   )]
   twitter:                 bool,
   #[setting(
      key = "twitterDomain",
      title = "X / Twitter mirror",
      description = "Preset replacement domain",
      default = TwitterMirror::Fixupx
   )]
   twitter_domain:          TwitterMirror,
   #[setting(
      key = "customTwitterDomain",
      title = "Custom X / Twitter domain",
      description = "Overrides preset when non-empty (e.g. goyimx.com)",
      default = ""
   )]
   custom_twitter_domain:   String,
   #[setting(
      key = "instagram",
      title = "Instagram",
      description = "Rewrite instagram.com links",
      default = true
   )]
   instagram:               bool,
   #[setting(
      key = "instagramDomain",
      title = "Instagram mirror",
      description = "Preset replacement domain",
      default = InstagramMirror::Kkinstagram
   )]
   instagram_domain:        InstagramMirror,
   #[setting(
      key = "customInstagramDomain",
      title = "Custom Instagram domain",
      description = "Overrides preset when non-empty",
      default = ""
   )]
   custom_instagram_domain: String,
   #[setting(
      key = "tiktok",
      title = "TikTok",
      description = "Rewrite tiktok.com links",
      default = true
   )]
   tiktok:                  bool,
   #[setting(
      key = "tiktokDomain",
      title = "TikTok mirror",
      description = "Preset replacement domain",
      default = TiktokMirror::Tnktok
   )]
   tiktok_domain:           TiktokMirror,
   #[setting(
      key = "customTiktokDomain",
      title = "Custom TikTok domain",
      description = "Overrides preset when non-empty",
      default = ""
   )]
   custom_tiktok_domain:    String,
   #[setting(
      key = "customRules",
      title = "Custom domain rewrites",
      description = "Comma-separated from=to pairs (e.g. reddit.com=rxddit.com, bsky.app=bskx.app)",
      default = ""
   )]
   custom_rules:            String,
}

#[derive(Clone, Copy, sunbird_sdk::Choice)]
enum TwitterMirror {
   #[choice(value = "fixupx.com", label = "fixupx.com")]
   Fixupx,
   #[choice(value = "goyimx.com", label = "goyimx.com")]
   Goyimx,
   #[choice(value = "fxtwitter.com", label = "fxtwitter.com")]
   Fxtwitter,
   #[choice(value = "vxtwitter.com", label = "vxtwitter.com")]
   VxTwitter,
   #[choice(value = "custom", label = "custom")]
   Custom,
}

#[derive(Clone, Copy, sunbird_sdk::Choice)]
enum InstagramMirror {
   #[choice(value = "kkinstagram.com", label = "kkinstagram.com")]
   Kkinstagram,
   #[choice(value = "kirkstagram.com", label = "kirkstagram.com")]
   Kirkstagram,
   #[choice(value = "eeinstagram.com", label = "eeinstagram.com")]
   Eeinstagram,
   #[choice(value = "vxinstagram.com", label = "vxinstagram.com")]
   Vxinstagram,
   #[choice(value = "instagramez.com", label = "instagramez.com")]
   Instagramez,
   #[choice(value = "custom", label = "custom")]
   Custom,
}

#[derive(Clone, Copy, sunbird_sdk::Choice)]
enum TiktokMirror {
   #[choice(value = "tnktok.com", label = "tnktok.com")]
   Tnktok,
   #[choice(value = "vxtiktok.com", label = "vxtiktok.com")]
   Vxtiktok,
   #[choice(value = "tfxktok.com", label = "tfxktok.com")]
   Tfxktok,
   #[choice(value = "custom", label = "custom")]
   Custom,
}

const TWITTER_FALLBACK: &str = "fixupx.com";
const INSTAGRAM_FALLBACK: &str = "kkinstagram.com";
const TIKTOK_FALLBACK: &str = "tnktok.com";

fn clean_host(value: &str) -> String {
   let trimmed = value.trim();
   let lower = trimmed.to_ascii_lowercase();
   let start = if lower.starts_with("https://") {
      8
   } else if lower.starts_with("http://") {
      7
   } else {
      0
   };
   let rest = &trimmed[start..];
   let cut = rest.find('/').unwrap_or(rest.len());
   rest[..cut].to_owned()
}

struct Host<'a>(&'a str);

impl Host<'_> {
   fn lower(&self) -> String {
      self.0.to_ascii_lowercase()
   }

   fn bare(&self) -> String {
      let lower = self.lower();
      lower
         .strip_prefix("www.")
         .or_else(|| lower.strip_prefix("m."))
         .or_else(|| lower.strip_prefix("mobile."))
         .unwrap_or(&lower)
         .to_owned()
   }

   fn strip_prefixes(&self, prefixes: &[&str]) -> Option<(String, String)> {
      let lower = self.lower();
      for prefix in prefixes {
         if let Some(rest) = lower.strip_prefix(prefix) {
            return Some((rest.to_owned(), (*prefix).to_owned()));
         }
      }
      None
   }

   fn twitter(&self) -> bool {
      let lower = self.lower();
      let bare = lower
         .strip_prefix("www.")
         .or_else(|| lower.strip_prefix("mobile."))
         .unwrap_or(&lower);
      matches!(bare, "twitter.com" | "x.com")
   }

   fn instagram(&self) -> bool {
      let lower = self.lower();
      let bare = lower
         .strip_prefix("www.")
         .or_else(|| lower.strip_prefix("m."))
         .unwrap_or(&lower);
      bare == "instagram.com"
   }

   fn tiktok_prefix(&self) -> Option<String> {
      self
         .strip_prefixes(&["www.", "m.", "vm.", "vt."])
         .filter(|(rest, _)| rest == "tiktok.com")
         .map(|(_, prefix)| prefix)
   }
}

fn pick_domain(custom: &str, preset: &str, fallback: &str) -> String {
   let cleaned = clean_host(custom);
   if !cleaned.is_empty() {
      return cleaned;
   }
   if preset == "custom" {
      fallback.to_owned()
   } else {
      preset.to_owned()
   }
}

struct Rules(Vec<(String, String)>);

impl Rules {
   fn parse(raw: &str) -> Self {
      let mut rules = Vec::new();
      for part in raw.split(',') {
         let Some((from, to)) = part.split_once('=') else {
            continue;
         };
         let from = clean_host(from).to_ascii_lowercase();
         let to = clean_host(to);
         if !from.is_empty() && !to.is_empty() {
            rules.push((from, to));
         }
      }
      Self(rules)
   }

   fn rewrite(&self, host: &Host) -> Option<String> {
      let lower = host.lower();
      let bare = host.bare();
      for (from, to) in &self.0 {
         if lower == *from || bare == *from {
            return Some(to.clone());
         }
      }
      None
   }
}

fn rewrite_host(host: &Host, options: &Options, rules: &Rules) -> Option<String> {
   if options.twitter && host.twitter() {
      return Some(pick_domain(
         &options.custom_twitter_domain,
         options.twitter_domain.as_str(),
         TWITTER_FALLBACK,
      ));
   }
   if options.instagram && host.instagram() {
      return Some(pick_domain(
         &options.custom_instagram_domain,
         options.instagram_domain.as_str(),
         INSTAGRAM_FALLBACK,
      ));
   }
   if options.tiktok
      && let Some(prefix) = host.tiktok_prefix()
   {
      let target = pick_domain(
         &options.custom_tiktok_domain,
         options.tiktok_domain.as_str(),
         TIKTOK_FALLBACK,
      );
      return Some(format!("{prefix}{target}"));
   }
   rules.rewrite(host)
}

fn fix_text(text: &str, options: &Options) -> Option<String> {
   let rules = Rules::parse(&options.custom_rules);
   let mut out = String::with_capacity(text.len());
   let mut rest = text;
   let mut changed = false;
   loop {
      let lower = rest.to_ascii_lowercase();
      let start = [lower.find("http://"), lower.find("https://")]
         .into_iter()
         .flatten()
         .min();
      let Some(start) = start else {
         out.push_str(rest);
         return if changed { Some(out) } else { None };
      };
      out.push_str(&rest[..start]);
      let bytes = rest.as_bytes();
      let mut at = start;
      while at < bytes.len() {
         let byte = bytes[at];
         if byte.is_ascii_whitespace() || matches!(byte, b'<' | b'>' | b'(' | b')') {
            break;
         }
         at += 1;
      }
      let url = &rest[start..at];
      let scheme_end = url.find("://").unwrap_or(0) + 3;
      let host_end = url[scheme_end..]
         .find(['/', '?', '#', ':'])
         .map(|offset| scheme_end + offset)
         .unwrap_or(url.len());
      let host = &url[scheme_end..host_end];
      let next = rewrite_host(&Host(host), options, &rules);
      let new_url = match next {
         Some(next) => url.replacen(host, &next, 1),
         None => url.to_owned(),
      };
      if new_url != url {
         changed = true;
      }
      out.push_str(&new_url);
      rest = &rest[at..];
   }
}

struct Hooks {
   _send: SendHook,
}

thread_local! {
   static HOOKS: RefCell<Option<Hooks>> = const { RefCell::new(None) };
}

struct FixEmbeds;

#[sunbird_sdk::plugin(settings: Options, grants: [messages, http], description: "Rewrites X/Twitter, Instagram, TikTok, and custom links for working embeds", version: "1.3.0", author: "cmdr-chara")]
impl Plugin for FixEmbeds {
   async fn init() -> Result<(), String> {
      HOOKS.set(Some(Hooks {
         _send: hook_send(0),
      }));
      Ok(())
   }

   fn send(_tag: u32, text: String, _place: Place) -> messages_handler::Verdict {
      if !text.to_ascii_lowercase().contains("http") {
         return messages_handler::Verdict::Keep;
      }
      let options = Options::load();
      match fix_text(&text, &options) {
         Some(fixed) => messages_handler::Verdict::Replace(fixed),
         None => messages_handler::Verdict::Keep,
      }
   }
}
