//! Plugin commands as Discord's own built-ins (`/shrug`, `/me`, ...): they
//! join a copy of the built-in table, list in a Sunbird section, show their
//! options through the composer's matcher, and run in the executor with the
//! values Discord parsed. Only the text a command returns reaches Discord.

use std::{
   cell::{
      Cell,
      RefCell,
   },
   collections::HashMap,
   mem::MaybeUninit,
   sync::{
      Arc,
      Condvar,
      Mutex,
      OnceLock,
      PoisonError,
      atomic::{
         AtomicU8,
         Ordering,
      },
      mpsc,
   },
   time::{
      Duration,
      Instant,
   },
};

use phoenix_hook::image::Image;
use phoenix_runtime::{
   arguments::{
      self,
      Argument,
      Attachment,
      Choice,
      Input,
      Parameter,
      ParameterKind,
      Value,
   },
   wasm::commands::Suggestion,
};
use phoenix_sigs::locate::commands::{
   BuiltinChoices,
   BuiltinCode,
   BuiltinLookup,
   BuiltinRun,
   BuiltinSections,
   BuiltinTable,
   CHOICE_INTEGER,
   Callee,
   Clear,
   OptionLayout,
   TYPED_FIELDS,
   entry,
   option,
};

use crate::{
   commands::{
      self,
      Entry,
   },
   js::commands::{
      self as js,
      Outcome,
   },
   os::{
      DesktopOs,
      Os,
   },
};

/// An argument whose high bits are unspecified, like a `bool`.
type Word = MaybeUninit<usize>;
const WORD: usize = size_of::<usize>();
type CollectFn = unsafe extern "C" fn(*mut u8, *mut usize) -> *mut u8;
type ConvertFn = unsafe extern "C" fn(*mut u8, Word, *const u8, Word, Word) -> *mut u8;
type LookupFn = unsafe extern "C" fn(*mut u8, Word, Word, *const u8, usize, Word, Word) -> *mut u8;
type SubmitFn = unsafe extern "C" fn(*mut u8, Word, u64, *const u8, usize, Word) -> *mut u8;
type ExecuteFn =
   unsafe extern "C" fn(*mut u8, Word, Word, *const u8, usize, Word, *mut u8) -> *mut u8;
type RunnerFn = unsafe extern "C" fn(Word, Word, *const u8, usize, Word, Word) -> Word;
type ClearFn = unsafe extern "C" fn(Word, Word, Word) -> Word;
type HandlersFn = unsafe extern "C" fn(*mut usize, usize) -> *mut usize;
/// Rust's ABI, a `&str` or `Rc<[T]>` back in two registers.
type NameFn = unsafe fn(*const u8) -> Pair;
type TypedFn = unsafe fn(*mut u8) -> Pair;
type TypedFieldsFn = unsafe fn(Word, Word, Word, Word, Word, Word, Word, Word, Word) -> Pair;
type ListFn = unsafe extern "C" fn(*mut u8, Word, Word, Word, Word, Word, Word) -> *mut u8;
type UsedFn = unsafe extern "C" fn(Word, Word, *const u8, *const u8, usize, Word);
type PushFn = unsafe extern "C" fn(*mut u8, *const u8) -> Word;

#[repr(C)]
#[derive(Clone, Copy)]
struct Pair {
   ptr: *const u8,
   len: usize,
}

/// An `Rc`'s strong and weak counts.
const RC_COUNTS: usize = 2 * WORD;
/// An intl key that doesn't exist, so Discord shows the description itself.
const KEY: &str = "SUNBIRD_PLUGIN_COMMAND";
const SECTION: &str = "Kittycord";
/// No app has it, and the list looks nothing up by it.
const SECTION_APP: usize = 1;
/// Built-in ids are `-{kind}`, which this never parses as.
const ID: &str = "-sunbird-";
/// How long Discord's UI thread waits for a plugin; a slower one sends late.
const RUN_WAIT: Duration = Duration::from_millis(250);
/// Executor tags: send the `String` after it, a picker already open (which
/// leaves the draft alone), and an error.
const SEND: usize = 0;
const OPENED: usize = 0xA;
const FAILED: usize = usize::MAX;
/// An action's tag, `String` and flag word.
const ACTION_WORDS: usize = 5;
/// The parsed options' value tags, past a `String`'s capacity.
const INTEGER: usize = 1 << 63;
const NUMBER: usize = INTEGER + 1;
const BOOLEAN: usize = INTEGER + 2;
const USER: usize = INTEGER + 3;
const CHANNEL: usize = INTEGER + 4;
const ROLE: usize = INTEGER + 5;
const MENTIONABLE: usize = INTEGER + 6;
const MAX_TEXT: usize = 4000;
/// A parsed option: a name `String`, then its value.
const OPTION_SIZE: usize = 0x30;
const OPTION_VALUE: usize = 0x18;
/// An absent optional field's first word.
const NONE: usize = usize::MAX;
const MAX_CHOICES: usize = 25;
const MAX_OPTIONS: usize = 25;
/// Run-time checks of located layouts on Discord's own values.
const UNSURE: u8 = 0;
const FITS: u8 = 1;
const BROKEN: u8 = 2;
/// Converted options with choices, seen on Discord's own.
static CHOICES_FIT: AtomicU8 = AtomicU8::new(UNSURE);
/// Listed commands' ids, checked on the first listing before any write.
static IDS_FIT: AtomicU8 = AtomicU8::new(UNSURE);

static COLLECT: OnceLock<CollectFn> = OnceLock::new();
static MATCHER: OnceLock<LookupFn> = OnceLock::new();
static BY_ID: OnceLock<LookupFn> = OnceLock::new();
static SUBMIT: OnceLock<SubmitFn> = OnceLock::new();
static EXECUTE: OnceLock<ExecuteFn> = OnceLock::new();
static RUNNER: OnceLock<RunnerFn> = OnceLock::new();
static NAME: OnceLock<NameFn> = OnceLock::new();
static TYPED: OnceLock<TypedFn> = OnceLock::new();
static TYPED_UNPACKED: OnceLock<TypedFieldsFn> = OnceLock::new();
static BROWSE: OnceLock<ListFn> = OnceLock::new();
static USED: OnceLock<UsedFn> = OnceLock::new();
/// One per chained slice of options on builds that keep a copy each.
static PUSH: [OnceLock<PushFn>; 2] = [OnceLock::new(), OnceLock::new()];
/// Set once every hook is in.
static STATE: OnceLock<State> = OnceLock::new();

thread_local! {
   /// The message box's last submit's channel, on its UI thread.
   static SUBMITTED: Cell<u64> = const { Cell::new(0) };
   /// A plugin command sent nothing, so the runner clears the draft.
   static CLEAR: Cell<bool> = const { Cell::new(false) };
   static SUBMITS: Cell<u64> = const { Cell::new(0) };
   static RAN: RefCell<Option<Ran>> = const { RefCell::new(None) };
}

/// Phoenix resolves a submitted draft up to three times (compose, analytics,
/// runner), each reaching the executor, so the first runs and the rest replay.
struct Ran {
   submit: u64,
   name:   String,
   at:     Instant,
   done:   Done,
}

#[derive(Clone)]
enum Done {
   Ran(Option<String>),
   /// Its values don't fit, which a toast said; the draft stays.
   Refused,
}

const REPLAY_FOR: Duration = Duration::from_secs(2);

struct State {
   table:    BuiltinTable,
   code:     BuiltinCode,
   choices:  Option<BuiltinChoices>,
   layout:   Option<OptionLayout>,
   sections: Option<BuiltinSections>,
   convert:  ConvertFn,
   clear:    DraftClear,
   ok_tag:   Option<usize>,
   /// `/shrug`'s id, which every plugin command's entry starts out with.
   shrug:    String,
}

/// Discord's draft clear, called directly or, where the runner inlines it,
/// through the composer's handler that [`Clear::Lookup`] reads.
#[derive(Clone, Copy)]
enum DraftClear {
   Call(ClearFn),
   Lookup {
      handlers:   HandlersFn,
      handler_at: usize,
   },
}

impl DraftClear {
   fn new(clear: Clear) -> Result<Self, &'static str> {
      Ok(match clear {
         // SAFETY: the located clear, called as the runner calls it.
         Clear::Call(clear) => Self::Call(unsafe { std::mem::transmute::<usize, ClearFn>(clear) }),
         Clear::Lookup { lookup, handler_at } => {
            let lookup = if lookup.slot_x8 {
               crate::sret_wrap(lookup.func)?
            } else {
               lookup.func
            };
            Self::Lookup {
               // SAFETY: the located lookup, spelled with its slot first.
               handlers: unsafe { std::mem::transmute::<usize, HandlersFn>(lookup) },
               handler_at,
            }
         },
      })
   }

   /// # Safety
   ///
   /// The message box, draft and context the runner was handed.
   unsafe fn call(self, ui: Word, draft: Word, cx: Word) {
      match self {
         // SAFETY: as the runner calls it, per the caller.
         Self::Call(clear) => {
            unsafe { clear(ui, draft, cx) };
         },
         Self::Lookup {
            handlers,
            handler_at,
         } => {
            // Discord's inlined clear gives the lookup a 0x68-byte slot.
            let mut out = [0_usize; 32];
            // SAFETY: `cx` points at the composer's handle, read and passed
            // to the lookup as the inlined clear does.
            unsafe { handlers(out.as_mut_ptr(), *(cx.assume_init() as *const usize)) };
            if out[0] == 0 {
               return;
            }
            // SAFETY: the handler the composer keeps, called as the runner
            // calls it.
            let handler = unsafe { std::mem::transmute::<usize, ClearFn>(out[handler_at / WORD]) };
            // SAFETY: as above.
            unsafe { handler(ui, draft, cx) };
         },
      }
   }
}

/// The table copy the listing collects from. Copies are leaked and never
/// freed: a listing or command Discord made may still point into an old one.
static CURRENT: Mutex<Option<(u64, &'static Generation)>> = Mutex::new(None);
/// Copies by what they list, so an unchanged reload reuses one.
static BUILT: Mutex<Vec<&'static Generation>> = Mutex::new(Vec::new());
const MOST_BUILT: usize = 64;

struct Generation {
   start:    usize,
   end:      usize,
   /// Each command with its entry's address.
   commands: Vec<(usize, Entry)>,
   /// Each command's options, in the order of `commands`.
   options:  Vec<usize>,
}

/// Suggestions by command and parameter, with the text they were asked about.
static SUGGESTED: Mutex<Option<Suggested>> = Mutex::new(None);
/// Each listed suggestion's value by command, option and label.
static OFFERED: Mutex<Option<Offered>> = Mutex::new(None);
type Offered = HashMap<(String, String, String), String>;
const MOST_OFFERED: usize = 4096;
type Suggested = HashMap<(String, String), (String, Vec<Suggestion>)>;

pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   let located = crate::located::BUILTIN_TABLE.get(ix).and_then(|table| {
      Ok((
         table,
         crate::located::BUILTIN_CODE.get(ix)?,
         crate::located::SUBMIT.get(ix)?,
         crate::located::BUILTIN_RUN.get(ix)?,
         crate::located::BUILTIN_LOOKUP.get(ix)?,
         // Without it Discord's analytics would report plugin commands.
         crate::located::BUILTIN_ANALYTICS.get(ix)?,
      ))
   });
   let off = |why: &dyn std::fmt::Display| {
      log::warn!("built-in commands: {why}, so plugin commands are not listed");
   };
   let (table, code, submit, run, lookup, analytics) = match located {
      Ok(located) => located,
      Err(err) => return off(&err),
   };
   let choices = crate::located::BUILTIN_CHOICES
      .get(ix)
      .inspect_err(|err| log::warn!("built-in commands: {err}, so they list no suggestions"))
      .ok();
   let layout = crate::located::BUILTIN_OPTIONS
      .get(ix)
      .inspect_err(|err| {
         log::warn!("built-in commands: {err}, so their options take no bounds or channel types");
      })
      .ok();
   let sections = crate::located::BUILTIN_SECTIONS
      .get(ix)
      .inspect_err(|err| log::warn!("built-in commands: {err}, so they list as Built-In"))
      .ok();
   let convert = if code.convert.slot_x8 {
      crate::sret_wrap(code.convert.func)
   } else {
      Ok(code.convert.func)
   };
   let convert = match convert {
      Ok(convert) => convert,
      Err(err) => return off(&err),
   };
   let clear = match DraftClear::new(run.clear) {
      Ok(clear) => clear,
      Err(err) => return off(&err),
   };
   if let Err(why) = fits(&table, &code, &run, layout.as_ref(), choices.as_ref()) {
      return off(&why);
   }
   let ok_tag = match run.ok_tag.map(usize::try_from).transpose() {
      Ok(ok_tag) => ok_tag,
      Err(err) => return off(&err),
   };
   // SAFETY: `/shrug`'s entry, whose kind byte the locator read.
   let kind =
      unsafe { *((table.shrug + table.key_at + entry::FLAGS * WORD + entry::KIND) as *const u8) };
   // SAFETY: runs from `prepare` before Discord's threads.
   if !unsafe { hook_runs(image, &code, submit, &run, lookup, analytics) } {
      return off(&"a hook failed");
   }
   // SAFETY: as above.
   let (choices, sections) = unsafe { hook_lists(image, choices, sections) };
   log::info!(
      "built-in commands: listed from {:#x}, run at {:#x}, {} suggestions, {} section",
      code.collect.func,
      run.execute.func,
      if choices.is_some() { "with" } else { "without" },
      sections.map_or("in Discord's", |_| "in their own"),
   );
   let _ = STATE.set(State {
      table,
      code,
      clear,
      choices,
      layout,
      sections,
      // SAFETY: the located convert, which `ConvertFn` spells with its slot
      // first.
      convert: unsafe { std::mem::transmute::<usize, ConvertFn>(convert) },
      ok_tag,
      shrug: format!("-{kind}"),
   });
}

/// Why the located layouts don't hold together: every field written or read
/// must sit inside what holds it, so a wrong match never writes past a value.
fn fits(
   table: &BuiltinTable,
   code: &BuiltinCode,
   run: &BuiltinRun,
   layout: Option<&OptionLayout>,
   choices: Option<&BuiltinChoices>,
) -> Result<(), String> {
   if code.command_size < code.id_at + 3 * WORD || !code.command_size.is_multiple_of(WORD) {
      return Err(format!(
         "a command of {:#x} bytes can't hold its id at {:#x}",
         code.command_size, code.id_at
      ));
   }
   if table.stride < table.key_at + (entry::FLAGS + 1) * WORD
      || table.stride < table.name_at + 2 * WORD
   {
      return Err(format!(
         "a {:#x}-byte built-in can't hold its fields",
         table.stride
      ));
   }
   let action = usize::from(run.ok_tag.is_some()) * WORD;
   if run.result_size < action + ACTION_WORDS * WORD {
      return Err(format!(
         "a {:#x}-byte result can't hold an action at {action:#x}",
         run.result_size
      ));
   }
   if let Some(choices) = choices
      && (choices.choices_at + 3 * WORD > choices.option_size
         || choices.choice_value_at + 3 * WORD > choices.choice_size
         || choices.choice_size < 7 * WORD)
   {
      return Err(format!(
         "converted options don't hold their choices: {choices:x?}"
      ));
   }
   if let (Some(layout), Some(choices)) = (layout, choices) {
      let bounds = [
         (&layout.min_value, 8),
         (&layout.max_value, 8),
         (&layout.min_length, 4),
         (&layout.max_length, 4),
      ];
      let inside = bounds.iter().all(|(bound, size)| {
         bound.tag_at + usize::from(bound.tag_size) <= choices.option_size
            && bound.value_at + size <= choices.option_size
      }) && layout.channel_types_at + 3 * WORD <= choices.option_size;
      if !inside {
         return Err(format!(
            "converted options of {:#x} bytes don't hold {layout:x?}",
            choices.option_size
         ));
      }
   }
   Ok(())
}

/// The `N` words at `addr`, `None` where it isn't mapped.
fn peek<const N: usize>(addr: usize) -> Option<[usize; N]> {
   let bytes = Os::read_memory(addr, N * WORD)?;
   let mut words = [0; N];
   for (word, chunk) in words.iter_mut().zip(bytes.as_chunks::<WORD>().0) {
      *word = usize::from_ne_bytes(*chunk);
   }
   (bytes.len() == N * WORD).then_some(words)
}

/// The `String` (or `Vec`) at `addr` as `(cap, ptr, len)`, when it reads as
/// one.
fn peek_string(addr: usize) -> Option<[usize; 3]> {
   let [cap, ptr, len] = peek::<3>(addr)?;
   (len <= cap && isize::try_from(cap).is_ok() && (cap == 0 || ptr != 0)).then_some([cap, ptr, len])
}

fn peek_text(addr: usize, most: usize) -> Option<String> {
   let [_, ptr, len] = peek_string(addr)?;
   if len == 0 {
      return Some(String::new());
   }
   if len > most {
      return None;
   }
   String::from_utf8(Os::read_memory(ptr, len)?).ok()
}

/// Hooks `$callee` with the detour `$detour`, keeping the original in `$orig`.
macro_rules! hook {
   ($image:expr, $callee:expr => $detour:path, $orig:expr) => {
      hook(
         $image,
         $callee,
         $detour as *const () as usize,
         $orig,
         stringify!($detour),
      )
   };
}

/// Hooks the option pushes and the `/` list's builders, leaving out what
/// failed to hook.
///
/// # Safety
///
/// As for [`hook_runs`].
unsafe fn hook_lists(
   image: &Image<'static>,
   choices: Option<BuiltinChoices>,
   sections: Option<BuiltinSections>,
) -> (Option<BuiltinChoices>, Option<BuiltinSections>) {
   // SAFETY: forwarded from the caller.
   let choices = choices.filter(|choices| unsafe {
      match choices.push[..] {
         [one] => hook!(image, one => push::<0>, &PUSH[0]),
         [one, two] => {
            hook!(image, one => push::<0>, &PUSH[0]) && hook!(image, two => push::<1>, &PUSH[1])
         },
         _ => false,
      }
   });
   // SAFETY: forwarded from the caller.
   let sections = sections.filter(|sections| unsafe {
      hook!(image, sections.browse => browse, &BROWSE)
         && match sections.typed_args {
            1 => hook!(image, callee(sections.typed) => typed, &TYPED),
            TYPED_FIELDS => {
               hook!(image, callee(sections.typed) => typed_fields, &TYPED_UNPACKED)
            },
            _ => false,
         }
   });
   (choices, sections)
}

/// Hooks what lists, finds, runs and records built-ins, reporting whether
/// every hook took.
///
/// # Safety
///
/// Runs before Discord's threads, and each detour has its target's ABI with
/// the return slot first.
unsafe fn hook_runs(
   image: &Image<'static>,
   code: &BuiltinCode,
   submit: Callee,
   run: &BuiltinRun,
   lookup: BuiltinLookup,
   analytics: Callee,
) -> bool {
   // SAFETY: forwarded from the caller.
   let hooked = unsafe {
      [
         hook!(image, code.collect => collect, &COLLECT),
         hook!(image, code.matcher => matcher, &MATCHER),
         hook!(image, code.by_id => by_id, &BY_ID),
         hook!(image, submit => submit_detour, &SUBMIT),
         hook!(image, run.execute => execute, &EXECUTE),
         hook!(image, run.runner => runner, &RUNNER),
         hook!(image, callee(lookup.name) => name, &NAME),
         hook!(image, analytics => used, &USED),
      ]
   };
   !hooked.contains(&false)
}

/// # Safety
///
/// As for [`crate::hook_sret`], with `F` the detour's type.
unsafe fn hook<F: Copy>(
   image: &Image<'static>,
   callee: Callee,
   detour: usize,
   orig: &OnceLock<F>,
   what: &str,
) -> bool {
   let what = format!("built-in commands: {what} hook failed");
   let hooked = if callee.slot_x8 {
      // SAFETY: forwarded from the caller.
      unsafe { crate::hook_sret::<F>(image, callee.func, detour, &what) }
   } else {
      // SAFETY: forwarded from the caller.
      unsafe { crate::hook::<F>(image, callee.func, detour, &what) }
   };
   hooked.is_some_and(|hooked| orig.set(hooked).is_ok())
}

/// The original a detour forwards to.
fn orig<F: Copy>(hooked: &OnceLock<F>) -> F {
   *hooked.get().expect("a detour only runs once hooked")
}

/// A function entered with its arguments as they are, no return slot.
const fn callee(func: usize) -> Callee {
   Callee {
      func,
      slot_x8: false,
   }
}

/// Whether plugin commands are listed as built-ins.
fn active() -> bool {
   STATE.get().is_some()
      && IDS_FIT.load(Ordering::Acquire) != BROKEN
      && matches!(crate::discord::host_allocator(), (Some(_), Some(_)))
}

/// Whether the composer can match `entry`'s name, and no built-in has it.
fn lists(entry: &Entry) -> bool {
   let named = entry.name.split(' ').all(|word| {
      !word.is_empty()
         && word.len() <= 32
         && word.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_'
         })
   });
   let first = entry.name.split(' ').next().unwrap_or_default();
   named
      && STATE
         .get()
         .is_some_and(|state| !state.table.names.iter().any(|name| name == first))
}

/// `entry`, or one command per subcommand leaf, its path after its name.
fn flattened(entry: Entry) -> Vec<Entry> {
   if entry.subcommands.is_empty() {
      return vec![entry];
   }
   arguments::leaves(&entry.subcommands)
      .into_iter()
      .map(|leaf| {
         Entry {
            name:        format!("{} {}", entry.name, leaf.path.join(" ")),
            description: leaf.description,
            plugin:      entry.plugin.clone(),
            parameters:  leaf.parameters,
            subcommands: Vec::new(),
         }
      })
      .collect()
}

/// All but files, which built-ins refuse and which are picked once it runs.
fn listed(parameters: &[Parameter]) -> impl Iterator<Item = &Parameter> {
   parameters
      .iter()
      .filter(|parameter| parameter.kind != ParameterKind::Attachment)
}

/// The table copy for the plugins' commands as they are now.
fn current() -> Option<&'static Generation> {
   let state = STATE.get()?;
   if !active() {
      return None;
   }
   let version = commands::generation();
   let mut current = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
   if let Some((seen, built)) = *current
      && seen == version
   {
      return Some(built);
   }
   let entries = commands::entries()
      .into_iter()
      .flat_map(flattened)
      .filter(lists)
      .collect::<Vec<_>>();
   let mut kept = BUILT.lock().unwrap_or_else(PoisonError::into_inner);
   let found = kept.iter().copied().find(|built| {
      built.commands.len() == entries.len()
         && built
            .commands
            .iter()
            .zip(&entries)
            .all(|((_, was), now)| was == now)
   });
   let built = found.unwrap_or_else(|| {
      let built: &'static Generation = Box::leak(Box::new(build(&state.table, entries)));
      if kept.len() < MOST_BUILT {
         kept.push(built);
      }
      built
   });
   drop(kept);
   for (_, command) in &built.commands {
      for parameter in command
         .parameters
         .iter()
         .filter(|parameter| parameter.suggested)
      {
         refresh(&command.name, &parameter.name, String::new());
      }
   }
   *current = Some((version, built));
   drop(current);
   Some(built)
}

/// Discord's entries, then a copy of `/shrug`'s per plugin command.
fn build(table: &BuiltinTable, entries: Vec<Entry>) -> Generation {
   let size = table.count * table.stride;
   // SAFETY: the located table, `count` entries of `stride` bytes in the
   // image's read-only data, and `/shrug`'s entry within it.
   let (discord, shrug) = unsafe {
      (
         std::slice::from_raw_parts(table.table as *const u8, size),
         std::slice::from_raw_parts(table.shrug as *const u8, table.stride),
      )
   };
   // Entries hold words, so the copy keeps their alignment.
   let words = (size + entries.len() * table.stride).div_ceil(WORD);
   let copy: &'static mut [usize] = Vec::leak(vec![0; words]);
   // SAFETY: `copy` spans `words` words, at least the bytes written below.
   let bytes =
      unsafe { std::slice::from_raw_parts_mut(copy.as_mut_ptr().cast::<u8>(), words * WORD) };
   bytes[..size].copy_from_slice(discord);
   let mut commands = Vec::with_capacity(entries.len());
   let mut lists = Vec::with_capacity(entries.len());
   for (at, command) in entries.into_iter().enumerate() {
      let start = size + at * table.stride;
      let slot = &mut bytes[start..start + table.stride];
      slot.copy_from_slice(shrug);
      let description = if command.description.is_empty() {
         &command.plugin
      } else {
         &command.description
      };
      let options = options(&command.parameters);
      put_str(slot, table.name_at, leak_str(&command.name));
      put_str(slot, table.key_at, KEY);
      put_str(
         slot,
         table.key_at + entry::DESCRIPTION * WORD,
         leak_str(description),
      );
      put_words(slot, table.key_at + entry::OPTIONS * WORD, [
         options,
         listed(&command.parameters).count(),
      ]);
      lists.push(options);
      commands.push((slot.as_ptr() as usize, command));
   }
   let start = bytes.as_ptr() as usize;
   Generation {
      start,
      end: start + size + commands.len() * table.stride,
      commands,
      options: lists,
   }
}

/// `parameters` as leaked built-in options.
fn options(parameters: &[Parameter]) -> usize {
   let parameters = listed(parameters).collect::<Vec<_>>();
   if parameters.is_empty() {
      // An empty slice's pointer is its alignment, as Discord's own are.
      return align_of::<usize>();
   }
   let words = (parameters.len() * option::SIZE).div_ceil(WORD);
   let list: &'static mut [usize] = Vec::leak(vec![0; words]);
   // SAFETY: `list` spans the bytes of `parameters.len()` options.
   let bytes = unsafe {
      std::slice::from_raw_parts_mut(
         list.as_mut_ptr().cast::<u8>(),
         parameters.len() * option::SIZE,
      )
   };
   for (slot, parameter) in bytes
      .as_chunks_mut::<{ option::SIZE }>()
      .0
      .iter_mut()
      .zip(parameters)
   {
      put_str(slot, option::NAME, leak_str(&parameter.name));
      put_str(slot, option::KEY, KEY);
      put_str(slot, option::DESCRIPTION, leak_str(&parameter.description));
      slot[option::REQUIRED] = u8::from(parameter.required);
      slot[option::NAMED] = 1;
      slot[option::TYPE..option::TYPE + 4]
         .copy_from_slice(&u32::from(parameter.kind.discord_type()).to_ne_bytes());
   }
   bytes.as_ptr() as usize
}

fn leak_str(text: &str) -> &'static str {
   Box::leak(text.to_owned().into_boxed_str())
}

fn put_str(slot: &mut [u8], at: usize, text: &'static str) {
   put_words(slot, at, [text.as_ptr() as usize, text.len()]);
}

fn put_words<const N: usize>(slot: &mut [u8], at: usize, words: [usize; N]) {
   for (word, value) in slot[at..at + N * WORD]
      .as_chunks_mut::<WORD>()
      .0
      .iter_mut()
      .zip(words)
   {
      *word = value.to_ne_bytes();
   }
}

/// # Safety
///
/// `base + at` points at a readable word.
const unsafe fn read_word(base: *const u8, at: usize) -> usize {
   // SAFETY: forwarded from the caller, and a byte array has no alignment.
   usize::from_ne_bytes(unsafe { base.add(at).cast::<[u8; WORD]>().read() })
}

/// # Safety
///
/// `base + at` points at a writable word.
const unsafe fn write_word(base: *mut u8, at: usize, value: usize) {
   // SAFETY: forwarded from the caller, and a byte array has no alignment.
   unsafe { base.add(at).cast::<[u8; WORD]>().write(value.to_ne_bytes()) }
}

/// `text` as a `String` on Discord's heap, as `(cap, ptr, len)`.
fn host_string(text: &str) -> Option<[usize; 3]> {
   let (Some(alloc), _) = crate::discord::host_allocator() else {
      return None;
   };
   if text.is_empty() {
      return Some([0, 1, 0]);
   }
   // SAFETY: Discord's `__rust_alloc`, which returns null when it fails.
   let fresh = unsafe { alloc(text.len(), 1) };
   if fresh.is_null() {
      return None;
   }
   // SAFETY: `fresh` holds `text.len()` bytes.
   unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), fresh, text.len()) };
   Some([text.len(), fresh as usize, text.len()])
}

/// Replaces the `String` at `at` with `text`, freeing the old one.
///
/// # Safety
///
/// `at` is a live `String` of Discord's.
unsafe fn replace_string(at: *mut u8, text: &str) -> bool {
   let (_, Some(dealloc)) = crate::discord::host_allocator() else {
      return false;
   };
   let Some([cap, ptr, len]) = host_string(text) else {
      return false;
   };
   // SAFETY: the caller's `String`, freed by Discord's allocator before it is
   // replaced.
   unsafe {
      let (old_cap, old) = (read_word(at, 0), read_word(at, WORD));
      if old_cap != 0 && isize::try_from(old_cap).is_ok() {
         dealloc(old as *mut u8, old_cap, 1);
      }
      write_word(at, 0, cap);
      write_word(at, WORD, ptr);
      write_word(at, 2 * WORD, len);
   }
   true
}

/// Points every listing at the current copy, then gives the plugin commands,
/// which come out with `/shrug`'s id, their own.
unsafe extern "C" fn collect(out: *mut u8, iter: *mut usize) -> *mut u8 {
   let orig = orig(&COLLECT);
   let copy = STATE.get().and_then(|state| {
      let copy = std::panic::catch_unwind(current).ok().flatten()?;
      let table = &state.table;
      let end = table.table + table.count * table.stride;
      // SAFETY: `iter` is the listing's slice iterator, whose first two words
      // are its start and end.
      unsafe {
         if *iter != table.table || *iter.add(1) != end {
            return None;
         }
         *iter = copy.start;
         *iter.add(1) = copy.end;
      }
      Some((state, copy))
   });
   // SAFETY: forwards the listing's arguments.
   let listed = unsafe { orig(out, iter) };
   if let Some((state, copy)) = copy {
      // SAFETY: `out` is the `Vec` of commands the listing just collected,
      // whose ids' layout is checked before any is written.
      let named = std::panic::catch_unwind(|| {
         ids_fit(state, out) && unsafe { name_listed(state, copy, out) }
      });
      if !matches!(named, Ok(true)) {
         log::warn!("built-in commands: the plugin commands' ids are not set");
      }
   }
   listed
}

/// Whether the commands listed in `vec` read as built-ins' `-{kind}` ids,
/// checked on the first listing and turning plugin commands off for good when
/// not.
fn ids_fit(state: &State, vec: *const u8) -> bool {
   if IDS_FIT.load(Ordering::Acquire) != UNSURE {
      return IDS_FIT.load(Ordering::Acquire) == FITS;
   }
   let size = state.code.command_size;
   let Some([cap, items, len]) = peek::<3>(vec as usize) else {
      return false;
   };
   if len == 0 && cap == 0 {
      return false;
   }
   let fits = (1..=cap.min(256)).contains(&len)
      && (0..len).all(|at| {
         peek_text(items + at * size + state.code.id_at, 32).is_some_and(|id| {
            id.strip_prefix('-')
               .is_some_and(|kind| !kind.is_empty() && kind.bytes().all(|b| b.is_ascii_digit()))
         })
      });
   if fits {
      let _ = IDS_FIT.compare_exchange(UNSURE, FITS, Ordering::AcqRel, Ordering::Acquire);
   } else {
      IDS_FIT.store(BROKEN, Ordering::Release);
      log::warn!(
         "built-in commands: listed commands hold no id where expected, so plugin commands are \
          not listed"
      );
   }
   fits
}

/// Gives the plugin commands listed in `vec`, after `/shrug`, their own ids.
///
/// # Safety
///
/// `vec` is a live `Vec` of commands from Discord's allocator.
unsafe fn name_listed(state: &State, copy: &Generation, vec: *mut u8) -> bool {
   let size = state.code.command_size;
   // SAFETY: a `Vec`'s capacity, pointer and length.
   let (items, len) = unsafe { (read_word(vec, WORD) as *mut u8, read_word(vec, 2 * WORD)) };
   let shrugs = (0..len)
      // SAFETY: `len` commands of `size` bytes at `items`.
      .map(|at| unsafe { items.add(at * size) })
      // SAFETY: each is a command, holding its id.
      .filter(|&command| unsafe { id_of(state, command) } == Some(state.shrug.as_str()))
      .collect::<Vec<_>>();
   match shrugs.split_first() {
      None => true,
      Some((_, ours)) if ours.len() == copy.commands.len() => {
         ours
            .iter()
            .zip(&copy.commands)
            .all(|(&command, (_, entry))| {
               // SAFETY: a command the listing made of `entry`.
               unsafe { made(state, command, entry) }
            })
      },
      Some(_) => false,
   }
}

/// # Safety
///
/// `command` is a live command.
unsafe fn id_of<'a>(state: &State, command: *const u8) -> Option<&'a str> {
   // SAFETY: the command's id, a `String`.
   unsafe {
      let id = command.add(state.code.id_at);
      text_at(read_word(id, WORD) as *const u8, read_word(id, 2 * WORD))
   }
}

/// Gives a command Discord made of `entry` its own id.
///
/// # Safety
///
/// `command` is a live command whose id `String` Discord allocated.
unsafe fn made(state: &State, command: *mut u8, entry: &Entry) -> bool {
   // SAFETY: forwarded from the caller.
   unsafe {
      replace_string(
         command.add(state.code.id_at),
         &format!("{ID}{}", entry.name),
      )
   }
}

/// Converts one option through Discord's push, then gives ours their bounds
/// and choices; Discord's own with choices check the layout.
///
/// # Safety
///
/// `acc` and `option` are a push's.
unsafe fn pushed(orig: PushFn, acc: *mut u8, option: *const u8) -> Word {
   // SAFETY: forwards the push's arguments.
   let ret = unsafe { orig(acc, option) };
   let _ = std::panic::catch_unwind(|| {
      let state = STATE.get()?;
      let choices = state.choices.as_ref()?;
      let converted = converted(choices, acc as usize)?;
      let ours = ours(option as usize);
      if ours.is_none() {
         // SAFETY: a static built-in option of Discord's, whose choice set
         // byte says whether Discord gave it choices.
         if unsafe { *option.add(option::CHOICES) } != 0 {
            let fits = has_choices(choices, converted);
            if fits {
               let _ =
                  CHOICES_FIT.compare_exchange(UNSURE, FITS, Ordering::AcqRel, Ordering::Acquire);
            } else {
               CHOICES_FIT.store(BROKEN, Ordering::Release);
            }
         }
         return None;
      }
      let (command, parameter) = ours?;
      // An empty `Vec` where choices go vouches for the layout until one of
      // Discord's own is seen (none is in a DM).
      let fits = CHOICES_FIT.load(Ordering::Acquire) != BROKEN && no_choices(choices, converted);
      if !fits {
         return None;
      }
      let converted = converted as *mut u8;
      // SAFETY: an option of ours Discord just converted, laid out as located.
      unsafe { constrain(state, converted, &parameter) };
      // SAFETY: as above.
      unsafe { fill_choices(state, converted, &offers(&command, &parameter)) };
      Some(())
   });
   ret
}

/// The option the push just converted, the last of its accumulator's `Vec`,
/// read checked.
fn converted(choices: &BuiltinChoices, acc: usize) -> Option<usize> {
   let acc = if choices.acc_behind {
      peek::<1>(acc)?[0]
   } else {
      acc
   };
   let [ptr] = peek::<1>(acc.checked_add(choices.options_ptr_at)?)?;
   let [len] = peek::<1>(acc.checked_add(choices.options_len_at)?)?;
   if ptr == 0 || !ptr.is_multiple_of(WORD) || !(1..=MAX_OPTIONS).contains(&len) {
      return None;
   }
   let converted = ptr.checked_add((len - 1).checked_mul(choices.option_size)?)?;
   Os::read_memory(converted, choices.option_size)?;
   Some(converted)
}

/// Whether Discord's `option` holds choices where located, the first an
/// integer as Discord's own are.
fn has_choices(choices: &BuiltinChoices, option: usize) -> bool {
   let Some([_, ptr, len]) = peek::<3>(option + choices.choices_at) else {
      return false;
   };
   ptr != 0
      && (1..=MAX_CHOICES).contains(&len)
      && peek::<1>(ptr + choices.choice_value_at).is_some_and(|[tag]| tag as u64 == CHOICE_INTEGER)
}

/// Whether `option` holds an empty `Vec` of word-aligned choices where located.
fn no_choices(choices: &BuiltinChoices, option: usize) -> bool {
   peek::<3>(option + choices.choices_at) == Some([0, WORD, 0])
}

/// Writes `parameter`'s bounds and channel types, which Discord's push leaves
/// out.
///
/// # Safety
///
/// `option` is a converted option of ours, which Discord allocated.
unsafe fn constrain(state: &State, option: *mut u8, parameter: &Parameter) {
   let Some(layout) = state.layout.as_ref() else {
      return;
   };
   let bounds = [
      (&layout.min_value, parameter.min_value.map(f64::to_bits), 8),
      (&layout.max_value, parameter.max_value.map(f64::to_bits), 8),
      (&layout.min_length, parameter.min_length.map(u64::from), 4),
      (&layout.max_length, parameter.max_length.map(u64::from), 4),
   ];
   // SAFETY: fields within the converted option, as the layout locates them.
   unsafe {
      for (bound, value, size) in bounds {
         let Some(value) = value else {
            continue;
         };
         let tag = 1_u64.to_ne_bytes();
         let tag_size = usize::from(bound.tag_size).min(tag.len());
         // Anything but `None` means the field is not where located.
         let held = std::slice::from_raw_parts(option.add(bound.tag_at), tag_size);
         if held.iter().any(|&byte| byte != 0) {
            continue;
         }
         std::ptr::copy_nonoverlapping(tag.as_ptr(), option.add(bound.tag_at), tag_size);
         std::ptr::copy_nonoverlapping(
            value.to_ne_bytes().as_ptr(),
            option.add(bound.value_at),
            size,
         );
      }
      if !parameter.channel_types.is_empty() {
         put_channel_types(
            option.add(layout.channel_types_at),
            &parameter.channel_types,
         );
      }
   }
}

/// # Safety
///
/// `list` is an empty `Vec<u16>` of Discord's.
unsafe fn put_channel_types(list: *mut u8, types: &[u16]) {
   let (Some(alloc), _) = crate::discord::host_allocator() else {
      return;
   };
   // SAFETY: the `Vec`'s words, replaced only while it holds nothing, with a
   // buffer from Discord's allocator it frees as its own.
   unsafe {
      if [0, WORD, 2 * WORD].map(|at| read_word(list, at)) != [0, align_of::<u16>(), 0] {
         return;
      }
      let fresh = alloc(size_of_val(types), align_of::<u16>());
      if fresh.is_null() {
         return;
      }
      std::ptr::copy_nonoverlapping(types.as_ptr().cast::<u8>(), fresh, size_of_val(types));
      write_word(list, 0, types.len());
      write_word(list, WORD, fresh as usize);
      write_word(list, 2 * WORD, types.len());
   }
}

/// The choices `parameter` lists: its own, or what its plugin last suggested,
/// noted so the label Discord parses back maps to its value.
fn offers(command: &str, parameter: &Parameter) -> Vec<Choice> {
   if !parameter.suggested {
      return parameter.choices.clone();
   }
   let key = (command.to_owned(), parameter.name.clone());
   let Some(values) = SUGGESTED
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .as_ref()
      .and_then(|suggested| suggested.get(&key))
      .map(|(_, values)| values.clone())
   else {
      return Vec::new();
   };
   let mut guard = OFFERED.lock().unwrap_or_else(PoisonError::into_inner);
   let offered = guard.get_or_insert_with(HashMap::new);
   if offered.len() > MOST_OFFERED {
      offered.clear();
   }
   offered.extend(values.iter().map(|value| {
      (
         (key.0.clone(), key.1.clone(), value.label.clone()),
         value.value.clone(),
      )
   }));
   drop(guard);
   values
      .into_iter()
      .map(|value| {
         Choice {
            name:  value.label,
            value: Value::Text(value.value),
         }
      })
      .collect()
}

/// A choice value's words: a `String`, or a niche tag and the number.
fn choice_value(state: &State, value: &Value) -> Option<[usize; 3]> {
   match value {
      Value::Text(text) => host_string(text),
      Value::Integer(number) => {
         Some([
            usize::try_from(CHOICE_INTEGER).ok()?,
            usize::try_from(number.cast_unsigned()).ok()?,
            0,
         ])
      },
      Value::Number(number) => {
         let tag = state.layout.as_ref()?.choice_number;
         Some([
            usize::try_from(tag).ok()?,
            usize::try_from(number.to_bits()).ok()?,
            0,
         ])
      },
      _ => None,
   }
}

/// # Safety
///
/// `option` is a converted option whose choices `Vec` Discord allocated.
unsafe fn fill_choices(state: &State, option: *mut u8, offers: &[Choice]) {
   let (Some(alloc), _) = crate::discord::host_allocator() else {
      return;
   };
   let Some(choices) = state.choices.as_ref() else {
      return;
   };
   let offers = &offers[..offers.len().min(MAX_CHOICES)];
   // SAFETY: the option's choices `Vec`, written only while empty, with
   // choices laid out as Discord's: a name, two absent localizations, then the
   // value.
   unsafe {
      let list = option.add(choices.choices_at);
      if read_word(list, 0) != 0 || read_word(list, 2 * WORD) != 0 || offers.is_empty() {
         return;
      }
      let fresh = alloc(offers.len() * choices.choice_size, WORD);
      if fresh.is_null() {
         return;
      }
      let mut written = 0;
      for offer in offers {
         let (Some(label), Some(value)) =
            (host_string(&offer.name), choice_value(state, &offer.value))
         else {
            break;
         };
         let choice = fresh.add(written * choices.choice_size);
         choice.write_bytes(0, choices.choice_size);
         for (field, words) in [(0, label), (choices.choice_value_at, value)] {
            for (index, word) in words.into_iter().enumerate() {
               write_word(choice, field + index * WORD, word);
            }
         }
         write_word(choice, 3 * WORD, NONE);
         write_word(choice, 6 * WORD, NONE);
         written += 1;
      }
      write_word(list, 0, offers.len());
      write_word(list, WORD, fresh as usize);
      write_word(list, 2 * WORD, written);
   }
}

/// The plugin command and parameter whose built-in option is at `option`.
fn ours(option: usize) -> Option<(String, Parameter)> {
   let (_, current) = (*CURRENT.lock().unwrap_or_else(PoisonError::into_inner))?;
   current
      .commands
      .iter()
      .zip(&current.options)
      .find_map(|((_, command), &start)| {
         let at = option.checked_sub(start)?;
         (at % option::SIZE == 0)
            .then(|| listed(&command.parameters).nth(at / option::SIZE))
            .flatten()
            .map(|parameter| (command.name.clone(), parameter.clone()))
      })
}

unsafe extern "C" fn push<const N: usize>(acc: *mut u8, option: *const u8) -> Word {
   // SAFETY: forwards the push's arguments.
   unsafe { pushed(orig(&PUSH[N]), acc, option) }
}

/// Asks the plugin for values of `parameter` as `typed` is typed, off
/// Discord's threads, for the next time the list is built.
fn refresh(command: &str, parameter: &str, typed: String) {
   let key = (command.to_owned(), parameter.to_owned());
   let picked = OFFERED
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .as_ref()
      .and_then(|offered| offered.get(&(key.0.clone(), key.1.clone(), typed.clone())))
      .cloned();
   let mut suggested = SUGGESTED.lock().unwrap_or_else(PoisonError::into_inner);
   let cached = suggested.get_or_insert_with(HashMap::new);
   // A pick leaves its label as the text, and Discord only takes a value its
   // choices still list, so the pick stays listed first.
   if let Some(value) = picked {
      let (_, values) = cached.entry(key).or_default();
      values.retain(|kept| kept.label != typed);
      values.insert(0, Suggestion {
         label: typed,
         value,
      });
      values.truncate(MAX_CHOICES);
      return;
   }
   if cached.get(&key).is_some_and(|(asked, _)| *asked == typed) {
      return;
   }
   let values = cached
      .get(&key)
      .map_or_else(Vec::new, |(_, values)| values.clone());
   cached.insert(key.clone(), (typed.clone(), values));
   drop(suggested);
   let channel = Some(SUBMITTED.get()).filter(|&channel| channel != 0);
   if let Some(asks) = ASKS.get_or_init(suggester) {
      let _ = asks.send((key, typed, channel));
   }
}

type Ask = ((String, String), String, Option<u64>);
static ASKS: OnceLock<Option<mpsc::Sender<Ask>>> = OnceLock::new();

/// One thread asking plugins for suggestions off Discord's threads, skipping
/// text typed over since it was queued.
fn suggester() -> Option<mpsc::Sender<Ask>> {
   let (asks, queued) = mpsc::channel::<Ask>();
   let asking = |key: &(String, String), typed: &str| {
      SUGGESTED
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .as_ref()
         .and_then(|suggested| suggested.get(key))
         .is_some_and(|(asked, _)| asked == typed)
   };
   std::thread::Builder::new()
      .name("sunbird-suggest".to_owned())
      .spawn(move || {
         for (key, typed, channel) in queued {
            if !asking(&key, &typed) {
               continue;
            }
            let values = js::suggest(&key.0, &key.1, typed.clone(), channel);
            let mut suggested = SUGGESTED.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(values) = values
               && let Some((asked, kept)) = suggested.get_or_insert_with(HashMap::new).get_mut(&key)
               && *asked == typed
            {
               *kept = values;
            }
         }
      })
      .inspect_err(|err| log::error!("built-in commands: {err}"))
      .ok()
      .map(|_| asks)
}

/// The plugin command `text` names, as Discord matches a built-in, and the
/// text after its name.
fn named(text: &str) -> Option<(usize, &'static Entry, &str)> {
   current()?.commands.iter().find_map(|(entry, command)| {
      let head = text.get(..command.name.len())?;
      let rest = &text[command.name.len()..];
      (head.eq_ignore_ascii_case(&command.name)
         && rest.chars().next().is_none_or(char::is_whitespace))
      .then_some((*entry, command, rest))
   })
}

/// Makes the command of the plugin command at `entry` in `out`.
///
/// # Safety
///
/// `out` holds a command, and `state`, `intl` and `intl_vtable` are a lookup's.
unsafe fn convert(
   out: *mut u8,
   state: Word,
   entry: usize,
   command: &Entry,
   intl: Word,
   intl_vtable: Word,
) -> bool {
   let Some(located) = STATE.get() else {
      return false;
   };
   // SAFETY: forwarded from the caller, and `entry` is a plugin command's,
   // shaped as Discord's.
   unsafe {
      (located.convert)(out, state, entry as *const u8, intl, intl_vtable);
      made(located, out, command)
   }
}

/// # Safety
///
/// `text` points at `len` readable bytes, or is null.
unsafe fn text_at<'a>(text: *const u8, len: usize) -> Option<&'a str> {
   if text.is_null() || len > isize::MAX as usize {
      return None;
   }
   // SAFETY: forwarded from the caller.
   std::str::from_utf8(unsafe { std::slice::from_raw_parts(text, len) }).ok()
}

/// Matches the composer's text to a plugin command, so it shows its options,
/// and asks for fresh suggestions as an option is typed.
unsafe extern "C" fn matcher(
   out: *mut u8,
   state: Word,
   channel: Word,
   text: *const u8,
   len: usize,
   intl: Word,
   intl_vtable: Word,
) -> *mut u8 {
   let orig = orig(&MATCHER);
   // SAFETY: the composer's text, `len` bytes.
   let typed = unsafe { text_at(text, len) };
   let found = std::panic::catch_unwind(|| {
      let located = STATE.get()?;
      let (entry, command, rest) = named(typed?.trim_start())?;
      for parameter in command
         .parameters
         .iter()
         .filter(|parameter| parameter.suggested)
      {
         let value = pill_value(
            rest,
            &parameter.name,
            command.parameters.iter().map(|other| other.name.as_str()),
         );
         refresh(&command.name, &parameter.name, value.to_owned());
      }
      let section = host_string(SECTION)?;
      Some((located, entry, command, rest, section))
   });
   let Ok(Some((located, entry, command, rest, section))) = found else {
      // SAFETY: forwards the matcher's arguments.
      return unsafe { orig(out, state, channel, text, len, intl, intl_vtable) };
   };
   let tail = located.code.command_size;
   // SAFETY: `out` holds a whole match: the command, the section's `String`
   // it owns, the flag byte and the rest of `text`, which outlives it.
   unsafe {
      convert(out, state, entry, command, intl, intl_vtable);
      for (index, word) in section.into_iter().enumerate() {
         write_word(out, tail + index * WORD, word);
      }
      out.add(tail + 3 * WORD).write(0);
      write_word(out, tail + 4 * WORD, rest.as_ptr() as usize);
      write_word(out, tail + 5 * WORD, rest.len());
   }
   out
}

/// What is typed for option `name`: Discord writes `name:value` pills, so the
/// value runs to the next pill of any of `options`.
fn pill_value<'a, 'b>(
   rest: &'a str,
   name: &str,
   options: impl Iterator<Item = &'b str>,
) -> &'a str {
   let options: Vec<&str> = options.collect();
   let pill_at = |text: &str, at: usize, name: &str| {
      text[at..]
         .strip_prefix(name)
         .is_some_and(|after| after.starts_with(':'))
         && text[..at]
            .chars()
            .next_back()
            .is_none_or(char::is_whitespace)
   };
   let Some(begin) = rest
      .char_indices()
      .map(|(at, _)| at)
      .rfind(|&at| pill_at(rest, at, name))
   else {
      return "";
   };
   let value = &rest[begin + name.len() + 1..];
   let end = value
      .char_indices()
      .filter(|(_, c)| c.is_whitespace())
      .map(|(at, c)| at + c.len_utf8())
      .find(|&at| options.iter().any(|option| pill_at(value, at, option)))
      .unwrap_or(value.len());
   value[..end].trim()
}

/// The plugin command a picked id names.
unsafe extern "C" fn by_id(
   out: *mut u8,
   state: Word,
   channel: Word,
   id: *const u8,
   len: usize,
   intl: Word,
   intl_vtable: Word,
) -> *mut u8 {
   let orig = orig(&BY_ID);
   // SAFETY: the id, `len` bytes.
   let picked = unsafe { text_at(id, len) };
   let found = std::panic::catch_unwind(|| {
      let name = picked?.strip_prefix(ID)?;
      current()?
         .commands
         .iter()
         .find(|(_, command)| command.name == name)
         .map(|(entry, command)| (*entry, command))
   });
   let Ok(Some((entry, command))) = found else {
      // SAFETY: forwards the lookup's arguments.
      return unsafe { orig(out, state, channel, id, len, intl, intl_vtable) };
   };
   // SAFETY: `out` holds an optional command, which this fills.
   unsafe { convert(out, state, entry, command, intl, intl_vtable) };
   out
}

/// Notes the channel the message box submits to, for the executor.
unsafe extern "C" fn submit_detour(
   out: *mut u8,
   client: Word,
   channel: u64,
   text: *const u8,
   len: usize,
   flag: Word,
) -> *mut u8 {
   let orig = orig(&SUBMIT);
   SUBMITTED.set(channel);
   SUBMITS.set(SUBMITS.get().wrapping_add(1));
   // SAFETY: forwards the composer's arguments.
   unsafe { orig(out, client, channel, text, len, flag) }
}

/// Runs a plugin command the executor was handed by name with the values
/// Discord parsed, answering with its text as `/shrug` does.
unsafe extern "C" fn execute(
   out: *mut u8,
   a1: Word,
   a2: Word,
   name: *const u8,
   len: usize,
   matched: Word,
   options: *mut u8,
) -> *mut u8 {
   let orig = orig(&EXECUTE);
   // SAFETY: the command's name, `len` bytes.
   let called = unsafe { text_at(name, len) };
   let found = std::panic::catch_unwind(|| {
      let name = called?;
      let (_, command) = current()?
         .commands
         .iter()
         .find(|(_, command)| command.name.eq_ignore_ascii_case(name))?;
      let arguments = arguments(options as usize);
      Some((command.clone(), chosen(&command.name, arguments)))
   });
   // SAFETY: forwards the executor's arguments, and with them its ownership of
   // the options.
   let result = unsafe { orig(out, a1, a2, name, len, matched, options) };
   if let Ok(Some((command, arguments))) = found {
      let answered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
         let done = ran(&command, arguments);
         // SAFETY: the executor's `result_size`-byte answer to a name it
         // doesn't know.
         unsafe { answer(out, &done) }
      }));
      if !matches!(answered, Ok(true)) {
         log::warn!("built-in commands: /{} got no answer", command.name);
      }
   }
   result
}

/// The run of `command` for this submit, run once and replayed after.
fn ran(command: &Entry, arguments: Vec<Argument>) -> Done {
   let channel = Some(SUBMITTED.get())
      .filter(|&channel| channel != 0)
      .or_else(drawn_channel)
      .map_or_else(String::new, |channel| channel.to_string());
   let submit = SUBMITS.get();
   let replayed = RAN.with_borrow(|ran| {
      ran.as_ref()
         .filter(|ran| {
            ran.submit == submit && ran.name == command.name && ran.at.elapsed() < REPLAY_FOR
         })
         .map(|ran| ran.done.clone())
   });
   replayed.unwrap_or_else(|| {
      let done = start(command, arguments, channel);
      RAN.set(Some(Ran {
         submit,
         name: command.name.clone(),
         at: Instant::now(),
         done: done.clone(),
      }));
      done
   })
}

/// # Safety
///
/// `out` is the executor's result, `result_size` bytes.
unsafe fn answer(out: *mut u8, done: &Done) -> bool {
   let Some(state) = STATE.get() else {
      return false;
   };
   let (_, Some(dealloc)) = crate::discord::host_allocator() else {
      return false;
   };
   let text = match done {
      Done::Ran(Some(text)) if !text.is_empty() => host_string(text),
      _ => None,
   };
   // SAFETY: forwarded from the caller, freeing Discord's own `String`.
   let clear = unsafe {
      write_answer(out.cast(), state.ok_tag, done, text, |ptr, cap| {
         dealloc(ptr as *mut u8, cap, 1);
      })
   };
   clear.inspect(|&clear| CLEAR.set(clear)).is_some()
}

/// Writes `done`'s action over the executor's error at `out` and says whether
/// the runner clears the draft; `None` leaves a non-error alone. An error
/// `String` goes to `free` as `(ptr, cap)`; other errors leak rather than
/// guess at what they own.
///
/// # Safety
///
/// `out` points at the executor's result, the words [`fits`] checked.
unsafe fn write_answer(
   out: *mut usize,
   ok_tag: Option<usize>,
   done: &Done,
   text: Option<[usize; 3]>,
   free: impl FnOnce(usize, usize),
) -> Option<bool> {
   // SAFETY: the result's words, within the size `fits` checked.
   unsafe {
      let first = out.read_unaligned();
      if ok_tag.map_or(first != FAILED, |ok| first == ok) {
         return None;
      }
      if first == FAILED
         && let Some([cap, old, _]) = peek_string(out as usize + WORD)
         && cap != 0
      {
         free(old, cap);
      }
      if let Some(ok) = ok_tag {
         out.write_unaligned(ok);
      }
      let action = out.add(usize::from(ok_tag.is_some()));
      // Discord drops the `String` after a picker's tag too, so it is empty.
      let (tag, string, clear) = match (done, text) {
         (Done::Ran(_), Some(text)) => (SEND, text, false),
         (Done::Ran(_), None) => (OPENED, [0, 1, 0], true),
         (Done::Refused, _) => (OPENED, [0, 1, 0], false),
      };
      action.write_unaligned(tag);
      for (index, word) in string.into_iter().enumerate() {
         action.add(index + 1).write_unaligned(word);
      }
      if tag == SEND {
         // Not text to speech.
         action.add(4).cast::<u8>().write(0);
      }
      Some(clear)
   }
}

/// Refuses values that don't fit, else runs `command` off Discord's thread,
/// waiting [`RUN_WAIT`] at most for its text.
fn start(command: &Entry, arguments: Vec<Argument>, channel: String) -> Done {
   let listed = listed(&command.parameters).cloned().collect::<Vec<_>>();
   if let Err(why) = arguments::parse(&listed, Input::Picked(arguments.clone())) {
      toast_later(format!("/{}: {why}", command.name));
      return Done::Refused;
   }
   let command = command.clone();
   let handoff = Arc::new(Handoff {
      hand:  Mutex::new(Hand::Waiting),
      ready: Condvar::new(),
   });
   let theirs = Arc::clone(&handoff);
   let spawned = std::thread::Builder::new()
      .name("sunbird-command".to_owned())
      .spawn(move || {
         let name = command.name.clone();
         let done = run(&command, arguments, &channel, |done| theirs.answer(done));
         if let Some(text) = done {
            js::send_late(&name, text, &channel);
         }
      });
   if let Err(err) = spawned {
      log::error!("built-in commands: {err}");
      return Done::Refused;
   }
   handoff.wait(RUN_WAIT)
}

/// What a run hands the executor waiting on it, decided under one lock so no
/// answer is lost.
struct Handoff {
   hand:  Mutex<Hand>,
   ready: Condvar,
}

enum Hand {
   Waiting,
   Answered(Done),
   /// The executor stopped waiting, so the run sends its text itself.
   Gone,
}

impl Handoff {
   /// `false` when the executor no longer waits.
   fn answer(&self, done: Done) -> bool {
      let mut hand = self.hand.lock().unwrap_or_else(PoisonError::into_inner);
      if !matches!(*hand, Hand::Waiting) {
         return false;
      }
      *hand = Hand::Answered(done);
      drop(hand);
      self.ready.notify_one();
      true
   }

   fn wait(&self, wait: Duration) -> Done {
      let (mut hand, _) = self
         .ready
         .wait_timeout_while(
            self.hand.lock().unwrap_or_else(PoisonError::into_inner),
            wait,
            |hand| matches!(hand, Hand::Waiting),
         )
         .unwrap_or_else(PoisonError::into_inner);
      let taken = std::mem::replace(&mut *hand, Hand::Gone);
      drop(hand);
      match taken {
         Hand::Answered(done) => done,
         Hand::Waiting | Hand::Gone => Done::Ran(None),
      }
   }
}

/// Runs `command`, telling `answer` the executor's answer as soon as it is
/// known, and returns the text to send late when `answer` no longer listens.
fn run(
   command: &Entry,
   arguments: Vec<Argument>,
   channel: &str,
   answer: impl Fn(Done) -> bool,
) -> Option<String> {
   let name = &command.name;
   if let Some(why) = wrong_channel(command, &arguments) {
      phoenix_runtime::toast(&format!("/{name}: {why}"));
      answer(Done::Refused);
      return None;
   }
   let files = command
      .parameters
      .iter()
      .filter(|parameter| parameter.kind == ParameterKind::Attachment)
      .cloned()
      .collect::<Vec<_>>();
   let arguments = if files.is_empty() {
      arguments
   } else {
      // A picker can't keep Discord's thread waiting.
      answer(Done::Ran(None));
      attach(name, &files, arguments)?
   };
   let text = sent(name, js::run_now(name, Input::Picked(arguments), channel));
   (!answer(Done::Ran(text.clone()))).then_some(text).flatten()
}

fn sent(name: &str, outcome: Outcome) -> Option<String> {
   match outcome {
      Outcome::Send(text) => Some(text),
      Outcome::Nothing => None,
      Outcome::Unknown => {
         phoenix_runtime::toast(&format!("/{name} is no longer loaded"));
         None
      },
   }
}

/// Shows `message` from a thread of its own: a toast may fall back to a
/// desktop notification, which isn't for Discord's UI thread to wait on.
fn toast_later(message: String) {
   let shown = std::thread::Builder::new()
      .name("sunbird-toast".to_owned())
      .spawn(move || phoenix_runtime::toast(&message));
   if let Err(err) = shown {
      log::error!("built-in commands: {err}");
   }
}

/// Why a channel in `arguments` is of a type its parameter doesn't take. A
/// channel Phoenix doesn't keep passes.
fn wrong_channel(command: &Entry, arguments: &[Argument]) -> Option<String> {
   let files = phoenix_runtime::state()?.files_dir();
   arguments.iter().find_map(|argument| {
      let Value::Channel(id) = argument.value else {
         return None;
      };
      let parameter = command
         .parameters
         .iter()
         .find(|parameter| parameter.name == argument.name)?;
      if parameter.channel_types.is_empty() {
         return None;
      }
      let kind = phoenix_runtime::store::channel_type(&files, id)?;
      (!parameter.channel_types.contains(&kind)).then(|| {
         let wanted = parameter
            .channel_types
            .iter()
            .map(|&kind| channel_kind(kind))
            .collect::<Vec<_>>()
            .join(", ");
         format!(
            "{} takes {wanted}, not {}",
            parameter.name,
            channel_kind(kind)
         )
      })
   })
}

fn channel_kind(kind: u16) -> String {
   let named = match kind {
      0 => "a text channel",
      1 => "a DM",
      2 => "a voice channel",
      3 => "a group DM",
      4 => "a category",
      5 => "an announcement channel",
      10..=12 => "a thread",
      13 => "a stage channel",
      14 => "a directory",
      15 => "a forum",
      16 => "a media channel",
      other => return format!("a channel of type {other}"),
   };
   named.to_owned()
}

const MAX_FILE: u64 = 25 << 20;

/// `arguments` with each of the command's files picked in turn; cancelling a
/// picker cancels the command.
fn attach(name: &str, files: &[Parameter], mut arguments: Vec<Argument>) -> Option<Vec<Argument>> {
   for parameter in files {
      let Some(path) = phoenix_ui_desktop::pick_path(&phoenix_ui_desktop::Pick::ANY) else {
         log::info!(
            "/{name}: no file picked for {}, so it did not run",
            parameter.name
         );
         return None;
      };
      match read_file(&path) {
         Ok(file) => {
            arguments.push(Argument {
               name:  parameter.name.clone(),
               value: Value::Attachment(file),
            });
         },
         Err(why) => {
            phoenix_runtime::toast(&format!("/{name}: {why}"));
            return None;
         },
      }
   }
   Some(arguments)
}

fn read_file(path: &std::path::Path) -> Result<Attachment, String> {
   let filename = path
      .file_name()
      .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
   let size = std::fs::metadata(path)
      .map_err(|err| format!("{filename}: {err}"))?
      .len();
   if size > MAX_FILE {
      return Err(format!("{filename} is over {} MB", MAX_FILE >> 20));
   }
   let bytes = std::fs::read(path).map_err(|err| format!("{filename}: {err}"))?;
   Ok(Attachment {
      content_type: content_type(&filename).to_owned(),
      filename,
      bytes,
   })
}

fn content_type(filename: &str) -> &'static str {
   let extension = filename
      .rsplit_once('.')
      .map_or_else(String::new, |(_, extension)| extension.to_ascii_lowercase());
   match extension.as_str() {
      "png" => "image/png",
      "jpg" | "jpeg" => "image/jpeg",
      "gif" => "image/gif",
      "webp" => "image/webp",
      "svg" => "image/svg+xml",
      "mp4" => "video/mp4",
      "webm" => "video/webm",
      "mov" => "video/quicktime",
      "mp3" => "audio/mpeg",
      "ogg" => "audio/ogg",
      "wav" => "audio/wav",
      "txt" | "log" => "text/plain",
      "md" => "text/markdown",
      "csv" => "text/csv",
      "json" => "application/json",
      "pdf" => "application/pdf",
      "zip" => "application/zip",
      _ => "application/octet-stream",
   }
}

#[cfg(any(x86_desktop, arm64_desktop))]
fn drawn_channel() -> Option<u64> {
   crate::composer::input::drawn_channel()
}

#[cfg(not(any(x86_desktop, arm64_desktop)))]
const fn drawn_channel() -> Option<u64> {
   None
}

/// `arguments` with each picked suggestion's label, which the message box
/// keeps, turned back into its value.
fn chosen(command: &str, mut arguments: Vec<Argument>) -> Vec<Argument> {
   let offered = OFFERED.lock().unwrap_or_else(PoisonError::into_inner);
   for argument in &mut arguments {
      if let Value::Text(text) = &mut argument.value
         && let Some(value) = offered.as_ref().and_then(|offered| {
            offered.get(&(command.to_owned(), argument.name.clone(), text.clone()))
         })
      {
         text.clone_from(value);
      }
   }
   drop(offered);
   arguments
}

/// The parsed options read checked from the executor's `Vec` at `options`,
/// each value tagged by a `String`'s capacity or a tag past it. One that
/// doesn't read is left out for the plugin's parse to report.
fn arguments(options: usize) -> Vec<Argument> {
   if options == 0 {
      return Vec::new();
   }
   let Some([_, items, len]) = peek::<3>(options) else {
      return Vec::new();
   };
   if items == 0 || len > MAX_OPTIONS {
      return Vec::new();
   }
   (0..len)
      .filter_map(|at| {
         let item = items + at * OPTION_SIZE;
         let name = peek_text(item, 32)?;
         let [tag, payload] = peek::<2>(item + OPTION_VALUE)?;
         let value = match tag {
            INTEGER => Value::Integer((payload as u64).cast_signed()),
            NUMBER => Value::Number(f64::from_bits(payload as u64)),
            BOOLEAN => Value::Boolean(payload & 0xFF != 0),
            USER | MENTIONABLE => Value::User(payload as u64),
            CHANNEL => Value::Channel(payload as u64),
            ROLE => Value::Role(payload as u64),
            cap if cap < INTEGER => Value::Text(peek_text(item + OPTION_VALUE, MAX_TEXT)?),
            _ => return None,
         };
         Some(Argument { name, value })
      })
      .collect()
}

/// Clears the draft after a plugin command that sent nothing, as the runner
/// does before sending a built-in's message.
unsafe extern "C" fn runner(
   ui: Word,
   client: Word,
   text: *const u8,
   len: usize,
   draft: Word,
   cx: Word,
) -> Word {
   let orig = orig(&RUNNER);
   CLEAR.set(false);
   // SAFETY: forwards the runner's arguments.
   let ran = unsafe { orig(ui, client, text, len, draft, cx) };
   if CLEAR.replace(false)
      && let Some(state) = STATE.get()
   {
      // SAFETY: Discord's draft clear, with the message box, draft and context
      // the runner was handed, which outlive it.
      unsafe { state.clear.call(ui, draft, cx) };
   }
   ran
}

/// Keeps plugin commands out of Discord's analytics.
unsafe extern "C" fn used(
   ui: Word,
   flag: Word,
   command: *const u8,
   location: *const u8,
   len: usize,
   extra: Word,
) {
   let orig = orig(&USED);
   let ours = std::panic::catch_unwind(|| {
      // SAFETY: the command the tracker borrows, whose id is a `String`.
      STATE
         .get()
         .and_then(|state| unsafe { id_of(state, command) })
         .is_some_and(|id| id.starts_with(ID))
   });
   if matches!(ours, Ok(false)) {
      // SAFETY: forwards the tracker's arguments.
      unsafe { orig(ui, flag, command, location, len, extra) }
   }
}

/// Moves plugin commands of the bare `/` list into a Sunbird section.
unsafe extern "C" fn browse(
   out: *mut u8,
   a1: Word,
   a2: Word,
   a3: Word,
   a4: Word,
   a5: Word,
   a6: Word,
) -> *mut u8 {
   let orig = orig(&BROWSE);
   // SAFETY: forwards the listing's arguments.
   let listed = unsafe { orig(out, a1, a2, a3, a4, a5, a6) };
   if let Some(state) = STATE.get()
      && let Some(sections) = &state.sections
   {
      // SAFETY: `out` is the `Vec` of sections the listing just built.
      let split = std::panic::catch_unwind(|| unsafe { split(state, sections, out) });
      if matches!(split, Ok(false) | Err(_)) {
         log::warn!("built-in commands: the Sunbird section is not listed");
      }
   }
   listed
}

/// # Safety
///
/// `vec` is a live `Vec` of sections from Discord's allocator.
unsafe fn split(state: &State, sections: &BuiltinSections, vec: *mut u8) -> bool {
   let (Some(alloc), Some(dealloc)) = crate::discord::host_allocator() else {
      return false;
   };
   let (size, stride) = (sections.section_size, state.code.command_size);
   // SAFETY: owned values moved bytewise between buffers of Discord's
   // allocator, once both `Vec`s read as ones.
   unsafe {
      let Some([cap, items, len]) = peek_string(vec as usize) else {
         return false;
      };
      let items = items as *mut u8;
      let Some(at) =
         (0..len).find(|&at| read_word(items.add(at * size), 0) as u64 == sections.builtin_tag)
      else {
         return true;
      };
      let builtin = items.add(at * size);
      // A present tail would be owned twice by the copy below.
      if read_word(builtin, sections.commands_at + 3 * WORD) != NONE {
         return false;
      }
      let commands = builtin.add(sections.commands_at);
      let Some([_, listed, count]) = peek_string(commands as usize) else {
         return false;
      };
      let listed = listed as *mut u8;
      let ours = (0..count)
         .filter(|&index| {
            id_of(state, listed.add(index * stride)).is_some_and(|id| id.starts_with(ID))
         })
         .collect::<Vec<_>>();
      if ours.is_empty() {
         return true;
      }
      let moved = alloc(ours.len() * stride, WORD);
      let Some(name) = host_string(SECTION) else {
         return false;
      };
      if moved.is_null() {
         return false;
      }
      let mut kept = 0;
      let mut taken = 0;
      for index in 0..count {
         let command = listed.add(index * stride);
         if ours.contains(&index) {
            std::ptr::copy_nonoverlapping(command, moved.add(taken * stride), stride);
            taken += 1;
         } else {
            std::ptr::copy(command, listed.add(kept * stride), stride);
            kept += 1;
         }
      }
      write_word(commands, 2 * WORD, kept);
      let grown = if len < cap {
         items
      } else {
         let grown = alloc((len + 1) * size, WORD);
         if grown.is_null() {
            return false;
         }
         std::ptr::copy_nonoverlapping(items, grown, len * size);
         if cap != 0 {
            dealloc(items, cap * size, WORD);
         }
         write_word(vec, 0, len + 1);
         write_word(vec, WORD, grown as usize);
         grown
      };
      let builtin = grown.add(at * size);
      let fresh = builtin.add(size);
      std::ptr::copy(fresh, fresh.add(size), (len - at - 1) * size);
      std::ptr::copy_nonoverlapping(builtin, fresh, size);
      for (index, word) in name.into_iter().enumerate() {
         write_word(fresh, sections.name_at + index * WORD, word);
      }
      // The list keeps one built-in section, so ours is an app's.
      fresh.cast::<u64>().write_unaligned(sections.app_tag);
      write_word(fresh, sections.app_id_at, SECTION_APP);
      for (index, word) in [ours.len(), moved as usize, ours.len()]
         .into_iter()
         .enumerate()
      {
         write_word(fresh, sections.commands_at + index * WORD, word);
      }
      write_word(vec, 2 * WORD, len + 1);
   }
   true
}

/// Names plugin commands, so the resolver hands them to the executor.
unsafe fn name(command: *const u8) -> Pair {
   let orig = orig(&NAME);
   // SAFETY: forwards the lookup's argument.
   let named = unsafe { orig(command) };
   if !named.ptr.is_null() {
      return named;
   }
   let ours = std::panic::catch_unwind(|| {
      let state = STATE.get()?;
      // SAFETY: the parsed command the lookup was handed, whose id is a
      // `String`.
      let id = unsafe { id_of(state, command) }?;
      let wanted = id.strip_prefix(ID)?;
      current()?
         .commands
         .iter()
         .find(|(_, command)| command.name == wanted)
         .map(|(_, command)| command.name.as_str())
   });
   match ours {
      Ok(Some(name)) => {
         Pair {
            ptr: name.as_ptr(),
            len: name.len(),
         }
      },
      _ => named,
   }
}

/// Labels the plugin commands matching a typed `/` with the Sunbird section.
unsafe fn typed(env: *mut u8) -> Pair {
   let orig = orig(&TYPED);
   // SAFETY: forwards the closure's environment.
   label_typed(unsafe { orig(env) })
}

/// [`typed`] where the caller unpacks the closure's environment into its
/// fields.
#[expect(clippy::too_many_arguments, reason = "Discord's own signature, forwarded")]
unsafe fn typed_fields(
   w0: Word,
   w1: Word,
   w2: Word,
   w3: Word,
   w4: Word,
   w5: Word,
   w6: Word,
   w7: Word,
   w8: Word,
) -> Pair {
   let orig = orig(&TYPED_UNPACKED);
   // SAFETY: forwards the environment's fields.
   label_typed(unsafe { orig(w0, w1, w2, w3, w4, w5, w6, w7, w8) })
}

/// Files plugin commands in a fresh typed list under their own section.
fn label_typed(listed: Pair) -> Pair {
   if let Some(state) = STATE.get()
      && let Some(sections) = &state.sections
      && !listed.ptr.is_null()
   {
      let _ = std::panic::catch_unwind(|| {
         for at in 0..listed.len {
            // SAFETY: a fresh `Rc<[Item]>` only this list holds yet.
            unsafe {
               let item = listed
                  .ptr
                  .add(RC_COUNTS + at * sections.item_size)
                  .cast_mut();
               let label = item.add(state.code.command_size);
               if id_of(state, item).is_some_and(|id| id.starts_with(ID))
                  && peek_string(label as usize).is_some()
               {
                  replace_string(label, SECTION);
               }
            }
         }
      });
   }
   listed
}

#[cfg(test)]
mod tests {
   use super::*;

   /// One parsed option: a name `String`, then its value's three words.
   fn item(name: &'static str, value: [usize; 3]) -> [usize; 6] {
      [
         name.len(),
         name.as_ptr() as usize,
         name.len(),
         value[0],
         value[1],
         value[2],
      ]
   }

   #[test]
   fn a_pill_value_ends_at_the_next_pill() {
      let options = ["text", "count", "who"];
      let rest = "text:Alpha qq count:5 who:<@1> ";
      assert_eq!(pill_value(rest, "text", options.into_iter()), "Alpha qq");
      assert_eq!(pill_value(rest, "count", options.into_iter()), "5");
      assert_eq!(pill_value(rest, "who", options.into_iter()), "<@1>");
      assert_eq!(pill_value("count:5", "text", options.into_iter()), "");
      assert_eq!(
         pill_value("text:a context:b", "text", options.into_iter()),
         "a context:b"
      );
      assert_eq!(pill_value("text:", "text", options.into_iter()), "");
      assert_eq!(
         pill_value("text:é count:1", "text", options.into_iter()),
         "é"
      );
   }

   #[test]
   fn parsed_options_read_as_their_kinds() {
      let text = "two words";
      let items = [
         item("note", [text.len(), text.as_ptr() as usize, text.len()]),
         item("count", [INTEGER, (-3_isize).cast_unsigned(), 0]),
         item("ratio", [
            NUMBER,
            usize::try_from(1.5_f64.to_bits()).unwrap(),
            0,
         ]),
         item("on", [BOOLEAN, 1, 0]),
         item("who", [USER, 42, 0]),
         item("where", [CHANNEL, 7, 0]),
         item("odd", [INTEGER + 9, 0, 0]),
      ];
      let vec = [items.len(), items.as_ptr() as usize, items.len()];
      let read = arguments(vec.as_ptr() as usize);
      let named = |name: &str, value| {
         Argument {
            name: name.to_owned(),
            value,
         }
      };
      assert_eq!(read, [
         named("note", Value::Text(text.to_owned())),
         named("count", Value::Integer(-3)),
         named("ratio", Value::Number(1.5)),
         named("on", Value::Boolean(true)),
         named("who", Value::User(42)),
         named("where", Value::Channel(7)),
      ]);
      // Unmapped, or more options than a command takes.
      for vec in [[3_usize, 16, 3], [99, 16, 99]] {
         assert_eq!(arguments(vec.as_ptr() as usize), []);
      }
   }

   #[test]
   fn subcommands_list_as_leaves_and_files_stay_off_the_options() {
      use phoenix_runtime::arguments::{
         Subcommand,
         SubcommandKind,
      };
      let file = Parameter {
         name: "file".to_owned(),
         kind: ParameterKind::Attachment,
         required: true,
         ..Parameter::default()
      };
      let note = Parameter {
         name: "note".to_owned(),
         ..Parameter::default()
      };
      let entry = Entry {
         name:        "notes".to_owned(),
         description: String::new(),
         plugin:      "probe".to_owned(),
         parameters:  Vec::new(),
         subcommands: vec![
            Subcommand {
               name:        "add".to_owned(),
               description: "Adds".to_owned(),
               kind:        SubcommandKind::Leaf(vec![file, note]),
            },
            Subcommand {
               name:        "config".to_owned(),
               description: String::new(),
               kind:        SubcommandKind::Group(vec![Subcommand {
                  name:        "show".to_owned(),
                  description: "Shows".to_owned(),
                  kind:        SubcommandKind::Leaf(Vec::new()),
               }]),
            },
         ],
      };
      let leaves = flattened(entry);
      let names = leaves
         .iter()
         .map(|leaf| leaf.name.as_str())
         .collect::<Vec<_>>();
      assert_eq!(names, ["notes add", "notes config show"]);
      let shown = listed(&leaves[0].parameters)
         .map(|parameter| parameter.name.as_str())
         .collect::<Vec<_>>();
      assert_eq!(shown, ["note"]);
   }

   /// An error `String` of Discord's executor, then room for an action.
   fn failed(error: &'static str) -> [usize; 10] {
      [
         FAILED,
         error.len(),
         error.as_ptr() as usize,
         error.len(),
         0xDEAD,
         0xDEAD,
         0xDEAD,
         0xDEAD,
         0xDEAD,
         0xDEAD,
      ]
   }

   #[test]
   fn answers_replace_the_error_in_either_shape() {
      let text = "hi";
      let host = [text.len(), text.as_ptr() as usize, text.len()];
      let mut freed = Vec::new();
      let mut out = failed("unknown");
      // SAFETY: `out` spans ten words, more than any action takes.
      let clear = unsafe {
         write_answer(
            out.as_mut_ptr(),
            None,
            &Done::Ran(None),
            Some(host),
            |ptr, cap| {
               freed.push((ptr, cap));
            },
         )
      };
      assert_eq!(clear, Some(false));
      assert_eq!(freed.len(), 1);
      assert_eq!(&out[..4], &[SEND, host[0], host[1], host[2]]);
      assert_eq!(out[4] & 0xFF, 0);

      // 2.0.101209: `Ok` first, the action a word later, and an unknown name
      // is an error without a `String`.
      let ok = usize::MAX - 1;
      let mut out = [0x11, 0, 0, 0, 0, 0, 0, 0, 0, 0];
      // SAFETY: as above.
      let clear = unsafe {
         write_answer(
            out.as_mut_ptr(),
            Some(ok),
            &Done::Ran(None),
            None,
            |_, _| panic!("nothing to free"),
         )
      };
      assert_eq!(clear, Some(true));
      assert_eq!(&out[..5], &[ok, OPENED, 0, 1, 0]);

      let mut out = failed("unknown");
      // SAFETY: as above.
      let clear =
         unsafe { write_answer(out.as_mut_ptr(), Some(ok), &Done::Refused, None, |_, _| {}) };
      assert_eq!(clear, Some(false));
      assert_eq!(&out[..5], &[ok, OPENED, 0, 1, 0]);

      // A result that is no error stays.
      for (shape, first) in [(None, SEND), (None, OPENED), (Some(ok), ok)] {
         let mut out = [first, 1, 2, 3, 4, 5, 6, 7, 8, 9];
         let before = out;
         // SAFETY: as above.
         let clear = unsafe {
            write_answer(out.as_mut_ptr(), shape, &Done::Ran(None), None, |_, _| {
               panic!("nothing to free")
            })
         };
         assert_eq!(clear, None);
         assert_eq!(out, before);
      }
   }

   #[test]
   fn peeks_read_only_whole_strings() {
      let text = "-12";
      let string = [8, text.as_ptr() as usize, text.len()];
      assert_eq!(
         peek_text(string.as_ptr() as usize, 32).as_deref(),
         Some(text)
      );
      assert_eq!(peek_text(string.as_ptr() as usize, 2), None);
      let broken = [1, text.as_ptr() as usize, text.len()];
      assert_eq!(peek_string(broken.as_ptr() as usize), None);
      assert_eq!(peek::<1>(8), None);
   }

   fn choices() -> BuiltinChoices {
      BuiltinChoices {
         push:            Vec::new(),
         acc_behind:      false,
         options_len_at:  8,
         options_ptr_at:  0x10,
         option_size:     0x128,
         choices_at:      0x50,
         choice_size:     0x60,
         choice_value_at: 0x48,
      }
   }

   #[test]
   fn converted_options_are_found_through_the_accumulator() {
      let choices = choices();
      let options = vec![0usize; 2 * 0x128 / WORD];
      let start = options.as_ptr() as usize;
      let acc = [0usize, 2, start];
      assert_eq!(
         converted(&choices, acc.as_ptr() as usize),
         Some(start + 0x128)
      );
      // Windows and macOS hand the fold closure, its first word the
      // accumulator.
      let closure = [acc.as_ptr() as usize, 0, 0];
      let behind = BuiltinChoices {
         acc_behind: true,
         ..choices.clone()
      };
      assert_eq!(
         converted(&behind, closure.as_ptr() as usize),
         Some(start + 0x128)
      );
      // Read as the wrong one, the closure's words are no `Vec` (its padding is a null
      // pointer, so the read stays inside the array).
      assert_eq!(converted(&choices, closure.as_ptr() as usize), None);
      let empty = [0usize, 0, start];
      assert_eq!(converted(&choices, empty.as_ptr() as usize), None);
   }

   #[test]
   fn choices_are_told_apart_by_their_layout() {
      let choices = choices();
      let mut option = vec![0usize; 0x128 / WORD];
      let at = choices.choices_at / WORD;
      option[at..at + 3].copy_from_slice(&[0, WORD, 0]);
      let ptr = option.as_ptr() as usize;
      assert!(no_choices(&choices, ptr));
      assert!(!has_choices(&choices, ptr));
      let mut listed = [0usize; 0x60 / WORD];
      listed[choices.choice_value_at / WORD] = usize::try_from(CHOICE_INTEGER).unwrap();
      option[at..at + 3].copy_from_slice(&[1, listed.as_ptr() as usize, 1]);
      assert!(has_choices(&choices, option.as_ptr() as usize));
      assert!(!no_choices(&choices, option.as_ptr() as usize));
   }

   #[test]
   fn layouts_that_dont_hold_together_are_refused() {
      use phoenix_sigs::locate::commands::Bound;
      let table = BuiltinTable {
         table:   0,
         count:   17,
         stride:  0x60,
         name_at: 0,
         key_at:  0x10,
         shrug:   0,
         names:   Vec::new(),
         copies:  Vec::new(),
      };
      let callee = Callee {
         func:    0,
         slot_x8: false,
      };
      let code = BuiltinCode {
         collect:      callee,
         convert:      callee,
         matcher:      callee,
         by_id:        callee,
         command_size: 0x238,
         id_at:        0x190,
      };
      let run = BuiltinRun {
         execute:     callee,
         runner:      callee,
         clear:       Clear::Call(0),
         result_size: 0x38,
         ok_tag:      None,
      };
      let bound = |at: usize, size: u8| {
         Bound {
            tag_at:   at,
            tag_size: size,
            value_at: at + usize::from(size),
         }
      };
      let layout = OptionLayout {
         min_value:        bound(0, 8),
         max_value:        bound(0x10, 8),
         min_length:       bound(0x20, 4),
         max_length:       bound(0x28, 4),
         channel_types_at: 0x30,
         choice_number:    0x8000_0000_0000_0001,
      };
      let choices = choices();
      assert_eq!(
         fits(&table, &code, &run, Some(&layout), Some(&choices)),
         Ok(())
      );
      // A wrapped action takes a word more for the `Ok` before it.
      let wrapped = BuiltinRun {
         ok_tag: Some(u64::MAX - 1),
         result_size: ACTION_WORDS * WORD,
         ..run
      };
      assert!(fits(&table, &code, &wrapped, None, None).is_err());
      let grown = BuiltinRun {
         result_size: 0x40,
         ..wrapped
      };
      assert_eq!(fits(&table, &code, &grown, None, None), Ok(()));
      let moved = BuiltinCode {
         id_at: 0x230,
         ..code
      };
      assert!(fits(&table, &moved, &run, None, None).is_err());
      let wide = OptionLayout {
         channel_types_at: 0x120,
         ..layout
      };
      assert!(fits(&table, &code, &run, Some(&wide), Some(&choices)).is_err());
   }

   #[test]
   fn a_late_answer_is_never_lost() {
      let handoff = Handoff {
         hand:  Mutex::new(Hand::Waiting),
         ready: Condvar::new(),
      };
      assert!(matches!(
         handoff.wait(Duration::from_millis(1)),
         Done::Ran(None)
      ));
      // The executor stopped waiting, so the run keeps its text to send.
      assert!(!handoff.answer(Done::Ran(Some("late".to_owned()))));

      let handoff = Arc::new(Handoff {
         hand:  Mutex::new(Hand::Waiting),
         ready: Condvar::new(),
      });
      let theirs = Arc::clone(&handoff);
      let answered = std::thread::spawn(move || theirs.answer(Done::Refused));
      assert!(matches!(
         handoff.wait(Duration::from_secs(5)),
         Done::Refused
      ));
      assert!(answered.join().unwrap());
   }
}
