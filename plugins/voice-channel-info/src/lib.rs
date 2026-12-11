use std::{
   cell::RefCell,
   collections::HashMap,
};

use sunbird::plugin::{
   discord::{
      Method,
      Request as DiscordRequest,
      Response,
      Route,
   },
   discord_write::intercept_responses,
   entities::Body,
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
   stores::{
      Cell,
      sql,
   },
   ui::{
      Action,
      Choice,
      MenuAction,
      MenuTarget,
      add_menu_action,
      copy,
      toast,
   },
};
use sunbird_sdk::{
   Api,
   Event,
};

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "showSelf",
      title = "Show for myself",
      description = "Also show the badge on your own profile",
      default = false
   )]
   show_self: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   Voice,
   Guild,
   GuildLeave,
   Supplemental,
   Batch,
   Passive,
   Menu,
   Profile,
}

const BADGE_ID_BASE: u64 = 920_000;
const ICON: &str = "https://raw.githubusercontent.com/KittyCord-Production/Kittycord/phoenix/web/plugins/voice-channel-info/speaker.png";
const CHANNEL_NAME: &str = "SELECT json_extract(CAST(v AS TEXT), '$.name') FROM channels WHERE k = ?";
const GUILD_NAME: &str = "SELECT COALESCE(json_extract(CAST(v AS TEXT), '$.properties.name'), \
                          json_extract(CAST(v AS TEXT), '$.name')) FROM guilds WHERE k = ?";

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
   routes: Option<(Interceptor, Interceptor)>,
}

type Interceptor = sunbird::plugin::discord::Interceptor;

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
}

fn id(json: &Value, key: &str) -> Option<u64> {
   json.get(key)?.unsigned()
}

fn unavailable(json: &Value) -> bool {
   json.get("unavailable").and_then(|flag| flag.boolean()) == Some(true)
}

fn to_hex(text: &str) -> String {
   let mut out = String::with_capacity(text.len() * 2);
   for ch in text.chars() {
      out.push_str(&format!("{:02x}", ch as u32));
   }
   out
}

async fn name_of(query: &str, key: String) -> Option<String> {
   let rows = sql(query.to_owned(), vec![key]).await.ok()?;
   match rows.rows.first()?.first()? {
      Cell::Text(text) if !text.is_empty() => Some(text.clone()),
      _ => None,
   }
}

async fn description(seat: Seat) -> Option<String> {
   let channel = name_of(CHANNEL_NAME, format!("{}:{}", seat.guild, seat.channel)).await?;
   Some(match name_of(GUILD_NAME, seat.guild.to_string()).await {
      Some(guild) => format!("In voice: {channel} ({guild})"),
      None => format!("In voice: {channel}"),
   })
}

#[derive(sunbird_sdk::ToJson)]
struct ProfileBadge {
   id:              String,
   description:     String,
   icon:            String,
   simple_icon_url: String,
}

#[derive(sunbird_sdk::ToJson)]
struct BadgesEntry {
   badge_id:                u64,
   name:                    String,
   description:             String,
   rarity:                  u32,
   simple_icon_url:         String,
   simple_icon_raster_url:  String,
   complex_icon_static_url: String,
   is_earnable:             bool,
   owned:                   bool,
   hidden:                  bool,
}

fn injected_badges(data: &mut Value, injected: String) -> String {
   let mut items = vec![injected];
   if let Some(existing) = data.get("badges") {
      items.extend(existing.items().into_iter().map(|item| item.to_text()));
   }
   let array = format!("[{}]", items.join(","));
   let _ = data.set("badges", &array);
   data.to_text()
}

enum UserRoute {
   Profile { id: u64 },
   Badges { id: u64 },
}

impl UserRoute {
   fn parse(path: &str) -> Option<Self> {
      let rest = path.strip_prefix("/users/")?;
      let (id, tail) = rest.split_once('/')?;
      let kind =
         if tail == "profile" || tail.starts_with("profile?") || tail.starts_with("profile#") {
            0
         } else if tail == "badges" || tail.starts_with("badges?") || tail.starts_with("badges#") {
            1
         } else {
            return None;
         };
      if id == "@me" {
         if kind == 1 {
            return None;
         }
         return Some(Self::Profile {
            id: current_user()?,
         });
      }
      let id = id.parse().ok()?;
      Some(if kind == 0 {
         Self::Profile { id }
      } else {
         Self::Badges { id }
      })
   }
}

async fn seat_text(user: u64) -> Option<String> {
   if current_user() == Some(user) && !Options::load().show_self {
      return None;
   }
   let seat = STATE.with_borrow(|state| state.seats.get(&user).copied())?;
   description(seat).await
}

struct VoiceChannelInfo;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [gateway, discord_write],
   description: "Shows which voice channel someone is in as a profile badge",
   version: "0.1.0",
   author: "Kittycord",
   tags: Hook,
   settings: Options,
)]
impl Plugin for VoiceChannelInfo {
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
         (Hook::GuildLeave, Event::GuildDelete.name()),
         (Hook::Batch, Event::VoiceStateUpdateBatch.name()),
         (Hook::Passive, Event::PassiveUpdateV2.name()),
      ] {
         match subscribe(hook.into(), event, all) {
            Ok(subscription) => hooks.push(subscription),
            Err(err) => write(Level::Warn, &format!("{event} is not tracked: {err:?}")),
         }
      }
      let row = MenuAction {
         row:         Choice {
            label:  "Copy voice channel link".to_owned(),
            icon:   None,
            danger: false,
         },
         priority:    0,
         conditional: true,
         children:    Vec::new(),
      };
      let action = add_menu_action(Hook::Menu.into(), MenuTarget::User, &row)
         .map_err(|err| format!("no menu row on people: {}", err.name()))?;
      let profile = intercept_responses(Hook::Profile.into(), &Route {
         method:   Some(Method::Get),
         endpoint: Api::Profile.into(),
      });
      let badges = intercept_responses(Hook::Profile.into(), &Route {
         method:   Some(Method::Get),
         endpoint: Api::Badges.into(),
      });
      STATE.with_borrow_mut(|state| {
         state.hooks = hooks;
         state.action = Some(action);
         state.routes = Some((profile, badges));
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
                  if state
                     .seats
                     .get(&user)
                     .is_some_and(|seat| seat.guild == guild)
                  {
                     state.seats.remove(&user);
                  }
               }
            },
            Hook::GuildLeave if !unavailable(&json) => {
               if let Some(guild) = id(&json, "id") {
                  state.seats.retain(|_, seat| seat.guild != guild);
               }
            },
            Hook::Voice | Hook::Guild | Hook::Batch => state.read(&json, None),
            _ => {},
         }
      });
   }

   fn menu_action_visible(_tag: Hook, target: MenuTarget, id: u64) -> bool {
      target == MenuTarget::User && STATE.with_borrow(|state| state.seats.contains_key(&id))
   }

   async fn menu_action(_tag: Hook, _child: Option<u32>, _target: MenuTarget, id: u64) {
      let Some(seat) = STATE.with_borrow(|state| state.seats.get(&id).copied()) else {
         return;
      };
      copy(&format!(
         "https://discord.com/channels/{}/{}",
         seat.guild, seat.channel
      ));
      toast("Copied.");
   }

   async fn discord_rewrite_response(
      _tag: Hook,
      request: DiscordRequest,
      status: u16,
      body: &Body,
   ) -> Option<Response> {
      let route = UserRoute::parse(request.path.as_str())?;
      match route {
         UserRoute::Profile { id } => {
            if !(200..300).contains(&status) {
               return None;
            }
            let text = seat_text(id).await?;
            let mut data = Value::parse(&body.text()?)?;
            if data.kind() != Kind::Object {
               return None;
            }
            let injected = ProfileBadge {
               id:              BADGE_ID_BASE.to_string(),
               description:     text,
               icon:            format!("phx_u_{}", to_hex(ICON)),
               simple_icon_url: ICON.to_owned(),
            }
            .to_json();
            Some(Response {
               status,
               body: injected_badges(&mut data, injected),
            })
         },
         UserRoute::Badges { id } => {
            let no_badges = status == 404;
            if !no_badges && !(200..300).contains(&status) {
               return None;
            }
            let text = seat_text(id).await?;
            let mut data = if no_badges {
               Value::parse("{}")?
            } else {
               let data = Value::parse(&body.text()?)?;
               if data.kind() != Kind::Object {
                  return None;
               }
               data
            };
            let url = format!(
               "https://cdn.discordapp.com/badge-icons/phx_u_{}.png",
               to_hex(ICON)
            );
            let injected = BadgesEntry {
               badge_id:                BADGE_ID_BASE,
               name:                    text,
               description:             String::new(),
               rarity:                  5,
               simple_icon_url:         url.clone(),
               simple_icon_raster_url:  url.clone(),
               complex_icon_static_url: url,
               is_earnable:             true,
               owned:                   true,
               hidden:                  false,
            }
            .to_json();
            Some(Response {
               status: if no_badges { 200 } else { status },
               body:   injected_badges(&mut data, injected),
            })
         },
      }
   }
}
