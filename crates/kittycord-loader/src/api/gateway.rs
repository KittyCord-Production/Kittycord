use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use serde_json::{Map, Value, value::RawValue};

use crate::log;

pub enum Verdict {
    Pass,
    Replace(String),
    Drop,
}

type Before = Arc<dyn Fn(&str, &str) -> Verdict + Send + Sync>;
type After = Arc<dyn Fn(&str, &str) + Send + Sync>;

#[derive(Clone)]
enum Handler {
    Before(Before),
    After(After),
}

// Who registered an entry. One owner's "*" entry is skipped for an event its
// own named entry of the same kind already takes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Owner(u64);

impl Owner {
    pub fn new() -> Owner {
        Owner(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

impl Default for Owner {
    fn default() -> Owner {
        Owner::new()
    }
}

struct Entry {
    id: u64,
    owner: Owner,
    event: String,
    handler: Handler,
}

static ENTRIES: RwLock<Vec<Entry>> = RwLock::new(Vec::new());
static ENTRIES_COUNT: AtomicUsize = AtomicUsize::new(0);
static OUTBOUND_COUNT: AtomicUsize = AtomicUsize::new(0);
static NEXT: AtomicU64 = AtomicU64::new(1);
static OUTBOUND_PENDING: AtomicBool = AtomicBool::new(false);
static OUTBOUND_QUEUE: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
const MAX_QUEUED_SENDS: usize = 64;

pub fn has_queued_sends() -> bool {
    OUTBOUND_PENDING.load(Ordering::Acquire)
}

pub fn enqueue_send(op: u8, d: &serde_json::Value) -> Result<(), String> {
    let wire = serde_json::json!({ "op": op, "d": d }).to_string();
    let mut q = OUTBOUND_QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if q.len() >= MAX_QUEUED_SENDS {
        q.pop_front();
    }
    q.push_back(wire);
    OUTBOUND_PENDING.store(true, Ordering::Release);
    drop(q);
    crate::patches::gateway::send_queued();
    Ok(())
}

pub fn drain_queued_sends() -> Vec<String> {
    if !OUTBOUND_PENDING.swap(false, Ordering::AcqRel) {
        return Vec::new();
    }
    let mut q = OUTBOUND_QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    q.drain(..).collect()
}

fn add(owner: Owner, event: &str, handler: Handler) -> u64 {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut entries) = ENTRIES.write() {
        entries.push(Entry {
            id,
            owner,
            event: event.to_owned(),
            handler,
        });
        ENTRIES_COUNT.store(entries.len(), Ordering::Release);
        let out = entries.iter().filter(|e| e.event.starts_with("equicord:out:")).count();
        OUTBOUND_COUNT.store(out, Ordering::Release);
    }
    id
}

pub fn before(owner: Owner, event: &str, handler: impl Fn(&str, &str) -> Verdict + Send + Sync + 'static) -> u64 {
    add(owner, event, Handler::Before(Arc::new(handler)))
}

pub fn after(owner: Owner, event: &str, handler: impl Fn(&str, &str) + Send + Sync + 'static) -> u64 {
    add(owner, event, Handler::After(Arc::new(handler)))
}

pub fn remove(id: u64) {
    if let Ok(mut entries) = ENTRIES.write() {
        entries.retain(|entry| entry.id != id);
        ENTRIES_COUNT.store(entries.len(), Ordering::Release);
        let out = entries.iter().filter(|e| e.event.starts_with("equicord:out:")).count();
        OUTBOUND_COUNT.store(out, Ordering::Release);
    }
}

pub fn has_before(event: &str) -> bool {
    if ENTRIES_COUNT.load(Ordering::Acquire) == 0 {
        return false;
    }
    ENTRIES.read().is_ok_and(|entries| {
        entries
            .iter()
            .any(|entry| matches!(entry.handler, Handler::Before(_)) && entry.event == event)
    })
}

pub fn has_after(event: &str) -> bool {
    if ENTRIES_COUNT.load(Ordering::Acquire) == 0 {
        return false;
    }
    ENTRIES.read().is_ok_and(|entries| {
        entries
            .iter()
            .any(|entry| matches!(entry.handler, Handler::After(_)) && entry.event == event)
    })
}

#[cfg(test)]
pub fn registered(event: &str) -> usize {
    ENTRIES
        .read()
        .map_or(0, |entries| entries.iter().filter(|entry| entry.event == event).count())
}

fn handlers(event: &str) -> Vec<Handler> {
    ENTRIES
        .read()
        .map(|entries| {
            let named = |entry: &&Entry| entry.event == event;
            let wildcard = |entry: &&Entry| {
                entry.event == "*"
                    && !event.starts_with("equicord:")
                    && !entries.iter().filter(named).any(|other| {
                        other.owner == entry.owner
                            && matches!(
                                (&other.handler, &entry.handler),
                                (Handler::Before(_), Handler::Before(_)) | (Handler::After(_), Handler::After(_))
                            )
                    })
            };
            entries
                .iter()
                .filter(|entry| named(entry) || wildcard(entry))
                .map(|entry| entry.handler.clone())
                .collect()
        })
        .unwrap_or_default()
}

pub struct Dispatch {
    event: String,
    data: String,
    after: Vec<After>,
    ingest_state: bool,
    pub frame: Option<Vec<u8>>,
}

impl Dispatch {
    pub fn finish(self) {
        if self.ingest_state {
            crate::api::state::ingest(&self.event, &self.data);
        }
        for handler in self.after {
            handler(&self.event, &self.data);
        }
    }
}

pub const LOCAL_EVENTS: [&str; 10] = [
    "MESSAGE_CREATE",
    "MESSAGE_UPDATE",
    "MESSAGE_DELETE",
    "MESSAGE_DELETE_BULK",
    "MESSAGE_REACTION_ADD",
    "MESSAGE_REACTION_REMOVE",
    "TYPING_START",
    "PRESENCE_UPDATE",
    "CHANNEL_UPDATE",
    "THREAD_UPDATE",
];
pub(crate) const LOCAL_QUEUE: usize = 64;

enum LocalEvent {
    Gateway(&'static str, String),
    MessagePatch {
        channel_id: String,
        message_id: String,
        guild_id: Option<String>,
        fields: Map<String, Value>,
        refresh_accessories: bool,
    },
}

pub(crate) struct LocalFrame {
    pub(crate) bytes: Vec<u8>,
    pub(crate) updated_message: Option<LocalMessageUpdate>,
}

pub(crate) struct LocalMessageUpdate {
    pub(crate) channel_id: String,
    pub(crate) message_id: String,
    pub(crate) refresh_accessories: bool,
}

static LOCAL: Mutex<VecDeque<LocalEvent>> = Mutex::new(VecDeque::new());
static LOCAL_READY: AtomicBool = AtomicBool::new(false);
static LOCAL_PENDING: AtomicBool = AtomicBool::new(false);

pub fn enable_local() {
    LOCAL_READY.store(true, Ordering::Release);
}

pub fn disable_local() {
    if let Ok(mut queue) = LOCAL.lock() {
        LOCAL_READY.store(false, Ordering::Release);
        queue.clear();
        LOCAL_PENDING.store(false, Ordering::Release);
    }
}

pub fn has_local_frames() -> bool {
    LOCAL_PENDING.load(Ordering::Acquire)
}

pub fn dispatch_local(event: &str, data: &str) -> Result<(), String> {
    let Some(event) = LOCAL_EVENTS.into_iter().find(|known| *known == event) else {
        return Err(format!("{event} cannot be dispatched locally"));
    };
    if !serde_json::from_str::<&RawValue>(data).is_ok_and(|raw| raw.get().starts_with('{')) {
        return Err("the data must be a JSON object".to_owned());
    }
    enqueue_local_event(LocalEvent::Gateway(event, data.to_owned()))
}

fn enqueue_local_event(event: LocalEvent) -> Result<(), String> {
    let mut local = LOCAL.lock().map_err(|_| "local events are not available".to_owned())?;
    if !LOCAL_READY.load(Ordering::Acquire) {
        return Err("local events are not available".to_owned());
    }
    if local.len() >= LOCAL_QUEUE {
        return Err(format!("{LOCAL_QUEUE} local events are already waiting"));
    }
    local.push_back(event);
    LOCAL_PENDING.store(true, Ordering::Release);
    Ok(())
}

pub(crate) fn is_message_patch_field(key: &str) -> bool {
    !key.starts_with("__equicord") && !matches!(key, "id" | "channel_id" | "guild_id")
}

pub fn queue_message_patch(
    channel_id: &str,
    message_id: &str,
    guild_id: Option<&str>,
    fields: &Map<String, Value>,
    refresh_accessories: bool,
) -> bool {
    if !LOCAL_READY.load(Ordering::Acquire)
        || ![channel_id, message_id]
            .into_iter()
            .all(|id| id.parse::<u64>().is_ok_and(crate::plugin_api::extensions::is_snowflake))
    {
        return false;
    }
    let fields: Map<_, _> = fields
        .iter()
        .filter(|(key, _)| is_message_patch_field(key))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    !fields.is_empty()
        && enqueue_local_event(LocalEvent::MessagePatch {
            channel_id: channel_id.to_owned(),
            message_id: message_id.to_owned(),
            guild_id: guild_id.map(str::to_owned),
            fields,
            refresh_accessories,
        })
        .is_ok()
}

// If Phoenix has just received a newer update, only pass through local fields
// which it did not replace. Deletions invalidate the whole pending update.
pub fn supersede_message_patch(channel_id: &str, message_id: &str, newer: Option<&Map<String, Value>>) {
    if !has_local_frames() {
        return;
    }
    let Ok(mut queue) = LOCAL.lock() else { return };
    queue.retain_mut(|event| {
        let LocalEvent::MessagePatch {
            channel_id: channel,
            message_id: message,
            fields,
            ..
        } = event
        else {
            return true;
        };
        if channel != channel_id || message != message_id {
            return true;
        }
        let Some(newer) = newer else { return false };
        fields.retain(|key, _| !newer.contains_key(key));
        !fields.is_empty()
    });
    LOCAL_PENDING.store(!queue.is_empty(), Ordering::Release);
}

pub(crate) fn next_local_frame() -> Option<LocalFrame> {
    let event = {
        let mut local = LOCAL.lock().ok()?;
        let event = local.pop_front();
        LOCAL_PENDING.store(!local.is_empty(), Ordering::Release);
        event?
    };
    let (event, data, updated_message) = match event {
        LocalEvent::Gateway(event, data) => (event, data, None),
        LocalEvent::MessagePatch {
            channel_id,
            message_id,
            guild_id,
            mut fields,
            refresh_accessories,
        } => {
            fields.insert("channel_id".into(), Value::String(channel_id.clone()));
            fields.insert("id".into(), Value::String(message_id.clone()));
            if let Some(guild_id) = guild_id {
                fields.insert("guild_id".into(), Value::String(guild_id));
            }
            (
                "MESSAGE_UPDATE",
                Value::Object(fields).to_string(),
                Some(LocalMessageUpdate {
                    channel_id,
                    message_id,
                    refresh_accessories,
                }),
            )
        }
    };
    Some(LocalFrame {
        bytes: format!(r#"{{"op":0,"s":null,"t":"{event}","d":{data}}}"#).into_bytes(),
        updated_message,
    })
}

pub fn emit(event: &str, data: &str) {
    for handler in handlers(event) {
        if let Handler::After(handler) = handler {
            handler(event, data);
        }
    }
}

// Runs the before handlers of an event Phoenix raises in process. None means nobody listens.
pub fn local(event: &str, data: String) -> Option<Verdict> {
    if ENTRIES_COUNT.load(Ordering::Acquire) == 0 {
        return None;
    }
    let handlers = handlers(event);
    if handlers.is_empty() {
        return None;
    }
    let mut data = data;
    let mut changed = false;
    for handler in handlers {
        if let Handler::Before(handler) = handler {
            match handler(event, &data) {
                Verdict::Pass => {}
                Verdict::Replace(next) => {
                    data = next;
                    changed = true;
                }
                Verdict::Drop => return Some(Verdict::Drop),
            }
        }
    }
    Some(if changed { Verdict::Replace(data) } else { Verdict::Pass })
}

// Zero-allocation top-level JSON field peek for `"t"` (dispatch event name).
// Returns `Some(Some(name))` when `"t":"EVENT"` is found cleanly, `Some(None)` when `"t":null`
// (e.g. heartbeats/ACKs), or `None` to fall back to full `serde_json` parsing.
fn peek_top_level_event(frame: &[u8]) -> Option<Option<&str>> {
    let mut i = 0;
    let n = frame.len();
    while i < n && frame[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= n || frame[i] != b'{' {
        return None;
    }
    i += 1;
    let mut depth = 1usize;
    while i < n {
        let b = frame[i];
        if depth == 1 && b == b'"' {
            // Parse key at top level.
            let key_start = i + 1;
            i += 1;
            let mut escaped = false;
            while i < n {
                match frame[i] {
                    b'\\' => {
                        escaped = true;
                        i += 2;
                    }
                    b'"' => break,
                    _ => i += 1,
                }
            }
            if i >= n {
                return None;
            }
            let key = &frame[key_start..i];
            i += 1;
            while i < n && frame[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < n && frame[i] == b':' {
                i += 1;
                while i < n && frame[i].is_ascii_whitespace() {
                    i += 1;
                }
                if !escaped && key == b"t" {
                    if frame[i..].starts_with(b"null") {
                        return Some(None);
                    }
                    if i < n && frame[i] == b'"' {
                        let val_start = i + 1;
                        i += 1;
                        while i < n {
                            match frame[i] {
                                b'\\' => return None, // fall back for escaped strings
                                b'"' => {
                                    return std::str::from_utf8(&frame[val_start..i]).ok().map(Some);
                                }
                                _ => i += 1,
                            }
                        }
                    }
                    return None;
                }
            }
            continue;
        }
        match b {
            b'"' => {
                i += 1;
                while i < n {
                    match frame[i] {
                        b'\\' => i += 2,
                        b'"' => {
                            i += 1;
                            break;
                        }
                        _ => i += 1,
                    }
                }
            }
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                i += 1;
                if depth == 0 {
                    return Some(None);
                }
            }
            _ => i += 1,
        }
    }
    None
}

// Runs the before handlers on a JSON frame. None means nobody listens, so the
// original frame goes through untouched.
pub fn inbound(frame: &[u8]) -> Option<Dispatch> {
    let entries_empty = ENTRIES_COUNT.load(Ordering::Acquire) == 0;
    if let Some(peeked) = peek_top_level_event(frame) {
        let ev = peeked?;
        let ingest_state = crate::api::state::interested(ev);
        if !ingest_state && entries_empty {
            return None;
        }
        if !ingest_state && handlers(ev).is_empty() {
            return None;
        }
    }
    let mut envelope: BTreeMap<&str, &RawValue> = serde_json::from_slice(frame).ok()?;
    let event: String = serde_json::from_str(envelope.get("t")?.get()).ok()?;
    let ingest_state = crate::api::state::interested(&event);
    let handlers = if entries_empty { Vec::new() } else { handlers(&event) };
    if handlers.is_empty() && !ingest_state {
        return None;
    }

    let original = *envelope.get("d")?;
    let mut data = original.get().to_owned();
    let mut changed = false;
    let mut after = Vec::new();
    for handler in handlers {
        match handler {
            Handler::After(handler) => after.push(handler),
            Handler::Before(handler) => match handler(&event, &data) {
                Verdict::Pass => {}
                Verdict::Replace(next) if serde_json::from_str::<&RawValue>(&next).is_ok() => {
                    data = next;
                    changed = true;
                }
                Verdict::Replace(_) => log(&format!("gateway: a handler returned invalid JSON for {event}")),
                Verdict::Drop => {
                    // Keep the sequence number, Phoenix needs it to resume.
                    let dropped = RawValue::from_string("\"EQUICORD_DROPPED\"".to_owned()).ok()?;
                    let empty = RawValue::from_string("{}".to_owned()).ok()?;
                    envelope.insert("t", &dropped);
                    envelope.insert("d", &empty);
                    let frame = serde_json::to_vec(&envelope).ok();
                    return Some(Dispatch {
                        event,
                        data,
                        after: Vec::new(),
                        ingest_state: false,
                        frame,
                    });
                }
            },
        }
    }
    let frame = if changed {
        let raw = RawValue::from_string(data.clone()).ok()?;
        envelope.insert("d", &raw);
        serde_json::to_vec(&envelope).ok()
    } else {
        None
    };
    Some(Dispatch {
        event,
        data,
        after,
        ingest_state,
        frame,
    })
}

macro_rules! gateway_ops {
    ($($op:ident = $code:literal => $name:literal,)*) => {
        #[derive(Clone, Copy)]
        #[repr(u8)]
        pub enum GatewayOp {
            $($op = $code,)*
        }

        impl GatewayOp {
            pub fn from_code(code: u8) -> Option<GatewayOp> {
                match code {
                    $($code => Some(GatewayOp::$op),)*
                    _ => None,
                }
            }

            fn name(self) -> &'static str {
                match self {
                    $(GatewayOp::$op => $name,)*
                }
            }
        }
    };
}

gateway_ops! {
    Heartbeat = 1 => "HEARTBEAT",
    Identify = 2 => "IDENTIFY",
    PresenceUpdate = 3 => "PRESENCE_UPDATE",
    VoiceStateUpdate = 4 => "VOICE_STATE_UPDATE",
    VoiceServerPing = 5 => "VOICE_SERVER_PING",
    Resume = 6 => "RESUME",
    RequestGuildMembers = 8 => "REQUEST_GUILD_MEMBERS",
    CallConnect = 13 => "CALL_CONNECT",
    LazyRequest = 14 => "LAZY_REQUEST",
    StreamCreate = 18 => "STREAM_CREATE",
    StreamDelete = 19 => "STREAM_DELETE",
    StreamWatch = 20 => "STREAM_WATCH",
    StreamPing = 21 => "STREAM_PING",
    StreamSetPaused = 22 => "STREAM_SET_PAUSED",
    RequestForumUnreads = 28 => "REQUEST_FORUM_UNREADS",
    RemoteCommand = 30 => "REMOTE_COMMAND",
    RequestSoundboardSounds = 31 => "REQUEST_SOUNDBOARD_SOUNDS",
    RequestLastMessages = 34 => "REQUEST_LAST_MESSAGES",
    SearchRecentMembers = 35 => "SEARCH_RECENT_MEMBERS",
    GuildSubscriptionsBulk = 37 => "GUILD_SUBSCRIPTIONS_BULK",
    GuildChannelsResync = 38 => "GUILD_CHANNELS_RESYNC",
    RequestChannelMemberCount = 39 => "REQUEST_CHANNEL_MEMBER_COUNT",
    UpdateTimeSpentSessionId = 41 => "UPDATE_TIME_SPENT_SESSION_ID",
}

pub const UNKNOWN_OP: &str = "UNKNOWN";

pub fn op_name(op: u8) -> &'static str {
    GatewayOp::from_code(op).map_or(UNKNOWN_OP, GatewayOp::name)
}

pub fn has_outbound_listeners() -> bool {
    OUTBOUND_COUNT.load(Ordering::Acquire) != 0
}

fn outbound_handlers(key: &str) -> Vec<Handler> {
    ENTRIES
        .read()
        .map(|entries| {
            let named = |entry: &&Entry| entry.event == key;
            let wildcard = |entry: &&Entry| {
                entry.event == "equicord:out:*"
                    && !entries.iter().filter(named).any(|other| {
                        other.owner == entry.owner
                            && matches!(
                                (&other.handler, &entry.handler),
                                (Handler::Before(_), Handler::Before(_)) | (Handler::After(_), Handler::After(_))
                            )
                    })
            };
            entries
                .iter()
                .filter(|entry| named(entry) || wildcard(entry))
                .map(|entry| entry.handler.clone())
                .collect()
        })
        .unwrap_or_default()
}

pub enum OutboundVerdict {
    Pass,
    Replace(String),
    Drop,
}

pub struct OutboundDispatch {
    event: String,
    payload: String,
    after: Vec<After>,
    pub verdict: OutboundVerdict,
}

impl OutboundDispatch {
    pub fn finish(self) {
        if matches!(self.verdict, OutboundVerdict::Drop) {
            return;
        }
        for handler in self.after {
            handler(&self.event, &self.payload);
        }
    }
}

// Parses just the opcode of an outbound JSON frame (e.g. `{"op":3,"d":{...}}`).
pub fn outbound_op(bytes: &[u8]) -> Option<u8> {
    let envelope: BTreeMap<&str, &RawValue> = serde_json::from_slice(bytes).ok()?;
    serde_json::from_str::<u8>(envelope.get("op")?.get()).ok()
}

// Runs outbound before/after handlers on a JSON wire frame `{"op":N,"d":...}`.
// None means nobody listens to outbound frames for this op.
pub fn outbound(frame: &[u8]) -> Option<OutboundDispatch> {
    if !has_outbound_listeners() {
        return None;
    }
    let mut envelope: BTreeMap<&str, &RawValue> = serde_json::from_slice(frame).ok()?;
    let op: u8 = serde_json::from_str(envelope.get("op")?.get()).ok()?;
    let name = op_name(op);
    let key = format!("equicord:out:{name}");
    let handlers = outbound_handlers(&key);
    if handlers.is_empty() {
        return None;
    }
    let d_raw = envelope.get("d").map_or("null", |raw| raw.get());
    let mut current_d = d_raw.to_owned();
    let mut changed = false;
    let mut after = Vec::new();
    let make_payload = |d: &str| format!(r#"{{"op":{op},"name":"{name}","d":{d}}}"#);

    for handler in handlers {
        match handler {
            Handler::After(handler) => after.push(handler),
            Handler::Before(handler) => match handler(&key, &make_payload(&current_d)) {
                Verdict::Pass => {}
                Verdict::Drop => {
                    return Some(OutboundDispatch {
                        event: key,
                        payload: make_payload(&current_d),
                        after: Vec::new(),
                        verdict: OutboundVerdict::Drop,
                    });
                }
                Verdict::Replace(next) => {
                    if let Ok(parsed) = serde_json::from_str::<BTreeMap<String, Box<RawValue>>>(&next) {
                        if let Some(next_d) = parsed.get("d") {
                            current_d = next_d.get().to_owned();
                            changed = true;
                        }
                    } else {
                        log(&format!(
                            "gateway: an outbound handler returned invalid JSON for {name}"
                        ));
                    }
                }
            },
        }
    }

    let verdict = if changed {
        let raw = RawValue::from_string(current_d.clone()).ok()?;
        envelope.insert("d", &raw);
        let wire = serde_json::to_string(&envelope).ok()?;
        OutboundVerdict::Replace(wire)
    } else {
        OutboundVerdict::Pass
    };
    Some(OutboundDispatch {
        event: key,
        payload: make_payload(&current_d),
        after,
        verdict,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::Mutex;

    use crate::api::settings_model::tests::LOCK;

    const FRAME: &[u8] = br#"{"t":"TEST_EVENT","s":7,"op":0,"d":{"id":"123456789012345678","n":1}}"#;

    #[test]
    fn frames_nobody_listens_to_are_untouched() {
        let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the test holds LOCK, so no other test uses the variable.
        unsafe {
            std::env::set_var(
                "KITTYCORD_HOME",
                std::env::temp_dir().join(format!("eq-gateway-test-{}", std::process::id())),
            )
        };
        assert!(inbound(FRAME).is_none());
        let id = after(Owner::new(), "OTHER_EVENT", |_, _| {});
        assert!(inbound(FRAME).is_none());
        assert!(inbound(br#"{"t":null,"s":null,"op":11,"d":null}"#).is_none());
        assert!(inbound(b"\x83not json").is_none());
        remove(id);
    }

    #[test]
    fn before_handlers_chain_and_after_sees_the_result() {
        let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the test holds LOCK, so no other test uses the variable.
        unsafe {
            std::env::set_var(
                "KITTYCORD_HOME",
                std::env::temp_dir().join(format!("eq-gateway-test-{}", std::process::id())),
            )
        };
        let seen = Arc::new(Mutex::new(String::new()));
        let out = seen.clone();
        let owner = Owner::new();
        let ids = [
            before(owner, "TEST_EVENT", |_, _| Verdict::Replace(r#"{"n":2}"#.to_owned())),
            before(owner, "TEST_EVENT", |_, data| Verdict::Replace(data.replace('2', "3"))),
            before(owner, "TEST_EVENT", |_, _| Verdict::Replace("{broken".to_owned())),
            after(owner, "*", move |_, data| *out.lock().unwrap() = data.to_owned()),
        ];
        let dispatch = inbound(FRAME).unwrap();
        let frame: Value = serde_json::from_slice(dispatch.frame.as_ref().unwrap()).unwrap();
        assert_eq!(frame, json!({ "t": "TEST_EVENT", "s": 7, "op": 0, "d": { "n": 3 } }));
        dispatch.finish();
        assert_eq!(*seen.lock().unwrap(), r#"{"n":3}"#);
        ids.into_iter().for_each(remove);
    }

    #[test]
    fn dropped_events_keep_their_sequence() {
        let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the test holds LOCK, so no other test uses the variable.
        unsafe {
            std::env::set_var(
                "KITTYCORD_HOME",
                std::env::temp_dir().join(format!("eq-gateway-test-{}", std::process::id())),
            )
        };
        let id = before(Owner::new(), "TEST_EVENT", |_, _| Verdict::Drop);
        let dispatch = inbound(FRAME).unwrap();
        let frame: Value = serde_json::from_slice(dispatch.frame.as_ref().unwrap()).unwrap();
        assert_eq!(frame["s"], 7);
        assert_eq!(frame["t"], "EQUICORD_DROPPED");
        remove(id);
        assert!(inbound(FRAME).is_none());
    }

    #[test]
    fn an_owner_with_a_named_and_a_wildcard_entry_is_asked_once() {
        let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the test holds LOCK, so no other test uses the variable.
        unsafe {
            std::env::set_var(
                "KITTYCORD_HOME",
                std::env::temp_dir().join(format!("eq-gateway-test-{}", std::process::id())),
            )
        };
        let (mine, other) = (Owner::new(), Owner::new());
        let calls = Arc::new(Mutex::new(Vec::new()));
        let note = |name: &'static str| {
            let calls = calls.clone();
            move |_: &str, _: &str| calls.lock().unwrap().push(name)
        };
        let pass = |name: &'static str| {
            let note = note(name);
            move |event: &str, data: &str| {
                note(event, data);
                Verdict::Pass
            }
        };
        let ids = [
            before(mine, "TEST_EVENT", pass("mine before named")),
            before(mine, "KIND_EVENT", pass("mine before kind")),
            before(mine, "*", pass("mine before wildcard")),
            after(mine, "*", note("mine after wildcard")),
            before(other, "*", pass("other before wildcard")),
            after(mine, "TEST_EVENT", note("mine after named")),
        ];
        inbound(FRAME).unwrap().finish();
        assert_eq!(
            *calls.lock().unwrap(),
            ["mine before named", "other before wildcard", "mine after named"]
        );
        calls.lock().unwrap().clear();
        inbound(br#"{"t":"UNNAMED_EVENT","s":8,"op":0,"d":{}}"#)
            .unwrap()
            .finish();
        assert_eq!(
            *calls.lock().unwrap(),
            ["mine before wildcard", "other before wildcard", "mine after wildcard"]
        );
        calls.lock().unwrap().clear();
        inbound(br#"{"t":"KIND_EVENT","s":9,"op":0,"d":{}}"#).unwrap().finish();
        assert_eq!(
            *calls.lock().unwrap(),
            ["mine before kind", "other before wildcard", "mine after wildcard"]
        );
        ids.into_iter().for_each(remove);
    }

    #[test]
    fn outbound_frames_rewrite_drop_and_observe() {
        let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let wire = br#"{"op":3,"d":{"status":"online","activities":[],"afk":false}}"#;
        assert!(outbound(wire).is_none());

        let owner = Owner::new();
        let seen = Arc::new(Mutex::new(String::new()));
        let sink = seen.clone();
        let id_before = before(owner, "equicord:out:PRESENCE_UPDATE", |_, data| {
            let mut v: Value = serde_json::from_str(data).unwrap();
            v["d"]["status"] = json!("dnd");
            Verdict::Replace(v.to_string())
        });
        let id_after = after(owner, "equicord:out:*", move |_, data| {
            *sink.lock().unwrap() = data.to_owned();
        });

        let dispatch = outbound(wire).unwrap();
        let OutboundVerdict::Replace(rewritten) = &dispatch.verdict else {
            panic!("expected Replace");
        };
        let parsed: Value = serde_json::from_str(rewritten).unwrap();
        assert_eq!(parsed["op"], 3);
        assert_eq!(parsed["d"]["status"], "dnd");
        dispatch.finish();
        let obs: Value = serde_json::from_str(&seen.lock().unwrap()).unwrap();
        assert_eq!(obs["name"], "PRESENCE_UPDATE");
        assert_eq!(obs["d"]["status"], "dnd");

        remove(id_before);
        let id_drop = before(owner, "equicord:out:PRESENCE_UPDATE", |_, _| Verdict::Drop);
        let dropped = outbound(wire).unwrap();
        assert!(matches!(dropped.verdict, OutboundVerdict::Drop));
        remove(id_drop);
        remove(id_after);
        assert!(outbound(wire).is_none());
    }
}
