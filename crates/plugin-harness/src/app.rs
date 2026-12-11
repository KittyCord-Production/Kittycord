//! A started plugin as its tests drive it.

use std::{
   env,
   process::Command,
   thread,
};

use phoenix_runtime::{
   Decoration,
   MenuTarget,
   MountSlot,
   PluginState,
   Rendered,
};
use serde::{
   Deserialize,
   Serialize,
};

use crate::{
   discord::Discord,
   recorder::{
      ACCOUNT,
      Host,
      RECORDER,
   },
   session::{
      Paths,
      Session,
   },
};

/// Names the client a child process runs a scenario as.
const AS: &str = "SUNBIRD_TEST_HOST";

/// An HTTP method of Discord's API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
   Get,
   Post,
   Put,
   Patch,
   Delete,
}

/// A request to Discord's API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Api {
   DeleteMessage {
      channel: u64,
      message: u64,
   },
   /// A message's flags edited to hide its embeds, or to show them again.
   SuppressEmbeds {
      channel:    u64,
      message:    u64,
      suppressed: bool,
   },
   /// One with no name here yet.
   Other {
      method: Method,
      path:   String,
   },
}

impl Api {
   pub(crate) fn parse(method: &str, path: &str, body: &[u8]) -> Option<Self> {
      #[derive(Deserialize)]
      struct Flags {
         flags: u64,
      }

      let method = match method {
         "GET" => Method::Get,
         "POST" => Method::Post,
         "PUT" => Method::Put,
         "PATCH" => Method::Patch,
         "DELETE" => Method::Delete,
         _ => return None,
      };
      let parts = path.trim_matches('/').split('/').collect::<Vec<&str>>();
      if let (Method::Delete, ["channels", channel, "messages", message]) = (method, &parts[..])
         && let (Ok(channel), Ok(message)) = (channel.parse(), message.parse())
      {
         return Some(Self::DeleteMessage { channel, message });
      }
      if let (Method::Patch, ["channels", channel, "messages", message]) = (method, &parts[..])
         && let (Ok(channel), Ok(message)) = (channel.parse(), message.parse())
         && let Ok(edit) = serde_json::from_slice::<Flags>(body)
      {
         return Some(Self::SuppressEmbeds {
            channel,
            message,
            suppressed: edit.flags & SUPPRESS_EMBEDS != 0,
         });
      }
      Some(Self::Other {
         method,
         path: path.to_owned(),
      })
   }
}

/// A gateway event Discord sends about a message.
#[derive(Clone, Copy, Debug)]
pub enum Event {
   MessageCreate,
   MessageUpdate,
   MessageDelete,
}

impl Event {
   const fn name(self) -> &'static str {
      match self {
         Self::MessageCreate => "MESSAGE_CREATE",
         Self::MessageUpdate => "MESSAGE_UPDATE",
         Self::MessageDelete => "MESSAGE_DELETE",
      }
   }
}

const SUPPRESS_EMBEDS: u64 = 1 << 2;

#[derive(Serialize)]
struct Embed {
   url: String,
}

#[derive(Serialize)]
struct Author {
   id:       String,
   username: String,
   bot:      bool,
}

/// A message as Discord's API and gateway spell one.
#[derive(Serialize)]
pub struct Message {
   id:         String,
   channel_id: String,
   author:     Author,
   content:    String,
   #[serde(skip_serializing_if = "Option::is_none")]
   guild_id:   Option<String>,
   #[serde(skip_serializing_if = "Option::is_none")]
   nonce:      Option<String>,
   flags:      u64,
   embeds:     Vec<Embed>,
}

impl Message {
   /// Message `id` from someone else, in channel 1.
   #[must_use]
   pub fn new(id: u64) -> Self {
      Self {
         id:         id.to_string(),
         channel_id: "1".to_owned(),
         author:     Author {
            id:       (ACCOUNT + 1).to_string(),
            username: "someone".to_owned(),
            bot:      false,
         },
         content:    String::new(),
         guild_id:   None,
         nonce:      None,
         flags:      0,
         embeds:     Vec::new(),
      }
   }

   #[must_use]
   pub fn by(mut self, user: u64) -> Self {
      self.author.id = user.to_string();
      self
   }

   #[must_use]
   pub fn in_server(mut self, server: Server) -> Self {
      self.guild_id = Some(server.0.to_string());
      self
   }

   #[must_use]
   pub fn in_channel(mut self, channel: u64) -> Self {
      self.channel_id = channel.to_string();
      self
   }

   #[must_use]
   pub fn saying(mut self, content: &str) -> Self {
      content.clone_into(&mut self.content);
      self
   }

   /// With a link's preview under it.
   #[must_use]
   pub fn embed(mut self) -> Self {
      self.embeds.push(Embed {
         url: "https://example.com/".to_owned(),
      });
      self
   }

   /// With its embeds hidden, which also drops them from the message.
   #[must_use]
   pub fn suppressed(mut self) -> Self {
      self.flags |= SUPPRESS_EMBEDS;
      self.embeds.clear();
      self
   }

   /// The snowflake the sending client made up, which dates the send.
   #[must_use]
   pub fn nonce(mut self, nonce: u64) -> Self {
      self.nonce = Some(nonce.to_string());
      self
   }

   fn json(&self) -> String {
      serde_json::to_string(self).expect("a message's fields are strings and a bool")
   }
}

/// The plugin under test, started and on.
pub struct App {
   session: Session,
   host:    Host,
}

impl App {
   /// The client the plugin runs in.
   #[must_use]
   pub const fn host(&self) -> Host {
      self.host
   }

   /// The signed-in user.
   #[must_use]
   pub const fn me(&self) -> u64 {
      ACCOUNT
   }

   /// Answers the plugin's `request` to Discord with `status` from here on.
   /// Without an answer a request fails as it does offline.
   pub fn reply(&self, request: Api, status: u16) {
      RECORDER.reply(request, status);
   }

   /// The row the plugin added to the message menu.
   ///
   /// # Panics
   ///
   /// When the plugin added none.
   #[must_use]
   pub fn action(&self) -> Action<'_> {
      let (id, label) = RECORDER.action(MenuTarget::Message).unwrap_or_else(|| {
         panic!(
            "no message menu row as {}, the plugin called:\n{}",
            self.host,
            self.session.trace().join("\n")
         )
      });
      Action {
         app: self,
         id,
         label,
      }
   }

   /// The button the plugin mounted in `slot`.
   ///
   /// # Panics
   ///
   /// When the plugin mounted none there.
   #[must_use]
   pub fn button(&self, slot: MountSlot) -> Button<'_> {
      let (id, label) = RECORDER.button(slot).unwrap_or_else(|| {
         panic!(
            "no button in {slot:?} as {}, the plugin called:\n{}",
            self.host,
            self.session.trace().join("\n")
         )
      });
      Button {
         app: self,
         id,
         label,
      }
   }

   /// A new server the account is in, with no channels.
   #[must_use]
   pub fn server(&self) -> Server {
      Server(RECORDER.discord(Discord::add_server))
   }

   /// Someone else on Discord.
   #[must_use]
   pub fn user(&self) -> User {
      User(RECORDER.discord(Discord::add_user))
   }

   /// A new DM.
   #[must_use]
   pub fn dm(&self) -> Channel {
      Channel(RECORDER.discord(|discord| discord.add_channel(None)))
   }

   /// Delivers gateway event `event` with `message`.
   ///
   /// # Panics
   ///
   /// When the Discord build has no such event.
   pub fn gateway(&self, event: Event, message: &Message) {
      let frame = format!(r#"{{"t":{:?},"d":{}}}"#, event.name(), message.json());
      assert!(
         self.session.receive(&frame).expect("the plugin settles"),
         "the Discord build has no {}",
         event.name()
      );
   }

   /// What the plugin draws at `spot` for the thing with `id`, by priority,
   /// once it has finished what drawing it started.
   ///
   /// # Panics
   ///
   /// When the plugin is still running ten seconds later.
   #[must_use]
   pub fn decorations(&self, spot: Decoration, id: u64) -> Vec<Rendered> {
      // The first draw can start work that ends in a redraw.
      drop(phoenix_runtime::wasm_decorate(spot, id));
      self.session.wait().expect("the plugin settles");
      phoenix_runtime::wasm_decorate(spot, id)
   }

   /// The requests the plugin sent to Discord's API, in order.
   #[must_use]
   pub fn requests(&self) -> Vec<Api> {
      RECORDER.requests()
   }

   /// The toasts the plugin showed, in order.
   #[must_use]
   pub fn toasts(&self) -> Vec<String> {
      RECORDER.toasts()
   }
}

/// A server the account is in.
#[derive(Clone, Copy)]
pub struct Server(u64);

impl Server {
   /// A new text channel in it.
   #[must_use]
   pub fn channel(self) -> Channel {
      Channel(RECORDER.discord(|discord| discord.add_channel(Some(self.0))))
   }

   /// `user` as a member of it, joining them first.
   pub fn member(self, user: User) -> Member {
      RECORDER.discord(|discord| discord.join(self.0, user.0));
      Member {
         server: self.0,
         user:   user.0,
      }
   }

   #[must_use]
   pub fn muted(self) -> Self {
      RECORDER.discord(|discord| discord.mute_server(self.0));
      self
   }

   /// Whether its icon shows the unread dot.
   #[must_use]
   pub fn unread(self) -> bool {
      RECORDER.discord(|discord| discord.server_unread(self.0))
   }

   /// The number on its icon's badge.
   #[must_use]
   pub fn mentions(self) -> u32 {
      RECORDER.discord(|discord| discord.server_mentions(self.0))
   }
}

/// Someone else on Discord.
#[derive(Clone, Copy)]
pub struct User(u64);

impl User {
   #[must_use]
   pub const fn id(self) -> u64 {
      self.0
   }
}

/// A user in a server.
#[derive(Clone, Copy)]
pub struct Member {
   server: u64,
   user:   u64,
}

impl Member {
   pub fn nickname(self, nick: &str) {
      RECORDER.discord(|discord| discord.nick(self.server, self.user, nick));
   }

   /// Times them out until `until`, like `2099-01-01T00:00:00.000000+00:00`.
   pub fn time_out_until(self, until: &str) {
      RECORDER.discord(|discord| discord.time_out(self.server, self.user, until));
   }
}

/// A channel or DM the account can read.
#[derive(Clone, Copy)]
pub struct Channel(u64);

impl Channel {
   #[must_use]
   pub fn muted(self) -> Self {
      RECORDER.discord(|discord| discord.mute_channel(self.0));
      self
   }

   /// Someone posts a message in it.
   pub fn message(self) {
      RECORDER.discord(|discord| discord.post(self.0, 0));
   }

   /// Someone posts a message in it that mentions the account.
   pub fn ping(self) {
      RECORDER.discord(|discord| discord.post(self.0, 1));
   }

   #[must_use]
   pub fn unread(self) -> bool {
      RECORDER.discord(|discord| discord.channel_unread(self.0))
   }
}

/// A button a plugin mounted.
pub struct Button<'app> {
   app:   &'app App,
   id:    u64,
   label: String,
}

impl Button<'_> {
   #[must_use]
   pub fn label(&self) -> &str {
      &self.label
   }

   /// Presses the button and waits for the plugin to finish with it.
   ///
   /// # Panics
   ///
   /// When the plugin is still running ten seconds later.
   pub fn press(&self) {
      phoenix_runtime::wasm_button_pressed(self.id);
      self.app.session.wait().expect("the plugin settles");
   }
}

/// A row a plugin added to the message menu.
pub struct Action<'app> {
   app:   &'app App,
   id:    u64,
   label: String,
}

impl Action<'_> {
   #[must_use]
   pub fn label(&self) -> &str {
      &self.label
   }

   /// Whether the row shows in the menu of `message`.
   ///
   /// # Panics
   ///
   /// When the plugin could not be asked.
   #[must_use]
   pub fn shown_on(&self, message: &Message) -> bool {
      phoenix_runtime::wasm_action_asked(self.id, &message.json())
         .expect("the plugin answers whether its row shows")
   }

   /// Presses the row in the menu of `message` and waits for the plugin to
   /// finish with it.
   ///
   /// # Panics
   ///
   /// When the plugin is still running ten seconds later.
   pub fn press(&self, message: &Message) {
      phoenix_runtime::wasm_action_press(self.id, None, &message.json());
      self.app.session.wait().expect("the plugin settles");
   }
}

/// Runs the body of [`scenario!`](crate::scenario) `test`, whose module is
/// named after its plugin.
///
/// The runtime starts once per process, so the test's own process only
/// starts one child per client `SUNBIRD_EVENTS` has a Discord build for,
/// each running this test alone, and the child starts the plugin and runs
/// `body`. A client the plugin's manifest leaves out is skipped.
///
/// # Panics
///
/// When `body` fails as some client, with what that child printed, or when
/// there is no client to run as.
pub fn run(test: &str, body: impl FnOnce(&App)) {
   // Without the test binary's own crate name, as the test harness spells it.
   let test = test.split_once("::").map_or(test, |(_, rest)| rest);
   let plugin = test
      .rsplit("::")
      .nth(1)
      .unwrap_or_default()
      .replace('_', "-");

   if let Some(host) = env::var(AS).ok().and_then(|host| host.parse::<Host>().ok()) {
      let paths = Paths::from_env(host).unwrap_or_else(|err| panic!("{err}"));
      let session = Session::start(&paths, host, &plugin).unwrap_or_else(|err| panic!("{err}"));
      match session.state().unwrap_or_else(|err| panic!("{err}")) {
         PluginState::Unsupported { .. } => {},
         PluginState::On => body(&App { session, host }),
         state => panic!("{plugin} did not start as {host}: {state:?}"),
      }
      return;
   }

   let this = env::current_exe().expect("the test binary has a path");
   let hosts = Paths::hosts().unwrap_or_else(|err| panic!("{err}"));
   assert!(!hosts.is_empty(), "SUNBIRD_EVENTS has no <host>.events");
   let failures = thread::scope(|scope| {
      hosts
         .into_iter()
         .map(|host| {
            let mut child = Command::new(&this);
            child
               .args([test, "--exact", "--nocapture", "--test-threads=1"])
               .env(AS, host.to_string());
            (host, scope.spawn(move || child.output()))
         })
         .collect::<Vec<_>>()
         .into_iter()
         .filter_map(|(host, child)| {
            let ran = child.join().ok()?.expect("the test binary starts");
            (!ran.status.success()).then(|| {
               format!(
                  "as {host}:\n{}",
                  String::from_utf8_lossy(&ran.stderr).trim_end()
               )
            })
         })
         .collect::<Vec<String>>()
   });
   assert!(failures.is_empty(), "{}", failures.join("\n"));
}
