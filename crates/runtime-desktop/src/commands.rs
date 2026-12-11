//! `phoenix.commands` and wasm plugin commands, as Discord's `/` list shows
//! them. [`crate::builtins`] lists them among Discord's built-ins and runs
//! them there; nothing about them reaches Discord.

use std::sync::{
   Mutex,
   PoisonError,
   atomic::{
      AtomicU64,
      Ordering,
   },
};

use phoenix_runtime::arguments::{
   Parameter,
   Subcommand,
};

/// A plugin command as Discord lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
   pub name:        String,
   pub description: String,
   pub plugin:      String,
   /// Listed as the command's options, none for a command declaring none or
   /// declaring subcommands.
   pub parameters:  Vec<Parameter>,
   /// Listed as the command's subcommands and groups, none for a command
   /// declaring none.
   pub subcommands: Vec<Subcommand>,
}

static ENTRIES: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
static WASM_ENTRIES: Mutex<Vec<(u64, Entry)>> = Mutex::new(Vec::new());
/// Counts changes to the commands, so listings rebuild only after one.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Which change to the commands [`entries`] reflects.
pub fn generation() -> u64 {
   GENERATION.load(Ordering::Acquire)
}

pub fn sync(entries: Vec<Entry>) {
   *ENTRIES.lock().unwrap_or_else(PoisonError::into_inner) = entries;
   GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// Registers a wasm plugin's slash command for Discord's `/` list.
pub fn add_wasm(
   command: &phoenix_runtime::WasmCommand,
) -> Result<(), phoenix_runtime::CommandRefusal> {
   let js = ENTRIES.lock().unwrap_or_else(PoisonError::into_inner);
   let mut wasm = WASM_ENTRIES.lock().unwrap_or_else(PoisonError::into_inner);
   if js.iter().any(|entry| entry.name == command.name)
      || wasm.iter().any(|(_, entry)| entry.name == command.name)
   {
      return Err(phoenix_runtime::CommandRefusal::Taken);
   }
   drop(js);
   wasm.push((command.id, Entry {
      name:        command.name.clone(),
      description: command.description.clone(),
      plugin:      command.plugin.clone(),
      parameters:  command.parameters.clone().unwrap_or_default(),
      subcommands: command.subcommands.clone(),
   }));
   drop(wasm);
   GENERATION.fetch_add(1, Ordering::AcqRel);
   Ok(())
}

pub fn remove_wasm(id: u64) {
   WASM_ENTRIES
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .retain(|(entry_id, _)| *entry_id != id);
   GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// The plugins' commands, and `/debug` unless a plugin took its name.
pub fn entries() -> Vec<Entry> {
   let mut entries = ENTRIES
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .clone();
   for (_, entry) in WASM_ENTRIES
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .iter()
   {
      if !entries.iter().any(|existing| existing.name == entry.name) {
         entries.push(entry.clone());
      }
   }
   entries.sort_by(|left, right| left.name.cmp(&right.name));
   if !entries
      .iter()
      .any(|entry| entry.name == phoenix_runtime::debug::COMMAND)
   {
      entries.push(Entry {
         name:        phoenix_runtime::debug::COMMAND.to_owned(),
         description: phoenix_runtime::debug::DESCRIPTION.to_owned(),
         plugin:      "Kittycord".to_owned(),
         parameters:  Vec::new(),
         subcommands: Vec::new(),
      });
   }
   entries
}
