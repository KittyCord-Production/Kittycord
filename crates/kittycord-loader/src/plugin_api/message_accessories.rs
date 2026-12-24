use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::plugin_api::extensions::ExtensionEntry;

pub(crate) const FACTORY: &str = "messageAccessoryFactory";
pub(crate) const ACCESSORY: &str = "message_accessory";
pub(crate) const DECORATION: &str = "message_decoration";
pub(crate) const POPOVER: &str = "message_popover";
const MAX_ROWS: usize = 512;
const RETRY_AFTER: Duration = Duration::from_millis(500);

type RowId = (&'static str, u64, u64);
type FactoryId = (String, String);

enum Pending {
    Dispatch,
    Promise,
}

#[derive(Default)]
struct RenderedRow {
    request: u64,
    sent: Option<Instant>,
    pending: HashMap<FactoryId, Pending>,
    nodes: HashMap<FactoryId, Value>,
    props: Value,
}

#[derive(Default)]
struct RenderCache {
    rows: HashMap<RowId, RenderedRow>,
    order: VecDeque<RowId>,
}

static CACHE: Mutex<Option<RenderCache>> = Mutex::new(None);
static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

pub(crate) fn registry_changed() {
    *CACHE.lock().unwrap_or_else(|error| error.into_inner()) = None;
    super::message_decorations::request_redraw();
}

pub(crate) fn invalidate(channel: &str, message: &str) -> bool {
    let (Ok(channel), Ok(message)) = (channel.parse(), message.parse()) else {
        return false;
    };
    [ACCESSORY, DECORATION, POPOVER]
        .map(|slot| invalidate_slot(slot, channel, message))
        .contains(&true)
}

pub(crate) fn invalidate_slot(slot: &'static str, channel: u64, message: u64) -> bool {
    if !crate::plugin_api::extensions::has_visible_slot(slot) {
        return false;
    }
    let mut cache = CACHE.lock().unwrap_or_else(|error| error.into_inner());
    let Some(row) = cache
        .as_mut()
        .and_then(|cache| cache.rows.get_mut(&(slot, channel, message)))
    else {
        return false;
    };
    row.sent = None;
    row.pending.clear();
    true
}

pub(crate) fn refresh_decorations(author: Option<&str>) {
    let rows: Vec<RowId> = CACHE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .flat_map(|cache| cache.rows.keys())
        .filter(|(slot, ..)| *slot == DECORATION)
        .copied()
        .collect();
    let mut redraw = false;
    for (slot, channel, message) in rows {
        if author.is_none()
            || crate::api::state::message_author(&channel.to_string(), &message.to_string()).as_deref() == author
        {
            redraw |= invalidate_slot(slot, channel, message);
        }
    }
    if redraw {
        super::message_decorations::request_redraw();
    }
}

pub(crate) struct AccessoryChild {
    pub position: Option<f64>,
    pub entry: Option<ExtensionEntry>,
}

pub(crate) fn resolve(
    channel: u64,
    message: u64,
    entries: Vec<ExtensionEntry>,
    rendered_content: impl FnOnce() -> Option<String>,
) -> Vec<AccessoryChild> {
    let (resolved, request) = render(ACCESSORY, channel, message, entries, &Value::Null, |mut entry, node| {
        let position = entry.meta["position"].as_f64();
        let entry = if is_factory(&entry) {
            node.map(|node| {
                entry.meta["node"] = node.clone();
                entry
            })
        } else {
            Some(entry)
        };
        AccessoryChild { position, entry }
    });
    if let Some(mut request) = request {
        if let Some(content) = rendered_content() {
            request["renderedContent"] = Value::String(content);
        }
        crate::bridge::dispatch_event("equicord:render-message-accessories", request);
        #[cfg(all(
            not(test),
            any(windows, target_os = "macos", all(target_os = "linux", target_arch = "x86_64"))
        ))]
        crate::api::state::hydrate_accessory_history(channel, message);
    }
    resolved
}

pub(crate) fn resolve_nodes(
    slot: &'static str,
    channel: u64,
    message: u64,
    entries: Vec<ExtensionEntry>,
) -> Vec<ExtensionEntry> {
    resolve_nodes_with(slot, channel, message, entries, &Value::Null)
}

pub(crate) fn resolve_nodes_with(
    slot: &'static str,
    channel: u64,
    message: u64,
    entries: Vec<ExtensionEntry>,
    props: &Value,
) -> Vec<ExtensionEntry> {
    let (resolved, request) = render(slot, channel, message, entries, props, |mut entry, node| {
        if !is_factory(&entry) {
            return Some(entry);
        }
        let node = node?;
        if slot == POPOVER {
            if let (Some(meta), Some(item)) = (entry.meta.as_object_mut(), node.as_object()) {
                meta.extend(item.clone());
            }
        } else {
            entry.meta["node"] = node.clone();
        }
        Some(entry)
    });
    if let Some(request) = request {
        let event = if slot == POPOVER {
            "equicord:render-message-popover"
        } else {
            "equicord:render-message-decorations"
        };
        crate::bridge::dispatch_event(event, request);
        #[cfg(all(
            not(test),
            any(windows, target_os = "macos", all(target_os = "linux", target_arch = "x86_64"))
        ))]
        if slot == DECORATION {
            crate::api::state::hydrate_accessory_history(channel, message);
        }
    }
    resolved.into_iter().flatten().collect()
}

fn render<T>(
    slot: &'static str,
    channel: u64,
    message: u64,
    entries: Vec<ExtensionEntry>,
    props: &Value,
    mut resolve_child: impl FnMut(ExtensionEntry, Option<&Value>) -> T,
) -> (Vec<T>, Option<Value>) {
    // The upstream error boundary occupies a splice position even when its
    // renderer is empty. Keep that position until all insertions are applied.
    if channel == 0 || message == 0 || !entries.iter().any(is_factory) {
        return (
            entries.into_iter().map(|entry| resolve_child(entry, None)).collect(),
            None,
        );
    }

    let row_id = (slot, channel, message);
    let mut guard = CACHE.lock().unwrap_or_else(|error| error.into_inner());
    let cache = guard.get_or_insert_default();
    if !cache.rows.contains_key(&row_id) {
        if cache.order.len() == MAX_ROWS
            && let Some(oldest) = cache.order.pop_front()
        {
            cache.rows.remove(&oldest);
        }
        cache.order.push_back(row_id);
    }
    let row = cache.rows.entry(row_id).or_default();
    if row.props != *props {
        row.props = props.clone();
        row.sent = None;
    }
    // GPUI never waits on QuickJS. The previous result stays visible while a new one is pending.
    let needs_request = row.sent.is_none_or(|sent| {
        row.pending.values().any(|state| matches!(state, Pending::Dispatch)) && sent.elapsed() >= RETRY_AFTER
    });
    let request = needs_request.then(|| {
        row.request = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
        row.sent = Some(Instant::now());
        let factories: Vec<_> = entries
            .iter()
            .filter(|entry| is_factory(entry))
            .map(factory_id)
            .collect();
        row.pending = factories.iter().cloned().map(|id| (id, Pending::Dispatch)).collect();
        let mut request = json!({
            "channelId": channel.to_string(),
            "messageId": message.to_string(),
            "request": row.request.to_string(),
            "factories": factories,
        });
        if let (Some(request), Some(props)) = (request.as_object_mut(), props.as_object()) {
            request.extend(props.clone());
        }
        request
    });
    let resolved = entries
        .into_iter()
        .map(|entry| {
            let node = is_factory(&entry).then(|| row.nodes.get(&factory_id(&entry))).flatten();
            resolve_child(entry, node)
        })
        .collect();
    (resolved, request)
}

pub(crate) fn accept(slot: &'static str, owner: &str, payload: &Value) -> bool {
    let number = |field: &str| payload[field].as_str()?.parse::<u64>().ok();
    let (Some(channel), Some(message), Some(request), Some(id)) = (
        number("channelId"),
        number("messageId"),
        number("request"),
        payload["id"].as_str(),
    ) else {
        return false;
    };
    let id = (owner.to_owned(), id.to_owned());
    let mut cache = CACHE.lock().unwrap_or_else(|error| error.into_inner());
    let Some(row) = cache
        .as_mut()
        .and_then(|cache| cache.rows.get_mut(&(slot, channel, message)))
    else {
        return false;
    };
    if row.request != request {
        return false;
    }
    if payload["pending"] == true {
        let Some(waiting) = row.pending.get_mut(&id) else {
            return false;
        };
        *waiting = Pending::Promise;
    } else if row.pending.remove(&id).is_none() {
        return false;
    }
    let node = &payload["node"];
    let changed = if node.is_object() {
        if row.nodes.get(&id) == Some(node) {
            false
        } else {
            row.nodes.insert(id, node.clone());
            true
        }
    } else {
        row.nodes.remove(&id).is_some()
    };
    drop(cache);
    if changed {
        super::message_decorations::request_redraw();
    }
    true
}

pub(crate) fn is_factory(entry: &ExtensionEntry) -> bool {
    let flag = match entry.slot.as_str() {
        DECORATION => "messageDecorationFactory",
        POPOVER => "messagePopoverFactory",
        _ => FACTORY,
    };
    entry.meta[flag].as_bool() == Some(true)
}

fn factory_id(entry: &ExtensionEntry) -> FactoryId {
    (entry.owner.clone(), entry.id.clone())
}
