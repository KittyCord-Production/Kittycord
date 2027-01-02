// Phoenix's gateway session hands every inflated inbound frame to one function
// (`frame_handler`), and sends outbound frames through `SendQueue::push_foreground`
// (for client commands) and `encode_outbound_message` (for all frames including
// IDENTIFY/HEARTBEAT/RESUME).

use std::ops::ControlFlow;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use super::locate::{FEW_CALLERS_SITES_MAX, OUTSIDE_DIRECT_AND_SLOT_CALLS, functions_referencing};
use crate::api::gateway::{self, GatewayOp, OutboundVerdict};
use crate::log;
use crate::utils::arguments::{self, Abi};
#[cfg(target_arch = "aarch64")]
use crate::utils::arm64;
use crate::utils::flow::{self, Returns, Value};
use crate::utils::hook::Hook;
use crate::utils::image::{Bounded, Callees, Image, Slots};
use crate::utils::ops::{self, Mem, Op, Operand, Reg, Target};

type Handle = extern "C-unwind" fn(*mut u8, *mut u8, *const [usize; 2], *const usize, u64, *mut u8) -> *mut u8;
#[cfg(not(target_arch = "aarch64"))]
type Tick = extern "C-unwind" fn(*mut u8, *mut u8, u64) -> *mut u8;
type Deadline = fn(*mut u8) -> Option<u64>;
type PushFg = extern "C-unwind" fn(*mut u8, *mut [usize; 3]);
type EventsPush = extern "C-unwind" fn(*mut u8, *const [usize; 9]);
#[cfg(not(target_arch = "aarch64"))]
type EncodeOutbound = extern "C-unwind" fn(*mut u8, *const u8, *mut [usize; 3]) -> *mut u8;
type PhoenixAlloc = extern "C" fn(usize, usize) -> *mut u8;
type PhoenixDropString = extern "C-unwind" fn(*mut [usize; 3]);
type SendCommand = extern "C-unwind" fn(*const [usize; 4], *mut [usize; 12]) -> bool;
#[cfg(not(target_arch = "aarch64"))]
type Suppress = extern "C-unwind" fn(*mut u8, *mut [usize; 12]) -> bool;
#[cfg(not(target_arch = "aarch64"))]
type QueueOffline = extern "C-unwind" fn(*mut u8, *mut u8, *mut usize) -> bool;
#[cfg(not(target_arch = "aarch64"))]
type Serialize = extern "C-unwind" fn(*mut [usize; 3], *const [usize; 12]) -> *mut [usize; 3];
#[cfg(not(target_arch = "aarch64"))]
type DropCommand = extern "C-unwind" fn(*mut [usize; 12]);

const ARGUMENTS: usize = 6;
const LOCAL_WAKE: u64 = 500;
const ETF_VERSION: u8 = 0x83;
const ETF_WINDOW: usize = 9;
// The handler's errors are 0x8000000000000000 and up, with the kind in the low byte.
const ERROR: u64 = 1 << 63;
const ACTION_SEND_TAG: usize = 2;
// `Command` variant 0x11 is `{ d: serde_json::Value, op: u8 }`, the Value's String variant is tagged 0x8000000000000003.
const RAW_COMMAND_TAG: usize = 0x11;
const VALUE_STRING_TAG: usize = 0x8000_0000_0000_0003;
#[cfg(not(target_arch = "aarch64"))]
const MESSAGE_COMMAND_TAG: usize = 2;

static TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
static ETF_SEEN: AtomicBool = AtomicBool::new(false);
static NOW: AtomicU64 = AtomicU64::new(0);
static TICK: AtomicUsize = AtomicUsize::new(0);
static DEADLINE: AtomicUsize = AtomicUsize::new(0);

static OUT_PUSH_TRAMP: AtomicUsize = AtomicUsize::new(0);
static OUT_ENCODE_TRAMP: AtomicUsize = AtomicUsize::new(0);
static EVENTS_PUSH: AtomicUsize = AtomicUsize::new(0);
static PHOENIX_ALLOC: AtomicUsize = AtomicUsize::new(0);
static PHOENIX_DROP_STRING: AtomicUsize = AtomicUsize::new(0);
static OUT_SEND_TRAMP: AtomicUsize = AtomicUsize::new(0);
static CHANNEL: AtomicUsize = AtomicUsize::new(0);
#[cfg(not(target_arch = "aarch64"))]
static OUT_SUPPRESS_TRAMP: AtomicUsize = AtomicUsize::new(0);
#[cfg(not(target_arch = "aarch64"))]
static OUT_OFFLINE_TRAMP: AtomicUsize = AtomicUsize::new(0);
#[cfg(not(target_arch = "aarch64"))]
static OUT_SERIALIZE_TRAMP: AtomicUsize = AtomicUsize::new(0);
#[cfg(not(target_arch = "aarch64"))]
static DROP_COMMAND: AtomicUsize = AtomicUsize::new(0);

#[cfg(not(target_arch = "aarch64"))]
thread_local! {
    static COMMAND_FRAME: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Phoenix panics may unwind through here.
extern "C-unwind" fn detour(
    out: *mut u8,
    session: *mut u8,
    frame: *const [usize; 2],
    wire: *const usize,
    now: u64,
    events: *mut u8,
) -> *mut u8 {
    // SAFETY: both frame forms stay valid until the original returns.
    let bytes = unsafe {
        let [ptr, len] = *frame;
        let (ptr, len) = if ptr == 0 {
            let [_, ptr, len] = *(len as *const [usize; 3]);
            (ptr, len)
        } else {
            (ptr, len)
        };
        if len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(ptr as *const u8, len)
        }
    };
    if bytes.first() == Some(&0x83) && !ETF_SEEN.swap(true, Ordering::Relaxed) {
        gateway::disable_local();
        log("gateway: this session uses ETF, plugins will not see its events");
    }
    NOW.store(now, Ordering::Relaxed);
    let result = handle(out, session, frame, bytes, wire, now, events);
    local(session, now, events);
    result
}

fn handle(
    out: *mut u8,
    session: *mut u8,
    frame: *const [usize; 2],
    bytes: &[u8],
    wire: *const usize,
    now: u64,
    events: *mut u8,
) -> *mut u8 {
    // SAFETY: installed while the process is still starting, before any session exists.
    let original: Handle = unsafe { std::mem::transmute(TRAMPOLINE.load(Ordering::Acquire)) };
    let Some(dispatch) = catch_unwind(|| gateway::inbound(bytes)).ok().flatten() else {
        let result = original(out, session, frame, wire, now, events);
        unsafe { drain_into_events(events) };
        return result;
    };
    let result = match &dispatch.frame {
        Some(bytes) => {
            let frame = [bytes.as_ptr() as usize, bytes.len()];
            original(out, session, &frame, wire, now, events)
        }
        None => original(out, session, frame, wire, now, events),
    };
    unsafe { drain_into_events(events) };
    let _ = catch_unwind(AssertUnwindSafe(|| dispatch.finish()));
    result
}

fn local(session: *mut u8, now: u64, events: *mut u8) {
    if ETF_SEEN.load(Ordering::Relaxed) || !gateway::has_local_frames() {
        return;
    }
    for _ in 0..gateway::LOCAL_QUEUE {
        let Some(gateway::LocalFrame { bytes, updated_message }) =
            catch_unwind(gateway::next_local_frame).ok().flatten()
        else {
            break;
        };
        let mut scratch = [0u64; 4];
        let frame = [bytes.as_ptr() as usize, bytes.len()];
        // The wire size and flag the slice wrappers pass for a frame read off the socket.
        let wire = [0, 0, 0, bytes.len(), 1];
        let out = scratch.as_mut_ptr().cast();
        if updated_message.is_some() {
            // The updater already changed the plugin cache. Deliver only to Phoenix.
            // SAFETY: the trampoline was set before the frame and session tick detours were installed.
            let original: Handle = unsafe { std::mem::transmute(TRAMPOLINE.load(Ordering::Acquire)) };
            original(out, session, &frame, wire.as_ptr(), now, events);
        } else {
            handle(out, session, &frame, &bytes, wire.as_ptr(), now, events);
        }
        if scratch[0] & !0xff == ERROR {
            log(&format!(
                "gateway: Phoenix refused a local event (status {:#x})",
                scratch[0]
            ));
        } else if let Some(update) = updated_message
            && update.refresh_accessories
            && crate::plugin_api::message_accessories::invalidate(&update.channel_id, &update.message_id)
        {
            crate::plugin_api::message_decorations::request_redraw();
        }
    }
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {eq_gateway_tick_entry}",
    ".p2align 2",
    "{eq_gateway_tick_entry}:",
    "mov x2, x8",
    "b {eq_gateway_tick_detour}",
    eq_gateway_tick_entry = sym eq_gateway_tick_entry,
    eq_gateway_tick_detour = sym eq_gateway_tick_detour,
);

#[cfg(target_arch = "aarch64")]
unsafe extern "C-unwind" {
    fn eq_gateway_tick_entry();
}

#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
extern "C-unwind" fn eq_gateway_tick_detour(session: *mut u8, now: u64, events: *mut u8) -> arm64::Pair {
    // SAFETY: set before the entry is patched, the tick takes the session and the time and fills `x8`.
    let result = unsafe {
        arm64::call_sret(
            TICK.load(Ordering::Acquire),
            events,
            [session as usize, now as usize, 0, 0, 0, 0, 0, 0],
        )
    };
    NOW.store(now, Ordering::Relaxed);
    local(session, now, events);
    result
}

// The session's timer tick acts only on deadlines that passed, so an early tick does nothing of its own.
#[cfg(not(target_arch = "aarch64"))]
extern "C-unwind" fn tick_detour(events: *mut u8, session: *mut u8, now: u64) -> *mut u8 {
    // SAFETY: set before the entry is patched.
    let original: Tick = unsafe { std::mem::transmute(TICK.load(Ordering::Acquire)) };
    let result = original(events, session, now);
    NOW.store(now, Ordering::Relaxed);
    local(session, now, events);
    result
}

fn deadline_detour(session: *mut u8) -> Option<u64> {
    // SAFETY: set before the entry is patched.
    let original: Deadline = unsafe { std::mem::transmute(DEADLINE.load(Ordering::Acquire)) };
    let next = original(session)?;
    match NOW.load(Ordering::Relaxed) {
        0 => Some(next),
        now => Some(next.min(now.saturating_add(LOCAL_WAKE))),
    }
}

pub fn allocator() -> usize {
    PHOENIX_ALLOC.load(Ordering::Acquire)
}

// Allocates a Phoenix-owned `String` (`[cap, ptr, len]`) using Phoenix's global allocator.
// SAFETY: `PHOENIX_ALLOC` must be initialized to Phoenix's `__rust_alloc(size, align)`.
unsafe fn alloc_phoenix_string(text: &str) -> Option<[usize; 3]> {
    let alloc_addr = PHOENIX_ALLOC.load(Ordering::Acquire);
    if alloc_addr == 0 || text.is_empty() {
        return None;
    }
    let alloc: PhoenixAlloc = std::mem::transmute(alloc_addr);
    let ptr = alloc(text.len(), 1);
    if ptr.is_null() {
        return None;
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), ptr, text.len());
    Some([text.len(), ptr as usize, text.len()])
}

// Injects any queued `equicord.gateway.send()` frames onto `frame_handler`'s `events` vec
// as `SessionAction::Send(String)` so `transport::run` transmits them immediately.
// SAFETY: `events` must be the live `&mut Vec<SessionAction>` passed to `frame_handler`.
unsafe fn drain_into_events(events: *mut u8) {
    if events.is_null() || !gateway::has_queued_sends() {
        return;
    }
    let push_addr = EVENTS_PUSH.load(Ordering::Acquire);
    if push_addr == 0 {
        return;
    }
    let push: EventsPush = std::mem::transmute(push_addr);
    for wire in gateway::drain_queued_sends() {
        if let Some([cap, ptr, len]) = alloc_phoenix_string(&wire) {
            let action = [ACTION_SEND_TAG, cap, ptr, len, 0, 0, 0, 0, 0];
            push(events, &action);
        }
    }
}

// Injects any queued `equicord.gateway.send()` frames directly into `SendQueue::push_foreground`.
// SAFETY: `queue` must be a live `&mut SendQueue` on the gateway transport task.
unsafe fn drain_into_push_fg(queue: *mut u8, original: PushFg) {
    if queue.is_null() || !gateway::has_queued_sends() {
        return;
    }
    for wire in gateway::drain_queued_sends() {
        if let Some(mut raw) = alloc_phoenix_string(&wire) {
            original(queue, &mut raw);
        }
    }
}

// SAFETY: `text` must point to a valid Phoenix Rust `String` laid out as `[cap, ptr, len]`.
unsafe fn phoenix_string_bytes<'a>(text: *const [usize; 3]) -> &'a [u8] {
    let [_, ptr, len] = *text;
    if ptr == 0 || len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(ptr as *const u8, len)
    }
}

// Replaces `*text` with a fresh Phoenix-allocated `String` containing `next` and drops
// the old Phoenix `String` with Phoenix's own destructor.
// SAFETY: `text` must point to a valid Phoenix `String`; alloc/drop must be initialized.
unsafe fn replace_phoenix_string(text: *mut [usize; 3], next: &str) {
    let alloc_addr = PHOENIX_ALLOC.load(Ordering::Acquire);
    let drop_addr = PHOENIX_DROP_STRING.load(Ordering::Acquire);
    if alloc_addr == 0 || drop_addr == 0 || next.is_empty() {
        return;
    }
    let alloc: PhoenixAlloc = std::mem::transmute(alloc_addr);
    let drop_string: PhoenixDropString = std::mem::transmute(drop_addr);
    let ptr = alloc(next.len(), 1);
    if ptr.is_null() {
        return;
    }
    std::ptr::copy_nonoverlapping(next.as_ptr(), ptr, next.len());
    drop_string(text);
    *text = [next.len(), ptr as usize, next.len()];
}

// SAFETY: `PHOENIX_ALLOC` must be initialized.
unsafe fn raw_command(text: &str) -> Option<[usize; 12]> {
    let op = gateway::outbound_op(text.as_bytes())?;
    let [cap, ptr, len] = alloc_phoenix_string(text)?;
    let mut command = [0; 12];
    command[..5].copy_from_slice(&[RAW_COMMAND_TAG, VALUE_STRING_TAG, cap, ptr, len]);
    command[10] = op as usize;
    Some(command)
}

#[cfg(not(target_arch = "aarch64"))]
// SAFETY: `command` must point to a valid x86-64 `Command`.
unsafe fn raw_text<'a>(command: *const [usize; 12]) -> Option<&'a [u8]> {
    let command = &*command;
    (command[0] == RAW_COMMAND_TAG && command[1] == VALUE_STRING_TAG)
        .then(|| phoenix_string_bytes(command[2..5].as_ptr().cast()))
}

pub fn send_queued() {
    let channel = CHANNEL.load(Ordering::Acquire);
    let send = OUT_SEND_TRAMP.load(Ordering::Acquire);
    if channel == 0 || send == 0 {
        return;
    }
    // SAFETY: set from the hooked `send_command`, whose detour matches this ABI.
    let send: SendCommand = unsafe { std::mem::transmute(send) };
    let handle = [channel, 0, 0, 0];
    for wire in gateway::drain_queued_sends() {
        // SAFETY: the channel is kept alive by the reference `send_detour` took.
        if let Some(mut command) = unsafe { raw_command(&wire) }
            && !send(&handle, &mut command)
        {
            log("gateway: a plugin frame was dropped, the gateway session is closed");
        }
    }
}

#[cfg(not(target_arch = "aarch64"))]
extern "C-unwind" fn send_detour(handle: *const [usize; 4], command: *mut [usize; 12]) -> bool {
    // SAFETY: installed before any gateway session runs.
    let original: SendCommand = unsafe { std::mem::transmute(OUT_SEND_TRAMP.load(Ordering::Acquire)) };
    // SAFETY: the handle starts with the channel's `Arc`, whose strong count comes first.
    let channel = unsafe { (*handle)[0] };
    if CHANNEL.swap(channel, Ordering::AcqRel) != channel {
        // SAFETY: the extra reference is never released, so `send_queued` can't outlive the channel.
        unsafe { (*(channel as *const AtomicUsize)).fetch_add(1, Ordering::Relaxed) };
    }
    original(handle, command)
}

// SAFETY: `command` must point to a valid, owned x86-64 `Command`; the serializer, alloc and drops must be set.
#[cfg(not(target_arch = "aarch64"))]
unsafe fn screen_command(command: *mut [usize; 12]) -> bool {
    if !gateway::has_outbound_listeners() {
        return true;
    }
    let serialize: Serialize = std::mem::transmute(OUT_SERIALIZE_TRAMP.load(Ordering::Acquire));
    let drop_string: PhoenixDropString = std::mem::transmute(PHOENIX_DROP_STRING.load(Ordering::Acquire));
    // The serializer writes the String and then the frame's opcode byte.
    let mut frame = [0usize; 4];
    let text = frame.as_mut_ptr().cast::<[usize; 3]>();
    let raw = raw_text(command);
    let bytes = match raw {
        Some(bytes) => bytes,
        None => {
            serialize(text, command);
            phoenix_string_bytes(text)
        }
    };
    let dispatch = catch_unwind(|| gateway::outbound(bytes)).ok().flatten();
    if raw.is_none() {
        drop_string(text);
    }
    let Some(dispatch) = dispatch else {
        return true;
    };
    match &dispatch.verdict {
        OutboundVerdict::Drop => {
            log("gateway: a plugin dropped an outbound command");
            return false;
        }
        OutboundVerdict::Replace(next) => {
            if let Some(next) = raw_command(next) {
                let drop_command: DropCommand = std::mem::transmute(DROP_COMMAND.load(Ordering::Acquire));
                drop_command(command);
                *command = next;
            }
        }
        OutboundVerdict::Pass => {}
    }
    let _ = catch_unwind(AssertUnwindSafe(|| dispatch.finish()));
    true
}

// Phoenix drops the command when this returns true.
#[cfg(not(target_arch = "aarch64"))]
extern "C-unwind" fn suppress_detour(queue: *mut u8, command: *mut [usize; 12]) -> bool {
    // SAFETY: installed before any gateway session runs.
    let original: Suppress = unsafe { std::mem::transmute(OUT_SUPPRESS_TRAMP.load(Ordering::Acquire)) };
    // SAFETY: the transport owns `command` and drops it when this returns true.
    if !unsafe { screen_command(command) } {
        return true;
    }
    original(queue, command)
}

#[cfg(not(target_arch = "aarch64"))]
extern "C-unwind" fn offline_detour(session: *mut u8, queue: *mut u8, message: *mut usize) -> bool {
    // SAFETY: installed before any gateway session runs.
    let original: QueueOffline = unsafe { std::mem::transmute(OUT_OFFLINE_TRAMP.load(Ordering::Acquire)) };
    // SAFETY: `message` is owned by this call; tag 2 carries a `Command` right after the tag.
    unsafe {
        let command = message.add(1).cast::<[usize; 12]>();
        if *message == MESSAGE_COMMAND_TAG && !screen_command(command) {
            let drop_command: DropCommand = std::mem::transmute(DROP_COMMAND.load(Ordering::Acquire));
            drop_command(command);
            return false;
        }
    }
    original(session, queue, message)
}

#[cfg(not(target_arch = "aarch64"))]
extern "C-unwind" fn serialize_detour(out: *mut [usize; 3], command: *const [usize; 12]) -> *mut [usize; 3] {
    // SAFETY: installed before any gateway session runs.
    let original: Serialize = unsafe { std::mem::transmute(OUT_SERIALIZE_TRAMP.load(Ordering::Acquire)) };
    // SAFETY: raw commands hold UTF-8 text from `raw_command`; `out` is the caller's uninitialized String.
    let raw = unsafe { raw_text(command) }
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .and_then(|text| unsafe { alloc_phoenix_string(text) });
    let result = original(out, command);
    if let Some(text) = raw {
        // SAFETY: `result` holds the String the original wrote. The opcode byte after it stays, the frame logger
        // indexes a table with it and only the original turns unknown ops into the one it accepts.
        unsafe {
            let drop_string: PhoenixDropString = std::mem::transmute(PHOENIX_DROP_STRING.load(Ordering::Acquire));
            drop_string(result);
            *result = text;
        }
    }
    // Commands were screened when they entered the transport, so the encoder skips this frame.
    if OUT_SUPPRESS_TRAMP.load(Ordering::Acquire) != 0 {
        COMMAND_FRAME.with(|frame| frame.set(unsafe { (*result)[1] }));
    }
    result
}

extern "C-unwind" fn push_fg_detour(queue: *mut u8, text: *mut [usize; 3]) {
    // SAFETY: installed before any gateway session runs.
    let original: PushFg = unsafe { std::mem::transmute(OUT_PUSH_TRAMP.load(Ordering::Acquire)) };
    if !gateway::has_outbound_listeners() {
        original(queue, text);
        unsafe { drain_into_push_fg(queue, original) };
        return;
    }
    // SAFETY: `text` is a valid Phoenix `String` being pushed into `SendQueue`.
    let bytes = unsafe { phoenix_string_bytes(text) };
    let Some(dispatch) = catch_unwind(|| gateway::outbound(bytes)).ok().flatten() else {
        original(queue, text);
        unsafe { drain_into_push_fg(queue, original) };
        return;
    };
    match &dispatch.verdict {
        OutboundVerdict::Drop => {
            log("gateway: a plugin dropped an outbound command");
            let drop_addr = PHOENIX_DROP_STRING.load(Ordering::Acquire);
            if drop_addr != 0 {
                // SAFETY: caller transferred ownership of `text` to `push_foreground`.
                let drop_string: PhoenixDropString = unsafe { std::mem::transmute(drop_addr) };
                drop_string(text);
                unsafe { drain_into_push_fg(queue, original) };
                return;
            }
            original(queue, text);
        }
        OutboundVerdict::Replace(next) => {
            // SAFETY: replaces `*text` using Phoenix's allocator and destructor.
            unsafe { replace_phoenix_string(text, next) };
            original(queue, text);
            let _ = catch_unwind(AssertUnwindSafe(|| dispatch.finish()));
        }
        OutboundVerdict::Pass => {
            original(queue, text);
            let _ = catch_unwind(AssertUnwindSafe(|| dispatch.finish()));
        }
    }
    unsafe { drain_into_push_fg(queue, original) };
}

fn bypasses_push_fg(op: GatewayOp) -> bool {
    match op {
        GatewayOp::Heartbeat
        | GatewayOp::Identify
        | GatewayOp::PresenceUpdate
        | GatewayOp::Resume
        | GatewayOp::RemoteCommand
        | GatewayOp::GuildChannelsResync => true,
        GatewayOp::VoiceStateUpdate
        | GatewayOp::VoiceServerPing
        | GatewayOp::RequestGuildMembers
        | GatewayOp::CallConnect
        | GatewayOp::LazyRequest
        | GatewayOp::StreamCreate
        | GatewayOp::StreamDelete
        | GatewayOp::StreamWatch
        | GatewayOp::StreamPing
        | GatewayOp::StreamSetPaused
        | GatewayOp::RequestForumUnreads
        | GatewayOp::RequestSoundboardSounds
        | GatewayOp::RequestLastMessages
        | GatewayOp::SearchRecentMembers
        | GatewayOp::GuildSubscriptionsBulk
        | GatewayOp::RequestChannelMemberCount
        | GatewayOp::UpdateTimeSpentSessionId => false,
    }
}

fn should_intercept_at_encode(bytes: &[u8]) -> bool {
    // Foreground commands already ran through `push_fg_detour`, so only protocol frames and background
    // queue commands are intercepted here. Without that hook every frame is intercepted here.
    OUT_PUSH_TRAMP.load(Ordering::Acquire) == 0
        || gateway::outbound_op(bytes)
            .and_then(GatewayOp::from_code)
            .is_some_and(bypasses_push_fg)
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {eq_gateway_encode_entry}",
    "{eq_gateway_encode_entry}:",
    "mov x2, x8",
    "b {eq_gateway_encode_detour}",
    eq_gateway_encode_entry = sym eq_gateway_encode_entry,
    eq_gateway_encode_detour = sym eq_gateway_encode_detour,
);

#[cfg(target_arch = "aarch64")]
unsafe extern "C-unwind" {
    fn eq_gateway_encode_entry();
}

#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
extern "C-unwind" fn eq_gateway_encode_detour(session: *const u8, text: *mut [usize; 3], out: *mut u8) -> arm64::Pair {
    let tramp = OUT_ENCODE_TRAMP.load(Ordering::Acquire);
    let call = || unsafe { arm64::call_sret(tramp, out, [session as usize, text as usize, 0, 0, 0, 0, 0, 0]) };
    if !gateway::has_outbound_listeners() {
        return call();
    }
    // SAFETY: `text` is a valid Phoenix `String`.
    let bytes = unsafe { phoenix_string_bytes(text) };
    if !should_intercept_at_encode(bytes) {
        return call();
    }
    let Some(dispatch) = catch_unwind(|| gateway::outbound(bytes)).ok().flatten() else {
        return call();
    };
    if let OutboundVerdict::Replace(next) = &dispatch.verdict {
        // SAFETY: replaces `*text` using Phoenix's allocator and destructor.
        unsafe { replace_phoenix_string(text, next) };
    }
    let res = call();
    let _ = catch_unwind(AssertUnwindSafe(|| dispatch.finish()));
    res
}

#[cfg(not(target_arch = "aarch64"))]
extern "C-unwind" fn encode_detour(out: *mut u8, session: *const u8, text: *mut [usize; 3]) -> *mut u8 {
    // SAFETY: installed before any gateway session runs.
    let original: EncodeOutbound = unsafe { std::mem::transmute(OUT_ENCODE_TRAMP.load(Ordering::Acquire)) };
    let screened = COMMAND_FRAME.with(|frame| frame.replace(0));
    // SAFETY: `text` is a valid Phoenix `String`.
    if !gateway::has_outbound_listeners() || screened == unsafe { (*text)[1] } {
        return original(out, session, text);
    }
    // SAFETY: `text` is a valid Phoenix `String`.
    let bytes = unsafe { phoenix_string_bytes(text) };
    if !should_intercept_at_encode(bytes) {
        return original(out, session, text);
    }
    let Some(dispatch) = catch_unwind(|| gateway::outbound(bytes)).ok().flatten() else {
        return original(out, session, text);
    };
    if let OutboundVerdict::Replace(next) = &dispatch.verdict {
        // SAFETY: replaces `*text` using Phoenix's allocator and destructor.
        unsafe { replace_phoenix_string(text, next) };
    }
    let res = original(out, session, text);
    let _ = catch_unwind(AssertUnwindSafe(|| dispatch.finish()));
    res
}

fn frame(image: &Image) -> Result<usize, String> {
    let mut inflate: Vec<(usize, usize)> = image
        .find(b"gateway: zstd-stream failed; reconnecting with zlib-stream")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|lea| image.function_bounds(lea))
        .collect();
    inflate.dedup();
    let [(start, end)] = inflate[..] else {
        return Err(format!("gateway: inflate fn not unique ({} matches)", inflate.len()));
    };
    let callees: Vec<_> = image
        .calls_in(start, end)
        .into_iter()
        .filter_map(|(_, target)| image.function_bounds(target).filter(|&(from, _)| from == target))
        .collect();
    // Of the inflate fn's callees only the frame handler runs serde_json's serializer, inlined or one call down.
    let serializers = image.column_refs(b"ser.rs", 42);
    let serializes = |(from, to): (usize, usize)| serializers.iter().any(|site| (from..to).contains(site));
    let mut found: Vec<usize> = callees
        .iter()
        .copied()
        .filter(|&(from, to)| {
            serializes((from, to))
                || image
                    .callees(from, Callees::OUTSIDE_DIRECT)
                    .into_iter()
                    .filter_map(|callee| image.function_bounds(callee).filter(|&(at, _)| at == callee))
                    .any(serializes)
        })
        .map(|(from, _)| from)
        .collect();
    if found.is_empty() && matches!(arguments::abi(image), Ok(Abi::SysV)) {
        // The Linux build can keep serialization out of line. Require both
        // session transitions in a direct callee of the inflate routine.
        let event_refs = [b"etf\":\"READY\"".as_slice(), b"RESUMED"].map(|event| {
            image
                .find(event)
                .into_iter()
                .flat_map(|address| image.lea_refs(address))
                .collect::<Vec<_>>()
        });
        found.extend(callees.into_iter().filter_map(|(from, to)| {
            event_refs
                .iter()
                .all(|refs| refs.iter().any(|site| (from..to).contains(site)))
                .then_some(from)
        }));
    }
    found.sort_unstable();
    found.dedup();
    let [target] = found[..] else {
        return Err(format!("gateway: frame handler not unique ({} matches)", found.len()));
    };
    arguments::forwards(image, target, ARGUMENTS).map_err(|refusal| refusal.describe("gateway: frame handler"))?;
    Ok(target)
}

fn starts(image: &Image, sites: Vec<usize>) -> Vec<usize> {
    let mut found: Vec<usize> = sites
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

fn tick_deadlines(image: &Image, tick: usize) -> Result<Vec<i64>, String> {
    let (start, end) = image.function_bounds(tick).ok_or("gateway: no tick bounds")?;
    let mut found = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Compare { lhs, rhs } = insn.op
            && let (Value::Argument(_), Value::Loaded { offset, .. })
            | (Value::Loaded { offset, .. }, Value::Argument(_)) = (state.operand(lhs), state.operand(rhs))
        {
            found.push(offset);
        }
        ControlFlow::Continue(())
    });
    Ok(found)
}

fn weighs(image: &Image, leaf: usize, deadlines: &[i64]) -> bool {
    let Some((start, end)) = image.function_bounds(leaf).filter(|&(from, _)| from == leaf) else {
        return false;
    };
    let body = ops::code(image, start, end);
    body.iter().all(|insn| !matches!(insn.op, Op::Call(_)))
        && deadlines.iter().all(|&wanted| {
            body.iter().any(|insn| match insn.op {
                Op::Load { mem, pair, size, .. } => {
                    mem.accessed() == wanted || (pair.is_some() && mem.accessed() + i64::from(size) == wanted)
                }
                Op::Store { mem, .. }
                | Op::Compare {
                    lhs: Operand::Mem(mem), ..
                }
                | Op::Compare {
                    rhs: Operand::Mem(mem), ..
                } => mem.accessed() == wanted,
                Op::Immediate { value, .. } => value as i64 == wanted,
                Op::Add { imm, .. } => imm == wanted,
                _ => false,
            })
        })
}

struct Wake {
    tick: usize,
    deadline: usize,
}

fn wake(image: &Image, frame: usize) -> Result<Wake, String> {
    // The session loop calls the frame handler through small wrappers, one per frame form.
    let callers = starts(image, image.callers(frame))
        .into_iter()
        .flat_map(|wrapper| image.callers(wrapper))
        .collect();
    let [session_loop] = starts(image, callers)[..] else {
        return Err("gateway: session loop not unique".to_owned());
    };
    // The tick is the one other function that pushes onto the frame handler's event list, and only the loop calls it.
    let (start, end) = image.function_bounds(frame).ok_or("gateway: no frame handler bounds")?;
    let mut pushes: Vec<usize> = image
        .calls_in(start, end)
        .into_iter()
        .map(|(_, target)| target)
        .collect();
    pushes.sort_unstable();
    pushes.dedup();
    let callers: Vec<Vec<usize>> = pushes
        .into_iter()
        .filter_map(|push| match image.call_refs_within(push, FEW_CALLERS_SITES_MAX) {
            Bounded::Within(sites) => Some(starts(image, sites)),
            Bounded::Over => None,
        })
        .collect();
    let ticks_with = |count: usize| {
        let mut ticks: Vec<usize> = callers
            .iter()
            .filter(|callers| callers.len() == count && callers.contains(&frame))
            .flatten()
            .copied()
            .filter(|&other| other != frame && starts(image, image.callers(other)) == [session_loop])
            .collect();
        ticks.sort_unstable();
        ticks.dedup();
        ticks
    };
    // Newer builds inline the push wrapper, so the push also has the wrapper's other caller. Only the tick of
    // those compares the time with deadlines.
    let mut ticks = ticks_with(2);
    if ticks.is_empty() {
        ticks = ticks_with(3);
        ticks.retain(|&tick| tick_deadlines(image, tick).is_ok_and(|compared| !compared.is_empty()));
    }
    let [tick] = ticks[..] else {
        return Err(format!("gateway: session tick not unique ({} matches)", ticks.len()));
    };
    // The deadline is the leaf the loop calls that weighs every deadline the tick compares the time with.
    let mut compared = tick_deadlines(image, tick)?;
    compared.sort_unstable();
    compared.dedup();
    if compared.is_empty() {
        return Err("gateway: the tick compares no deadline".to_owned());
    }
    let (start, end) = image
        .function_bounds(session_loop)
        .ok_or("gateway: no session loop bounds")?;
    let mut leaves: Vec<usize> = image
        .branches(start, end, Callees::CALLS)
        .into_iter()
        .map(|(_, target)| target)
        .collect();
    leaves.sort_unstable();
    leaves.dedup();
    leaves.retain(|&leaf| leaf != tick && weighs(image, leaf, &compared));
    let [deadline] = leaves[..] else {
        return Err(format!(
            "gateway: session deadline not unique ({} matches)",
            leaves.len()
        ));
    };
    arguments::forwards(image, tick, if image.arm64 { 2 } else { 3 })
        .map_err(|refusal| refusal.describe("gateway: session tick"))?;
    Ok(Wake { tick, deadline })
}

fn install_wake(wake: Result<Wake, String>) -> String {
    #[cfg(target_arch = "aarch64")]
    let tick_detour = eq_gateway_tick_entry;
    let hooked = wake.and_then(|Wake { tick, deadline }| {
        // SAFETY: the targets start the session's timer tick and its next deadline, the detours match their ABIs.
        unsafe {
            Hook::install(tick, tick_detour as *const () as usize, &TICK)?;
            Hook::install(deadline, deadline_detour as *const () as usize, &DEADLINE)
        }
        .map(|_| format!(", local events hooked at {tick:#x} and {deadline:#x}"))
    });
    match hooked {
        Ok(status) => {
            gateway::enable_local();
            status
        }
        Err(err) => format!(" (local events off: {err})"),
    }
}

#[derive(Debug, PartialEq)]
struct Outbound {
    encode: usize,
    push_fg: Option<usize>,
    events_push: usize,
    alloc: usize,
    drop_string: usize,
    commands: Result<Commands, String>,
}

#[derive(Debug, PartialEq)]
struct Commands {
    suppress: usize,
    offline: Option<usize>,
    serialize: usize,
    send: usize,
    drop_command: usize,
}

fn commands(image: &Image, (cmd_start, cmd_end): (usize, usize)) -> Result<Commands, String> {
    let callees = |(start, end): (usize, usize)| -> Vec<usize> {
        image
            .branches(start, end, OUTSIDE_DIRECT_AND_SLOT_CALLS)
            .into_iter()
            .map(|(_, target)| target)
            .collect()
    };
    let start_of = |at: usize| image.function_bounds(at).filter(|&(from, _)| from == at);
    // The connected transport checks every command it receives in one function and the reconnecting one
    // inlines the same check before queueing, both log the same voice state line. Linux calls the check instead.
    let mut checks: Vec<(usize, usize)> = image
        .find(b"gateway: dropping a voice state of the call the new session gave up")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|lea| image.function_bounds(lea))
        .collect();
    checks.sort_unstable();
    checks.dedup();
    let (offline, suppress): (Vec<_>, Vec<_>) = checks.into_iter().partition(|&f| callees(f).contains(&cmd_start));
    let (offline, suppress) = match (&offline[..], &suppress[..]) {
        (&[offline], &[(suppress, _)]) => (Some(offline), suppress),
        (&[], &[(suppress, _)])
            if image.callers(cmd_start).into_iter().all(|site| {
                image
                    .function_bounds(site)
                    .is_some_and(|f| callees(f).contains(&suppress))
            }) =>
        {
            (None, suppress)
        }
        _ => {
            return Err(format!(
                "gateway: command checks not unique ({} queueing, {} not)",
                offline.len(),
                suppress.len()
            ));
        }
    };
    // push_command tail-jumps to push_foreground, and all three drop commands with the same function.
    let push_fg = ops::code(image, cmd_start, cmd_end)
        .into_iter()
        .filter_map(|insn| match insn.op {
            Op::Jump(Target::Direct(target)) => Some(target),
            Op::Jump(Target::Slot(slot)) => image.slot(slot, Slots::InCode),
            _ => None,
        })
        .find(|target| !(cmd_start..cmd_end).contains(target))
        .and_then(start_of)
        .ok_or("gateway: push_foreground tail jump missing")?;
    let foreground = callees(push_fg);
    let offline_calls = offline.map(callees);
    let mut drops: Vec<usize> = image
        .branches(cmd_start, cmd_end, Callees::OUTSIDE_DIRECT)
        .into_iter()
        .map(|(_, target)| target)
        .filter(|target| {
            start_of(*target).is_some()
                && foreground.contains(target)
                && offline_calls.as_ref().is_none_or(|calls| calls.contains(target))
        })
        .collect();
    drops.sort_unstable();
    drops.dedup();
    let [drop_command] = drops[..] else {
        return Err(format!("gateway: command drop not unique ({} matches)", drops.len()));
    };
    // Only the payload builder has panic locations in commands.rs, and only the serializer calls it. Newer builds
    // write each command with a frame writer of its own, and only the serializer calls those.
    let builders = image.functions_at_column(b"commands.rs", 17);
    let serialize = match builders[..] {
        [(builder, _)] => match image.callers_within(builder, 1) {
            Bounded::Within(sites) => match sites[..] {
                [site] => image
                    .function_start(site)
                    .ok_or("gateway: command serializer bounds missing")?,
                _ => return Err("gateway: the command payload builder has no callers".to_owned()),
            },
            Bounded::Over => return Err("gateway: command serializer not unique (more than one caller)".to_owned()),
        },
        [] => {
            let writers = functions_referencing(image, b"gateway: couldn't write an outgoing frame");
            let mut calls: Vec<(usize, usize)> = writers
                .iter()
                .flat_map(|&writer| image.callers(writer).into_iter().map(move |site| (site, writer)))
                .filter_map(|(site, writer)| Some((image.function_start(site)?, writer)))
                .collect();
            calls.sort_unstable();
            calls.dedup();
            // Identify and heartbeat write one frame each, the serializer writes most of them.
            let found: Vec<usize> = calls
                .chunk_by(|a, b| a.0 == b.0)
                .filter(|written| written.len() * 2 > writers.len())
                .map(|written| written[0].0)
                .collect();
            let [serialize] = found[..] else {
                return Err(format!(
                    "gateway: command serializer not unique ({} matches)",
                    found.len()
                ));
            };
            serialize
        }
        _ => {
            return Err(format!(
                "gateway: command payload builder not unique ({} matches)",
                builders.len()
            ));
        }
    };
    // The client's send wrapper logs op 3 and hands every command to the gateway handle's sender.
    let mut wrappers: Vec<(usize, usize)> = image
        .find(b"op 3 presence update")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|lea| image.function_bounds(lea))
        .collect();
    wrappers.sort_unstable();
    wrappers.dedup();
    let [wrapper] = wrappers[..] else {
        return Err(format!(
            "gateway: command send wrapper not unique ({} matches)",
            wrappers.len()
        ));
    };
    // The sender drops the command itself when the channel is closed, one call down.
    let mut sends: Vec<usize> = callees(wrapper)
        .into_iter()
        .filter(|&target| {
            start_of(target).is_some_and(|bounds| {
                callees(bounds).into_iter().any(|callee| {
                    callee == drop_command
                        || start_of(callee).is_some_and(|inner| callees(inner).contains(&drop_command))
                })
            })
        })
        .collect();
    sends.sort_unstable();
    sends.dedup();
    let [send] = sends[..] else {
        return Err(format!("gateway: command sender not unique ({} matches)", sends.len()));
    };
    for (at, count, what) in [
        (suppress, 2, "gateway: command check"),
        (serialize, 2, "gateway: command serializer"),
        (send, 2, "gateway: command sender"),
    ]
    .into_iter()
    .chain(offline.map(|(at, _)| (at, 3, "gateway: reconnecting command queue")))
    {
        arguments::forwards(image, at, count).map_err(|refusal| refusal.describe(what))?;
    }
    Ok(Commands {
        suppress,
        offline: offline.map(|(at, _)| at),
        serialize,
        send,
        drop_command,
    })
}

// Every call and tail jump out of the function and its funclets in order, and whether its first argument still
// holds the function's argument `arg`.
fn calls(
    image: &Image,
    returns: Returns,
    function: (usize, usize),
    funclets: &[(usize, usize)],
    arg: u8,
) -> Vec<(usize, bool)> {
    let inside = |target: usize| {
        std::iter::once(&function)
            .chain(funclets)
            .any(|&(start, end)| (start..end).contains(&target))
    };
    let mut out = Vec::new();
    flow::walk_funclets::<()>(image, returns, function, funclets, |insn, state| {
        let target = match insn.op {
            Op::Call(Target::Direct(target)) | Op::Jump(Target::Direct(target)) => Some(target),
            Op::Call(Target::Slot(slot)) => image.slot(slot, Slots::InImage),
            _ => None,
        };
        if let Some(target) = target
            && !inside(target)
        {
            out.push((target, state.argument(0) == Value::Argument(arg)));
        }
        ControlFlow::Continue(())
    });
    out
}

// The wire encoder allocates its buffer with alloc(1, 1) and writes the ETF version byte right after.
fn locate_alloc_in_encode_wire(image: &Image, (start, end): (usize, usize)) -> Result<usize, String> {
    let code = ops::code(image, start, end);
    let mut found = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        let target = match insn.op {
            Op::Call(Target::Direct(target)) => Some(target),
            Op::Call(Target::Slot(slot)) => image.slot(slot, Slots::InImage),
            _ => None,
        };
        let after = code.partition_point(|next| next.at <= insn.at);
        if let Some(target) = target
            && !(start..end).contains(&target)
            && state.argument(0) == Value::Constant(1)
            && state.argument(1) == Value::Constant(1)
            && code[after..]
                .iter()
                .take(ETF_WINDOW)
                .take_while(|next| !matches!(next.op, Op::Call(_)))
                .any(|next| match next.op {
                    Op::Immediate { value, .. } => value == u64::from(ETF_VERSION),
                    Op::Store {
                        src: Operand::Imm(value),
                        ..
                    } => value == i64::from(ETF_VERSION),
                    _ => false,
                })
        {
            found.push(target);
        }
        ControlFlow::Continue(())
    });
    found.sort_unstable();
    found.dedup();
    let [alloc] = found[..] else {
        return Err(format!("gateway: alloc not unique ({} matches)", found.len()));
    };
    Ok(alloc)
}

fn locate_logger(image: &Image) -> Vec<(usize, usize)> {
    let mut loggers: Vec<(usize, usize)> = image
        .find(b"<token>")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|lea| image.function_bounds(lea))
        .collect();
    if loggers.is_empty() && !image.arm64 {
        // Newer builds keep the format template in a slice table, so the logger is found by the
        // transport.rs logging location: the only one whose single caller is a tiny wrapper that
        // calls it first, then the wire encoder.
        loggers = image
            .functions_at_column(b"gateway/src/transport.rs", 9)
            .into_iter()
            .filter(|&(start, _)| {
                let [site] = image.callers(start)[..] else {
                    return false;
                };
                let Some((from, to)) = image.function_bounds(site) else {
                    return false;
                };
                to - from <= 0x80
                    && image
                        .calls_in(from, to)
                        .first()
                        .is_some_and(|&(_, target)| target == start)
            })
            .collect();
    }
    loggers.sort_unstable();
    loggers.dedup();
    loggers
}

fn locate_outbound(image: &Image, fh_start: usize) -> Result<Outbound, String> {
    // 1. "<token>" -> log_outbound_frame -> unique caller encode_outbound_message.
    let loggers = locate_logger(image);
    let [(log_start, log_end)] = loggers[..] else {
        return Err(format!(
            "gateway: outbound logger not unique ({} matches)",
            loggers.len()
        ));
    };
    // Linux inlines the logger into the encoder, which the transport calls from many sites.
    let (enc_start, enc_end) = match image.callers(log_start)[..] {
        [] => return Err("gateway: outbound logger has no callers".to_owned()),
        [site] => image
            .function_bounds(site)
            .ok_or("gateway: outbound encoder bounds missing")?,
        _ => (log_start, log_end),
    };
    // Windows keeps the encoder's unwind cleanup in funclets right after it, each spilling its establisher frame first.
    let (mut funclets, mut end) = (Vec::new(), enc_end);
    while let Ok(abi @ Abi::Win64) = arguments::abi(image)
        && let Some(funclet) = (end..end + 16).find_map(|at| image.function_bounds(at))
        && let Some(first) = ops::code(image, funclet.0, funclet.0 + 16).first().copied()
        && let Op::Store {
            src: Operand::Reg(spilled),
            mem: Mem {
                base: Some(Reg::SP), ..
            },
            ..
        } = first.op
        && spilled == flow::argument_registers(abi)[1]
    {
        funclets.push(funclet);
        end = funclet.1;
    }
    // The encoder writes its frame through a hidden pointer and gets the session and then the text.
    let enc_calls = calls(image, Returns::ThroughOutput, (enc_start, enc_end), &funclets, 1);
    let alloc = enc_calls
        .iter()
        .find_map(|&(target, _)| {
            let bounds = image.function_bounds(target).filter(|&(from, _)| from == target)?;
            locate_alloc_in_encode_wire(image, bounds).ok()
        })
        .ok_or("gateway: encode_wire callee missing")?;
    let mut drops: Vec<usize> = enc_calls
        .iter()
        .filter(|&&(_, text)| text)
        .map(|&(target, _)| target)
        .collect();
    drops.sort_unstable();
    drops.dedup();
    let [drop_string] = drops[..] else {
        return Err(format!(
            "gateway: drop_string callee not unique ({} matches)",
            drops.len()
        ));
    };

    // 2. "gateway: background request dropped" -> push_command -> push_foreground.
    let mut cmd_fns: Vec<(usize, usize)> = image
        .find(b"gateway: background request dropped")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|lea| image.function_bounds(lea))
        .collect();
    cmd_fns.sort_unstable();
    cmd_fns.dedup();
    let [(cmd_start, cmd_end)] = cmd_fns[..] else {
        return Err(format!("gateway: push_command not unique ({} matches)", cmd_fns.len()));
    };
    // Newer builds queue typed commands, so there is no string push to hook there.
    let cmd_calls = calls(image, Returns::InRegister, (cmd_start, cmd_end), &[], 0);
    let push_fg = cmd_calls
        .windows(2)
        .find(|pair| pair[1].1 && cmd_calls.first().is_some_and(|first| first.0 == pair[0].0))
        .map(|pair| pair[1].0);
    let commands = if push_fg.is_none() {
        commands(image, (cmd_start, cmd_end))
    } else {
        Err("gateway: this build queues command strings".to_owned())
    };

    // 3. Inside frame_handler, `build_identify` (unique callee loading `{"op":`) is
    // immediately followed by `Vec<SessionAction>::push(events, &action)`.
    let (_, fh_end) = image
        .function_bounds(fh_start)
        .ok_or("gateway: frame handler bounds missing")?;
    // Newer builds write `{"op":` as immediates and load only the `,"d":` piece.
    let mut identify_fns: Vec<usize> = image
        .find(b"{\"op\":")
        .into_iter()
        .flat_map(|at| {
            // Rust fmt::Arguments compressed template may start 1 byte earlier (`\x06{"op":`).
            let mut refs = image.lea_refs(at);
            if at > 0 {
                refs.extend(image.lea_refs(at - 1));
            }
            refs
        })
        .chain(image.find(b",\"d\":").into_iter().flat_map(|at| image.lea_refs(at)))
        .filter_map(|lea| image.function_start(lea))
        .collect();
    identify_fns.sort_unstable();
    identify_fns.dedup();
    let fh_calls: Vec<usize> = image
        .calls_in(fh_start, fh_end)
        .into_iter()
        .map(|(_, target)| target)
        .filter(|target| !(fh_start..fh_end).contains(target))
        .collect();
    let id_pos = fh_calls
        .iter()
        .position(|t| identify_fns.contains(t))
        .ok_or("gateway: build_identify call missing in frame_handler")?;
    let events_push = *fh_calls
        .get(id_pos + 1)
        .ok_or("gateway: events_push callee missing after build_identify")?;

    Ok(Outbound {
        encode: enc_start,
        push_fg,
        events_push,
        alloc,
        drop_string,
        commands,
    })
}

pub fn install(image: &Image) -> String {
    let target = match frame(image) {
        Ok(target) => target,
        Err(error) => return error,
    };
    // Locate outbound targets before patching `target`, while all code bytes are untouched.
    let outbound = locate_outbound(image, target);
    let wake = wake(image, target);
    // SAFETY: target starts the frame handler and the detour matches its ABI.
    let inbound_status = match unsafe { Hook::install(target, detour as *const () as usize, &TRAMPOLINE) } {
        Ok(_) => format!("gateway: hooked at {target:#x}{}", install_wake(wake)),
        Err(err) => return format!("gateway: hook failed: {err}"),
    };
    match outbound {
        Ok(out) => {
            PHOENIX_ALLOC.store(out.alloc, Ordering::Release);
            PHOENIX_DROP_STRING.store(out.drop_string, Ordering::Release);
            EVENTS_PUSH.store(out.events_push, Ordering::Release);
            #[cfg(target_arch = "aarch64")]
            let enc_detour = eq_gateway_encode_entry as *const () as usize;
            #[cfg(not(target_arch = "aarch64"))]
            let enc_detour = encode_detour as *const () as usize;
            // SAFETY: both targets start their respective Phoenix functions and detours match their ABIs.
            let push_ok = out.push_fg.map(|push_fg| unsafe {
                Hook::install(push_fg, push_fg_detour as *const () as usize, &OUT_PUSH_TRAMP)
            });
            let enc_ok = unsafe { Hook::install(out.encode, enc_detour, &OUT_ENCODE_TRAMP) };
            #[cfg(target_arch = "aarch64")]
            let commands = String::new();
            #[cfg(not(target_arch = "aarch64"))]
            let commands = match &out.commands {
                Ok(commands) => {
                    DROP_COMMAND.store(commands.drop_command, Ordering::Release);
                    // SAFETY: each target starts its Phoenix function and the detours match their ABIs. Raw
                    // commands need the serializer hook, so the others go in only after it.
                    let hooked = unsafe {
                        Hook::install(
                            commands.serialize,
                            serialize_detour as *const () as usize,
                            &OUT_SERIALIZE_TRAMP,
                        )
                        .and_then(|_| {
                            commands.offline.map_or(Ok(()), |offline| {
                                Hook::install(offline, offline_detour as *const () as usize, &OUT_OFFLINE_TRAMP)
                                    .map(drop)
                            })
                        })
                        .and_then(|_| {
                            Hook::install(
                                commands.suppress,
                                suppress_detour as *const () as usize,
                                &OUT_SUPPRESS_TRAMP,
                            )
                        })
                        .and_then(|_| Hook::install(commands.send, send_detour as *const () as usize, &OUT_SEND_TRAMP))
                    };
                    match hooked {
                        Ok(_) => format!(
                            ", commands hooked at {:#x}, {:#x}{} and {:#x}",
                            commands.serialize,
                            commands.suppress,
                            commands.offline.map_or(String::new(), |at| format!(", {at:#x}")),
                            commands.send
                        ),
                        Err(e) => format!(" (command hooks failed: {e})"),
                    }
                }
                Err(e) if out.push_fg.is_none() => format!(" ({e})"),
                Err(_) => String::new(),
            };
            match (push_ok, enc_ok) {
                (Some(Ok(_)), Ok(_)) => format!(
                    "{inbound_status}, outbound hooked at {:#x} and {:#x}{commands}",
                    out.push_fg.unwrap_or_default(),
                    out.encode
                ),
                (None, Ok(_)) => format!("{inbound_status}, outbound hooked at {:#x}{commands}", out.encode),
                (Some(Err(e)), _) | (_, Err(e)) => format!("{inbound_status} (outbound hook failed: {e}){commands}"),
            }
        }
        Err(err) => format!("{inbound_status} (outbound unavailable: {err})"),
    }
}

#[cfg(test)]
mod tests {
    use crate::api::gateway::GatewayOp;
    use crate::utils::arguments::Abi;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Pins};

    #[test]
    fn only_protocol_and_background_frames_bypass_push_fg() {
        let bypassing: Vec<u8> = (0..=u8::MAX)
            .filter(|&code| GatewayOp::from_code(code).is_some_and(super::bypasses_push_fg))
            .collect();
        assert_eq!(bypassing, [1, 2, 3, 6, 30, 38]);
    }

    #[test]
    fn locates_the_frame_handler() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let frame = super::frame(&image).unwrap_or_else(|refusal| panic!("{variable}: {refusal}"));
            Pins::open(&image, "gateway").address("frame_handler", frame);
        }
    }

    #[test]
    fn locates_the_session_tick_and_deadline() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let frame = super::frame(&image).unwrap_or_else(|refusal| panic!("{variable}: {refusal}"));
            let wake = super::wake(&image, frame).unwrap_or_else(|refusal| panic!("{variable}: {refusal}"));
            let mut pins = Pins::open(&image, "gateway_wake");
            pins.address("tick", wake.tick);
            pins.address("deadline", wake.deadline);
        }
    }

    #[test]
    fn locates_the_outbound_gateway_hooks() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let fh = super::frame(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let out = super::locate_outbound(&image, fh).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let mut pins = Pins::open(&image, "gateway_outbound");
            pins.address("encode", out.encode);
            pins.pin("push_fg", out.push_fg.map(|at| Address(at - image.base)));
            pins.address("events_push", out.events_push);
            pins.address("alloc", out.alloc);
            pins.address("drop_string", out.drop_string);
            if let (Ok(Abi::Win64 | Abi::SysV), Err(err)) = (super::arguments::abi(&image), &out.commands) {
                panic!("{variable}: {err}");
            }
            let commands = out.commands.as_ref().ok();
            for (name, at) in [
                ("command_suppress", commands.map(|c| c.suppress)),
                ("command_offline", commands.and_then(|c| c.offline)),
                ("command_serialize", commands.map(|c| c.serialize)),
                ("command_send", commands.map(|c| c.send)),
                ("command_drop", commands.map(|c| c.drop_command)),
            ] {
                pins.pin(name, at.map(|at| Address(at - image.base)));
            }
        }
    }
}
