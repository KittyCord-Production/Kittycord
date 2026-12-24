#[cfg(feature = "quickjs")]
mod engine;
#[cfg(not(feature = "quickjs"))]
#[path = "stardust.rs"]
mod engine;
#[cfg(feature = "quickjs")]
mod prelude_bytecode;
#[cfg(not(feature = "quickjs"))]
pub(crate) use engine::fetch_public;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
#[cfg(windows)]
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, SyncSender, channel, sync_channel};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};

pub(crate) use engine::fits_pending;

use crate::api::gateway::Verdict;
use crate::api::settings_model;
use crate::patches::declared;
use crate::plugins::{self, Dev};
use crate::utils::image::Image;
use crate::{home, log};

include!(concat!(env!("OUT_DIR"), "/builtin.rs"));

// How long a Phoenix thread may wait on plugins before its data goes through unchanged.
// One-time multi-megabyte session bootstrap payloads (READY / READY_SUPPLEMENTAL) need more
// headroom for JSON parse/stringify across plugins than hot-path message events.
const BEFORE_LIMIT: Duration = Duration::from_millis(100);
const READY_BEFORE_LIMIT: Duration = Duration::from_millis(1500);

pub(crate) fn b64_decode(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity((s.len() / 4) * 3);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in s.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    out
}

fn before_limit(event: &str) -> Duration {
    match event {
        "READY" | "READY_SUPPLEMENTAL" => READY_BEFORE_LIMIT,
        _ => BEFORE_LIMIT,
    }
}

pub enum Task {
    #[cfg(windows)]
    ToolboxClick {
        owner: &'static plugins::Plugin,
        label: &'static str,
    },
    #[cfg(windows)]
    ToolboxRefresh,
    Before {
        event: String,
        data: String,
        deadline: Instant,
        reply: SyncSender<Verdict>,
    },
    After {
        event: String,
        data: String,
    },
    // Carries nothing. The engine taking it shows the JS thread runs again.
    Alive,
    RefreshSurface {
        owner: String,
        surface: String,
    },
    #[cfg(any(
        all(any(windows, target_os = "linux"), target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    RenderSurface {
        surface: &'static str,
        deadline: Instant,
        reply: SyncSender<()>,
    },
    #[cfg(any(
        all(any(windows, target_os = "linux"), target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    SurfaceFrame {
        window: u64,
        elements: String,
    },
    #[cfg(any(
        all(any(windows, target_os = "linux"), target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    SurfacePointer {
        surface: &'static str,
        element: u64,
        event: crate::plugin_api::surface_classes::SurfaceEvent,
        input: crate::plugin_api::surface_classes::MouseData,
        targets: crate::plugin_api::surface_classes::PointerTargets,
        flags: u8,
        deadline: Instant,
        reply: SyncSender<u8>,
    },
    #[cfg(any(
        all(any(windows, target_os = "linux"), target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    SurfaceFocus {
        path: Vec<(u64, &'static str)>,
        event: crate::plugin_api::surface_classes::SurfaceEvent,
        target: crate::plugin_api::surface_classes::FocusTarget,
        related: Option<crate::plugin_api::surface_classes::FocusTarget>,
    },
    Setting(String),
    #[cfg(feature = "quickjs")]
    Image {
        plugin: String,
        id: u32,
        result: Result<crate::plugin_api::images::Output, String>,
        slot: crate::plugin_api::images::Slot,
    },
    #[cfg(feature = "quickjs")]
    Settled {
        plugin: String,
        id: u32,
        json: String,
    },
    // Unloads the plugin with this name, then loads the source if there is one.
    Reload {
        name: String,
        source: Option<Source>,
    },
    // check is a setting's key and the value the user entered, None asks how the settings show.
    CheckSettings {
        plugin: String,
        check: Option<(String, String)>,
        deadline: Instant,
        reply: SyncSender<Option<String>>,
    },
    RenderUi {
        plugin: String,
        key: String,
        deadline: Instant,
        reply: SyncSender<Option<String>>,
    },
    UiAction {
        plugin: String,
        key: String,
        action: String,
        value: Option<String>,
        reply: SyncSender<()>,
    },
    RenderTab {
        plugin: String,
        deadline: Instant,
        reply: SyncSender<Option<String>>,
    },
    TabAction {
        plugin: String,
        action: String,
        value: Option<String>,
        reply: SyncSender<()>,
    },
    LocalWsEvent {
        plugin: String,
        id: u64,
        kind: String,
        data: String,
    },
    AudioEvent {
        plugin: String,
        id: u32,
        kind: &'static str,
        data: String,
    },
    // Internal wake sentinel pushed to TASKS to wake a sleeping engine when HIGH_TASKS receives work.
    Wake,
}

pub struct Source {
    name: String,
    manifest: Value,
    authors: &'static [Dev],
    tags: &'static [&'static str],
    enabled: bool,
    required: bool,
    vencord: bool,
    modified: bool,
    userplugin: bool,
    patches: Vec<Value>,
    code: Cow<'static, str>,
}

impl Source {
    fn enabled(&self) -> bool {
        plugins::is_enabled(&self.name, self.required, self.enabled)
    }
}

static TASKS: Mutex<Option<Sender<Task>>> = Mutex::new(None);
static HIGH_TASKS: Mutex<Option<Sender<Task>>> = Mutex::new(None);
static WAKE_PENDING: AtomicBool = AtomicBool::new(false);

fn send(task: Task) -> bool {
    let sender = TASKS.lock().ok().and_then(|tasks| tasks.clone());
    sender.is_some_and(|sender| sender.send(task).is_ok())
}

#[cfg(windows)]
struct ToolboxActions {
    owner: &'static plugins::Plugin,
    labels: Arc<[&'static str]>,
}

#[cfg(windows)]
static TOOLBOX: Mutex<BTreeMap<&'static str, ToolboxActions>> = Mutex::new(BTreeMap::new());

#[cfg(windows)]
pub(crate) fn toolbox_labels(plugin: &plugins::Plugin) -> Arc<[&'static str]> {
    TOOLBOX
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(plugin.name)
        .filter(|actions| std::ptr::eq(actions.owner, plugin) && plugin.enabled())
        .map(|actions| actions.labels.clone())
        .unwrap_or_default()
}

#[cfg(windows)]
pub(crate) fn toolbox_click(owner: &'static plugins::Plugin, label: &'static str) {
    if toolbox_labels(owner).contains(&label) {
        send(Task::ToolboxClick { owner, label });
    }
}

#[cfg(windows)]
pub(crate) fn refresh_toolbox() {
    send(Task::ToolboxRefresh);
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn surface_frame(window: u64, elements: String) -> bool {
    send_priority(Task::SurfaceFrame { window, elements })
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn render_surface(surface: &'static str, deadline: Instant) {
    if Instant::now() >= deadline {
        return;
    }
    let (reply, answer) = sync_channel(1);
    if send_priority(Task::RenderSurface {
        surface,
        deadline,
        reply,
    }) {
        let _ = answer.recv_timeout(deadline.saturating_duration_since(Instant::now()));
    }
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn surface_pointer(
    surface: &'static str,
    element: u64,
    event: crate::plugin_api::surface_classes::SurfaceEvent,
    input: crate::plugin_api::surface_classes::MouseData,
    targets: crate::plugin_api::surface_classes::PointerTargets,
    flags: u8,
    deadline: Instant,
) -> u8 {
    if Instant::now() >= deadline {
        return flags;
    }
    let (reply, answer) = sync_channel(1);
    // Frames, focus notifications and pointer capture share the queue so
    // capture can use the mount that GPUI drew before dispatching this input.
    if !send_priority(Task::SurfacePointer {
        surface,
        element,
        event,
        input,
        targets,
        flags,
        deadline,
        reply,
    }) {
        return flags;
    }
    answer
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .unwrap_or(flags)
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn surface_focus(
    path: &[(u64, &'static str)],
    event: crate::plugin_api::surface_classes::SurfaceEvent,
    target: crate::plugin_api::surface_classes::FocusTarget,
    related: Option<crate::plugin_api::surface_classes::FocusTarget>,
) {
    if !path.is_empty() {
        send_priority(Task::SurfaceFocus {
            path: path.to_vec(),
            event,
            target,
            related,
        });
    }
}

fn update_message(channel_id: &str, message_id: &str, patch: Value) -> bool {
    if !crate::api::state::patch_message(channel_id, message_id, &patch) {
        return false;
    }
    if let Value::Object(mut fields) = patch
        && !fields.is_empty()
    {
        fields.insert("id".to_owned(), Value::from(message_id));
        fields.insert("channel_id".to_owned(), Value::from(channel_id));
        send_after("MESSAGE_UPDATE", &Value::Object(fields).to_string());
    }
    true
}

fn send_priority(task: Task) -> bool {
    let high = HIGH_TASKS.lock().ok().and_then(|tasks| tasks.clone());
    if let Some(high_sender) = high {
        if high_sender.send(task).is_ok() {
            if !WAKE_PENDING.swap(true, Ordering::SeqCst) {
                let _ = send(Task::Wake);
            }
            return true;
        }
        return false;
    }
    send(task)
}

fn clear_wake() {
    WAKE_PENDING.store(false, Ordering::SeqCst);
}

const AFTER_QUEUE: usize = 4096;
static AFTER_QUEUED: AtomicUsize = AtomicUsize::new(0);
static AFTER_DROPPED: AtomicUsize = AtomicUsize::new(0);
static DROPS_REPORTED: Mutex<Option<Instant>> = Mutex::new(None);
const DROPS_REPORTED_EVERY: Duration = Duration::from_secs(10);

fn send_after(event: &str, data: &str) -> bool {
    if AFTER_QUEUED.load(Ordering::Relaxed) >= AFTER_QUEUE {
        AFTER_DROPPED.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    AFTER_QUEUED.fetch_add(1, Ordering::Relaxed);
    if send(Task::After {
        event: event.to_owned(),
        data: data.to_owned(),
    }) {
        return true;
    }
    after_taken();
    false
}

fn after_taken() {
    let waiting = AFTER_QUEUED
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |queued| queued.checked_sub(1))
        .map_or(0, |before| before - 1);
    if AFTER_DROPPED.load(Ordering::Relaxed) == 0 {
        return;
    }
    let Ok(mut reported) = DROPS_REPORTED.lock() else {
        return;
    };
    if waiting > 0 && reported.is_some_and(|at| at.elapsed() < DROPS_REPORTED_EVERY) {
        return;
    }
    *reported = Some(Instant::now());
    drop(reported);
    log(&format!(
        "plugins: {} events never reached plugins, {AFTER_QUEUE} were already waiting",
        AFTER_DROPPED.swap(0, Ordering::Relaxed)
    ));
}

static STALLED: AtomicBool = AtomicBool::new(false);

fn task_done() {
    if STALLED.swap(false, Ordering::Relaxed) {
        log("plugins: the JS thread answers again, plugins see gateway data before Discord again");
    }
}

pub fn audio_event(plugin: &str, id: u32, kind: &'static str, data: Value) {
    send_priority(Task::AudioEvent {
        plugin: plugin.to_owned(),
        id,
        kind,
        data: data.to_string(),
    });
}

pub fn dispatch_event(event: &str, data: Value) {
    try_dispatch_event(event, data);
}

pub(crate) fn try_dispatch_event(event: &str, data: Value) -> bool {
    send_after(event, &data.to_string())
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn dispatch_input_notification(event: &str) {
    // Keep native input notifications ordered with SurfaceClasses capture.
    send_priority(Task::After {
        event: event.into(),
        data: "{}".into(),
    });
}

fn ask(event: &str, data: &str) -> Verdict {
    if STALLED.load(Ordering::Relaxed) {
        return Verdict::Pass;
    }
    let (reply, answer) = sync_channel(1);
    let limit = before_limit(event);
    let deadline = Instant::now() + limit;
    if !send_priority(Task::Before {
        event: event.to_owned(),
        data: data.to_owned(),
        deadline,
        reply,
    }) {
        return Verdict::Pass;
    }
    answer.recv_timeout(limit).unwrap_or_else(|_| {
        if !STALLED.swap(true, Ordering::Relaxed) {
            log(&format!(
                "gateway: plugins took too long on {event}, gateway data goes through unchanged until the JS thread answers"
            ));
            send_priority(Task::Alive);
        }
        Verdict::Pass
    })
}

fn ask_settings(plugin: &str, check: Option<(String, String)>) -> Option<String> {
    if STALLED.load(Ordering::Relaxed) {
        return None;
    }
    let (reply, answer) = sync_channel(1);
    let deadline = Instant::now() + BEFORE_LIMIT;
    if !send_priority(Task::CheckSettings {
        plugin: plugin.to_owned(),
        check,
        deadline,
        reply,
    }) {
        return None;
    }
    answer.recv_timeout(BEFORE_LIMIT).ok()?
}

// { key: { hidden, disabled, placeholder, multiline, password } } for a plugin with a setting that has one of those or a check.
pub fn setting_states(plugin: &str) -> Value {
    ask_settings(plugin, None)
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default()
}

// Why the plugin does not take the value the user entered.
pub fn setting_error(plugin: &str, key: &str, value: &Value) -> Option<String> {
    ask_settings(plugin, Some((key.to_owned(), value.to_string())))
}

pub fn render_ui(plugin: &str, key: &str) -> Option<Value> {
    if STALLED.load(Ordering::Relaxed) {
        return None;
    }
    let (reply, answer) = sync_channel(1);
    let deadline = Instant::now() + BEFORE_LIMIT;
    if !send_priority(Task::RenderUi {
        plugin: plugin.to_owned(),
        key: key.to_owned(),
        deadline,
        reply,
    }) {
        return None;
    }
    let json = answer.recv_timeout(BEFORE_LIMIT).ok()??;
    serde_json::from_str(&json).ok()
}

pub fn ui_action(plugin: &str, key: &str, action: &str, value: Option<String>) {
    let (reply, answer) = sync_channel(1);
    if send_priority(Task::UiAction {
        plugin: plugin.to_owned(),
        key: key.to_owned(),
        action: action.to_owned(),
        value,
        reply,
    }) {
        let _ = answer.recv_timeout(BEFORE_LIMIT);
    }
}

pub fn render_tab(plugin: &str) -> Option<Value> {
    if STALLED.load(Ordering::Relaxed) {
        return None;
    }
    let (reply, answer) = sync_channel(1);
    let deadline = Instant::now() + BEFORE_LIMIT;
    if !send_priority(Task::RenderTab {
        plugin: plugin.to_owned(),
        deadline,
        reply,
    }) {
        return None;
    }
    let json = answer.recv_timeout(BEFORE_LIMIT).ok()??;
    serde_json::from_str(&json).ok()
}

pub fn tab_action(plugin: &str, action: &str, value: Option<String>) {
    let (reply, answer) = sync_channel(1);
    if send_priority(Task::TabAction {
        plugin: plugin.to_owned(),
        action: action.to_owned(),
        value,
        reply,
    }) {
        let _ = answer.recv_timeout(BEFORE_LIMIT);
    }
}

fn parse_cow(code: Cow<'static, str>, userplugin: bool) -> Result<Source, String> {
    let mut manifest = json!({ "name": "", "description": "", "authors": [] });
    let mut authors = Vec::new();
    let mut enabled = false;
    let mut required = false;
    let mut vencord = false;
    let mut modified = false;
    let mut patches = Vec::new();
    let mut tags: Vec<&'static str> = Vec::new();
    for line in code
        .lines()
        .map(str::trim)
        .take_while(|line| line.is_empty() || line.starts_with("//"))
    {
        let Some((field, value)) = line
            .trim_start_matches('/')
            .trim()
            .strip_prefix('@')
            .and_then(|rest| rest.split_once(' '))
        else {
            continue;
        };
        let value = value.trim();
        match field {
            "name" | "description" => manifest[field] = Value::from(value),
            "enabled" => enabled = value == "true",
            "required" => required = value == "true",
            "vencord" => vencord = value == "true",
            "modified" => modified = value == "true",
            "patch" => patches.push(serde_json::from_str(value).map_err(|err| format!("a @patch is not JSON: {err}"))?),
            "tags" => {
                tags = value
                    .split(',')
                    .map(str::trim)
                    .filter(|tag| !tag.is_empty())
                    .map(|tag| &*Box::leak(tag.to_owned().into_boxed_str()))
                    .collect();
                manifest["tags"] = Value::from(tags.clone());
            }
            "author" => {
                let (name, id) = value.rsplit_once(' ').unwrap_or((value, ""));
                let (name, id) = id.parse().map_or((value, 0), |id| (name, id));
                authors.push(Dev {
                    name: Box::leak(name.to_owned().into_boxed_str()),
                    id,
                });
                manifest["authors"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({ "name": name, "id": id.to_string() }));
            }
            _ => {}
        }
    }
    let name = manifest["name"].as_str().unwrap_or_default().to_owned();
    if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return Err("its @name must be letters and digits".to_owned());
    }
    Ok(Source {
        name,
        manifest,
        authors: Vec::leak(authors),
        tags: Vec::leak(tags),
        enabled,
        required,
        vencord,
        modified,
        userplugin,
        patches,
        code,
    })
}

#[allow(dead_code)]
fn parse(code: &str, userplugin: bool) -> Result<Source, String> {
    parse_cow(Cow::Owned(code.to_owned()), userplugin)
}

fn parse_static(code: &'static str) -> Result<Source, String> {
    parse_cow(Cow::Borrowed(code), false)
}

pub(super) struct MetaEntry {
    code_hash: u64,
    settings: Value,
}

fn meta_cache_path() -> PathBuf {
    home().join("cache").join("plugin-meta.json")
}

fn load_meta_cache(path: &PathBuf) -> BTreeMap<String, MetaEntry> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    let Ok(Value::Object(entries)) = serde_json::from_str(&text) else {
        return BTreeMap::new();
    };
    entries
        .into_iter()
        .filter_map(|(name, mut entry)| {
            let code_hash = entry["hash"].as_u64()?;
            let settings = entry.get_mut("settings")?.take();
            Some((name, MetaEntry { code_hash, settings }))
        })
        .collect()
}

fn prune_meta_cache(cache: &mut BTreeMap<String, MetaEntry>, sources: &[Source]) -> bool {
    let names: BTreeSet<&str> = sources.iter().map(|source| source.name.as_str()).collect();
    let cached = cache.len();
    cache.retain(|name, _| names.contains(name.as_str()));
    cache.len() != cached
}

fn meta_cache_json(cache: &BTreeMap<String, MetaEntry>) -> serde_json::Result<Vec<u8>> {
    let mut out = vec![b'{'];
    for (index, (name, entry)) in cache.iter().enumerate() {
        if index > 0 {
            out.push(b',');
        }
        serde_json::to_writer(&mut out, name)?;
        out.extend_from_slice(format!(r#":{{"hash":{},"settings":"#, entry.code_hash).as_bytes());
        serde_json::to_writer(&mut out, &entry.settings)?;
        out.push(b'}');
    }
    out.push(b'}');
    Ok(out)
}

fn save_meta_cache(path: &PathBuf, cache: &BTreeMap<String, MetaEntry>) {
    let Some(dir) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let Ok(bytes) = meta_cache_json(cache) else {
        return;
    };
    let staged = path.with_extension(format!("{}.new", std::process::id()));
    if std::fs::write(&staged, &bytes)
        .and_then(|()| std::fs::rename(&staged, path))
        .is_err()
    {
        let _ = std::fs::remove_file(&staged);
        return;
    }
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("plugin-meta-") && name.ends_with(".json") && entry.path() != *path {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

// A user plugin replaces a built-in one with the same name. Rust plugins are never replaced.
fn sources() -> Vec<Source> {
    let mut sources: Vec<Source> = Vec::with_capacity(BUILTIN.len());
    let mut add = |label: &str, parsed: Result<Source, String>| match parsed {
        Ok(source) if plugins::all().iter().any(|plugin| plugin.name == source.name) => {
            log(&format!(
                "plugins: {label} uses the name of a native plugin, {}",
                source.name
            ));
        }
        Ok(source) => match sources.iter_mut().find(|other| other.name == source.name) {
            Some(slot) => *slot = source,
            None => sources.push(source),
        },
        Err(err) => log(&format!("plugins: {label} could not be read: {err}")),
    };
    for &(label, code) in BUILTIN {
        add(label, parse_static(code));
    }
    for path in plugin_files().into_keys() {
        match std::fs::read_to_string(&path) {
            Ok(code) => add(&path.display().to_string(), parse_cow(Cow::Owned(code), true)),
            Err(err) => log(&format!("plugins: {} could not be read: {err}", path.display())),
        }
    }
    sources
}

pub(crate) fn bundled_plugins() -> Vec<crate::import_previous::BundledPlugin> {
    BUILTIN
        .iter()
        .filter_map(|&(_, code)| parse_static(code).ok())
        .map(|source| crate::import_previous::BundledPlugin {
            name: source.name,
            required: source.required,
        })
        .collect()
}

// Built-ins patch here, before Phoenix runs. User plugins patch when they load, which is too late for code that only runs at startup.
pub fn patch_builtins(image: &Image) -> Vec<String> {
    BUILTIN
        .iter()
        .filter_map(|&(_, code)| parse_static(code).ok())
        .filter(|source| !source.patches.is_empty())
        .filter_map(|source| declared::load(image, &source.name, &source.patches, source.enabled()))
        .collect()
}

// Any file there runs as code, so only dev builds read it.
fn plugin_files() -> BTreeMap<PathBuf, SystemTime> {
    if !cfg!(feature = "dev") {
        return BTreeMap::new();
    }
    std::fs::read_dir(home().join("plugins"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|extension| extension == "js"))
        .filter_map(|entry| Some((entry.path(), entry.metadata().ok()?.modified().ok()?)))
        .collect()
}

// Reloads a user plugin when its file changes, and brings back the built-in it
// replaced when the file is removed.
fn watch() {
    let mut seen = plugin_files();
    let mut names: BTreeMap<PathBuf, String> = seen
        .keys()
        .filter_map(|path| {
            Some((
                path.clone(),
                parse(&std::fs::read_to_string(path).ok()?, true).ok()?.name,
            ))
        })
        .collect();
    let spawned = std::thread::Builder::new()
        .name("equicord-plugin-watch".to_owned())
        .spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let now = plugin_files();
                for (path, modified) in &now {
                    if seen.get(path) == Some(modified) {
                        continue;
                    }
                    let source = std::fs::read_to_string(path)
                        .map_err(|err| err.to_string())
                        .and_then(|code| parse(&code, true));
                    match source {
                        Ok(source) => {
                            if let Some(old) = names
                                .insert(path.clone(), source.name.clone())
                                .filter(|old| *old != source.name)
                            {
                                send_priority(Task::Reload {
                                    name: old.clone(),
                                    source: builtin(&old),
                                });
                            }
                            send_priority(Task::Reload {
                                name: source.name.clone(),
                                source: Some(source),
                            });
                        }
                        Err(err) => log(&format!("plugins: {} could not be read: {err}", path.display())),
                    }
                }
                for path in seen.keys().filter(|path| !now.contains_key(*path)) {
                    if let Some(name) = names.remove(path) {
                        send_priority(Task::Reload {
                            source: builtin(&name),
                            name,
                        });
                    }
                }
                seen = now;
            }
        });
    if let Err(err) = spawned {
        log(&format!("plugins: the plugin folder watch could not start: {err}"));
    }
}

fn builtin(name: &str) -> Option<Source> {
    BUILTIN
        .iter()
        .filter_map(|&(_, code)| parse_static(code).ok())
        .find(|source| source.name == name)
}

pub fn start() {
    let (high_sender, high_tasks) = channel();
    let (sender, tasks) = channel();
    if let Ok(mut slot) = HIGH_TASKS.lock() {
        *slot = Some(high_sender);
    }
    if let Ok(mut slot) = TASKS.lock() {
        *slot = Some(sender);
    }
    settings_model::on_change(|key| {
        send_priority(Task::Setting(key.to_owned()));
    });
    let spawned = std::thread::Builder::new()
        .name("equicord-js".to_owned())
        .stack_size(2 << 20)
        .spawn(move || {
            let mut engine = match engine::Engine::new() {
                Ok(engine) => engine,
                Err(err) => return log(&format!("plugins: the JS engine could not start: {err}")),
            };
            let list = sources();
            let has_userplugins = list.iter().any(|s| s.userplugin && !s.patches.is_empty());
            let host = has_userplugins.then(Image::host).flatten();
            #[cfg(feature = "quickjs")]
            let cache_path = meta_cache_path();
            #[cfg(feature = "quickjs")]
            let mut meta_cache = load_meta_cache(&cache_path);
            #[cfg(feature = "quickjs")]
            let mut cache_dirty = prune_meta_cache(&mut meta_cache, &list);
            let apply_patches = |source: &Source| {
                if let (true, Some(host)) = (source.userplugin, &host)
                    && let Some(status) = declared::load(host, &source.name, &source.patches, source.enabled())
                {
                    log(&status);
                }
            };
            #[cfg(not(feature = "quickjs"))]
            engine.load_all(list, apply_patches);
            #[cfg(feature = "quickjs")]
            for source in list {
                apply_patches(&source);
                engine.load_with_cache(source, &mut meta_cache, &mut cache_dirty);
            }
            crate::import_previous::finish_pending();
            drop(host);
            #[cfg(feature = "quickjs")]
            if cache_dirty {
                save_meta_cache(&cache_path, &meta_cache);
            }
            #[cfg(feature = "quickjs")]
            engine.trim_memory();
            log(&format!(
                "plugins: {} loaded ({} active)",
                plugins::all().len(),
                engine.active_count()
            ));
            if cfg!(feature = "dev") {
                watch();
            }
            engine.run_prioritized(&high_tasks, &tasks);
        });
    if let Err(err) = spawned {
        log(&format!("plugins: the JS thread could not start: {err}"));
    }
}

#[cfg(all(test, feature = "quickjs"))]
mod simulator;
#[cfg(all(test, feature = "quickjs"))]
mod tests;
