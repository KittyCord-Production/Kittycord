//! Checks a running client through its debug shell: that Sunbird's hooks
//! landed, that its plugins started, and that the rows of its cache the
//! plugins read still parse as the rows the harness's Discord writes.
//!
//! [`probe`] only reads. Nothing a client sends is printed or kept, beyond
//! the names of hooks, plugins and JSON fields: the console blanks every
//! string and number of a cache row before it leaves. [`canary`] installs the
//! canary plugin, reads what it logged, and takes it out again. [`buttons`]
//! presses every button every plugin holds, which acts as the account, so it
//! runs only on the harness's own.

use std::{
   collections::BTreeSet,
   io::{
      self,
      Read as _,
      Write as _,
   },
   net::TcpStream,
   thread,
   time::{
      Duration,
      Instant,
   },
};

use phoenix_runtime::{
   Chosen,
   MountSlot,
};
use serde::{
   Deserialize,
   Serialize,
};

use crate::cache::Table;

#[derive(Debug, flub::Error)]
pub enum Error {
   #[error("{path}: {source}")]
   Io { path: String, source: io::Error },
   #[error("{path}: the debug shell answered {status}")]
   Status { path: String, status: String },
   #[error("{path}: the debug shell's answer is not the JSON expected")]
   Shape { path: String },
   #[error(
      "buttons are pressed only on the harness's account, and this one is in {servers} real \
       servers"
   )]
   Real { servers: usize },
   #[error("{what} did not happen in {seconds} seconds")]
   Never { what: &'static str, seconds: u64 },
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
}

/// The most fields of a table the harness does not write that a report names.
const CROWD: usize = 12;

/// How long an answer of the debug shell may take.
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

   if count(shell, token, "SELECT k FROM guilds")? == 0 {
      report
         .failures
         .push("the cache holds no server, so the client is signed out".to_owned());
   }
   if count(shell, token, PRELOADED)? == 0 {
      report
         .failures
         .push("the cache holds no PreloadedUserSettings".to_owned());
   }
   for table in Table::CHECKED {
      let name = table.name();
      let mut extra = BTreeSet::new();
      for row in blank_rows(shell, token, table)? {
         match table.check(&row) {
            Ok(fields) => extra.extend(fields),
            Err(drift) => {
               report
                  .failures
                  .push(format!("{name} no longer fits: {drift}"));
               break;
            },
         }
      }
      if extra.len() > CROWD {
         report
            .notes
            .push(format!("{name} also keeps {} other fields", extra.len()));
      } else {
         for field in extra {
            report.notes.push(format!("{name} also keeps {field}"));
         }
      }
   }
   Ok(report)
}

const PRELOADED: &str = "SELECT k FROM user_settings_proto WHERE k = 'settings.preloaded'";

const SCRIPT: Duration = Duration::from_secs(20);
/// How long the client gets to take in a message or an ack.
pub const SETTLE: Duration = Duration::from_secs(4);

/// How many rows `query` finds in the client's cache.
pub fn count(shell: &str, token: &str, query: &str) -> Result<usize, Error> {
   let found = script(
      shell,
      token,
      "counting cache rows",
      &format!("return (await phoenix.stores.sql({query:?})).length;"),
   )?;
   found.parse().map_err(|_| {
      Error::Shape {
         path: "/eval".to_owned(),
      }
   })
}

/// Up to 50 of `table`'s values in the client's cache, as JSON. The console
/// blanks every string and zeroes every number before they leave it, which
/// keeps a field's type and drops the account's data.
fn blank_rows(shell: &str, token: &str, table: Table) -> Result<Vec<String>, Error> {
   let query = format!("SELECT CAST(v AS TEXT) AS v FROM {} LIMIT 50", table.name());
   let found = script(
      shell,
      token,
      "reading the cache",
      &format!(
         r#"const blank = value => value === null ? null
               : Array.isArray(value) ? value.slice(0, 3).map(blank)
               : typeof value === "object"
                  ? Object.fromEntries(Object.entries(value).map(([key, inner]) => [key, blank(inner)]))
               : typeof value === "string" ? ""
               : typeof value === "number" ? 0
               : value;
            const rows = await phoenix.stores.sql({query:?});
            return JSON.stringify(rows.map(row => JSON.stringify(blank(JSON.parse(row.v)))));"#
      ),
   )?;
   serde_json::from_str::<Vec<String>>(&found).map_err(|_| {
      Error::Shape {
         path: format!("the cache's {}", table.name()),
      }
   })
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
   let start = Instant::now();
   let mut poll = Duration::from_millis(25);

   while start.elapsed() < SCRIPT {
      thread::sleep(poll.min(SCRIPT.saturating_sub(start.elapsed())));
      poll = (poll * 2).min(Duration::from_millis(500));
      let done = ask(shell, token, "POST", "/eval", b"globalThis.__probed")?;
      if done != "undefined" {
         return Ok(done);
      }
   }

   Err(Error::Slow { step })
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

/// How long the canary gets to start and Discord to draw a frame with it.
pub const DRAW: Duration = Duration::from_secs(6);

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
   check_canary(shell, token, wasm, || {
      thread::sleep(DRAW);
      ask(shell, token, "GET", "/logs", &[])
   })
}

pub fn check_canary(
   shell: &str,
   token: &str,
   wasm: &[u8],
   read: impl FnOnce() -> Result<String, Error>,
) -> Result<Report, Error> {
   ask(shell, token, "PUT", "/plugins/canary", wasm)?;
   ask(shell, token, "POST", "/plugins/canary/enable", &[])?;
   let log = read();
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
   let real = count(
      shell,
      token,
      &format!("SELECT k FROM guilds WHERE CAST(k AS INTEGER) >> {MADE} != 0"),
   )?;
   if real > 0 {
      return Err(Error::Real { servers: real });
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
