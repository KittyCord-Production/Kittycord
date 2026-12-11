use std::{
   cell::RefCell,
   collections::HashMap,
};

use sunbird::plugin::{
   discord::get,
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   json::{
      Kind,
      Value,
   },
   log::{
      Level,
      write,
   },
   types::Icon,
   ui::{
      Action,
      Choice,
      Component,
      Image,
      MenuAction,
      MenuTarget,
      Mounted,
      Node,
      add_menu_action,
      open_page,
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
   CallCreate,
   Menu,
   Page,
}

/// Where someone is streaming. A DM call has no server.
#[derive(Clone, Copy)]
struct Stream {
   guild:   Option<u64>,
   channel: u64,
}

impl Stream {
   fn key(self, user: u64) -> String {
      match self.guild {
         Some(guild) => format!("guild:{guild}:{}:{user}", self.channel),
         None => format!("call:{}:{user}", self.channel),
      }
   }
}

#[derive(Default)]
struct State {
   hooks:   Vec<Subscription>,
   action:  Option<Action>,
   streams: HashMap<u64, Stream>,
   page:    Option<Mounted>,
}

thread_local! {
   static STATE: RefCell<State> = RefCell::default();
}

impl State {
   /// Reads voice states wherever a payload carries them: a bare state, a
   /// `voice_states` list, a list of either, or a `guilds` list of those.
   fn read(&mut self, json: &Value, guild: Option<u64>) {
      match json.kind() {
         Kind::Array => {
            for item in json.items() {
               self.read(&item, guild);
            }
         },
         Kind::Object => {
            let guild = id(json, "guild_id").or_else(|| id(json, "id")).or(guild);
            if let Some(user) = id(json, "user_id") {
               self.track(user, json, guild);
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

   fn track(&mut self, user: u64, state: &Value, guild: Option<u64>) {
      let streaming = state.get("self_stream").and_then(|flag| flag.boolean()) == Some(true);
      match id(state, "channel_id") {
         Some(channel) if streaming => {
            self.streams.insert(user, Stream { guild, channel });
         },
         _ => {
            self.streams.remove(&user);
         },
      }
   }
}

fn id(json: &Value, key: &str) -> Option<u64> {
   json.get(key)?.unsigned()
}

/// Asks Discord for the frame it keeps of a stream, which is what its own
/// stream tiles show, and opens it in a page sized for it.
async fn show(user: u64) {
   let Some(stream) = STATE.with_borrow(|state| state.streams.get(&user).copied()) else {
      return;
   };
   let response = match get(format!("/streams/{}/preview", stream.key(user))).await {
      Ok(response) => response,
      Err(err) => {
         toast(&format!("Stream preview: {}", err.name()));
         return;
      },
   };
   if response.status == 404 {
      toast("This stream has no preview yet");
      return;
   }
   let url = (response.status == 200)
      .then(|| Value::parse(&response.body))
      .flatten()
      .and_then(|body| body.get("url")?.text());
   let Some(url) = url else {
      toast(&format!("Stream preview: HTTP {}", response.status));
      return;
   };
   let image = Component::Image(Image {
      url,
      width: 960,
      height: 540,
   });
   let page = Node::create(Hook::Page.into(), &image)
      .ok()
      .and_then(|root| open_page("Stream Preview", &root).ok());
   match page {
      Some(page) => STATE.with_borrow_mut(|state| state.page = Some(page)),
      None => write(Level::Warn, "the stream preview page did not open"),
   }
}

struct BiggerStreamPreview;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [gateway, discord_read],
   description: "Opens the preview of someone's stream full size from the menu on them (Desktop)",
   version: "1.0.0",
   author: "amaanq",
   tags: Hook,
)]
impl Plugin for BiggerStreamPreview {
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
         (Hook::CallCreate, Event::CallCreate.name()),
      ] {
         match subscribe(hook.into(), event, all) {
            Ok(subscription) => hooks.push(subscription),
            Err(err) => write(Level::Warn, &format!("{event} is not tracked: {err:?}")),
         }
      }
      let row = MenuAction {
         row:         Choice {
            label:  "View Stream Preview".to_owned(),
            icon:   Some(Icon::Mana("ScreenArrow".to_owned())),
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
               state.streams.clear();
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
                  state.streams.remove(&user);
               }
            },
            _ => state.read(&json, None),
         }
      });
   }

   fn menu_action_visible(_tag: Hook, target: MenuTarget, id: u64) -> bool {
      target == MenuTarget::User && STATE.with_borrow(|state| state.streams.contains_key(&id))
   }

   async fn menu_action(_tag: Hook, _child: Option<u32>, _target: MenuTarget, id: u64) {
      show(id).await;
   }
}
