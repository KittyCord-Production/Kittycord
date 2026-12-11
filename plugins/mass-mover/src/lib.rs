use std::{
   cell::RefCell,
   collections::HashMap,
};

use sunbird::plugin::{
   discord::get,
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
   host::{
      current_user,
      sleep,
   },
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

const DELAY_MS: u32 = 300;

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   Voice,
   Supplemental,
   Guild,
   Passive,
   Here,
   There,
}

#[derive(Clone, Copy)]
struct Seat {
   guild:   u64,
   channel: u64,
}

#[derive(Default)]
struct State {
   hooks:   Vec<Subscription>,
   actions: Vec<Action>,
   seats:   HashMap<u64, Seat>,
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

   fn members(&self, guild: u64, channel: u64) -> Vec<u64> {
      self
         .seats
         .iter()
         .filter(|(_, seat)| seat.guild == guild && seat.channel == channel)
         .map(|(user, _)| *user)
         .collect()
   }

   fn plan(&self, tag: Hook, channel: u64) -> Option<(u64, Vec<u64>, u64)> {
      let mine = self.seats.get(&current_user()?).copied()?;
      let theirs = self.seats.values().find(|seat| seat.channel == channel);
      if mine.channel == channel || theirs.is_some_and(|seat| seat.guild != mine.guild) {
         return None;
      }
      let (from, to) = match tag {
         Hook::Here => (mine.channel, channel),
         Hook::There => (channel, mine.channel),
         _ => return None,
      };
      let users = self.members(mine.guild, from);
      (!users.is_empty()).then_some((mine.guild, users, to))
   }
}

fn id(json: &Value, key: &str) -> Option<u64> {
   json.get(key)?.unsigned()
}

async fn is_voice(channel: u64) -> bool {
   let Ok(response) = get(format!("/channels/{channel}")).await else {
      return false;
   };
   Value::parse(&response.body)
      .and_then(|body| body.get("type")?.unsigned())
      .is_some_and(|kind| kind == 2 || kind == 13)
}

async fn relocate(guild: u64, users: Vec<u64>, target: u64) {
   let total = users.len();
   let mut moved = 0;
   for (index, user) in users.into_iter().enumerate() {
      if index > 0 {
         sleep(DELAY_MS).await;
      }
      let sent = send(Write {
         method: WriteMethod::Patch,
         path:   format!("/guilds/{guild}/members/{user}"),
         body:   Some(format!(r#"{{"channel_id":"{target}"}}"#)),
      })
      .await;
      if sent.is_ok_and(|response| (200..300).contains(&response.status)) {
         moved += 1;
      }
   }
   toast(&match (moved, total) {
      (0, _) => "Couldn't move anyone.".to_owned(),
      (1, 1) => "Moved 1 person.".to_owned(),
      (moved, total) if moved == total => format!("Moved {moved} people."),
      (moved, total) => format!("Moved {moved} of {total} people."),
   });
}

fn row(tag: Hook, label: &str) -> Result<Action, String> {
   add_menu_action(tag.into(), MenuTarget::Channel, &MenuAction {
      row:         Choice {
         label:  label.to_owned(),
         icon:   None,
         danger: false,
      },
      priority:    0,
      conditional: true,
      children:    Vec::new(),
   })
   .map_err(|err| format!("no menu row on channels: {}", err.name()))
}

struct MassMover;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [gateway, discord_read, discord_write],
   description: "Right click a voice channel to move everyone from your voice channel into it, or everyone in it into yours. Moves people one by one as you, so use it with care",
   version: "0.1.0",
   author: "Kittycord",
   enabled: false,
   tags: Hook,
)]
impl Plugin for MassMover {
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
      let actions = vec![
         row(Hook::Here, "Move everyone here")?,
         row(Hook::There, "Move everyone from here to my channel")?,
      ];
      STATE.with_borrow_mut(|state| {
         state.hooks = hooks;
         state.actions = actions;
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

   fn menu_action_visible(tag: Hook, target: MenuTarget, id: u64) -> bool {
      target == MenuTarget::Channel && STATE.with_borrow(|state| state.plan(tag, id).is_some())
   }

   async fn menu_action(tag: Hook, _child: Option<u32>, _target: MenuTarget, id: u64) {
      let Some((guild, users, to)) = STATE.with_borrow(|state| state.plan(tag, id)) else {
         toast("Join a voice channel first.");
         return;
      };
      if !is_voice(to).await {
         toast("That isn't a voice channel.");
         return;
      }
      relocate(guild, users, to).await;
   }
}
