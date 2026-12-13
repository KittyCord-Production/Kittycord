//! The rows of a client's `cache.sqlite`, as Discord 0.1.0.2498 on Linux
//! writes them, and the database the plugins' SQL runs on.
//!
//! A row struct holds only fields that build writes, and not all of them.

use std::{
   collections::BTreeSet,
   path::Path,
};

use rusqlite::Connection;
use serde::{
   Deserialize,
   Serialize,
   de::DeserializeOwned,
};

/// A table of the cache, each `(k TEXT PRIMARY KEY NOT NULL, v BLOB NOT
/// NULL)`.
#[derive(Clone, Copy)]
pub enum Table {
   Meta,
   Guilds,
   Channels,
   Users,
   Members,
   Messages,
   ReadStates,
   GuildSettings,
   Relationships,
   Settings,
}

impl Table {
   pub const ALL: [Self; 10] = [
      Self::Meta,
      Self::Guilds,
      Self::Channels,
      Self::Users,
      Self::Members,
      Self::Messages,
      Self::ReadStates,
      Self::GuildSettings,
      Self::Relationships,
      Self::Settings,
   ];

   pub const fn name(self) -> &'static str {
      match self {
         Self::Meta => "meta",
         Self::Guilds => "guilds",
         Self::Channels => "channels",
         Self::Users => "users",
         Self::Members => "members",
         Self::Messages => "messages",
         Self::ReadStates => "read_states",
         Self::GuildSettings => "user_guild_settings",
         Self::Relationships => "relationships",
         Self::Settings => "user_settings_proto",
      }
   }

   /// The tables the plugins' SQL reads whose rows the harness writes as
   /// structs, which a real client's rows are checked against.
   pub const CHECKED: [Self; 7] = [
      Self::Guilds,
      Self::Channels,
      Self::Users,
      Self::Members,
      Self::ReadStates,
      Self::GuildSettings,
      Self::Relationships,
   ];

   /// Checks `row`, a real client's JSON value in this table, against the
   /// struct the harness writes there. Returns the fields the client keeps
   /// that the struct lacks, with `*` for a list's items.
   ///
   /// # Errors
   ///
   /// When the row no longer parses as the struct, so a field the harness
   /// writes is gone, renamed or of another type.
   pub fn check(self, row: &str) -> Result<BTreeSet<String>, Drift> {
      fn parse<T: DeserializeOwned>(
         row: &str,
         seen: &mut impl FnMut(serde_ignored::Path<'_>),
      ) -> Result<(), Drift> {
         let json = &mut serde_json::Deserializer::from_str(row);
         serde_ignored::deserialize::<_, _, T>(json, seen)
            .map(drop)
            .map_err(|err| Drift::of(&err))
      }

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
      match self {
         Self::Guilds => parse::<Guild>(row, &mut seen)?,
         Self::Channels => parse::<Channel>(row, &mut seen)?,
         Self::Users => parse::<User>(row, &mut seen)?,
         Self::Members => parse::<Member>(row, &mut seen)?,
         Self::ReadStates => parse::<ReadState>(row, &mut seen)?,
         Self::GuildSettings => parse::<GuildSettings>(row, &mut seen)?,
         Self::Relationships => parse::<Relationship>(row, &mut seen)?,
         Self::Meta | Self::Messages | Self::Settings => {},
      }
      Ok(extra)
   }
}

/// An id as the cache's keys spell one.
pub fn key(id: u64) -> String {
   format!("{id:020}")
}

/// The key of something in a server, like a channel or a member.
pub fn key_in(server: u64, id: u64) -> String {
   format!("{server:020}:{id:020}")
}

/// The `me` row of `meta`.
#[derive(Serialize, Deserialize)]
pub struct Me {
   pub id:           String,
   pub username:     String,
   pub bot:          bool,
   /// 2 is Nitro.
   pub premium_type: u8,
}

#[derive(Serialize, Deserialize)]
pub struct Properties {}

#[derive(Serialize, Deserialize)]
pub struct Guild {
   pub properties:   Properties,
   pub member_count: u32,
   pub joined_at_ms: u64,
}

#[derive(Serialize, Deserialize)]
pub struct Channel {
   pub id:              String,
   pub guild_id:        Option<String>,
   pub nsfw:            bool,
   #[serde(rename = "type")]
   pub kind:            u8,
   pub flags:           u64,
   pub position:        u32,
   pub last_message_id: Option<String>,
}

/// A channel's row of `read_states`, keyed by the channel.
#[derive(Serialize, Deserialize)]
pub struct ReadState {
   pub ack_message_id: Option<String>,
   pub mention_count:  u32,
   pub badge_count:    u32,
   pub flags:          u64,
}

/// When a mute ends, `None` for good.
#[derive(Serialize, Deserialize)]
pub struct MuteConfig {
   pub end_time: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct ChannelOverride {
   pub channel_id:  String,
   pub muted:       bool,
   pub mute_config: Option<MuteConfig>,
}

/// A server's row of `user_guild_settings`.
#[derive(Serialize, Deserialize)]
pub struct GuildSettings {
   pub guild_id:          String,
   pub muted:             bool,
   pub mute_config:       Option<MuteConfig>,
   pub channel_overrides: Vec<ChannelOverride>,
}

/// A row of `relationships`, keyed by the other user. Type 1 is a friend.
/// Rows Discord writes from READY also hold `user_id`, and those it writes from
/// `GET /users/@me/relationships` do not.
#[derive(Serialize, Deserialize)]
pub struct Relationship {
   pub id:   String,
   #[serde(rename = "type")]
   pub kind: u8,
}

/// The `user_settings_proto` row holding the account's
/// `PreloadedUserSettings` protobuf.
pub const PRELOADED: &str = "settings.preloaded";

#[derive(Serialize, Deserialize)]
pub struct User {
   pub id:            String,
   pub username:      String,
   pub global_name:   Option<String>,
   pub discriminator: String,
   pub bot:           bool,
   pub system:        bool,
}

#[derive(Serialize, Deserialize)]
pub struct Member {
   pub user_id:                      String,
   pub nick:                         Option<String>,
   pub communication_disabled_until: Option<String>,
   pub roles:                        Vec<String>,
   pub deaf:                         bool,
   pub mute:                         bool,
   pub pending:                      bool,
   pub flags:                        u64,
}

/// One row: its table, key and value, JSON in every row but a protobuf's.
pub struct Row(pub Table, pub String, pub Vec<u8>);

impl Row {
   pub fn new<T: Serialize>(table: Table, key: String, value: &T) -> serde_json::Result<Self> {
      Ok(Self(table, key, serde_json::to_vec(value)?))
   }
}

/// Replaces the cache at `database` with `rows`.
pub fn write(database: &Path, rows: &[Row]) -> rusqlite::Result<()> {
   let mut cache = Connection::open(database)?;
   let all = cache.transaction()?;
   for table in Table::ALL {
      let name = table.name();
      all.execute_batch(&format!(
         "DROP TABLE IF EXISTS {name}; CREATE TABLE {name} (k TEXT PRIMARY KEY NOT NULL, v BLOB \
          NOT NULL) WITHOUT ROWID;"
      ))?;
   }
   for Row(table, key, value) in rows {
      all.execute(
         &format!("INSERT INTO {} (k, v) VALUES (?1, ?2)", table.name()),
         (key, value),
      )?;
   }
   all.commit()
}

/// Why a client's row no longer parses, without any of the row in it.
#[derive(Debug, flub::Error)]
#[error("{what} (column {column})")]
pub struct Drift {
   what:   String,
   column: usize,
}

impl Drift {
   fn of(err: &serde_json::Error) -> Self {
      // Any other message of serde's can quote the row.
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
