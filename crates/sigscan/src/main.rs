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
//! - `check`: runs every locator the runtime uses on this file's platform and
//!   exits 1 if any misses, so a new Discord build can be vetted before
//!   shipping against it.
//! - `dis <addr> [count]`: the bounds of the function holding `addr`, and
//!   `count` instructions from `addr` to that function's end.
//! - `colors`: a mobile library's color tables for `scripts/mobile-colors.py`.
//!   Its last line says whether the slot list Sunbird ships fits them.
//!
//! Addresses are hex at the file's preferred base. One below the base is an
//! RVA. Every address printed carries its RVA too, for a live process's base.

use std::{
   collections::HashMap,
   env,
   fs,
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

const USAGE: &str = "usage: sigscan <library.so | Discord.exe | Discord | PhoenixFatClient | \
                     main.jsbundle> [check | events | commands | strings <text> | refs <addr> \
                     [end] | dis <addr> [count] | explain <addr> | ops <addr> [count] | source \
                     <path suffix> | colors]";

fn main() -> misstep::Result<()> {
   misstep::install_panic_hook();
   let args = env::args().skip(1).collect::<Vec<String>>();
   let path = args.first().context(USAGE)?;
   let data = fs::read(path).with_context(|| format!("reading {path}"))?;
   if data.starts_with(&ios::HERMES_MAGIC) {
      let switch = ios::switch_entrypoint(&data).map_err(misstep::Report::msg)?;
      println!(
         "ok    {:<20} {:#x}",
         "switch entrypoint", switch.default_config
      );
      return Ok(());
   }
   let parsed = BinaryFile::parse(path, &data)?;
   let image = parsed.image();
   let base = image.pdata.map_or(0, |pdata| pdata.image_base);
   let addr = |at: usize| -> misstep::Result<usize> {
      let text = args.get(at).context(USAGE)?;
      let value = usize::from_str_radix(text.trim_start_matches("0x"), 16)
         .with_context(|| format!("{text} is not a hex address"))?;
      Ok(if value < base { base + value } else { value })
   };
   let tools = Tools {
      image,
      base,
      arm64: parsed.machine() == Machine::Aarch64,
   };
   match args.get(1).map(String::as_str) {
      None => dump(image, isa_of(image, parsed.machine())),
      Some("events") => events(image),
      Some("commands") => commands(&Index::new(image, isa_of(image, parsed.machine()))),
      Some("check") => {
         let macho = matches!(parsed, BinaryFile::MachO(_));
         let family = if parsed.machine() == Machine::X86_64
            || parsed.machine() == Machine::Aarch64 && !image.find_data(DESKTOP_GATE).is_empty()
         {
            Family::Desktop
         } else {
            Family::Mobile
         };
         let ix = Index::new(image, isa_of(image, parsed.machine()));
         check(image, &ix, family, parsed.machine(), macho)
      },
      Some("ops") => {
         let ix = Index::new(image, isa_of(image, parsed.machine()));
         let at = addr(2)?;
         let count = args
            .get(3)
            .map_or(Ok(24), |count| count.parse::<usize>())
            .context(USAGE)?;
         ops(image, &ix, at, count);
         Ok(())
      },
      Some("source") => {
         let ix = Index::new(image, isa_of(image, parsed.machine()));
         for func in ix.source(args.get(2).context(USAGE)?) {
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
      Some("explain") => {
         let ix = Index::new(image, isa_of(image, parsed.machine()));
         explain(&ix, addr(2)?, base);
         Ok(())
      },
      Some("colors") => colors(&Index::new(image, isa_of(image, parsed.machine()))),
      Some("strings") => tools.strings(args.get(2).context(USAGE)?),
      Some("scan") => tools.scan(&args[2..].join(" ")),
      Some("refs") => {
         tools.refs(addr(2)?, args.get(3).map(|_| addr(3)).transpose()?);
         Ok(())
      },
      Some("dis") => {
         let count = args
            .get(3)
            .map_or(Ok(40), |count| count.parse::<usize>())
            .context(USAGE)?;
         tools.dis(addr(2)?, count);
         Ok(())
      },
      Some("flat") if tools.arm64 => {
         let from = addr(2)?;
         let to = args.get(3).map_or(Ok(from + 0x400), |_| addr(3))?;
         tools.flat(from, to);
         Ok(())
      },
      Some(_) => Err(misstep::Report::msg(USAGE)),
   }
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

/// Runs every locator for `machine` and prints what each found.
#[expect(clippy::too_many_lines, reason = "one report per locator")]
fn check(
   image: &Image<'_>,
   ix: &Index<'_>,
   family: Family,
   machine: Machine,
   macho: bool,
) -> misstep::Result<()> {
   let mut missed = 0;
   let mut report = |name: &str, found: Found<String>| {
      match found {
         Ok(detail) => println!("ok    {name:<20} {detail}"),
         Err(why) => {
            missed += 1;
            println!("MISS  {name:<20} {why}");
         },
      }
   };
   let at = |addr: usize| format!("{addr:#x}");
   let registry = ix.registry();
   report(
      "gateway registry",
      registry
         .as_ref()
         .map(|registry| format!("{} events", registry.iter().count()))
         .map_err(Clone::clone),
   );
   report(
      "handler ok word",
      registry
         .as_ref()
         .map_err(Clone::clone)
         .and_then(|registry| registry.ok_word(image, ix.isa))
         .map(|word| format!("{word:#x}")),
   );
   match machine {
      Machine::X86_64 => {
         let abi = x86::Abi::of(image);
         if abi == x86::Abi::Win64 {
            report(
               "Windows restart",
               locate::windows_restart_script(image).map(at),
            );
         }
         if macho {
            report(
               "relaunch",
               locate::macos::relaunch(ix).map(|found| format!("{found:x?}")),
            );
         }
         let http = locate::http::http_transport(ix);
         report(
            "http transport",
            http.as_ref().map_err(Clone::clone).and_then(|http| {
               locate::entry_moved(image, http.send_fn)
                  .map(|_| format!("{} request {:x?}", at(http.send_fn), http.request))
            }),
         );
         report(
            "http responses",
            http.as_ref().map_err(Clone::clone).and_then(|http| {
               http
                  .response
                  .clone()
                  .map(|layout| format!("{} {layout:x?}", at(http.poll_fn)))
                  .map_err(|err| format!("{} {err}", at(http.poll_fn)))
            }),
         );
         report(
            "plugin requests",
            http
               .as_ref()
               .map_err(Clone::clone)
               .and_then(|http| locate::http::plugin_requests(ix, http))
               .map(|found| format!("{found:x?}")),
         );
         report(
            "gateway send",
            locate::gateway::send(ix).map(|gw| {
               format!(
                  "{} ({} slots, ok {:#x})",
                  at(gw.start_send_fn),
                  gw.start_send_slots.len(),
                  gw.ok_tag
               )
            }),
         );
         report(
            "dispatch observers",
            locate::gateway::dispatch_observers(ix)
               .map(|obs| format!("register {}, lock {:#x}", at(obs.register), obs.lock)),
         );
         report(
            "host allocator",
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
            },
         );
         report("access enforced", locate::access_enforced(ix).map(|func| at(func.start)));
         if abi == x86::Abi::SysV && !macho {
            report(
               "va scaler lookup",
               locate::video::va_scaler(ix).map(|skip| at(skip.site)),
            );
         }
         let gpui = locate::gpui::gpui(ix);
         let layouts = gpui
            .as_ref()
            .map_err(|_| "needs the builders".to_owned())
            .and_then(|gpui| locate::gpui_layout::gpui_layouts(ix, gpui));
         report(
            "gpui layouts",
            layouts
               .as_ref()
               .map(|l| format!("{:x?} {:x?} {:x?}", l.div, l.switch, l.button))
               .map_err(Clone::clone),
         );
         report(
            "style offsets",
            layouts
               .as_ref()
               .map(|l| format!("{:x?}", l.style))
               .map_err(|_| "needs the layouts".to_owned()),
         );
         report(
            "hover style",
            gpui.as_ref()
               .ok()
               .zip(layouts.as_ref().ok())
               .ok_or_else(|| "needs the GPUI builders and layouts".to_owned())
               .and_then(|(gpui, layout)| locate::gpui::hover_style(ix, gpui, layout))
               .map(|hover| {
                  let init = hover.default.map_or_else(|| "inlined".to_owned(), at);
                  format!("slot +{:#x}, initializer {init}", hover.slot)
               }),
         );
         report(
            "img builders",
            layouts
               .as_ref()
               .map_err(|_| "needs the layouts".to_owned())
               .and_then(|l| locate::image::img_builders(ix, l.div.interactivity_size))
               .map(|img| format!("{img:x?}")),
         );
         report(
            "icon names",
            locate::menu::icon_names(image).map(|names| format!("{} names", names.len())),
         );
         report(
            "native modal",
            gpui
               .as_ref()
               .map_err(|_| "needs the builders".to_owned())
               .and_then(|gpui| {
                  let layouts = layouts
                     .as_ref()
                     .map_err(|_| "needs the layouts".to_owned())?;
                  locate::modal::modal(ix, gpui.div_into_any, &layouts.div)
               })
               .map(|found| modal_line(&found)),
         );
         let header = locate::header::message_header(ix);
         report(
            "header name style",
            header
               .as_ref()
               .map_err(|_| "needs the message header".to_owned())
               .and_then(|header| locate::header::name_style(ix, header))
               .map(|style| {
                  format!(
                     "typography {} style {:#x}, scale {}, line_height {} {}px",
                     at(style.typography),
                     style.style,
                     at(style.scale),
                     at(style.line_height),
                     style.height
                  )
               }),
         );
      },
      // Desktop Phoenix built for arm64, on macOS or Linux.
      Machine::Aarch64 if !image.find_data(DESKTOP_GATE).is_empty() => {
         // macOS re-execs itself with its malloc settings; Linux doesn't.
         if macho {
            report(
               "malloc re-exec",
               image
                  .find_data(phoenix_sigs::MACOS_REEXEC.as_bytes())
                  .first()
                  .map(|&found| at(found))
                  .ok_or_else(|| "the loader waits for a re-exec this build never does".to_owned()),
            );
            report(
               "malloc settings",
               image
                  .find_data(phoenix_sigs::MACOS_MALLOC.as_bytes())
                  .first()
                  .map(|&found| at(found))
                  .ok_or_else(|| "the loader can't tell a launch that never re-execs".to_owned()),
            );
         }
         let http = locate::http::http_transport(ix);
         report(
            "http transport",
            http.as_ref().map_err(Clone::clone).map(|http| {
               format!(
                  "send {} ({} slots), poll {} ({} slots), request {:x?}",
                  at(http.send_fn),
                  http.send_slots.len(),
                  at(http.poll_fn),
                  http.poll_slots.len(),
                  http.request
               )
            }),
         );
         report(
            "http responses",
            http.as_ref().map_err(Clone::clone).and_then(|http| {
               http
                  .response
                  .clone()
                  .map(|layout| format!("{} {layout:x?}", at(http.poll_fn)))
                  .map_err(|err| format!("{} {err}", at(http.poll_fn)))
            }),
         );
         report(
            "plugin requests",
            http
               .as_ref()
               .map_err(Clone::clone)
               .and_then(|http| locate::http::plugin_requests(ix, http))
               .map(|found| format!("{found:x?}")),
         );
         report(
            "gateway send",
            locate::gateway::send(ix).map(|gw| {
               format!(
                  "{} ({} slots, ok {:#x})",
                  at(gw.start_send_fn),
                  gw.start_send_slots.len(),
                  gw.ok_tag
               )
            }),
         );
         report(
            "dispatch observers",
            locate::gateway::dispatch_observers(ix)
               .map(|obs| format!("register {}, lock {:#x}", at(obs.register), obs.lock)),
         );
         let gpui = locate::gpui::gpui(ix);
         report(
            "host allocator",
            gpui
               .as_ref()
               .map_err(|_| "needs gpui builders".to_owned())
               .and_then(|gpui| locate::http::host_allocator(ix, gpui.alloc_or_oom))
               .map(|(alloc, dealloc)| format!("alloc {}, dealloc {}", at(alloc), at(dealloc))),
         );
         let gpui_layout = gpui
            .as_ref()
            .map_err(|_| "needs gpui builders".to_owned())
            .and_then(|gpui| locate::gpui_layout::gpui_layouts(ix, gpui));
         report(
            "gpui layouts",
            gpui_layout
               .as_ref()
               .map(|layout| format!("{layout:x?}"))
               .map_err(Clone::clone),
         );
         report(
            "scale fade",
            locate::scale_fade::scale_fade(ix).map(|sf| {
               format!(
                  "{} (loc {}) {:x?}",
                  at(sf.into_any),
                  sf.caller_loc.map_or_else(|| "none".to_owned(), at),
                  sf.layout
               )
            }),
         );
         report(
            "native modal",
            gpui
               .as_ref()
               .map_err(|_| "needs gpui builders".to_owned())
               .and_then(|gpui| {
                  let layout = gpui_layout
                     .as_ref()
                     .map_err(|_| "needs gpui layouts".to_owned())?;
                  locate::modal::modal(ix, gpui.div_into_any, &layout.div)
               })
               .map(|found| modal_line(&found)),
         );
         report(
            "img builders",
            gpui_layout
               .as_ref()
               .map_err(|_| "needs gpui layouts".to_owned())
               .and_then(|l| locate::image::img_builders(ix, l.div.interactivity_size))
               .map(|img| format!("{img:x?}")),
         );
         report(
            "mouse down",
            gpui_layout
               .as_ref()
               .map_err(|_| "needs gpui layouts".to_owned())
               .and_then(|layout| locate::modal::dismiss(ix, &layout.div))
               .map(|dismiss| format!("{dismiss:x?}")),
         );
         report(
            "message json",
            locate::message::message_writer(ix).map(|found| format!("{found:x?}")),
         );
         report(
            "access enforced",
            phoenix_sigs::locate::access_enforced(ix).map(|func| at(func.start)),
         );
         if macho {
            report(
               "pages under frame",
               locate::macos::pages_under_frame(ix).map(at),
            );
            report(
               "relaunch",
               locate::macos::relaunch(ix).map(|found| format!("{found:x?}")),
            );
         } else if image.format != Format::Pe {
            report(
               "va scaler",
               locate::video::va_scaler(ix).map(|skip| at(skip.site)),
            );
         }
      },
      Machine::Aarch64 if macho => {
         report(
            "guest bridge",
            ios::bridge(image).map(|bridge| {
               format!(
                  "{:#x}, vtable {:#x}, dispatch at +{:#x}, host vtable {:#x}",
                  bridge.call, bridge.vtable, bridge.dispatch, bridge.host_vtable
               )
            }),
         );
         let names = ["Networking.request", "@http", "headers"];
         report("host names", match ios::host_names(image, &names)[..] {
            [Some(request), Some(http), Some(headers)] => {
               Ok(format!(
                  "request {request}, @http {http}, headers {headers}"
               ))
            },
            ref numbers => Err(format!("{names:?} read as {numbers:?}")),
         });
         report(
            "access gate",
            locate::mobile::access_gate(ix)
               .map(|[first, second]| format!("{first:#x}, {second:#x}")),
         );
         report(
            "build expiry",
            locate::mobile::build_expiry(ix).map(|check| format!("{check:#x}")),
         );
      },
      Machine::Aarch64 | Machine::Arm => {},
   }
   if family == Family::Desktop && !macho && image.pdata.is_none() {
      report(
         "wayland frame",
         locate::wayland_frame(ix).map(|found| format!("{found:x?}")),
      );
      report(
         "primary display",
         locate::linux_primary_display(ix).map(|found| format!("{found:x?}")),
      );
   }
   for locator in LOCATORS
      .iter()
      .filter(|locator| locator.families.contains(&family))
   {
      report(locator.name, (locator.run)(ix));
   }
   if family == Family::Mobile {
      report(
         "color slot list",
         mobile_theme::color_tables(ix).and_then(|found| fits(ix, &found)),
      );
   }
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

/// Prints the gateway registry's event names, one per line, for
/// `plugin-harness`.
fn events(image: &Image<'_>) -> misstep::Result<()> {
   for (_, entry) in GatewayRegistry::locate(image)?.iter() {
      println!("{}", entry.name);
   }
   Ok(())
}

fn commands(ix: &Index<'_>) -> misstep::Result<()> {
   for name in locate::commands::names(ix).map_err(misstep::Report::msg)? {
      println!("{name}");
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
      let pattern = Pattern::leak(pattern.to_owned()).context(USAGE)?;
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
      "overlay {:#x} ({} args, scope {:x?}), push {:#x}, new {:#x}, into_any {:#x}, child {:#x}, \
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
