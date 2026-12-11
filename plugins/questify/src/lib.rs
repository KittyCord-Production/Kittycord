use std::cell::RefCell;

use sunbird::plugin::{
   discord::{
      Endpoint,
      Interceptor,
      Method,
      Pattern,
      Request,
      Response,
      Route,
   },
   discord_write::intercept_responses,
   entities::Body,
   host::current_user,
   json::Value,
   storage,
   ui::notify,
};

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Choice)]
enum Hide {
   #[choice(value = "none", label = "None")]
   None,
   #[choice(value = "claimed", label = "Claimed quests")]
   Claimed,
   #[choice(value = "all", label = "All quests")]
   All,
}

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "notify",
      title = "Notify",
      description = "When a new quest shows up and when one is ready to claim",
      default = true
   )]
   notify: bool,
   #[setting(
      key = "hide",
      title = "Hide",
      description = "Quests to leave off the quests page",
      default = Hide::None
   )]
   hide:   Hide,
}

/// Quest ids already announced as new, and as ready to claim.
#[derive(Default, sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
struct Known {
   seen:  Vec<String>,
   ready: Vec<String>,
}

thread_local! {
   static HOOK: RefCell<Option<Interceptor>> = const { RefCell::new(None) };
}

fn field(value: &Value, path: &[&str]) -> Option<Value> {
   let (first, rest) = path.split_first()?;
   let next = value.get(first)?;
   if rest.is_empty() {
      Some(next)
   } else {
      field(&next, rest)
   }
}

fn text(value: &Value, path: &[&str]) -> Option<String> {
   field(value, path)?.text().filter(|text| !text.is_empty())
}

fn rewards(quest: &Value) -> String {
   let rewards = field(quest, &["config", "rewards_config", "rewards"])
      .map(|rewards| rewards.items())
      .unwrap_or_default();
   let names = rewards
      .iter()
      .filter_map(|reward| text(reward, &["messages", "name"]))
      .collect::<Vec<_>>();
   names.join(", ")
}

/// One banner for the whole response, since a phone shows only the newest
/// banner and two lines of its body.
fn banner(new: &[(String, String)], ready: &[(String, String)]) {
   let title = match (new.len(), ready.len()) {
      (0, 0) => return,
      (1, 0) => "New quest".to_owned(),
      (count, 0) => format!("{count} new quests"),
      (0, 1) => "Quest ready to claim".to_owned(),
      (0, count) => format!("{count} quests ready to claim"),
      (fresh, done) => format!("{fresh} new, {done} ready to claim"),
   };
   let all = new.iter().chain(ready).collect::<Vec<_>>();
   let body = match all.as_slice() {
      [(name, reward)] => format!("{name}: {reward}"),
      many => {
         let names = many
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>();
         names.join(", ")
      },
   };
   notify(&title, Some(&body), false);
}

fn announce(quests: &[Value], me: u64) {
   // An empty list would forget every quest and announce them all next time.
   if quests.is_empty() {
      return;
   }
   let key = format!("known:{me}");
   let stored = storage::get(&key).and_then(|json| Known::parse(&json));
   let first = stored.is_none();
   let known = stored.unwrap_or_default();
   let mut current = Known::default();
   let mut new = Vec::new();
   let mut ready = Vec::new();
   for quest in quests {
      let Some(id) = text(quest, &["id"]) else {
         continue;
      };
      let unseen = !known.seen.contains(&id);
      let completed = text(quest, &["user_status", "completed_at"]).is_some();
      let finished = completed && !known.ready.contains(&id);
      current.seen.push(id.clone());
      if completed {
         current.ready.push(id.clone());
      }
      if text(quest, &["user_status", "claimed_at"]).is_some() || !(unseen || finished) {
         continue;
      }
      let name = text(quest, &["config", "messages", "quest_name"]).unwrap_or(id);
      let entry = (name, rewards(quest));
      if finished {
         ready.push(entry);
      } else {
         new.push(entry);
      }
   }
   let _ = storage::set(&key, &current.to_json());
   if first || !Options::load().notify {
      return;
   }
   banner(&new, &ready);
}

struct Questify;

#[sunbird_sdk::plugin(
   settings: Options,
   grants: [discord_write],
   description: "Notifies you of new and finished quests, and hides the ones you don't want",
   version: "0.1.0",
   author: "Glitxh, Etorix",
)]
impl Plugin for Questify {
   async fn init() -> Result<(), String> {
      let hook = intercept_responses(0, &Route {
         method:   Some(Method::Get),
         endpoint: Endpoint::Path(Pattern {
            prefix: "/quests/@me".to_owned(),
            suffix: Some("/@me".to_owned()),
         }),
      });
      HOOK.set(Some(hook));
      Ok(())
   }

   async fn discord_rewrite_response(
      _tag: u32,
      _request: Request,
      status: u16,
      body: &Body,
   ) -> Option<Response> {
      if !(200..300).contains(&status) {
         return None;
      }
      let json = body.json()?;
      let quests = json.get("quests")?.items();
      if let Some(me) = current_user() {
         announce(&quests, me);
      }
      let kept = match Options::load().hide {
         Hide::None => return None,
         Hide::Claimed => {
            quests
               .iter()
               .filter(|quest| text(quest, &["user_status", "claimed_at"]).is_none())
               .map(Value::to_text)
               .collect::<Vec<_>>()
         },
         Hide::All => Vec::new(),
      };
      json.set("quests", &format!("[{}]", kept.join(",")));
      None
   }
}
