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
//! server and checks that the client shows what the harness's Discord plays.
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
   Paths,
   Reply,
   Session,
};

const USAGE: &str = "usage: plugin-harness <libstand_in.so> <events> <plugins dir> <host> \
                     [plugin]\n       plugin-harness contract <command>\n       plugin-harness probe \
                     <host:port> [read-state | canary <canary.wasm>]";

fn main() -> misstep::Result<ExitCode> {
   misstep::install_panic_hook();
   let args = env::args().skip(1).collect::<Vec<String>>();
   match args.as_slice() {
      [contract, command] if contract == "contract" => check(command),
      [probe, shell] if probe == "probe" => live(shell, &Probe::Shapes),
      [probe, shell, rules] if probe == "probe" && rules == "read-state" => {
         live(shell, &Probe::ReadState)
      },
      [probe, shell, canary, wasm] if probe == "probe" && canary == "canary" => {
         live(shell, &Probe::Canary(fs::read(wasm).with_context(|| wasm.clone())?))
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
   /// With the built canary plugin.
   Canary(Vec<u8>),
}

/// Probes the client whose debug shell is at `shell`.
fn live(shell: &str, probe: &Probe) -> misstep::Result<ExitCode> {
   let token = env::var("SUNBIRD_DEBUG_TOKEN").context("SUNBIRD_DEBUG_TOKEN is not set")?;
   let token = token.trim();
   let report = match probe {
      Probe::Shapes => plugin_harness::probe(shell, token)?,
      Probe::ReadState => plugin_harness::read_state(shell, token)?,
      Probe::Canary(wasm) => plugin_harness::canary(shell, token, wasm)?,
   };
   for note in &report.notes {
      println!("note  {note}");
   }
   for failure in &report.failures {
      println!("FAIL  {failure}");
   }
   println!("{} failed", report.failures.len());
   Ok(if report.failures.is_empty() {
      ExitCode::SUCCESS
   } else {
      ExitCode::FAILURE
   })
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
