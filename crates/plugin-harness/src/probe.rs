//! Checks a running client through its debug shell: that Sunbird's hooks
//! landed, that its plugins started, and that the client's answers still fit
//! what the harness's Discord plays.
//!
//! [`probe`] only reads. [`read_state`] posts one message in a test server
//! and marks that server read, to see Discord's own rules at work. Nothing a
//! client sends is printed or kept, beyond the names of hooks, plugins and
//! JSON fields. [`canary`] installs the canary plugin, reads what it logged,
//! and takes it out again.

use std::{
   io::{
      self,
      Read as _,
      Write as _,
   },
   net::TcpStream,
   thread,
   time::Duration,
};

use serde::Deserialize;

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
struct Plugin {
   name:    String,
   enabled: bool,
   error:   Option<String>,
}

/// A command waits up to 30 seconds for the account to sign in.
const WAIT: Duration = Duration::from_secs(40);

/// One request to the debug shell at `shell`, and the body of its answer.
fn ask(shell: &str, token: &str, method: &str, path: &str, body: &[u8]) -> Result<String, Error> {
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
         .notes
         .push("guild_mute_settings not checked, the account is in no server".to_owned());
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
   ];

   for (reply, name, answer) in answers {
      let Some(answer) = answer else { continue };
      match reply.check(&answer) {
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

/// The server, channel and webhook [`read_state`] needs on the account.
const SERVER: &str = "sunbird gif test";
const CHANNEL: &str = "probe-muted";
const WEBHOOK: &str = "sunbird-probe";

const SCRIPT: Duration = Duration::from_secs(20);
/// How long the client gets to take in a message or an ack.
const SETTLE: Duration = Duration::from_secs(4);

#[derive(Deserialize)]
struct Fixture {
   server:  String,
   channel: String,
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
/// muted and that holds a webhook `sunbird-probe`, which posts the ping. The
/// webhook's token stays inside the client.
///
/// # Errors
///
/// When the debug shell cannot be asked or the test server is not set up.
pub fn read_state(shell: &str, token: &str) -> Result<Report, Error> {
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
            const hooks = await phoenix.discord.get(`/channels/${{channel.id}}/webhooks`);
            const hook = hooks.ok && hooks.json().find(hook => hook.name === "{WEBHOOK}");
            if (!hook) return "no webhook {WEBHOOK}";
            const me = (await phoenix.discord.get("/users/@me")).json().id;
            globalThis.__probe = {{me, hook: hook.id, token: hook.token}};
            return JSON.stringify({{server: guild.id, channel: channel.id}});"#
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
   let posted = script(
      shell,
      token,
      "posting the ping",
      r#"const probe = globalThis.__probe;
         const posted = await phoenix.fetch(
            `https://discord.com/api/v10/webhooks/${probe.hook}/${probe.token}`,
            {method: "POST", headers: {"content-type": "application/json"},
             body: JSON.stringify({content: `<@${probe.me}> probe`,
                                   allowed_mentions: {users: [probe.me]}})});
         return posted.status;"#,
   )?;
   let pinged = seen()?;
   ack()?;
   let acked = seen()?;

   let mut report = Report::default();
   if posted != "204" {
      report
         .failures
         .push(format!("the webhook did not post the ping: {posted}"));
      return Ok(report);
   }
   let Some(played) = discord::muted_ping() else {
      report
         .failures
         .push("the harness's Discord could not play a muted ping".to_owned());
      return Ok(report);
   };
   let steps = ["before the ping", "after the ping", "after the ack"];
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
