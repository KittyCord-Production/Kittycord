//! Starts built plugins with no Discord and reports the ones that fail.
//!
//! `plugin-harness <libstand_in.so> <events> <plugins dir> <host>` starts
//! every `.wasm` in the folder as `host` (android, ios, linux, macos or
//! windows), each in a process of its own since the runtime starts once per
//! process, as many at a time as there are cores. `<events>` is what `sigscan
//! <binary> events` prints for the Discord build the plugins should run on, and
//! the stand-in plays that build's gateway. A plugin passes when it ends up on,
//! or unsupported on `host` by its own manifest. One that is on is then turned
//! off, which must take back everything it registered, and on again, which
//! must repeat the calls of its first start. Exits 1 when one fails, after
//! printing what it asked of the platform.
//!
//! With a plugin's name as a fifth argument it starts that plugin alone and
//! prints every platform call it made.
//!
//! `plugin-harness contract <command>` reads a real client's answer to
//! libdiscord's `<command>` on stdin and checks it against the reply the
//! harness's Discord plays. It prints the fields the client sends that the
//! harness lacks, and exits 1 when the answer no longer fits.
//!
//! `plugin-harness probe <host:port>` asks a running client's debug shell,
//! with its token in `SUNBIRD_DEBUG_TOKEN`: every hook landed, every plugin
//! that is on started, and the client's answers fit those contracts. It only
//! reads, and exits 1 when one of them does not hold. With `read-state` after
//! the address it instead pings the account in a muted channel of its test
//! server, as the bot whose token is in `SUNBIRD_PROBE_BOT`, and checks that
//! the client shows what the harness's Discord plays. With `read-all
//! <read-all.wasm>` it installs the built `plugins/read-all`, pings the same
//! way and presses the plugin's server list button, which must clear the
//! ping.
//! With `canary <canary.wasm>` it installs the built `plugins/canary` for a
//! moment and fails on a place the client refused it or when Discord drew
//! none of its decorations, which needs a channel with messages on screen.

use std::{
   collections::BTreeMap,
   env,
   fs,
   io::{
      self,
      Read as _,
   },
   num::NonZero,
   path::{
      Path,
      PathBuf,
   },
   process::{
      Command,
      ExitCode,
   },
   sync::{
      Mutex,
      PoisonError,
      atomic::{
         AtomicUsize,
         Ordering,
      },
   },
   thread,
};

use misstep::{
   OptionExt,
   ResultExt,
   bail,
};
use phoenix_runtime::PluginState;
use plugin_harness::{
   Host,
   Live,
   Paths,
   Reply,
   Report,
   Session,
};

const USAGE: &str = "usage: plugin-harness <libstand_in.so> <events> <plugins dir> <host> \
                     [plugin]\n       plugin-harness contract <command>\n       plugin-harness probe \
                     <host:port> [read-state | read-all <read-all.wasm> | canary <canary.wasm> | buttons]\n       \
                     plugin-harness serve <host:port>\n       plugin-harness live <host:port> <data folder> \
                     <fake host:port> <client> <canary.wasm>\n       plugin-harness sign-in <data folder>";

fn main() -> misstep::Result<ExitCode> {
   misstep::install_panic_hook();
   let args = env::args().skip(1).collect::<Vec<String>>();
   match args.as_slice() {
      [contract, command] if contract == "contract" => check(command),
      [probe, shell] if probe == "probe" => live(shell, &Probe::Shapes),
      [probe, shell, rules] if probe == "probe" && rules == "read-state" => {
         live(shell, &Probe::ReadState)
      },
      [probe, shell, buttons] if probe == "probe" && buttons == "buttons" => {
         live(shell, &Probe::Buttons)
      },
      [probe, shell, plugin, wasm] if probe == "probe" && plugin == "read-all" => {
         live(shell, &Probe::ReadAll(fs::read(wasm).with_context(|| wasm.clone())?))
      },
      [probe, shell, canary, wasm] if probe == "probe" && canary == "canary" => {
         live(shell, &Probe::Canary(fs::read(wasm).with_context(|| wasm.clone())?))
      },
      [live, shell, data, fake, client, canary] if live == "live" => {
         let canary = fs::read(canary).with_context(|| canary.clone())?;
         let seed = match env::var("SUNBIRD_LIVE_SEED") {
            Ok(seed) => seed.parse::<u64>().context("SUNBIRD_LIVE_SEED is not a number")?,
            // The same messages every run, so a change is never failed by ones it did not meet.
            Err(_) => 1,
         };
         let setup = Live {
            shell,
            data: Path::new(data),
            fake,
            client,
            canary: &canary,
            seed,
         };
         // Printed first, since a step that never happens ends the run with no report.
         println!("seed  {seed}");
         Ok(tell(&setup.run()?))
      },
      [serve, address] if serve == "serve" => {
         plugin_harness::serve(address).with_context(|| address.clone())?;
         Ok(ExitCode::SUCCESS)
      },
      [account, data] if account == "sign-in" => {
         plugin_harness::sign_in(Path::new(data)).with_context(|| data.clone())?;
         Ok(ExitCode::SUCCESS)
      },
      [_, _, plugins, host] => every(&args, Path::new(plugins), host),
      [stand_in, events, plugins, host, name] => {
         let host = host.parse::<Host>().ok().context(USAGE)?;
         let paths = Paths {
            stand_in: PathBuf::from(stand_in),
            events:   PathBuf::from(events),
            plugins:  PathBuf::from(plugins),
         };
         one(&paths, host, name)
      },
      _ => bail!("{USAGE}"),
   }
}

/// Checks the answer to `command` on stdin against the harness's reply.
fn check(command: &str) -> misstep::Result<ExitCode> {
   let reply = command.parse::<Reply>().ok().context(USAGE)?;
   let mut answer = String::new();
   io::stdin().read_to_string(&mut answer)?;

   match reply.check(&answer) {
      Ok(extra) => {
         for field in extra {
            println!("{command} also sends {field}");
         }
         Ok(ExitCode::SUCCESS)
      },
      Err(drift) => {
         println!("{command} no longer fits: {drift}");
         Ok(ExitCode::FAILURE)
      },
   }
}

/// What `probe` checks on a running client.
enum Probe {
   Shapes,
   ReadState,
   /// With the built read-all plugin.
   ReadAll(Vec<u8>),
   /// With the built canary plugin.
   Canary(Vec<u8>),
   /// Only on the harness's account, since the presses act as it.
   Buttons,
}

/// Probes the client whose debug shell is at `shell`.
fn live(shell: &str, probe: &Probe) -> misstep::Result<ExitCode> {
   let token = env::var("SUNBIRD_DEBUG_TOKEN").context("SUNBIRD_DEBUG_TOKEN is not set")?;
   let token = token.trim();
   let bot = || env::var("SUNBIRD_PROBE_BOT").context("SUNBIRD_PROBE_BOT is not set");
   let report = match probe {
      Probe::Shapes => plugin_harness::probe(shell, token)?,
      Probe::ReadState => plugin_harness::read_state(shell, token, bot()?.trim())?,
      Probe::ReadAll(wasm) => plugin_harness::read_all(shell, token, bot()?.trim(), wasm)?,
      Probe::Canary(wasm) => plugin_harness::canary(shell, token, wasm)?,
      Probe::Buttons => plugin_harness::buttons(shell, token)?,
   };
   Ok(tell(&report))
}

/// Prints `report`, and whether nothing in it failed.
fn tell(report: &Report) -> ExitCode {
   for note in &report.notes {
      println!("note  {note}");
   }
   for failure in &report.failures {
      println!("FAIL  {failure}");
   }
   println!("{} failed", report.failures.len());
   if report.failures.is_empty() {
      ExitCode::SUCCESS
   } else {
      ExitCode::FAILURE
   }
}

/// Starts each plugin in `plugins` in a child process and counts how they end.
fn every(args: &[String], plugins: &Path, host: &str) -> misstep::Result<ExitCode> {
   let mut names = fs::read_dir(plugins)
      .with_context(|| format!("{}", plugins.display()))?
      .filter_map(|entry| {
         let path = entry.ok()?.path();
         (path.extension()? == "wasm").then(|| path.file_stem()?.to_str().map(str::to_owned))?
      })
      .collect::<Vec<String>>();
   names.sort();

   let this = env::current_exe()?;
   let next = AtomicUsize::new(0);
   let ran = Mutex::new(BTreeMap::new());
   thread::scope(|scope| {
      for _ in 0..thread::available_parallelism().map_or(1, NonZero::get) {
         scope.spawn(|| {
            while let Some(name) = names.get(next.fetch_add(1, Ordering::Relaxed)) {
               let child = Command::new(&this).args(args).arg(name).output();
               ran.lock()
                  .unwrap_or_else(PoisonError::into_inner)
                  .insert(name, child);
            }
         });
      }
   });

   let (mut on, mut unsupported, mut failed) = (0, 0, 0);
   for (name, child) in ran.into_inner().unwrap_or_else(PoisonError::into_inner) {
      let child = child.context("starting a child")?;
      let trace = String::from_utf8_lossy(&child.stdout);
      match (child.status.success(), trace.lines().last()) {
         (true, Some("on")) => on += 1,
         (true, Some("unsupported")) => unsupported += 1,
         _ => {
            failed += 1;
            println!("{name} as {host}:");
            for line in trace
               .lines()
               .chain(String::from_utf8_lossy(&child.stderr).lines())
            {
               println!("   {line}");
            }
         },
      }
   }
   println!("{host}: {on} on, {unsupported} unsupported, {failed} failed");
   Ok(if failed == 0 {
      ExitCode::SUCCESS
   } else {
      ExitCode::FAILURE
   })
}

/// Starts plugin `name` as `host` and prints what it did, ending with how it
/// ended up.
fn one(paths: &Paths, host: Host, name: &str) -> misstep::Result<ExitCode> {
   let session = Session::start(paths, host, name)?;
   let outcome = outcome(&session)?;
   for line in session.trace() {
      println!("{line}");
   }
   match outcome {
      Ok(ended) => {
         println!("{ended}");
         Ok(ExitCode::SUCCESS)
      },
      Err(broken) => {
         println!("failed: {broken}");
         Ok(ExitCode::FAILURE)
      },
   }
}

/// How the started plugin ended up, `on` or `unsupported`, or the rule it
/// broke. A plugin that is on is also turned off and on again: off, it must
/// have taken back everything it registered with the platform, and on again
/// it must make the calls its first start made.
fn outcome(session: &Session) -> misstep::Result<Result<&'static str, String>> {
   match session.state()? {
      PluginState::On => {},
      PluginState::Unsupported { .. } => return Ok(Ok("unsupported")),
      PluginState::Off => return Ok(Err("it stayed off".to_owned())),
      PluginState::Failed(message) => return Ok(Err(message)),
   }
   let calls = || {
      session
         .trace()
         .iter()
         .filter_map(|line| line.split(' ').next().map(str::to_owned))
         .collect::<Vec<String>>()
   };
   let first = calls();

   session.turn(false)?;
   let kept = session.kept();
   if !kept.is_empty() {
      return Ok(Err(format!("turned off, it still held {kept:?}")));
   }
   let stopped = calls().len();

   session.turn(true)?;
   if let PluginState::Failed(message) = session.state()? {
      return Ok(Err(format!("turned on again: {message}")));
   }
   let again = calls().split_off(stopped);
   if again != first {
      return Ok(Err(format!(
         "turned on again, it called {again:?} where its first start called {first:?}"
      )));
   }
   Ok(Ok("on"))
}
