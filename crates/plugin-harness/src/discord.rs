//! The servers and channels the signed-in account sees, answering
//! libdiscord's read state commands the way Discord 0.1.0.2498 does.
//!
//! `list_unread_channels` leaves out a muted channel and every channel of a
//! muted server, pinged or not, while `list_guilds` still counts their
//! mentions and `ack_guilds` clears them.
//!
//! What the account sees is also what the plugins' SQL finds in its cache
//! ([`Discord::save`]).
//!
//! The replies are the structs a real client's replies are checked against
//! ([`Reply::check`]), so this Discord cannot drift from a pinned build's
//! shapes unseen.

use std::{
   borrow::Cow,
   collections::BTreeSet,
   fmt,
   iter,
   path::Path,
   str::FromStr,
};

use base64::{
   Engine,
   engine::general_purpose::STANDARD,
};
use phoenix_runtime::store::StoreError;
use serde::{
   Deserialize,
   Serialize,
};

use crate::{
   cache::{
      self,
      Row,
      Table,
   },
   recorder::ACCOUNT,
};

#[derive(Default)]
struct Channel {
   unread:   bool,
   muted:    bool,
   mentions: u32,
}

struct Server {
   name:     String,
   muted:    bool,
   channels: Vec<u64>,
   members:  Vec<(u64, Member)>,
   /// How many members it has, and how many of them are online.
   counts:   (u64, u64),
}

#[derive(Default)]
struct Member {
   nick:      Option<String>,
   /// When their timeout ends, as Discord stamps it.
   timed_out: Option<String>,
}

/// A device the account is signed in on, as Discord's device list has it.
/// Discord leaves out what it does not know, here the empty ones.
#[derive(Clone, Copy, Serialize)]
pub struct Device {
   #[serde(skip_serializing_if = "str::is_empty")]
   pub os:     &'static str,
   #[serde(rename = "platform", skip_serializing_if = "str::is_empty")]
   pub client: &'static str,
   #[serde(rename = "location", skip_serializing_if = "str::is_empty")]
   pub place:  &'static str,
}

/// The username `user` gets.
pub fn username(user: u64) -> String {
   format!("user{user}")
}

/// Ids count up from here, clear of the ones tests make up.
const FIRST: u64 = 1_000_000;

#[derive(Default)]
pub struct Discord {
   servers:   Vec<(u64, Server)>,
   channels:  Vec<(u64, Channel)>,
   users:     Vec<u64>,
   /// The display names of the users who set one.
   shown_as:  Vec<(u64, String)>,
   /// The channel on screen.
   open:      Option<u64>,
   /// The other devices the account is signed in on.
   devices:   Vec<Device>,
   /// The URLs of the account's favorite GIFs, in the picker's order.
   favorites: Vec<String>,
   /// The friends who are online.
   online:    Vec<u64>,
   /// Others do not see what the account plays.
   hidden:    bool,
   /// The language Discord is set to, American English when empty.
   language:  String,
   /// The messages a channel shows, oldest first.
   said:      Vec<Said>,
   last_said: u64,
   /// The users the account blocks.
   blocked:   Vec<u64>,
}

struct Said {
   id:      u64,
   channel: u64,
   author:  u64,
   content: String,
   edited:  bool,
}

#[derive(Serialize, Deserialize)]
struct Guild<'discord> {
   id:       String,
   #[serde(borrow)]
   name:     Cow<'discord, str>,
   unread:   bool,
   mentions: u32,
}

#[derive(Serialize, Deserialize)]
struct Unread {
   channel_id: String,
   guild_id:   Option<String>,
   mentions:   u32,
}

#[derive(Serialize, Deserialize)]
struct MuteState {
   muted:   bool,
   expired: bool,
}

#[derive(Serialize, Deserialize)]
struct MuteSettings {
   state: MuteState,
}

/// What `get_locale` answers.
#[derive(Serialize, Deserialize)]
struct Locale {
   locale: String,
}

/// A server as `GET /users/@me/guilds?with_counts=true` lists one.
#[derive(Serialize)]
struct Counted {
   id:                         String,
   approximate_member_count:   u64,
   approximate_presence_count: u64,
}

/// The settings `get_settings` answers with that this Discord plays.
#[derive(Serialize, Deserialize)]
struct Settings {
   show_current_game: bool,
}

/// A friend as `list_relationships` lists one.
#[derive(Serialize, Deserialize)]
struct Relationship {
   user_id: String,
   name:    String,
   status:  String,
}

#[derive(Deserialize)]
enum SettingKey {
   #[serde(rename = "status.show_current_game")]
   ShowCurrentGame,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum RelationshipFilter {
   Online,
}

/// The requests this Discord plays, as libdiscord spells them.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Command {
   ListGuilds,
   ListUnreadChannels,
   GuildMuteSettings { guild_id: String },
   AckGuilds { guild_ids: Vec<String> },
   GetLocale,
   GetSettings,
   SetSetting { key: SettingKey, value: bool },
   ListRelationships { filter: RelationshipFilter },
}

/// A command whose reply this Discord plays.
#[derive(Clone, Copy, Debug)]
pub enum Reply {
   ListGuilds,
   ListUnreadChannels,
   GuildMuteSettings,
   GetSettings,
   ListRelationships,
   GetLocale,
}

impl FromStr for Reply {
   type Err = ();

   fn from_str(name: &str) -> Result<Self, ()> {
      match name {
         "list_guilds" => Ok(Self::ListGuilds),
         "list_unread_channels" => Ok(Self::ListUnreadChannels),
         "guild_mute_settings" => Ok(Self::GuildMuteSettings),
         "get_settings" => Ok(Self::GetSettings),
         "get_locale" => Ok(Self::GetLocale),
         "list_relationships" => Ok(Self::ListRelationships),
         _ => Err(()),
      }
   }
}

/// What a client wraps a command's reply in.
#[derive(Deserialize)]
struct Answer<T> {
   ok: T,
}

impl Reply {
   /// Checks `reply`, a real client's whole answer to this command, against
   /// the struct this Discord answers with. Returns the fields the client
   /// sends that the struct lacks, with `*` for a list's items.
   ///
   /// # Errors
   ///
   /// When the reply no longer parses as the struct, so a field this Discord
   /// plays is gone, renamed or of another type.
   pub fn check(self, reply: &str) -> Result<BTreeSet<String>, Drift> {
      let mut extra = BTreeSet::new();
      let mut seen = |path: serde_ignored::Path<'_>| {
         let path = path
            .to_string()
            .split('.')
            .map(|part| {
               if part.bytes().all(|byte| byte.is_ascii_digit()) {
                  "*"
               } else {
                  part
               }
            })
            .collect::<Vec<&str>>()
            .join(".");
         extra.insert(path);
      };
      let json = &mut serde_json::Deserializer::from_str(reply);
      match self {
         Self::ListGuilds => {
            serde_ignored::deserialize::<_, _, Answer<Vec<Guild<'_>>>>(json, &mut seen)
               .map_err(|err| Drift::of(&err))?;
         },
         Self::ListUnreadChannels => {
            serde_ignored::deserialize::<_, _, Answer<Vec<Unread>>>(json, &mut seen)
               .map_err(|err| Drift::of(&err))?;
         },
         Self::GuildMuteSettings => {
            serde_ignored::deserialize::<_, _, Answer<MuteSettings>>(json, &mut seen)
               .map_err(|err| Drift::of(&err))?;
         },
         Self::GetSettings => {
            serde_ignored::deserialize::<_, _, Answer<Settings>>(json, &mut seen)
               .map_err(|err| Drift::of(&err))?;
         },
         Self::GetLocale => {
            serde_ignored::deserialize::<_, _, Answer<Locale>>(json, &mut seen)
               .map_err(|err| Drift::of(&err))?;
         },
         Self::ListRelationships => {
            serde_ignored::deserialize::<_, _, Answer<Vec<Relationship>>>(json, &mut seen)
               .map_err(|err| Drift::of(&err))?;
         },
      }
      Ok(extra)
   }
}

/// Why a client's reply no longer parses, without any of the reply in it.
#[derive(Debug, flub::Error)]
#[error("{what} (column {column})")]
pub struct Drift {
   what:   String,
   column: usize,
}

impl Drift {
   fn of(err: &serde_json::Error) -> Self {
      // Any other message of serde's can quote the reply.
      let message = err.to_string();
      let what = message
         .split(" at line ")
         .next()
         .filter(|what| what.starts_with("missing field"))
         .map_or_else(|| format!("{:?}", err.classify()), str::to_owned);
      Self {
         what,
         column: err.column(),
      }
   }
}

/// How one channel and its server look to the account.
#[derive(Debug, PartialEq, Eq)]
pub struct Seen {
   /// The server's icon shows the unread dot.
   pub unread:   bool,
   /// The number on the server's badge.
   pub mentions: u32,
   /// `list_unread_channels` lists the channel.
   pub listed:   bool,
}

impl Seen {
   /// Reads `channel` of `server` out of a client's answers to `list_guilds`
   /// and `list_unread_channels`.
   pub fn of(guilds: &str, unread: &str, server: &str, channel: &str) -> Option<Self> {
      let guilds = serde_json::from_str::<Answer<Vec<Guild<'_>>>>(guilds).ok()?;
      let unread = serde_json::from_str::<Answer<Vec<Unread>>>(unread).ok()?;
      let guild = guilds.ok.into_iter().find(|guild| guild.id == server)?;
      Some(Self {
         unread:   guild.unread,
         mentions: guild.mentions,
         listed:   unread.ok.iter().any(|entry| entry.channel_id == channel),
      })
   }
}

impl fmt::Display for Seen {
   fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
      let Self {
         unread,
         mentions,
         listed,
      } = self;
      write!(out, "unread {unread}, {mentions} mentions, listed {listed}")
   }
}

/// What this Discord shows for a muted channel before a ping in it, after
/// the ping, and once its server is acked: what a real client must show too.
pub fn muted_ping() -> Option<[Seen; 3]> {
   let mut discord = Discord::default();
   let server = discord.add_server();
   let channel = discord.add_channel(Some(server));
   discord.mute_channel(channel);
   let (server_id, channel_id) = (server.to_string(), channel.to_string());

   let seen = |discord: &mut Discord| {
      let wrap = |ok: String| format!(r#"{{"ok":{ok}}}"#);
      let guilds = wrap(discord.command(r#"{"type":"list_guilds"}"#)?);
      let unread = wrap(discord.command(r#"{"type":"list_unread_channels"}"#)?);
      Seen::of(&guilds, &unread, &server_id, &channel_id)
   };
   let before = seen(&mut discord)?;
   discord.post(channel, 1);
   let pinged = seen(&mut discord)?;
   discord.command(&format!(r#"{{"type":"ack_guilds","guild_ids":["{server}"]}}"#))?;
   let acked = seen(&mut discord)?;
   Some([before, pinged, acked])
}

/// The id of the first server in a client's answer to `list_guilds`.
pub fn first_guild(reply: &str) -> Option<String> {
   guild_ids(reply)?.into_iter().next()
}

/// The ids of the servers in a client's answer to `list_guilds`.
pub fn guild_ids(reply: &str) -> Option<Vec<String>> {
   let guilds = serde_json::from_str::<Answer<Vec<Guild<'_>>>>(reply).ok()?;
   Some(guilds.ok.into_iter().map(|guild| guild.id).collect())
}

/// A protobuf field of wire type 2, `bytes` under `number`.
fn field(number: u8, bytes: &[u8]) -> Vec<u8> {
   let mut out = vec![number << 3 | 2];
   let mut len = bytes.len();
   loop {
      let [low, ..] = len.to_le_bytes();
      len >>= 7;
      if len == 0 {
         out.push(low & 0x7F);
         break;
      }
      out.push(low | 0x80);
   }
   out.extend_from_slice(bytes);
   out
}

impl Discord {
   pub const fn open_channel(&mut self, channel: u64) {
      self.open = Some(channel);
   }

   pub const fn open(&self) -> Option<u64> {
      self.open
   }

   /// Makes `user` a friend who is online.
   pub fn befriend(&mut self, user: u64) {
      self.online.push(user);
   }

   pub const fn shows_game(&self) -> bool {
      !self.hidden
   }

   pub fn set_language(&mut self, language: &str) {
      language.clone_into(&mut self.language);
   }

   pub fn set_counts(&mut self, server: u64, members: u64, online: u64) {
      if let Some((_, server)) = self.servers.iter_mut().find(|(id, _)| *id == server) {
         server.counts = (members, online);
      }
   }

   /// What `GET /users/@me/guilds?with_counts=true` answers.
   pub fn counted_reply(&self) -> Vec<u8> {
      let servers = self
         .servers
         .iter()
         .map(|(id, server)| {
            Counted {
               id:                         id.to_string(),
               approximate_member_count:   server.counts.0,
               approximate_presence_count: server.counts.1,
            }
         })
         .collect::<Vec<Counted>>();
      serde_json::to_vec(&servers).unwrap_or_default()
   }

   pub fn favorite(&mut self, url: &str) {
      self.favorites.push(url.to_owned());
   }

   pub fn sign_in(&mut self, device: Device) {
      self.devices.push(device);
   }

   /// What `GET /auth/sessions` answers: this device, then the others.
   pub fn sessions_reply(&self) -> Vec<u8> {
      #[derive(Serialize)]
      struct Sessions<'discord> {
         user_sessions: Vec<Session<'discord>>,
      }
      #[derive(Serialize)]
      struct Session<'discord> {
         id_hash:     String,
         client_info: &'discord Device,
      }

      let here = Device {
         os:     "Linux",
         client: "Discord Client",
         place:  "",
      };
      let devices = iter::once(&here).chain(&self.devices);
      let sessions = Sessions {
         user_sessions: devices
            .enumerate()
            .map(|(at, device)| {
               Session {
                  id_hash:     format!("session{at}"),
                  client_info: device,
               }
            })
            .collect(),
      };
      serde_json::to_vec(&sessions).unwrap_or_default()
   }

   /// What `GET /users/@me/settings-proto/2` answers: the account's
   /// `FrecencyUserSettings` in base64, with its favorite GIFs.
   pub fn favorites_reply(&self) -> Vec<u8> {
      #[derive(Serialize)]
      struct Settings {
         settings: String,
      }

      let gifs = self
         .favorites
         .iter()
         .zip(1_u8..)
         .flat_map(|(url, order)| {
            let gif = [field(2, url.as_bytes()), vec![5 << 3, order]].concat();
            field(1, &[field(1, url.as_bytes()), field(2, &gif)].concat())
         })
         .collect::<Vec<u8>>();
      let settings = Settings {
         settings: STANDARD.encode(field(2, &gifs)),
      };
      serde_json::to_vec(&settings).unwrap_or_default()
   }

   const fn next(&self) -> u64 {
      FIRST + (self.servers.len() + self.channels.len() + self.users.len()) as u64
   }

   pub fn add_server(&mut self) -> u64 {
      let id = self.next();
      self.servers.push((id, Server {
         name:     format!("server {}", self.servers.len() + 1),
         muted:    false,
         channels: Vec::new(),
         members:  Vec::new(),
         counts:   (0, 0),
      }));
      id
   }

   pub fn add_user(&mut self) -> u64 {
      let id = self.next();
      self.users.push(id);
      id
   }

   pub fn show_as(&mut self, user: u64, name: &str) {
      self.shown_as.push((user, name.to_owned()));
   }

   /// What `user` is in `server`, joining it first.
   fn member(&mut self, server: u64, user: u64) -> Option<&mut Member> {
      let members = &mut self.server(server)?.members;
      let at = members
         .iter()
         .position(|(known, _)| *known == user)
         .unwrap_or_else(|| {
            members.push((user, Member::default()));
            members.len() - 1
         });
      members.get_mut(at).map(|(_, member)| member)
   }

   pub fn join(&mut self, server: u64, user: u64) {
      self.member(server, user);
   }

   pub fn nick(&mut self, server: u64, user: u64, nick: &str) {
      if let Some(member) = self.member(server, user) {
         member.nick = Some(nick.to_owned());
      }
   }

   pub fn time_out(&mut self, server: u64, user: u64, until: &str) {
      if let Some(member) = self.member(server, user) {
         member.timed_out = Some(until.to_owned());
      }
   }

   fn rows(&self) -> serde_json::Result<Vec<Row>> {
      let mut rows = vec![Row::new(Table::Meta, "me".to_owned(), &cache::Me {
         id:           ACCOUNT.to_string(),
         username:     "me".to_owned(),
         bot:          false,
         premium_type: 2,
      })?];
      for user in &self.users {
         rows.push(Row::new(Table::Users, cache::key(*user), &cache::User {
            id:            user.to_string(),
            username:      username(*user),
            global_name:   self
               .shown_as
               .iter()
               .rev()
               .find(|(known, _)| known == user)
               .map(|(_, name)| name.clone()),
            discriminator: "0".to_owned(),
            bot:           false,
            system:        false,
         })?);
      }
      for (id, server) in &self.servers {
         rows.push(Row::new(Table::Guilds, cache::key(*id), &cache::Guild {
            properties:   cache::Properties {},
            member_count: u32::try_from(server.members.len()).unwrap_or(u32::MAX),
            joined_at_ms: 0,
         })?);
         for (user, member) in &server.members {
            let row = cache::Member {
               user_id: user.to_string(),
               nick: member.nick.clone(),
               communication_disabled_until: member.timed_out.clone(),
               roles: Vec::new(),
               deaf: false,
               mute: false,
               pending: false,
               flags: 0,
            };
            rows.push(Row::new(Table::Members, cache::key_in(*id, *user), &row)?);
         }
      }
      for (id, _) in &self.channels {
         let server = self
            .servers
            .iter()
            .find(|(_, server)| server.channels.contains(id))
            .map(|(server, _)| *server);
         // A DM's key was not read off a real cache: server 0 is a guess.
         let key = cache::key_in(server.unwrap_or(0), *id);
         rows.push(Row::new(Table::Channels, key, &cache::Channel {
            id:       id.to_string(),
            guild_id: server.map(|server| server.to_string()),
            nsfw:     false,
            kind:     u8::from(server.is_none()),
            flags:    0,
            position: 0,
         })?);
      }
      Ok(rows)
   }

   /// Writes what the account sees into the cache at `database`, for the
   /// plugins' SQL to read.
   pub fn save(&self, database: &Path) -> Result<(), StoreError> {
      let rows = self
         .rows()
         .map_err(|err| StoreError::Backend(Box::new(err)))?;
      cache::write(database, &rows).map_err(|err| StoreError::Backend(Box::new(err)))
   }

   /// A channel of `server`, or a DM without one.
   pub fn add_channel(&mut self, server: Option<u64>) -> u64 {
      let id = self.next();
      self.channels.push((id, Channel::default()));
      if let Some(server) = server.and_then(|server| self.server(server)) {
         server.channels.push(id);
      }
      id
   }

   fn server(&mut self, id: u64) -> Option<&mut Server> {
      self
         .servers
         .iter_mut()
         .find(|(known, _)| *known == id)
         .map(|(_, server)| server)
   }

   fn channel(&self, id: u64) -> Option<&Channel> {
      self
         .channels
         .iter()
         .find(|(known, _)| *known == id)
         .map(|(_, channel)| channel)
   }

   fn channel_mut(&mut self, id: u64) -> Option<&mut Channel> {
      self
         .channels
         .iter_mut()
         .find(|(known, _)| *known == id)
         .map(|(_, channel)| channel)
   }

   pub fn mute_server(&mut self, id: u64) {
      if let Some(server) = self.server(id) {
         server.muted = true;
      }
   }

   pub fn mute_channel(&mut self, id: u64) {
      if let Some(channel) = self.channel_mut(id) {
         channel.muted = true;
      }
   }

   /// A new message in channel `id` that mentions the account `mentions`
   /// times.
   pub fn post(&mut self, id: u64, mentions: u32) {
      if let Some(channel) = self.channel_mut(id) {
         channel.unread = true;
         channel.mentions += mentions;
      }
   }

   pub fn channel_unread(&self, id: u64) -> bool {
      self.channel(id).is_some_and(|channel| channel.unread)
   }

   fn of<'discord>(
      &'discord self,
      server: &'discord Server,
   ) -> impl Iterator<Item = &'discord Channel> {
      server.channels.iter().filter_map(|id| self.channel(*id))
   }

   /// Whether the server shows as unread, which no muted channel makes it.
   pub fn server_unread(&self, id: u64) -> bool {
      self.servers.iter().any(|(known, server)| {
         *known == id
            && !server.muted
            && self
               .of(server)
               .any(|channel| channel.unread && !channel.muted)
      })
   }

   /// The number on the server's badge.
   pub fn server_mentions(&self, id: u64) -> u32 {
      self
         .servers
         .iter()
         .filter(|(known, _)| *known == id)
         .flat_map(|(_, server)| self.of(server))
         .map(|channel| channel.mentions)
         .sum()
   }

   fn unread(&self) -> Vec<Unread> {
      self
         .channels
         .iter()
         .filter(|(_, channel)| channel.unread && !channel.muted)
         .filter_map(|(id, channel)| {
            let server = self
               .servers
               .iter()
               .find(|(_, server)| server.channels.contains(id));
            if server.is_some_and(|(_, server)| server.muted) {
               return None;
            }
            Some(Unread {
               channel_id: id.to_string(),
               guild_id:   server.map(|(id, _)| id.to_string()),
               mentions:   channel.mentions,
            })
         })
         .collect()
   }

   fn ack(&mut self, servers: &[String]) {
      let channels = self
         .servers
         .iter()
         .filter(|(id, _)| servers.contains(&id.to_string()))
         .flat_map(|(_, server)| server.channels.clone())
         .collect::<Vec<u64>>();
      for id in channels {
         if let Some(channel) = self.channel_mut(id) {
            channel.unread = false;
            channel.mentions = 0;
         }
      }
   }

   /// The `ok` value of `request`, or `None` for one this Discord does not
   /// play.
   pub fn command(&mut self, request: &str) -> Option<String> {
      let reply = match serde_json::from_str::<Command>(request).ok()? {
         Command::ListGuilds => {
            let guilds = self
               .servers
               .iter()
               .map(|(id, server)| {
                  Guild {
                     id:       id.to_string(),
                     name:     Cow::Borrowed(&server.name),
                     unread:   self.server_unread(*id),
                     mentions: self.server_mentions(*id),
                  }
               })
               .collect::<Vec<Guild<'_>>>();
            serde_json::to_string(&guilds)
         },
         Command::ListUnreadChannels => serde_json::to_string(&self.unread()),
         Command::GuildMuteSettings { guild_id } => {
            let muted = self
               .servers
               .iter()
               .any(|(id, server)| id.to_string() == guild_id && server.muted);
            serde_json::to_string(&MuteSettings {
               state: MuteState {
                  muted,
                  expired: false,
               },
            })
         },
         Command::AckGuilds { guild_ids } => {
            self.ack(&guild_ids);
            return Some("null".to_owned());
         },
         Command::GetLocale => {
            let locale = if self.language.is_empty() {
               "en-US"
            } else {
               &self.language
            };
            serde_json::to_string(&Locale {
               locale: locale.to_owned(),
            })
         },
         Command::GetSettings => {
            serde_json::to_string(&Settings {
               show_current_game: !self.hidden,
            })
         },
         Command::SetSetting {
            key: SettingKey::ShowCurrentGame,
            value,
         } => {
            self.hidden = !value;
            return Some("null".to_owned());
         },
         Command::ListRelationships {
            filter: RelationshipFilter::Online,
         } => {
            let friends = self
               .online
               .iter()
               .map(|user| {
                  Relationship {
                     user_id: user.to_string(),
                     name:    format!("user {user}"),
                     status:  "online".to_owned(),
                  }
               })
               .collect::<Vec<Relationship>>();
            serde_json::to_string(&friends)
         },
      };
      reply.ok()
   }
}

/// Message ids count up from here, clear of [`FIRST`]'s.
const FIRST_SAID: u64 = 2_000_000;

/// When everything this Discord holds was made.
const STAMP: &str = "2026-01-01T00:00:00.000000+00:00";

/// A user as the gateway and the API send one.
#[derive(Serialize)]
struct Person<'discord> {
   id:            String,
   username:      String,
   discriminator: &'static str,
   global_name:   Option<&'discord str>,
   avatar:        Option<&'static str>,
   bot:           bool,
   flags:         u32,
   public_flags:  u32,
   premium_type:  u32,
}

/// The account as only it sees itself. Without an email Discord calls the
/// account unclaimed.
#[derive(Serialize)]
struct Myself<'discord> {
   #[serde(flatten)]
   person:      Person<'discord>,
   email:       &'static str,
   verified:    bool,
   mfa_enabled: bool,
}

#[derive(Serialize)]
struct Role {
   id:          String,
   name:        &'static str,
   permissions: &'static str,
   position:    u32,
   color:       u32,
   hoist:       bool,
   managed:     bool,
   mentionable: bool,
   flags:       u32,
}

#[derive(Serialize)]
struct Room {
   id:                    String,
   guild_id:              String,
   r#type:                u32,
   name:                  String,
   position:              usize,
   permission_overwrites: [(); 0],
   parent_id:             Option<&'static str>,
   topic:                 Option<&'static str>,
   nsfw:                  bool,
   last_message_id:       Option<String>,
   rate_limit_per_user:   u32,
   flags:                 u32,
}

#[derive(Serialize)]
struct Membership<'discord> {
   user_id:   String,
   roles:     [(); 0],
   joined_at: &'static str,
   nick:      Option<&'discord str>,
   flags:     u32,
   deaf:      bool,
   mute:      bool,
   pending:   bool,
}

/// What a client reads of a server whether it looks on the server itself or
/// under its `properties`.
#[derive(Clone, Serialize)]
struct Properties<'discord> {
   id:                            String,
   name:                          &'discord str,
   icon:                          Option<&'static str>,
   owner_id:                      String,
   afk_timeout:                   u32,
   system_channel_flags:          u32,
   verification_level:            u32,
   default_message_notifications: u32,
   explicit_content_filter:       u32,
   mfa_level:                     u32,
   nsfw_level:                    u32,
   premium_tier:                  u32,
   features:                      [(); 0],
   preferred_locale:              &'static str,
}

#[derive(Serialize)]
struct Whole<'discord> {
   #[serde(flatten)]
   itself:       Properties<'discord>,
   properties:   Properties<'discord>,
   roles:        [Role; 1],
   channels:     Vec<Room>,
   threads:      [(); 0],
   emojis:       [(); 0],
   stickers:     [(); 0],
   member_count: usize,
   joined_at:    &'static str,
   large:        bool,
   lazy:         bool,
   data_mode:    &'static str,
   version:      u32,
}

#[derive(Default, Serialize)]
struct Versioned {
   entries: [(); 0],
   partial: bool,
   version: u32,
}

#[derive(Serialize)]
struct Ready<'discord> {
   v:                       u32,
   user:                    Myself<'discord>,
   session_id:              &'static str,
   resume_gateway_url:      &'static str,
   guilds:                  Vec<Whole<'discord>>,
   users:                   Vec<Person<'discord>>,
   merged_members:          Vec<Vec<Membership<'discord>>>,
   private_channels:        [(); 0],
   relationships:           [(); 0],
   presences:               [(); 0],
   sessions:                [(); 0],
   read_state:              Versioned,
   user_guild_settings:     Versioned,
   session_type:            &'static str,
   country_code:            &'static str,
   auth_session_id_hash:    &'static str,
   analytics_token:         &'static str,
   experiments:             [(); 0],
   guild_experiments:       [(); 0],
   connected_accounts:      [(); 0],
   guild_join_requests:     [(); 0],
   geo_ordered_rtc_regions: [(); 0],
   friend_suggestion_count: u32,
   api_code_version:        u32,
   tutorial:                Option<&'static str>,
   consents:                Consents,
   notes:                   Nothing,
}

#[derive(Default, Serialize)]
struct Nothing {}

#[derive(Default, Serialize)]
struct Consent {
   consented: bool,
}

#[derive(Default, Serialize)]
struct Consents {
   personalization: Consent,
}

#[derive(Serialize)]
struct Shown<'discord> {
   id:               String,
   channel_id:       String,
   author:           Person<'discord>,
   content:          &'discord str,
   timestamp:        &'static str,
   edited_timestamp: Option<&'static str>,
   tts:              bool,
   mention_everyone: bool,
   mentions:         [(); 0],
   mention_roles:    [(); 0],
   attachments:      [(); 0],
   embeds:           [(); 0],
   pinned:           bool,
   r#type:           u32,
   flags:            u32,
}

#[derive(Serialize)]
struct Created<'discord> {
   #[serde(flatten)]
   shown:    Shown<'discord>,
   guild_id: Option<String>,
}

/// Who the fake's `/harness/<change>` routes act as, and where.
pub struct Cast {
   pub channel:  u64,
   /// Says, edits and deletes.
   pub friend:   u64,
   /// Gets blocked, and says what a blocked user says.
   pub stranger: u64,
}

/// The account's block of a user, as the API lists it and the gateway
/// announces it.
#[derive(Serialize)]
struct Blocking<'discord> {
   id:           String,
   r#type:       u8,
   nickname:     Option<&'static str>,
   user:         Person<'discord>,
   user_ignored: bool,
}

#[derive(Serialize)]
struct Deleted {
   id:         String,
   channel_id: String,
   guild_id:   Option<String>,
}

impl Discord {
   /// `author` says `content` in `channel`.
   pub fn say(&mut self, channel: u64, author: u64, content: &str) -> u64 {
      // A deleted message's id is never used again.
      let id = self.last_said.max(FIRST_SAID - 1) + 1;
      self.last_said = id;
      self.said.push(Said {
         id,
         channel,
         author,
         content: content.to_owned(),
         edited: false,
      });
      id
   }

   /// The newest message now says `content`. Its id, when there is one.
   pub fn edit(&mut self, content: &str) -> Option<u64> {
      let said = self.said.last_mut()?;
      content.clone_into(&mut said.content);
      said.edited = true;
      Some(said.id)
   }

   /// Takes the newest message away, and gives its id and the
   /// `MESSAGE_DELETE` the gateway sends for it.
   pub fn unsay(&mut self) -> Option<(u64, String)> {
      let said = self.said.pop()?;
      let event = serde_json::to_string(&Deleted {
         id:         said.id.to_string(),
         channel_id: said.channel.to_string(),
         guild_id:   self.guild_of(said.channel),
      })
      .ok()?;
      Some((said.id, event))
   }

   /// Does what the fake's `/harness/<change>` asks, and gives the message
   /// changed and the event the gateway sends for it.
   pub fn told(
      &mut self,
      change: &str,
      cast: &Cast,
      content: &str,
   ) -> Option<(u64, &'static str, String)> {
      match change {
         "say" => {
            let id = self.say(cast.channel, cast.friend, content);
            Some((id, "MESSAGE_CREATE", self.created(id)?))
         },
         "intrude" => {
            let id = self.say(cast.channel, cast.stranger, content);
            Some((id, "MESSAGE_CREATE", self.created(id)?))
         },
         "block" => {
            self.blocked.push(cast.stranger);
            let event = serde_json::to_string(&self.blocking(cast.stranger)).ok()?;
            Some((cast.stranger, "RELATIONSHIP_ADD", event))
         },
         "edit" => {
            let id = self.edit(content)?;
            Some((id, "MESSAGE_UPDATE", self.created(id)?))
         },
         "delete" => {
            let (id, event) = self.unsay()?;
            Some((id, "MESSAGE_DELETE", event))
         },
         _ => None,
      }
   }

   fn blocking(&self, user: u64) -> Blocking<'_> {
      Blocking {
         id: user.to_string(),
         r#type: 2,
         nickname: None,
         user: self.person(user),
         user_ignored: false,
      }
   }

   /// What `GET /users/@me/relationships` answers.
   #[must_use]
   pub fn relationships_reply(&self) -> Vec<u8> {
      let blocked = self
         .blocked
         .iter()
         .map(|user| self.blocking(*user))
         .collect::<Vec<Blocking<'_>>>();
      serde_json::to_vec(&blocked).unwrap_or_default()
   }

   fn guild_of(&self, channel: u64) -> Option<String> {
      self
         .servers
         .iter()
         .find(|(_, server)| server.channels.contains(&channel))
         .map(|(id, _)| id.to_string())
   }

   fn shown<'discord>(&'discord self, said: &'discord Said) -> Shown<'discord> {
      Shown {
         id:               said.id.to_string(),
         channel_id:       said.channel.to_string(),
         author:           self.person(said.author),
         content:          &said.content,
         timestamp:        STAMP,
         edited_timestamp: said.edited.then_some(STAMP),
         tts:              false,
         mention_everyone: false,
         mentions:         [],
         mention_roles:    [],
         attachments:      [],
         embeds:           [],
         pinned:           false,
         r#type:           0,
         flags:            0,
      }
   }

   /// The `MESSAGE_CREATE` or `MESSAGE_UPDATE` the gateway sends for message
   /// `id`, which carry the same fields.
   #[must_use]
   pub fn created(&self, id: u64) -> Option<String> {
      let said = self.said.iter().find(|said| said.id == id)?;
      serde_json::to_string(&Created {
         shown:    self.shown(said),
         guild_id: self.guild_of(said.channel),
      })
      .ok()
   }

   fn person(&self, user: u64) -> Person<'_> {
      let shown = self.shown_as.iter().rev().find(|(known, _)| *known == user);
      Person {
         id:            user.to_string(),
         username:      username(user),
         discriminator: "0",
         global_name:   shown.map(|(_, name)| name.as_str()),
         avatar:        None,
         bot:           false,
         flags:         0,
         public_flags:  0,
         premium_type:  0,
      }
   }

   fn myself(&self) -> Myself<'_> {
      Myself {
         person:      self.person(ACCOUNT),
         email:       "account@harness.invalid",
         verified:    true,
         mfa_enabled: false,
      }
   }

   /// The body of `GET /users/@me`.
   pub fn me_reply(&self) -> Vec<u8> {
      serde_json::to_vec(&self.myself()).unwrap_or_default()
   }

   /// The body of `GET /channels/<channel>/messages`, newest first as Discord
   /// sends them.
   pub fn messages_reply(&self, channel: u64) -> Vec<u8> {
      let shown = self
         .said
         .iter()
         .rev()
         .filter(|said| said.channel == channel)
         .map(|said| self.shown(said))
         .collect::<Vec<Shown<'_>>>();
      serde_json::to_vec(&shown).unwrap_or_default()
   }

   /// `server` as `READY` holds it, with its channels.
   fn whole<'discord>(&'discord self, id: u64, server: &'discord Server) -> Whole<'discord> {
      let itself = Properties {
         id:                            id.to_string(),
         name:                          &server.name,
         icon:                          None,
         owner_id:                      ACCOUNT.to_string(),
         afk_timeout:                   300,
         system_channel_flags:          0,
         verification_level:            0,
         default_message_notifications: 0,
         explicit_content_filter:       0,
         mfa_level:                     0,
         nsfw_level:                    0,
         premium_tier:                  0,
         features:                      [],
         preferred_locale:              "en-US",
      };
      let channels = server
         .channels
         .iter()
         .enumerate()
         .map(|(position, channel)| {
            let last = self.said.iter().rev().find(|said| said.channel == *channel);
            Room {
               id: channel.to_string(),
               guild_id: id.to_string(),
               r#type: 0,
               name: format!("channel-{}", position + 1),
               position,
               permission_overwrites: [],
               parent_id: None,
               topic: None,
               nsfw: false,
               last_message_id: last.map(|said| said.id.to_string()),
               rate_limit_per_user: 0,
               flags: 0,
            }
         })
         .collect();
      Whole {
         properties: itself.clone(),
         itself,
         roles: [Role {
            id:          id.to_string(),
            name:        "@everyone",
            permissions: "2248473465835073",
            position:    0,
            color:       0,
            hoist:       false,
            managed:     false,
            mentionable: false,
            flags:       0,
         }],
         channels,
         threads: [],
         emojis: [],
         stickers: [],
         member_count: server.members.len() + 1,
         joined_at: STAMP,
         large: false,
         lazy: true,
         data_mode: "full",
         version: 1,
      }
   }

   /// The `d` of the gateway's `READY`: the account, its servers with their
   /// channels, and everyone in them.
   pub fn ready(&self) -> Option<String> {
      let guilds = self
         .servers
         .iter()
         .map(|(id, server)| self.whole(*id, server))
         .collect();
      let merged_members = self
         .servers
         .iter()
         .map(|(_, server)| {
            iter::once(joined(ACCOUNT, None))
               .chain(
                  server
                     .members
                     .iter()
                     .filter(|(user, _)| *user != ACCOUNT)
                     .map(|(user, member)| joined(*user, Some(member))),
               )
               .collect()
         })
         .collect();
      serde_json::to_string(&Ready {
         v: 9,
         user: self.myself(),
         session_id: "harness",
         resume_gateway_url: "wss://gateway.discord.gg",
         guilds,
         users: self.users.iter().map(|user| self.person(*user)).collect(),
         merged_members,
         private_channels: [],
         relationships: [],
         presences: [],
         sessions: [],
         read_state: Versioned::default(),
         user_guild_settings: Versioned::default(),
         session_type: "normal",
         country_code: "US",
         auth_session_id_hash: "harness",
         analytics_token: "harness",
         experiments: [],
         guild_experiments: [],
         connected_accounts: [],
         guild_join_requests: [],
         geo_ordered_rtc_regions: [],
         friend_suggestion_count: 0,
         api_code_version: 1,
         tutorial: None,
         consents: Consents::default(),
         notes: Nothing {},
      })
      .ok()
   }
}

fn joined(user: u64, member: Option<&Member>) -> Membership<'_> {
   Membership {
      user_id:   user.to_string(),
      roles:     [],
      joined_at: STAMP,
      nick:      member.and_then(|member| member.nick.as_deref()),
      flags:     0,
      deaf:      false,
      mute:      false,
      pending:   false,
   }
}
