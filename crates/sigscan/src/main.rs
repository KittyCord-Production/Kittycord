//! `sigscan <library.so | Discord.exe | Discord.app/Contents/MacOS/Discord>
//! [command]`
//!
//! Loads an ELF or PE64 binary the way the OS loader maps it and dumps the
//! gateway registry the runtime would hook. On x86-64 files it also finds
//! code for you:
//!
//! - `strings <text>`: where `text` sits, the code that loads it, and the
//!   function around each load.
//! - `scan <pattern>`: where a byte pattern like `48 8D ?? 05` matches in code.
//! - `refs <addr> [end]`: the code and pointers that reference `addr`, or any
//!   of `addr..end`.
//! - `check [out]`: runs every locator the runtime uses on this file's platform
//!   and exits 1 if any misses, so a new Discord build can be vetted before
//!   shipping against it. With `out`, it also writes `events` to `out.events`.
//! - `events`: the gateway registry's event names, one per line.
//! - `dis <addr> [count]`: the bounds of the function holding `addr`, and
//!   `count` instructions from `addr` to that function's end.
//! - `ops <addr> [count]`: `count` decoded index ops from `addr`.
//! - `flat <from> [to]`: an arm64 function with its outlined stubs inlined.
//! - `source <suffix>`: the functions whose panic locations name a file ending
//!   in `suffix`.
//! - `explain <addr>`: what the function holding `addr` loads and calls.
//! - `explain <locator> <check> [--old <binary> <check>]`: the locator's line
//!   in this file's `check` output, and with a build it passed on, the three
//!   functions here most like each one it found there.
//! - `match <new> <old check> [new check]`: where each function a locator found
//!   sits on another build, from what both builds' functions load and call
//!   (`matcher.rs`).
//! - `colors`: a mobile library's color tables for `scripts/mobile-colors.py`.
//!   Its last line says whether the slot list Sunbird ships fits them.
//!
//! Addresses are hex at the file's preferred base. One below the base is an
//! RVA. Every address printed carries its RVA too, for a live process's base.

mod matcher;
mod matrix;
mod triage;

use std::{
   collections::HashMap,
   convert::Infallible,
   env::args_os,
   fs,
   io::{
      self,
      Write,
   },
   path::{
      Path,
      PathBuf,
   },
   str::FromStr,
   sync::LazyLock,
   thread::{
      Scope,
      ScopedJoinHandle,
   },
};

use misstep::{
   OptionExt,
   ResultExt,
};
use phoenix_hook::{
   arm64,
   image::{
      Format,
      Image,
   },
   pattern::Pattern,
   x86,
};
use phoenix_sigs::{
   Found,
   file::{
      BinaryFile,
      Machine,
   },
   index::{
      Index,
      Isa,
   },
   ios,
   locate::{
      self,
      Family,
      LOCATORS,
      mobile_theme::{
         self,
         ColorTables,
         SLOT,
      },
   },
   registry::GatewayRegistry,
};
use phoenix_themes::mobile::SlotMap;
use pound::Parse;

/// Finds the code Sunbird hooks in a Discord binary.
///
/// With no command, dumps the gateway registry. Addresses are hex at the
/// file's preferred base, and one below the base is an RVA.
#[derive(Parse)]
#[pound(name = "sigscan")]
struct Cli {
   /// a Discord library or executable, or an iOS Hermes bundle
   binary:  PathBuf,
   #[pound(subcommand)]
   command: Option<Command>,
}

#[derive(Parse)]
enum Command {
   /// run all locators or repeat --only for exact names, exiting 1 on a miss
   Check {
      /// also write events to `<out>.events` after a full check
      out:  Option<PathBuf>,
      #[pound(long)]
      only: Vec<String>,
   },
   /// print the gateway registry's event names, one per line
   Events,
   /// find where text sits, the code that loads it, and its functions
   Strings { text: String },
   /// find where a byte pattern like `48 8D ?? 05` matches in code
   Scan {
      #[pound(trailing)]
      pattern: Vec<String>,
   },
   /// list the code and pointers that reference addr, or any of addr..end
   Refs { addr: Addr, end: Option<Addr> },
   /// disassemble count instructions from addr to its function's end
   Dis {
      addr:  Addr,
      #[pound(default = "40")]
      count: usize,
   },
   /// print count decoded index ops from addr
   Ops {
      addr:  Addr,
      #[pound(default = "24")]
      count: usize,
   },
   /// print an arm64 function with its outlined stubs inlined, from..to
   Flat { from: Addr, to: Option<Addr> },
   /// list the functions whose panic locations name a file ending in suffix
   Source { suffix: String },
   /// explain the function holding an address, or a locator's line in check
   Explain {
      /// a hex address, a locator name or `misses` for all failures
      target: Explained,
      /// this file's `check` output, for a locator
      check:  Option<PathBuf>,
      /// a build the locator passed on, then that build's `check` output
      #[pound(long, num_args = 2, max_values = 2, value_name = "PATH")]
      old:    Vec<PathBuf>,
      #[pound(long)]
      after:  Option<PathBuf>,
      #[pound(long)]
      brief:  bool,
   },
   /// find each function a locator found here on another build
   Match {
      new:       PathBuf,
      old_check: PathBuf,
      new_check: Option<PathBuf>,
   },
   /// print a mobile library's color tables
   Colors,
}

/// A hex address, either at the file's preferred base or an RVA below it.
#[derive(Clone, Copy)]
struct Addr(usize);

impl Addr {
   const fn resolve(self, base: usize) -> usize {
      if self.0 < base { base + self.0 } else { self.0 }
   }
}

impl FromStr for Addr {
   type Err = String;

   fn from_str(text: &str) -> Result<Self, Self::Err> {
      usize::from_str_radix(text.trim_start_matches("0x"), 16)
         .map(Self)
         .map_err(|_| format!("{text} is not a hex address"))
   }
}

/// What `explain` was given, an address when the text reads as hex.
#[derive(Clone)]
enum Explained {
   Addr(Addr),
   Locator(String),
}

impl FromStr for Explained {
   type Err = Infallible;

   fn from_str(text: &str) -> Result<Self, Self::Err> {
      Ok(text
         .parse()
         .map_or_else(|_| Self::Locator(text.to_owned()), Self::Addr))
   }
}

fn main() -> misstep::Result<()> {
   misstep::install_panic_hook();

   match args_os().nth(1).as_deref().and_then(|arg| arg.to_str()) {
      Some("matrix") => matrix::run(),
      Some("triage") => triage::run(),
      _ => scan(Cli::parse()),
   }
}

fn scan(cli: Cli) -> misstep::Result<()> {
   if let Some(Command::Check { out: Some(_), only }) = &cli.command
      && !only.is_empty()
   {
      return Err(misstep::Report::msg("a focused check cannot write events"));
   }

   let path = cli.binary.display().to_string();
   let data = fs::read(&cli.binary).with_context(|| format!("reading {path}"))?;
   if data.starts_with(&ios::HERMES_MAGIC) {
      return hermes(&data, cli.command.as_ref());
   }
   let parsed = BinaryFile::parse(&path, &data)?;
   let image = parsed.image();
   let base = image.pdata.map_or(0, |pdata| pdata.image_base);
   let index = || Index::new(image, isa_of(image, parsed.machine()));
   let tools = Tools {
      image,
      base,
      arm64: parsed.machine() == Machine::Aarch64,
   };
   let Some(command) = cli.command else {
      return dump(image, isa_of(image, parsed.machine()));
   };
   match command {
      Command::Events => events(image, &mut io::stdout().lock()),
      Command::Check { out, only } => check_build(&parsed, out.as_deref(), &only),
      Command::Ops { addr, count } => {
         ops(image, &index(), addr.resolve(base), count);
         Ok(())
      },
      Command::Source { suffix } => {
         for func in index().source(&suffix) {
            let callees = func
               .calls()
               .iter()
               .map(|at| format!("{at:#x}"))
               .collect::<Vec<String>>();
            println!(
               "{func:?} {} bytes, {} callers, calls {}",
               func.size(),
               func.callers().len(),
               callees.join(" ")
            );
         }
         Ok(())
      },
      Command::Explain {
         target: Explained::Addr(addr),
         after,
         brief,
         ..
      } => {
         if after.is_some() || brief {
            return Err(misstep::Report::msg("--after and --brief need a locator name"));
         }

         explain(&index(), addr.resolve(base), base);
         Ok(())
      },
      Command::Explain {
         target: Explained::Locator(locator),
         check,
         old,
         after,
         brief,
      } => {
         let check = check.context("explain <locator> needs this file's check output")?;
         explain_locator(&index(), &locator, &check, &old, after.as_deref(), brief)
      },
      Command::Match {
         new,
         old_check,
         new_check,
      } => match_builds(&index(), &new, &old_check, new_check.as_deref()),
      Command::Colors => colors(&index()),
      Command::Strings { text } => tools.strings(&text),
      Command::Scan { pattern } => tools.scan(&pattern.join(" ")),
      Command::Refs { addr, end } => {
         tools.refs(addr.resolve(base), end.map(|end| end.resolve(base)));
         Ok(())
      },
      Command::Dis { addr, count } => {
         tools.dis(addr.resolve(base), count);
         Ok(())
      },
      Command::Flat { from, to } => {
         if !tools.arm64 {
            return Err(misstep::Report::msg("flat reads only arm64 binaries"));
         }
         let from = from.resolve(base);
         tools.flat(from, to.map_or(from + 0x400, |to| to.resolve(base)));
         Ok(())
      },
   }
}

fn hermes(data: &[u8], command: Option<&Command>) -> misstep::Result<()> {
   if let Some(Command::Check { only, .. }) = command
      && only.iter().any(|name| name != "switch entrypoint")
   {
      return Err(misstep::Report::msg(
         "Hermes only supports switch entrypoint",
      ));
   }

   let switch = ios::switch_entrypoint(data).map_err(misstep::Report::msg)?;
   println!(
      "ok    {:<20} {:#x}",
      "switch entrypoint", switch.default_config
   );
   Ok(())
}

const fn isa_of(image: &Image<'_>, machine: Machine) -> Isa {
   match machine {
      Machine::X86_64 => {
         Isa::X86_64 {
            win64: image.pdata.is_some(),
         }
      },
      Machine::Aarch64 => Isa::Aarch64,
      Machine::Arm => Isa::Thumb2,
   }
}

/// `explain <locator> <check> [--old <binary> <check>]` on the build `ix`
/// indexes.
fn explain_locator(
   ix: &Index<'_>,
   locator: &str,
   check: &Path,
   old: &[PathBuf],
   after: Option<&Path>,
   brief: bool,
) -> misstep::Result<()> {
   let old_data = match old {
      [binary, _] => {
         let path = binary.display().to_string();
         Some((
            fs::read(binary).with_context(|| format!("reading {path}"))?,
            path,
         ))
      },
      _ => None,
   };
   let old_parsed = old_data
      .as_ref()
      .map(|(data, path)| BinaryFile::parse(path, data))
      .transpose()?;
   let old_ix = old_parsed
      .as_ref()
      .map(|parsed| Index::new(parsed.image(), isa_of(parsed.image(), parsed.machine())));
   matcher::explain(
      ix,
      check,
      locator,
      old_ix.as_ref().zip(old.get(1).map(PathBuf::as_path)),
      after,
      brief,
   )
}

/// `match <new binary> <old check> [new check]` from the build `old` indexes.
fn match_builds(
   old: &Index<'_>,
   new: &Path,
   old_check: &Path,
   new_check: Option<&Path>,
) -> misstep::Result<()> {
   let new_path = new.display().to_string();
   let new_data = fs::read(new).with_context(|| format!("reading {new_path}"))?;
   let new_parsed = BinaryFile::parse(&new_path, &new_data)?;
   let new_image = new_parsed.image();
   matcher::run(
      old,
      &Index::new(new_image, isa_of(new_image, new_parsed.machine())),
      old_check,
      new_check,
   )
}

/// What the function holding `addr` is reachable from: the panic locations,
/// literals and callsites it loads, and its callers and callees.
fn explain(ix: &Index<'_>, addr: usize, base: usize) {
   let Some(func) = ix.function(addr) else {
      println!("{addr:#x} is in no function");
      return;
   };
   let locations = ix
      .locations()
      .map(|loc| {
         (
            loc.file.slot,
            format!("{}:{}", ix.str_of(loc.file), loc.line),
         )
      })
      .collect::<HashMap<usize, String>>();
   let describe = |target: usize| -> String {
      if let Some(location) = locations.get(&target) {
         return format!("panic {location}");
      }
      let bytes = ix.image.read(target, 48).unwrap_or_default();
      let text = bytes
         .iter()
         .take_while(|byte| byte.is_ascii_graphic() || **byte == b' ')
         .map(|&byte| char::from(byte))
         .collect::<String>();
      if text.len() >= 4 {
         format!("str {text:?}")
      } else if ix.image.is_code(target) {
         "code".to_owned()
      } else {
         "data".to_owned()
      }
   };
   let rva = |at: usize| at.wrapping_sub(base);
   let callers = func.callers();
   println!(
      "{:#x} (+{:#x}), {} bytes, {} callers, {} calls",
      func.start,
      rva(func.start),
      func.size(),
      callers.len(),
      func.calls().len(),
   );
   for caller in callers.iter().take(8) {
      println!("  caller {:#x}, {} bytes", caller.start, caller.size());
   }
   for target in func.loads() {
      println!("  loads {target:#x} {}", describe(target));
   }
   for callee in func.calls() {
      let size = ix.function(callee).map_or(0, |callee| callee.size());
      println!("  calls {callee:#x}, {size} bytes");
   }
}

/// A crate path only the desktop clients carry, which tells arm64 Desktop
/// Phoenix from the arm64 mobile clients. Windows arm64 2.0.100901 dropped the
/// access gate's title, which this test read before.
const DESKTOP_GATE: &[u8] = b"discord_desktop_chat::";

/// Locators of one `check`, each on its own thread, printed in the order they
/// started.
struct Checks<'scope, 'env> {
   scope:   &'scope Scope<'scope, 'env>,
   only:    &'scope [String],
   pending: Vec<(&'static str, ScopedJoinHandle<'scope, Found<String>>)>,
}

impl<'scope> Checks<'scope, '_> {
   fn report(&mut self, name: &'static str, run: impl FnOnce() -> Found<String> + Send + 'scope) {
      if self.only.is_empty() || self.only.iter().any(|selected| selected == name) {
         self.pending.push((name, self.scope.spawn(run)));
      }
   }
}

/// Runs every locator for `machine` and prints what each found.
#[expect(clippy::too_many_lines, reason = "one report per locator")]
fn check(
   image: &Image<'_>,
   ix: &Index<'_>,
   family: Family,
   machine: Machine,
   macho: bool,
   only: &[String],
) -> misstep::Result<()> {
   let at = |addr: usize| format!("{addr:#x}");
   let http = LazyLock::new(|| locate::http::http_transport(ix));
   let gpui = LazyLock::new(|| locate::gpui::gpui(ix));
   let layouts = LazyLock::new(|| {
      gpui
         .as_ref()
         .map_err(|_| "needs the GPUI builders".to_owned())
         .and_then(|gpui| locate::gpui_layout::gpui_layouts(ix, gpui))
   });
   let header = LazyLock::new(|| locate::header::message_header(ix));
   let missed = std::thread::scope(|scope| {
      let mut checks = Checks {
         scope,
         only,
         pending: Vec::new(),
      };
      checks.report("gateway registry", || {
         ix.registry()
            .as_ref()
            .map(|registry| format!("{} events", registry.iter().count()))
            .map_err(Clone::clone)
      });
      checks.report("handler ok word", || {
         ix.registry()
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|registry| registry.ok_word(image, ix.isa))
            .map(|word| format!("{word:#x}"))
      });
      match machine {
         Machine::X86_64 => {
            let abi = x86::Abi::of(image);
            if abi == x86::Abi::Win64 {
               checks.report("Windows restart", || {
                  locate::windows_restart_script(image).map(at)
               });
            }
            if macho {
               checks.report("relaunch", || {
                  locate::macos::relaunch(ix).map(|found| format!("{found:x?}"))
               });
            }
            checks.report("http transport", || {
               http.as_ref().map_err(Clone::clone).and_then(|http| {
                  locate::entry_moved(image, http.send_fn)
                     .map(|_| format!("{} request {:x?}", at(http.send_fn), http.request))
               })
            });
            checks.report("http responses", || {
               http.as_ref().map_err(Clone::clone).and_then(|http| {
                  http
                     .response
                     .clone()
                     .map(|layout| format!("{} {layout:x?}", at(http.poll_fn)))
                     .map_err(|err| format!("{} {err}", at(http.poll_fn)))
               })
            });
            checks.report("plugin requests", || {
               http
                  .as_ref()
                  .map_err(Clone::clone)
                  .and_then(|http| locate::http::plugin_requests(ix, http))
                  .map(|found| format!("{found:x?}"))
            });
            checks.report("gateway send", || {
               locate::gateway::send(ix).map(|gw| {
                  format!(
                     "{} ({} slots, ok {:#x})",
                     at(gw.start_send_fn),
                     gw.start_send_slots.len(),
                     gw.ok_tag
                  )
               })
            });
            checks.report("gateway receive", || {
               locate::gateway::recv(ix).map(|recv| {
                  recv
                     .streams
                     .iter()
                     .map(|stream| {
                        format!("{} ({} slots)", at(stream.poll_next), stream.slots.len())
                     })
                     .collect::<Vec<_>>()
                     .join(", ")
               })
            });
            checks.report("dispatch observers", || {
               locate::gateway::dispatch_observers(ix)
                  .map(|obs| format!("register {}, lock {:#x}", at(obs.register), obs.lock))
            });
            checks.report("host allocator", || {
               match http
                  .as_ref()
                  .ok()
                  .map(|http| (http.host_alloc, http.host_dealloc))
               {
                  Some((Some(alloc), Some(dealloc))) => {
                     Ok(format!("alloc {}, dealloc {}", at(alloc), at(dealloc)))
                  },
                  Some((alloc, dealloc)) => {
                     Err(format!(
                        "alloc {}, dealloc {}",
                        alloc.map_or_else(|| "missing".to_owned(), at),
                        dealloc.map_or_else(|| "missing".to_owned(), at)
                     ))
                  },
                  None => Err("no http transport".to_owned()),
               }
            });
            checks.report("access enforced", || {
               locate::access_enforced(ix)
                  .map(|func| at(func.start))
                  .or_else(|_| {
                     locate::access_enforced_inline(ix)
                        .map(|patches| format!("inline {patches:x?}"))
                  })
            });
            if abi == x86::Abi::SysV && !macho {
               checks.report("va scaler lookup", || {
                  locate::video::va_scaler(ix).map(|skip| at(skip.site))
               });
            }
            checks.report("gpui layouts", || {
               layouts
                  .as_ref()
                  .map(|l| format!("{:x?} {:x?} {:x?}", l.div, l.switch, l.button))
                  .map_err(Clone::clone)
            });
            checks.report("style offsets", || {
               layouts
                  .as_ref()
                  .map(|l| format!("{:x?}", l.style))
                  .map_err(|_| "needs the layouts".to_owned())
            });
            checks.report("hover style", || {
               gpui
                  .as_ref()
                  .ok()
                  .zip(layouts.as_ref().ok())
                  .ok_or_else(|| "needs the GPUI builders and layouts".to_owned())
                  .and_then(|(gpui, layout)| locate::gpui::hover_style(ix, gpui, layout))
                  .map(|hover| {
                     let init = hover.default.map_or_else(|| "inlined".to_owned(), at);
                     format!("slot +{:#x}, initializer {init}", hover.slot)
                  })
            });
            checks.report("img builders", || {
               layouts
                  .as_ref()
                  .map_err(|_| "needs the layouts".to_owned())
                  .and_then(|l| locate::image::img_builders(ix, &l.div))
                  .map(|img| format!("{img:x?}"))
            });
            checks.report("icon names", || {
               locate::menu::icon_names(image).map(|names| format!("{} names", names.len()))
            });
            checks.report("native modal", || {
               gpui
                  .as_ref()
                  .map_err(|_| "needs the builders".to_owned())
                  .and_then(|gpui| {
                     let layout = layouts
                        .as_ref()
                        .map_err(|_| "needs the layouts".to_owned())?;
                     locate::modal::modal(ix, gpui.div_into_any, &layout.div)
                  })
                  .map(|found| modal_line(&found))
            });
            checks.report("header name style", || {
               header
                  .as_ref()
                  .map_err(|_| "needs the message header".to_owned())
                  .and_then(|header| locate::header::name_style(ix, header))
                  .map(|style| {
                     format!(
                        "typography {} style {:#x}, scale {}, line_height {} {}px",
                        at(style.typography),
                        style.style,
                        match style.scale {
                           locate::header::Scale::Call(scale) => at(scale),
                           locate::header::Scale::Inline {
                              skip_second,
                              read,
                              first,
                              second,
                           } =>
                              format!(
                                 "inline (skip {}, read {}, {first:#x} {second:#x})",
                                 at(skip_second),
                                 at(read)
                              ),
                        },
                        at(style.line_height),
                        style.height
                     )
                  })
            });
         },
         // Desktop Phoenix built for arm64, on macOS or Linux.
         Machine::Aarch64 if !image.find_data(DESKTOP_GATE).is_empty() => {
            // macOS re-execs itself with its malloc settings; Linux doesn't.
            if macho {
               checks.report("malloc re-exec", || {
                  image
                     .find_data(phoenix_sigs::MACOS_REEXEC.as_bytes())
                     .first()
                     .map(|&found| at(found))
                     .ok_or_else(|| {
                        "the loader waits for a re-exec this build never does".to_owned()
                     })
               });
               checks.report("malloc settings", || {
                  image
                     .find_data(phoenix_sigs::MACOS_MALLOC.as_bytes())
                     .first()
                     .map(|&found| at(found))
                     .ok_or_else(|| "the loader can't tell a launch that never re-execs".to_owned())
               });
            }
            checks.report("http transport", || {
               http.as_ref().map_err(Clone::clone).map(|http| {
                  format!(
                     "send {} ({} slots), poll {} ({} slots), request {:x?}",
                     at(http.send_fn),
                     http.send_slots.len(),
                     at(http.poll_fn),
                     http.poll_slots.len(),
                     http.request
                  )
               })
            });
            checks.report("http responses", || {
               http.as_ref().map_err(Clone::clone).and_then(|http| {
                  http
                     .response
                     .clone()
                     .map(|layout| format!("{} {layout:x?}", at(http.poll_fn)))
                     .map_err(|err| format!("{} {err}", at(http.poll_fn)))
               })
            });
            checks.report("plugin requests", || {
               http
                  .as_ref()
                  .map_err(Clone::clone)
                  .and_then(|http| locate::http::plugin_requests(ix, http))
                  .map(|found| format!("{found:x?}"))
            });
            checks.report("gateway send", || {
               locate::gateway::send(ix).map(|gw| {
                  format!(
                     "{} ({} slots, ok {:#x})",
                     at(gw.start_send_fn),
                     gw.start_send_slots.len(),
                     gw.ok_tag
                  )
               })
            });
            checks.report("gateway receive", || {
               locate::gateway::recv(ix).map(|recv| {
                  recv
                     .streams
                     .iter()
                     .map(|stream| {
                        format!("{} ({} slots)", at(stream.poll_next), stream.slots.len())
                     })
                     .collect::<Vec<_>>()
                     .join(", ")
               })
            });
            checks.report("dispatch observers", || {
               locate::gateway::dispatch_observers(ix)
                  .map(|obs| format!("register {}, lock {:#x}", at(obs.register), obs.lock))
            });
            checks.report("host allocator", || {
               gpui
                  .as_ref()
                  .map_err(|_| "needs gpui builders".to_owned())
                  .and_then(|gpui| locate::http::host_allocator(ix, gpui.alloc_or_oom))
                  .map(|(alloc, dealloc)| format!("alloc {}, dealloc {}", at(alloc), at(dealloc)))
            });
            checks.report("gpui layouts", || {
               layouts
                  .as_ref()
                  .map(|layout| format!("{layout:x?}"))
                  .map_err(Clone::clone)
            });
            checks.report("scale fade", || {
               locate::scale_fade::scale_fade(ix).map(|sf| {
                  format!(
                     "{} (loc {}) {:x?}",
                     at(sf.into_any),
                     sf.caller_loc.map_or_else(|| "none".to_owned(), at),
                     sf.layout
                  )
               })
            });
            checks.report("native modal", || {
               gpui
                  .as_ref()
                  .map_err(|_| "needs gpui builders".to_owned())
                  .and_then(|gpui| {
                     let layout = layouts
                        .as_ref()
                        .map_err(|_| "needs gpui layouts".to_owned())?;
                     locate::modal::modal(ix, gpui.div_into_any, &layout.div)
                  })
                  .map(|found| modal_line(&found))
            });
            checks.report("img builders", || {
               layouts
                  .as_ref()
                  .map_err(|_| "needs gpui layouts".to_owned())
                  .and_then(|l| locate::image::img_builders(ix, &l.div))
                  .map(|img| format!("{img:x?}"))
            });
            checks.report("mouse down", || {
               layouts
                  .as_ref()
                  .map_err(|_| "needs gpui layouts".to_owned())
                  .and_then(|layout| locate::modal::dismiss(ix, &layout.div))
                  .map(|dismiss| format!("{dismiss:x?}"))
            });
            checks.report("access enforced", || {
               phoenix_sigs::locate::access_enforced(ix)
                  .map(|func| at(func.start))
                  .or_else(|_| {
                     phoenix_sigs::locate::access_enforced_inline(ix)
                        .map(|patches| format!("inline {patches:x?}"))
                  })
            });
            if macho {
               checks.report("pages under frame", || {
                  locate::macos::pages_under_frame(ix).map(|found| {
                     match found {
                        locate::macos::PagesGate::Func(func) => at(func),
                        loads @ locate::macos::PagesGate::Loads(_) => format!("{loads:x?}"),
                     }
                  })
               });
               checks.report("relaunch", || {
                  locate::macos::relaunch(ix).map(|found| format!("{found:x?}"))
               });
            } else if image.format != Format::Pe {
               checks.report("va scaler", || {
                  locate::video::va_scaler(ix).map(|skip| at(skip.site))
               });
            }
         },
         Machine::Aarch64 if macho => {
            checks.report("guest bridge", || {
               ios::bridge(image).map(|bridge| {
                  format!(
                     "{:#x}, vtable {:#x}, dispatch at +{:#x}, host vtable {:#x}",
                     bridge.call, bridge.vtable, bridge.dispatch, bridge.host_vtable
                  )
               })
            });
            let names = ["Networking.request", "@http", "headers"];
            checks.report("host names", move || {
               match ios::host_names(image, &names)[..] {
                  [Some(request), Some(http), Some(headers)] => {
                     Ok(format!(
                        "request {request}, @http {http}, headers {headers}"
                     ))
                  },
                  ref numbers => Err(format!("{names:?} read as {numbers:?}")),
               }
            });
            checks.report("access gate", || {
               locate::mobile::access_gate(ix)
                  .map(|[first, second]| format!("{first:#x}, {second:#x}"))
            });
            checks.report("build expiry", || {
               locate::mobile::build_expiry(ix).map(|check| format!("{check:#x}"))
            });
         },
         Machine::Aarch64 | Machine::Arm => {},
      }
      if family == Family::Desktop && !macho && image.pdata.is_none() {
         checks.report("wayland frame", || {
            locate::wayland_frame(ix).map(|found| format!("{found:x?}"))
         });
         checks.report("primary display", || {
            locate::linux_primary_display(ix).map(|found| format!("{found:x?}"))
         });
      }
      for locator in LOCATORS
         .iter()
         .filter(|locator| locator.families.contains(&family))
      {
         checks.report(locator.name, || (locator.run)(ix));
      }
      if family == Family::Mobile {
         checks.report("color slot list", || {
            mobile_theme::color_tables(ix).and_then(|found| fits(ix, &found))
         });
      }
      for selected in only {
         if !checks.pending.iter().any(|(name, _)| selected == name) {
            return Err(misstep::Report::msg(format!(
               "no locator {selected:?} on this platform"
            )));
         }
      }

      let mut missed = 0;
      for (name, handle) in checks.pending {
         let found = handle
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
         match found {
            Ok(detail) => println!("ok    {name:<20} {detail}"),
            Err(why) => {
               missed += 1;
               println!("MISS  {name:<20} {why}");
            },
         }
      }
      Ok(missed)
   })?;
   if missed > 0 {
      return Err(misstep::Report::msg(format!(
         "{missed} locators missed this build"
      )));
   }
   Ok(())
}

/// Prints the first `count` decoded steps of the function at `at`.
fn ops(image: &Image<'_>, ix: &Index<'_>, at: usize, count: usize) {
   let end = ix.function(at).map_or(at + count * 4, |func| func.end);
   for step in phoenix_sigs::index::op::decode(image, ix.isa, at, end)
      .iter()
      .take(count)
   {
      println!("{:#x}  {:?}", step.at, step.op);
   }
}

/// Runs [`check`], then with `out` writes `events` to `out.events`.
fn check_build(
   parsed: &BinaryFile<'_>,
   out: Option<&Path>,
   only: &[String],
) -> misstep::Result<()> {
   let image = parsed.image();
   let machine = parsed.machine();
   let family = if machine == Machine::X86_64
      || machine == Machine::Aarch64 && !image.find_data(DESKTOP_GATE).is_empty()
   {
      Family::Desktop
   } else {
      Family::Mobile
   };
   let ix = Index::new(image, isa_of(image, machine));
   check(
      image,
      &ix,
      family,
      machine,
      matches!(parsed, BinaryFile::MachO(_)),
      only,
   )?;
   let Some(out) = out else {
      return Ok(());
   };
   let mut buffer = Vec::new();
   events(image, &mut buffer)?;
   fs::write(beside(out, ".events"), &buffer)?;
   Ok(())
}

fn beside(out: &Path, suffix: &str) -> PathBuf {
   let mut name = out.as_os_str().to_owned();
   name.push(suffix);
   PathBuf::from(name)
}

/// Prints the gateway registry's event names, one per line, for
/// `plugin-harness`.
fn events(image: &Image<'_>, out: &mut impl Write) -> misstep::Result<()> {
   for (_, entry) in GatewayRegistry::locate(image)?.iter() {
      writeln!(out, "{}", entry.name)?;
   }
   Ok(())
}

/// Whether the slot list Sunbird ships fits `found`, judged by the check the
/// runtime makes before it themes anything.
fn fits(ix: &Index<'_>, found: &ColorTables) -> Found<String> {
   let stock = found
      .stock(ix.image)
      .ok_or("a color table is outside the image")?;
   SlotMap::validate(
      found.size / SLOT,
      &found.names,
      stock.each_ref().map(Vec::as_slice),
   )
   .map(|map| {
      format!(
         "{} slots fit, {} recolored",
         map.len(),
         map.recolored().len()
      )
   })
   .map_err(|err| err.to_string())
}

/// Prints `slots <count>`, `name <name> <slot>` for every slot the binary
/// names, and `slot <base> <slot> <r> <g> <b> <a>` for every slot of each base
/// table. Channels are their `f32` bits in hex, so the reader rounds them
/// itself.
///
/// Last comes `fits yes <detail>` or `fits no <why>`, the verdict of `check`'s
/// `color slot list` row.
fn colors(ix: &Index<'_>) -> misstep::Result<()> {
   let found = mobile_theme::color_tables(ix).map_err(misstep::Report::msg)?;
   println!("slots {}", found.size / SLOT);
   for (name, offset) in &found.names {
      println!("name {name} {}", offset / SLOT);
   }
   let stock = found
      .stock(ix.image)
      .context("a color table is outside the image")?;
   for (base, table) in stock.iter().enumerate() {
      for (slot, rgba) in table.iter().enumerate() {
         let [r, g, b, a] = rgba.map(f32::to_bits);
         println!("slot {base} {slot} {r:08x} {g:08x} {b:08x} {a:08x}");
      }
   }
   match fits(ix, &found) {
      Ok(detail) => println!("fits yes {detail}"),
      Err(why) => println!("fits no {why}"),
   }
   Ok(())
}

fn dump(image: &Image<'_>, isa: Isa) -> misstep::Result<()> {
   match image.build_id {
      Some(id) => println!("{} build {id}", image.file_name()),
      None => println!("{} without a build ID", image.file_name()),
   }

   let registry = GatewayRegistry::locate(image)?;
   let mut sharing: HashMap<usize, Vec<&str>> = HashMap::new();
   for (_, entry) in registry.iter() {
      sharing.entry(entry.handler).or_default().push(&entry.name);
   }
   println!(
      "registry: {} events, {} handlers",
      registry.iter().count(),
      sharing.len()
   );

   for (_, entry) in registry.iter() {
      let shared = sharing[&entry.handler]
         .iter()
         .filter(|name| **name != entry.name)
         .collect::<Vec<&&str>>();

      let note = if shared.is_empty() {
         String::new()
      } else {
         format!(" shared with {shared:?}")
      };

      println!("   {:<40} {:#010x}{note}", entry.name, entry.handler);
   }
   if let Ok(http) = locate::http::http_transport(&Index::new(image, isa)) {
      let fmt_opt = |addr: Option<usize>| {
         addr.map_or_else(|| "none".to_owned(), |addr| format!("{addr:#010x}"))
      };
      println!(
         "http:     send={:#010x} ({} slots), poll={:#010x} ({} slots), alloc={}, dealloc={}",
         http.send_fn,
         http.send_slots.len(),
         http.poll_fn,
         http.poll_slots.len(),
         fmt_opt(http.host_alloc),
         fmt_opt(http.host_dealloc),
      );
   }
   Ok(())
}

struct Tools<'a> {
   image: &'a Image<'a>,
   base:  usize,
   /// Mach-O files are arm64, everything else sigscan reads as x86-64 here.
   arm64: bool,
}

impl Tools<'_> {
   /// The arm64 function holding `from`, with its outlined stubs inlined,
   /// from `from` to `to`: calls, immediates and the addresses `adrp`
   /// pairs load (with the bytes there when they read as text).
   fn flat(&self, from: usize, to: usize) {
      use phoenix_hook::arm64::Insn;
      use phoenix_sigs::index::{
         Native,
         Op,
      };
      let ix = Index::new(self.image, Isa::Aarch64);
      let func = match self.image.function_containing(from).map(|func| ix.func(func)) {
         Some(Ok(func)) => func,
         Some(Err(err)) => {
            println!("{err}");
            return;
         },
         None => {
            println!("{} is in no function", self.at(from));
            return;
         },
      };
      // An inlined stub's steps print at the call they replace, the
      // instruction after the last one of the function's own.
      let mut next = func.start;
      for step in func.flat_steps() {
         let site = if (func.start..func.end).contains(&step.at) {
            next = step.at + 4;
            step.at
         } else {
            next
         };
         if !(from..to).contains(&site) {
            continue;
         }
         let text = match (step.op, step.native) {
            (_, Native::Arm64(Insn::Adrp { .. })) => continue,
            (Op::Call(target), _) => format!("call {target:#x}"),
            (Op::Addr { reg, target }, _) => {
               let preview = self.image.read(target, 24).map_or_else(String::new, |bytes| {
                  String::from_utf8_lossy(bytes).replace(|c: char| c.is_control(), ".")
               });
               format!("x{reg} = {target:#x} \"{preview}\"")
            },
            (_, Native::Arm64(insn)) => format!("{insn:x?}"),
            (op, _) => format!("{op:x?}"),
         };
         println!("{site:#x}  {text}");
      }
   }

   fn at(&self, addr: usize) -> String {
      format!("{addr:#x} (rva {:#x})", addr - self.base)
   }

   fn strings(&self, text: &str) -> misstep::Result<()> {
      let found = self.image.find_bytes(text.as_bytes());
      if found.is_empty() {
         return Err(misstep::Report::msg(format!("{text:?} is not in the file")));
      }
      if self.arm64 {
         for at in found.into_iter().take(16) {
            println!("{text:?} at {}", self.at(at));
            // Rust packs string literals together, so a load may start earlier.
            self.print_arm64_refs(at.saturating_sub(0x40)..at + 1);
         }
         return Ok(());
      }
      for at in found.into_iter().take(16) {
         println!("{text:?} at {}", self.at(at));
         let loads = x86::literal_loads(self.image, at);
         match loads.first().and_then(|load| load.line.target) {
            None => println!("   no code loads it"),
            Some(start) if start != at => {
               println!("   literal starts {} bytes earlier", at - start);
            },
            Some(_) => {},
         }
         for load in loads.iter().take(32) {
            self.print_site(load);
         }
      }
      Ok(())
   }

   fn scan(&self, pattern: &str) -> misstep::Result<()> {
      let pattern = Pattern::leak(pattern.to_owned())
         .with_context(|| format!("{pattern} is not a byte pattern"))?;
      let found = self.image.scan(pattern);
      println!("{} matches", found.len());
      for at in found.into_iter().take(64) {
         let function = self
            .image
            .function_bounds(at)
            .map(|(start, _)| format!("  in fn {} +{:#x}", self.at(start), at - start));
         println!("   {}{}", self.at(at), function.unwrap_or_default());
      }
      Ok(())
   }

   fn print_arm64_refs(&self, targets: std::ops::Range<usize>) {
      let refs = arm64::code_refs(self.image, std::slice::from_ref(&targets));
      if refs.is_empty() {
         println!("   no code loads it");
      }
      for (site, target) in refs.into_iter().take(64) {
         let function = self
            .image
            .function_bounds(site)
            .map(|(start, _)| format!("   in fn {} +{:#x}", self.at(start), site - start));
         println!(
            "   {} -> {}{}",
            self.at(site),
            self.at(target),
            function.unwrap_or_default()
         );
      }
   }

   fn refs(&self, target: usize, end: Option<usize>) {
      let end = end.unwrap_or(target + 1);
      if self.arm64 {
         self.print_arm64_refs(target..end);
         for pointer in self.image.pointers_to(target).into_iter().take(64) {
            println!("   pointer at {}", self.at(pointer));
         }
         return;
      }
      let code = x86::code_refs(self.image, target..end);
      let pointers = self.image.pointers_to(target);
      println!(
         "{}: {} code refs, {} pointers",
         self.at(target),
         code.len(),
         pointers.len()
      );
      for site in code.iter().take(64) {
         self.print_site(site);
      }
      for pointer in pointers.into_iter().take(64) {
         println!("   pointer at {}", self.at(pointer));
      }
   }

   fn print_site(&self, site: &x86::CodeRef) {
      println!(
         "   {}  {}   in fn {} +{:#x}",
         self.at(site.line.addr),
         site.line.text,
         self.at(site.function),
         site.line.addr - site.function
      );
   }

   fn dis(&self, addr: usize, count: usize) {
      let mapped = self
         .image
         .segments
         .iter()
         .find(|segment| segment.contains(addr))
         .map_or(0, |segment| segment.addr + segment.bytes.len() - addr);
      let Some(code) = self
         .image
         .read(addr, mapped.min(16 * count))
         .filter(|code| !code.is_empty())
      else {
         println!("{} is not mapped", self.at(addr));
         return;
      };
      let end = match self.image.function_bounds(addr) {
         Some((start, end)) => {
            println!("fn {} .. {:#x}, {} bytes", self.at(start), end, end - start);
            end
         },
         None => usize::MAX,
      };
      if self.arm64 {
         for (at, text) in arm64::disasm(code, addr, count) {
            if at >= end {
               println!("   -- end of function --");
               break;
            }
            println!("   {}  {text}", self.at(at));
         }
         return;
      }
      for line in x86::disasm(code, addr, count) {
         if line.addr >= end {
            println!("   -- end of function --");
            break;
         }
         // Calls and jumps through a pointer slot, as ELF builds make them,
         // print where the slot points.
         let bytes = &code[line.addr - addr..];
         let through = match bytes {
            [0xFF, 0x15, ..] => x86::call_target(self.image, bytes, line.addr).map(|(_, to)| to),
            [0xFF, 0x25, ..] => x86::jump_target(self.image, bytes, line.addr),
            _ => None,
         };
         match through {
            Some(to) => println!("   {}  {}   -> {to:#x}", self.at(line.addr), line.text),
            None => println!("   {}  {}", self.at(line.addr), line.text),
         }
      }
   }
}

fn modal_line(found: &locate::modal::Modal) -> String {
   format!(
      "overlay {:#x} ({} args, scope {:x?}), push {:x?}, new {:#x}, into_any {:#x}, child {:#x}, \
       footer {:#x}, div_id {:#x}, {:x?}, {:x?}",
      found.overlay_render,
      found.overlay_args,
      found.overlay_scope,
      found.vec_push_any,
      found.modal_new,
      found.modal_into_any,
      found.modal_child_div,
      found.modal_footer_button,
      found.div_id,
      found.dismiss,
      found.layout,
   )
}
