//! `plugin-pack [--dev] <plugin dir>... --out <dir>` builds the Rust plugin
//! crates of the `plugins/` workspace for `wasm32-unknown-unknown`, shrinks
//! each module with binaryen's `wasm-opt`, wraps it as a component, writes
//! `<out>/<name>.wasm`, and prints its manifest as a JSON line. `--dev` keeps
//! panic messages and function names, about 38 KB more on text-replace.
//! `plugin-pack wit-check <released wit> <wit>` is [`wit_check`].

mod wit_check;

use std::{
   env,
   num::NonZero,
   path::{
      Path,
      PathBuf,
   },
   process::Command,
   sync::atomic::{
      AtomicUsize,
      Ordering,
   },
   thread,
};

use misstep::{
   OptionExt,
   ResultExt,
   bail,
   report,
};
use serde::{
   Deserialize,
   Serialize,
};

const MANIFEST: &str = "sunbird:manifest";

fn main() -> misstep::Result<()> {
   misstep::install_panic_hook();
   let mut args = env::args().skip(1).peekable();
   if args.next_if_eq("wit-check").is_some() {
      let (Some(released), Some(current), None) = (args.next(), args.next(), args.next()) else {
         bail!("usage: plugin-pack wit-check <released wit dir> <wit dir>");
      };
      return wit_check::run(Path::new(&released), Path::new(&current));
   }
   let (mut plugins, mut out, mut build) = (Vec::new(), None, Build::Release);
   while let Some(arg) = args.next() {
      if arg == "--dev" {
         build = Build::Dev;
      } else if arg == "--out" {
         out = Some(PathBuf::from(
            args.next().context("--out needs a directory")?,
         ));
      } else {
         plugins.push(PathBuf::from(arg));
      }
   }
   let Some(out) = out.filter(|_| !plugins.is_empty()) else {
      bail!("usage: plugin-pack [--dev] <plugin dir>... --out <dir>");
   };
   std::fs::create_dir_all(&out).with_context(|| out.display().to_string())?;
   for packed in pack(&plugins, &out, build)? {
      println!("{}", serde_json::to_string(&packed)?);
   }
   Ok(())
}

#[derive(Clone, Copy)]
enum Build {
   /// Panics trap with no message, and names are stripped.
   Release,
   /// Panics log their message through `log`, and traps name their frames.
   Dev,
}

/// What `sunbird_sdk::plugin!` wrote, as `web/tools/bundle-plugins.ts` lists
/// it.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
struct Manifest {
   description: String,
   version:     String,
   author:      String,
   #[serde(default, skip_serializing_if = "Option::is_none")]
   warning:     Option<String>,
   #[serde(default, skip_serializing_if = "Option::is_none")]
   platform:    Option<Vec<String>>,
   #[serde(default, skip_serializing_if = "std::ops::Not::not")]
   unlisted:    bool,
}

/// One line of output per plugin.
#[derive(Serialize)]
struct Packed {
   name:     String,
   manifest: Manifest,
}

/// Builds every plugin in one cargo invocation, so cargo spreads the links
/// over all cores, then shrinks and wraps the modules on a thread each.
#[expect(
   clippy::needless_collect,
   reason = "every thread has to start before the first join"
)]
fn pack(plugins: &[PathBuf], out: &Path, build: Build) -> misstep::Result<Vec<Packed>> {
   let mut workspace = None;
   let mut names = Vec::with_capacity(plugins.len());
   for plugin in plugins {
      let plugin = std::fs::canonicalize(plugin).with_context(|| plugin.display().to_string())?;
      let name = plugin
         .file_name()
         .and_then(|name| name.to_str())
         .context("plugin directory has no name")?
         .to_owned();
      let parent = plugin
         .parent()
         .context("plugin directory has no parent")?
         .to_owned();
      if workspace.get_or_insert_with(|| parent.clone()) != &parent {
         bail!(
            "{} is not in the same workspace as the other plugins",
            plugin.display()
         );
      }
      // Two threads would write one module's optimized file at once.
      if !names.contains(&name) {
         names.push(name);
      }
   }
   let workspace = workspace.context("no plugins")?;
   let mut target =
      env::var_os("CARGO_TARGET_DIR").map_or_else(|| workspace.join("target"), PathBuf::from);
   // Plain `cargo` so rustup reads plugins/rust-toolchain.toml. `cargo run`
   // hands its own toolchain down through `CARGO` and `RUSTUP_TOOLCHAIN`.
   let mut cargo = Command::new("cargo");
   if matches!(build, Build::Dev) {
      // Its own target dir, since build-std rebuilds std for the other panic
      // strategy.
      target.push("dev");
      cargo
         .env(
            "CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS",
            "-Cpanic=abort --cfg sunbird_dev",
         )
         .env("CARGO_PROFILE_RELEASE_STRIP", "false");
   }
   let status = cargo
      .current_dir(&workspace)
      .env_remove("RUSTUP_TOOLCHAIN")
      .arg("build")
      .arg("--release")
      .arg("--target=wasm32-unknown-unknown")
      .args(names.iter().flat_map(|name| ["-p", name]))
      .env("CARGO_TARGET_DIR", &target)
      .status()
      .context("running cargo")?;
   if !status.success() {
      bail!("cargo build failed with {status}");
   }
   // A thread, and so a `wasm-opt` process, per core at most.
   let workers = thread::available_parallelism()
      .map_or(1, NonZero::get)
      .min(names.len());
   let next = AtomicUsize::new(0);
   let work = || {
      let mut done = Vec::new();
      loop {
         let index = next.fetch_add(1, Ordering::Relaxed);
         let Some(name) = names.get(index) else {
            return done;
         };
         let packed = finish(name, &target, out, build);
         done.push((index, packed.with_context(|| name.clone())));
      }
   };
   let mut done = thread::scope(|scope| {
      let threads: Vec<_> = (0..workers).map(|_| scope.spawn(work)).collect();
      threads
         .into_iter()
         .map(|thread| {
            thread
               .join()
               .map_err(|_| report!("packing thread panicked"))
         })
         .collect::<misstep::Result<Vec<_>>>()
   })?
   .into_iter()
   .flatten()
   .collect::<Vec<_>>();
   done.sort_unstable_by_key(|&(index, _)| index);
   done.into_iter().map(|(_, packed)| packed).collect()
}

/// Shrinks a built module with binaryen's `wasm-opt` and writes it to `out`
/// as a component.
fn finish(name: &str, target: &Path, out: &Path, build: Build) -> misstep::Result<Packed> {
   let module_path = target
      .join("wasm32-unknown-unknown/release")
      .join(format!("{}.wasm", name.replace('-', "_")));
   let optimized = target.join(format!("{name}.opt.wasm"));
   let mut wasm_opt = Command::new(env::var_os("WASM_OPT").unwrap_or_else(|| "wasm-opt".into()));
   if matches!(build, Build::Dev) {
      wasm_opt.arg("-g");
   }
   // rustc's default wasm32 features. Enabling more would let wasm-opt emit
   // instructions the module never had.
   let status = wasm_opt
      .args([
         "-Oz",
         "--enable-bulk-memory",
         "--enable-bulk-memory-opt",
         "--enable-multivalue",
         "--enable-mutable-globals",
         "--enable-nontrapping-float-to-int",
         "--enable-reference-types",
         "--enable-sign-ext",
      ])
      .arg(&module_path)
      .arg("-o")
      .arg(&optimized)
      .status()
      .context("running wasm-opt from binaryen")?;
   if !status.success() {
      bail!("wasm-opt failed with {status}");
   }
   let module = std::fs::read(&optimized).with_context(|| optimized.display().to_string())?;
   let listed = manifest(&module)
      .context("the module has no sunbird:manifest section, call sunbird_sdk::plugin!")?
      .context("sunbird:manifest needs description, version and author")?;
   let component = wit_component::ComponentEncoder::default()
      .module(&module)
      .and_then(|encoder| encoder.validate(true).encode())
      .map_err(|err| report!("wrapping the module: {err:#}"))?;
   manifest(&component)
      .context("wrapping dropped the sunbird:manifest section")?
      .context("wrapping broke the sunbird:manifest section")?;
   std::fs::write(out.join(format!("{name}.wasm")), component)?;
   Ok(Packed {
      name:     name.to_owned(),
      manifest: listed,
   })
}

fn manifest(bytes: &[u8]) -> Option<serde_json::Result<Manifest>> {
   wasmparser::Parser::new(0)
      .parse_all(bytes)
      .find_map(|payload| {
         match payload.ok()? {
            wasmparser::Payload::CustomSection(section) if section.name() == MANIFEST => {
               Some(section.data())
            },
            _ => None,
         }
      })
      .map(serde_json::from_slice::<Manifest>)
}
