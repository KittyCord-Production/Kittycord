use std::{
   cell::RefCell,
   collections::{
      HashMap,
      HashSet,
   },
};

use sunbird::plugin::{
   discord::{
      Endpoint,
      Method,
      Request as DiscordRequest,
      Response,
      Route,
   },
   discord_write::intercept_responses,
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   host::{
      current_user,
      running_on,
   },
   json::Value as Json,
   ui::{
      Piece,
      Rendered,
      decorate,
   },
};
use sunbird_sdk::{
   Decoration,
   Event,
};

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "memberList",
      title = "Show in the member list",
      description = "Next to each member's name, and in the DM list",
      default = true
   )]
   member_list:     bool,
   #[setting(
      key = "messageHeaders",
      title = "Show in message headers",
      description = "Next to each author's name",
      default = true
   )]
   message_headers: bool,
   #[setting(key = "profileBadges", title = "Profile badges", default = true)]
   profile_badges:  bool,
   #[setting(key = "ignoreBots", title = "Ignore bots", default = true)]
   ignore_bots:     bool,
   #[setting(key = "showSelf", title = "Show my own", default = true)]
   show_self:       bool,
}

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   MemberList,
   MessageHeaders,
   ProfileBadges,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Status {
   Online,
   Idle,
   DnD,
}

impl Status {
   fn from_str(text: &str) -> Option<Self> {
      match text {
         "online" => Some(Self::Online),
         "idle" => Some(Self::Idle),
         "dnd" => Some(Self::DnD),
         _ => None,
      }
   }

   fn label(self) -> &'static str {
      match self {
         Self::Online => "Online",
         Self::Idle => "Idle",
         Self::DnD => "Do Not Disturb",
      }
   }

   fn color(self) -> u32 {
      match self {
         Self::Online => 0xFF23A55A,
         Self::Idle => 0xFFF0B232,
         Self::DnD => 0xFFF23F43,
      }
   }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Platform {
   Desktop,
   Mobile,
   Web,
   Embedded,
   Vr,
}

impl Platform {
   const ALL: [Self; 5] = [
      Self::Desktop,
      Self::Mobile,
      Self::Web,
      Self::Embedded,
      Self::Vr,
   ];

   fn from_str(text: &str) -> Option<Self> {
      match text {
         "desktop" => Some(Self::Desktop),
         "mobile" => Some(Self::Mobile),
         "web" => Some(Self::Web),
         "embedded" => Some(Self::Embedded),
         "vr" => Some(Self::Vr),
         _ => None,
      }
   }

   fn label(self) -> &'static str {
      match self {
         Self::Desktop => "Desktop",
         Self::Mobile => "Mobile",
         Self::Web => "Web",
         Self::Embedded => "Console",
         Self::Vr => "VR",
      }
   }

   fn emoji(self) -> &'static str {
      match self {
         Self::Desktop => "🖥️",
         Self::Mobile => "📱",
         Self::Web => "🌐",
         Self::Embedded => "🎮",
         Self::Vr => "🥽",
      }
   }

   fn icon(self) -> &'static str {
      match self {
         Self::Desktop => {
            "M4 2.5c-1.103 0-2 .897-2 2v11c0 1.104.897 2 2 2h7v2H7v2h10v-2h-4v-2h7c1.103 0 2-.896 \
             2-2v-11c0-1.103-.897-2-2-2H4Zm16 2v9H4v-9h16Z"
         },
         Self::Mobile => {
            "M 187 0 L 813 0 C 916.277 0 1000 83.723 1000 187 L 1000 1313 C 1000 1416.277 916.277 \
             1500 813 1500 L 187 1500 C 83.723 1500 0 1416.277 0 1313 L 0 187 C 0 83.723 83.723 0 \
             187 0 Z M 125 1000 L 875 1000 L 875 250 L 125 250 Z M 500 1125 C 430.964 1125 375 \
             1180.964 375 1250 C 375 1319.036 430.964 1375 500 1375 C 569.036 1375 625 1319.036 \
             625 1250 C 625 1180.964 569.036 1125 500 1125 Z"
         },
         Self::Web => {
            "M12 2C6.48 2 2 6.48 2 12s4.48 10 10 10 10-4.48 10-10S17.52 2 12 2Zm-1 \
             17.93c-3.95-.49-7-3.85-7-7.93 0-.62.08-1.21.21-1.79L9 15v1c0 1.1.9 2 2 \
             2v1.93Zm6.9-2.54c-.26-.81-1-1.39-1.9-1.39h-1v-3c0-.55-.45-1-1-1H8v-2h2c.55 0 1-.45 \
             1-1V7h2c1.1 0 2-.9 2-2v-.41c2.93 1.19 5 4.06 5 7.41 0 2.08-.8 3.97-2.1 5.39Z"
         },
         Self::Embedded => {
            "M3.06 20.4q-1.53 0-2.37-1.065T.06 16.74l1.26-9q.27-1.8 1.605-2.97T6.06 3.6h11.88q1.8 \
             0 3.135 1.17t1.605 2.97l1.26 9q.21 1.53-.63 2.595T20.94 20.4q-.63 0-1.17-.225T18.78 \
             19.5l-2.7-2.7H7.92l-2.7 2.7q-.45.45-.99.675t-1.17.225Zm14.94-7.2q.51 0 .855-.345T19.2 \
             12q0-.51-.345-.855T18 10.8q-.51 0-.855.345T16.8 12q0 .51.345 .855T18 \
             13.2Zm-2.4-3.6q.51 0 .855-.345T16.8 8.4q0-.51-.345-.855T15.6 7.2q-.51 0-.855.345T14.4 \
             8.4q0 .51.345 .855T15.6 9.6ZM6.9 \
             13.2h1.8v-2.1h2.1v-1.8h-2.1v-2.1h-1.8v2.1h-2.1v1.8h2.1v2.1Z"
         },
         Self::Vr => {
            "M8.46 8.64a1 1 0 0 1 1 1c0 .44-.3.8-.72.92l-.11.07c-.08.06-.2.19-.2.41a.99.99 0 0 \
             1-.98.86h-.06a1 1 0 0 1-.94-1.05l.02-.32c.05-1.06.92-1.9 1.99-1.9ZM15.55 5a5.5 5.5 0 \
             0 1 5.15 3.67h.3a2 2 0 0 1 2 2v3.18a2 2 0 0 1-2 1.99h-.2A4.54 4.54 0 0 1 16.55 \
             19a4.45 4.45 0 0 1-3.6-1.83 1.2 1.2 0 0 0-1.9 0 4.44 4.44 0 0 1-3.9 1.82 4.54 4.54 0 \
             0 1-3.94-3.15H3a2 2 0 0 1-2-2v-3.18c0-1.1.9-1.99 2-1.99h.3A5.5 5.5 0 0 1 8.46 \
             5h7.09Zm-7.1 2C6.6 7 5.06 8.5 4.97 10.41l-.02.66v3.18c0 1.43 1.05 2.66 2.34 \
             2.74.85.06 1.63-.32 2.14-1.01a3.2 3.2 0 0 1 2.57-1.3c1 0 1.97.48 2.57 1.3.5.69 1.3 \
             1.08 2.14 1.01 1.3-.08 2.34-1.31 2.34-2.74l-.02-3.84a3.54 3.54 0 0 0-3.49-3.43H8.45Z"
         },
      }
   }

   fn bounds(self) -> (f64, f64, f64, f64) {
      match self {
         Self::Mobile => (-250.0, 0.0, 1500.0, 1500.0),
         _ => (0.0, 0.0, 24.0, 24.0),
      }
   }
}

#[derive(Clone, Copy)]
struct Place {
   size: f64,
   top:  f64,
}

const HEADER: Place = Place {
   size: 20.0 / 24.0,
   top:  0.04,
};

fn svg(platform: Platform, place: Place) -> String {
   let (x, y, w, h) = platform.bounds();
   let view = h / place.size;
   let bounds = format!(
      "{} {} {} {}",
      x - (view - w) / 2.0,
      y - place.top * view,
      view,
      view
   );
   format!(
      r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{bounds}"><path d="{}"/></svg>"#,
      platform.icon()
   )
}

fn mobile() -> bool {
   matches!(
      running_on(),
      sunbird::plugin::types::Platform::Android | sunbird::plugin::types::Platform::Ios
   )
}

fn asset(platform: Platform, status: Status) -> String {
   let ext = if mobile() { "png" } else { "svg" };
   format!(
      "https://raw.githubusercontent.com/KittyCord-Production/Kittycord/phoenix/web/plugins/platform-indicators/{}-{}.{ext}",
      match platform {
         Platform::Desktop => "desktop",
         Platform::Mobile => "mobile",
         Platform::Web => "web",
         Platform::Embedded => "embedded",
         Platform::Vr => "vr",
      },
      match status {
         Status::Online => "online",
         Status::Idle => "idle",
         Status::DnD => "dnd",
      }
   )
}

#[derive(Clone, Default)]
struct Presence {
   status:    Option<Status>,
   platforms: HashMap<Platform, Status>,
}

impl Presence {
   fn devices(&self) -> Vec<Platform> {
      Platform::ALL
         .into_iter()
         .filter(|platform| self.platforms.contains_key(platform))
         .collect()
   }

   fn key(&self) -> String {
      self
         .devices()
         .into_iter()
         .map(|platform| {
            let status = self.platforms[&platform];
            format!(
               "{}{}",
               match platform {
                  Platform::Desktop => "desktop",
                  Platform::Mobile => "mobile",
                  Platform::Web => "web",
                  Platform::Embedded => "embedded",
                  Platform::Vr => "vr",
               },
               match status {
                  Status::Online => "online",
                  Status::Idle => "idle",
                  Status::DnD => "dnd",
               }
            )
         })
         .collect::<Vec<_>>()
         .join(",")
   }
}

#[derive(Default)]
struct State {
   presences: HashMap<u64, Presence>,
   bulk:      Option<Vec<u64>>,
   bots:      HashSet<u64>,
   self_id:   Option<u64>,
   members:   Option<sunbird::plugin::ui::Decorator>,
   headers:   Option<sunbird::plugin::ui::Decorator>,
}

thread_local! {
   static STATE: RefCell<State> = RefCell::new(State::default());
   static HOOKS: RefCell<Vec<Subscription>> = const { RefCell::new(Vec::new()) };
   static RESPONSES: RefCell<Vec<sunbird::plugin::discord::Interceptor>> = const { RefCell::new(Vec::new()) };
}

fn set_presence(user_id: u64, presence: Option<Presence>) {
   STATE.with_borrow_mut(|state| {
      let before = state
         .presences
         .get(&user_id)
         .map(Presence::key)
         .unwrap_or_default();
      let presence = presence.filter(|presence| !presence.devices().is_empty());
      match presence {
         Some(presence) => {
            if state.presences.len() >= 20_000
               && let Some(key) = state.presences.keys().next().copied()
            {
               state.presences.remove(&key);
            }
            state.presences.insert(user_id, presence);
         },
         None => {
            state.presences.remove(&user_id);
         },
      }
      let after = state
         .presences
         .get(&user_id)
         .map(Presence::key)
         .unwrap_or_default();
      if after == before {
         return;
      }
      if let Some(changed) = state.bulk.as_mut() {
         changed.push(user_id);
      } else {
         if let Some(decorator) = state.members.as_ref() {
            decorator.invalidate(Some(user_id));
         }
         if let Some(decorator) = state.headers.as_ref() {
            decorator.invalidate(Some(user_id));
         }
      }
   });
}

fn read_presence(raw: &Json, user_id: Option<u64>) {
   if raw.kind() != sunbird::plugin::json::Kind::Object {
      return;
   }
   let user = raw.get("user");
   let id = user
      .as_ref()
      .and_then(|user| user.get("id"))
      .and_then(|id| id.text())
      .and_then(|id| id.parse::<u64>().ok())
      .or_else(|| {
         raw.get("user_id")
            .and_then(|id| id.text())
            .and_then(|id| id.parse::<u64>().ok())
      })
      .or(user_id);
   let Some(id) = id else {
      return;
   };
   let mut platforms = HashMap::new();
   if let Some(client_status) = raw.get("client_status") {
      for (device, status) in client_status.entries() {
         let Some(platform) = Platform::from_str(&device) else {
            continue;
         };
         let Some(status_text) = status.text() else {
            continue;
         };
         let Some(status) = Status::from_str(&status_text) else {
            continue;
         };
         platforms.insert(platform, status);
      }
   }
   let status = raw
      .get("status")
      .and_then(|status| status.text())
      .and_then(|status| Status::from_str(&status));
   set_presence(
      id,
      status.map(|status| {
         Presence {
            status: Some(status),
            platforms,
         }
      }),
   );
}

fn shown(user_id: u64, bot: bool) -> Option<Presence> {
   let options = Options::load();
   if (bot && options.ignore_bots)
      || (STATE.with_borrow(|state| state.self_id) == Some(user_id) && !options.show_self)
   {
      return None;
   }
   STATE.with_borrow(|state| state.presences.get(&user_id).cloned())
}

fn render(place: Place) -> impl Fn(u64) -> Option<Rendered> {
   move |user_id| {
      let bot = STATE.with_borrow(|state| state.bots.contains(&user_id));
      let presence = shown(user_id, bot)?;
      let status = presence.status?;
      let devices = presence.devices();
      let text = devices
         .iter()
         .map(|platform| platform.emoji())
         .collect::<Vec<_>>()
         .join(" ");
      let icons = devices
         .iter()
         .map(|platform| {
            let status = presence.platforms[platform];
            sunbird::plugin::ui::Glyph {
               art:   sunbird::plugin::ui::GlyphArt::Svg(svg(*platform, place)),
               color: Some(status.color()),
               uri:   Some(asset(*platform, status)),
            }
         })
         .collect();
      Some(Rendered {
         pieces: vec![Piece {
            text,
            color: Some(status.color()),
            icons,
         }],
         tint:   None,
      })
   }
}

fn sync(where_: Hook, enabled: bool) {
   STATE.with_borrow_mut(|state| {
      let current = match where_ {
         Hook::MemberList => state.members.as_ref(),
         Hook::MessageHeaders => state.headers.as_ref(),
         _ => None,
      };
      if enabled && current.is_none() {
         let decoration = match where_ {
            Hook::MemberList => Decoration::MemberName.name(),
            Hook::MessageHeaders => Decoration::AuthorName.name(),
            _ => return,
         };
         let decorator = decorate(u32::from(where_), decoration, 0).ok();
         match where_ {
            Hook::MemberList => state.members = decorator,
            Hook::MessageHeaders => state.headers = decorator,
            _ => {},
         }
      } else if !enabled {
         match where_ {
            Hook::MemberList => {
               state.members = None;
            },
            Hook::MessageHeaders => {
               state.headers = None;
            },
            _ => {},
         }
      }
   });
}

fn in_bulk(read: impl FnOnce()) {
   STATE.with_borrow_mut(|state| state.bulk = Some(Vec::new()));
   read();
   let changed = STATE
      .with_borrow_mut(|state| state.bulk.take())
      .unwrap_or_default();
   match changed[..] {
      [] => {},
      [user_id] => {
         STATE.with_borrow(|state| {
            for decorator in [state.members.as_ref(), state.headers.as_ref()]
               .into_iter()
               .flatten()
            {
               decorator.invalidate(Some(user_id));
            }
         });
      },
      _ => update(),
   }
}

fn update() {
   STATE.with_borrow(|state| {
      if let Some(decorator) = state.members.as_ref() {
         decorator.invalidate(None);
      }
      if let Some(decorator) = state.headers.as_ref() {
         decorator.invalidate(None);
      }
   });
}

fn badge_id(text: &str) -> u64 {
   let mut hash: u32 = 2166136261;
   for ch in text.chars() {
      hash = (hash ^ ch as u32).wrapping_mul(16777619);
   }
   1_100_000_000 + u64::from(hash % 900_000_000)
}

fn to_hex(text: &str) -> String {
   let mut out = String::with_capacity(text.len() * 2);
   for ch in text.chars() {
      out.push_str(&format!("{:02x}", ch as u32));
   }
   out
}

fn read_event(raw: &Json) {
   if raw.kind() == sunbird::plugin::json::Kind::Array {
      let sessions = raw.items();
      if sessions
         .iter()
         .all(|session| session.get("session_id").is_some())
      {
         let self_id = STATE.with_borrow(|state| state.self_id);
         if let Some(self_id) = self_id {
            let mut platforms = HashMap::new();
            let mut status = None;
            for session in &sessions {
               let Some(status_text) = session.get("status").and_then(|status| status.text())
               else {
                  continue;
               };
               let Some(status_value) = Status::from_str(&status_text) else {
                  continue;
               };
               if session
                  .get("session_id")
                  .and_then(|id| id.text())
                  .as_deref()
                  == Some("all")
               {
                  status = Some(status_value);
               } else if let Some(client) = session
                  .get("client_info")
                  .and_then(|client_info| client_info.get("client"))
                  .and_then(|client| client.text())
                  .and_then(|client| Platform::from_str(&client))
               {
                  platforms.entry(client).or_insert(status_value);
               }
            }
            if let Some(status) = status {
               set_presence(
                  self_id,
                  Some(Presence {
                     status: Some(status),
                     platforms,
                  }),
               );
            }
         }
         return;
      }
      for presence in &sessions {
         read_presence(presence, None);
      }
      return;
   }
   if raw.kind() != sunbird::plugin::json::Kind::Object {
      return;
   }
   if let Some(presences) = raw
      .get("presences")
      .filter(|presences| presences.kind() == sunbird::plugin::json::Kind::Array)
   {
      for presence in presences.items() {
         read_presence(&presence, None);
      }
      return;
   }
   if let Some(merged) = raw.get("merged_presences") {
      if let Some(friends) = merged
         .get("friends")
         .filter(|friends| friends.kind() == sunbird::plugin::json::Kind::Array)
      {
         for presence in friends.items() {
            read_presence(&presence, None);
         }
      }
      if let Some(guilds) = merged
         .get("guilds")
         .filter(|guilds| guilds.kind() == sunbird::plugin::json::Kind::Array)
      {
         for guild in guilds.items() {
            if guild.kind() != sunbird::plugin::json::Kind::Array {
               continue;
            }
            for presence in guild.items() {
               read_presence(&presence, None);
            }
         }
      }
      return;
   }
   if let Some(ops) = raw
      .get("ops")
      .filter(|ops| ops.kind() == sunbird::plugin::json::Kind::Array)
   {
      for op in ops.items() {
         let items = op
            .get("items")
            .filter(|items| items.kind() == sunbird::plugin::json::Kind::Array)
            .map(|items| items.items())
            .unwrap_or_else(|| op.get("item").into_iter().collect());
         for item in items {
            let Some(member) = item.get("member") else {
               continue;
            };
            let Some(user) = member.get("user") else {
               continue;
            };
            let Some(id) = user
               .get("id")
               .and_then(|id| id.text())
               .and_then(|id| id.parse::<u64>().ok())
            else {
               continue;
            };
            if user.get("bot").and_then(|bot| bot.boolean()) == Some(true) {
               STATE.with_borrow_mut(|state| {
                  state.bots.insert(id);
               });
            }
            if let Some(presence) = member.get("presence") {
               read_presence(&presence, Some(id));
            }
         }
      }
      return;
   }
   if let Some(author) = raw.get("author")
      && author.get("bot").and_then(|bot| bot.boolean()) == Some(true)
      && let Some(id) = author
         .get("id")
         .and_then(|id| id.text())
         .and_then(|id| id.parse::<u64>().ok())
   {
      STATE.with_borrow_mut(|state| {
         state.bots.insert(id);
      });
      return;
   }
   read_presence(raw, None);
}

struct PlatformIndicators;

#[sunbird_sdk::plugin(
   grants: [gateway, discord_write, http],
   description: "Shows which devices people are online from: desktop, mobile, web or console",
   version: "1.0.2",
   author: "yuax",
   tags: Hook,
   settings: Options,
)]
impl Plugin for PlatformIndicators {
   async fn init() -> Result<(), String> {
      STATE.with_borrow_mut(|state| {
         state.self_id = current_user();
      });
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      let hooks = [
         "PRESENCE_UPDATE",
         "PRESENCES_REPLACE",
         "GUILD_MEMBERS_CHUNK",
         Event::ReadySupplemental.name(),
         "GUILD_MEMBER_LIST_UPDATE",
         "SESSIONS_REPLACE",
         Event::MessageCreate.name(),
      ]
      .into_iter()
      .filter_map(|event| subscribe(Hook::MemberList.into(), event, all).ok())
      .collect();
      HOOKS.set(hooks);
      let profile = intercept_responses(Hook::ProfileBadges.into(), &Route {
         method:   Some(Method::Get),
         endpoint: Endpoint::Path(sunbird::plugin::discord::Pattern {
            prefix: "/users/".to_owned(),
            suffix: Some("/profile".to_owned()),
         }),
      });
      RESPONSES.set(vec![profile]);
      let options = Options::load();
      sync(Hook::MemberList, options.member_list);
      sync(Hook::MessageHeaders, options.message_headers);
      Ok(())
   }

   async fn gateway_event(_tag: Hook, payload: &Payload) {
      in_bulk(|| read_event(&payload.json()));
   }

   fn render(tag: Hook, id: u64) -> Option<Rendered> {
      match tag {
         Hook::MemberList => {
            render(Place {
               size: 1.0,
               top:  0.0,
            })(id)
         },
         Hook::MessageHeaders => render(HEADER)(id),
         _ => None,
      }
   }

   async fn discord_rewrite_response(
      _tag: Hook,
      request: DiscordRequest,
      status: u16,
      body: &sunbird::plugin::entities::Body,
   ) -> Option<Response> {
      if !(200..300).contains(&status) {
         return None;
      }
      if !Options::load().profile_badges {
         return None;
      }
      let text = body.text()?;
      let data = Json::parse(&text)?;
      if data.kind() != sunbird::plugin::json::Kind::Object {
         return None;
      }
      let path = request.path.as_str();
      let rest = path.strip_prefix("/users/")?;
      let (id_text, tail) = rest.split_once('/')?;
      if !tail.starts_with("profile") {
         return None;
      }
      let user_id = if id_text == "@me" {
         current_user()?
      } else {
         id_text.parse::<u64>().ok()?
      };
      let bot = data
         .get("user")
         .and_then(|user| user.get("bot"))
         .and_then(|bot| bot.boolean())
         == Some(true);
      let presence = shown(user_id, bot)?;
      let devices = presence.devices();
      let badges = devices
         .iter()
         .map(|platform| {
            Badge {
               id:              badge_id(&format!(
                  "platform-indicators:{}:{}",
                  platform_name(*platform),
                  status_name(presence.platforms[platform])
               ))
               .to_string(),
               description:     format!(
                  "{} · {}",
                  platform.label(),
                  presence.platforms[platform].label()
               ),
               icon:            format!(
                  "phx_u_{}",
                  to_hex(&asset(*platform, presence.platforms[platform]))
               ),
               simple_icon_url: asset(*platform, presence.platforms[platform]),
            }
         })
         .collect::<Vec<_>>();
      let mut items = Vec::new();
      for badge in &badges {
         if let Some(value) = Json::parse(&crate::ToJson::to_json(badge)) {
            items.push(value);
         }
      }
      if let Some(existing) = data.get("badges") {
         items.extend(existing.items());
      }
      data.set("badges", &crate::ToJson::to_json(&items));
      Some(Response {
         status,
         body: data.to_text(),
      })
   }

   async fn setting_changed(key: OptionsKey, _options: Options) {
      match key {
         OptionsKey::MemberList => sync(Hook::MemberList, Options::load().member_list),
         OptionsKey::MessageHeaders => sync(Hook::MessageHeaders, Options::load().message_headers),
         OptionsKey::IgnoreBots | OptionsKey::ShowSelf => update(),
         _ => {},
      }
   }
}

#[derive(sunbird_sdk::ToJson)]
struct Badge {
   id:              String,
   description:     String,
   icon:            String,
   simple_icon_url: String,
}

fn platform_name(platform: Platform) -> &'static str {
   match platform {
      Platform::Desktop => "desktop",
      Platform::Mobile => "mobile",
      Platform::Web => "web",
      Platform::Embedded => "embedded",
      Platform::Vr => "vr",
   }
}

fn status_name(status: Status) -> &'static str {
   match status {
      Status::Online => "online",
      Status::Idle => "idle",
      Status::DnD => "dnd",
   }
}
