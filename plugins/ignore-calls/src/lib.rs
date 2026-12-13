use std::{
   cell::{
      Cell,
      RefCell,
   },
   collections::{
      HashMap,
      HashSet,
   },
};

use exports::sunbird::plugin::{
   commands_handler::Outcome,
   rewrite_handler::Verdict,
};
use sunbird::plugin::{
   commands::{
      Command,
      register,
   },
   gateway::{
      Filter,
      GatewayError,
      Payload,
      Subscription,
   },
   host::{
      current_user,
      defer,
   },
   json::{
      Kind,
      Value,
   },
   log::{
      Level,
      write,
   },
   rewrite::{
      intercept,
      set_raw_json,
   },
   storage,
   types::Place,
   ui::{
      Action,
      Choice,
      MenuAction,
      MenuTarget,
      UiError,
      add_menu_action,
      toast,
   },
};
use sunbird_sdk::Event;

/// The SDK names no `CALL_UPDATE`, which carries the rings Discord sends again
/// into a call already going.
const CALL_UPDATE: &str = "CALL_UPDATE";
const IGNORED: &str = "ignored";
/// Where an `ignored` value this version can't read is moved, so the next
/// toggle doesn't overwrite it.
const UNREADABLE: &str = "ignored.unreadable";
/// Added to a reply when the change couldn't be saved.
const UNSAVED: &str = " (couldn't save it, so it lasts until Discord restarts)";

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "all",
      title = "Ignore every call",
      description = "Never ring for any incoming call. Calls still show in their DM, where you \
                     can join them",
      default = false
   )]
   all:    bool,
   #[setting(
      key = "ids",
      title = "Also ignore these IDs",
      description = "User or channel IDs, separated by commas or spaces. /ignorecalls in a DM, or \
                     Ignore Calls on a person's menu on Desktop, keeps its own list",
      default = ""
   )]
   ids:    String,
   #[setting(
      key = "notice",
      title = "Show a notice",
      description = "Show a toast when a call is silenced, so it isn't missed entirely",
      default = true
   )]
   notice: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   CallCreate,
   CallUpdate,
   CallDelete,
   Voice,
   Command,
   Ignore,
   Unignore,
   Notice,
}

#[derive(sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
struct Saved {
   ids: Vec<String>,
}

/// What the plugin holds. Dropping it takes the hooks, command and rows down.
struct Held {
   _hooks:   Vec<Subscription>,
   _command: Option<Command>,
   _rows:    Vec<Action>,
}

#[derive(Default)]
struct State {
   /// Users and channels added from `/ignorecalls` or the menu.
   ignored: Vec<u64>,
   /// Who else is in each ongoing call, from `CALL_CREATE` and later voice
   /// state updates, since `CALL_UPDATE` carries no voice states.
   callers: HashMap<u64, Vec<u64>>,
   /// Calls already announced, so each repeated ring doesn't toast again.
   noticed: HashSet<u64>,
}

thread_local! {
   static STATE: RefCell<State> = RefCell::new(State::default());
   static HELD: RefCell<Option<Held>> = const { RefCell::new(None) };
   /// Set when an unreadable saved list couldn't be copied aside, so edits
   /// stay in memory rather than overwrite the only copy.
   static FROZEN: Cell<bool> = const { Cell::new(false) };
}

/// The IDs and mentions in `text`, separated by commas or spaces. Anything
/// else is skipped, so a pasted message link doesn't add its guild, channel and
/// message IDs.
fn typed_ids(text: &str) -> Vec<u64> {
   text
      .split(|c: char| c == ',' || c.is_whitespace())
      .filter_map(|word| {
         let id = word
            .strip_prefix("<@!")
            .or_else(|| word.strip_prefix("<@"))
            .or_else(|| word.strip_prefix("<#"))
            .and_then(|mention| mention.strip_suffix('>'))
            .unwrap_or(word);
         if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return None;
         }
         id.parse().ok()
      })
      .collect()
}

fn load() -> Vec<u64> {
   let Some(text) = storage::get(IGNORED) else {
      return Vec::new();
   };
   if let Some(saved) = Saved::parse(&text) {
      return saved.ids.iter().filter_map(|id| id.parse().ok()).collect();
   }
   match storage::set(UNREADABLE, &text) {
      Ok(()) => {
         write(
            Level::Warn,
            &format!("ignore-calls: unreadable {IGNORED}, kept as {UNREADABLE}"),
         )
      },
      Err(err) => {
         write(
            Level::Warn,
            &format!(
               "ignore-calls: unreadable {IGNORED}, not kept ({}), so edits aren't saved",
               err.name()
            ),
         );
         FROZEN.set(true);
      },
   }
   Vec::new()
}

/// False when the list couldn't be saved, so the change lasts until restart.
fn save(ignored: &[u64]) -> bool {
   if FROZEN.get() {
      return false;
   }
   let saved = Saved {
      ids: ignored.iter().map(u64::to_string).collect(),
   };
   storage::set(IGNORED, &saved.to_json())
      .map_err(|err| {
         write(
            Level::Warn,
            &format!("ignore-calls: saving: {}", err.name()),
         )
      })
      .is_ok()
}

fn unsaved(saved: bool) -> &'static str {
   if saved { "" } else { UNSAVED }
}

fn ignored(id: u64) -> bool {
   STATE.with_borrow(|state| state.ignored.contains(&id))
}

/// Puts `id` on the saved list or takes it off, false when the list couldn't
/// be saved. Repeating it changes nothing more.
fn set_ignored(id: u64, on: bool) -> bool {
   STATE.with_borrow_mut(|state| {
      let at = state.ignored.iter().position(|&known| known == id);
      match (on, at) {
         (true, None) => state.ignored.push(id),
         (false, Some(at)) => {
            state.ignored.remove(at);
         },
         _ => return true,
      }
      save(&state.ignored)
   })
}

/// What else still silences calls once the saved list no longer does.
fn still_silenced() -> &'static str {
   if Options::load().all {
      ". Ignore every call is still on"
   } else {
      ""
   }
}

/// Follows people into and out of the calls `callers` knows, so a ring from
/// someone who joined after `CALL_CREATE` is still matched.
fn track(json: &Value, me: u64) {
   if json.kind() == Kind::Array {
      for item in json.items() {
         track(&item, me);
      }
      return;
   }
   let Some(user) = json.get("user_id").and_then(|id| id.unsigned()) else {
      return;
   };
   if user == me {
      return;
   }
   let channel = json.get("channel_id").and_then(|id| id.unsigned());
   STATE.with_borrow_mut(|state| {
      for (&call, users) in &mut state.callers {
         if Some(call) == channel {
            if !users.contains(&user) {
               users.push(user);
            }
         } else {
            users.retain(|&known| known != user);
         }
      }
   });
}

fn ids(value: Option<Value>) -> Vec<u64> {
   value.map_or_else(Vec::new, |list| {
      list.items().iter().filter_map(Value::unsigned).collect()
   })
}

/// Takes `me` out of the call's `ringing`, which is what makes Discord ring
/// and open its incoming call screen. The call itself stays, so it can still be
/// joined from its DM.
fn unring(payload: &Payload, json: &Value, me: u64, ringing: &[u64]) -> Result<(), String> {
   let kept = ringing
      .iter()
      .filter(|&&id| id != me)
      .map(|id| format!("\"{id}\""))
      .collect::<Vec<_>>()
      .join(",");
   let copy = Value::parse(&json.to_text()).ok_or("unreadable payload")?;
   if !copy.set("ringing", &format!("[{kept}]")) {
      return Err("payload is no object".to_owned());
   }
   set_raw_json(payload, &copy.to_text()).map_err(|err| err.name().to_owned())
}

fn subscribe(hooks: &mut Vec<Subscription>, tag: Hook, event: &str) -> Result<(), String> {
   let all = Filter {
      channel: None,
      guild:   None,
      author:  None,
   };
   match intercept(tag.into(), event, all) {
      Ok(hook) => {
         hooks.push(hook);
         Ok(())
      },
      Err(GatewayError::NotInThisBuild) if event == CALL_UPDATE => {
         write(
            Level::Warn,
            "ignore-calls: no CALL_UPDATE in this build, rings into ongoing calls stay",
         );
         Ok(())
      },
      Err(GatewayError::NotInThisBuild) if tag == Hook::Voice => {
         write(
            Level::Warn,
            &format!(
               "ignore-calls: no {event} in this build, people joining a call later aren't matched"
            ),
         );
         Ok(())
      },
      Err(err) => Err(format!("{event}: {}", err.name())),
   }
}

fn row(tag: Hook, label: &str) -> Option<Action> {
   let action = MenuAction {
      row:         Choice {
         label:  label.to_owned(),
         icon:   None,
         danger: false,
      },
      priority:    0,
      conditional: true,
      children:    Vec::new(),
   };
   match add_menu_action(tag.into(), MenuTarget::User, &action) {
      Ok(row) => Some(row),
      // Phones have no person menu, so they use the command alone.
      Err(UiError::NotOnThisPlatform) => None,
      Err(err) => {
         write(
            Level::Warn,
            &format!("ignore-calls: no {label} row: {}", err.name()),
         );
         None
      },
   }
}

struct IgnoreCalls;

#[sunbird_sdk::plugin(
   tags: Hook,
   settings: Options,
   grants: [rewrite],
   description: "Silences incoming calls from people or DMs you pick, or every call",
   version: "0.1.0",
   author: "Prarambha369, TheArmagan, thororen",
)]
impl Plugin for IgnoreCalls {
   async fn init() -> Result<(), String> {
      STATE.with_borrow_mut(|state| state.ignored = load());
      let mut hooks = Vec::new();
      subscribe(&mut hooks, Hook::CallCreate, Event::CallCreate.name())?;
      subscribe(&mut hooks, Hook::CallUpdate, CALL_UPDATE)?;
      subscribe(&mut hooks, Hook::CallDelete, Event::CallDelete.name())?;
      subscribe(&mut hooks, Hook::Voice, Event::VoiceStateUpdate.name())?;
      subscribe(&mut hooks, Hook::Voice, Event::VoiceStateUpdateBatch.name())?;
      let command = register(
         Hook::Command.into(),
         "ignorecalls",
         "Ignore calls in this DM, or stop. Add list or clear to see or empty the list",
         None,
      )
      .map_err(|err| {
         write(
            Level::Warn,
            &format!("ignore-calls: no command: {}", err.name()),
         )
      })
      .ok();
      let rows = [
         row(Hook::Ignore, "Ignore Calls"),
         row(Hook::Unignore, "Stop Ignoring Calls"),
      ]
      .into_iter()
      .flatten()
      .collect();
      HELD.set(Some(Held {
         _hooks:   hooks,
         _command: command,
         _rows:    rows,
      }));
      Ok(())
   }

   fn rewrite(tag: Hook, payload: &Payload) -> Verdict {
      let json = payload.json();
      if tag == Hook::Voice {
         if let Some(me) = current_user()
            && STATE.with_borrow(|state| !state.callers.is_empty())
         {
            track(&json, me);
         }
         return Verdict::Keep;
      }
      let Some(channel) = payload
         .channel()
         .or_else(|| json.get("channel_id").and_then(|id| id.unsigned()))
      else {
         return Verdict::Keep;
      };
      if tag == Hook::CallDelete {
         STATE.with_borrow_mut(|state| {
            state.callers.remove(&channel);
            state.noticed.remove(&channel);
         });
         return Verdict::Keep;
      }
      let Some(me) = current_user() else {
         return Verdict::Keep;
      };
      if let Some(states) = json.get("voice_states") {
         let users = states
            .items()
            .iter()
            .filter_map(|state| state.get("user_id").and_then(|id| id.unsigned()))
            .filter(|&id| id != me)
            .collect::<Vec<_>>();
         STATE.with_borrow_mut(|state| state.callers.insert(channel, users));
      }
      let ringing = ids(json.get("ringing"));
      if !ringing.contains(&me) {
         return Verdict::Keep;
      }
      let options = Options::load();
      let typed = typed_ids(&options.ids);
      let listed = |id: u64| ignored(id) || typed.contains(&id);
      let silence = options.all
         || listed(channel)
         || STATE.with_borrow(|state| {
            state
               .callers
               .get(&channel)
               .is_some_and(|users| users.iter().any(|&id| listed(id)))
         });
      if !silence {
         return Verdict::Keep;
      }
      if let Err(err) = unring(payload, &json, me, &ringing) {
         write(Level::Warn, &format!("ignore-calls: {err}"));
         return Verdict::Keep;
      }
      if options.notice && STATE.with_borrow_mut(|state| state.noticed.insert(channel)) {
         defer(Hook::Notice.into(), channel);
      }
      Verdict::Keep
   }

   async fn deferred(tag: Hook, _id: u64) {
      if tag == Hook::Notice {
         toast("Silenced an incoming call");
      }
   }

   async fn command(_tag: Hook, args: String, place: Place) -> Outcome {
      match args.trim() {
         "list" => {
            let listed = STATE
               .with_borrow(|state| state.ignored.iter().map(u64::to_string).collect::<Vec<_>>());
            if listed.is_empty() {
               Outcome::Reply("No calls are ignored from here yet".to_owned())
            } else {
               Outcome::Reply(format!("Ignoring calls from {}", listed.join(", ")))
            }
         },
         "clear" => {
            let saved = STATE.with_borrow_mut(|state| {
               state.ignored.clear();
               save(&state.ignored)
            });
            Outcome::Reply(format!(
               "Cleared the ignore list{}{}",
               unsaved(saved),
               still_silenced()
            ))
         },
         "" => {
            match (place.guild, place.channel) {
               (None, Some(channel)) => {
                  let now = !ignored(channel);
                  let saved = set_ignored(channel, now);
                  let reply = if now {
                     "Added this DM to the ignore list, so its calls won't ring"
                  } else {
                     "Took this DM off the ignore list"
                  };
                  let after = if now { "" } else { still_silenced() };
                  Outcome::Reply(format!("{reply}{}{after}", unsaved(saved)))
               },
               _ => Outcome::Reply("Open a DM or group DM to ignore its calls".to_owned()),
            }
         },
         _ => Outcome::Reply("Use /ignorecalls alone in a DM, or with list or clear".to_owned()),
      }
   }

   fn menu_action_visible(tag: Hook, _target: MenuTarget, id: u64) -> bool {
      match tag {
         Hook::Ignore => !ignored(id),
         Hook::Unignore => ignored(id),
         _ => false,
      }
   }

   async fn menu_action(tag: Hook, _child: Option<u32>, _target: MenuTarget, id: u64) {
      let (now, text) = match tag {
         Hook::Ignore => {
            (
               true,
               "Added them to the ignore list, so their calls won't ring",
            )
         },
         Hook::Unignore => (false, "Took them off the ignore list"),
         _ => return,
      };
      let saved = set_ignored(id, now);
      let after = if now { "" } else { still_silenced() };
      toast(&format!("{text}{}{after}", unsaved(saved)));
   }
}
