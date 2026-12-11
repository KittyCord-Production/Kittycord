use std::cell::RefCell;

use sunbird::plugin::{
   discord::{
      Method,
      Request as DiscordRequest,
      Response,
      Route,
   },
   discord_write::intercept_responses,
   entities::Body,
   host::{
      current_user,
      now,
   },
   http::{
      Method as HttpMethod,
      Request as HttpRequest,
   },
   json::Value,
   log::{
      Level,
      write,
   },
   storage,
   ui::{
      Decorator,
      Piece,
      Rendered,
      decorate,
   },
};
use sunbird_sdk::{
   Api,
   Decoration,
};

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "customBadges",
      title = "Custom badges",
      description = "Show badges that users picked for themselves",
      default = true
   )]
   custom_badges: bool,
   #[setting(
      key = "dmTag",
      title = "Team tag in DMs",
      description = "Show the Kittycord team role next to a team member's name at the top of a DM",
      default = true
   )]
   dm_tag:        bool,
}

const API: &str = "https://kittycord-analytics.hell-bullet-hb.workers.dev";
const ICONS: &str =
   "https://raw.githubusercontent.com/KittyCord-Production/Kittycord/phoenix/web/plugins/kittycord-badges";
const TTL: u64 = 6 * 60 * 60 * 1000;
const RETRY_DELAY: u64 = 30 * 1000;
const BADGE_ID_BASE: u64 = 910_000;
const USER_BADGE_ID: u64 = BADGE_ID_BASE + 100;
const CUSTOM_ID_BASE: u64 = BADGE_ID_BASE + 1_000;
const CACHE_KEY: &str = "kittycordbadges";

const ROLES: [(&str, &str, &str); 6] = [
   ("kittycord-developer", "Kittycord Developer", "developer"),
   ("kittycord-staff", "Kittycord Staff", "staff"),
   ("kittycord-helper", "Kittycord Helper", "helper"),
   ("kittycord-donor", "Kittycord Donor", "donor"),
   ("kittycord-contributor", "Kittycord Contributor", "contributor"),
   ("kittycord-bughunter", "Kittycord Bug Hunter", "bughunter"),
];

const DM_TAGS: [(&str, &str); 6] = [
   ("kittycord-developer", "Kittycord Dev"),
   ("kittycord-staff", "Kittycord Staff"),
   ("kittycord-helper", "Kittycord Helper"),
   ("kittycord-contributor", "Kittycord Contributor"),
   ("kittycord-bughunter", "Kittycord Bug Hunter"),
   ("kittycord-donor", "Kittycord Donor"),
];

#[derive(Clone, sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
struct Member {
   id:   String,
   role: String,
}

#[derive(Clone, sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
struct Custom {
   id:    String,
   slot:  u8,
   emoji: String,
   label: String,
}

#[derive(sunbird_sdk::FromJson)]
struct TeamResponse {
   members: Vec<Member>,
}

#[derive(sunbird_sdk::FromJson)]
struct UsersResponse {
   users: Vec<String>,
}

#[derive(sunbird_sdk::FromJson)]
struct BadgesResponse {
   badges: Vec<Custom>,
}

#[derive(sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
struct Cache {
   at:     u64,
   team:   Vec<Member>,
   users:  Vec<String>,
   badges: Vec<Custom>,
}

struct Badge {
   id:   u64,
   name: String,
   uri:  String,
}

impl Badge {
   fn url(&self) -> String {
      format!(
         "https://cdn.discordapp.com/badge-icons/phx_u_{}.png",
         to_hex(&self.uri)
      )
   }
}

fn to_hex(text: &str) -> String {
   let mut out = String::with_capacity(text.len() * 2);
   for ch in text.chars() {
      out.push_str(&format!("{:02x}", ch as u32));
   }
   out
}

fn snowflake(id: &str) -> bool {
   (17..=20).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_digit())
}

fn custom_id(user_id: &str, slot: u8) -> u64 {
   let mut hash: u32 = 2166136261;
   for byte in format!("{user_id}:{slot}").bytes() {
      hash ^= u32::from(byte);
      hash = hash.wrapping_mul(16777619);
   }
   CUSTOM_ID_BASE + u64::from(hash % 1_000_000_000)
}

struct Lists {
   team:   Vec<Member>,
   users:  Vec<String>,
   badges: Vec<Custom>,
}

struct State {
   lists:      Lists,
   refresh_at: u64,
   hooks:      Option<(Interceptor, Interceptor)>,
   dm_tag:     Option<Decorator>,
}

type Interceptor = sunbird::plugin::discord::Interceptor;

thread_local! {
   static STATE: RefCell<State> = const { RefCell::new(State {
      lists:      Lists { team: Vec::new(), users: Vec::new(), badges: Vec::new() },
      refresh_at: 0,
      hooks:      None,
      dm_tag:     None,
   }) };
}

fn read_cache() {
   let Some(json) = storage::get(CACHE_KEY) else {
      return;
   };
   let Some(cached) = Cache::parse(&json) else {
      return;
   };
   STATE.with_borrow_mut(|state| {
      state.lists = Lists {
         team:   cached.team,
         users:  cached.users,
         badges: cached.badges,
      };
      state.refresh_at = cached.at + TTL;
   });
}

async fn fetch_text(path: &str) -> Option<String> {
   let response = sunbird::plugin::http::fetch(HttpRequest {
      method:  HttpMethod::Get,
      url:     format!("{API}{path}"),
      headers: vec![],
      body:    None,
   })
   .await
   .ok()?;
   if response.status != 200 {
      return None;
   }
   Some(String::from_utf8_lossy(&response.body).into_owned())
}

async fn download() -> Option<Lists> {
   let team = TeamResponse::parse(&fetch_text("/team").await?)?.members;
   let users = UsersResponse::parse(&fetch_text("/kc/users").await?)?.users;
   let badges = BadgesResponse::parse(&fetch_text("/badges").await?)?.badges;
   Some(Lists {
      team:   team
         .into_iter()
         .filter(|member| snowflake(&member.id))
         .collect(),
      users:  users.into_iter().filter(|id| snowflake(id)).collect(),
      badges: badges
         .into_iter()
         .filter(|badge| snowflake(&badge.id) && badge.emoji.starts_with("https://"))
         .collect(),
   })
}

async fn refresh() {
   let Some(lists) = download().await else {
      STATE.with_borrow_mut(|state| state.refresh_at = now() + RETRY_DELAY);
      return;
   };
   let saved = Cache {
      at:     now(),
      team:   lists.team.clone(),
      users:  lists.users.clone(),
      badges: lists.badges.clone(),
   }
   .to_json();
   if let Err(err) = storage::set(CACHE_KEY, &saved) {
      write(
         Level::Warn,
         &format!("saving the badge cache: {}", err.name()),
      );
   }
   STATE.with_borrow_mut(|state| {
      state.lists = lists;
      state.refresh_at = now() + TTL;
   });
   STATE.with_borrow(|state| {
      if let Some(decorator) = &state.dm_tag {
         decorator.invalidate(None);
      }
   });
}

fn show_dm_tag(enabled: bool) {
   STATE.with_borrow_mut(|state| {
      if !enabled {
         state.dm_tag = None;
         return;
      }
      if state.dm_tag.is_some() {
         return;
      }
      match decorate(0, Decoration::DmHeader.name(), 0) {
         Ok(decorator) => state.dm_tag = Some(decorator),
         Err(err) => write(Level::Warn, &format!("team tag in DMs is off: {err:?}")),
      }
   });
}

fn dm_tag_for(user_id: u64) -> Option<&'static str> {
   let user_id = user_id.to_string();
   STATE.with_borrow(|state| {
      DM_TAGS
         .iter()
         .find(|(role, _)| {
            state
               .lists
               .team
               .iter()
               .any(|member| member.id == user_id && member.role == *role)
         })
         .map(|&(_, label)| label)
   })
}

fn badges_for(user_id: &str) -> Vec<Badge> {
   let custom = Options::load().custom_badges;
   STATE.with_borrow(|state| {
      let lists = &state.lists;
      let mut badges = Vec::new();
      for (index, (role, label, icon)) in ROLES.iter().enumerate() {
         if lists
            .team
            .iter()
            .any(|member| member.id == user_id && member.role == *role)
         {
            badges.push(Badge {
               id:   BADGE_ID_BASE + index as u64,
               name: (*label).to_owned(),
               uri:  format!("{ICONS}/{icon}.png"),
            });
         }
      }
      if custom {
         let mut own = lists
            .badges
            .iter()
            .filter(|badge| badge.id == user_id)
            .collect::<Vec<_>>();
         own.sort_by_key(|badge| badge.slot);
         for badge in own {
            badges.push(Badge {
               id:   custom_id(user_id, badge.slot),
               name: badge.label.clone(),
               uri:  badge.emoji.clone(),
            });
         }
      }
      if lists.users.iter().any(|id| id == user_id) {
         badges.push(Badge {
            id:   USER_BADGE_ID,
            name: "Uses Kittycord".to_owned(),
            uri:  format!("{ICONS}/kittycord.png"),
         });
      }
      badges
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

fn injected_badges(data: &mut Value, injected: Vec<String>) -> String {
   let mut items = injected;
   if let Some(existing) = data.get("badges") {
      items.extend(existing.items().into_iter().map(|item| item.to_text()));
   }
   let array = format!("[{}]", items.join(","));
   let _ = data.set("badges", &array);
   data.to_text()
}

enum UserRoute {
   Profile { id: String },
   Badges { id: String },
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
         let id = current_user()?.to_string();
         return Some(Self::Profile { id });
      }
      if !id.chars().all(|ch| ch.is_ascii_digit()) {
         return None;
      }
      Some(if kind == 0 {
         Self::Profile { id: id.to_owned() }
      } else {
         Self::Badges { id: id.to_owned() }
      })
   }
}

struct KittycordBadges;

#[sunbird_sdk::plugin(settings: Options, platform: "desktop", grants: [discord_write, http], description: "Shows Kittycord team, supporter and custom badges on profiles", version: "0.1.0", author: "Kittycord")]
impl Plugin for KittycordBadges {
   async fn init() -> Result<(), String> {
      read_cache();
      if now() >= STATE.with_borrow(|state| state.refresh_at) {
         refresh().await;
      }
      let profile = intercept_responses(0, &Route {
         method:   Some(Method::Get),
         endpoint: Api::Profile.into(),
      });
      let badges = intercept_responses(0, &Route {
         method:   Some(Method::Get),
         endpoint: Api::Badges.into(),
      });
      STATE.with_borrow_mut(|state| state.hooks = Some((profile, badges)));
      show_dm_tag(Options::load().dm_tag);
      Ok(())
   }

   fn render(_tag: u32, id: u64) -> Option<Rendered> {
      Some(Rendered {
         pieces: vec![Piece {
            text:  dm_tag_for(id)?.to_owned(),
            color: None,
            icons: Vec::new(),
         }],
         tint:   None,
      })
   }

   async fn setting_changed(_key: OptionsKey, options: Options) {
      show_dm_tag(options.dm_tag);
   }

   async fn discord_rewrite_response(
      _tag: u32,
      request: DiscordRequest,
      status: u16,
      body: &Body,
   ) -> Option<Response> {
      if STATE.with_borrow(|state| now() >= state.refresh_at) {
         refresh().await;
      }
      let route = UserRoute::parse(request.path.as_str())?;
      let text = body.text()?;
      match route {
         UserRoute::Profile { id } => {
            if !(200..300).contains(&status) {
               return None;
            }
            let mut data = Value::parse(&text)?;
            if data.kind() != sunbird::plugin::json::Kind::Object {
               return None;
            }
            let extra = badges_for(&id);
            if extra.is_empty() {
               return None;
            }
            let injected = extra
               .iter()
               .map(|badge| {
                  ProfileBadge {
                     id:              badge.id.to_string(),
                     description:     badge.name.clone(),
                     icon:            format!("phx_u_{}", to_hex(&badge.uri)),
                     simple_icon_url: badge.uri.clone(),
                  }
                  .to_json()
               })
               .collect::<Vec<_>>();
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
            let extra = badges_for(&id);
            if extra.is_empty() {
               return None;
            }
            let mut data = if no_badges {
               Value::parse("{}")?
            } else {
               let data = Value::parse(&text)?;
               if data.kind() != sunbird::plugin::json::Kind::Object {
                  return None;
               }
               data
            };
            let injected = extra
               .iter()
               .map(|badge| {
                  BadgesEntry {
                     badge_id:                badge.id,
                     name:                    badge.name.clone(),
                     description:             String::new(),
                     rarity:                  5,
                     simple_icon_url:         badge.url(),
                     simple_icon_raster_url:  badge.url(),
                     complex_icon_static_url: badge.url(),
                     is_earnable:             true,
                     owned:                   true,
                     hidden:                  false,
                  }
                  .to_json()
               })
               .collect::<Vec<_>>();
            Some(Response {
               status: if no_badges { 200 } else { status },
               body:   injected_badges(&mut data, injected),
            })
         },
      }
   }
}
