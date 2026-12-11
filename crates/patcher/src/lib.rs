//! Patches Discord's split APKs so Phoenix starts with phoenix inside it, for
//! the command line and, built to wasm, the site.
//!
//! - The base split's launcher always picks Phoenix.
//! - The host library's access gate returns true, and its `DT_NEEDED`
//!   `liblog.so` becomes the loader.
//! - The loader, the libraries it needs and the plugin bundle land next to the
//!   host library in its ABI split.
//! - [`Gate::Stock`] skips the patches above for Discord as it ships, which
//!   still installs from one merged APK.
//! - Output is signed with phoenix's key, either split by split for `adb
//!   install-multiple` or merged into one APK, which is what a browser download
//!   can install.

mod arsc;
mod bytes;
mod dex;
pub mod frida;
mod host;
mod icon_aliases;
pub mod ios;
pub mod manifest;
mod sign;
pub mod zip;

use std::{
   borrow::Cow,
   collections::{
      BTreeMap,
      HashSet,
   },
   fmt::{
      self,
      Write,
   },
   io::Read,
   ops::Range,
   str::FromStr,
};

use base64::{
   Engine,
   prelude::BASE64_STANDARD,
};
pub use dex::FontResolver;
use flate2::read::GzDecoder;
use phoenix_sigs::{
   PLUGIN_BUNDLE,
   WASM_SUFFIX,
   file::{
      FileError,
      Machine,
   },
};

use crate::{
   icon_aliases::Format,
   zip::{
      Entry,
      Method,
      Record,
   },
};

const FONT_RESOLVER: &str = "assets/sunbird/font-resolver-v1.json";

/// Finds the Android text renderer's Java font caches in the installed APK.
pub fn font_resolver(apk: &[u8]) -> Result<Option<FontResolver>, Error> {
   let records = zip::read(apk)?;
   if let Some(record) = records.iter().find(|record| record.name == FONT_RESOLVER)
      && let Ok(bytes) = record.entry(apk).data()
      && let Ok(resolver) = serde_json::from_slice(&bytes)
   {
      return Ok(Some(resolver));
   }
   scan_font_resolver(apk, &records)
}

fn scan_font_resolver(apk: &[u8], records: &[Record]) -> Result<Option<FontResolver>, Error> {
   for record in records.iter().filter(|record| is_dex(&record.name)) {
      let dex = dex::parse(record.entry(apk).data()?.into_owned())?;
      if let Some(resolver) = dex::font_resolver(&dex)? {
         return Ok(Some(resolver));
      }
   }
   Ok(None)
}

/// Where one split's search for the font resolver stands. Any failure ends it
/// without one, since the resolver is optional.
enum FontSearch {
   Looking,
   Found(FontResolver),
   Stopped,
}

impl FontSearch {
   /// The resolver as an APK entry. The same DEX files go into the signed APK,
   /// so the runtime can read it directly instead of discovering it at launch.
   fn into_entry<'a>(self) -> Result<Option<Entry<'a>>, Error> {
      if let Self::Found(resolver) = self
         && let Ok(bytes) = serde_json::to_vec(&resolver)
      {
         return Ok(Some(Entry::stored(FONT_RESOLVER.to_owned(), bytes)?));
      }
      Ok(None)
   }
}

/// Inflates and parses one dex once for both searches: `font` and, unless
/// `launcher_found`, the launcher, returned patched when this dex holds it.
/// Only the launcher's failures fail the patch.
fn patch_dex_with(
   load: impl FnOnce() -> Result<Vec<u8>, Error>,
   launcher_found: bool,
   font: &mut FontSearch,
) -> Result<Option<Vec<u8>>, Error> {
   if launcher_found && !matches!(font, FontSearch::Looking) {
      return Ok(None);
   }
   let dex = match load().and_then(dex::parse) {
      Ok(dex) => dex,
      Err(_) if launcher_found => {
         *font = FontSearch::Stopped;
         return Ok(None);
      },
      Err(error) => return Err(error),
   };
   if matches!(font, FontSearch::Looking) {
      *font = match dex::font_resolver(&dex) {
         Ok(Some(resolver)) => FontSearch::Found(resolver),
         Ok(None) => FontSearch::Looking,
         Err(_) => FontSearch::Stopped,
      };
   }
   if launcher_found {
      return Ok(None);
   }
   dex::patch(dex)
}

fn patch_dex(
   entry: &Entry<'_>,
   launcher_found: bool,
   font: &mut FontSearch,
) -> Result<Option<Vec<u8>>, Error> {
   patch_dex_with(|| entry.data().map(Cow::into_owned), launcher_found, font)
}

/// The numbers Phoenix's host name table gives `names` in `apk`.
///
/// `apk` is the base APK or one merged from the splits, and a name the build
/// lacks gets `None`. Host calls, events and their fields go by these numbers,
/// which a Discord build can renumber.
pub fn host_names(apk: &[u8], names: &[&str]) -> Result<Vec<Option<u16>>, Error> {
   let mut numbers = vec![None; names.len()];
   for record in zip::read(apk)?
      .into_iter()
      .filter(|record| is_dex(&record.name))
   {
      dex::host_numbers(record.entry(apk).data()?.into_owned(), names, &mut numbers)?;
   }
   Ok(numbers)
}

fn is_dex(name: &str) -> bool {
   name
      .strip_prefix("classes")
      .and_then(|rest| rest.strip_suffix(".dex"))
      .is_some()
}

/// The package, versionCode and text label in `apk`'s manifest.
pub fn manifest_info(apk: &[u8]) -> Result<manifest::Info, Error> {
   let record = zip::read(apk)?
      .into_iter()
      .find(|record| record.name == "AndroidManifest.xml")
      .ok_or_else(|| Error::Manifest("no AndroidManifest.xml".into()))?;
   manifest::read(&record.entry(apk).data()?)
}

/// Whether `apk` is signed with Sunbird's key, so an update this crate signs
/// installs over it.
pub fn signed_by_sunbird(apk: &[u8]) -> Result<bool, Error> {
   sign::by_phoenix(apk)
}

/// The loader's name in the APK.
pub const LOADER: &str = host::INJECTED;

#[derive(Debug, flub::Error)]
pub enum Error {
   #[error("input truncated")]
   Truncated,
   #[error("a size or offset passes 4 GiB")]
   Overflow,
   #[error("{0}")]
   Zip(String),
   #[error("{name}: {source}")]
   Inflate {
      name:   String,
      source: std::io::Error,
   },
   #[error("dex: {0}")]
   Dex(String),
   #[error("dex: {0}")]
   Parse(pokedex::error::Error),
   #[error("{0}")]
   Host(String),
   #[error(transparent)]
   Elf(FileError),
   #[error("resources.arsc: {0}")]
   Resources(String),
   #[error("AndroidManifest.xml: {0}")]
   Manifest(String),
   #[error("signing key: {0}")]
   Key(String),
   #[error("{name}: {source}")]
   Apk { name: String, source: Box<Self> },
   #[error(
      "incomplete, launcher patched: {dex}, host library patched: {host}. Pass base.apk and the \
       ABI split."
   )]
   Incomplete { dex: bool, host: bool },
   #[error("{0}")]
   Input(String),
}

/// A library to add next to the host library of the same machine.
pub struct Library {
   name:    String,
   machine: Machine,
   bytes:   Vec<u8>,
}

impl Library {
   pub fn new(name: impl Into<String>, bytes: Vec<u8>) -> Result<Self, Error> {
      let name = name.into();
      Ok(Self {
         machine: host::machine(&name, &bytes)?,
         name,
         bytes,
      })
   }
}

/// Phoenix Unlock's plugin runtime: the loader, the libraries it needs and the
/// plugins to bundle, by name.
pub struct Runtime {
   pub libraries: Vec<Library>,
   pub plugins:   BTreeMap<String, Bundled>,
}

/// A plugin to bundle.
pub enum Bundled {
   Js(String),
   /// A component built by `plugin-pack`.
   Wasm(Vec<u8>),
}

/// The [`PLUGIN_BUNDLE`] JSON for `plugins`.
pub(crate) fn bundle(plugins: &BTreeMap<String, Bundled>) -> Result<Vec<u8>, Error> {
   let entries = plugins
      .iter()
      .map(|(name, plugin)| {
         match plugin {
            Bundled::Js(source) => (Cow::Borrowed(name.as_str()), Cow::Borrowed(source.as_str())),
            Bundled::Wasm(bytes) => {
               (
                  Cow::Owned(format!("{name}{WASM_SUFFIX}")),
                  Cow::Owned(BASE64_STANDARD.encode(bytes)),
               )
            },
         }
      })
      .collect::<BTreeMap<_, _>>();
   serde_json::to_vec(&entries).map_err(|source| Error::Input(format!("plugin bundle: {source}")))
}

pub struct Frida {
   gadget: Library,
   script: String,
}

impl Frida {
   /// `gadget` may be gzipped, the way the site ships it. `script` comes from
   /// [`frida::script`].
   pub fn new(gadget: Vec<u8>, script: String) -> Result<Self, Error> {
      let gadget = if gadget.starts_with(&[0x1F, 0x8B]) {
         let mut unpacked = Vec::new();
         GzDecoder::new(&*gadget)
            .read_to_end(&mut unpacked)
            .map_err(|source| {
               Error::Inflate {
                  name: frida::GADGET.to_owned(),
                  source,
               }
            })?;
         unpacked
      } else {
         gadget
      };
      Ok(Self {
         gadget: Library::new(frida::GADGET, gadget)?,
         script,
      })
   }
}

/// What the APK does with Discord's client-access gate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Gate {
   /// The access evaluator returns true and the launcher always picks
   /// Phoenix.
   #[default]
   Open,
   /// Discord as it ships, only merged and signed, so the gate and launcher
   /// follow Discord's own rollout. It takes no runtime or Frida.
   Stock,
}

/// What goes into the APK beyond the access patches.
#[derive(Default)]
pub struct Payload {
   pub runtime: Option<Runtime>,
   pub frida:   Option<Frida>,
   pub gate:    Gate,
}

/// An Android package name, which also has to fit the 127 UTF-16 units of a
/// resource table's package name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageName(String);

impl PackageName {
   fn is_original(&self) -> bool {
      self.0 == manifest::ORIGINAL
   }
}

impl Default for PackageName {
   fn default() -> Self {
      Self(manifest::ORIGINAL.to_owned())
   }
}

impl FromStr for PackageName {
   type Err = Error;

   fn from_str(name: &str) -> Result<Self, Error> {
      let part = |part: &str| {
         let mut chars = part.chars();
         chars
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic())
            && chars.all(|char| char.is_ascii_alphanumeric() || char == '_')
      };
      if name.len() > 127 || name.split('.').count() < 2 || !name.split('.').all(part) {
         return Err(Error::Input(format!(
            "invalid package name {name}, it must look like com.example.app"
         )));
      }
      Ok(Self(name.to_owned()))
   }
}

impl fmt::Display for PackageName {
   fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
      formatter.write_str(&self.0)
   }
}

/// A [`Payload`] ready to add: the loader loads the gadget when both ride
/// along, and the plugins are serialized once. Output borrows its libraries.
pub struct Prepared {
   gate:      Gate,
   needed:    Option<&'static str>,
   libraries: Vec<Library>,
   bundle:    Option<Vec<u8>>,
   plugins:   Option<Vec<String>>,
   frida:     Option<Frida>,
}

impl Prepared {
   fn libraries_for(
      &self,
      machine: Machine,
      dir: &str,
   ) -> Result<impl Iterator<Item = &Library>, Error> {
      let libraries = self
         .libraries
         .iter()
         .filter(move |library| library.machine == machine);
      if !libraries.clone().any(|library| library.name == LOADER) {
         return Err(Error::Input(format!(
            "no {LOADER} (loader) built for {dir}"
         )));
      }
      Ok(libraries)
   }

   /// Store the user's official catalog selections, to be installed on the
   /// device.
   pub fn select_plugins(
      &mut self,
      names: &std::collections::BTreeSet<String>,
   ) -> Result<(), Error> {
      if names.is_empty() {
         return Ok(());
      }
      if self.needed != Some(LOADER) || self.bundle.is_some() {
         return Err(Error::Input(
            "catalog selections require a runtime without embedded plugins".into(),
         ));
      }
      if names.iter().any(|name| {
         name.is_empty()
            || !name
               .bytes()
               .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
      }) {
         return Err(Error::Input("invalid catalog plugin name".into()));
      }
      self.bundle = Some(serde_json::to_vec(names).map_err(|err| Error::Input(err.to_string()))?);
      self.plugins = Some(names.iter().cloned().collect());
      Ok(())
   }
}

impl Payload {
   pub fn prepare(self) -> Result<Prepared, Error> {
      let Self {
         runtime,
         frida,
         gate,
      } = self;
      if gate == Gate::Stock && (runtime.is_some() || frida.is_some()) {
         return Err(Error::Input(
            "stock Discord takes no plugin runtime or Frida".into(),
         ));
      }
      let Some(Runtime {
         mut libraries,
         plugins,
      }) = runtime
      else {
         return Ok(Prepared {
            gate,
            needed: frida.as_ref().map(|_| frida::GADGET),
            libraries: Vec::new(),
            bundle: None,
            plugins: None,
            frida,
         });
      };
      if frida.is_some() {
         for library in libraries
            .iter_mut()
            .filter(|library| library.name == LOADER)
         {
            host::rename_needed(&library.name, &mut library.bytes, frida::GADGET)?;
         }
      }
      Ok(Prepared {
         gate,
         needed: Some(LOADER),
         libraries,
         bundle: (!plugins.is_empty()).then(|| bundle(&plugins)).transpose()?,
         plugins: Some(plugins.into_keys().collect()),
         frida,
      })
   }
}

#[derive(Default)]
struct Progress {
   dex:  bool,
   host: Vec<Machine>,
}

impl Progress {
   /// A stock build patches nothing, so it has nothing to check.
   fn check(&self, gate: Gate) -> Result<(), Error> {
      if gate == Gate::Stock || (self.dex && !self.host.is_empty()) {
         return Ok(());
      }
      Err(Error::Incomplete {
         dex:  self.dex,
         host: !self.host.is_empty(),
      })
   }
}

/// JAR signature files and the source stamp, both stale once patched.
fn is_stale(name: &str) -> bool {
   if name == "stamp-cert-sha256" {
      return true;
   }
   let Some(file) = name.strip_prefix("META-INF/") else {
      return false;
   };
   !file.contains('/')
      && (file == "MANIFEST.MF"
         || [".SF", ".RSA", ".DSA", ".EC"]
            .iter()
            .any(|suffix| file.ends_with(suffix)))
}

/// One split's entries with the launcher forced in the first dex that holds
/// it, every host library patched and the payload added next to each. A stored
/// host library is patched in `apk` itself, which saves a 100 MB copy.
fn patch_split<'a>(
   apk: &'a mut [u8],
   prepared: &'a Prepared,
   progress: &mut Progress,
   log: &mut dyn FnMut(&str),
) -> Result<Vec<Entry<'a>>, Error> {
   let records = zip::read(apk)?;
   let mut replaced: Vec<Option<Option<Vec<u8>>>> = vec![None; records.len()];
   let mut dirs = Vec::new();
   let mut font = if prepared.needed == Some(LOADER) {
      FontSearch::Looking
   } else {
      FontSearch::Stopped
   };

   let library = host::library(&records.iter().map(|record| record.name.as_str()));
   for (index, record) in records.iter().enumerate() {
      if is_stale(&record.name) {
         continue;
      }
      let name = &record.name;
      let open = prepared.gate == Gate::Open;
      if open && let Some(dir) = library.and_then(|library| host::lib_dir(name, library)) {
         let (patched, owned) = if record.method == Method::Stored {
            let data = &mut apk[record.data.clone()];
            (host::patch(name, data, prepared.needed)?, None)
         } else {
            let mut data = record.entry(apk).data()?.into_owned();
            (host::patch(name, &mut data, prepared.needed)?, Some(data))
         };
         let renamed = prepared
            .needed
            .map_or_else(String::new, |needed| format!(", liblog.so -> {needed}"));
         log(&format!(
            "{name}: access evaluator {:#x} returns true{renamed}",
            patched.access
         ));
         dirs.push((dir.to_owned(), patched.machine));
         progress.host.push(patched.machine);
         replaced[index] = Some(owned);
      } else if open
         && is_dex(name)
         && let Some(data) = patch_dex(&record.entry(apk), progress.dex, &mut font)?
      {
         log(&format!("{name}: launcher returns true"));
         progress.dex = true;
         replaced[index] = Some(Some(data));
      } else if prepared.needed == Some(LOADER)
         && name == icon_aliases::PATH
         && let Some(data) = icon_aliases::restore(&record.entry(apk).data()?, Format::Android)
      {
         log("resources: restored missing plugin icon aliases");
         replaced[index] = Some(Some(data));
      }
   }

   let apk: &'a [u8] = apk;
   let mut out = Vec::with_capacity(records.len() + 8);
   for (record, replacement) in records.iter().zip(replaced) {
      if is_stale(&record.name) || record.name == FONT_RESOLVER {
         continue;
      }
      out.push(match replacement {
         None => record.entry(apk),
         Some(None) => Entry::stored(record.name.clone(), &apk[record.data.clone()])?,
         Some(Some(data)) => Entry::stored(record.name.clone(), data)?,
      });
   }

   out.extend(font.into_entry()?);

   let names = records
      .iter()
      .map(|record| record.name.as_str())
      .collect::<HashSet<&str>>();
   for (dir, machine) in dirs {
      let mut add = |name: &str, data: Cow<'a, [u8]>| -> Result<(), Error> {
         let path = format!("{dir}{name}");
         if names.contains(path.as_str()) {
            return Err(Error::Input(format!("{path} is already in the APK")));
         }
         log(&format!("added {path}"));
         out.push(Entry::stored(path, data)?);
         Ok(())
      };
      if prepared.needed == Some(LOADER) {
         for library in prepared.libraries_for(machine, &dir)? {
            add(&library.name, Cow::Borrowed(&library.bytes))?;
         }
         if let Some(bundle) = &prepared.bundle {
            add(PLUGIN_BUNDLE, Cow::Borrowed(bundle))?;
         }
      }
      if let Some(frida) = &prepared.frida {
         if frida.gadget.machine != machine {
            return Err(Error::Input(format!("frida-gadget is not built for {dir}")));
         }
         for (name, data) in frida::files(&frida.gadget.bytes, &frida.script) {
            add(name, data)?;
         }
      }
   }
   Ok(out)
}

/// A signed APK as parts that borrow the inputs and the [`Prepared`] payload,
/// in file order.
pub struct Apk<'a>(Vec<Cow<'a, [u8]>>);

impl<'a> Apk<'a> {
   pub fn parts(&self) -> impl Iterator<Item = &[u8]> {
      self.0.iter().map(|part| &**part)
   }

   /// The parts, borrowed where they come from the inputs or the payload.
   #[must_use]
   pub fn into_parts(self) -> Vec<Cow<'a, [u8]>> {
      self.0
   }
}

/// Swaps the loader of an APK this patcher made, one merged from the splits,
/// for `loader` and signs it again, so the install updates in place.
pub fn swap_loader<'a>(apk: &'a [u8], loader: &'a Library) -> Result<Apk<'a>, Error> {
   swap(apk, loader, true)
}

/// The running Android loader has already moved plugin selections and legacy
/// bundles into app storage. The update only needs native libraries.
pub fn swap_installed_loader<'a>(apk: &'a [u8], loader: &'a Library) -> Result<Apk<'a>, Error> {
   swap(apk, loader, false)
}

fn swap<'a>(apk: &'a [u8], loader: &'a Library, keep_plugins: bool) -> Result<Apk<'a>, Error> {
   let mut swapped = false;
   let mut entries = Vec::new();
   for record in zip::read(apk)? {
      let entry = record.entry(apk);
      if !keep_plugins && record.name.starts_with("lib/") && record.name.rsplit('/').next() == Some(PLUGIN_BUNDLE) {
         continue;
      }
      let is_loader = record
         .name
         .strip_suffix(LOADER)
         .is_some_and(|dir| dir.starts_with("lib/") && dir.ends_with('/'));
      if is_loader && host::machine(&record.name, &entry.data()?)? == loader.machine {
         entries.push(Entry::stored(record.name, &loader.bytes[..])?);
         swapped = true;
      } else if record.name == icon_aliases::PATH
         && let Some(data) = icon_aliases::restore(&entry.data()?, Format::Android)
      {
         entries.push(Entry::stored(record.name, data)?);
      } else {
         entries.push(entry);
      }
   }
   if !swapped {
      return Err(Error::Input(format!(
         "no {LOADER} for this machine in the APK"
      )));
   }
   signed(entries)
}

fn signed(entries: Vec<Entry<'_>>) -> Result<Apk<'_>, Error> {
   let mut archive = zip::write(entries)?;
   sign::sign(&mut archive)?;
   Ok(Apk(archive.parts))
}

/// Patches and signs every split on its own, for `adb install-multiple`.
/// Returns the signed splits by name, in input order.
pub fn splits<'a>(
   apks: &'a mut [(String, Vec<u8>)],
   prepared: &'a Prepared,
   log: &mut dyn FnMut(&str),
) -> Result<Vec<(&'a str, Apk<'a>)>, Error> {
   let mut progress = Progress::default();
   let patched = apks
      .iter_mut()
      .map(|(name, apk)| {
         patch_split(apk, prepared, &mut progress, log)
            .map(|entries| (name.as_str(), entries))
            .map_err(|source| {
               Error::Apk {
                  name:   name.clone(),
                  source: Box::new(source),
               }
            })
      })
      .collect::<Result<Vec<_>, Error>>()?;
   progress.check(prepared.gate)?;

   patched
      .into_iter()
      .map(|(name, entries)| {
         let apk = signed(entries)?;
         log(&format!("signed {name}"));
         Ok((name, apk))
      })
      .collect()
}

enum Role {
   Base,
   Abi,
   Config,
   Other,
}

fn role(records: &[Record]) -> Role {
   let has = |wanted: &dyn Fn(&str) -> bool| records.iter().any(|record| wanted(&record.name));
   if has(&|name| name == "classes.dex") {
      Role::Base
   } else if host::library(&records.iter().map(|record| record.name.as_str())).is_some() {
      Role::Abi
   } else if has(&|name| name == "resources.arsc") {
      Role::Config
   } else {
      Role::Other
   }
}

/// Patches base and the ABI split into one signed APK with the config splits'
/// resources.
///
/// It installs as `package` and, with `label`, shows under that name. The
/// splits come in any order, told apart by their contents.
pub fn merge<'a>(
   apks: &'a mut [Vec<u8>],
   prepared: &'a Prepared,
   package: &PackageName,
   label: Option<&str>,
   log: &mut dyn FnMut(&str),
) -> Result<Apk<'a>, Error> {
   let (mut base, mut abi, mut configs) = (None, None, Vec::new());
   for apk in apks.iter_mut() {
      match role(&zip::read(apk)?) {
         Role::Base if base.is_none() => base = Some(apk),
         Role::Abi if abi.is_none() => abi = Some(apk),
         Role::Base | Role::Abi => {
            return Err(Error::Input("pass one base and one ABI split".into()));
         },
         Role::Config => configs.push(&**apk),
         Role::Other => log("skipped a file that is not a Discord split"),
      }
   }
   let (Some(base), Some(abi)) = (base, abi) else {
      return Err(Error::Input("need base.apk and the ABI split".into()));
   };

   log(&match &prepared.plugins {
      None if prepared.gate == Gate::Stock => "stock Discord: no patches".to_owned(),
      None => "plugin runtime: off".to_owned(),
      Some(names) if names.is_empty() => "plugins: none".to_owned(),
      Some(names) => format!("plugins: {}", names.join(", ")),
   });
   let mut progress = Progress::default();
   let base_entries = patch_split(base, prepared, &mut progress, log)?;
   let abi_entries = patch_split(abi, prepared, &mut progress, log)?;
   progress.check(prepared.gate)?;

   let config_entries = configs
      .iter()
      .map(|config| {
         Ok(zip::read(config)?
            .iter()
            .map(|record| record.entry(config))
            .collect())
      })
      .collect::<Result<Vec<Vec<Entry<'_>>>, Error>>()?;
   let mut names = base_entries
      .iter()
      .map(|entry| entry.name.clone())
      .collect::<HashSet<String>>();

   let mut out = Vec::with_capacity(base_entries.len() + abi_entries.len());
   for entry in base_entries {
      match entry.name.as_str() {
         "AndroidManifest.xml" => {
            let patched = manifest::patch(&entry.data()?, &package.0, label, prepared.gate)?;
            let mut line = format!(
               "manifest: removed {} split attribute(s), splits.required=false: {}",
               patched.removed, patched.flipped
            );
            if patched.added_permission {
               line.push_str(", +REQUEST_INSTALL_PACKAGES");
            }
            if patched.renamed > 0 {
               let _ = write!(line, ", {} value(s) renamed to {package}", patched.renamed);
               if let Some(shown) = label {
                  let _ = write!(line, " / \"{shown}\"");
               }
            }
            log(&line);
            out.push(Entry::stored(entry.name, patched.data)?);
         },
         "resources.arsc" => {
            let tables = config_entries
               .iter()
               .filter_map(|entries| entries.iter().find(|entry| entry.name == "resources.arsc"))
               .map(Entry::data)
               .collect::<Result<Vec<Cow<'_, [u8]>>, Error>>()?;
            let rename = (!package.is_original()).then_some(package.0.as_str());
            let merged = arsc::merge(&entry.data()?, &tables, rename)?;
            log(&format!(
               "resources: merged {} config split table(s)",
               tables.len()
            ));
            out.push(Entry::stored(entry.name, merged)?);
         },
         _ => out.push(entry),
      }
   }
   out.extend(
      abi_entries
         .into_iter()
         .filter(|entry| entry.name.starts_with("lib/") && !names.contains(&entry.name)),
   );
   let mut added = 0;
   for entry in config_entries.into_iter().flatten() {
      if entry.name.starts_with("res/") && names.insert(entry.name.clone()) {
         out.push(entry);
         added += 1;
      }
   }
   log(&format!(
      "resources: added {added} file(s) from config splits"
   ));

   log("signing");
   signed(out)
}

/// A piece of a streamed merged APK, in file order.
pub enum MergePart<'a> {
   /// `range` of input split `source`, unchanged.
   Copy { source: usize, range: Range<usize> },
   /// Newly generated or patched bytes.
   Bytes(Cow<'a, [u8]>),
}

struct ApkStream<F> {
   writer:      zip::Writer,
   signer:      sign::Signer,
   entries_len: usize,
   emit:        F,
}

impl<'a, F> ApkStream<F>
where
   F: FnMut(MergePart<'a>) -> Result<(), Error>,
{
   fn new(emit: F) -> Result<Self, Error> {
      Ok(Self {
         writer: zip::Writer::default(),
         signer: sign::Signer::new()?,
         entries_len: 0,
         emit,
      })
   }

   fn emit_bytes(&mut self, bytes: Cow<'a, [u8]>) -> Result<(), Error> {
      self.entries_len = self
         .entries_len
         .checked_add(bytes.len())
         .ok_or(Error::Overflow)?;
      self.signer.update(&bytes)?;
      (self.emit)(MergePart::Bytes(bytes))
   }

   fn emit_entry(&mut self, entry: Entry<'a>) -> Result<(), Error> {
      let local = self.writer.local(
         &entry.name,
         entry.method,
         entry.crc,
         entry.size,
         entry.raw.len(),
      )?;
      self.emit_bytes(Cow::Owned(local))?;
      self.emit_bytes(entry.raw)
   }

   fn emit_copy<S: zip::Source + ?Sized>(
      &mut self,
      source_idx: usize,
      source: &S,
      record: &Record,
   ) -> Result<(), Error> {
      let local = self.writer.local(
         &record.name,
         record.method,
         record.crc,
         record.size,
         record.data.len(),
      )?;
      self.emit_bytes(Cow::Owned(local))?;
      self.entries_len = self
         .entries_len
         .checked_add(record.data.len())
         .ok_or(Error::Overflow)?;
      self.signer.update_source(source, record.data.clone())?;
      (self.emit)(MergePart::Copy {
         source: source_idx,
         range:  record.data.clone(),
      })
   }

   fn finish(mut self) -> Result<(), Error> {
      let [central, mut end] = self.writer.finish()?;
      let block = self.signer.finish(self.entries_len, &central, &mut end)?;
      (self.emit)(MergePart::Bytes(Cow::Owned(block)))?;
      (self.emit)(MergePart::Bytes(Cow::Owned(central)))?;
      (self.emit)(MergePart::Bytes(Cow::Owned(end)))
   }
}

/// Streams a merged, signed APK from `apks` to `emit` in file order, holding
/// only one patched file in memory at a time so a phone's browser can patch
/// without copying every split into wasm memory.
pub fn merge_stream<'a, S: zip::Source + ?Sized>(
   apks: &[&S],
   prepared: &'a Prepared,
   package: &PackageName,
   label: Option<&str>,
   log: &mut dyn FnMut(&str),
   emit: impl FnMut(MergePart<'a>) -> Result<(), Error>,
) -> Result<(), Error> {
   let (mut base, mut abi, mut configs) = (None, None, Vec::new());
   for (index, &apk) in apks.iter().enumerate() {
      let records = zip::read_from(apk)?;
      match role(&records) {
         Role::Base if base.is_none() => base = Some((index, records)),
         Role::Abi if abi.is_none() => abi = Some((index, records)),
         Role::Base | Role::Abi => {
            return Err(Error::Input("pass one base and one ABI split".into()));
         },
         Role::Config => configs.push((index, records)),
         Role::Other => log("skipped a file that is not a Discord split"),
      }
   }
   let (Some((base_idx, base_records)), Some((abi_idx, abi_records))) = (base, abi) else {
      return Err(Error::Input("need base.apk and the ABI split".into()));
   };

   log(&match &prepared.plugins {
      None if prepared.gate == Gate::Stock => "stock Discord: no patches".to_owned(),
      None => "plugin runtime: off".to_owned(),
      Some(names) if names.is_empty() => "plugins: none".to_owned(),
      Some(names) => format!("plugins: {}", names.join(", ")),
   });

   let mut stream = ApkStream::new(emit)?;
   let mut progress = Progress::default();
   let mut names = emit_base_split(
      &mut stream,
      apks,
      base_idx,
      &base_records,
      &configs,
      prepared,
      package,
      label,
      &mut progress,
      log,
   )?;
   emit_abi_split(
      &mut stream,
      abi_idx,
      apks[abi_idx],
      &abi_records,
      &names,
      prepared,
      &mut progress,
      log,
   )?;
   progress.check(prepared.gate)?;

   let mut added = 0;
   for (cfg_idx, cfg_records) in &configs {
      let cfg_src = apks[*cfg_idx];
      for record in cfg_records {
         if record.name.starts_with("res/") && names.insert(record.name.clone()) {
            stream.emit_copy(*cfg_idx, cfg_src, record)?;
            added += 1;
         }
      }
   }
   log(&format!(
      "resources: added {added} file(s) from config splits"
   ));

   log("signing");
   stream.finish()
}

#[expect(
   clippy::too_many_arguments,
   reason = "streams the base split alongside the config tables it merges"
)]
fn emit_base_split<'a, S, F>(
   stream: &mut ApkStream<F>,
   apks: &[&S],
   base_idx: usize,
   records: &[Record],
   configs: &[(usize, Vec<Record>)],
   prepared: &'a Prepared,
   package: &PackageName,
   label: Option<&str>,
   progress: &mut Progress,
   log: &mut dyn FnMut(&str),
) -> Result<HashSet<String>, Error>
where
   S: zip::Source + ?Sized,
   F: FnMut(MergePart<'a>) -> Result<(), Error>,
{
   let base_src = apks[base_idx];
   let mut names = HashSet::with_capacity(records.len() + 8);
   let mut font = if prepared.needed == Some(LOADER) {
      FontSearch::Looking
   } else {
      FontSearch::Stopped
   };

   for record in records {
      if is_stale(&record.name) || record.name == FONT_RESOLVER {
         continue;
      }
      names.insert(record.name.clone());
      match record.name.as_str() {
         "AndroidManifest.xml" => {
            let data = record.contents(base_src)?;
            let patched = manifest::patch(&data, &package.0, label, prepared.gate)?;
            let mut line = format!(
               "manifest: removed {} split attribute(s), splits.required=false: {}",
               patched.removed, patched.flipped
            );
            if patched.added_permission {
               line.push_str(", +REQUEST_INSTALL_PACKAGES");
            }
            if patched.renamed > 0 {
               let _ = write!(line, ", {} value(s) renamed to {package}", patched.renamed);
               if let Some(shown) = label {
                  let _ = write!(line, " / \"{shown}\"");
               }
            }
            log(&line);
            stream.emit_entry(Entry::stored(record.name.clone(), patched.data)?)?;
         },
         "resources.arsc" => {
            let base_table = record.contents(base_src)?;
            let tables = configs
               .iter()
               .filter_map(|(cfg_idx, cfg_records)| {
                  cfg_records
                     .iter()
                     .find(|entry| entry.name == "resources.arsc")
                     .map(|entry| entry.contents(apks[*cfg_idx]).map(Cow::Owned))
               })
               .collect::<Result<Vec<Cow<'_, [u8]>>, Error>>()?;
            let rename = (!package.is_original()).then_some(package.0.as_str());
            let merged = arsc::merge(&base_table, &tables, rename)?;
            log(&format!(
               "resources: merged {} config split table(s)",
               tables.len()
            ));
            stream.emit_entry(Entry::stored(record.name.clone(), merged)?)?;
         },
         name if prepared.gate == Gate::Open && is_dex(name) => {
            if let Some(data) =
               patch_dex_with(|| record.contents(base_src), progress.dex, &mut font)?
            {
               log(&format!("{name}: launcher returns true"));
               progress.dex = true;
               stream.emit_entry(Entry::stored(record.name.clone(), data)?)?;
            } else {
               stream.emit_copy(base_idx, base_src, record)?;
            }
         },
         name if prepared.needed == Some(LOADER) && name == icon_aliases::PATH => {
            let data = record.contents(base_src)?;
            if let Some(restored) = icon_aliases::restore(&data, Format::Android) {
               log("resources: restored missing plugin icon aliases");
               stream.emit_entry(Entry::stored(record.name.clone(), restored)?)?;
            } else {
               stream.emit_copy(base_idx, base_src, record)?;
            }
         },
         _ => stream.emit_copy(base_idx, base_src, record)?,
      }
   }

   if let Some(entry) = font.into_entry()? {
      names.insert(entry.name.clone());
      stream.emit_entry(entry)?;
   }
   Ok(names)
}

#[expect(
   clippy::too_many_arguments,
   reason = "streams the ABI split's libraries and appended payload"
)]
fn emit_abi_split<'a, S, F>(
   stream: &mut ApkStream<F>,
   abi_idx: usize,
   abi_src: &S,
   records: &[Record],
   base_names: &HashSet<String>,
   prepared: &'a Prepared,
   progress: &mut Progress,
   log: &mut dyn FnMut(&str),
) -> Result<(), Error>
where
   S: zip::Source + ?Sized,
   F: FnMut(MergePart<'a>) -> Result<(), Error>,
{
   let abi_names = records
      .iter()
      .map(|record| record.name.as_str())
      .collect::<HashSet<&str>>();
   let mut dirs = Vec::new();
   let library = host::library(&records.iter().map(|record| record.name.as_str()));

   for record in records {
      if is_stale(&record.name)
         || record.name == FONT_RESOLVER
         || !record.name.starts_with("lib/")
         || base_names.contains(&record.name)
      {
         continue;
      }
      if prepared.gate == Gate::Open
         && let Some(dir) = library.and_then(|library| host::lib_dir(&record.name, library))
      {
         let mut data = record.contents(abi_src)?;
         let patched = host::patch(&record.name, &mut data, prepared.needed)?;
         let renamed = prepared
            .needed
            .map_or_else(String::new, |needed| format!(", liblog.so -> {needed}"));
         log(&format!(
            "{}: access evaluator {:#x} returns true{renamed}",
            record.name, patched.access
         ));
         dirs.push((dir.to_owned(), patched.machine));
         progress.host.push(patched.machine);
         stream.emit_entry(Entry::stored(record.name.clone(), data)?)?;
      } else {
         stream.emit_copy(abi_idx, abi_src, record)?;
      }
   }

   for (dir, machine) in dirs {
      let mut add = |name: &str, data: Cow<'a, [u8]>| -> Result<(), Error> {
         let path = format!("{dir}{name}");
         if abi_names.contains(path.as_str()) {
            return Err(Error::Input(format!("{path} is already in the APK")));
         }
         log(&format!("added {path}"));
         if !base_names.contains(&path) {
            stream.emit_entry(Entry::stored(path, data)?)?;
         }
         Ok(())
      };
      if prepared.needed == Some(LOADER) {
         for library in prepared.libraries_for(machine, &dir)? {
            add(&library.name, Cow::Borrowed(&library.bytes))?;
         }
         if let Some(bundle) = &prepared.bundle {
            add(PLUGIN_BUNDLE, Cow::Borrowed(bundle))?;
         }
      }
      if let Some(frida) = &prepared.frida {
         if frida.gadget.machine != machine {
            return Err(Error::Input(format!("frida-gadget is not built for {dir}")));
         }
         for (name, data) in frida::files(&frida.gadget.bytes, &frida.script) {
            add(name, data)?;
         }
      }
   }
   Ok(())
}

#[cfg(test)]
mod plugin_update_tests {
   use super::*;

   #[test]
   fn in_app_loader_update_leaves_bundled_code_out_of_the_signed_apk() {
      let mut elf = vec![0; 20];
      elf[..5].copy_from_slice(b"\x7fELF\x02");
      elf[18] = 183; // ELF EM_AARCH64
      let loader = Library::new(LOADER, elf.clone()).unwrap();
      let path = format!("lib/arm64-v8a/{LOADER}");
      let bundle = format!("lib/arm64-v8a/{PLUGIN_BUNDLE}");
      let apk = signed(vec![
         Entry::stored(path.clone(), elf).unwrap(),
         Entry::stored(bundle.clone(), &b"{}"[..]).unwrap(),
      ]).unwrap().into_parts().concat();
      let updated = swap_installed_loader(&apk, &loader).unwrap().into_parts().concat();
      let records = zip::read(&updated).unwrap();
      assert!(records.iter().any(|entry| entry.name == path));
      assert!(records.iter().all(|entry| entry.name != bundle));
   }
}
