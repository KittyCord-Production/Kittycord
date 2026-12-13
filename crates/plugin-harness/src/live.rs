//! The steps of the live check: a real client signed into the Discord that
//! [`serve`](crate::serve) plays takes its events, and what its plugins did
//! with them is read back from the client.
//!
//! The machine around it (the names pointed at the fake, the certificate, the
//! keyring, the display) is the caller's to set up.

use std::{
   fs,
   path::Path,
   process::{
      Command,
      Stdio,
   },
   thread,
   time::{
      Duration,
      Instant,
   },
};

use phoenix_runtime::{
   Chosen,
   store,
};
use serde::Deserialize;

use crate::{
   probe::{
      self,
      Error,
      Plugin,
      Report,
      Set,
      ask,
   },
   recorder::ACCOUNT,
   server::{
      Told,
      Where,
   },
};

/// How long a client gets from its start to having the account signed in. Windows under QEMU
/// took 150 seconds to its first window, most of it the loader's first locator scan.
const START: Duration = Duration::from_secs(if cfg!(windows) { 360 } else { 180 });
/// How long the client gets to take in an event or a link.
const TAKEN: Duration = Duration::from_secs(20);
/// How long the client gets to draw a channel a link opened.
const DRAWN: Duration = Duration::from_secs(10);

/// What a message the fake's user says holds, picked for what plugins that
/// rewrite, colour or hide messages have to take without an error.
const SAID: [&str; 6] = [
   "",
   "pushed by the harness",
   "**bold** ||spoiler|| `code` <@1> @everyone <#1> <:name:1>",
   "https://example.com/a.gif\nhttps://example.com/b.png",
   "\u{202e}\u{1f600} \u{627}\u{644}\u{639}\u{631}\u{628}\u{64a}\u{629}",
   // Discord's longest message.
   LONGEST,
];
const LONGEST: &str = match str::from_utf8(&[b'x'; 4000]) {
   Ok(longest) => longest,
   Err(_) => "",
};

/// The pieces a random message is put together from.
const PIECES: [&str; 20] = [
   "hello",
   "**",
   "||",
   "`",
   "```rs\nfn main() {}\n```",
   "> ",
   "# ",
   "<@1>",
   "<@&1>",
   "<#1>",
   "@everyone",
   "<:name:1>",
   "<a:name:1>",
   "<t:0:R>",
   "https://example.com/post?utm_source=mail&id=3",
   "[text](https://example.com)",
   "\u{1f600}",
   "\u{202e}",
   "\u{200b}",
   "\u{627}\u{644}\u{639}\u{631}\u{628}\u{64a}\u{629}",
];
const JOINS: [&str; 3] = ["", " ", "\n"];
/// How many random messages the fake's user says.
const RANDOM: usize = 24;

/// Xorshift64, which repeats a run from its seed.
struct Random(u64);

impl Random {
   fn below(&mut self, limit: usize) -> usize {
      self.0 ^= self.0 << 13;
      self.0 ^= self.0 >> 7;
      self.0 ^= self.0 << 17;
      usize::try_from(self.0 % limit as u64).unwrap_or_default()
   }

   fn message(&mut self) -> String {
      let mut message = String::new();
      for _ in 0..=self.below(8) {
         message.push_str(PIECES[self.below(PIECES.len())]);
         message.push_str(JOINS[self.below(JOINS.len())]);
      }
      message
   }
}

/// What the fake's user does in its channel.
enum Push<'push> {
   Say(&'push str),
   /// The newest message now says this.
   Edit(&'push str),
   /// Of the newest message.
   Delete,
   /// The account blocks the fake's second user.
   Block,
   /// That second user says this.
   Intrude(&'push str),
}

impl Push<'_> {
   const fn route(&self) -> &'static str {
      match self {
         Self::Say(_) => "/harness/say",
         Self::Edit(_) => "/harness/edit",
         Self::Delete => "/harness/delete",
         Self::Block => "/harness/block",
         Self::Intrude(_) => "/harness/intrude",
      }
   }

   const fn event(&self) -> &'static str {
      match self {
         Self::Say(_) | Self::Intrude(_) => "MESSAGE_CREATE",
         Self::Edit(_) => "MESSAGE_UPDATE",
         Self::Delete => "MESSAGE_DELETE",
         Self::Block => "RELATIONSHIP_ADD",
      }
   }

   const fn content(&self) -> &str {
      match self {
         Self::Say(content) | Self::Edit(content) | Self::Intrude(content) => content,
         Self::Delete | Self::Block => "",
      }
   }
}

/// A client started on the fake, and where to reach both.
pub struct Live<'live> {
   /// The client's debug shell, `host:port`.
   pub shell:  &'live str,
   /// The client's `LIBDISCORD_DATA_DIR`.
   pub data:   &'live Path,
   /// The fake, `host:port`, not through the proxy.
   pub fake:   &'live str,
   /// The command that starts the client, which a second run of hands a link
   /// to the first.
   pub client: &'live str,
   /// The built canary plugin.
   pub canary: &'live [u8],
   /// What the random messages are made from, to say the same ones again.
   pub seed:   u64,
}

/// Tries `step` until it gives something or `limit` passes.
fn wait<T>(
   what: &'static str,
   limit: Duration,
   mut step: impl FnMut() -> Option<T>,
) -> Result<T, Error> {
   let start = Instant::now();
   let mut poll = Duration::from_millis(25);

   loop {
      if let Some(found) = step() {
         return Ok(found);
      }
      if start.elapsed() >= limit {
         return Err(Error::Never {
            what,
            seconds: limit.as_secs(),
         });
      }
      thread::sleep(poll.min(limit.saturating_sub(start.elapsed())));
      poll = (poll * 2).min(Duration::from_millis(250));
   }
}

impl Live<'_> {
   /// What message `id` says in Discord's cache, once it is there.
   fn content(&self, id: u64) -> Option<String> {
      #[derive(Deserialize)]
      struct Kept {
         content: String,
      }

      let cache = self
         .data
         .join("store")
         .join(ACCOUNT.to_string())
         .join("cache.sqlite");
      let rows = store::sqlite(&cache, "SELECT v FROM messages WHERE k LIKE ?", &[format!(
         "%:{id:020}"
      )])
      .ok()?;
      serde_json::from_str::<Kept>(rows.first("v")?.text()?)
         .ok()
         .map(|kept| kept.content)
   }

   /// Has the fake's user do `push`, and waits for the client to take the
   /// event.
   fn taken(&self, token: &str, push: &Push<'_>) -> Result<(), Error> {
      ask(self.shell, token, "POST", "/clear", &[])?;
      self.push(push)?;
      let events = format!("/events?match={}", push.event());
      wait(push.event(), TAKEN, || {
         ask(self.shell, token, "GET", &events, &[])
            .ok()
            .filter(|seen| seen.contains(push.event()))
      })
      .map(drop)
   }

   /// clear-urls rewrites the event, so Discord stores the link without its
   /// tracker.
   fn clear_urls(&self, report: &mut Report) -> Result<(), Error> {
      let id = self.push(&Push::Say("https://example.com/post?utm_source=mail&id=3"))?;
      let kept = wait("Discord storing a message", TAKEN, || self.content(id))?;
      if kept != "https://example.com/post?id=3" {
         report
            .failures
            .push("clear-urls left the tracker on a link Discord stored".to_owned());
      }
      Ok(())
   }

   /// no-blocked-messages drops what a blocked user says, so Discord never
   /// stores it.
   fn no_blocked_messages(&self, token: &str, report: &mut Report) -> Result<(), Error> {
      self.taken(token, &Push::Block)?;
      let blocked = self.push(&Push::Intrude("from someone blocked"))?;
      let kept = self.push(&Push::Say("after the blocked one"))?;
      wait("Discord storing a message", TAKEN, || {
         self.content(kept).map(drop)
      })?;
      if self.content(blocked).is_some() {
         report
            .failures
            .push("no-blocked-messages let a blocked user's message into Discord".to_owned());
      }

      // Discord keeps what a blocked user says, so the row missing above is the
      // plugin's doing.
      ask(
         self.shell,
         token,
         "POST",
         "/plugins/no-blocked-messages/disable",
         &[],
      )?;
      let shown = self.push(&Push::Intrude("with the plugin off"))?;
      let stored = wait("Discord storing a message", TAKEN, || self.content(shown));
      ask(
         self.shell,
         token,
         "POST",
         "/plugins/no-blocked-messages/enable",
         &[],
      )?;
      if stored.is_err() {
         report.failures.push(
            "Discord stored no message from a blocked user with no-blocked-messages off".to_owned(),
         );
      }
      Ok(())
   }

   /// Has the fake do `push`, and gives the id of the message or user it
   /// changed.
   fn push(&self, push: &Push<'_>) -> Result<u64, Error> {
      let told = ask(
         self.fake,
         "",
         "POST",
         push.route(),
         push.content().as_bytes(),
      )?;
      serde_json::from_str::<Told>(&told)
         .map(|told| told.id)
         .map_err(|_| {
            Error::Shape {
               path: push.route().to_owned(),
            }
         })
   }

   /// block-keywords drops the event, so Discord never stores the message.
   fn block_keywords(&self, token: &str, report: &mut Report) -> Result<(), Error> {
      const SETTING: &str = "/plugins/block-keywords/setting";
      let set = serde_json::to_vec(&Set {
         key:   "blockedWords",
         value: Chosen::Text("spoiler".to_owned()),
      })
      .map_err(|_| {
         Error::Shape {
            path: SETTING.to_owned(),
         }
      })?;
      ask(self.shell, token, "POST", SETTING, &set)?;

      let blocked = self.push(&Push::Say("a huge SPOILER"))?;
      let kept = self.push(&Push::Say("nothing to see"))?;
      wait("Discord storing a message", TAKEN, || {
         self.content(kept).map(drop)
      })?;
      if self.content(blocked).is_some() {
         report
            .failures
            .push("block-keywords let a message with a blocked word into Discord".to_owned());
      }
      Ok(())
   }

   /// Runs every step, and reports what did not hold.
   ///
   /// # Errors
   ///
   /// When the client never comes up, or the debug shell or the fake cannot
   /// be asked.
   pub fn run(&self) -> Result<Report, Error> {
      let shell = self.shell;
      let shape = |path: &str| {
         Error::Shape {
            path: path.to_owned(),
         }
      };
      let home = self.data.join("sunbird");
      let token = wait("the debug shell's token", START, || {
         fs::read_to_string(home.join("debug-shell-token"))
            .ok()
            .filter(|token| !token.trim().is_empty())
      })?;
      let token = token.trim();
      wait("the account signing in", START, || {
         probe::count(shell, token, "SELECT k FROM guilds")
            .ok()
            .filter(|&servers| servers > 0)
      })?;
      // Plugins start once the account is in.
      thread::sleep(probe::SETTLE);

      let mut report = Report::default();
      let listed = ask(shell, token, "GET", "/plugins", &[])?;
      let listed = serde_json::from_str::<Vec<Plugin>>(&listed).map_err(|_| shape("/plugins"))?;
      let built = fs::read_dir(home.join("plugins"))
         .into_iter()
         .flatten()
         .filter_map(Result::ok)
         .filter(|entry| entry.path().extension().is_some_and(|kind| kind == "wasm"))
         .count();
      let started = listed
         .iter()
         .filter(|plugin| plugin.enabled && plugin.error.is_none())
         .count();
      report
         .notes
         .push(format!("{started} of {} plugins started", listed.len()));
      if listed.len() < built {
         report.failures.push(format!(
            "the client lists {} plugins of the {built} in its folder",
            listed.len()
         ));
      }
      report.take(probe::probe(shell, token)?);

      let spot = ask(self.fake, "", "GET", "/harness/channel", &[])?;
      let spot = serde_json::from_str::<Where>(&spot).map_err(|_| shape("/harness/channel"))?;
      let link = format!("discord://-/channels/{}/{}", spot.server, spot.channel);
      let mut second = Command::new(self.client)
         .arg(&link)
         .stdout(Stdio::null())
         .stderr(Stdio::null())
         .spawn()
         .map_err(|source| {
            Error::Io {
               path: self.client.to_owned(),
               source,
            }
         })?;
      // A second start hands its link to the running client and ends, on
      // some builds only when that client does.
      thread::spawn(move || second.wait());

      report.take(probe::check_canary(shell, token, self.canary, || {
         let start = Instant::now();

         loop {
            let log = ask(shell, token, "GET", "/logs", &[])?;
            let remaining = (DRAWN + probe::DRAW).saturating_sub(start.elapsed());
            let initialized = log.contains("canary: got cache");
            let drew_message = log.contains("canary: drew message-");

            if remaining.is_zero() || (initialized && drew_message) {
               return Ok(log);
            }

            thread::sleep(remaining.min(Duration::from_millis(250)));
         }
      })?);

      report.take(probe::buttons(shell, token)?);

      let pushes = SAID
         .iter()
         .map(|said| Push::Say(said))
         .chain([Push::Edit("edited by the harness"), Push::Delete]);
      for push in pushes {
         self.taken(token, &push)?;
      }
      let mut random = Random(self.seed.max(1));
      for _ in 0..RANDOM {
         self.taken(token, &Push::Say(&random.message()))?;
      }
      report.notes.push(format!("{RANDOM} random messages taken"));

      self.clear_urls(&mut report)?;
      self.block_keywords(token, &mut report)?;
      self.no_blocked_messages(token, &mut report)?;

      report.take(probe::probe(shell, token)?);
      Ok(report)
   }
}
