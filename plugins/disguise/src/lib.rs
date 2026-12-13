mod swap;

use std::{
   cell::RefCell,
   collections::HashMap,
};

use exports::sunbird::plugin::{
   rewrite_handler,
   ui_handler::Event,
};
use sunbird::plugin::{
   discord::{
      Method,
      Request as DiscordRequest,
      Response,
      Route,
      get,
   },
   discord_write::intercept_responses,
   entities::Body,
   gateway::{
      Filter,
      Payload,
      Subscription,
   },
   host::current_user,
   json::{
      Kind as JsonKind,
      Value,
   },
   rewrite::intercept,
   settings::{
      self,
      Kind,
      Spec,
   },
   storage,
   stores::{
      Cell,
      sql,
   },
   types::{
      Icon,
      Place,
   },
   ui::{
      Action,
      Align,
      Button,
      ButtonStyle,
      Choice,
      Component,
      Dialog,
      DialogSize,
      Image,
      Input,
      InputStyle,
      MenuAction,
      MenuTarget,
      Mounted,
      Node,
      Scroll,
      Space,
      Stack,
      Text,
      TextStyle,
      add_menu_action,
      open_dialog,
      toast,
   },
};
use sunbird_sdk::{
   Api,
   Event as SdkEvent,
};

use swap::{
   BLANK_FIELDS,
   Cover,
   json_text,
   swap_user,
};

const STORED: &str = "disguises";
const SHOW_KEY: &str = "show";
const DIALOG: u32 = 1;
const FIELD: u32 = 2;
const SAVE: u32 = 3;
const REMOVE: u32 = 4;
const CANCEL: u32 = 5;
const LIST_DIALOG: u32 = 6;
const MENU: u32 = 10;
const FIRST_ROW: u32 = 100;

#[derive(Clone, PartialEq, Eq, Debug, sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
struct Stored {
   user: u64,
   nick: String,
   blob: String,
}

struct OpenDialog {
   _dialog: Mounted,
   user:    u64,
   text:    String,
   hint:    Node,
   note:    String,
}

struct OpenList {
   _dialog: Mounted,
   ids:     Vec<u64>,
}

#[derive(Default)]
struct Held {
   _hooks:     Vec<Subscription>,
   _menu:      Option<Action>,
   _responses: Vec<sunbird::plugin::discord::Interceptor>,
   map:        HashMap<u64, Cover>,
   stored:     Vec<Stored>,
   open:       Option<OpenDialog>,
   list:       Option<OpenList>,
}

thread_local! {
   static HELD: RefCell<Held> = RefCell::default();
}

const fn stack(gap: Space, align: Align) -> Stack {
   Stack {
      gap,
      align,
      wrap: false,
   }
}

fn make(tag: u32, component: &Component) -> Result<Node, String> {
   Node::create(tag, component).map_err(|err| err.name().to_owned())
}

fn text_node(tag: u32, value: &str, style: TextStyle) -> Result<Node, String> {
   make(
      tag,
      &Component::Text(Text {
         value: value.to_owned(),
         style,
         color: None,
      }),
   )
}

fn button_node(tag: u32, label: &str, style: ButtonStyle) -> Result<Node, String> {
   make(
      tag,
      &Component::Button(Button {
         label:    label.to_owned(),
         icon:     None,
         style,
         active:   false,
         disabled: false,
      }),
   )
}

fn display(cover: &Cover) -> String {
   if !cover.global.is_empty() {
      cover.global.clone()
   } else if !cover.username.is_empty() {
      cover.username.clone()
   } else {
      cover.id.clone()
   }
}

fn parse_id(text: &str) -> Option<u64> {
   let trimmed = text.trim();
   ((17..=20).contains(&trimmed.len()) && trimmed.chars().all(|ch| ch.is_ascii_digit()))
      .then_some(trimmed)
      .and_then(|digits| digits.parse().ok())
}

fn cover_from_json(user: &Value) -> Cover {
   let id = user
      .get("id")
      .and_then(|id| id.unsigned())
      .map(|number| number.to_string())
      .or_else(|| user.get("id").and_then(|id| id.text()))
      .unwrap_or_default();
   let username = user
      .get("username")
      .and_then(|value| value.text())
      .unwrap_or_default();
   let global = user
      .get("global_name")
      .and_then(|value| value.text())
      .unwrap_or_default();
   let avatar = user
      .get("avatar")
      .and_then(|value| value.text())
      .unwrap_or_default();
   let banner = user
      .get("banner")
      .and_then(|value| value.text())
      .unwrap_or_default();
   let skin = BLANK_FIELDS
      .iter()
      .map(|field| {
         let raw = if *field == "banner" {
            if banner.is_empty() {
               "null".to_owned()
            } else {
               json_text(&banner)
            }
         } else {
            user.get(field)
               .map(|value| value.to_text())
               .unwrap_or_else(|| "null".to_owned())
         };
         (*field, raw)
      })
      .collect();
   Cover {
      id,
      username,
      global,
      avatar,
      banner,
      nick: String::new(),
      skin,
   }
}

fn cover_blob(cover: &Cover) -> String {
   let mut parts = vec![
      format!("\"id\":{}", json_text(&cover.id)),
      format!("\"username\":{}", json_text(&cover.username)),
      format!("\"global_name\":{}", json_text(&cover.global)),
      format!(
         "\"avatar\":{}",
         if cover.avatar.is_empty() {
            "null".to_owned()
         } else {
            json_text(&cover.avatar)
         }
      ),
      format!(
         "\"banner\":{}",
         if cover.banner.is_empty() {
            "null".to_owned()
         } else {
            json_text(&cover.banner)
         }
      ),
   ];
   for (field, text) in &cover.skin {
      if *field != "banner" {
         parts.push(format!("\"{field}\":{text}"));
      }
   }
   format!("{{{}}}", parts.join(","))
}

fn avatar_url(cover: &Cover) -> String {
   if !cover.avatar.is_empty() {
      return format!(
         "https://cdn.discordapp.com/avatars/{}/{}.png?size=80",
         cover.id, cover.avatar
      );
   }
   let slot = cover
      .id
      .parse::<u64>()
      .map_or(0, |number| (number >> 22) % 6);
   format!("https://cdn.discordapp.com/embed/avatars/{slot}.png")
}

fn persist() -> bool {
   let stored = HELD.with_borrow(|held| held.stored.clone());
   storage::set(STORED, &stored.to_json()).is_ok()
}

async fn cached_user(id: u64) -> Option<Value> {
   let rows = sql(
      "SELECT CAST(v AS TEXT) AS v FROM users WHERE k = ? LIMIT 1".to_owned(),
      vec![format!("{id:020}")],
   )
   .await
   .ok()?;
   let text = match rows.rows.first()?.first()? {
      Cell::Text(text) => text.clone(),
      Cell::Blob(bytes) => String::from_utf8(bytes.clone()).ok()?,
      _ => return None,
   };
   Value::parse(&text)
}

async fn resolve_cover(id: u64) -> Option<Cover> {
   let wanted = id.to_string();
   if let Some(cover) = HELD.with_borrow(|held| {
      held.map
         .values()
         .find(|cover| cover.id == wanted)
         .cloned()
   }) {
      return Some(cover);
   }
   if let Some(user) = cached_user(id).await {
      let cover = cover_from_json(&user);
      if !cover.username.is_empty() {
         return Some(cover);
      }
   }
   let response = get(format!(
      "/users/{id}/profile?with_mutual_guilds=false&with_mutual_friends=false"
   ))
   .await
   .ok()?;
   if response.status != 200 {
      return None;
   }
   let body = Value::parse(&response.body)?;
   let user = body.get("user")?;
   let cover = cover_from_json(&user);
   (!cover.username.is_empty()).then_some(cover)
}

async fn preview_name(id: u64) -> Option<String> {
   let wanted = id.to_string();
   if let Some(cover) = HELD.with_borrow(|held| {
      held.map
         .values()
         .find(|cover| cover.id == wanted)
         .cloned()
   }) {
      return Some(display(&cover));
   }
   let user = cached_user(id).await?;
   let cover = cover_from_json(&user);
   (!cover.username.is_empty()).then_some(display(&cover))
}

fn user_id_of(value: &Value) -> Option<u64> {
   value.get("id").and_then(|id| id.unsigned())
}

fn disguise_user(value: &Value, cover: &Cover) {
   let Some(swapped) = Value::parse(&swap_user(&value.to_text(), cover)) else {
      return;
   };
   for (key, field) in swapped.entries() {
      value.set(&key, &field.to_text());
   }
   if value.get("guild_member_avatars").is_some() {
      value.set("guild_member_avatars", "{}");
   }
}

fn walk(value: &Value, map: &HashMap<u64, Cover>, me: Option<u64>) {
   match value.kind() {
      JsonKind::Array => {
         for item in value.items() {
            walk(&item, map, me);
         }
      },
      JsonKind::Object => {
         let owner = user_id_of(value)
            .or_else(|| value.get("user").and_then(|user| user_id_of(&user)))
            .or_else(|| value.get("user_id").and_then(|id| id.unsigned()));
         if let Some(owner_id) = owner
            && Some(owner_id) != me
            && map.contains_key(&owner_id)
         {
            if value.get("activities").is_some() {
               value.set("activities", "[]");
            }
            if value.get("nick").is_some() {
               value.set("nick", &json_text(""));
            }
         }
         if let Some(id) = user_id_of(value)
            && Some(id) != me
            && value.get("username").is_some()
            && let Some(cover) = map.get(&id)
         {
            disguise_user(value, cover);
         }
         for (_key, child) in value.entries() {
            walk(&child, map, me);
         }
      },
      _ => {},
   }
}

fn blank_profile(value: &Value, cover: &Cover) {
   for (field, text) in &cover.skin {
      if value.get(field).is_some() {
         value.set(field, text);
      }
   }
   for field in ["premium_since", "premium_guild_since"] {
      if value.get(field).is_some() {
         value.set(field, "null");
      }
   }
   if value.get("badges").is_some() {
      value.set("badges", "[]");
   }
   value.remove("legacy_username");
}

fn profile_user_id(path: &str, me: Option<u64>) -> Option<u64> {
   let rest = path.strip_prefix("/users/")?;
   let head = rest.split('/').next()?;
   if head == "@me" {
      me
   } else {
      head.parse().ok()
   }
}

fn open_edit(user: u64) -> Result<(), String> {
   if HELD.with_borrow(|held| held.open.is_some()) {
      return Ok(());
   }
   let existing = HELD.with_borrow(|held| held.map.get(&user).cloned());
   let note = match &existing {
      Some(cover) => format!("Currently disguised as {}.", display(cover)),
      None => "Paste the ID of the account this person should look like.".to_owned(),
   };
   let root = make(
      DIALOG,
      &Component::Column(stack(Space::Sm, Align::Stretch)),
   )?;
   root.insert(
      &text_node(DIALOG, "Cover account", TextStyle::Label)?,
      None,
   );
   let input = make(
      FIELD,
      &Component::Input(Input {
         initial: existing
            .as_ref()
            .map_or_else(String::new, |cover| cover.id.clone()),
         placeholder: "Paste an account ID".to_owned(),
         style: InputStyle::Plain,
         multiline: false,
      }),
   )?;
   root.insert(&input, None);
   let hint = text_node(DIALOG, &note, TextStyle::Muted)?;
   root.insert(&hint, None);
   let footer = make(
      DIALOG,
      &Component::Row(stack(Space::Sm, Align::Center)),
   )?;
   if existing.is_some() {
      footer.insert(
         &button_node(REMOVE, "Remove disguise", ButtonStyle::Secondary)?,
         None,
      );
   }
   footer.insert(
      &button_node(CANCEL, "Cancel", ButtonStyle::Secondary)?,
      None,
   );
   footer.insert(
      &button_node(SAVE, "Save", ButtonStyle::Primary)?,
      None,
   );
   let dialog = open_dialog(
      &Dialog {
         title:    "Disguise as...".to_owned(),
         subtitle: Some("Only changes what you see on this device.".to_owned()),
         size:     DialogSize::Small,
      },
      &root,
      Some(&footer),
   )
   .map_err(|err| err.name().to_owned())?;
   HELD.with_borrow_mut(|held| {
      held.open = Some(OpenDialog {
         _dialog: dialog,
         user,
         text: existing
            .as_ref()
            .map_or_else(String::new, |cover| cover.id.clone()),
         hint,
         note,
      });
   });
   Ok(())
}

fn close_edit() {
   HELD.with_borrow_mut(|held| held.open = None);
}

async fn save_edit() {
   let Some((user, text)) = HELD.with_borrow(|held| {
      held.open
         .as_ref()
         .map(|open| (open.user, open.text.clone()))
   }) else {
      return;
   };
   let Some(template) = parse_id(&text) else {
      toast("That is not a valid account ID.");
      return;
   };
   if template == user {
      toast("Pick a different account than the person you are hiding.");
      return;
   }
   if Some(template) == current_user() {
      toast("You cannot disguise yourself.");
      return;
   }
   let Some(cover) = resolve_cover(template).await else {
      toast("Could not find that account.");
      return;
   };
   let blob = cover_blob(&cover);
   HELD.with_borrow_mut(|held| {
      held.stored.retain(|item| item.user != user);
      held.stored.push(Stored {
         user,
         nick: String::new(),
         blob,
      });
      held.map.insert(user, cover.clone());
      held.open = None;
   });
   if persist() {
      toast(&format!("Disguised as {}.", display(&cover)));
   } else {
      toast("Could not save the disguise.");
   }
}

fn remove_edit() {
   let Some(user) = HELD.with_borrow(|held| held.open.as_ref().map(|open| open.user)) else {
      return;
   };
   HELD.with_borrow_mut(|held| {
      held.stored.retain(|item| item.user != user);
      held.map.remove(&user);
      held.open = None;
   });
   if persist() {
      toast("Disguise removed.");
   } else {
      toast("Could not save the disguise.");
   }
}

async fn field_input(value: String) {
   let note = {
      let Some(open) = HELD.with_borrow(|held| {
         held.open
            .as_ref()
            .map(|open| (open.note.clone(), value.clone()))
      }) else {
         return;
      };
      HELD.with_borrow_mut(|held| {
         if let Some(open) = held.open.as_mut() {
            open.text = value.clone();
         }
      });
      if value.trim().is_empty() {
         Some(open.0)
      } else if let Some(id) = parse_id(&value) {
         match preview_name(id).await {
            Some(name) => Some(format!("Looks like {name}.")),
            None => Some("Press Save to load this account.".to_owned()),
         }
      } else {
         None
      }
   };
   if let Some(note) = note {
      HELD.with_borrow_mut(|held| {
         if let Some(open) = held.open.as_mut() {
            let _ = open.hint.update(&Component::Text(Text {
               value: note,
               style: TextStyle::Muted,
               color: None,
            }));
         }
      });
   }
}

fn open_list() -> Result<(), String> {
   if HELD.with_borrow(|held| held.list.is_some()) {
      return Ok(());
   }
   let mut entries: Vec<(u64, Cover)> = HELD
      .with_borrow(|held| held.map.iter().map(|(user, cover)| (*user, cover.clone())).collect());
   entries.sort_by_key(|left| display(&left.1).to_lowercase());
   let root = make(
      LIST_DIALOG,
      &Component::Column(stack(Space::Md, Align::Stretch)),
   )?;
   let scroll = make(
      0,
      &Component::Scroll(Scroll {
         max_height: Some(480),
         columns:    1,
      }),
   )?;
   let list = make(
      0,
      &Component::Column(stack(Space::Md, Align::Stretch)),
   )?;
   if entries.is_empty() {
      list.insert(
         &text_node(
            0,
            "No disguises yet. Right click a person and choose Disguise as... to hide who they are.",
            TextStyle::Muted,
         )?,
         None,
      );
   }
   for (index, (_user, cover)) in entries.iter().enumerate() {
      let row = make(
         0,
         &Component::Row(stack(Space::Md, Align::Center)),
      )?;
      row.insert(
         &make(
            0,
            &Component::Image(Image {
               url:    avatar_url(cover),
               width:  40,
               height: 40,
            }),
         )?,
         None,
      );
      let details = make(
         0,
         &Component::Column(stack(Space::Xs, Align::Start)),
      )?;
      details.insert(&text_node(0, &display(cover), TextStyle::Heading)?, None);
      if !cover.username.is_empty() {
         details.insert(
            &text_node(0, &format!("@{}", cover.username), TextStyle::Muted)?,
            None,
         );
      }
      row.insert(&details, None);
      let slot = u32::try_from(index).unwrap_or(0);
      row.insert(
         &button_node(FIRST_ROW + slot, "Change", ButtonStyle::Secondary)?,
         None,
      );
      list.insert(&row, None);
   }
   scroll.insert(&list, None);
   root.insert(&scroll, None);
   let dialog = open_dialog(
      &Dialog {
         title:    "Disguised people".to_owned(),
         subtitle: None,
         size:     DialogSize::Medium,
      },
      &root,
      None,
   )
   .map_err(|err| err.name().to_owned())?;
   HELD.with_borrow_mut(|held| {
      held.list = Some(OpenList {
         _dialog: dialog,
         ids: entries.into_iter().map(|(user, _cover)| user).collect(),
      });
   });
   Ok(())
}

fn list_row(tag: u32) {
   let Some(slot) = tag.checked_sub(FIRST_ROW) else {
      return;
   };
   let Some(user) = HELD.with_borrow(|held| {
      held.list
         .as_ref()
         .and_then(|open| open.ids.get(usize::try_from(slot).ok()?).copied())
   }) else {
      return;
   };
   HELD.with_borrow_mut(|held| held.list = None);
   if let Err(err) = open_edit(user) {
      toast(&format!("Could not open the dialog ({err})."));
   }
}

struct Disguise;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [gateway, rewrite, discord_write],
   description: "Make chosen people look like someone else on your screen only. Name, avatar and profile are swapped locally",
   version: "0.1.0",
   author: "Kittycord",
)]
impl Plugin for Disguise {
   async fn init() -> Result<(), String> {
      settings::define(&[Spec {
         key:         SHOW_KEY.to_owned(),
         title:       "Disguised people".to_owned(),
         description: Some(
            "Lists the people you disguised on this device. Only the cover identity is shown."
               .to_owned(),
         ),
         kind:        Kind::Button(None),
      }]);
      let stored = storage::get(STORED)
         .and_then(|raw| Vec::<Stored>::parse(&raw))
         .unwrap_or_default();
      let mut map: HashMap<u64, Cover> = HashMap::new();
      for item in &stored {
         if let Some(blob) = Value::parse(&item.blob) {
            let cover = cover_from_json(&blob);
            if !cover.username.is_empty() || !cover.global.is_empty() {
               map.insert(item.user, cover);
            }
         }
      }
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      let mut hooks = Vec::new();
      for name in [
         SdkEvent::Ready.name(),
         SdkEvent::ReadySupplemental.name(),
         "INITIAL_GUILD",
         SdkEvent::GuildCreate.name(),
         SdkEvent::MessageCreate.name(),
         SdkEvent::MessageUpdate.name(),
         "GUILD_MEMBER_ADD",
         "GUILD_MEMBER_UPDATE",
         "GUILD_MEMBERS_CHUNK",
         "GUILD_MEMBER_LIST_UPDATE",
         "PRESENCE_UPDATE",
         "PRESENCES_REPLACE",
         "THREAD_MEMBERS_UPDATE",
         SdkEvent::ChannelCreate.name(),
         SdkEvent::ChannelUpdate.name(),
         SdkEvent::RelationshipAdd.name(),
         SdkEvent::RelationshipUpdate.name(),
      ] {
         hooks.push(intercept(0, name, all)?);
      }
      for name in [
         "TYPING_START",
         "VOICE_STATE_UPDATE",
         "VOICE_STATE_UPDATE_BATCH",
         "RELATIONSHIP_REMOVE",
         "CALL_CREATE",
         "CALL_UPDATE",
      ] {
         if let Ok(hook) = intercept(0, name, all) {
            hooks.push(hook);
         }
      }
      let row = MenuAction {
         row:         Choice {
            label:  "Disguise as...".to_owned(),
         icon:   Some(Icon::Mana("Shield".to_owned())),
         danger: false,
         },
         priority:    0,
         conditional: true,
         children:    Vec::new(),
      };
      let action = add_menu_action(MENU, MenuTarget::User, &row)
         .map_err(|err| format!("no menu row on people: {}", err.name()))?;
      let responses = [
         (Method::Get, Api::Messages.into()),
         (Method::Post, Api::Messages.into()),
         (Method::Get, Api::Message.into()),
         (Method::Patch, Api::Message.into()),
         (Method::Get, Api::Profile.into()),
         (Method::Get, Api::Relationships.into()),
         (Method::Get, Api::Search.into()),
         (Method::Get, Api::Pins.into()),
      ]
      .into_iter()
      .map(|(method, endpoint)| {
         intercept_responses(
            0,
            &Route {
               method: Some(method),
               endpoint,
            },
         )
      })
      .collect::<Vec<_>>();
      HELD.with_borrow_mut(|held| {
         held._hooks = hooks;
         held._menu = Some(action);
         held._responses = responses;
         held.map = map;
         held.stored = stored;
      });
      Ok(())
   }

   fn rewrite(_tag: u32, payload: &Payload) -> rewrite_handler::Verdict {
      if HELD.with_borrow(|held| held.map.is_empty()) {
         return rewrite_handler::Verdict::Keep;
      }
      let json = payload.json();
      let me = current_user();
      HELD.with_borrow(|held| walk(&json, &held.map, me));
      rewrite_handler::Verdict::Keep
   }

   async fn discord_rewrite_response(
      _tag: u32,
      request: DiscordRequest,
      status: u16,
      body: &Body,
   ) -> Option<Response> {
      if !(200..300).contains(&status) {
         return None;
      }
      if HELD.with_borrow(|held| held.map.is_empty()) {
         return None;
      }
      let json = body.json()?;
      let me = current_user();
      HELD.with_borrow(|held| walk(&json, &held.map, me));
      if let Some(id) = profile_user_id(&request.path, me)
         && let Some(cover) = HELD.with_borrow(|held| held.map.get(&id).cloned())
      {
         blank_profile(&json, &cover);
      }
      None
   }

   fn menu_action_visible(tag: u32, target: MenuTarget, id: u64) -> bool {
      tag == MENU && target == MenuTarget::User && current_user() != Some(id)
   }

   async fn menu_action(tag: u32, _child: Option<u32>, _target: MenuTarget, id: u64) {
      if tag != MENU {
         return;
      }
      if let Err(err) = open_edit(id) {
         toast(&format!("Could not open the dialog ({err})."));
      }
   }

   async fn setting_pressed(key: String) {
      if key == SHOW_KEY
         && let Err(err) = open_list()
      {
         toast(&format!("Could not open disguised people ({err})."));
      }
   }

   async fn ui_event(tag: u32, event: Event, _place: Place) {
      match event {
         Event::Input(value) if tag == FIELD => field_input(value).await,
         Event::Press if tag == SAVE => save_edit().await,
         Event::Press if tag == REMOVE => remove_edit(),
         Event::Press if tag == CANCEL => close_edit(),
         Event::Press if tag >= FIRST_ROW => list_row(tag),
         Event::Dismissed if tag == DIALOG => close_edit(),
         Event::Dismissed if tag == LIST_DIALOG => {
            HELD.with_borrow_mut(|held| held.list = None);
         },
         _ => {},
      }
   }
}
