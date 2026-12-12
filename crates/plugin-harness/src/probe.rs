//! Checks a running client through its debug shell: that Sunbird's hooks
//! landed, that its plugins started, and that the client's answers still fit
//! what the harness's Discord plays.
//!
//! [`probe`] only reads. [`read_state`] has a bot post one message in a test
//! server, marks that server read and deletes the message, to see Discord's
//! own rules at work. Nothing a
//! client sends is printed or kept, beyond the names of hooks, plugins and
//! JSON fields. [`canary`] installs the canary plugin, reads what it logged,
//! and takes it out again. [`buttons`] presses every button every plugin
//! holds, which acts as the account, so it runs only on the harness's own.

use std::{
   io::{
      self,
      Read as _,
      Write as _,
   },
   net::TcpStream,
   process::{
      Command,
      Stdio,
   },
   thread,
   time::Duration,
};

use phoenix_runtime::{
   Chosen,
   MountSlot,
};
use serde::{
   Deserialize,
   Serialize,
};

use crate::discord::{
   self,
   Reply,
   Seen,
};

#[derive(Debug, flub::Error)]
pub enum Error {
   #[error("{path}: {source}")]
   Io { path: String, source: io::Error },
   #[error("{path}: the debug shell answered {status}")]
   Status { path: String, status: String },
   #[error("{path}: the debug shell's answer is not the JSON expected")]
   Shape { path: String },
   #[error("buttons are pressed only on the harness's account, and this one is in server {server}")]
   Real { server: String },
   #[error("{what} did not happen in {seconds} seconds")]
   Never { what: &'static str, seconds: u64 },
   #[error("the test server is not set up: {missing}")]
   Fixture { missing: String },
   #[error("{step} did not finish in {} seconds", SCRIPT.as_secs())]
   Slow { step: &'static str },
}

/// What a probe found.
#[derive(Default)]
pub struct Report {
   /// What must hold before a build is pinned.
   pub failures: Vec<String>,
   pub notes:    Vec<String>,
}

impl Report {
   pub fn take(&mut self, other: Self) {
      self.failures.extend(other.failures);
      self.notes.extend(other.notes);
   }
}

#[derive(Deserialize)]
struct Patch {
   name:  String,
   error: Option<String>,
}

#[derive(Deserialize)]
struct Health {
   patches: Vec<Patch>,
}

#[derive(Deserialize)]
pub struct Plugin {
   name:                String,
   pub enabled:  bool,
   pub error:    Option<String>,
   #[serde(default)]
   settings: Vec<Held>,
}

/// A plugin's setting and what it is set to.
#[derive(Deserialize)]
struct Held {
   key:   String,
   value: Option<Chosen>,
}

/// The most fields of a reply the harness does not play that a report names.
const CROWD: usize = 12;

/// A command waits up to 30 seconds for the account to sign in.
const WAIT: Duration = Duration::from_secs(40);

/// One request to the debug shell at `shell`, and the body of its answer.
pub fn ask(shell: &str, token: &str, method: &str, path: &str, body: &[u8]) -> Result<String, Error> {
   let failed = |source| {
      Error::Io {
         path: path.to_owned(),
         source,
      }
   };
   let mut stream = TcpStream::connect(shell).map_err(failed)?;
   stream.set_read_timeout(Some(WAIT)).map_err(failed)?;
   write!(
      stream,
      "{method} {path} HTTP/1.1\r\nHost: {shell}\r\nX-Sunbird-Token: {token}\r\nContent-Length: \
       {}\r\nConnection: close\r\n\r\n",
      body.len()
   )
   .map_err(failed)?;
   stream.write_all(body).map_err(failed)?;
   let mut answer = Vec::new();
   stream.read_to_end(&mut answer).map_err(failed)?;

   let answer = String::from_utf8_lossy(&answer);
   let (head, body) = answer.split_once("\r\n\r\n").unwrap_or((&answer, ""));
   let status = head.lines().next().unwrap_or_default();
   if status.split(' ').nth(1) != Some("200") {
      return Err(Error::Status {
         path:   path.to_owned(),
         status: status.to_owned(),
      });
   }
   Ok(body.to_owned())
}

/// Probes the client whose debug shell listens at `shell` (`host:port`) and
/// takes `token`.
///
/// # Errors
///
/// When the debug shell cannot be asked, which says nothing about Discord.
pub fn probe(shell: &str, token: &str) -> Result<Report, Error> {
   let mut report = Report::default();
   let shape = |path: &str| {
      Error::Shape {
         path: path.to_owned(),
      }
   };

   let health = ask(shell, token, "GET", "/health", &[])?;
   let health = serde_json::from_str::<Health>(&health).map_err(|_| shape("/health"))?;
   report
      .notes
      .push(format!("{} hooks recorded", health.patches.len()));
   for patch in health.patches {
      if let Some(error) = patch.error {
         report
            .failures
            .push(format!("hook {} did not land: {error}", patch.name));
      }
   }

   let plugins = ask(shell, token, "GET", "/plugins", &[])?;
   let plugins = serde_json::from_str::<Vec<Plugin>>(&plugins).map_err(|_| shape("/plugins"))?;
   for plugin in plugins.iter().filter(|plugin| plugin.enabled) {
      if let Some(error) = &plugin.error {
         report
            .failures
            .push(format!("plugin {} did not start: {error}", plugin.name));
      }
   }

   let command = |request: &str| ask(shell, token, "POST", "/commands", request.as_bytes());
   let guilds = command(r#"{"type":"list_guilds"}"#)?;
   let muted = if let Some(guild) = discord::first_guild(&guilds) {
      Some(command(&format!(
         r#"{{"type":"guild_mute_settings","guild_id":"{guild}"}}"#
      ))?)
   } else {
      report
         .failures
         .push("the account is in no server, so the client is signed out".to_owned());
      None
   };
   let unread = command(r#"{"type":"list_unread_channels"}"#)?;
   let answers = [
      (Reply::ListGuilds, "list_guilds", Some(guilds)),
      (
         Reply::ListUnreadChannels,
         "list_unread_channels",
         Some(unread),
      ),
      (Reply::GuildMuteSettings, "guild_mute_settings", muted),
      (
         Reply::GetSettings,
         "get_settings",
         Some(command(r#"{"type":"get_settings"}"#)?),
      ),
      (
         Reply::GetLocale,
         "get_locale",
         Some(command(r#"{"type":"get_locale"}"#)?),
      ),
      (
         Reply::ListRelationships,
         "list_relationships",
         Some(command(
            r#"{"type":"list_relationships","filter":"online"}"#,
         )?),
      ),
   ];

   for (reply, name, answer) in answers {
      let Some(answer) = answer else { continue };
      match reply.check(&answer) {
         Ok(extra) if extra.len() > CROWD => {
            report
               .notes
               .push(format!("{name} also sends {} other fields", extra.len()));
         },
         Ok(extra) => {
            for field in extra {
               report.notes.push(format!("{name} also sends {field}"));
            }
         },
         Err(drift) => {
            report
               .failures
               .push(format!("{name} no longer fits: {drift}"));
         },
      }
   }
   Ok(report)
}

/// The server and channel [`read_state`] needs on the account.
const SERVER: &str = "sunbird gif test";
const CHANNEL: &str = "probe-muted";

const API: &str = "https://discord.com/api/v10";

const SCRIPT: Duration = Duration::from_secs(20);
/// How long the client gets to take in a message or an ack.
pub const SETTLE: Duration = Duration::from_secs(4);

#[derive(Deserialize)]
struct Fixture {
   server:  String,
   channel: String,
   me:      String,
}

#[derive(Serialize)]
struct Mentions<'a> {
   users: [&'a str; 1],
}

#[derive(Serialize)]
struct Ping<'a> {
   content:          String,
   allowed_mentions: Mentions<'a>,
}

#[derive(Deserialize)]
struct Posted {
   id: String,
}

/// One request to Discord as the bot `token` signs in, and the status and
/// body of its answer. curl reads the token on stdin, so no argument list
/// shows it.
fn bot(
   token: &str,
   method: &str,
   path: &str,
   body: Option<&str>,
) -> Result<(String, String), Error> {
   let failed = |source| {
      Error::Io {
         path: "curl".to_owned(),
         source,
      }
   };
   let mut curl = Command::new("curl");
   curl.args([
      "--silent",
      "--show-error",
      "--max-time",
      "20",
      "--config",
      "-",
   ]);
   curl.args(["--request", method, "--write-out", "\n%{http_code}"]);
   if let Some(body) = body {
      curl.args(["--header", "content-type: application/json", "--data", body]);
   }

   let mut curl = curl
      .arg(format!("{API}{path}"))
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      .spawn()
      .map_err(failed)?;
   if let Some(mut config) = curl.stdin.take() {
      writeln!(config, "header = \"Authorization: Bot {token}\"").map_err(failed)?;
   }
   let answer = curl.wait_with_output().map_err(failed)?;

   let answer = String::from_utf8_lossy(&answer.stdout);
   let (body, status) = answer.rsplit_once('\n').unwrap_or(("", &answer));
   Ok((status.to_owned(), body.to_owned()))
}

/// Runs `body`, the body of an async function, in the client's console and
/// returns what it returns. The console logs what it is sent and what it
/// answers, so `body` and its result must hold no secret.
fn script(shell: &str, token: &str, step: &'static str, body: &str) -> Result<String, Error> {
   let run = format!(
      "globalThis.__probed = undefined; (async () => {{{body}}})().then(done => {{ \
       globalThis.__probed = String(done); }}, failed => {{ globalThis.__probed = 'ERR ' + \
       failed; }}); 'started'"
   );
   ask(shell, token, "POST", "/eval", run.as_bytes())?;
   let poll = Duration::from_millis(500);
   let mut waited = Duration::ZERO;
   while waited < SCRIPT {
      thread::sleep(poll);
      waited += poll;
      let done = ask(shell, token, "POST", "/eval", b"globalThis.__probed")?;
      if done != "undefined" {
         return Ok(done);
      }
   }
   Err(Error::Slow { step })
}

/// Checks Discord's read state rules on the client at `shell` against the
/// harness's.
///
/// A ping in a muted channel stays out of `list_unread_channels`, counts on
/// the server's badge, and goes when the server is acked. The account needs
/// a server named `sunbird gif test` with a channel `probe-muted` that it has
/// muted, and the bot `bot_token` signs in must be in that server, since it
/// posts the ping and deletes it again.
///
/// # Errors
///
/// When the debug shell or curl cannot be asked, or the test server is not
/// set up.
pub fn read_state(shell: &str, token: &str, bot_token: &str) -> Result<Report, Error> {
   muted_ping(shell, token, bot_token, "after the ack", |server| {
      let acked = format!(r#"{{"type":"ack_guilds","guild_ids":["{server}"]}}"#);
      ask(shell, token, "POST", "/commands", acked.as_bytes()).map(drop)
   })
}

#[derive(Serialize)]
struct Press {
   slot: MountSlot,
}

#[derive(Serialize)]
pub struct Set<'a> {
   pub key:   &'a str,
   pub value: Chosen,
}

/// Checks the read-all plugin on the client at `shell` against its tests on
/// the harness's Discord.
///
/// The bot pings the account in the muted channel [`read_state`] uses, and a
/// press on the button read-all has in the server list must clear that ping
/// from the server's badge. `wasm`, the built `plugins/read-all`, replaces
/// the client's own first, which may be older than the tests. A read-all
/// that was off is turned on for the probe and off again after it, and for
/// the press its setting of servers to skip names every server but the test
/// one, so the account's other servers stay as they were.
///
/// # Errors
///
/// When the debug shell or curl cannot be asked, or the test server or the
/// plugin is not there.
pub fn read_all(shell: &str, token: &str, bot_token: &str, wasm: &[u8]) -> Result<Report, Error> {
   const PLUGIN: &str = "read-all";
   const SKIPPED: &str = "blacklistedGuildIds";
   let shape = |path: &str| {
      Error::Shape {
         path: path.to_owned(),
      }
   };
   ask(shell, token, "PUT", &format!("/plugins/{PLUGIN}"), wasm)?;
   let plugins = ask(shell, token, "GET", "/plugins", &[])?;
   let plugins = serde_json::from_str::<Vec<Plugin>>(&plugins).map_err(|_| shape("/plugins"))?;
   let Some(plugin) = plugins.iter().find(|plugin| plugin.name == PLUGIN) else {
      return Err(Error::Fixture {
         missing: format!("no plugin {PLUGIN}"),
      });
   };
   let switch = |turn: &str| {
      let path = format!("/plugins/{PLUGIN}/{turn}");
      ask(shell, token, "POST", &path, &[]).map(drop)
   };
   if !plugin.enabled {
      switch("enable")?;
   }
   thread::sleep(SETTLE);

   let skipped = plugin
      .settings
      .iter()
      .find_map(|held| {
         match &held.value {
            Some(Chosen::Text(ids)) if held.key == SKIPPED => Some(ids.as_str()),
            _ => None,
         }
      })
      .unwrap_or_default();
   let setting = format!("/plugins/{PLUGIN}/setting");
   let skip = |ids: String| {
      let set = serde_json::to_vec(&Set {
         key:   SKIPPED,
         value: Chosen::Text(ids),
      })
      .map_err(|_| shape(&setting))?;
      ask(shell, token, "POST", &setting, &set).map(drop)
   };

   let buttons = format!("/plugins/{PLUGIN}/buttons");
   let found = ask(shell, token, "GET", &buttons, &[]).and_then(|slots| {
      serde_json::from_str::<Vec<MountSlot>>(&slots).map_err(|_| shape(&buttons))
   });
   let report = found.and_then(|slots| {
      if !slots.contains(&MountSlot::ServerList) {
         return Ok(Report {
            failures: vec![format!("{PLUGIN} has no button in the server list")],
            notes:    Vec::new(),
         });
      }
      let press = serde_json::to_vec(&Press {
         slot: MountSlot::ServerList,
      })
      .map_err(|_| shape(&buttons))?;
      muted_ping(
         shell,
         token,
         bot_token,
         "after read-all's button",
         |server| {
            let guilds = ask(
               shell,
               token,
               "POST",
               "/commands",
               br#"{"type":"list_guilds"}"#,
            )?;
            let guilds = discord::guild_ids(&guilds).ok_or_else(|| shape("/commands"))?;
            let others = guilds.iter().map(String::as_str).filter(|id| *id != server);
            let already = skipped
               .split(',')
               .map(str::trim)
               .filter(|id| !id.is_empty());
            skip(others.chain(already).collect::<Vec<&str>>().join(","))?;
            ask(shell, token, "POST", &buttons, &press).map(drop)
         },
      )
   });
   let restored = skip(skipped.to_owned());
   if !plugin.enabled {
      switch("disable")?;
   }
   restored?;
   report
}

/// Has the bot ping the account in its muted test channel, runs `clear` with
/// the test server's id, and reports where the client differs from what the
/// harness's Discord plays before the ping, after it and after an ack, which
/// is what `clear` must come to.
fn muted_ping(
   shell: &str,
   token: &str,
   bot_token: &str,
   cleared: &'static str,
   clear: impl Fn(&str) -> Result<(), Error>,
) -> Result<Report, Error> {
   let found = script(
      shell,
      token,
      "finding the test server",
      &format!(
         r#"const guilds = await phoenix.discord.command("list_guilds");
            const guild = guilds.find(guild => guild.name === "{SERVER}");
            if (!guild) return "no server {SERVER}";
            const channels = await phoenix.discord.command("list_channels", {{guild_id: guild.id}});
            const channel = channels.find(channel => channel.name === "{CHANNEL}");
            if (!channel) return "no channel {CHANNEL}";
            const me = (await phoenix.discord.get("/users/@me")).json().id;
            return JSON.stringify({{server: guild.id, channel: channel.id, me}});"#
      ),
   )?;
   let fixture =
      serde_json::from_str::<Fixture>(&found).map_err(|_| Error::Fixture { missing: found })?;

   let command = |request: &str| ask(shell, token, "POST", "/commands", request.as_bytes());
   let seen = || {
      thread::sleep(SETTLE);
      let guilds = command(r#"{"type":"list_guilds"}"#)?;
      let unread = command(r#"{"type":"list_unread_channels"}"#)?;
      Seen::of(&guilds, &unread, &fixture.server, &fixture.channel).ok_or_else(|| {
         Error::Shape {
            path: "/commands".to_owned(),
         }
      })
   };
   let ack = || {
      command(&format!(
         r#"{{"type":"ack_guilds","guild_ids":["{}"]}}"#,
         fixture.server
      ))
   };

   // A run that died half way leaves its ping behind.
   ack()?;
   let before = seen()?;
   let ping = serde_json::to_string(&Ping {
      content:          format!("<@{}> probe", fixture.me),
      allowed_mentions: Mentions {
         users: [&fixture.me],
      },
   })
   .map_err(|_| {
      Error::Shape {
         path: "/users/@me".to_owned(),
      }
   })?;
   let messages = format!("/channels/{}/messages", fixture.channel);
   let (posted, message) = bot(bot_token, "POST", &messages, Some(&ping))?;
   let pinged = seen()?;
   let ran = clear(&fixture.server);
   let acked = seen()?;

   let mut report = Report::default();
   if let Ok(message) = serde_json::from_str::<Posted>(&message) {
      let (deleted, _) = bot(
         bot_token,
         "DELETE",
         &format!("{messages}/{}", message.id),
         None,
      )?;
      if deleted != "204" {
         report
            .failures
            .push(format!("the bot left its ping in the channel: {deleted}"));
      }
   }
   ran?;
   if posted != "200" {
      report
         .failures
         .push(format!("the bot did not post the ping: {posted}"));
      return Ok(report);
   }
   let Some(played) = discord::muted_ping() else {
      report
         .failures
         .push("the harness's Discord could not play a muted ping".to_owned());
      return Ok(report);
   };
   let steps = ["before the ping", "after the ping", cleared];
   for ((step, real), fake) in steps.into_iter().zip([before, pinged, acked]).zip(played) {
      if real == fake {
         report.notes.push(format!("{step}: {real}"));
      } else {
         report.failures.push(format!(
            "{step}: Discord shows {real}, the harness plays {fake}"
         ));
      }
   }
   Ok(report)
}

/// How long the canary gets to start and Discord to draw a frame with it.
const DRAW: Duration = Duration::from_secs(6);

/// Installs `wasm`, the built `plugins/canary`, on the client at `shell` and
/// reads from the log which places it got and which Discord drew.
///
/// A place the client refuses fails, unless the client's platform has no
/// such place. So does a client that drew none of them, since then no render
/// hook landed or no channel was open to draw in.
///
/// # Errors
///
/// When the debug shell cannot be asked or does not take the plugin.
pub fn canary(shell: &str, token: &str, wasm: &[u8]) -> Result<Report, Error> {
   ask(shell, token, "PUT", "/plugins/canary", wasm)?;
   ask(shell, token, "POST", "/plugins/canary/enable", &[])?;
   thread::sleep(DRAW);
   let log = ask(shell, token, "GET", "/logs", &[]);
   ask(shell, token, "DELETE", "/plugins/canary", &[])?;
   let log = log?;

   let mut report = Report::default();
   let mut said = log
      .lines()
      .filter_map(|line| line.split_once("canary: ").map(|(_, said)| said))
      .collect::<Vec<&str>>();
   said.sort_unstable();
   said.dedup();

   for line in &said {
      match line.split_once(' ') {
         Some(("refused", place)) if place.ends_with("not-on-this-platform") => {
            report.notes.push(format!("this platform has no {place}"));
         },
         Some(("refused", place)) => report.failures.push(format!("refused {place}")),
         _ => report.notes.push((*line).to_owned()),
      }
   }
   if !said.iter().any(|line| line.starts_with("got ")) {
      report
         .failures
         .push("the canary logged nothing, so it did not start".to_owned());
   } else if !said.iter().any(|line| line.starts_with("drew ")) {
      report.failures.push(
         "Discord drew none of the canary's decorations: open a channel with messages first"
            .to_owned(),
      );
   }
   Ok(report)
}

/// A real id holds the millisecond it was made in above its low 22 bits, and
/// the harness counts its ids up from far below that.
const MADE: u32 = 22;

/// Presses every button of every plugin that is on, and fails where a plugin
/// then holds an error or a hook no longer stands.
///
/// # Errors
///
/// When the debug shell cannot be asked, or the account is not the harness's.
pub fn buttons(shell: &str, token: &str) -> Result<Report, Error> {
   let shape = |path: &str| {
      Error::Shape {
         path: path.to_owned(),
      }
   };
   let guilds = ask(
      shell,
      token,
      "POST",
      "/commands",
      br#"{"type":"list_guilds"}"#,
   )?;
   let guilds = discord::guild_ids(&guilds).ok_or_else(|| shape("/commands"))?;
   if let Some(server) = guilds
      .into_iter()
      .find(|id| id.parse::<u64>().map_or(true, |id| id >> MADE != 0))
   {
      return Err(Error::Real { server });
   }

   let plugins = ask(shell, token, "GET", "/plugins", &[])?;
   let plugins = serde_json::from_str::<Vec<Plugin>>(&plugins).map_err(|_| shape("/plugins"))?;
   let mut report = Report::default();
   let mut pressed = 0_usize;
   for plugin in plugins.iter().filter(|plugin| plugin.enabled) {
      let path = format!("/plugins/{}/buttons", plugin.name);
      let slots = ask(shell, token, "GET", &path, &[])?;
      let slots = serde_json::from_str::<Vec<MountSlot>>(&slots).map_err(|_| shape(&path))?;
      for slot in slots {
         let press = serde_json::to_vec(&Press { slot }).map_err(|_| shape(&path))?;
         if let Err(error) = ask(shell, token, "POST", &path, &press) {
            report
               .failures
               .push(format!("{} did not take a press: {error}", plugin.name));
         }
         pressed += 1;
      }
   }
   report.notes.push(format!("{pressed} buttons pressed"));
   thread::sleep(SETTLE);

   let after = probe(shell, token)?;
   report.failures.extend(after.failures);
   Ok(report)
}
