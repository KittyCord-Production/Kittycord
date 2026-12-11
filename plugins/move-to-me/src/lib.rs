use std::{
   cell::RefCell,
   collections::HashMap,
};

use sunbird::plugin::{
   discord_write::{
      Write,
      WriteMethod,
      send,
   },
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   host::current_user,
   json::{
      Kind,
      Value,
   },
   log::{
      Level,
      write,
   },
   ui::{
      Action,
      Choice,
      MenuAction,
      MenuTarget,
      add_menu_action,
      toast,
   },
};
use sunbird_sdk::Event;

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   Voice,
   Supplemental,
   Guild,
   Passive,
   Menu,
}

#[derive(Clone, Copy)]
struct Seat {
   guild:   u64,
   channel: u64,
}

#[derive(Default)]
struct State {
   hooks:  Vec<Subscription>,
   action: Option<Action>,
   seats:  HashMap<u64, Seat>,
}

thread_local! {
   static STATE: RefCell<State> = RefCell::default();
}

impl State {
   fn read(&mut self, json: &Value, guild: Option<u64>) {
      match json.kind() {
         Kind::Array => {
            for item in json.items() {
               self.read(&item, guild);
            }
         },
         Kind::Object => {
            let guild = id(json, "guild_id").or_else(|| id(json, "id")).or(guild);
            if let (Some(user), Some(guild)) = (id(json, "user_id"), guild) {
               match id(json, "channel_id") {
                  Some(channel) => {
                     self.seats.insert(user, Seat { guild, channel });
                  },
                  None => {
                     self.seats.remove(&user);
                  },
               }
            }
            if let Some(states) = json.get("voice_states") {
               self.read(&states, guild);
            }
            if let Some(guilds) = json.get("guilds") {
               self.read(&guilds, None);
            }
         },
         _ => {},
      }
   }

   fn mine(&self) -> Option<Seat> {
      self.seats.get(&current_user()?).copied()
   }

   fn target(&self, user: u64) -> Option<Seat> {
      let mine = self.mine()?;
      let theirs = self.seats.get(&user)?;
      (theirs.guild == mine.guild && theirs.channel != mine.channel).then_some(mine)
   }
}

fn id(json: &Value, key: &str) -> Option<u64> {
   json.get(key)?.unsigned()
}

async fn pull(user: u64) {
   let Some(seat) = STATE.with_borrow(State::mine) else {
      toast("Join a voice channel first.");
      return;
   };
   let moved = send(Write {
      method: WriteMethod::Patch,
      path:   format!("/guilds/{}/members/{user}", seat.guild),
      body:   Some(format!(r#"{{"channel_id":"{}"}}"#, seat.channel)),
   })
   .await
   .is_ok_and(|response| (200..300).contains(&response.status));
   toast(if moved { "Moved." } else { "Couldn't move them." });
}

struct MoveToMe;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [gateway, discord_write],
   description: "Pull someone into your voice channel from the right click menu",
   version: "0.1.0",
   author: "Kittycord",
   tags: Hook,
)]
impl Plugin for MoveToMe {
   async fn init() -> Result<(), String> {
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      let mut hooks = vec![subscribe(
         Hook::Voice.into(),
         Event::VoiceStateUpdate.name(),
         all,
      )?];
      for (hook, event) in [
         (Hook::Supplemental, Event::ReadySupplemental.name()),
         (Hook::Guild, Event::GuildCreate.name()),
         (Hook::Passive, Event::PassiveUpdateV2.name()),
      ] {
         match subscribe(hook.into(), event, all) {
            Ok(subscription) => hooks.push(subscription),
            Err(err) => write(Level::Warn, &format!("{event} is not tracked: {err:?}")),
         }
      }
      let row = MenuAction {
         row:         Choice {
            label:  "Move to my channel".to_owned(),
            icon:   None,
            danger: false,
         },
         priority:    0,
         conditional: true,
         children:    Vec::new(),
      };
      let action = add_menu_action(Hook::Menu.into(), MenuTarget::User, &row)
         .map_err(|err| format!("no menu row on people: {}", err.name()))?;
      STATE.with_borrow_mut(|state| {
         state.hooks = hooks;
         state.action = Some(action);
      });
      Ok(())
   }

   async fn gateway_event(tag: Hook, payload: &Payload) {
      let json = payload.json();
      STATE.with_borrow_mut(|state| {
         match tag {
            Hook::Supplemental => {
               state.seats.clear();
               state.read(&json, None);
            },
            Hook::Passive => {
               let Some(guild) = id(&json, "guild_id") else {
                  return;
               };
               if let Some(updated) = json.get("updated_voice_states") {
                  state.read(&updated, Some(guild));
               }
               let removed = json
                  .get("removed_voice_states")
                  .map(|list| list.items())
                  .unwrap_or_default();
               for user in removed.iter().filter_map(Value::unsigned) {
                  state.seats.remove(&user);
               }
            },
            _ => state.read(&json, None),
         }
      });
   }

   fn menu_action_visible(_tag: Hook, target: MenuTarget, id: u64) -> bool {
      target == MenuTarget::User && STATE.with_borrow(|state| state.target(id).is_some())
   }

   async fn menu_action(_tag: Hook, _child: Option<u32>, _target: MenuTarget, id: u64) {
      pull(id).await;
   }
}
