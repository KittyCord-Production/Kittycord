// Phoenix's send_message op copies the content into a CreateMessage inside its poll,
// before it builds the local echo, so a rewrite here shows up everywhere.
// See docs/re/messages.md.

use std::cell::Cell;
use std::ops::ControlFlow;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread::LocalKey;

use serde_json::{Value, json};

use crate::api::gateway::{self, Verdict};
use crate::api::rest;
use crate::log;
#[cfg(target_arch = "aarch64")]
use crate::utils::arm64;
use crate::utils::flow::{self, Holder};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image, Slots, Survivors, choose};
use crate::utils::intern::Interner;
use crate::utils::ops::{Op, Target};

static POLL: AtomicUsize = AtomicUsize::new(0);
static CREATE: AtomicUsize = AtomicUsize::new(0);
static CHANNEL: AtomicUsize = AtomicUsize::new(0);
static REPLY: AtomicUsize = AtomicUsize::new(0);
static TTS: AtomicUsize = AtomicUsize::new(0);
static STICKERS: AtomicUsize = AtomicUsize::new(0);
static OUTBOX: AtomicUsize = AtomicUsize::new(0);
static FLAG: AtomicUsize = AtomicUsize::new(0);
static FLAG_NAME: AtomicUsize = AtomicUsize::new(0);
static SEND_FAIL: AtomicU8 = AtomicU8::new(0);
static POST_CHANNEL: AtomicUsize = AtomicUsize::new(0);
static POST_NONCE: AtomicUsize = AtomicUsize::new(0);
static SEND_BYTES: AtomicUsize = AtomicUsize::new(0);
static LOCAL_DELETE: AtomicUsize = AtomicUsize::new(0);
static BODY: AtomicUsize = AtomicUsize::new(0);
static STATIC_BYTES: OnceLock<rest::StaticBytesVtable> = OnceLock::new();
static LAYOUT: OnceLock<&'static rest::Layout> = OnceLock::new();
static CANCELLED: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());

enum SendState {
    Pending,
    Running,
    Done {
        content: Option<String>,
        flags: Option<u64>,
    },
    Cancelled,
}

static NATIVE_SENDS: Mutex<Vec<(u64, u64, SendState)>> = Mutex::new(Vec::new());
static FLAGGED: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
const MOST_ROUTES: usize = 4096;
const MOST_ROUTE_BYTES: usize = 1 << 20;

static ROUTES: Interner = Interner::new("rewritten message routes", MOST_ROUTES, MOST_ROUTE_BYTES);

thread_local! {
    static FUTURE: Cell<usize> = const { Cell::new(0) };
    static POST: Cell<usize> = const { Cell::new(0) };
}

#[cfg(not(target_arch = "aarch64"))]
type Poll = extern "C-unwind" fn(usize, usize, usize) -> usize;
#[cfg(not(target_arch = "aarch64"))]
type Create = extern "C-unwind" fn(usize, *const u8, usize, u64) -> usize;
type Lookup = extern "C-unwind" fn(usize, usize) -> usize;

struct Restore(&'static LocalKey<Cell<usize>>, usize);

impl Drop for Restore {
    fn drop(&mut self) {
        self.0.set(self.1);
    }
}

#[cfg(not(target_arch = "aarch64"))]
extern "C-unwind" fn poll(out: usize, future: usize, cx: usize) -> usize {
    let original: Poll = unsafe { std::mem::transmute(POLL.load(Ordering::Acquire)) };
    let _restore = Restore(&FUTURE, FUTURE.replace(future));
    original(out, future, cx)
}

#[cfg(not(target_arch = "aarch64"))]
extern "C-unwind" fn create(out: usize, text: *const u8, len: usize, nonce: u64) -> usize {
    let original: Create = unsafe { std::mem::transmute(CREATE.load(Ordering::Acquire)) };
    let future = FUTURE.get();
    if future == 0 {
        return original(out, text, len, nonce);
    }
    // SAFETY: the op future outlives its poll, and the content is a &str.
    let (channel, content) = unsafe {
        let channel = ((future + CHANNEL.load(Ordering::Relaxed)) as *const u64).read_unaligned();
        let bytes = if len == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(text, len)
        };
        (channel, std::str::from_utf8(bytes).unwrap_or_default())
    };
    let mut data =
        json!({ "channelId": channel.to_string(), "content": content, "nonce": nonce.to_string(), "flags": 0 });
    if defer_send(channel, nonce, content) {
        return original(out, text, len, nonce);
    }
    unsafe { send_fields(future, channel, &mut data) };
    let verdict = catch_unwind(AssertUnwindSafe(|| gateway::local("equicord:send", data.to_string())));
    match verdict {
        Ok(Some(Verdict::Replace(json))) => {
            let message: Value = serde_json::from_str(&json).unwrap_or_default();
            // The poll sets the CreateMessage flags after this returns, so they are added to the POST body instead.
            let flags = message["flags"].as_u64().unwrap_or(0);
            if let (true, Ok(mut flagged)) = (flags != 0, FLAGGED.lock()) {
                if flagged.len() == 64 {
                    flagged.remove(0);
                }
                flagged.push((nonce, flags));
            }
            match message["content"].as_str() {
                Some(content) => original(out, content.as_ptr(), content.len(), nonce),
                None => original(out, text, len, nonce),
            }
        }
        Ok(Some(Verdict::Drop)) => {
            // The echo is built after this call, so the outbox fails the send instead.
            if let Ok(mut cancelled) = CANCELLED.lock() {
                if cancelled.len() == 64 {
                    cancelled.remove(0);
                }
                cancelled.push((channel, nonce));
            }
            log("messages: a plugin cancelled a send");
            original(out, text, len, nonce)
        }
        _ => original(out, text, len, nonce),
    }
}

// On AArch64, both `send::poll` and `CreateMessage::new` receive `out` (`sret`) in x8.
#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C-unwind" fn eq_messages_poll_entry() {
    core::arch::naked_asm!("mov x2, x8", "b {}", sym eq_messages_poll_detour);
}

#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C-unwind" fn eq_messages_create_entry() {
    core::arch::naked_asm!("mov x3, x8", "b {}", sym eq_messages_create_detour);
}

#[cfg(target_arch = "aarch64")]
extern "C-unwind" fn eq_messages_poll_detour(future: usize, cx: usize, out: *mut u8) -> arm64::Pair {
    let tramp = POLL.load(Ordering::Acquire);
    let _restore = Restore(&FUTURE, FUTURE.replace(future));
    // SAFETY: set before entry is patched, preserving x8 (`out`).
    unsafe { arm64::call_sret(tramp, out, [future, cx, 0, 0, 0, 0, 0, 0]) }
}

#[cfg(target_arch = "aarch64")]
extern "C-unwind" fn eq_messages_create_detour(text: *const u8, len: usize, nonce: u64, out: *mut u8) -> arm64::Pair {
    let tramp = CREATE.load(Ordering::Acquire);
    let call = |text: *const u8, len: usize| {
        // SAFETY: set before entry is patched, preserving x8 (`out`).
        unsafe { arm64::call_sret(tramp, out, [text as usize, len, nonce as usize, 0, 0, 0, 0, 0]) }
    };
    let future = FUTURE.get();
    if future == 0 {
        return call(text, len);
    }
    // SAFETY: the op future outlives its poll, and the content is a &str.
    let (channel, content) = unsafe {
        let channel = ((future + CHANNEL.load(Ordering::Relaxed)) as *const u64).read_unaligned();
        let bytes = if len == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(text, len)
        };
        (channel, std::str::from_utf8(bytes).unwrap_or_default())
    };
    let mut data =
        json!({ "channelId": channel.to_string(), "content": content, "nonce": nonce.to_string(), "flags": 0 });
    if defer_send(channel, nonce, content) {
        return call(text, len);
    }
    unsafe { send_fields(future, channel, &mut data) };
    let verdict = catch_unwind(AssertUnwindSafe(|| gateway::local("equicord:send", data.to_string())));
    match verdict {
        Ok(Some(Verdict::Replace(json))) => {
            let message: Value = serde_json::from_str(&json).unwrap_or_default();
            let flags = message["flags"].as_u64().unwrap_or(0);
            if let (true, Ok(mut flagged)) = (flags != 0, FLAGGED.lock()) {
                if flagged.len() == 64 {
                    flagged.remove(0);
                }
                flagged.push((nonce, flags));
            }
            match message["content"].as_str() {
                Some(content) => call(content.as_ptr(), content.len()),
                None => call(text, len),
            }
        }
        Ok(Some(Verdict::Drop)) => {
            if let Ok(mut cancelled) = CANCELLED.lock() {
                if cancelled.len() == 64 {
                    cancelled.remove(0);
                }
                cancelled.push((channel, nonce));
            }
            log("messages: a plugin cancelled a send");
            call(text, len)
        }
        _ => call(text, len),
    }
}

fn defer_send(channel: u64, nonce: u64, content: &str) -> bool {
    if LAYOUT.get().is_none() || !gateway::has_before("equicord:send") {
        return false;
    }
    let command = content
        .trim_start()
        .strip_prefix('/')
        .and_then(|text| text.split_whitespace().next())
        .is_some_and(crate::plugin_api::commands::has_command);
    let Ok(mut recent) = NATIVE_SENDS.lock() else {
        return false;
    };
    if recent.iter().any(|&(c, n, _)| (c, n) == (channel, nonce)) {
        return true;
    }
    if recent.len() == 256 {
        recent.remove(0);
    }
    let state = if command {
        SendState::Done {
            content: None,
            flags: None,
        }
    } else {
        SendState::Pending
    };
    recent.push((channel, nonce, state));
    !command
}

impl SendState {
    fn apply(&self, payload: &mut Value) -> ControlFlow<(), bool> {
        let Self::Done { content, flags } = self else {
            return ControlFlow::Break(());
        };
        if let Some(text) = content {
            payload["content"] = json!(text);
        }
        if let Some(bits) = flags {
            payload["flags"] = json!(bits);
        }
        ControlFlow::Continue(content.is_some() || flags.is_some())
    }
}

fn before_post(
    channel: u64,
    nonce: Option<u64>,
    payload: &mut Value,
    dispatch: impl FnOnce(Value) -> Option<Verdict>,
) -> ControlFlow<(), bool> {
    let has_files = payload["attachments"].as_array().is_some_and(|files| !files.is_empty());
    if let Some(nonce) = nonce {
        let Ok(mut recent) = NATIVE_SENDS.lock() else {
            return ControlFlow::Continue(false);
        };
        if let Some((_, _, state)) = recent.iter_mut().find(|(c, n, _)| (*c, *n) == (channel, nonce)) {
            if !matches!(state, SendState::Pending) {
                return state.apply(payload);
            }
            *state = SendState::Running;
        } else if has_files {
            if recent.len() == 256 {
                recent.remove(0);
            }
            recent.push((channel, nonce, SendState::Running));
        } else {
            return ControlFlow::Continue(false);
        }
    } else if !has_files {
        return ControlFlow::Continue(false);
    }
    let content = payload["content"].as_str().unwrap_or_default();
    let flags = payload["flags"].as_u64().unwrap_or_default();
    let data = json!({
        "channelId": channel.to_string(),
        "nonce": nonce.map(|n| n.to_string()).unwrap_or_else(|| payload["nonce"].as_str().unwrap_or_default().to_owned()),
        "content": content, "flags": flags, "tts": payload["tts"].as_bool().unwrap_or_default(),
        "stickerIds": payload["sticker_ids"], "messageReference": payload["message_reference"],
        "uploads": payload["attachments"],
        "validNonShortcutEmojis": payload["validNonShortcutEmojis"], "invalidEmojis": payload["invalidEmojis"],
    });
    let decision = match dispatch(data) {
        Some(Verdict::Drop) => SendState::Cancelled,
        Some(Verdict::Replace(next)) => {
            let next = serde_json::from_str::<Value>(&next).unwrap_or_default();
            SendState::Done {
                content: next["content"]
                    .as_str()
                    .filter(|&text| text != content)
                    .map(str::to_owned),
                flags: next["flags"].as_u64().filter(|&bits| bits != flags),
            }
        }
        _ => SendState::Done {
            content: None,
            flags: None,
        },
    };
    let result = decision.apply(payload);
    if let Some(nonce) = nonce
        && let Ok(mut recent) = NATIVE_SENDS.lock()
        && let Some((_, _, state)) = recent.iter_mut().find(|(c, n, _)| (*c, *n) == (channel, nonce))
    {
        *state = decision;
    }
    result
}

unsafe fn send_fields(future: usize, channel: u64, data: &mut Value) {
    let read = |at: usize| unsafe { ((future + at) as *const u64).read_unaligned() };
    let (reply, tts, stickers) = (
        REPLY.load(Ordering::Acquire),
        TTS.load(Ordering::Relaxed),
        STICKERS.load(Ordering::Relaxed),
    );
    if reply == 0 {
        return;
    }
    data["tts"] = (unsafe { *((future + tts) as *const u8) } == 1).into();
    let (pointer, count) = (read(stickers) as *const u64, read(stickers + 8) as usize);
    let ids = if count == 0
        || count > 16
        || pointer.is_null()
        || !pointer.is_aligned()
        || read(stickers - 8) < count as u64
    {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(pointer, count) }
    };
    data["stickerIds"] = ids.iter().map(|id| id.to_string()).collect();
    if unsafe { ((future + reply - 8) as *const u32).read_unaligned() } == 1 {
        data["messageReference"] = json!({ "channel_id": channel.to_string(), "message_id": read(reply).to_string() });
    }
}

extern "C-unwind" fn post(future: usize, cx: usize) -> usize {
    let original: Lookup = unsafe { std::mem::transmute(OUTBOX.load(Ordering::Acquire)) };
    let _restore = Restore(&POST, POST.replace(future));
    original(future, cx)
}

// Answering "send_fail_100" makes the outbox fail the POST with Phoenix's own error.
extern "C-unwind" fn flag(client: usize, index: usize) -> usize {
    let original: Lookup = unsafe { std::mem::transmute(FLAG.load(Ordering::Acquire)) };
    if index as u8 == SEND_FAIL.load(Ordering::Relaxed) && cancelled_post() {
        return 1;
    }
    original(client, index)
}

extern "C-unwind" fn named_flag(map: usize, key: usize, len: usize) -> usize {
    static ENABLED: u8 = 1;
    if key == FLAG_NAME.load(Ordering::Relaxed) && len == b"send_fail_100".len() && cancelled_post() {
        return &raw const ENABLED as usize;
    }
    let original: extern "C-unwind" fn(usize, usize, usize) -> usize =
        unsafe { std::mem::transmute(FLAG.load(Ordering::Acquire)) };
    original(map, key, len)
}

fn cancelled_post() -> bool {
    let future = POST.get();
    if future == 0 {
        return false;
    }
    // SAFETY: the outbox future outlives its poll.
    let target = unsafe {
        let read = |at: &AtomicUsize| ((future + at.load(Ordering::Relaxed)) as *const u64).read_unaligned();
        (read(&POST_CHANNEL), read(&POST_NONCE))
    };
    if CANCELLED.lock().is_ok_and(|cancelled| cancelled.contains(&target)) {
        log("messages: blocked a cancelled send");
        return true;
    }
    false
}

#[cfg(all(windows, target_arch = "x86_64"))]
unsafe extern "C" {
    fn eq_send_bytes();
}

// send_bytes returns a fat pointer in rax:rdx and takes stack arguments, so the
// detour is a shim: it returns the cancelled future or tail jumps to the original.
#[cfg(all(windows, target_arch = "x86_64"))]
core::arch::global_asm!(
    ".globl eq_send_bytes",
    ".p2align 4",
    "eq_send_bytes:",
    "    push rcx",
    "    push rdx",
    "    push r8",
    "    push r9",
    "    sub rsp, 0x58",
    "    mov rax, [rsp + 0xa0]",
    "    mov [rsp + 0x20], rax",
    "    mov rax, [rsp + 0xa8]",
    "    mov [rsp + 0x28], rax",
    "    lea rax, [rsp + 0x40]",
    "    mov [rsp + 0x30], rax",
    "    mov qword ptr [rsp + 0x38], 0",
    "    call {edit}",
    "    test al, al",
    "    jnz 2f",
    "    add rsp, 0x58",
    "    pop r9",
    "    pop r8",
    "    pop rdx",
    "    pop rcx",
    "    jmp qword ptr [rip + {original}]",
    "2:",
    "    mov rax, [rsp + 0x40]",
    "    mov rdx, [rsp + 0x48]",
    "    add rsp, 0x78",
    "    ret",
    edit = sym edit,
    original = sym SEND_BYTES,
);

#[cfg(target_arch = "aarch64")]
use arm64::Pair;
#[cfg(all(target_arch = "x86_64", target_os = "macos"))]
use rest::Pair;

#[cfg(any(target_arch = "aarch64", target_os = "macos"))]
unsafe extern "C-unwind" fn eq_send_bytes(
    client: usize,
    method: *const u8,
    route: *const u8,
    len: usize,
    body: *const u64,
    options: *mut u64,
) -> Pair {
    let mut path = [route as usize, len];
    let mut refused = [0; 2];
    if edit(client, method, route, len, body, options, &mut refused, &mut path) {
        return Pair(refused[0], refused[1]);
    }
    let send: extern "C-unwind" fn(usize, *const u8, usize, usize, *const u64, *mut u64) -> Pair =
        unsafe { std::mem::transmute(SEND_BYTES.load(Ordering::Acquire)) };
    send(client, method, path[0], path[1], body, options)
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
unsafe extern "C-unwind" fn eq_send_bytes(
    out: *mut [usize; 3],
    client: usize,
    method: *const u8,
    route: *const u8,
    len: usize,
    body: *const u64,
    options: *mut u64,
) -> *mut [usize; 3] {
    let mut path = [route as usize, len];
    let mut refused = [0; 2];
    let cancel = edit(client, method, route, len, body, options, &mut refused, &mut path);
    let send: extern "C-unwind" fn(
        *mut [usize; 3],
        usize,
        *const u8,
        usize,
        usize,
        *const u64,
        *mut u64,
    ) -> *mut [usize; 3] = unsafe { std::mem::transmute(SEND_BYTES.load(Ordering::Acquire)) };
    send(out, client, method, path[0], path[1], body, options);
    if cancel {
        unsafe {
            rest::drop_future(&mut Some([(*out)[0], (*out)[1]]));
            [(*out)[0], (*out)[1]] = refused;
        }
    }
    out
}

#[repr(C)]
struct RefusedPoll([u64; 4]);

// Box<dyn Future> for send_bytes. Size 0 so Phoenix never frees it.
#[repr(C)]
struct FutureVtable {
    drop: extern "C" fn(usize),
    size: usize,
    align: usize,
    poll: unsafe extern "C" fn(usize, usize) -> RefusedPoll,
}

extern "C" fn keep(_: usize) {}

// Ready(Err) with the error variant that only holds a String. Capacity 0 is never freed.
// Returning a 32-byte #[repr(C)] struct by value uses indirect sret in x8 on AArch64 and
// arg0 on x86_64, matching Phoenix's `Poll<Result<..., Error>>` ABI without touching `self`.
unsafe extern "C" fn refuse(_: usize, _: usize) -> RefusedPoll {
    const REASON: &str = "Cancelled by a plugin";
    RefusedPoll([2, 0, REASON.as_ptr() as u64, REASON.len() as u64])
}

static REFUSED: FutureVtable = FutureVtable {
    drop: keep,
    size: 0,
    align: 8,
    poll: refuse,
};

const GET_METHOD: u8 = 1;
const POST_METHOD: u8 = 2;
const PUT_METHOD: u8 = 3;
const DELETE_METHOD: u8 = 4;
const PATCH: u8 = 8;
const JSON_TYPE: &str = "application/json";

fn method_name(code: u8) -> Option<&'static str> {
    match code {
        GET_METHOD => Some("GET"),
        POST_METHOD => Some("POST"),
        PUT_METHOD => Some("PUT"),
        DELETE_METHOD => Some("DELETE"),
        PATCH => Some("PATCH"),
        _ => None,
    }
}

extern "C" fn edit(
    _client: usize,
    method: *const u8,
    route: *const u8,
    len: usize,
    body: *const u64,
    options: *mut u64,
    out: *mut [usize; 2],
    route_slot: *mut [usize; 2],
) -> bool {
    // SAFETY: send_bytes gets a Method, a borrowed route, an optional &Value and
    // options of the checked layout's size that live in the caller's future.
    catch_unwind(AssertUnwindSafe(|| unsafe {
        let (Some(layout), Some(&static_bytes)) = (LAYOUT.get(), STATIC_BYTES.get()) else {
            return false;
        };
        let method_code = *method;
        let sending = method_code == POST_METHOD;
        let has_rest_hook = gateway::has_before("equicord:rest-before");
        let typed = |at: usize| *options.add(at / 8) != u64::MAX;
        let custom_body = typed(layout.content_type) || layout.parts_content_type.is_some_and(typed);

        let has_send_hook = sending && gateway::has_before("equicord:send");
        if !has_rest_hook {
            if body.is_null() || (!sending && method_code != PATCH) || custom_body {
                return false;
            }
            let has_flagged = FLAGGED.lock().is_ok_and(|flagged| !flagged.is_empty());
            let has_cancelled = CANCELLED.lock().is_ok_and(|cancelled| !cancelled.is_empty());
            if sending && !has_send_hook && !has_flagged && !has_cancelled {
                return false;
            }
        }

        let route = std::str::from_utf8(std::slice::from_raw_parts(route, len)).unwrap_or_default();
        let message_route = route.strip_prefix("/channels/").and_then(|ids| match method_code {
            POST_METHOD => Some((ids.strip_suffix("/messages")?, None)),
            PATCH => ids
                .split_once("/messages/")
                .map(|(channel, message)| (channel, Some(message))),
            _ => None,
        });
        let valid_message_route = message_route.filter(|&(channel, message)| {
            ![Some(channel), message]
                .into_iter()
                .flatten()
                .any(|id| id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()))
        });
        if !has_rest_hook && valid_message_route.is_none() {
            return false;
        }

        let mut json: Option<Value> = None;
        if !body.is_null() && !custom_body {
            let mut built = [0u64; 13];
            let defaults = rest::defaults(layout);
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                BODY.load(Ordering::Relaxed),
                built.as_mut_ptr().cast(),
                [body as usize, defaults.as_ptr() as usize, 0, 0, 0, 0, 0, 0],
            );
            #[cfg(not(target_arch = "aarch64"))]
            {
                let build: extern "C-unwind" fn(*mut u64, *const u64, *const u64) =
                    std::mem::transmute(BODY.load(Ordering::Relaxed));
                build(built.as_mut_ptr(), body, defaults.as_ptr());
            }
            if built[0] == u64::MAX && built[1] == 1 {
                json = serde_json::from_str(&rest::take_bytes(built.as_mut_ptr().add(2))).ok();
            }
        }

        let mut dirty = false;

        // Refuse any POST /channels/<id>/messages cancelled by onBeforeMessageSend / commands
        // and apply any flags queued by onBeforeMessageSend.
        if let (Some((ch_str, None)), Some(ref mut payload)) = (valid_message_route, json.as_mut()) {
            let nonce = payload["nonce"]
                .as_u64()
                .or_else(|| payload["nonce"].as_str()?.parse().ok());
            let ch_u64 = ch_str.parse::<u64>().ok();
            if has_send_hook && let Some(channel) = ch_u64 {
                match before_post(channel, nonce, payload, |data| gateway::local("equicord:send", data.to_string())) {
                    ControlFlow::Break(()) => {
                        out.write([&REFUSED as *const FutureVtable as usize; 2]);
                        return true;
                    }
                    ControlFlow::Continue(changed) => dirty |= changed,
                }
            }
            let is_cancelled = CANCELLED.lock().is_ok_and(|cancelled| {
                cancelled
                    .iter()
                    .any(|&(c, n)| Some(n) == nonce && (ch_u64.is_none() || Some(c) == ch_u64))
            });
            if is_cancelled {
                log("messages: refused cancelled send at HTTP layer");
                out.write([&REFUSED as *const FutureVtable as usize; 2]);
                return true;
            }
            let flags = FLAGGED.lock().ok().and_then(|mut flagged| {
                let at = flagged.iter().position(|&(other, _)| Some(other) == nonce)?;
                Some(flagged.remove(at).1)
            });
            if let Some(flags) = flags {
                payload["flags"] = (payload["flags"].as_u64().unwrap_or(0) | flags).into();
                dirty = true;
            }
        }

        // Run generic onBeforeRestRequest interceptors.
        if has_rest_hook && let Some(name) = method_name(method_code) {
            let data = json!({
                "method": name,
                "url": route,
                "body": json.as_ref().unwrap_or(&Value::Null),
            });
            match gateway::local("equicord:rest-before", data.to_string()) {
                Some(Verdict::Drop) => {
                    log(&format!("rest: a plugin cancelled {name} {route}"));
                    out.write([&REFUSED as *const FutureVtable as usize; 2]);
                    return true;
                }
                Some(Verdict::Replace(next)) => {
                    let next: Value = serde_json::from_str(&next).unwrap_or_default();
                    if !next["body"].is_null() && json.as_ref() != Some(&next["body"]) {
                        json = Some(next["body"].clone());
                        dirty = true;
                    }
                    if !route_slot.is_null()
                        && let Some(new_url) = next["url"]
                            .as_str()
                            .filter(|u| u.starts_with('/') && u.len() <= 4096 && *u != route)
                        && let Ok(interned) = ROUTES.get(new_url)
                    {
                        route_slot.write([interned.as_ptr() as usize, interned.len()]);
                    }
                }
                _ => {}
            }
        }

        // Run message edit interceptors for PATCH /channels/<id>/messages/<msg_id>.
        if let (Some((channel, Some(message))), Some(ref mut payload)) = (valid_message_route, json.as_mut())
            && let Some(content) = payload["content"].as_str().map(str::to_owned)
        {
            let data = json!({ "channelId": channel, "messageId": message, "content": content,
                "validNonShortcutEmojis": payload["validNonShortcutEmojis"], "invalidEmojis": payload["invalidEmojis"] });
            match gateway::local("equicord:edit", data.to_string()) {
                Some(Verdict::Drop) => {
                    log("messages: a plugin cancelled an edit");
                    out.write([&REFUSED as *const FutureVtable as usize; 2]);
                    return true;
                }
                Some(Verdict::Replace(next)) => {
                    let next: Value = serde_json::from_str(&next).unwrap_or_default();
                    if let Some(next) = next["content"].as_str().filter(|next| *next != content) {
                        payload["content"] = next.into();
                        dirty = true;
                    }
                }
                _ => {}
            }
        }

        if dirty
            && !custom_body
            && let Some(payload) = json
        {
            let body = payload.to_string().into_bytes();
            let options = std::slice::from_raw_parts_mut(options, layout.size / 8);
            rest::put_body(options, layout, JSON_TYPE, body, static_bytes);
        }
        false
    }))
    .unwrap_or(false)
}

// Of the poll's callees only CreateMessage::new loads "unknown", its default mobile_network_type.
fn create_fn(image: &Image, (start, end): (usize, usize)) -> Result<usize, String> {
    let mut found: Vec<usize> = image
        .branches(start, end, Callees::DIRECT_AND_SLOT_CALLS)
        .into_iter()
        .filter_map(|(_, target)| image.function_bounds(target).filter(|&(from, _)| from == target))
        .filter(|&(from, to)| {
            flow::addresses(image, from, to)
                .into_iter()
                .any(|(_, addr)| image.read(addr, 7) == Some(&b"unknown"[..]))
        })
        .map(|(from, _)| from)
        .collect();
    found.sort_unstable();
    found.dedup();
    let [target] = found[..] else {
        return Err(format!(
            "messages: CreateMessage::new not unique ({} matches)",
            found.len()
        ));
    };
    Ok(target)
}

// The channel id is the future field passed beside a pointer into the message: the field_offsets call
// whose first argument is an offset of the future and whose second argument is a field of the future.
fn channel_offset(image: &Image, (start, end): (usize, usize)) -> Result<usize, String> {
    let mut found = Vec::new();
    flow::walk_with_output::<()>(image, start, end, |insn, state| {
        if let Op::Call(_) = insn.op
            && matches!(
                state.argument(0),
                flow::Value::Offset {
                    from: Holder::Argument(0),
                    ..
                }
            )
            && let flow::Value::Loaded {
                from: Holder::Argument(0),
                offset: at @ 0..,
                size: 8,
            } = state.argument(1)
        {
            found.push(at as usize);
        }
        ControlFlow::Continue(())
    });
    found.sort_unstable();
    found.dedup();
    match found[..] {
        [channel] => Ok(channel),
        _ => Err(format!(
            "messages: channel id offset not unique ({} matches)",
            found.len()
        )),
    }
}

fn field_offsets(image: &Image, (start, end): (usize, usize), channel: usize) -> Result<(usize, usize, usize), String> {
    let mut found = (None, None, None);
    let mut message = 0;
    let mut last_byte = None;
    let mut loaded = Vec::new();
    let mut dropped = Vec::new();
    let mut lengths = Vec::new();
    let field = |value: flow::Value, size| match value {
        flow::Value::Loaded {
            from: Holder::Argument(0),
            offset: at @ 0..,
            size: read,
        } if read == size => Some(at as usize),
        _ => None,
    };
    flow::walk_with_output::<()>(image, start, end, |insn, state| {
        if let Op::Load { mem, size: 1, .. } = insn.op {
            last_byte = field(state.load(mem, 0, 1), 1).or(last_byte);
        }
        if let Some(test) = state.test(insn) {
            last_byte = field(test.lhs, 1).or(last_byte);
            lengths.extend(field(test.lhs, 8));
        }
        let Op::Call(_) = insn.op else {
            return ControlFlow::Continue(());
        };
        let on_channel = field(state.argument(1), 8) == Some(channel);
        if on_channel && found.1.is_none() {
            found.1 = last_byte;
        }
        if on_channel
            && found.0.is_none()
            && let flow::Value::Offset {
                from: Holder::Argument(0),
                offset: at @ 0..,
            } = state.argument(0)
        {
            message = at as usize;
            found.0 = (2..6)
                .filter_map(|n| field(state.argument(n), 8))
                .find(|&at| at != channel);
        }
        loaded.extend((0..6).filter_map(|n| field(state.argument(n), 8)));
        if let flow::Value::Offset {
            from: Holder::Argument(0),
            offset: at @ 0..,
        } = state.argument(0)
        {
            dropped.push(at as usize);
        }
        ControlFlow::Continue(())
    });
    let mut stickers: Vec<usize> = loaded
        .into_iter()
        .filter(|&at| at != channel && at < message && at.checked_sub(8).is_some_and(|start| dropped.contains(&start)))
        .collect();
    stickers.sort_unstable();
    stickers.dedup();
    if stickers.len() > 1 {
        stickers.retain(|at| lengths.contains(&(at + 8)));
    }
    found.2 = match stickers[..] {
        [at] => Some(at),
        _ => None,
    };
    match found {
        (Some(reply), Some(tts), Some(stickers)) if reply >= 8 && stickers >= 8 => Ok((reply, tts, stickers)),
        _ => Err(format!(
            "messages: send fields missing (reply, tts, stickers: {found:x?})"
        )),
    }
}

fn locate(image: &Image) -> Result<(usize, usize, usize), String> {
    let uploads = crate::patches::locate::functions_referencing(image, b"libdiscord-ops-uploads isn't linked");
    image
        .choose_in_file(&[b"messages.rs"], 79, Survivors::One, |bounds| {
            if !uploads.contains(&bounds.0) {
                return Err(format!("{:#x} does not reference the uploads library", bounds.0));
            }
            Ok((bounds.0, create_fn(image, bounds)?, channel_offset(image, bounds)?))
        })
        .named("messages: send poll")
}

#[derive(Debug, PartialEq)]
enum FlagKey {
    Index(u8),
    Name(usize),
}

// The fault flag lookups load a name table with "send_fail_100" at some index, the nearest table start
// below the name's slot that code loads. The POST poll is the caller that passes that index as
// `mov rcx, [fut+client]; mov dl, index`. It later passes the client, channel id and nonce in rcx,
// rdx and r8, loaded from the future in that order.
fn outbox(image: &Image) -> Result<(usize, usize, FlagKey, usize, usize), String> {
    let names = image.find(b"send_fail_100");
    if names.is_empty() {
        return Err("messages: send_fail_100 not found".to_owned());
    }
    let mut direct: Vec<_> = names
        .iter()
        .flat_map(|&name| image.lea_refs(name))
        .filter_map(|site| image.function_bounds(site))
        .collect();
    direct.sort_unstable();
    direct.dedup();
    if !direct.is_empty()
        && let Ok(found) = choose(direct, Survivors::One, |bounds| post_poll(image, bounds, &names))
            .named("messages: named outbox poll")
    {
        return Ok(found);
    }
    let mut lookups: Vec<usize> = names
        .iter()
        .flat_map(|&name| image.pointer_refs(name))
        .filter_map(|slot| {
            (0..=usize::from(u8::MAX))
                .map_while(|index| slot.checked_sub(8 * index))
                .map(|table| image.lea_refs(table))
                .find(|loads| !loads.is_empty())
        })
        .flatten()
        .filter_map(|site| image.function_start(site))
        .collect();
    lookups.sort_unstable();
    lookups.dedup();
    let mut callers: Vec<(usize, usize)> = lookups
        .into_iter()
        .flat_map(|lookup| image.callers(lookup))
        .filter_map(|site| image.function_bounds(site))
        .collect();
    callers.sort_unstable();
    callers.dedup();
    choose(callers, Survivors::One, |bounds| post_poll(image, bounds, &names)).named("messages: outbox poll")
}

fn post_poll(
    image: &Image,
    (start, end): (usize, usize),
    names: &[usize],
) -> Result<(usize, usize, FlagKey, usize, usize), String> {
    let mut source = None;
    let mut named = None;
    let (lookup, index, future, client) = flow::walk(image, start, end, |insn, state| {
        if let Some((lookup, key, client)) = named
            && let Op::Load { mem, size: 1, .. } = insn.op
            && state.load(mem, 0, 1)
                == (flow::Value::Loaded {
                    from: Holder::Returned(Some(lookup)),
                    offset: 0,
                    size: 1,
                })
        {
            return ControlFlow::Break((lookup, FlagKey::Name(key), Holder::Argument(0), client));
        }
        let lookup = match insn.op {
            Op::Call(Target::Direct(at)) => at,
            Op::Call(Target::Slot(slot)) => {
                let Some(at) = image.slot(slot, Slots::InCode) else {
                    return ControlFlow::Continue(());
                };
                at
            }
            _ => return ControlFlow::Continue(()),
        };
        named = None;
        if let (flow::Value::Address(key), flow::Value::Constant(13)) = (state.argument(1), state.argument(2))
            && names.contains(&key)
            && let Some((at, client)) = source
            && insn.at.saturating_sub(at) < 128
        {
            named = Some((lookup, key, client));
        }
        if let flow::Value::Loaded {
            from: Holder::Argument(0),
            offset: client @ 0..,
            size: 8,
        } = state.argument(if image.arm64 { 1 } else { 2 })
        {
            source = Some((insn.at, client));
        }
        let (
            flow::Value::Constant(index @ 0..=0xff),
            flow::Value::Loaded {
                from,
                offset: client @ 0..,
                size: 8,
            },
        ) = (state.argument(1), state.argument(0))
        else {
            return ControlFlow::Continue(());
        };
        let names_it = image.function_bounds(lookup).is_some_and(|(from, to)| {
            from == lookup
                && flow::addresses(image, from, to).into_iter().any(|(_, table)| {
                    image
                        .read_uint(table + 8 * index as usize, 8)
                        .is_some_and(|word| names.contains(&word))
                })
        });
        if names_it {
            return ControlFlow::Break((lookup, FlagKey::Index(index as u8), from, client));
        }
        ControlFlow::Continue(())
    })
    .ok_or("messages: send_fail_100 lookup not found")?;
    let (channel, nonce) = flow::walk(image, start, end, |insn, state| {
        if let Op::Call(_) = insn.op
            && let flow::Value::Loaded { from, offset, size: 8 } = state.argument(0)
            && offset == client
            && let (
                flow::Value::Loaded {
                    from: channel_from,
                    offset: channel @ 0..,
                    size: 8,
                },
                flow::Value::Loaded {
                    from: nonce_from,
                    offset: nonce @ 0..,
                    size: 8,
                },
            ) = (state.argument(1), state.argument(2))
            && channel_from == from
            && nonce_from == from
            && (from == future
                || (image.arm64 && matches!(index, FlagKey::Name(_)) && channel == client + 8 && nonce == channel + 8))
        {
            return ControlFlow::Break((channel as usize, nonce as usize));
        }
        ControlFlow::Continue(())
    })
    .ok_or("messages: outbox channel and nonce offsets missing")?;
    Ok((start, lookup, index, channel, nonce))
}

extern "C-unwind" fn local_delete_detour(client: usize, channel_id: u64, message_id: u64) {
    let keep = catch_unwind(AssertUnwindSafe(|| {
        let data = json!({
            "channelId": channel_id.to_string(),
            "id": message_id.to_string(),
        });
        matches!(
            gateway::local("equicord:local-message-delete", data.to_string()),
            Some(Verdict::Drop)
        )
    }))
    .unwrap_or(false);
    if keep {
        return;
    }
    let original: extern "C-unwind" fn(usize, u64, u64) =
        unsafe { std::mem::transmute(LOCAL_DELETE.load(Ordering::Acquire)) };
    original(client, channel_id, message_id);
}

// Locate Phoenix's `Client::delete_message_locally(client, channel_id, message_id)` called
// by the `delete_message` op right after `DELETE /channels/{id}/messages/{id}` completes.
// Zero hex byte patterns: anchors on the `/channels/.../messages/` route string, finds the
// enclosing op function that passes a pointer to `DELETE_METHOD` (4) as argument 1, and resolves its
// repeated local-delete callee.
pub(crate) fn locate_local_delete(image: &Image) -> Result<usize, String> {
    let mut route_addrs = Vec::new();
    for at in image.find(b"/messages/") {
        // Check if `/channels/` immediately precedes `/messages/` (e.g. `\x0a/channels/\x0a/messages/`).
        let base = at.saturating_sub(16);
        let Some(window) = image.read(base, (at - base) + 10) else {
            continue;
        };
        if let Some(ch_pos) = window.windows(10).position(|w| w == b"/channels/") {
            let start = base + ch_pos;
            route_addrs.push(start);
            if start > 0 {
                route_addrs.push(start - 1);
            }
        }
    }
    route_addrs.sort_unstable();
    route_addrs.dedup();

    let mut delete_polls = Vec::new();
    for addr in route_addrs {
        for site in image.lea_refs(addr) {
            let Some((from, to)) = image.function_bounds(site) else {
                continue;
            };
            // Newer builds build the method on the stack instead of pointing at a static byte.
            let has_delete_method = flow::walk(image, from, to, |insn, state| {
                let Op::Call(_) = insn.op else {
                    return ControlFlow::Continue(());
                };
                let method = match state.argument(1) {
                    flow::Value::Address(at) => image.read(at, 1).map(|byte| byte[0]),
                    pointer => match state.pointee(pointer) {
                        flow::Value::Constant(value) => Some(value as u8),
                        _ => None,
                    },
                };
                match method {
                    Some(DELETE_METHOD) => ControlFlow::Break(()),
                    _ => ControlFlow::Continue(()),
                }
            })
            .is_some();
            if has_delete_method {
                delete_polls.push((from, to));
            }
        }
    }
    delete_polls.sort_unstable();
    delete_polls.dedup();
    if delete_polls.is_empty() {
        return Err("messages: delete_message op not found".to_owned());
    }

    let mut candidates = Vec::new();
    // Older builds call it twice from one op, 978c6be8 once from each of several delete ops.
    let mut counts = std::collections::HashMap::<usize, usize>::new();
    for (from, to) in delete_polls {
        for (_, target) in image.branches(from, to, Callees::DIRECT_AND_SLOT_CALLS) {
            *counts.entry(target).or_insert(0) += 1;
        }
    }
    for (callee, count) in counts {
        if count < 2 {
            continue;
        }
        let Some((cs, ce)) = image.function_bounds(callee) else {
            continue;
        };
        if cs != callee || !(0x80..=0x240).contains(&(ce - cs)) {
            continue;
        }
        let mut stored = Vec::new();
        flow::walk::<()>(image, cs, ce, |insn, state| {
            if let Op::Store { src, .. } = insn.op
                && let flow::Value::Constant(value) = state.operand(src)
            {
                stored.push(value);
            }
            ControlFlow::Continue(())
        });
        if stored.contains(&0xb)
            && stored.contains(&9)
            && image.branches(cs, ce, Callees::DIRECT_AND_SLOT_CALLS).len() >= 4
        {
            candidates.push(callee);
        }
    }
    candidates.sort_unstable();
    candidates.dedup();
    // Newer builds also inline it into a copy that then announces the delete, which calls more.
    let calls = |at: usize| super::locate::external_callees_of(image, at);
    let plain: Vec<usize> = candidates
        .iter()
        .copied()
        .filter(|&at| {
            candidates
                .iter()
                .all(|&other| calls(at).iter().all(|callee| calls(other).contains(callee)))
        })
        .collect();
    match plain[..] {
        [target] => {
            crate::utils::arguments::forwards(image, target, 3)
                .map_err(|error| error.describe("delete_message_locally"))?;
            Ok(target)
        }
        _ => Err(format!(
            "messages: delete_message_locally not unique ({} matches)",
            candidates.len()
        )),
    }
}

pub fn install(image: &Image) -> String {
    let (poll_at, create_at, channel) = match locate(image) {
        Ok(found) => found,
        Err(err) => return err,
    };
    let native = match rest::resolved(image) {
        Ok(native) => native,
        Err(err) => return format!("messages: {err}"),
    };
    CHANNEL.store(channel, Ordering::Relaxed);
    if let Some(bounds) = image.function_bounds(poll_at) {
        match field_offsets(image, bounds, channel) {
            Ok((reply, tts, stickers)) => {
                TTS.store(tts, Ordering::Relaxed);
                STICKERS.store(stickers, Ordering::Relaxed);
                REPLY.store(reply, Ordering::Release);
            }
            Err(error) => log(&error),
        }
    }
    BODY.store(native.body, Ordering::Relaxed);
    let _ = STATIC_BYTES.set(native.static_bytes);
    #[cfg(not(target_arch = "aarch64"))]
    let (create_entry, poll_entry) = (create as *const () as usize, poll as *const () as usize);
    #[cfg(target_arch = "aarch64")]
    let (create_entry, poll_entry) = (
        eq_messages_create_entry as *const () as usize,
        eq_messages_poll_entry as *const () as usize,
    );
    let mut hooks = vec![(create_at, create_entry, &CREATE), (poll_at, poll_entry, &POLL)];
    let edits = native.layout();
    let cancellation = match outbox(image) {
        Ok((post_at, flag_at, send_fail, post_channel, post_nonce)) => {
            let detour = match send_fail {
                FlagKey::Index(index) => {
                    SEND_FAIL.store(index, Ordering::Relaxed);
                    flag as *const () as usize
                }
                FlagKey::Name(name) => {
                    FLAG_NAME.store(name, Ordering::Relaxed);
                    named_flag as *const () as usize
                }
            };
            POST_CHANNEL.store(post_channel, Ordering::Relaxed);
            POST_NONCE.store(post_nonce, Ordering::Relaxed);
            hooks.push((flag_at, detour, &FLAG));
            hooks.push((post_at, post as *const () as usize, &OUTBOX));
            format!("outbox at {post_at:#x} and {flag_at:#x}")
        }
        Err(err) if edits.is_ok() => format!("only JSON sends can be cancelled at HTTP level ({err})"),
        Err(err) => return err,
    };
    if let Ok(layout) = edits {
        let _ = LAYOUT.set(layout);
        hooks.push((native.send_bytes, eq_send_bytes as *const () as usize, &SEND_BYTES));
    }
    let local_delete = locate_local_delete(image).ok();
    if let Some(addr) = local_delete {
        hooks.push((addr, local_delete_detour as *const () as usize, &LOCAL_DELETE));
    }
    // SAFETY: each target starts a function with the ABI of its detour, and this runs before Phoenix has a thread.
    if let Err((_, err)) = unsafe { Hook::install_all(&hooks) } {
        return format!("messages: {err}");
    }
    let del_suffix = local_delete
        .map(|a| format!(" (local_delete={:#x})", a - image.base))
        .unwrap_or_default();
    match edits {
        Ok(_) => format!(
            "messages: hooked at {poll_at:#x}, {create_at:#x} and {:#x}{del_suffix}, {cancellation}",
            native.send_bytes
        ),
        Err(err) => format!(
            "messages: hooked at {poll_at:#x}, {create_at:#x}{del_suffix}, {cancellation}, edits not seen: {err}"
        ),
    }
}

#[cfg(test)]
mod tests {
    use iced_x86::{Code, Decoder, DecoderOptions, Register};

    use crate::utils::image::testing::load;
    use crate::utils::pins::{Index, Offset, Pins};

    #[test]
    fn upload_events_follow_the_message_nonce_and_actual_attachments() {
        use super::{NATIVE_SENDS, SendState, Verdict, before_post};
        use serde_json::json;
        let channel = 88888777666555444;
        let files = json!([{"id":"0","filename":"one.png"},{"id":"1","filename":"two.png"}]);
        NATIVE_SENDS.lock().unwrap().push((channel, 28, SendState::Pending));
        let mut plain = json!({"content":"hello"});
        assert!(before_post(channel + 1, Some(28), &mut plain, |_| panic!()).is_continue());
        let original = json!({"attachments":files,"content":"hello","flags":4,"invalidEmojis":[{"id":"1"}]});
        let mut message = original.clone();
        assert!(
            before_post(channel, Some(28), &mut message, |mut data| {
                assert_eq!(data["uploads"], files);
                assert_eq!(data["invalidEmojis"], json!([{"id":"1"}]));
                data["content"] = json!("changed");
                data["flags"] = json!(4100);
                Some(Verdict::Replace(data.to_string()))
            })
            .is_continue()
        );
        assert_eq!(message["content"], "changed");
        assert_eq!(message["flags"], 4100);
        let mut retry = original;
        assert!(before_post(channel, Some(28), &mut retry, |_| panic!()).is_continue());
        assert_eq!(retry, message);
        assert!(before_post(channel, Some(29), &mut message, |_| Some(Verdict::Drop)).is_break());
        assert!(before_post(channel, Some(29), &mut message, |_| panic!()).is_break());
        assert!(
            before_post(channel, None, &mut message, |data| {
                assert_eq!(data["uploads"], files);
                Some(Verdict::Drop)
            })
            .is_break()
        );
        NATIVE_SENDS.lock().unwrap().push((channel, 30, SendState::Pending));
        assert!(
            before_post(channel, Some(30), &mut plain, |data| {
                assert_eq!(data["content"], "hello");
                Some(Verdict::Drop)
            })
            .is_break()
        );
        NATIVE_SENDS.lock().unwrap().retain(|&(c, _, _)| c != channel);
    }

    #[test]
    fn locates_the_send_hooks() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_MACHO", "KITTYCORD_TEST_ELF"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let (poll, create, channel) = super::locate(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let (reply, tts, stickers) =
                super::field_offsets(&image, image.function_bounds(poll).unwrap(), channel).unwrap();
            let mut pins = Pins::open(&image, "messages.send");
            pins.address("poll", poll);
            pins.address("create_message", create);
            pins.pin("channel_offset", Offset(channel));
            pins.pin("reply_offset", Offset(reply));
            pins.pin("tts_offset", Offset(tts));
            pins.pin("stickers_offset", Offset(stickers));
        }
    }

    #[test]
    fn locates_the_cancel_hooks() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_MACHO", "KITTYCORD_TEST_ELF"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let (post, flag, index, channel, nonce) =
                super::outbox(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            assert_ne!(channel, nonce, "{variable}");
            let mut pins = Pins::open(&image, "messages.outbox");
            pins.address("post", post);
            pins.address("flag_lookup", flag);
            match index {
                super::FlagKey::Index(index) => pins.pin("index", Index(usize::from(index))),
                super::FlagKey::Name(key) => pins.address("flag_name", key),
            }
            pins.pin("channel_offset", Offset(channel));
            pins.pin("nonce_offset", Offset(nonce));
        }
    }

    #[test]
    fn a_missing_fault_flag_name_is_named_in_the_outbox_error() {
        let Some((mut memory, image)) = load("KITTYCORD_TEST_PE") else {
            return;
        };
        let names = image.find(b"send_fail_100");
        assert!(!names.is_empty());
        let start = memory.as_ptr() as usize;
        // SAFETY: the image was loaded into `memory`, which stays alive and is only written here.
        let bytes = unsafe { std::slice::from_raw_parts_mut(memory.as_mut_ptr().cast::<u8>(), memory.len() * 8) };
        for at in names {
            bytes[at - start..at - start + 13].fill(0);
        }
        assert_eq!(
            super::outbox(&image),
            Err("messages: send_fail_100 not found".to_owned())
        );
    }

    #[test]
    fn a_lookup_call_with_another_index_is_not_the_outbox_poll() {
        let Some((mut memory, image)) = load("KITTYCORD_TEST_PE") else {
            return;
        };
        let (post, flag, index, _, _) = super::outbox(&image).unwrap();
        let (from, to) = image.function_bounds(post).unwrap();
        let bytes = image.read(from, to - from).unwrap();
        let code: Vec<_> = Decoder::with_ip(64, bytes, from as u64, DecoderOptions::NONE)
            .into_iter()
            .collect();
        let index = match index {
            super::FlagKey::Index(index) => index,
            super::FlagKey::Name(key) => {
                let [site] = &code
                    .iter()
                    .filter(|ins| ins.is_ip_rel_memory_operand() && ins.ip_rel_memory_address() as usize == key)
                    .collect::<Vec<_>>()[..]
                else {
                    panic!("expected one flag name");
                };
                let end = site.next_ip() as usize - memory.as_ptr() as usize;
                let bytes =
                    unsafe { std::slice::from_raw_parts_mut(memory.as_mut_ptr().cast::<u8>(), memory.len() * 8) };
                bytes[end - 4] ^= 1;
                assert!(super::outbox(&image).is_err());
                return;
            }
        };
        let sites: Vec<usize> = code
            .windows(2)
            .filter(|ins| {
                ins[0].code() == Code::Mov_r8_imm8
                    && ins[0].op0_register() == Register::DL
                    && ins[0].immediate8() == index
                    && ins[1].near_branch_target() as usize == flag
            })
            .map(|ins| ins[0].ip() as usize + 1)
            .collect();
        let [immediate] = sites[..] else {
            panic!("{} lookup calls with index {index}", sites.len());
        };
        assert_eq!(image.read(immediate - 1, 2), Some(&[0xb2, index][..]));
        let start = memory.as_ptr() as usize;
        // SAFETY: the image was loaded into `memory`, which stays alive and is only written here.
        let bytes = unsafe { std::slice::from_raw_parts_mut(memory.as_mut_ptr().cast::<u8>(), memory.len() * 8) };
        bytes[immediate - start] = index.wrapping_add(1);
        let refused = super::outbox(&image).unwrap_err();
        assert!(refused.starts_with("messages: outbox poll not found ("), "{refused}");
        assert!(
            refused.ends_with(" candidates, last: messages: send_fail_100 lookup not found)"),
            "{refused}"
        );
    }

    #[test]
    fn refuse_writes_sret_without_dereferencing_self() {
        let mut out = [0u64; 4];
        let poll = super::REFUSED.poll as *const () as usize;
        // SAFETY: `super::refuse` ignores `self` (passed as sentinel `1`) and writes a 32-byte
        // `RefusedPoll` into `out` via the platform's indirect sret ABI (`x8` on AArch64).
        unsafe {
            #[cfg(target_arch = "aarch64")]
            crate::utils::arm64::call_sret(poll, out.as_mut_ptr().cast(), [1, 0, 0, 0, 0, 0, 0, 0]);
            #[cfg(not(target_arch = "aarch64"))]
            {
                let f: unsafe extern "C" fn(*mut u64, usize, usize) = std::mem::transmute(poll);
                f(out.as_mut_ptr(), 1, 0);
            }
        }
        assert_eq!(out[0], 2);
        assert_eq!(out[1], 0);
        let text = unsafe { std::slice::from_raw_parts(out[2] as *const u8, out[3] as usize) };
        assert_eq!(text, b"Cancelled by a plugin");
    }

    #[test]
    fn locates_local_delete_hook() {
        for fixture in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(fixture) else {
                continue;
            };
            let addr = super::locate_local_delete(&image).unwrap_or_else(|error| panic!("{fixture}: {error}"));
            assert!(addr > image.base);
            let (from, to) = image.function_bounds(addr).expect("local_delete bounds");
            assert_eq!(from, addr);
            assert!(to - from >= 0x80 && to - from <= 0x240);
            Pins::open(&image, "messages.local_delete").address("delete_message_locally", addr);
        }
    }
}
