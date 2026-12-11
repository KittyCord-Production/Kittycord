use std::cell::RefCell;

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
   discord::{
      Interceptor,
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
   json::{
      Kind,
      Value,
   },
   storage,
   types::Place,
   ui::{
      Action,
      Align,
      Button,
      ButtonStyle,
      Choice,
      Component,
      Dialog,
      DialogSize,
      MenuAction,
      MenuTarget,
      Mounted,
      Node,
      Select,
      SelectEntry,
      Space,
      Stack,
      UiError,
      add_menu_action,
      open_dialog,
      toast,
   },
};
use sunbird_sdk::Api;

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "hour24",
      title = "24 hour clock",
      description = "Show the time as 14:32 instead of 2:32 PM",
      default = true
   )]
   hour24: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Tag)]
enum Hook {
   Menu,
   Profile,
   Offset,
   Save,
   Clear,
   Dialog,
}

const BADGE_ID_BASE: u64 = 940_000;
const ICON: &str = "https://raw.githubusercontent.com/KittyCord-Production/Kittycord/phoenix/web/plugins/timezones/clock.png";
const OFFSETS: [i32; 33] = [
   -720, -660, -600, -540, -480, -420, -360, -300, -240, -210, -180, -120, -60, 0, 60, 120, 180,
   210, 240, 270, 300, 330, 345, 360, 390, 420, 480, 540, 570, 600, 630, 660, 720,
];
const LAST_OFFSETS: [i32; 2] = [780, 840];

struct Open {
   _dialog: Mounted,
   user:    u64,
   picked:  Option<i32>,
}

#[derive(Default)]
struct State {
   action: Option<Action>,
   routes: Option<(Interceptor, Interceptor)>,
   open:   Option<Open>,
}

thread_local! {
   static STATE: RefCell<State> = RefCell::default();
}

fn offsets() -> impl Iterator<Item = i32> {
   OFFSETS.into_iter().chain(LAST_OFFSETS)
}

fn label(minutes: i32) -> String {
   let sign = if minutes < 0 { '-' } else { '+' };
   let (hours, rest) = (minutes.abs() / 60, minutes.abs() % 60);
   match (minutes, rest) {
      (0, _) => "UTC".to_owned(),
      (_, 0) => format!("UTC{sign}{hours}"),
      _ => format!("UTC{sign}{hours}:{rest:02}"),
   }
}

fn key(user: u64) -> String {
   format!("user-{user}")
}

fn stored(user: u64) -> Option<i32> {
   storage::get(&key(user))?.parse().ok()
}

fn clock(offset: i32, hour24: bool) -> String {
   let seconds = i64::try_from(now() / 1000).unwrap_or(0) + i64::from(offset) * 60;
   let day = seconds.rem_euclid(86_400);
   let (hour, minute) = (day / 3600, day / 60 % 60);
   if hour24 {
      return format!("{hour:02}:{minute:02}");
   }
   let suffix = if hour < 12 { "AM" } else { "PM" };
   format!("{}:{minute:02} {suffix}", (hour + 11) % 12 + 1)
}

fn to_hex(text: &str) -> String {
   let mut out = String::with_capacity(text.len() * 2);
   for ch in text.chars() {
      out.push_str(&format!("{:02x}", ch as u32));
   }
   out
}

fn text_for(user: u64) -> Option<String> {
   let offset = stored(user)?;
   Some(format!(
      "Local time {} ({})",
      clock(offset, Options::load().hour24),
      label(offset)
   ))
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

fn open(user: u64) -> Result<Open, String> {
   let fail = |err: UiError| err.name().to_owned();
   let current = stored(user);
   let root = Node::create(
      Hook::Dialog.into(),
      &Component::Column(Stack {
         gap:   Space::Sm,
         align: Align::Stretch,
         wrap:  false,
      }),
   )
   .map_err(fail)?;
   let select = Node::create_select(Hook::Offset.into(), &Select {
      entries:  offsets()
         .map(|minutes| {
            SelectEntry {
               value: minutes.to_string(),
               label: label(minutes),
            }
         })
         .collect(),
      selected: Some(current.unwrap_or(0).to_string()),
   })
   .map_err(fail)?;
   root.insert(&select, None);
   let footer = Node::create(
      Hook::Dialog.into(),
      &Component::Row(Stack {
         gap:   Space::Sm,
         align: Align::Center,
         wrap:  false,
      }),
   )
   .map_err(fail)?;
   for (tag, text, style) in [
      (Hook::Clear, "Clear", ButtonStyle::Secondary),
      (Hook::Save, "Save", ButtonStyle::Primary),
   ] {
      let button = Node::create(
         tag.into(),
         &Component::Button(Button {
            label:    text.to_owned(),
            icon:     None,
            style,
            active:   false,
            disabled: false,
         }),
      )
      .map_err(fail)?;
      footer.insert(&button, None);
   }
   let dialog = open_dialog(
      &Dialog {
         title:    "Set timezone".to_owned(),
         subtitle: Some("Pick their UTC offset. Daylight saving time is not adjusted.".to_owned()),
         size:     DialogSize::Small,
      },
      &root,
      Some(&footer),
   )
   .map_err(fail)?;
   Ok(Open {
      _dialog: dialog,
      user,
      picked: Some(current.unwrap_or(0)),
   })
}

struct Timezones;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [discord_write],
   description: "Note someone's timezone and see their local time on their profile",
   version: "0.1.0",
   author: "Kittycord",
   tags: Hook,
   settings: Options,
)]
impl Plugin for Timezones {
   async fn init() -> Result<(), String> {
      let row = MenuAction {
         row:         Choice {
            label:  "Set timezone".to_owned(),
            icon:   None,
            danger: false,
         },
         priority:    0,
         conditional: false,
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
         state.action = Some(action);
         state.routes = Some((profile, badges));
      });
      Ok(())
   }

   async fn menu_action(_tag: Hook, _child: Option<u32>, _target: MenuTarget, id: u64) {
      match open(id) {
         Ok(open) => STATE.with_borrow_mut(|state| state.open = Some(open)),
         Err(err) => toast(&format!("Could not open the dialog ({err}).")),
      }
   }

   async fn ui_event(tag: Hook, event: Event, _place: Place) {
      match (tag, event) {
         (Hook::Offset, Event::Input(value)) => {
            STATE.with_borrow_mut(|state| {
               if let Some(open) = state.open.as_mut() {
                  open.picked = value.parse().ok();
               }
            });
         },
         (Hook::Save, Event::Press) => {
            let Some((user, picked)) = STATE
               .with_borrow_mut(|state| state.open.take().map(|open| (open.user, open.picked)))
            else {
               return;
            };
            if let Some(offset) = picked {
               match storage::set(&key(user), &offset.to_string()) {
                  Ok(()) => toast("Timezone saved."),
                  Err(_) => toast("Could not save the timezone."),
               }
            }
         },
         (Hook::Clear, Event::Press) => {
            if let Some(open) = STATE.with_borrow_mut(|state| state.open.take()) {
               storage::delete(&key(open.user));
               toast("Timezone cleared.");
            }
         },
         (Hook::Dialog, Event::Dismissed) => STATE.with_borrow_mut(|state| state.open = None),
         _ => {},
      }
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
            let text = text_for(id)?;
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
            let text = text_for(id)?;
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
