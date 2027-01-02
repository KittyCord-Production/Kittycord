// Live native injection of `equicord.commands` slash commands into Phoenix's
// built-in command collector (`collect_built_in_commands`). Uses string, pointer, and
// call-graph anchors (no hex byte signatures) to locate the static `BUILT_IN_COMMANDS`
// table and `collect_built_in_commands`.

use crate::utils::intern::Interner;
use std::collections::{BTreeSet, HashSet};
use std::ops::ControlFlow;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::log;
use crate::plugin_api::commands;
use crate::utils::arguments;
#[cfg(target_arch = "aarch64")]
use crate::utils::arm64;
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image, Slots};
use crate::utils::ops::{self, Op, Operand, Target};

const BUILT_IN_STRIDE: usize = 0x58;
const COMMAND_SIZES: [usize; 2] = [0x238, 0xa0];
const FIRST_EQUICORD_ID: u8 = 32;
const MAX_EQUICORD_COMMANDS: usize = 220;
const STRING: u8 = 3;
const ATTACHMENT: u8 = 11;
const UNKNOWN_COMMAND: usize = 0x11;
const NICHE: usize = 1 << 63;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Targets {
    pub table_start: usize,
    pub table_end: usize,
    pub collect_fn: usize,
}

static COLLECT_TRAMP: AtomicUsize = AtomicUsize::new(0);
static REWRITE_TRAMP: AtomicUsize = AtomicUsize::new(0);
static EXECUTE_TRAMP: AtomicUsize = AtomicUsize::new(0);
static CONVERT_TRAMP: AtomicUsize = AtomicUsize::new(0);
static KIND_OFFSET: AtomicUsize = AtomicUsize::new(0);
static TRY_ALLOC_FN: AtomicUsize = AtomicUsize::new(0);
static TABLE_START: AtomicUsize = AtomicUsize::new(0);
static TABLE_END: AtomicUsize = AtomicUsize::new(0);

#[repr(C)]
#[derive(Clone, Copy)]
struct BuiltInOption {
    _reserved: [usize; 4],
    name_ptr: *const u8,
    name_len: usize,
    desc_key_ptr: *const u8,
    desc_key_len: usize,
    desc_ptr: *const u8,
    desc_len: usize,
    // Low byte: required (0 = optional), byte +4: ApplicationCommandOptionType (3 = STRING).
    flags: u64,
}

// SAFETY: pointers inside BuiltInOption only reference &'static str data.
unsafe impl Send for BuiltInOption {}
unsafe impl Sync for BuiltInOption {}

#[repr(C)]
#[derive(Clone, Copy)]
struct BuiltInCommand {
    gate_lo: usize,
    gate_hi: usize,
    name_ptr: *const u8,
    name_len: usize,
    desc_key_ptr: *const u8,
    desc_key_len: usize,
    desc_ptr: *const u8,
    desc_len: usize,
    options_ptr: *const BuiltInOption,
    options_len: usize,
    // Low byte (+0x50): dm_enabled (1 = DMs & guilds); next byte (+0x51): built_in_id (u8).
    flags: u64,
}

// SAFETY: pointers inside BuiltInCommand only reference &'static str / &'static [BuiltInOption].
unsafe impl Send for BuiltInCommand {}
unsafe impl Sync for BuiltInCommand {}

const _: () = {
    assert!(size_of::<BuiltInOption>() == BUILT_IN_STRIDE);
    assert!(size_of::<BuiltInCommand>() == BUILT_IN_STRIDE);
};

#[repr(C)]
struct BuiltInIterHead {
    ptr: *const BuiltInCommand,
    end: *const BuiltInCommand,
}

struct CachedTable {
    version: u64,
    commands: Arc<Vec<BuiltInCommand>>,
}

static CACHED: Mutex<Option<CachedTable>> = Mutex::new(None);

const MOST_COMMAND_TEXTS: usize = 2048;
const MOST_COMMAND_TEXT_BYTES: usize = 256 << 10;
const MOST_OPTION_SETS: usize = 256;
/// Names and descriptions Phoenix reads from the command table for as long as it runs.
static COMMAND_TEXTS: Interner = Interner::new("command names", MOST_COMMAND_TEXTS, MOST_COMMAND_TEXT_BYTES);

// Choices are offered as STRING, Phoenix reads choice sets from its own tables.
/// The options Phoenix shows for `entry`, or `None` when they do not all fit, so a command never loses one.
fn options_of(entry: &commands::CommandEntry) -> Option<&'static [BuiltInOption]> {
    static SETS_FULL_LOGGED: AtomicBool = AtomicBool::new(false);
    static OPTIONS: Mutex<Option<std::collections::HashMap<String, &'static [BuiltInOption]>>> = Mutex::new(None);
    let mut shown: Vec<(&str, String, bool, u8)> = match entry.options.first() {
        Some(first) if first.kind == commands::SUB_COMMAND => {
            let names: Vec<&str> = entry.options.iter().map(|option| option.name.as_str()).collect();
            vec![("subcommand", names.join(", "), true, STRING)]
        }
        Some(_) => entry
            .options
            .iter()
            .map(|option| {
                let kind = match option.kind {
                    4..=10 if !option.choices => option.kind,
                    ATTACHMENT if CONVERT_TRAMP.load(Ordering::Acquire) != 0 => ATTACHMENT,
                    _ => STRING,
                };
                (option.name.as_str(), option.description.clone(), option.required, kind)
            })
            .collect(),
        None if entry.usage.trim() != format!("/{}", entry.name) => {
            vec![("args", entry.usage.trim().to_owned(), false, STRING)]
        }
        None => Vec::new(),
    };
    shown.retain(|(name, _, _, _)| is_valid_command_name(name));
    let key = format!("{shown:?}");
    let mut guard = OPTIONS.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(std::collections::HashMap::new);
    if let Some(&slice) = map.get(&key) {
        return Some(slice);
    }
    if map.len() >= MOST_OPTION_SETS {
        if !SETS_FULL_LOGGED.swap(true, Ordering::Relaxed) {
            log(&format!(
                "commands: all {MOST_OPTION_SETS} option sets are taken, commands with new options are left out"
            ));
        }
        return None;
    }
    let built: Vec<BuiltInOption> = shown
        .into_iter()
        .map(|(name, description, required, kind)| {
            let name = COMMAND_TEXTS.get(name).ok()?;
            let desc = match description.trim() {
                "" => name,
                text => COMMAND_TEXTS.get(text).unwrap_or(name),
            };
            Some(BuiltInOption {
                _reserved: [0; 4],
                name_ptr: name.as_ptr(),
                name_len: name.len(),
                desc_key_ptr: "".as_ptr(),
                desc_key_len: 0,
                desc_ptr: desc.as_ptr(),
                desc_len: desc.len(),
                flags: u64::from(kind) << 32 | if required { 0x101 } else { 0 },
            })
        })
        .collect::<Option<_>>()?;
    let leaked: &'static [BuiltInOption] = Box::leak(built.into_boxed_slice());
    map.insert(key, leaked);
    Some(leaked)
}

fn is_valid_command_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

fn combined_table(orig_start: usize, orig_end: usize) -> Option<Arc<Vec<BuiltInCommand>>> {
    let ver = commands::version();
    if let Ok(guard) = CACHED.lock()
        && let Some(ref cached) = *guard
        && cached.version == ver
    {
        return Some(cached.commands.clone());
    }
    let orig_count = (orig_end.saturating_sub(orig_start)) / BUILT_IN_STRIDE;
    if orig_count == 0 || orig_count > 64 {
        return None;
    }
    // SAFETY: orig_start..orig_end is Phoenix's static BUILT_IN_COMMANDS slice in __DATA_CONST.
    let orig_slice = unsafe { std::slice::from_raw_parts(orig_start as *const BuiltInCommand, orig_count) };
    let mut existing_names: HashSet<String> = HashSet::with_capacity(orig_count);
    for entry in orig_slice {
        if !entry.name_ptr.is_null() && entry.name_len <= 64 {
            let bytes = unsafe { std::slice::from_raw_parts(entry.name_ptr, entry.name_len) };
            if let Ok(s) = std::str::from_utf8(bytes) {
                existing_names.insert(s.to_ascii_lowercase());
            }
        }
    }

    let eq_cmds = commands::all_entries();
    let mut combined = Vec::with_capacity(orig_count + eq_cmds.len().min(MAX_EQUICORD_COMMANDS));
    combined.extend_from_slice(orig_slice);

    let mut added: usize = 0;
    for cmd in eq_cmds {
        if added >= MAX_EQUICORD_COMMANDS {
            break;
        }
        if !is_valid_command_name(&cmd.name) || existing_names.contains(&cmd.name) {
            continue;
        }
        let (Ok(name), Some(opts)) = (COMMAND_TEXTS.get(&cmd.name), options_of(&cmd)) else {
            log(&format!("commands: /{} is left out, its texts do not fit", cmd.name));
            continue;
        };
        existing_names.insert(cmd.name.clone());
        let desc_text = if cmd.description.trim().is_empty() {
            format!("[Kittycord: {}]", cmd.owner)
        } else {
            format!("{} ({})", cmd.description.trim(), cmd.owner)
        };
        let desc = COMMAND_TEXTS.get(&desc_text).unwrap_or(name);
        let cmd_id = FIRST_EQUICORD_ID + (added % MAX_EQUICORD_COMMANDS) as u8;
        combined.push(BuiltInCommand {
            gate_lo: 0,
            gate_hi: 0,
            name_ptr: name.as_ptr(),
            name_len: name.len(),
            desc_key_ptr: "".as_ptr(),
            desc_key_len: 0,
            desc_ptr: desc.as_ptr(),
            desc_len: desc.len(),
            options_ptr: opts.as_ptr(),
            options_len: opts.len(),
            flags: 1u64 | (u64::from(cmd_id) << 8),
        });
        added += 1;
    }

    let arc = Arc::new(combined);
    if let Ok(mut guard) = CACHED.lock() {
        *guard = Some(CachedTable {
            version: ver,
            commands: arc.clone(),
        });
    }
    Some(arc)
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {eq_collect_commands_entry}",
    ".p2align 2",
    "{eq_collect_commands_entry}:",
    "    mov x1, x8",
    "    b {eq_collect_commands_detour}",
    ".globl {eq_call_collect_commands_tramp}",
    ".p2align 2",
    "{eq_call_collect_commands_tramp}:",
    "    mov x9, x0",
    "    mov x0, x1",
    "    mov x8, x2",
    "    br x9",
    ".globl {eq_rewrite_command_entry}",
    ".p2align 2",
    "{eq_rewrite_command_entry}:",
    "    stp x29, x30, [sp, #-48]!",
    "    mov x29, sp",
    "    stp x19, x20, [sp, #16]",
    "    str x21, [sp, #32]",
    "    mov x19, x0",
    "    mov x20, x1",
    "    mov x21, x8",
    crate::utils::arm64::load_trampoline!("{rw_tramp}"),
    "    blr x16",
    "    mov x0, x19",
    "    mov x1, x20",
    "    mov x2, x21",
    "    bl {rw_post}",
    "    ldr x21, [sp, #32]",
    "    ldp x19, x20, [sp, #16]",
    "    ldp x29, x30, [sp], #48",
    "    ret",
    rw_tramp = sym REWRITE_TRAMP,
    rw_post = sym eq_rewrite_command_post,
    eq_collect_commands_entry = sym eq_collect_commands_entry,
    eq_collect_commands_detour = sym eq_collect_commands_detour,
    eq_call_collect_commands_tramp = sym eq_call_collect_commands_tramp,
    eq_rewrite_command_entry = sym eq_rewrite_command_entry,
);

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_collect_commands_entry();
    fn eq_call_collect_commands_tramp(tramp: usize, iter: *mut BuiltInIterHead, out: *mut u8);
    fn eq_rewrite_command_entry();
}

fn phoenix_string(text: &str) -> Option<(usize, usize)> {
    let alloc_fn = TRY_ALLOC_FN.load(Ordering::Relaxed);
    if alloc_fn == 0 {
        return None;
    }
    let mut alloc_out = [usize::MAX, 0usize, 0usize];
    // SAFETY: `alloc_fn` is Phoenix's `RawVec::try_allocate_in(cap, zeroed=0, size=1, align=1)`,
    // returning `Result<(cap, ptr), Err>` in `x8` (`alloc_out[0] == 0` => Ok, `[1] = cap`, `[2] = ptr`).
    #[cfg(target_arch = "aarch64")]
    unsafe {
        arm64::call_sret(
            alloc_fn,
            alloc_out.as_mut_ptr().cast(),
            [text.len(), 0, 1, 1, 0, 0, 0, 0],
        );
    }
    // SAFETY: as above, with the result slot as the hidden first argument.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        std::mem::transmute::<usize, extern "C" fn(*mut usize, usize, usize, usize, usize)>(alloc_fn)(
            alloc_out.as_mut_ptr(),
            text.len(),
            0,
            1,
            1,
        );
    }
    if alloc_out[0] != 0 || alloc_out[2] == 0 {
        return None;
    }
    // SAFETY: `alloc_out[2]` is a freshly allocated Phoenix heap buffer of `alloc_out[1] >= text.len()` bytes.
    unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), alloc_out[2] as *mut u8, text.len()) };
    Some((alloc_out[1], alloc_out[2]))
}

extern "C" fn eq_rewrite_command_post(ptr: *const u8, len: usize, out: *mut [usize; 4]) {
    if out.is_null() || ptr.is_null() || len == 0 || len > 4096 {
        return;
    }
    // SAFETY: `out` is Phoenix's `Option<(String, bool)>` sret slot (`None` writes `usize::MAX` at word 0).
    if unsafe { (*out)[0] } != usize::MAX {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `ptr..ptr+len` is Phoenix's UTF-8 slash-command text slice.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
        let Ok(raw) = std::str::from_utf8(bytes) else {
            return;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let cmd_name = trimmed.trim_start_matches('/').split_whitespace().next().unwrap_or("");
        if !commands::has_command(cmd_name) {
            return;
        }
        let full = if trimmed.starts_with('/') {
            trimmed.to_owned()
        } else {
            format!("/{trimmed}")
        };
        let Some((cap, text)) = phoenix_string(&full) else {
            return;
        };
        // SAFETY: `out` is the `Option<(String, bool)>` slot checked above.
        unsafe {
            (*out)[0] = cap; // String::cap
            (*out)[1] = text; // String::ptr
            (*out)[2] = full.len(); // String::len
            (*out)[3] = 0; // tts = false
        }
    }));
}

fn native_args(name: *const u8, name_len: usize, options: *const [usize; 3]) -> Option<(String, serde_json::Value)> {
    if name.is_null() || options.is_null() || name_len > 64 {
        return None;
    }
    // SAFETY: the executor's command name is a UTF-8 slice of `name_len` bytes.
    let name = std::str::from_utf8(unsafe { std::slice::from_raw_parts(name, name_len) }).ok()?;
    if !commands::has_command(name) {
        return None;
    }
    // SAFETY: `options` is the executor's `&Vec<TypedOption>` (cap, ptr, len), elements of 0x30 bytes:
    // name String at +0 and the value at +0x18, a String or `1 << 63` plus the variant (integer, number, boolean, user,
    // channel, role, mentionable) with the payload at +0x20.
    let [_, ptr, len] = unsafe { *options };
    let elements = if len == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(ptr as *const [usize; 6], len) }
    };
    let text =
        |ptr: usize, len: usize| unsafe { String::from_utf8_lossy(std::slice::from_raw_parts(ptr as *const u8, len)) };
    let entry = commands::all_entries().into_iter().find(|entry| entry.name == name)?;
    let attachments: Vec<&str> = entry
        .options
        .iter()
        .filter(|option| option.kind == ATTACHMENT)
        .map(|option| option.name.as_str())
        .collect();
    let mut full = format!("/{name}");
    let mut args = Vec::with_capacity(elements.len());
    for &[_, name_ptr, name_len, tag, payload, string_len] in elements {
        let option = text(name_ptr, name_len);
        let mut arg = serde_json::json!({ "name": option });
        let value = match tag.checked_sub(NICHE) {
            None if attachments.iter().any(|attachment| *attachment == option) => {
                let path = std::path::PathBuf::from(&*text(payload, string_len));
                let filename = path
                    .file_name()
                    .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
                let id = commands::NEXT_UPLOAD.fetch_add(1, Ordering::Relaxed) + 1;
                arg["upload"] = serde_json::json!({
                    "id": id,
                    "filename": filename,
                    "size": std::fs::metadata(&path).map_or(0, |meta| meta.len()),
                });
                let mut uploads = commands::UPLOADS.lock().unwrap_or_else(|e| e.into_inner());
                if uploads.len() >= commands::MOST_UPLOADS {
                    uploads.remove(0);
                }
                uploads.push((id, entry.owner.clone(), path));
                serde_json::json!(filename)
            }
            None => serde_json::json!(text(payload, string_len)),
            Some(0) => serde_json::json!(payload as i64),
            Some(1) => serde_json::json!(f64::from_bits(payload as u64)),
            Some(2) => serde_json::json!(payload as u8 != 0),
            Some(3..=6) => serde_json::json!(payload.to_string()),
            Some(_) => return None,
        };
        full = match &value {
            serde_json::Value::String(value) => format!("{full} {value}"),
            value => format!("{full} {value}"),
        };
        arg["value"] = value;
        args.push(arg);
    }
    Some((full, serde_json::Value::Array(args)))
}

type Execute = extern "C-unwind" fn(*mut [usize; 10], usize, usize, *const u8, usize, usize, *const [usize; 3]);

extern "C-unwind" fn execute_detour(
    out: *mut [usize; 10],
    ctx: usize,
    other: usize,
    name: *const u8,
    name_len: usize,
    state: usize,
    options: *const [usize; 3],
) {
    let native = catch_unwind(AssertUnwindSafe(|| native_args(name, name_len, options)))
        .ok()
        .flatten();
    // SAFETY: set before the entry is patched.
    let original: Execute = unsafe { std::mem::transmute(EXECUTE_TRAMP.load(Ordering::Acquire)) };
    original(out, ctx, other, name, name_len, state, options);
    // SAFETY: `out` is the executor's result: an error tag at word 0, or `-2` and the action at word 1.
    let Some((full, args)) = native.filter(|_| unsafe { (*out)[0] } == UNKNOWN_COMMAND) else {
        return;
    };
    let Some((cap, text)) = phoenix_string(&full) else {
        return;
    };
    // SAFETY: `UNKNOWN_COMMAND` owns nothing, so the slot is overwritten with the send text action.
    unsafe { *out = [usize::MAX - 1, 0, cap, text, full.len(), 0, 0, 0, 0, 0] };
    commands::set_native_args(full, args);
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {eq_convert_option_entry}",
    ".p2align 2",
    "{eq_convert_option_entry}:",
    "    mov x5, x4",
    "    mov x4, x3",
    "    mov x3, x2",
    "    mov x2, x1",
    "    mov x1, x0",
    "    mov x0, x8",
    "    b {detour}",
    ".globl {eq_call_convert_option_tramp}",
    ".p2align 2",
    "{eq_call_convert_option_tramp}:",
    "    mov x9, x0",
    "    mov x8, x1",
    "    mov x0, x2",
    "    mov x1, x3",
    "    mov x2, x4",
    "    mov x3, x5",
    "    mov x4, x6",
    "    br x9",
    detour = sym convert_detour,
    eq_convert_option_entry = sym eq_convert_option_entry,
    eq_call_convert_option_tramp = sym eq_call_convert_option_tramp,
);

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_convert_option_entry();
    fn eq_call_convert_option_tramp(
        tramp: usize,
        out: *mut [usize; 4],
        option: *const u8,
        ptr: *const u8,
        len: usize,
        a: usize,
        b: usize,
    ) -> *mut [usize; 4];
}

// The option converter turns a typed value into a TypedOption value and refuses ATTACHMENT. Phoenix's composer puts
// the picked file's path in the option's text, so the path is passed on as a String.
extern "C-unwind" fn convert_detour(
    out: *mut [usize; 4],
    option: *const u8,
    ptr: *const u8,
    len: usize,
    a: usize,
    b: usize,
) -> *mut [usize; 4] {
    // SAFETY: `option` is Phoenix's option descriptor with its kind byte at `KIND_OFFSET`, `ptr..ptr+len` the typed
    // UTF-8 value.
    let path = unsafe {
        (!option.is_null() && !ptr.is_null() && *option.add(KIND_OFFSET.load(Ordering::Relaxed)) == ATTACHMENT)
            .then(|| std::str::from_utf8(std::slice::from_raw_parts(ptr, len)).ok())
            .flatten()
            .map(str::trim)
            .filter(|path| !path.is_empty())
    };
    if let Some(path) = path
        && let Some((cap, copy)) = phoenix_string(path)
    {
        // SAFETY: `out` is the converter's result slot, `-2` and a String is Ok(String).
        unsafe { *out = [usize::MAX - 1, cap, copy, path.len()] };
        return out;
    }
    let tramp = CONVERT_TRAMP.load(Ordering::Acquire);
    // SAFETY: `tramp` is the original converter, taking the result slot in x8.
    #[cfg(target_arch = "aarch64")]
    unsafe {
        eq_call_convert_option_tramp(tramp, out, option, ptr, len, a, b)
    }
    // SAFETY: `tramp` is the original converter, `(out, option, ptr, len, a, b)` as plain C arguments.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        std::mem::transmute::<
            usize,
            extern "C-unwind" fn(*mut [usize; 4], *const u8, *const u8, usize, usize, usize) -> *mut [usize; 4],
        >(tramp)(out, option, ptr, len, a, b)
    }
}

fn swap_in_combined_table(iter: *mut BuiltInIterHead) -> Option<Arc<Vec<BuiltInCommand>>> {
    let orig_start = TABLE_START.load(Ordering::Relaxed);
    let orig_end = TABLE_END.load(Ordering::Relaxed);

    let mut keep_alive: Option<Arc<Vec<BuiltInCommand>>> = None;
    if !iter.is_null() && orig_start != 0 && orig_end > orig_start {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: iter points to the stack-allocated FilterMap<slice::Iter<BuiltInCommand>, ...>.
            let head = unsafe { &mut *iter };
            if head.ptr as usize == orig_start
                && head.end as usize == orig_end
                && let Some(table) = combined_table(orig_start, orig_end)
                && !table.is_empty()
            {
                head.ptr = table.as_ptr();
                // SAFETY: table.len() is the exact length of the slice.
                head.end = unsafe { table.as_ptr().add(table.len()) };
                keep_alive = Some(table);
            }
        }));
    }
    keep_alive
}

#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
extern "C" fn eq_collect_commands_detour(iter: *mut BuiltInIterHead, out: *mut u8) {
    let tramp = COLLECT_TRAMP.load(Ordering::Acquire);
    // Keep the Arc alive on our stack until collect_built_in_commands finishes iterating it.
    let _keep_alive = swap_in_combined_table(iter);
    // SAFETY: tramp is the original collect_built_in_commands entry; ABI passes iter in x0, sret in x8.
    unsafe { eq_call_collect_commands_tramp(tramp, iter, out) };
}

#[cfg(target_arch = "x86_64")]
type Collect = extern "C-unwind" fn(*mut u8, *mut BuiltInIterHead) -> *mut u8;

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn collect_detour(out: *mut u8, iter: *mut BuiltInIterHead) -> *mut u8 {
    let _keep_alive = swap_in_combined_table(iter);
    // SAFETY: set before the entry is patched.
    let original: Collect = unsafe { std::mem::transmute(COLLECT_TRAMP.load(Ordering::Acquire)) };
    original(out, iter)
}

#[cfg(target_arch = "x86_64")]
type Rewrite = extern "C-unwind" fn(*mut [usize; 4], *const u8, usize) -> *mut [usize; 4];

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn rewrite_detour(out: *mut [usize; 4], ptr: *const u8, len: usize) -> *mut [usize; 4] {
    // SAFETY: set before the entry is patched.
    let original: Rewrite = unsafe { std::mem::transmute(REWRITE_TRAMP.load(Ordering::Acquire)) };
    original(out, ptr, len);
    eq_rewrite_command_post(ptr, len, out);
    out
}

fn read_usize(image: &Image, addr: usize) -> Option<usize> {
    let bytes = image.read(addr, size_of::<usize>())?;
    Some(usize::from_ne_bytes(bytes.try_into().ok()?))
}

fn is_built_in_entry(image: &Image, addr: usize) -> bool {
    let Some(name_ptr) = read_usize(image, addr + 0x10) else {
        return false;
    };
    let Some(name_len) = read_usize(image, addr + 0x18) else {
        return false;
    };
    let Some(desc_key_ptr) = read_usize(image, addr + 0x20) else {
        return false;
    };
    let Some(desc_key_len) = read_usize(image, addr + 0x28) else {
        return false;
    };
    if !(1..=32).contains(&name_len) || !(4..=80).contains(&desc_key_len) {
        return false;
    }
    let Some(name) = image.read(name_ptr, name_len) else {
        return false;
    };
    let Some(desc_key) = image.read(desc_key_ptr, desc_key_len) else {
        return false;
    };
    name.iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && desc_key
            .iter()
            .all(|&b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

fn collectors(image: &Image, table_start: usize, table_end: usize) -> Vec<usize> {
    image
        .lea_refs(table_start)
        .into_iter()
        .filter_map(|site| {
            let (from, to) = image.function_bounds(site)?;
            if !flow::addresses(image, from, to)
                .iter()
                .any(|&(_, target)| target == table_end)
            {
                return None;
            }
            let (_, target) = image
                .branches(site, to, Callees::CODE_CALLS)
                .into_iter()
                .find(|(_, target)| !(from..to).contains(target))?;
            let (start, end) = image
                .function_bounds(target)
                .filter(|&(start, end)| start == target && end - start <= 0x20_000)?;
            let (mut stride, mut command_size) = (false, false);
            for insn in ops::code(image, start, end) {
                match insn.op {
                    Op::Add { imm, .. } => stride |= imm == BUILT_IN_STRIDE as i64,
                    Op::Immediate { value, .. } => command_size |= COMMAND_SIZES.contains(&(value as usize)),
                    Op::Store {
                        src: Operand::Imm(imm), ..
                    } => command_size |= COMMAND_SIZES.contains(&(imm as usize)),
                    _ => {}
                }
            }
            (stride && command_size).then_some(target)
        })
        .collect()
}

fn hookable(image: &Image, targets: &Targets) -> Result<(), String> {
    if image.arm64 {
        return Ok(());
    }
    arguments::forwards(image, targets.collect_fn, 2).map_err(|refusal| refusal.describe("collector"))
}

pub fn locate(image: &Image) -> Result<Targets, String> {
    // 1. Anchor on "COMMAND_SHRUG_DESCRIPTION" inside the static BUILT_IN_COMMANDS table. Some builds carry two copies.
    let shrug_entries: Vec<usize> = image
        .find(b"COMMAND_SHRUG_DESCRIPTION")
        .into_iter()
        .flat_map(|at| image.pointer_refs(at))
        .filter_map(|ptr_slot| ptr_slot.checked_sub(0x20))
        .filter(|&entry| is_built_in_entry(image, entry))
        .collect();
    if shrug_entries.is_empty() {
        return Err("COMMAND_SHRUG_DESCRIPTION entry not found".to_owned());
    }

    let mut found = Vec::new();
    for shrug_entry in shrug_entries {
        // 2. Walk backwards and forwards by stride 0x58 to recover exact table bounds.
        let mut table_start = shrug_entry;
        while let Some(prev) = table_start.checked_sub(BUILT_IN_STRIDE) {
            if is_built_in_entry(image, prev) {
                table_start = prev;
            } else {
                break;
            }
        }
        let mut table_end = shrug_entry + BUILT_IN_STRIDE;
        while is_built_in_entry(image, table_end) {
            table_end += BUILT_IN_STRIDE;
        }
        let span = table_end - table_start;
        if span < 5 * BUILT_IN_STRIDE {
            return Err(format!("BUILT_IN_COMMANDS table unexpectedly small ({span:#x})"));
        }

        // 3. Find callers referencing table_start that compute `table_start + span` and call `collect_built_in_commands`.
        found.extend(
            collectors(image, table_start, table_end)
                .into_iter()
                .map(|collect_fn| Targets {
                    table_start,
                    table_end,
                    collect_fn,
                }),
        );
    }
    found.sort_unstable_by_key(|targets| targets.collect_fn);
    found.dedup();
    let [targets] = found[..] else {
        return Err(format!(
            "collect_built_in_commands not unique ({} matches)",
            found.len()
        ));
    };
    Ok(targets)
}

/// Locate Phoenix's built-in command rewriter (`rewrite_built_in_command`), its `RawVec::try_allocate_in` callee and
/// the executor calling it, the one function writing the shrug and table flip faces that names no command.
pub fn locate_executor(image: &Image) -> Result<(usize, usize, usize), String> {
    let [shrug, flip, names, executor] = ["¯\\_(ツ)_/¯", "(╯°□°)╯︵ ┻━┻", "tableflip", "new_nick"].map(|needle| {
        image
            .find(needle.as_bytes())
            .into_iter()
            .flat_map(|at| image.lea_refs(at))
            .filter_map(|site| image.function_start(site))
            .collect::<BTreeSet<usize>>()
    });
    // Other callers inline a copy of the rewriter. Its own caller is the executor that names /nick's option.
    let hits: Vec<(usize, usize)> = shrug
        .intersection(&flip)
        .filter(|at| !names.contains(at))
        .filter_map(|&at| {
            image
                .callers(at)
                .into_iter()
                .filter_map(|site| image.function_start(site))
                .find(|caller| executor.contains(caller))
                .map(|caller| (at, caller))
        })
        .collect();
    let [(rewrite_fn, execute_fn)] = hits[..] else {
        return Err(format!("rewrite_built_in_command not unique ({} matches)", hits.len()));
    };

    let (start, end) = image
        .function_bounds(rewrite_fn)
        .ok_or("rewrite_built_in_command bounds missing")?;
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("rewrite_built_in_command"))?;
    // The allocator returns its Result through a hidden pointer, which takes the first argument register on x86.
    let skip = usize::from(flow::output_register(abi) == flow::argument_registers(abi)[0]);
    let mut allocs = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        let target = match insn.op {
            Op::Call(Target::Direct(target)) => Some(target),
            Op::Call(Target::Slot(slot)) => image.slot(slot, Slots::InCode),
            _ => None,
        };
        if let Some(target) = target
            && state.argument(skip + 2) == Value::Constant(1)
            && state.argument(skip + 3) == Value::Constant(1)
        {
            allocs.push(target);
        }
        ControlFlow::Continue(())
    });
    allocs.sort_unstable();
    allocs.dedup();
    let [try_alloc] = allocs[..] else {
        return Err(format!(
            "RawVec::try_allocate_in inside rewrite_built_in_command not unique ({} matches)",
            allocs.len()
        ));
    };
    Ok((rewrite_fn, try_alloc, execute_fn))
}

/// Locate the option converter built-in commands run each typed value through, and the offset of the option kind it
/// dispatches on. The executor's caller builds the typed options in the call right before the executor.
pub fn locate_converter(image: &Image, execute_fn: usize) -> Result<(usize, i64), String> {
    let runners: BTreeSet<usize> = image
        .callers(execute_fn)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    let [runner] = runners.iter().copied().collect::<Vec<_>>()[..] else {
        return Err(format!(
            "built-in command runner not unique ({} matches)",
            runners.len()
        ));
    };
    let calls = image.branches_of(runner, Callees::CODE_CALLS);
    let builder = calls
        .iter()
        .position(|&(_, target)| target == execute_fn)
        .and_then(|at| at.checked_sub(1))
        .map(|at| calls[at].1)
        .ok_or("typed option builder not found before the executor call")?;
    let (start, end) = image
        .function_bounds(builder)
        .ok_or("typed option builder bounds missing")?;
    let mut targets = BTreeSet::new();
    flow::walk::<()>(image, start, end, |insn, _| {
        match insn.op {
            Op::Call(Target::Direct(target)) => targets.insert(target),
            Op::Call(Target::Slot(slot)) => image
                .slot(slot, Slots::InCode)
                .is_some_and(|target| targets.insert(target)),
            _ => false,
        };
        ControlFlow::Continue(())
    });
    let mut found = Vec::new();
    for target in targets {
        let Some((start, end)) = image.function_bounds(target).filter(|&(start, _)| start == target) else {
            continue;
        };
        let code = ops::code(image, start, end);
        let mut offsets = BTreeSet::new();
        flow::walk_with_output::<()>(image, start, end, |insn, state| {
            if let Op::Load { mem, size: 1, .. } = insn.op
                && let Value::Loaded {
                    from: Holder::Argument(0),
                    offset,
                    ..
                } = state.load(mem, 0, 1)
                && let Some(at) = code.iter().position(|other| other.at == insn.at)
                && code[at + 1..].iter().take(5).any(|other| {
                    matches!(
                        other.op,
                        Op::Compare {
                            rhs: Operand::Imm(10),
                            ..
                        }
                    )
                })
            {
                offsets.insert(offset);
            }
            ControlFlow::Continue(())
        });
        if let [offset] = offsets.into_iter().collect::<Vec<_>>()[..] {
            found.push((target, offset));
        }
    }
    let [converter] = found[..] else {
        return Err(format!("option converter not unique ({} matches)", found.len()));
    };
    Ok(converter)
}

pub fn install(image: &Image) -> String {
    let targets = match locate(image) {
        Ok(found) => found,
        Err(err) => return format!("commands: {err}"),
    };
    if let Err(refusal) = hookable(image, &targets) {
        return format!("commands: {refusal}");
    }
    TABLE_START.store(targets.table_start, Ordering::Relaxed);
    TABLE_END.store(targets.table_end, Ordering::Relaxed);
    let native_count = (targets.table_end - targets.table_start) / BUILT_IN_STRIDE;
    #[cfg(target_arch = "aarch64")]
    let collect_detour = eq_collect_commands_entry as *const () as usize;
    #[cfg(target_arch = "x86_64")]
    let collect_detour = collect_detour as *const () as usize;
    // SAFETY: targets.collect_fn starts with a relocatable stack-frame prologue and matches
    // eq_collect_commands_entry's ARM64 ABI (x0 = &mut BuiltInIterHead, x8 = sret Vec<Command>), or on x86
    // collect_detour's (sret first, then &mut BuiltInIterHead).
    let collect_status = match unsafe { Hook::install(targets.collect_fn, collect_detour, &COLLECT_TRAMP) } {
        Ok(_) => format!(
            "commands: hooked built-in slash command collector at {:#x} ({native_count} native entries at {:#x})",
            targets.collect_fn, targets.table_start
        ),
        Err(err) => {
            log(&format!("commands: hook failed: {err}"));
            return format!("commands: hook failed: {err}");
        }
    };

    match locate_executor(image) {
        Ok((rewrite_fn, try_alloc, execute_fn)) => {
            if !image.arm64
                && let Err(refusal) = arguments::forwards(image, rewrite_fn, 3)
            {
                return format!("{collect_status}; executor {}", refusal.describe("rewriter"));
            }
            TRY_ALLOC_FN.store(try_alloc, Ordering::Relaxed);
            let execute_status = match arguments::forwards(image, execute_fn, 7) {
                Err(refusal) => refusal.describe("executor"),
                // SAFETY: `execute_fn` takes `(out, ctx, ctx, name ptr, name len, state, &Vec<TypedOption>)` as
                // plain C arguments on every platform, the result slot included, and returns nothing that is read.
                Ok(()) => {
                    match unsafe { Hook::install(execute_fn, execute_detour as *const () as usize, &EXECUTE_TRAMP) } {
                        Ok(h) => {
                            std::mem::forget(h);
                            format!("executor hooked at {:#x}", execute_fn - image.base)
                        }
                        Err(err) => format!("executor hook skipped: {err}"),
                    }
                }
            };
            let convert_status = match locate_converter(image, execute_fn) {
                _ if EXECUTE_TRAMP.load(Ordering::Acquire) == 0 => "attachments need the executor".to_owned(),
                Err(err) => format!("attachments skipped: {err}"),
                Ok((convert_fn, kind_offset)) => match arguments::forwards(image, convert_fn, 6) {
                    Err(refusal) => refusal.describe("option converter"),
                    Ok(()) => {
                        KIND_OFFSET.store(kind_offset as usize, Ordering::Relaxed);
                        #[cfg(target_arch = "aarch64")]
                        let convert_detour = eq_convert_option_entry as *const () as usize;
                        #[cfg(target_arch = "x86_64")]
                        let convert_detour = convert_detour as *const () as usize;
                        // SAFETY: `convert_fn` takes `(out, option, ptr, len, two more)`, the result slot in x8 on
                        // arm64 and first on x86, which the detour and its entry keep.
                        match unsafe { Hook::install(convert_fn, convert_detour, &CONVERT_TRAMP) } {
                            Ok(h) => {
                                std::mem::forget(h);
                                format!("option converter hooked at {:#x}", convert_fn - image.base)
                            }
                            Err(err) => format!("option converter hook skipped: {err}"),
                        }
                    }
                },
            };
            #[cfg(target_arch = "aarch64")]
            let rewrite_detour = eq_rewrite_command_entry as *const () as usize;
            #[cfg(target_arch = "x86_64")]
            let rewrite_detour = rewrite_detour as *const () as usize;
            // SAFETY: `rewrite_fn` has a standard 4-instruction frame prologue (zero PC-relative ops)
            // and takes `(x0: ptr, x1: len, x8: sret Option<(String, bool)>)`, or on x86 `(sret, ptr, len)`.
            match unsafe { Hook::install(rewrite_fn, rewrite_detour, &REWRITE_TRAMP) } {
                Ok(h) => {
                    std::mem::forget(h);
                    format!(
                        "{collect_status}; rewriter hooked at {:#x} (alloc={:#x}); {execute_status}; {convert_status}",
                        rewrite_fn - image.base,
                        try_alloc - image.base
                    )
                }
                Err(err) => {
                    format!("{collect_status}; rewriter hook skipped: {err}; {execute_status}; {convert_status}")
                }
            }
        }
        Err(err) => format!("{collect_status}; executor locate skipped: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Offset, Pins};

    #[test]
    fn locates_builtin_slash_command_collector() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let found = locate(&image).expect("commands locator should resolve");
            let count = (found.table_end - found.table_start) / BUILT_IN_STRIDE;
            assert!(count >= 10, "expected >= 10 built-in commands, got {count}");
            if !image.arm64 {
                arguments::forwards(&image, found.collect_fn, 2).expect("collector forwards its arguments");
            }
            let mut pins = Pins::open(&image, "commands.collector");
            pins.pin("table", Address(found.table_start - image.base));
            pins.pin("function", Address(found.collect_fn - image.base));
        }
    }

    #[test]
    fn locates_builtin_slash_command_executor() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let (rewrite_fn, try_alloc, execute_fn) =
                locate_executor(&image).expect("rewrite_built_in_command executor should resolve");
            if !image.arm64 {
                arguments::forwards(&image, rewrite_fn, 3).expect("rewriter forwards its arguments");
            }
            arguments::forwards(&image, execute_fn, 7).expect("executor forwards its arguments");
            let mut pins = Pins::open(&image, "commands.executor");
            pins.pin("function", Address(rewrite_fn - image.base));
            pins.pin("try_alloc", Address(try_alloc - image.base));
            pins.pin("execute", Address(execute_fn - image.base));
        }
    }

    #[test]
    fn locates_builtin_option_converter() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let (_, _, execute_fn) = locate_executor(&image).expect("rewrite_built_in_command executor should resolve");
            let (convert_fn, kind_offset) =
                locate_converter(&image, execute_fn).expect("option converter should resolve");
            arguments::forwards(&image, convert_fn, 6).expect("converter forwards its arguments");
            let mut pins = Pins::open(&image, "commands.converter");
            pins.pin("function", Address(convert_fn - image.base));
            pins.pin("kind_offset", Offset(kind_offset as usize));
        }
    }
}
