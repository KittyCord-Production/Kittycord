use std::{
   cell::RefCell,
   collections::HashMap,
};

use exports::sunbird::plugin::gateway_send_handler::Verdict;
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
   gateway_send::{
      SendHook,
      intercept,
   },
   host::{
      current_user,
      now,
   },
   json::{
      Kind,
      Value,
   },
   log::{
      Level,
      write,
   },
   ui::toast,
};
use sunbird_sdk::{
   Event,
   SendOp,
};

const COOLDOWN_MS: u64 = 3_000;

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "notify",
      title = "Notify",
      description = "Show a message when you get moved back.",
      default = true
   )]
   notify: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   Voice,
   Supplemental,
   Guild,
   Intent,
}

#[derive(Default)]
struct State {
   hooks:    Vec<Subscription>,
   send:     Option<SendHook>,
   current:  HashMap<u64, u64>,
   intended: HashMap<u64, u64>,
   last_fix: u64,
   stopped:  bool,
}

thread_local! {
   static STATE: RefCell<State> = RefCell::default();
}

struct Fix {
   guild:   u64,
   channel: u64,
}

impl State {
   fn read(&mut self, json: &Value, guild: Option<u64>, me: u64) -> Option<Fix> {
      match json.kind() {
         Kind::Array => {
            let mut fix = None;
            for item in json.items() {
               fix = self.read(&item, guild, me).or(fix);
            }
            fix
         },
         Kind::Object => {
            let guild = id(json, "guild_id").or_else(|| id(json, "id")).or(guild);
            let mut fix = None;
            if id(json, "user_id") == Some(me)
               && let Some(guild) = guild
            {
               fix = self.seat(guild, id(json, "channel_id"));
            }
            if let Some(states) = json.get("voice_states") {
               fix = self.read(&states, guild, me).or(fix);
            }
            if let Some(guilds) = json.get("guilds") {
               fix = self.read(&guilds, None, me).or(fix);
            }
            fix
         },
         _ => None,
      }
   }

   fn seat(&mut self, guild: u64, channel: Option<u64>) -> Option<Fix> {
      let Some(channel) = channel else {
         self.current.remove(&guild);
         self.intended.remove(&guild);
         return None;
      };
      let before = self.current.insert(guild, channel);
      let wanted = *self.intended.get(&guild)?;
      if before != Some(wanted) || wanted == channel || self.stopped {
         return None;
      }
      let at = now();
      if at.saturating_sub(self.last_fix) < COOLDOWN_MS {
         return None;
      }
      self.last_fix = at;
      Some(Fix {
         guild,
         channel: wanted,
      })
   }
}

fn id(json: &Value, key: &str) -> Option<u64> {
   json.get(key)?.unsigned()
}

async fn move_back(fix: Fix) {
   let sent = send(Write {
      method: WriteMethod::Patch,
      path:   format!("/guilds/{}/members/@me", fix.guild),
      body:   Some(format!(r#"{{"channel_id":"{}"}}"#, fix.channel)),
   })
   .await;
   match sent {
      Ok(response) if (200..300).contains(&response.status) => {
         if Options::load().notify {
            toast("Moved back.");
         }
      },
      Ok(response) if response.status == 403 => {
         STATE.with_borrow_mut(|state| state.stopped = true);
         toast("Couldn't move you back. You are missing a permission.");
      },
      _ => {},
   }
}

struct AntiMove;

#[sunbird_sdk::plugin(
   platform: "desktop",
   settings: Options,
   grants: [gateway, gateway_send, discord_write],
   description: "Instantly moves you back to your voice channel when someone drags you somewhere else",
   version: "0.1.0",
   author: "Kittycord",
   tags: Hook,
)]
impl Plugin for AntiMove {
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
      ] {
         match subscribe(hook.into(), event, all) {
            Ok(subscription) => hooks.push(subscription),
            Err(err) => write(Level::Warn, &format!("{event} is not tracked: {err:?}")),
         }
      }
      let send = intercept(Hook::Intent.into(), SendOp::VoiceStateUpdate.op())
         .map_err(|err| format!("no view of your own moves: {err:?}"))?;
      STATE.with_borrow_mut(|state| {
         state.hooks = hooks;
         state.send = Some(send);
      });
      Ok(())
   }

   async fn gateway_event(tag: Hook, payload: &Payload) {
      let Some(me) = current_user() else {
         return;
      };
      let json = payload.json();
      let fix = STATE.with_borrow_mut(|state| {
         if tag == Hook::Supplemental {
            state.current.clear();
         }
         state.read(&json, None, me)
      });
      if let Some(fix) = fix {
         move_back(fix).await;
      }
   }

   fn gateway_send(_tag: Hook, _op: u32, d: String) -> Verdict {
      let Some(json) = Value::parse(&d) else {
         return Verdict::Keep;
      };
      let Some(guild) = id(&json, "guild_id") else {
         return Verdict::Keep;
      };
      STATE.with_borrow_mut(|state| {
         match id(&json, "channel_id") {
            Some(channel) => {
               state.intended.insert(guild, channel);
            },
            None => {
               state.intended.remove(&guild);
            },
         }
      });
      Verdict::Keep
   }
}
