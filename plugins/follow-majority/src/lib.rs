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
use sunbird_sdk::Event;

const MIN_OTHERS: usize = 2;
const WINDOW_MS: u64 = 120_000;
const COOLDOWN_MS: u64 = 10_000;

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "threshold",
      title = "Follow threshold",
      description = "Percent of your voice channel that has to move before you follow, from 50 to 100.",
      default = 75.0
   )]
   threshold: f64,
}

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   Voice,
   Supplemental,
   Guild,
   Passive,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Spot {
   guild:   u64,
   channel: u64,
}

#[derive(Clone, Copy)]
enum Mark {
   Here,
   Gone { to: Spot, since: u64 },
}

#[derive(Default)]
struct State {
   hooks:    Vec<Subscription>,
   seats:    HashMap<u64, Spot>,
   bots:     Vec<u64>,
   home:     Option<Spot>,
   marks:    HashMap<u64, Mark>,
   cooldown: u64,
}

thread_local! {
   static STATE: RefCell<State> = RefCell::default();
}

impl State {
   fn read(&mut self, json: &Value, guild: Option<u64>, live: bool, me: u64) -> Option<Spot> {
      match json.kind() {
         Kind::Array => {
            let mut found = None;
            for item in json.items() {
               found = self.read(&item, guild, live, me).or(found);
            }
            found
         },
         Kind::Object => {
            let guild = id(json, "guild_id").or_else(|| id(json, "id")).or(guild);
            let mut found = None;
            if let (Some(user), Some(guild)) = (id(json, "user_id"), guild) {
               let bot = json
                  .get("member")
                  .and_then(|member| member.get("user"))
                  .and_then(|user| user.get("bot"))
                  .and_then(|bot| bot.boolean())
                  == Some(true);
               let spot = id(json, "channel_id").map(|channel| Spot { guild, channel });
               found = self.apply(user, spot, bot, live, me);
            }
            if let Some(states) = json.get("voice_states") {
               found = self.read(&states, guild, live, me).or(found);
            }
            if let Some(guilds) = json.get("guilds") {
               found = self.read(&guilds, None, live, me).or(found);
            }
            found
         },
         _ => None,
      }
   }

   fn apply(
      &mut self,
      user: u64,
      spot: Option<Spot>,
      bot: bool,
      live: bool,
      me: u64,
   ) -> Option<Spot> {
      match spot {
         Some(spot) => {
            self.seats.insert(user, spot);
         },
         None => {
            self.seats.remove(&user);
         },
      }
      if bot && !self.bots.contains(&user) {
         self.bots.push(user);
      }
      if user == me {
         self.settle(me);
         return None;
      }
      if !live || self.bots.contains(&user) {
         return None;
      }
      let home = self.home?;
      match spot {
         Some(spot) if spot == home => {
            self.marks.insert(user, Mark::Here);
         },
         Some(spot) if self.marks.contains_key(&user) => {
            self.marks.insert(user, Mark::Gone {
               to:    spot,
               since: now(),
            });
         },
         None => {
            self.marks.remove(&user);
         },
         _ => {},
      }
      self.evaluate(home)
   }

   fn settle(&mut self, me: u64) {
      let spot = self.seats.get(&me).copied();
      if spot == self.home {
         return;
      }
      self.home = spot;
      self.marks.clear();
      if let Some(home) = spot {
         for (user, seat) in &self.seats {
            if *user != me && *seat == home && !self.bots.contains(user) {
               self.marks.insert(*user, Mark::Here);
            }
         }
      }
   }

   fn evaluate(&mut self, home: Spot) -> Option<Spot> {
      let at = now();
      self.marks.retain(|_, mark| {
         match mark {
            Mark::Here => true,
            Mark::Gone { since, .. } => at.saturating_sub(*since) <= WINDOW_MS,
         }
      });
      if at < self.cooldown || self.marks.len() < MIN_OTHERS {
         return None;
      }
      let mut tally = HashMap::<u64, u32>::new();
      for mark in self.marks.values() {
         if let Mark::Gone { to, .. } = mark
            && to.guild == home.guild
         {
            *tally.entry(to.channel).or_default() += 1;
         }
      }
      let (channel, count) = tally.into_iter().max_by_key(|(_, count)| *count)?;
      let total = u32::try_from(self.marks.len()).ok()?;
      let percent = Options::load().threshold.clamp(50.0, 100.0);
      if f64::from(count) * 100.0 < percent * f64::from(total) {
         return None;
      }
      self.cooldown = at + COOLDOWN_MS;
      Some(Spot {
         guild: home.guild,
         channel,
      })
   }
}

fn id(json: &Value, key: &str) -> Option<u64> {
   json.get(key)?.unsigned()
}

async fn follow(target: Spot) {
   let sent = send(Write {
      method: WriteMethod::Patch,
      path:   format!("/guilds/{}/members/@me", target.guild),
      body:   Some(format!(r#"{{"channel_id":"{}"}}"#, target.channel)),
   })
   .await;
   if sent.is_ok_and(|response| (200..300).contains(&response.status)) {
      toast("Followed the group.");
   } else {
      toast("Couldn't follow the group.");
   }
}

struct FollowMajority;

#[sunbird_sdk::plugin(
   platform: "desktop",
   settings: Options,
   grants: [gateway, discord_write],
   description: "Moves you into another voice channel when most of the people in yours go there. It moves you automatically as you, so use it with care",
   version: "0.1.0",
   author: "Kittycord",
   enabled: false,
   tags: Hook,
)]
impl Plugin for FollowMajority {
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
      STATE.with_borrow_mut(|state| state.hooks = hooks);
      Ok(())
   }

   async fn gateway_event(tag: Hook, payload: &Payload) {
      let Some(me) = current_user() else {
         return;
      };
      let json = payload.json();
      let target = STATE.with_borrow_mut(|state| {
         match tag {
            Hook::Voice => state.read(&json, None, true, me),
            Hook::Supplemental => {
               state.seats.clear();
               state.read(&json, None, false, me);
               state.settle(me);
               None
            },
            Hook::Passive => {
               let guild = id(&json, "guild_id")?;
               if let Some(updated) = json.get("updated_voice_states") {
                  state.read(&updated, Some(guild), false, me);
               }
               let removed = json
                  .get("removed_voice_states")
                  .map(|list| list.items())
                  .unwrap_or_default();
               for user in removed.iter().filter_map(Value::unsigned) {
                  state.seats.remove(&user);
               }
               state.settle(me);
               None
            },
            Hook::Guild => {
               state.read(&json, None, false, me);
               state.settle(me);
               None
            },
         }
      });
      if let Some(target) = target {
         follow(target).await;
      }
   }
}
