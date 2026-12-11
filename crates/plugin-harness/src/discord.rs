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
   path::Path,
   str::FromStr,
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
}

#[derive(Default)]
struct Member {
   nick:      Option<String>,
   /// When their timeout ends, as Discord stamps it.
   timed_out: Option<String>,
}

/// Ids count up from here, clear of the ones tests make up.
const FIRST: u64 = 1_000_000;

#[derive(Default)]
pub struct Discord {
   servers:  Vec<(u64, Server)>,
   channels: Vec<(u64, Channel)>,
   users:    Vec<u64>,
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

/// The requests this Discord plays, as libdiscord spells them.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Command {
   ListGuilds,
   ListUnreadChannels,
   GuildMuteSettings { guild_id: String },
   AckGuilds { guild_ids: Vec<String> },
}

/// A command whose reply this Discord plays.
#[derive(Clone, Copy, Debug)]
pub enum Reply {
   ListGuilds,
   ListUnreadChannels,
   GuildMuteSettings,
}

impl FromStr for Reply {
   type Err = ();

   fn from_str(name: &str) -> Result<Self, ()> {
      match name {
         "list_guilds" => Ok(Self::ListGuilds),
         "list_unread_channels" => Ok(Self::ListUnreadChannels),
         "guild_mute_settings" => Ok(Self::GuildMuteSettings),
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
   let guilds = serde_json::from_str::<Answer<Vec<Guild<'_>>>>(reply).ok()?;
   guilds.ok.into_iter().next().map(|guild| guild.id)
}

impl Discord {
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
      }));
      id
   }

   pub fn add_user(&mut self) -> u64 {
      let id = self.next();
      self.users.push(id);
      id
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
            username:      format!("user{user}"),
            global_name:   None,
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
      };
      reply.ok()
   }
}
