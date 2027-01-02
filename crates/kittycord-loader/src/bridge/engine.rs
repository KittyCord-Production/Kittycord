use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use rquickjs::context::EvalOptions;
use rquickjs::{CatchResultExt, Context, Ctx, Function, Object, Persistent, Runtime, TypedArray, Value as JsValue};
use serde_json::{Value, json};

use super::prelude_bytecode::PreludeBytecode;
use super::{MetaEntry, Source, Task, b64_decode};
use crate::api::gateway::{self, Verdict};
#[path = "plugin_settings.rs"]
mod plugin_settings;
use crate::api::{rest, settings_model};
use crate::patches::declared;
use crate::plugin_api::audio_player;
use crate::plugin_api::images::{Job, Output};
use crate::plugin_api::message_accessories;
use crate::plugin_api::settings as settings_api;
use crate::plugins::{self, Plugin};
use crate::utils::fnv::{FNV1A_64_OFFSET, fnv1a_64};
use crate::utils::image::Image;
use crate::{home, log};
use plugin_settings::{leak, settings};

const PRELUDE: &str = include_str!(concat!(env!("OUT_DIR"), "/prelude.min.js"));
static PRELUDE_HASH: LazyLock<u64> = LazyLock::new(|| fnv1a_64(FNV1A_64_OFFSET, PRELUDE.as_bytes()));
static UPLOAD_CHUNKS: Mutex<BTreeMap<(String, u32), Vec<u8>>> = Mutex::new(BTreeMap::new());
const TASK_LIMIT: Duration = Duration::from_secs(2);
// How long past a time limit the jobs still queued keep being run. Each one is
// interrupted at its next check, so this only has to outlast a long queue.
const FLUSH_LIMIT: Duration = TASK_LIMIT;
const MEMORY_LIMIT: usize = 512 << 20;
const UPLOAD_CHUNK: u64 = 4 << 20;
const STACK_LIMIT: usize = 1 << 20;
// A plugin that keeps hitting the time limit is stopped.
const MAX_STRIKES: u32 = 3;
const OWN_TIME: Duration = Duration::from_millis(50);
const MAX_EXCUSED: u32 = 10;
const MOST_AUDIO_OPS: usize = 4096;

struct MessageReply(Option<Task>);

impl Drop for MessageReply {
    fn drop(&mut self) {
        if let Some(task) = self.0.take() {
            super::send(task);
        }
    }
}

#[derive(Default)]
struct Shared {
    message_replies: RefCell<Option<std::sync::mpsc::Sender<MessageReply>>>,
    owner: gateway::Owner,
    deadline: Cell<Option<Instant>>,
    interrupted: Cell<bool>,
    next_timer: Cell<u32>,
    next_request: Cell<u32>,
    timers: RefCell<BTreeMap<(Instant, u32), String>>,
    #[allow(clippy::type_complexity)]
    subscriptions: RefCell<HashMap<(String, String), (u64, Vec<String>)>>,
    settings: RefCell<HashMap<String, Value>>,
    audio: RefCell<VecDeque<(String, u32, audio_player::Op)>>,
    running: RefCell<HashSet<String>>,
    scripted: RefCell<HashSet<String>>,
}

struct LiveContext {
    // Declared before `context` so the persistent value drops while its context is still alive.
    bridge: Persistent<Object<'static>>,
    context: Context,
}

struct Loaded {
    plugin: &'static Plugin,
    source: Source,
    live: Option<LiveContext>,
    running: bool,
    strikes: u32,
    excused: u32,
    // Whether the settings page has anything to ask it.
    checked: bool,
}

pub struct Engine {
    // Declared before the runtime so the persistent values drop first.
    loaded: Vec<Loaded>,
    shared: Rc<Shared>,
    runtime: Runtime,
    prelude_bytecode: Option<PreludeBytecode>,
}

pub(crate) fn fits_pending(def: &Value, value: &Value) -> bool {
    if def["component"] == true {
        return !def["default"].is_null() && value.to_string().len() <= settings_model::TEXT_LIMIT;
    }
    if def["custom"] == true {
        return value.to_string().len() <= settings_model::TEXT_LIMIT;
    }
    let choices = def["choices"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    if !choices.is_empty() && def["marks"] != true {
        return choices.iter().any(|choice| {
            let expected = &choice["value"];
            match (expected.as_f64(), value.as_f64()) {
                (Some(a), Some(b)) => a == b,
                _ => expected == value,
            }
        });
    }
    match (&def["default"], value) {
        (Value::Bool(_), Value::Bool(_)) => true,
        (Value::Number(_), Value::Number(_)) => true,
        (Value::String(_), Value::String(text)) => text.len() <= settings_model::TEXT_LIMIT,
        _ => false,
    }
}

// Whether a plugin may read or store this value under this key. A key the
// plugin has not declared, or not yet, takes any scalar.
fn fits(shared: &Shared, owner: &str, full_key: &str, raw_key: &str, value: &Value) -> bool {
    let declared = plugins::all()
        .into_iter()
        .find(|plugin| plugin.name == owner)
        .and_then(|plugin| plugin.settings.iter().find(|setting| setting.key == full_key));
    if let Some(setting) = declared {
        return setting.accepts(value);
    }
    if let Some(pending) = shared
        .settings
        .borrow()
        .get(owner)
        .and_then(Value::as_array)
        .and_then(|defs| defs.iter().find(|def| def["key"].as_str() == Some(raw_key)))
    {
        return fits_pending(pending, value);
    }
    match value {
        Value::Bool(_) | Value::Number(_) => true,
        Value::String(text) => text.len() <= settings_model::TEXT_LIMIT,
        Value::Array(_) | Value::Object(_) => value.to_string().len() <= settings_model::TEXT_LIMIT,
        Value::Null => false,
    }
}

fn meta_hash(code: &str) -> u64 {
    fnv1a_64(*PRELUDE_HASH, code.as_bytes())
}

fn storage_path(name: &str) -> PathBuf {
    home().join("plugins-data").join(format!("{name}.json"))
}

fn unsubscribe(shared: &Shared, name: &str, kind: &str, event: &str) {
    let key = (kind.to_owned(), event.to_owned());
    let mut subscriptions = shared.subscriptions.borrow_mut();
    if let Some((id, names)) = subscriptions.get_mut(&key) {
        names.retain(|other| other != name);
        if names.is_empty() {
            gateway::remove(*id);
            subscriptions.remove(&key);
        }
    }
}

fn add_timer(shared: &Shared, name: &str, id: u32, wait: f64) {
    let wait = Duration::from_millis(wait.clamp(0.0, 1e10) as u64);
    shared
        .timers
        .borrow_mut()
        .insert((Instant::now() + wait, id), name.to_owned());
}

fn b64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn settle(
    shared: &Shared,
    plugin: String,
    id: u32,
    include_bytes: bool,
) -> impl FnOnce(Result<rest::Response, String>) + Send + 'static {
    let replies = shared.message_replies.borrow().clone();
    move |result| {
        let json = match result {
            Ok(mut response) => {
                let effective_url = response.headers.remove("x-equicord-effective-url");
                let mut payload = json!({
                    "status": response.status,
                    "headers": response.headers,
                    "text": response.text,
                });
                if let Some(url) = effective_url {
                    payload["url"] = Value::String(url);
                }
                if include_bytes && response.bytes.len() <= 8 * 1024 * 1024 {
                    payload["bytesBase64"] = Value::String(b64_encode(&response.bytes));
                }
                payload
            }
            Err(error) => json!({ "error": error }),
        };
        let task = Task::Settled {
            plugin,
            id,
            json: json.to_string(),
        };
        if let Some(replies) = replies {
            let _ = replies.send(MessageReply(Some(task)));
        } else {
            super::send(task);
        }
    }
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn surface_target_json(target: crate::plugin_api::surface_classes::PointerTarget) -> Value {
    let element = |target: &crate::plugin_api::surface_classes::PointerTarget| {
        serde_json::json!({
            "id": target.id.to_string(),
            "surface": target.surface,
            "bounds": target.bounds,
            "nativeId": target.native_id,
        })
    };
    let mut snapshot = element(&target);
    snapshot["parents"] = Value::Array(target.ancestors().map(element).collect());
    snapshot
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn focus_target_json(target: crate::plugin_api::surface_classes::FocusTarget) -> Value {
    if let Some(element) = target.element {
        return surface_target_json(element);
    }
    let [generation, index] = target.key;
    serde_json::json!({ "id": format!("focus:{generation}:{index}") })
}

fn host<'js>(ctx: &Ctx<'js>, shared: &Rc<Shared>, name: &str) -> rquickjs::Result<Object<'js>> {
    let host = Object::new(ctx.clone())?;
    host.set(
        "surfaceClassesAvailable",
        Function::new(ctx.clone(), crate::plugin_api::surface_classes::available)?,
    )?;
    host.set(
        "surfaceData",
        Function::new(ctx.clone(), |surface: String| {
            serde_json::to_string(&crate::plugin_api::surface_classes::data(&surface)).unwrap_or_default()
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "publishSurfaceProps",
        Function::new(ctx.clone(), move |surface: String, provider: u32, json: String| {
            crate::plugin_api::surface_classes::publish(&owner, &surface, provider, &json).err()
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "removeSurfaceProvider",
        Function::new(ctx.clone(), move |surface: String, provider: u32| {
            crate::plugin_api::surface_classes::remove(&owner, &surface, provider);
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "requestSurfaceRefresh",
        Function::new(ctx.clone(), move |surface: String| {
            if !super::send(Task::RefreshSurface {
                owner: owner.clone(),
                surface,
            }) {
                crate::plugin_api::surface_classes::redraw();
            }
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "log",
        Function::new(ctx.clone(), move |level: String, message: String| {
            log(&format!(
                "{owner}: {}{message}",
                if level == "info" {
                    String::new()
                } else {
                    format!("{level}: ")
                }
            ));
        })?,
    )?;
    let (owner, state) = (name.to_owned(), shared.clone());
    host.set(
        "getSetting",
        Function::new(ctx.clone(), move |key: String| {
            let full_key = format!("plugins.{owner}.{key}");
            settings_model::value(&full_key)
                .filter(|value| fits(&state, &owner, &full_key, &key, value))
                .map(|value| value.to_string())
        })?,
    )?;
    let (owner, state) = (name.to_owned(), shared.clone());
    host.set(
        "setSetting",
        Function::new(ctx.clone(), move |key: String, json: String, quiet: bool| {
            let Ok(value) = serde_json::from_str(&json) else {
                return false;
            };
            let full_key = format!("plugins.{owner}.{key}");
            if !fits(&state, &owner, &full_key, &key, &value) {
                return false;
            }
            match quiet {
                true => settings_model::write_quiet(&full_key, Some(value)),
                false => settings_model::put(&full_key, value),
            }
            true
        })?,
    )?;
    let (owner, state) = (name.to_owned(), shared.clone());
    host.set(
        "defineSettings",
        Function::new(ctx.clone(), move |json: String| {
            let defined = serde_json::from_str(&json).unwrap_or_default();
            crate::import_previous::apply_pending_defs(&owner, &defined);
            state.settings.borrow_mut().insert(owner.clone(), defined);
        })?,
    )?;
    let (owner, state) = (name.to_owned(), shared.clone());
    host.set(
        "subscribe",
        Function::new(ctx.clone(), move |kind: String, event: String| {
            let mut subscriptions = state.subscriptions.borrow_mut();
            let entry = subscriptions.entry((kind.clone(), event.clone())).or_insert_with(|| {
                let id = if kind == "before" {
                    gateway::before(state.owner, &event, super::ask)
                } else {
                    gateway::after(state.owner, &event, |event, data| {
                        super::send_after(event, data);
                    })
                };
                (id, Vec::new())
            });
            entry.1.push(owner.clone());
        })?,
    )?;
    let (owner, state) = (name.to_owned(), shared.clone());
    host.set(
        "unsubscribe",
        Function::new(ctx.clone(), move |kind: String, event: String| {
            unsubscribe(&state, &owner, &kind, &event);
        })?,
    )?;
    let (owner, state) = (name.to_owned(), shared.clone());
    host.set(
        "setTimer",
        Function::new(ctx.clone(), move |wait: f64| {
            let id = state.next_timer.get().wrapping_add(1).max(1);
            state.next_timer.set(id);
            add_timer(&state, &owner, id, wait);
            id
        })?,
    )?;
    let (owner, state) = (name.to_owned(), shared.clone());
    host.set(
        "restartTimer",
        Function::new(ctx.clone(), move |id: u32, wait: f64| {
            add_timer(&state, &owner, id, wait);
        })?,
    )?;
    let (owner, state) = (name.to_owned(), shared.clone());
    host.set(
        "clearTimer",
        Function::new(ctx.clone(), move |id: u32| {
            state
                .timers
                .borrow_mut()
                .retain(|(_, other), name| *other != id || *name != owner);
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "readStorage",
        Function::new(ctx.clone(), move || std::fs::read_to_string(storage_path(&owner)).ok())?,
    )?;
    let owner = name.to_owned();
    host.set(
        "writeStorage",
        Function::new(ctx.clone(), move |json: String| {
            let path = storage_path(&owner);
            let tmp = path.with_extension("json.tmp");
            let written = std::fs::create_dir_all(home().join("plugins-data"))
                .and_then(|()| std::fs::write(&tmp, json))
                .and_then(|()| std::fs::rename(&tmp, &path));
            if let Err(err) = written {
                log(&format!("{owner}: storage could not be saved: {err}"));
            }
        })?,
    )?;
    let state = shared.clone();
    host.set(
        "requestId",
        Function::new(ctx.clone(), move || {
            let id = state.next_request.get().wrapping_add(1).max(1);
            state.next_request.set(id);
            id
        })?,
    )?;
    let owner = name.to_owned();
    let state = shared.clone();
    host.set(
        "request",
        Function::new(ctx.clone(), move |id: u32, json: String| {
            rest::send(&json, settle(&state, owner.clone(), id, false));
        })?,
    )?;
    let owner = name.to_owned();
    let state = shared.clone();
    host.set(
        "fetch",
        Function::new(ctx.clone(), move |id: u32, json: String| {
            let request: Value = serde_json::from_str(&json).unwrap_or_default();
            if let Some(b64) = request["bodyBase64"].as_str() {
                rest::external_raw(&request, b64_decode(b64), settle(&state, owner.clone(), id, true));
            } else if let Some(body) = request["body"].as_str() {
                rest::external_raw(
                    &request,
                    body.as_bytes().to_vec(),
                    settle(&state, owner.clone(), id, true),
                );
            } else {
                rest::external(&request, settle(&state, owner.clone(), id, true));
            }
        })?,
    )?;
    host.set(
        "getUser",
        Function::new(ctx.clone(), |id: String| {
            #[cfg(any(windows, target_os = "macos"))]
            return id
                .parse()
                .ok()
                .and_then(crate::api::users::get)
                .map(|user| user.to_string());
            #[cfg(not(any(windows, target_os = "macos")))]
            return {
                let _ = id;
                None::<String>
            };
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "pickFile",
        Function::new(ctx.clone(), move |id: u32| {
            let plugin = owner.clone();
            std::thread::spawn(move || {
                let payload = match crate::components::settings::tabs::backup_restore::pick_json_path(None) {
                    None => json!({ "file": true, "cancelled": true }),
                    Some(path) => match std::fs::read_to_string(&path) {
                        Ok(text) if text.len() <= settings_model::TEXT_LIMIT * 4 => {
                            json!({ "file": true, "text": text })
                        }
                        Ok(_) => json!({ "file": true, "error": "file is too large" }),
                        Err(err) => json!({ "file": true, "error": err.to_string() }),
                    },
                };
                super::send(Task::Settled {
                    plugin,
                    id,
                    json: payload.to_string(),
                });
            });
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "pickFiles",
        Function::new(ctx.clone(), move |id: u32, accept: String, multiple: bool| {
            let plugin = owner.clone();
            let extensions: Vec<String> = accept
                .split(',')
                .filter_map(|entry| entry.trim().strip_prefix('.'))
                .filter(|ext| !ext.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric()))
                .map(str::to_ascii_lowercase)
                .collect();
            std::thread::spawn(move || {
                let paths = crate::components::settings::tabs::backup_restore::pick_paths(&extensions, multiple);
                let total: u64 = paths
                    .iter()
                    .map(|path| std::fs::metadata(path).map_or(0, |meta| meta.len()))
                    .sum();
                let payload = if paths.is_empty() {
                    json!({ "file": true, "cancelled": true })
                } else if total > 32 << 20 {
                    json!({ "file": true, "error": "file is too large" })
                } else {
                    paths
                        .iter()
                        .map(|path| {
                            let bytes = std::fs::read(path)?;
                            let name = path.file_name().map(|name| name.to_string_lossy().into_owned());
                            Ok(json!({ "name": name.unwrap_or_default(), "bytesBase64": b64_encode(&bytes) }))
                        })
                        .collect::<std::io::Result<Vec<Value>>>()
                        .map_or_else(
                            |err| json!({ "file": true, "error": err.to_string() }),
                            |files| json!({ "file": true, "files": files }),
                        )
                };
                super::send(Task::Settled {
                    plugin,
                    id,
                    json: payload.to_string(),
                });
            });
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "readUpload",
        Function::new(ctx.clone(), move |id: u32, upload: u32, offset: f64| {
            let plugin = owner.clone();
            let path = crate::plugin_api::commands::UPLOADS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|(at, owner, _)| *at == u64::from(upload) && *owner == plugin)
                .map(|(_, _, path)| path.clone());
            std::thread::spawn(move || {
                let chunk = path.map(|path| {
                    std::fs::File::open(path).and_then(|mut file| {
                        let size = file.metadata()?.len();
                        file.seek(SeekFrom::Start(offset as u64))?;
                        let mut chunk = Vec::new();
                        file.take(UPLOAD_CHUNK).read_to_end(&mut chunk)?;
                        Ok((size, chunk))
                    })
                });
                let payload = match chunk {
                    None => json!({ "file": true, "error": "the upload is gone" }),
                    Some(Ok((size, chunk))) => {
                        UPLOAD_CHUNKS
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert((plugin.clone(), id), chunk);
                        json!({ "file": true, "size": size })
                    }
                    Some(Err(err)) => json!({ "file": true, "error": err.to_string() }),
                };
                super::send(Task::Settled {
                    plugin,
                    id,
                    json: payload.to_string(),
                });
            });
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "takeUploadChunk",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u32| {
            let chunk = UPLOAD_CHUNKS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&(owner.clone(), id))
                .unwrap_or_default();
            TypedArray::<u8>::new(ctx, chunk)
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "saveFile",
        Function::new(ctx.clone(), move |id: u32, default_name: String, content: String| {
            let plugin = owner.clone();
            std::thread::spawn(move || {
                let payload =
                    match crate::components::settings::tabs::backup_restore::pick_json_path(Some(&default_name)) {
                        None => json!({ "file": true, "saved": false }),
                        Some(path) => match std::fs::write(&path, content) {
                            Ok(()) => json!({ "file": true, "saved": true }),
                            Err(err) => json!({ "file": true, "error": err.to_string() }),
                        },
                    };
                super::send(Task::Settled {
                    plugin,
                    id,
                    json: payload.to_string(),
                });
            });
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "sqlQuery",
        Function::new(ctx.clone(), move |id: u32, query: String, args: String| {
            let plugin = owner.clone();
            std::thread::spawn(move || {
                let json = match crate::api::sql::query(&query, &args) {
                    Ok(value) => json!({ "value": value }),
                    Err(error) => json!({ "error": error }),
                };
                super::send(Task::Settled {
                    plugin,
                    id,
                    json: json.to_string(),
                });
            });
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "saveBytes",
        Function::new(
            ctx.clone(),
            move |id: u32, default_name: String, bytes: rquickjs::TypedArray<'js, u8>| {
                let plugin = owner.clone();
                // SAFETY: the bytes are copied out before any JS runs again.
                let bytes = unsafe { bytes.as_bytes() }.unwrap_or_default().to_vec();
                std::thread::spawn(move || {
                    let payload = match crate::components::settings::tabs::backup_restore::save_path(&default_name) {
                        None => json!({ "file": true, "saved": false }),
                        Some(path) => match std::fs::write(&path, bytes) {
                            Ok(()) => json!({ "file": true, "saved": true }),
                            Err(err) => json!({ "file": true, "error": err.to_string() }),
                        },
                    };
                    super::send(Task::Settled {
                        plugin,
                        id,
                        json: payload.to_string(),
                    });
                });
            },
        )?,
    )?;
    let owner = name.to_owned();
    host.set(
        "image",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, id: u32, op: String, args: rquickjs::Array<'js>, width: u32, height: u32| {
                let (slot, job) = Job::read(&ctx, &op, args, width, height)?;
                let plugin = owner.clone();
                std::thread::Builder::new()
                    .name("equicord-image".into())
                    .spawn(move || {
                        let result = job.run().map_err(|err| err.to_string());
                        super::send(Task::Image {
                            plugin,
                            id,
                            result,
                            slot,
                        });
                    })
                    .map_err(|err| rquickjs::Exception::throw_message(&ctx, &err.to_string()))?;
                Ok::<_, rquickjs::Error>(())
            },
        )?,
    )?;
    host.set(
        "zip",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, names: Vec<String>, files: Vec<rquickjs::TypedArray<'js, u8>>, level: u8| {
                let entries: Vec<(String, Vec<u8>)> = names
                    .into_iter()
                    .zip(&files)
                    // SAFETY: every entry is copied out before any JS runs again.
                    .map(|(name, file)| (name, unsafe { file.as_bytes() }.unwrap_or_default().to_vec()))
                    .collect();
                rquickjs::TypedArray::<u8>::new(ctx, crate::patches::auto_zipper::zip(&entries, level.min(10)))
            },
        )?,
    )?;
    host.set(
        "storeQuery",
        Function::new(ctx.clone(), |op: String, arg1: String, arg2: String| {
            if op == "activeChannelId" {
                let channel_id = crate::plugin_api::extensions::live_context().channel_id;
                return if channel_id != 0 {
                    Value::String(channel_id.to_string())
                } else {
                    Value::Null
                }
                .to_string();
            }
            if op == "windowFocused" {
                return Value::Bool(crate::plugin_api::notifications::card::focused()).to_string();
            }
            crate::api::state::query_json(&op, &arg1, &arg2)
        })?,
    )?;
    host.set(
        "frecencyOp",
        Function::new(ctx.clone(), |op: String, proto: String| {
            if op == "set" {
                crate::plugin_api::frecency::set(&proto);
            }
            crate::plugin_api::frecency::current()
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "registerCommand",
        Function::new(ctx.clone(), move |cmd: String, definition: String| {
            let definition: Value = serde_json::from_str(&definition).unwrap_or_default();
            crate::plugin_api::commands::register(&owner, &cmd, &definition)
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "unregisterCommand",
        Function::new(ctx.clone(), move |cmd: String| {
            crate::plugin_api::commands::unregister(&owner, &cmd);
        })?,
    )?;
    host.set(
        "dispatchLocal",
        Function::new(ctx.clone(), |event: String, data: String| {
            crate::api::gateway::dispatch_local(&event, &data).err()
        })?,
    )?;
    host.set(
        "sendBotMessage",
        Function::new(ctx.clone(), |channel_id: String, message: String| {
            let message = serde_json::from_str(&message).unwrap_or_default();
            crate::plugin_api::commands::send_bot_message(&channel_id, &message).to_string()
        })?,
    )?;
    host.set(
        "generateId",
        Function::new(ctx.clone(), crate::plugin_api::commands::generate_id)?,
    )?;
    host.set(
        "takeCommandArgs",
        Function::new(ctx.clone(), |content: String| {
            crate::plugin_api::commands::take_native_args(&content)
        })?,
    )?;
    host.set(
        "listCommands",
        Function::new(ctx.clone(), || crate::plugin_api::commands::list().to_string())?,
    )?;
    host.set(
        "dataStoreOp",
        Function::new(ctx.clone(), |store: Option<String>, op: String, payload: String| {
            let payload: Value = serde_json::from_str(&payload).unwrap_or_default();
            match crate::api::datastore::dispatch(store.as_deref(), &op, &payload) {
                Ok(value) => json!({ "value": value }),
                Err(error) => json!({ "error": error }),
            }
            .to_string()
        })?,
    )?;
    host.set(
        "notificationOp",
        Function::new(ctx.clone(), |op: String, payload: String| {
            let payload: Value = serde_json::from_str(&payload).unwrap_or_default();
            match op.as_str() {
                "show" => json!(crate::plugin_api::notifications::show_rich(&payload)).to_string(),
                "openLog" => {
                    crate::components::settings::tabs::equicord::open_notification_log();
                    Value::Null.to_string()
                }
                "log" => crate::plugin_api::notifications::log_entries().to_string(),
                "delete" => Value::Bool(
                    payload["id"]
                        .as_str()
                        .is_some_and(crate::plugin_api::notifications::delete_entry),
                )
                .to_string(),
                "clear" => {
                    crate::plugin_api::notifications::clear_log();
                    Value::Null.to_string()
                }
                _ => Value::Null.to_string(),
            }
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "memberDecoratorOp",
        Function::new(ctx.clone(), move |op: String, payload: String| {
            use crate::plugin_api::member_list_decorators;
            let payload: Value = serde_json::from_str(&payload).unwrap_or_default();
            match op.as_str() {
                "add" => match member_list_decorators::register(&owner, &payload) {
                    Ok(()) => return json!({ "ok": true }).to_string(),
                    Err(error) => return json!({ "error": error }).to_string(),
                },
                "remove" => {
                    member_list_decorators::unregister(&owner, payload["identifier"].as_str().unwrap_or_default());
                }
                "answer" => {
                    for row in payload.as_array().into_iter().flatten() {
                        member_list_decorators::answer(&owner, row);
                    }
                }
                "refresh" => {
                    member_list_decorators::refresh(payload["userId"].as_str().and_then(|id| id.parse().ok()));
                }
                _ => {}
            }
            Value::Null.to_string()
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "badgeOp",
        Function::new(ctx.clone(), move |op: String, payload: String| {
            let payload: Value = serde_json::from_str(&payload).unwrap_or_default();
            match op.as_str() {
                "add" => match crate::plugin_api::badges::register(&owner, &payload) {
                    Ok(()) => json!({ "ok": true }),
                    Err(error) => json!({ "error": error }),
                },
                "remove" => json!({
                    "ok": payload["key"].as_u64().is_some_and(|key| crate::plugin_api::badges::unregister(&owner, key))
                }),
                "answer" => {
                    crate::plugin_api::badges::answer(&owner, &payload);
                    Value::Null
                }
                "get" => crate::plugin_api::badges::get_for_user(
                    payload["userId"].as_str().unwrap_or_default(),
                    payload["guildId"].as_str().unwrap_or_default(),
                ),
                "list" => crate::plugin_api::badges::list_plugin_badges(),
                _ => Value::Null,
            }
            .to_string()
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "settingsTab",
        Function::new(ctx.clone(), move |op: String| {
            use crate::components::{gpui, settings};
            match op.as_str() {
                "open" => {
                    return settings::tab_title(&owner).is_some_and(|title| {
                        gpui::open_custom_view_modal(title, gpui::MODAL_SIZE_XL, |g, title| {
                            const HEIGHT: f32 = 540.0;
                            #[cfg(all(windows, target_arch = "x86_64"))]
                            let scroll = g
                                .tracks_scroll_offsets()
                                .then(|| (-g.menu_scroll_offset("settings-tab"), HEIGHT));
                            #[cfg(not(all(windows, target_arch = "x86_64")))]
                            let scroll = None;
                            g.scroll_box(
                                "settings-tab",
                                None,
                                Some(HEIGHT),
                                None,
                                false,
                                settings::render_tab(g, title, scroll),
                            )
                        })
                    });
                }
                "refresh" => {
                    let _ = crate::plugin_api::notifications::on_app_soon(gpui::Gpui::notify_current_view);
                    let _ = gpui::redraw_view();
                }
                _ => return false,
            }
            true
        })?,
    )?;
    host.set(
        "iconNames",
        Function::new(ctx.clone(), || {
            crate::components::gpui::ICONS
                .get()
                .into_iter()
                .flatten()
                .map(|(name, _)| name.clone())
                .collect::<Vec<_>>()
        })?,
    )?;
    host.set(
        "settingsOp",
        Function::new(ctx.clone(), |op: String, payload: String| {
            let payload: Value = serde_json::from_str(&payload).unwrap_or_default();
            match settings_api::dispatch(&op, &payload) {
                Ok(value) => value,
                Err(error) => json!({ "error": error }),
            }
            .to_string()
        })?,
    )?;
    let state = shared.clone();
    host.set(
        "pluginInfo",
        Function::new(ctx.clone(), move |name: Option<String>| {
            let all = plugins::all();
            let Some(name) = name else {
                return json!(all.iter().map(|plugin| plugin.name).collect::<Vec<_>>()).to_string();
            };
            let Some(plugin) = all.into_iter().find(|plugin| plugin.name == name) else {
                return "null".to_owned();
            };
            let started = match state.scripted.borrow().contains(plugin.name) {
                true => state.running.borrow().contains(plugin.name),
                false => plugin.enabled(),
            };
            json!({
                "name": plugin.name,
                "description": plugin.description,
                "authors": plugin.authors.iter().map(|dev| json!({ "name": dev.name, "id": dev.id.to_string() })).collect::<Vec<_>>(),
                "tags": plugin.tags,
                "required": plugin.required,
                "enabledByDefault": plugin.enabled_by_default,
                "requiresRestart": plugin.restart_needed,
                "started": started,
            })
            .to_string()
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "cloudRequest",
        Function::new(ctx.clone(), move |op: String, id: u32, payload: String| {
            let plugin = owner.clone();
            let payload: Value = serde_json::from_str(&payload).unwrap_or_default();
            crate::plugin_api::settings_sync::request(&op, &payload, move |result| {
                let json = match result {
                    Ok(value) => json!({ "value": value }),
                    Err(error) => json!({ "error": error }),
                };
                super::send(Task::Settled {
                    plugin,
                    id,
                    json: json.to_string(),
                });
            });
        })?,
    )?;
    host.set(
        "syncOp",
        Function::new(ctx.clone(), |op: String, payload: String| {
            let payload: Value = serde_json::from_str(&payload).unwrap_or_default();
            match crate::plugin_api::settings_sync::dispatch(&op, &payload) {
                Ok(value) => json!({ "value": value }),
                Err(error) => json!({ "error": error }),
            }
            .to_string()
        })?,
    )?;
    host.set(
        "gatewayOpName",
        Function::new(ctx.clone(), |code: f64| {
            let op = code as u8;
            if f64::from(op) == code {
                crate::api::gateway::op_name(op)
            } else {
                crate::api::gateway::UNKNOWN_OP
            }
        })?,
    )?;
    host.set(
        "sendGateway",
        Function::new(ctx.clone(), |op: u8, d_json: String| {
            let d: Value = serde_json::from_str(&d_json).unwrap_or(Value::Null);
            match crate::api::gateway::enqueue_send(op, &d) {
                Ok(()) => json!({ "ok": true }),
                Err(error) => json!({ "error": error }),
            }
            .to_string()
        })?,
    )?;
    host.set(
        "updateMessage",
        Function::new(
            ctx.clone(),
            |channel_id: String, message_id: String, patch_json: String| {
                let Ok(patch @ Value::Object(_)) = serde_json::from_str(&patch_json) else {
                    return false;
                };
                super::update_message(&channel_id, &message_id, patch)
            },
        )?,
    )?;
    let owner = name.to_owned();
    host.set(
        "overlay",
        Function::new(ctx.clone(), move |frame: String| {
            crate::plugin_api::overlay::update(&owner, &frame)
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "extensionOp",
        Function::new(ctx.clone(), move |op: String, payload: String| {
            let payload: Value = serde_json::from_str(&payload).unwrap_or_default();
            match op.as_str() {
                "register" => {
                    let slot = payload["slot"].as_str().unwrap_or_default();
                    let target = payload["target"].as_str().unwrap_or_default();
                    let id = payload["id"].as_str().unwrap_or_default();
                    let meta = payload["meta"].clone();
                    match crate::plugin_api::extensions::register(&owner, slot, target, id, meta) {
                        Ok(()) => json!({ "ok": true }),
                        Err(error) => json!({ "error": error }),
                    }
                }
                "unregister" => {
                    let slot = payload["slot"].as_str().unwrap_or_default();
                    let target = payload["target"].as_str().unwrap_or_default();
                    let id = payload["id"].as_str().unwrap_or_default();
                    json!({ "ok": crate::plugin_api::extensions::unregister(&owner, slot, target, id) })
                }
                "update" => {
                    let slot = payload["slot"].as_str().unwrap_or_default();
                    let target = payload["target"].as_str().unwrap_or_default();
                    let id = payload["id"].as_str().unwrap_or_default();
                    let patch = payload["patch"].clone();
                    json!({ "ok": crate::plugin_api::extensions::update(&owner, slot, target, id, patch) })
                }
                "list" => crate::plugin_api::extensions::list(
                    payload["slot"].as_str().filter(|s| !s.is_empty()),
                    payload["target"].as_str().filter(|s| !s.is_empty()),
                ),
                "counts" => crate::plugin_api::extensions::counts(),
                "addNicknameIcon" => {
                    let priority = match payload["priority"].as_str() {
                        Some("Infinity") => f64::INFINITY,
                        Some("-Infinity") => f64::NEG_INFINITY,
                        _ => payload["priority"].as_f64().unwrap_or_default(),
                    };
                    crate::plugin_api::nickname_icons::register(
                        &owner,
                        payload["id"].as_str().unwrap_or_default(),
                        priority,
                    );
                    json!({ "ok": true })
                }
                "removeNicknameIcon" => json!({
                    "ok": crate::plugin_api::nickname_icons::remove(payload["id"].as_str().unwrap_or_default())
                }),
                "nicknameIconResult" => json!({
                    "ok": crate::plugin_api::nickname_icons::accept(&owner, &payload)
                }),
                "addProfileSection" => {
                    let priority = match payload["priority"].as_str() {
                        Some("Infinity") => f64::INFINITY,
                        Some("-Infinity") => f64::NEG_INFINITY,
                        _ => payload["priority"].as_f64().unwrap_or_default(),
                    };
                    crate::plugin_api::profile_sections::register(
                        &owner,
                        payload["id"].as_str().unwrap_or_default(),
                        priority,
                        payload["isCollection"].as_bool() == Some(true),
                    );
                    json!({ "ok": true })
                }
                "removeProfileSection" => json!({
                    "ok": crate::plugin_api::profile_sections::remove(
                        payload["id"].as_str().unwrap_or_default(),
                        payload["isCollection"].as_bool() == Some(true),
                    )
                }),
                "profileSectionResult" => json!({
                    "ok": crate::plugin_api::profile_sections::accept(&owner, &payload)
                }),
                "removeMessageAccessory" => json!({
                    "ok": crate::plugin_api::extensions::unregister_accessory_factory(payload["id"].as_str().unwrap_or_default())
                }),
                "messageAccessoryResult" => json!({
                    "ok": message_accessories::accept(message_accessories::ACCESSORY, &owner, &payload)
                }),
                "messageDecorationResult" => json!({
                    "ok": message_accessories::accept(message_accessories::DECORATION, &owner, &payload)
                }),
                "refreshMessageDecorations" => {
                    message_accessories::refresh_decorations(payload["userId"].as_str());
                    Value::Null
                }
                "messagePopoverResult" => json!({
                    "ok": message_accessories::accept(message_accessories::POPOVER, &owner, &payload)
                }),
                "setHidden" => {
                    let slot = payload["slot"].as_str().unwrap_or_default();
                    let target_owner = payload["owner"].as_str().unwrap_or(&owner);
                    let id = payload["id"].as_str().unwrap_or_default();
                    let hidden = payload["hidden"].as_bool().unwrap_or(false);
                    crate::plugin_api::extensions::set_hidden(slot, target_owner, id, hidden);
                    json!({ "ok": true })
                }
                _ => Value::Null,
            }
            .to_string()
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "noticeOp",
        Function::new(ctx.clone(), move |op: String, payload: String| {
            let payload: Value = serde_json::from_str(&payload).unwrap_or_default();
            match op.as_str() {
                "show" => match crate::plugin_api::notices::show(&owner, &payload) {
                    Ok(id) => json!({ "id": id }),
                    Err(error) => json!({ "error": error }),
                },
                "pop" => crate::plugin_api::notices::pop().unwrap_or(Value::Null),
                "dismiss" => json!({
                    "ok": payload["id"].as_str().is_some_and(crate::plugin_api::notices::dismiss)
                }),
                "current" => crate::plugin_api::notices::current().unwrap_or(Value::Null),
                "list" => crate::plugin_api::notices::list(),
                _ => Value::Null,
            }
            .to_string()
        })?,
    )?;
    let (owner, state) = (name.to_owned(), shared.clone());
    host.set(
        "styleOp",
        Function::new(ctx.clone(), move |op: String, payload: String| {
            let payload: Value = serde_json::from_str(&payload).unwrap_or_default();
            match op.as_str() {
                "getQuickCss" => json!({ "value": crate::api::styles::get_quick_css() }),
                "setQuickCss" => match crate::api::styles::set_quick_css(payload["css"].as_str().unwrap_or_default()) {
                    Ok(()) => json!({ "ok": true }),
                    Err(error) => json!({ "error": error }),
                },
                "listThemes" => json!({ "value": crate::api::styles::list_themes() }),
                "readTheme" => match crate::api::styles::read_theme(payload["name"].as_str().unwrap_or_default()) {
                    Ok(css) => json!({ "value": css }),
                    Err(error) => json!({ "error": error }),
                },
                "writeTheme" => match crate::api::styles::write_theme(
                    payload["name"].as_str().unwrap_or_default(),
                    payload["css"].as_str().unwrap_or_default(),
                ) {
                    Ok(()) => json!({ "ok": true }),
                    Err(error) => json!({ "error": error }),
                },
                "deleteTheme" => match crate::api::styles::delete_theme(payload["name"].as_str().unwrap_or_default()) {
                    Ok(()) => json!({ "ok": true }),
                    Err(error) => json!({ "error": error }),
                },
                "register" if !state.running.borrow().contains(&owner) => json!({ "ok": false }),
                "register" => match crate::api::styles::register_style(
                    &owner,
                    payload["id"].as_str().unwrap_or_default(),
                    payload["css"].as_str().unwrap_or_default(),
                ) {
                    Ok(()) => json!({ "ok": true }),
                    Err(error) => json!({ "error": error }),
                },
                "setEnabled" => json!({
                    "ok": crate::api::styles::set_style_enabled(
                        &owner,
                        payload["id"].as_str().unwrap_or_default(),
                        payload["enabled"].as_bool().unwrap_or(true),
                    )
                }),
                "unregister" => json!({
                    "ok": crate::api::styles::unregister_style(&owner, payload["id"].as_str().unwrap_or_default())
                }),
                "list" => json!({ "value": crate::api::styles::list_styles() }),
                _ => Value::Null,
            }
            .to_string()
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "tweakOp",
        Function::new(ctx.clone(), move |op: String, payload: String| {
            let payload: Value = serde_json::from_str(&payload).unwrap_or_default();
            match op.as_str() {
                "set" => {
                    let name = payload["name"].as_str().unwrap_or_default();
                    let value = payload["value"].as_bool().unwrap_or(true);
                    json!({ "ok": crate::plugin_api::tweaks::set(&owner, name, value) })
                }
                "unset" => {
                    crate::plugin_api::tweaks::unset(&owner, payload["name"].as_str().unwrap_or_default());
                    json!({ "ok": true })
                }
                _ => Value::Null,
            }
            .to_string()
        })?,
    )?;
    host.set(
        "userSettingsOp",
        Function::new(ctx.clone(), |op: String, payload: String| {
            let payload: Value = serde_json::from_str(&payload).unwrap_or_default();
            match op.as_str() {
                "get" => {
                    json!({ "value": crate::plugin_api::user_settings::get(payload["key"].as_str().unwrap_or_default()) })
                }
                "getAll" => json!({ "value": crate::plugin_api::user_settings::get_all() }),
                "getProto" => json!({ "value": crate::plugin_api::user_settings::get_proto() }),
                "definitions" => json!({ "value": crate::plugin_api::user_settings::definitions() }),
                "getSetting" => json!({
                    "value": crate::plugin_api::user_settings::get_setting(
                        payload["group"].as_str().unwrap_or_default(),
                        payload["name"].as_str().unwrap_or_default()
                    )
                }),
                "updateSetting" => crate::plugin_api::user_settings::update_setting(
                    payload["group"].as_str().unwrap_or_default(),
                    payload["name"].as_str().unwrap_or_default(),
                    &payload["value"],
                ),
                "applyPatch" => {
                    crate::plugin_api::user_settings::apply_local_patch(&payload["patch"]);
                    json!({ "ok": true })
                }
                _ => Value::Null,
            }
            .to_string()
        })?,
    )?;
    let (owner, state) = (name.to_owned(), shared.clone());
    host.set(
        "audioOp",
        Function::new(ctx.clone(), move |op: String, id: u32, value: String| {
            let value = serde_json::from_str(&value).unwrap_or_default();
            let mut queue = state.audio.borrow_mut();
            if let Some(op) = audio_player::Op::read(&op, &value).filter(|_| queue.len() < MOST_AUDIO_OPS) {
                queue.push_back((owner.clone(), id, op));
            }
        })?,
    )?;
    host.set(
        "audioType",
        Function::new(ctx.clone(), |audio: String| audio_player::kind(&audio))?,
    )?;
    host.set(
        "audioNames",
        Function::new(ctx.clone(), audio_player::default_audio_names)?,
    )?;
    host.set("soundpacks", Function::new(ctx.clone(), audio_player::soundpacks)?)?;
    host.set("soundpackMap", Function::new(ctx.clone(), audio_player::soundpack_map)?)?;
    let owner = name.to_owned();
    host.set(
        "localSocketOp",
        Function::new(ctx.clone(), move |op: String, payload: String| {
            let payload: Value = serde_json::from_str(&payload).unwrap_or_default();
            match op.as_str() {
                "sendUdp" => match payload["port"]
                    .as_u64()
                    .and_then(|p| u16::try_from(p).ok())
                    .filter(|&p| p >= 1)
                {
                    Some(port) => {
                        let data = payload["data"].as_str().unwrap_or_default();
                        match crate::api::local_net::send_udp(port, data.as_bytes()) {
                            Ok(bytes) => json!({ "ok": true, "bytes": bytes }),
                            Err(error) => json!({ "error": error }),
                        }
                    }
                    None => json!({ "error": "UDP port must be between 1 and 65535" }),
                },
                "connectWs" => {
                    let url = payload["url"].as_str().unwrap_or_default();
                    let plugin_name = owner.clone();
                    let sink = std::sync::Arc::new(move |id: u64, kind: &str, data: Value| {
                        super::send(Task::LocalWsEvent {
                            plugin: plugin_name.clone(),
                            id,
                            kind: kind.to_owned(),
                            data: data.to_string(),
                        });
                    });
                    match crate::api::local_net::connect_ws(&owner, url, sink) {
                        Ok(id) => json!({ "id": id }),
                        Err(error) => json!({ "error": error }),
                    }
                }
                "sendWs" => {
                    let id = payload["id"].as_u64().unwrap_or(0);
                    let data = payload["data"].as_str().unwrap_or_default();
                    match crate::api::local_net::send_ws(&owner, id, data) {
                        Ok(()) => json!({ "ok": true }),
                        Err(error) => json!({ "error": error }),
                    }
                }
                "closeWs" => {
                    json!({ "ok": crate::api::local_net::close_ws(&owner, payload["id"].as_u64().unwrap_or(0)) })
                }
                _ => Value::Null,
            }
            .to_string()
        })?,
    )?;
    let owner = name.to_owned();
    host.set(
        "modalOp",
        Function::new(ctx.clone(), move |op: String, payload: String| {
            let payload: Value = serde_json::from_str(&payload).unwrap_or_default();
            let title = payload["title"].as_str().unwrap_or("Kittycord").to_owned();
            let body = payload["body"]
                .as_str()
                .or_else(|| payload["message"].as_str())
                .unwrap_or_default()
                .to_owned();
            match op.as_str() {
                "alert" => {
                    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
                    let opened = crate::components::gpui::open_plugin_info(title.clone(), body.clone());
                    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
                    let opened = false;
                    if !opened {
                        let toast = if body.is_empty() {
                            title
                        } else {
                            format!("{title}: {body}")
                        };
                        crate::plugin_api::notifications::show_with_kind(toast, 0);
                    }
                    json!({ "ok": true, "native": opened })
                }
                "confirm" => {
                    let id = payload["id"].as_u64().unwrap_or(0);
                    let confirm = payload["confirmText"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("Confirm")
                        .to_owned();
                    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
                    let opened = crate::components::gpui::open_plugin_confirm(
                        id,
                        owner.clone(),
                        title.clone(),
                        body.clone(),
                        confirm,
                    );
                    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
                    let opened = false;
                    if !opened {
                        let toast = if body.is_empty() {
                            title
                        } else {
                            format!("{title}: {body}")
                        };
                        crate::plugin_api::notifications::show_with_kind(toast, 0);
                    }
                    json!({ "ok": true, "native": opened, "id": id })
                }
                "openCustom" => {
                    let id = payload["id"].as_u64().unwrap_or(0);
                    let title = payload["title"].as_str().unwrap_or("").to_owned();
                    let size = payload["size"].as_str();
                    let body = payload["body"].clone();
                    let footer = payload["footer"].as_array().cloned().unwrap_or_default();
                    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
                    let opened =
                        crate::components::plugin_modal::open_custom(id, owner.clone(), title, size, body, footer);
                    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
                    let opened = false;
                    json!({ "ok": true, "native": opened, "id": id })
                }
                "updateCustom" => {
                    let id = payload["id"].as_u64().unwrap_or(0);
                    let title = payload["title"].as_str().map(str::to_owned);
                    let size = payload["size"].as_str();
                    let body = payload.get("body").cloned();
                    let footer = payload["footer"].as_array().cloned();
                    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
                    let updated = crate::components::plugin_modal::update_custom(id, &owner, title, size, body, footer);
                    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
                    let updated = false;
                    json!({ "ok": updated, "id": id })
                }
                "closeCustom" => {
                    let id = payload["id"].as_u64().unwrap_or(0);
                    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
                    let closed = crate::components::plugin_modal::close_custom(id, &owner);
                    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
                    let closed = false;
                    json!({ "ok": closed, "id": id })
                }
                _ => Value::Null,
            }
            .to_string()
        })?,
    )?;
    host.set(
        "redraw",
        Function::new(ctx.clone(), || {
            crate::components::gpui::redraw_workspace();
        })?,
    )?;
    host.set("natives", Function::new(ctx.clone(), plugins::natives::names)?)?;
    host.set(
        "callNative",
        Function::new(ctx.clone(), |name: String, args: String| {
            let args = serde_json::from_str(&args).unwrap_or_default();
            match plugins::natives::call(&name, &args) {
                Ok(value) => json!({ "value": value }),
                Err(error) => json!({ "error": error }),
            }
            .to_string()
        })?,
    )?;
    Ok(host)
}

impl Drop for Engine {
    fn drop(&mut self) {
        for (id, _) in self.shared.subscriptions.borrow().values() {
            gateway::remove(*id);
        }
        #[cfg(windows)]
        super::TOOLBOX.lock().unwrap_or_else(|error| error.into_inner()).clear();
        self.shared.settings.borrow_mut().clear();
        for loaded in &self.loaded {
            let name = loaded.plugin.name;
            crate::components::settings::set_tab(name, false);
            crate::plugin_api::commands::clear_owner(name);
            crate::plugin_api::badges::clear_owner(name);
            crate::plugin_api::nickname_icons::clear_owner(name);
            crate::plugin_api::profile_sections::clear_owner(name);
            crate::plugin_api::member_list_decorators::clear_owner(name);
            crate::plugin_api::extensions::clear_owner(name);
            crate::plugin_api::overlay::update(name, "[]");
            crate::plugin_api::notices::clear_owner(name);
            crate::api::styles::clear_owner(name);
            crate::plugin_api::audio_player::clear_owner(name);
            crate::api::local_net::clear_owner(name);
            crate::plugin_api::tweaks::clear_owner(name);
            crate::components::plugin_modal::clear_owner(name);
            crate::components::settings::tabs::plugin_page::clear_owner(name);
        }
    }
}

impl Engine {
    pub fn new() -> Result<Engine, String> {
        let shared = Rc::new(Shared::default());
        let runtime = Engine::new_runtime(&shared)?;
        let prelude_bytecode = Context::full(&runtime)
            .and_then(|context| context.with(|ctx| PreludeBytecode::compile(&ctx, PRELUDE)))
            .map_err(|err| log(&format!("plugins: could not compile the prelude: {err}")))
            .ok();
        Ok(Engine {
            loaded: Vec::new(),
            runtime,
            prelude_bytecode,
            shared,
        })
    }

    fn new_runtime(shared: &Rc<Shared>) -> Result<Runtime, String> {
        let runtime = Runtime::new().map_err(|err| err.to_string())?;
        runtime.set_memory_limit(MEMORY_LIMIT);
        runtime.set_max_stack_size(STACK_LIMIT);
        runtime.set_gc_threshold(4 << 20);
        let state = shared.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || {
            let late = state.deadline.get().is_some_and(|deadline| Instant::now() > deadline);
            if late {
                state.interrupted.set(true);
            }
            late
        })));
        runtime.set_host_promise_rejection_tracker(Some(Box::new(|ctx, _, reason, handled| {
            if handled {
                return;
            }
            let name = ctx
                .globals()
                .get::<_, Object>("equicord")
                .and_then(|equicord| equicord.get::<_, String>("name"))
                .unwrap_or_default();
            let reason = reason
                .as_exception()
                .and_then(|exception| exception.message())
                .or_else(|| reason.as_string().and_then(|text| text.to_string().ok()))
                .unwrap_or_else(|| "unknown error".to_owned());
            log(&format!("{name}: unhandled rejection: {reason}"));
        })));
        Ok(runtime)
    }

    // A job chain can outlive every interrupt and the queue is shared, so only a
    // new runtime drops it. Every other plugin restarts in it.
    fn rebuild(&mut self, name: &str) {
        log(&format!(
            "{name}: left work queued that could not be stopped, stopped until the next restart"
        ));
        if let Some(loaded) = self.loaded.iter_mut().find(|loaded| loaded.plugin.name == name) {
            loaded.strikes = MAX_STRIKES;
        }
        let running: Vec<usize> = (0..self.loaded.len())
            .filter(|&index| self.loaded[index].running)
            .collect();
        for &index in &running {
            let name = self.loaded[index].plugin.name;
            self.loaded[index].running = false;
            self.shared.running.borrow_mut().remove(name);
            self.release(name);
        }
        for loaded in &mut self.loaded {
            loaded.live = None;
        }
        match Engine::new_runtime(&self.shared) {
            Ok(runtime) => self.runtime = runtime,
            Err(err) => return log(&format!("plugins: the JS engine could not restart: {err}")),
        }
        for index in running {
            self.sync(index);
        }
    }

    pub fn active_count(&self) -> usize {
        self.loaded.iter().filter(|l| l.live.is_some()).count()
    }

    pub fn trim_memory(&self) {
        self.runtime.run_gc();
        crate::utils::sys::release_memory_pressure();
    }

    pub fn load(&mut self, source: Source) {
        let name = source.name.clone();
        if let Err(err) = self.try_load(source, None, None) {
            self.release(&name);
            plugins::unregister(&name);
            log(&format!("{name}: failed to load: {err}"));
            if self.runtime.is_job_pending() {
                self.rebuild(&name);
            }
        }
        self.run_audio();
    }

    pub fn load_with_cache(
        &mut self,
        source: Source,
        meta_cache: &mut BTreeMap<String, MetaEntry>,
        cache_dirty: &mut bool,
    ) {
        let name = source.name.clone();
        if let Err(err) = self.try_load(source, Some(meta_cache), Some(cache_dirty)) {
            self.release(&name);
            plugins::unregister(&name);
            log(&format!("{name}: failed to load: {err}"));
            if self.runtime.is_job_pending() {
                self.rebuild(&name);
            }
        }
    }

    fn prelude<'js>(&self, ctx: &Ctx<'js>) -> rquickjs::Result<Function<'js>> {
        if let Some(bytecode) = &self.prelude_bytecode
            && let Ok(setup) = bytecode.evaluate(ctx).catch(ctx)
        {
            return Ok(setup);
        }
        ctx.eval(PRELUDE)
    }

    fn materialize(&self, source: &Source) -> Result<LiveContext, String> {
        let context = Context::full(&self.runtime).map_err(|err| err.to_string())?;
        let deadline = self.arm(TASK_LIMIT);
        let bridge = context.with(|ctx| {
            let run = || -> rquickjs::Result<(bool, Persistent<Object<'static>>)> {
                let setup = self.prelude(&ctx)?;
                let manifest = ctx.json_parse(source.manifest.to_string())?;
                let bridge: Object = setup.call((host(&ctx, &self.shared, &source.name)?, manifest))?;
                let mut options = EvalOptions::default();
                options.filename = Some(format!("{}.js", source.name));
                ctx.eval_with_options::<(), _>(source.code.as_ref(), options)?;
                let ready = bridge.get::<_, Function>("ready")?.call(())?;
                Ok((ready, Persistent::save(&ctx, bridge)))
            };
            run().catch(&ctx).map_err(|err| err.to_string())
        });
        self.drain(&context, deadline);
        self.disarm();
        let (ready, bridge) = bridge?;
        if self.shared.interrupted.get() {
            return Err("the work it queued while loading took too long".to_owned());
        }
        if !ready {
            return Err("it never called definePlugin".to_owned());
        }
        Ok(LiveContext { bridge, context })
    }

    fn ensure_live(&mut self, index: usize) -> bool {
        if self.loaded[index].live.is_some() {
            return true;
        }
        let name = self.loaded[index].plugin.name;
        match self.materialize(&self.loaded[index].source) {
            Ok(live) => {
                self.shared.settings.borrow_mut().remove(name);
                self.loaded[index].live = Some(live);
                true
            }
            Err(err) => {
                self.shared.settings.borrow_mut().remove(name);
                self.release(name);
                log(&format!("{name}: failed to start: {err}"));
                if self.runtime.is_job_pending() {
                    self.rebuild(name);
                }
                false
            }
        }
    }

    fn try_load(
        &mut self,
        source: Source,
        meta_cache: Option<&mut BTreeMap<String, MetaEntry>>,
        cache_dirty: Option<&mut bool>,
    ) -> Result<(), String> {
        let wanted = source.enabled();
        // A plugin that migrates settings has to run on every start, so its probe is not cached.
        let migrates = ["migratePlugin", "migrateSetting", "migrateOldSetting"]
            .iter()
            .any(|name| source.code.contains(name));
        let code_hash = (!source.userplugin && meta_cache.is_some() && !migrates).then(|| meta_hash(&source.code));
        let cached = meta_cache
            .as_deref()
            .and_then(|cache| cache.get(&source.name))
            .filter(|entry| Some(entry.code_hash) == code_hash);

        let (defined, live) = if !wanted && !source.userplugin {
            if let Some(entry) = cached {
                crate::import_previous::apply_pending_defs(&source.name, &entry.settings);
                (entry.settings.clone(), None)
            } else {
                // Probe once in an ephemeral Context to validate + extract settings, then drop immediately.
                let ephemeral = self.materialize(&source)?;
                drop(ephemeral);
                let defined = self
                    .shared
                    .settings
                    .borrow_mut()
                    .remove(&source.name)
                    .unwrap_or(Value::Array(Vec::new()));
                self.release(&source.name);
                (defined, None)
            }
        } else if !wanted {
            let ephemeral = self.materialize(&source)?;
            drop(ephemeral);
            let defined = self
                .shared
                .settings
                .borrow_mut()
                .remove(&source.name)
                .unwrap_or(Value::Array(Vec::new()));
            self.release(&source.name);
            (defined, None)
        } else {
            let live = self.materialize(&source)?;
            let defined = self
                .shared
                .settings
                .borrow_mut()
                .remove(&source.name)
                .unwrap_or(Value::Array(Vec::new()));
            (defined, Some(live))
        };
        let checked = defined
            .as_array()
            .into_iter()
            .flatten()
            .any(|def| def["checked"] == true);
        let stale = cached.is_none_or(|entry| entry.settings != defined);
        if let (Some(cache), Some(dirty), Some(code_hash)) = (meta_cache, cache_dirty, code_hash)
            && stale
        {
            cache.insert(
                source.name.clone(),
                MetaEntry {
                    code_hash,
                    settings: defined.clone(),
                },
            );
            *dirty = true;
        }

        let plugin: &'static Plugin = Box::leak(Box::new(Plugin {
            name: leak(&source.name),
            description: leak(source.manifest["description"].as_str().unwrap_or("")),
            authors: source.authors,
            tags: source.tags,
            restart_needed: false,
            required: source.required,
            vencord: source.vencord,
            modified: source.modified,
            enabled_by_default: source.enabled,
            userplugin: source.userplugin,
            settings: settings(&source.name, &defined),
            header_bar_button: None,
            #[cfg(windows)]
            toolbox_actions: &[],
        }));
        plugins::register(plugin);
        self.shared.scripted.borrow_mut().insert(source.name.clone());
        self.loaded.push(Loaded {
            plugin,
            source,
            live,
            running: false,
            strikes: 0,
            excused: 0,
            checked,
        });
        self.sync(self.loaded.len() - 1);
        Ok(())
    }

    fn arm(&self, limit: Duration) -> Instant {
        let deadline = Instant::now() + limit;
        self.shared.interrupted.set(false);
        self.shared.deadline.set(Some(deadline));
        deadline
    }

    fn disarm(&self) {
        self.shared.deadline.set(None);
    }

    // Runs the queued promise jobs under the armed time limit. A job that throws
    // does not stop the rest. Past the limit a job runs until an interrupt check
    // lands in it, short ones finish. The run goes on past the limit to get
    // through the jobs still waiting, since all plugins share one runtime and
    // one job queue, and what is left runs in the next call.
    fn drain(&self, context: &Context, deadline: Instant) {
        context.with(|ctx| while ctx.drain_jobs().is_err() && Instant::now() < deadline + FLUSH_LIMIT {});
    }

    // Runs one bridge function, then whatever promise jobs it queued. The jobs
    // share the function's time limit, and running past it in either is a strike.
    fn call<T>(
        &mut self,
        index: usize,
        limit: Duration,
        run: impl for<'js> FnOnce(&Ctx<'js>, &Object<'js>) -> rquickjs::Result<T>,
    ) -> Option<T> {
        let live = self.loaded[index].live.as_ref()?;
        let began = Instant::now();
        let deadline = self.arm(limit);
        let result = live.context.with(|ctx| {
            let run = || run(&ctx, &live.bridge.clone().restore(&ctx)?);
            run().catch(&ctx).map_err(|err| err.to_string())
        });
        let stopped = self.shared.interrupted.get();
        self.drain(&live.context, deadline);
        let interrupted = self.shared.interrupted.get();
        self.disarm();
        let leftover = self.runtime.is_job_pending();
        let mut retire = false;
        let loaded = &mut self.loaded[index];
        if interrupted && began.elapsed() < OWN_TIME {
            loaded.excused += 1;
            if loaded.excused == 1 {
                log(&format!(
                    "{}: interrupted before it had run for {} ms, the event's time was used up, so this is no strike",
                    loaded.plugin.name,
                    OWN_TIME.as_millis()
                ));
            }
            if loaded.excused >= MAX_EXCUSED {
                loaded.strikes = MAX_STRIKES;
                log(&format!(
                    "{}: stopped until the next restart, it was interrupted {MAX_EXCUSED} times in a row",
                    loaded.plugin.name
                ));
                retire = true;
            }
        } else if interrupted {
            loaded.strikes += 1;
            log(&format!("{}: took too long and was interrupted", loaded.plugin.name));
            if loaded.strikes >= MAX_STRIKES {
                log(&format!("{}: stopped until the next restart", loaded.plugin.name));
                retire = true;
            }
        } else {
            loaded.excused = 0;
        }
        if leftover {
            self.rebuild(self.loaded[index].plugin.name);
        } else if retire {
            if self.loaded[index].running {
                self.stop(index);
            } else {
                let name = self.loaded[index].plugin.name;
                self.release(name);
                if self.loaded[index].live.take().is_some() {
                    self.trim_memory();
                }
            }
        }
        match result {
            Ok(value) => Some(value),
            Err(err) => {
                if !stopped {
                    log(&format!("{}: {err}", self.loaded[index].plugin.name));
                }
                None
            }
        }
    }

    fn release(&self, name: &str) {
        crate::components::settings::tabs::plugin_page::clear_owner(name);
        crate::components::settings::set_tab(name, false);
        for surface in crate::plugin_api::surface_classes::release(name) {
            super::send(Task::RefreshSurface {
                owner: name.to_owned(),
                surface: surface.to_owned(),
            });
        }
        #[cfg(windows)]
        super::TOOLBOX
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(name);
        let keys: Vec<_> = self.shared.subscriptions.borrow().keys().cloned().collect();
        for (kind, event) in keys {
            unsubscribe(&self.shared, name, &kind, &event);
        }
        self.shared.timers.borrow_mut().retain(|_, owner| owner != name);
        self.shared.audio.borrow_mut().retain(|(owner, ..)| owner != name);
        self.shared.settings.borrow_mut().remove(name);
        crate::plugin_api::commands::clear_owner(name);
        crate::plugin_api::badges::clear_owner(name);
        crate::plugin_api::nickname_icons::clear_owner(name);
        crate::plugin_api::profile_sections::clear_owner(name);
        crate::plugin_api::member_list_decorators::clear_owner(name);
        crate::plugin_api::extensions::clear_owner(name);
        crate::plugin_api::overlay::update(name, "[]");
        crate::plugin_api::notices::clear_owner(name);
        crate::api::styles::clear_owner(name);
        crate::plugin_api::audio_player::clear_owner(name);
        crate::api::local_net::clear_owner(name);
        crate::plugin_api::tweaks::clear_owner(name);
        crate::components::plugin_modal::clear_owner(name);
    }

    fn stop(&mut self, index: usize) {
        self.loaded[index].running = false;
        self.shared.running.borrow_mut().remove(self.loaded[index].plugin.name);
        if self.loaded[index].live.is_some() {
            self.call(index, TASK_LIMIT, |_, bridge| {
                bridge.get::<_, Function>("stop")?.call::<_, ()>(())
            });
        }
        self.release(self.loaded[index].plugin.name);
        UPLOAD_CHUNKS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(owner, _), _| owner != self.loaded[index].plugin.name);
        if self.loaded[index].live.take().is_some() {
            self.trim_memory();
        }
    }

    fn sync(&mut self, index: usize) {
        let loaded = &self.loaded[index];
        declared::toggle(loaded.plugin.name, loaded.plugin.enabled());
        let wanted = loaded.plugin.enabled() && loaded.strikes < MAX_STRIKES;
        if wanted == loaded.running {
            return;
        }
        if !wanted {
            return self.stop(index);
        }
        if !self.ensure_live(index) {
            return;
        }
        self.loaded[index].running = true;
        self.shared
            .running
            .borrow_mut()
            .insert(self.loaded[index].plugin.name.to_owned());
        let started = self.call(index, TASK_LIMIT, |_, bridge| {
            bridge.get::<_, Function>("start")?.call::<_, bool>(())
        });
        if !self.loaded[index].running {
            return;
        }
        let name = self.loaded[index].plugin.name;
        let tab = self.call(index, TASK_LIMIT, |_, bridge| {
            let value: JsValue = bridge.get::<_, Function>("tabInfo")?.call(())?;
            Ok(value.as_string().and_then(|text| text.to_string().ok()))
        });
        crate::components::settings::tabs::plugin_page::clear_owner(name);
        if let Some(info) = tab.flatten().and_then(|json| serde_json::from_str::<Value>(&json).ok()) {
            let id = info["id"].as_str().unwrap_or_default();
            let label = info["label"].as_str().unwrap_or_default();
            let icon = info["icon"].as_str().unwrap_or_default();
            if let Err(err) = crate::components::settings::tabs::plugin_page::register(name, id, label, icon) {
                log(&format!("{name}: settings tab: {err}"));
            }
        }
        let Some(has_tab) = started else {
            return self.stop(index);
        };
        if has_tab {
            crate::components::settings::set_tab(self.loaded[index].plugin.name, true);
        }
        #[cfg(windows)]
        self.refresh_toolbox(index);
    }

    #[cfg(windows)]
    fn refresh_toolbox(&mut self, index: usize) {
        let labels = self.call(index, TASK_LIMIT, |_, bridge| {
            bridge.get::<_, Function>("toolboxLabels")?.call::<_, Vec<String>>(())
        });
        let loaded = &self.loaded[index];
        let Some(labels) = labels.filter(|_| loaded.running) else {
            return;
        };
        let labels: std::sync::Arc<[&'static str]> = labels
            .iter()
            .filter_map(|label| crate::components::gpui::interned(label).ok())
            .collect();
        let mut toolbox = super::TOOLBOX.lock().unwrap_or_else(|error| error.into_inner());
        if toolbox
            .get(loaded.plugin.name)
            .map_or(&[][..], |actions| &actions.labels[..])
            == &labels[..]
        {
            return;
        }
        if labels.is_empty() {
            toolbox.remove(loaded.plugin.name);
        } else {
            toolbox.insert(
                loaded.plugin.name,
                super::ToolboxActions {
                    owner: loaded.plugin,
                    labels,
                },
            );
        }
        drop(toolbox);
        let _ = crate::plugin_api::notifications::on_app(crate::components::gpui::Gpui::notify_current_view);
    }

    fn listeners(&self, kind: &str, event: &str) -> Vec<usize> {
        let subscriptions = self.shared.subscriptions.borrow();
        let listed = |event: &str| {
            subscriptions
                .get(&(kind.to_owned(), event.to_owned()))
                .map(|(_, names)| names)
        };
        let wildcard = if event.starts_with("equicord:out:") {
            Some("equicord:out:*")
        } else if !event.starts_with("equicord:") {
            Some("*")
        } else {
            None
        };
        self.loaded
            .iter()
            .enumerate()
            .filter(|(_, loaded)| {
                loaded.running
                    && [Some(event), wildcard]
                        .into_iter()
                        .flatten()
                        .filter_map(listed)
                        .flatten()
                        .any(|name| name == loaded.plugin.name)
            })
            .map(|(index, _)| index)
            .collect()
    }

    fn before(&mut self, event: &str, data: String, deadline: Instant) -> Verdict {
        let mut data = data;
        let mut changed = false;
        for index in self.listeners("before", event) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let shared = Rc::clone(&self.shared);
            let owner = self.loaded[index].plugin.name;
            let result = self.call(index, left, |_, bridge| {
                let started = Instant::now();
                let existing = (started < deadline && matches!(event, "equicord:send" | "equicord:edit")).then(|| {
                    shared
                        .timers
                        .borrow()
                        .range((started, 0)..(deadline, 0))
                        .filter_map(|(&key, name)| (name == owner).then_some(key))
                        .collect::<std::collections::BTreeSet<_>>()
                });
                let replies = existing.as_ref().map(|_| {
                    let (sender, receiver) = std::sync::mpsc::channel();
                    shared.message_replies.replace(Some(sender));
                    receiver
                });
                let value: JsValue = bridge.get::<_, Function>("before")?.call((event, data.as_str()))?;
                let value = match value.as_promise() {
                    Some(promise) => loop {
                        match promise.finish::<JsValue>() {
                            Err(rquickjs::Error::WouldBlock)
                                if let (Some(existing), Some(replies)) = (&existing, &replies) =>
                            {
                                let timer = shared
                                    .timers
                                    .borrow()
                                    .range((started, 0)..)
                                    .take_while(|((at, _), _)| *at < deadline)
                                    .find_map(|(&key, name)| {
                                        (name == owner && !existing.contains(&key)).then_some(key)
                                    });
                                let until = timer.map_or(deadline, |(at, _)| at);
                                let reply = replies.recv_timeout(until.saturating_duration_since(Instant::now()));
                                if Instant::now() >= deadline {
                                    return Ok(Verdict::Pass);
                                }
                                if let Ok(mut reply) = reply
                                    && let Some(Task::Settled { id, json, .. }) = reply.0.take()
                                {
                                    bridge
                                        .get::<_, Function>("settled")?
                                        .call::<_, ()>((id, json.as_str()))?;
                                    continue;
                                }
                                let Some((at, id)) = timer else {
                                    return Ok(Verdict::Pass);
                                };
                                shared.timers.borrow_mut().remove(&(at, id));
                                bridge.get::<_, Function>("timer")?.call::<_, ()>((id,))?;
                            }
                            result => break result?,
                        }
                    },
                    None => value,
                };
                if value.as_bool() == Some(false) {
                    return Ok(Verdict::Drop);
                }
                match value.as_string() {
                    Some(text) => Ok(Verdict::Replace(text.to_string()?)),
                    None => Ok(Verdict::Pass),
                }
            });
            shared.message_replies.take();
            match result {
                Some(Verdict::Drop) => return Verdict::Drop,
                Some(Verdict::Replace(next)) => {
                    data = next;
                    changed = true;
                }
                Some(Verdict::Pass) | None => {}
            }
        }
        if changed { Verdict::Replace(data) } else { Verdict::Pass }
    }

    #[cfg(any(
        all(any(windows, target_os = "linux"), target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    fn deliver_surface_event(
        &mut self,
        surface: &str,
        element: u64,
        event: crate::plugin_api::surface_classes::SurfaceEvent,
        data: &str,
        mut flags: u8,
        deadline: Option<Instant>,
    ) -> u8 {
        let element = element.to_string();
        for (owner, provider) in crate::plugin_api::surface_classes::event_providers(surface, event) {
            let limit = deadline.map_or(TASK_LIMIT, |at| at.saturating_duration_since(Instant::now()));
            if limit.is_zero() {
                break;
            }
            if let Some(index) = self
                .loaded
                .iter()
                .position(|loaded| loaded.running && loaded.plugin.name == owner)
                && let Some(updated) = self.call(index, limit, |_, bridge| {
                    bridge.get::<_, Function>("surfaceEvent")?.call::<_, u8>((
                        provider,
                        event.property(),
                        event.name(),
                        element.as_str(),
                        data,
                        flags,
                        deadline.is_some(),
                    ))
                })
            {
                flags |= updated;
            }
        }
        flags
    }

    fn refresh_surface_providers(&mut self, surface: &str, excluded_owner: Option<&str>, deadline: Option<Instant>) {
        let owners = crate::plugin_api::surface_classes::owners(surface);
        for index in 0..self.loaded.len() {
            let loaded = &self.loaded[index];
            if !loaded.running || Some(loaded.plugin.name) == excluded_owner || !owners.contains(loaded.plugin.name) {
                continue;
            }
            if deadline.is_some_and(|at| Instant::now() >= at) {
                break;
            }
            self.call(index, TASK_LIMIT, |_, bridge| {
                bridge.get::<_, Function>("refreshSurface")?.call::<_, ()>((surface,))
            });
        }
    }

    pub fn handle(&mut self, task: Task) {
        match task {
            #[cfg(windows)]
            Task::ToolboxClick { owner, label } => {
                if let Some(index) = self
                    .loaded
                    .iter()
                    .position(|loaded| loaded.running && std::ptr::eq(loaded.plugin, owner) && owner.enabled())
                {
                    self.call(index, TASK_LIMIT, |_, bridge| {
                        bridge.get::<_, Function>("toolboxClick")?.call::<_, ()>((label,))
                    });
                    self.refresh_toolbox(index);
                }
            }
            #[cfg(windows)]
            Task::ToolboxRefresh => {
                for index in 0..self.loaded.len() {
                    if self.loaded[index].running {
                        self.refresh_toolbox(index);
                    }
                }
            }
            Task::Before {
                event,
                data,
                deadline,
                reply,
            } => {
                if Instant::now() < deadline {
                    let verdict = self.before(&event, data, deadline);
                    let _ = reply.try_send(verdict);
                }
            }
            Task::After { event, data } => {
                for index in self.listeners("after", &event) {
                    self.call(index, TASK_LIMIT, |_, bridge| {
                        bridge
                            .get::<_, Function>("after")?
                            .call::<_, ()>((event.as_str(), data.as_str()))
                    });
                }
            }
            Task::Alive => {}
            #[cfg(any(
                all(any(windows, target_os = "linux"), target_arch = "x86_64"),
                all(target_os = "macos", target_arch = "aarch64")
            ))]
            Task::SurfaceFrame { window, elements } => {
                let owners = crate::plugin_api::surface_classes::ref_owners();
                for index in 0..self.loaded.len() {
                    let loaded = &self.loaded[index];
                    if loaded.running && owners.contains(loaded.plugin.name) {
                        self.call(index, TASK_LIMIT, |_, bridge| {
                            bridge
                                .get::<_, Function>("surfaceFrame")?
                                .call::<_, ()>((window.to_string(), elements.as_str()))
                        });
                    }
                }
            }
            #[cfg(any(
                all(any(windows, target_os = "linux"), target_arch = "x86_64"),
                all(target_os = "macos", target_arch = "aarch64")
            ))]
            Task::SurfacePointer {
                surface,
                element,
                event,
                input,
                targets,
                flags,
                deadline,
                reply,
            } => {
                if Instant::now() >= deadline {
                    return;
                }
                let [x, y] = input.position;
                let data = serde_json::json!({
                    "target": targets.target.map(surface_target_json), "relatedTarget": targets.related.map(surface_target_json),
                    "clientX": x, "clientY": y, "button": input.button, "buttons": input.buttons, "detail": input.detail,
                    "ctrlKey": input.modifiers & 1 != 0, "altKey": input.modifiers & 2 != 0,
                    "shiftKey": input.modifiers & 4 != 0, "metaKey": input.modifiers & 8 != 0,
                }).to_string();
                let flags = self.deliver_surface_event(surface, element, event, &data, flags, Some(deadline));
                let _ = reply.try_send(flags);
            }
            #[cfg(any(
                all(any(windows, target_os = "linux"), target_arch = "x86_64"),
                all(target_os = "macos", target_arch = "aarch64")
            ))]
            Task::SurfaceFocus {
                path,
                event,
                target,
                related,
            } => {
                let data = serde_json::json!({
                    "focusVisible": target.focus_visible,
                    "target": focus_target_json(target),
                    "relatedTarget": related.map(focus_target_json),
                })
                .to_string();
                for (element, surface) in path {
                    let flags = self.deliver_surface_event(surface, element, event, &data, 0, None);
                    if flags & crate::plugin_api::surface_classes::STOP_PROPAGATION != 0 {
                        break;
                    }
                }
            }
            Task::RefreshSurface { owner, surface } => {
                self.refresh_surface_providers(&surface, Some(&owner), None);
                crate::plugin_api::surface_classes::redraw();
            }
            #[cfg(any(
                all(any(windows, target_os = "linux"), target_arch = "x86_64"),
                all(target_os = "macos", target_arch = "aarch64")
            ))]
            Task::RenderSurface {
                surface,
                deadline,
                reply,
            } => {
                self.refresh_surface_providers(surface, None, Some(deadline));
                let _ = reply.try_send(());
            }
            Task::Setting(key) => {
                let data = json!(key).to_string();
                for index in self.listeners("after", settings_api::CHANGE_EVENT) {
                    self.call(index, TASK_LIMIT, |_, bridge| {
                        bridge
                            .get::<_, Function>("after")?
                            .call::<_, ()>((settings_api::CHANGE_EVENT, data.as_str()))
                    });
                }
                for index in 0..self.loaded.len() {
                    let plugin = self.loaded[index].plugin;
                    if key == plugin.key() {
                        self.sync(index);
                    } else if let Some(setting) = plugin.settings.iter().find(|setting| setting.key == key) {
                        let name = setting.key.rsplit('.').next().unwrap_or_default();
                        if self.loaded[index].running {
                            self.call(index, TASK_LIMIT, |_, bridge| {
                                bridge.get::<_, Function>("settingChanged")?.call::<_, ()>((name,))
                            });
                        }
                    }
                }
            }
            Task::Reload { name, source } => {
                let native = |name: &str| {
                    plugins::all().iter().any(|plugin| plugin.name == name)
                        && !self.loaded.iter().any(|loaded| loaded.plugin.name == name)
                };
                if native(&name) {
                    return log(&format!("plugins: {name} is the name of a native plugin"));
                }
                if let Some(index) = self.loaded.iter().position(|loaded| loaded.plugin.name == name) {
                    if self.loaded[index].running {
                        self.stop(index);
                    }
                    self.release(&name);
                    self.loaded.remove(index);
                    plugins::unregister(&name);
                }
                if let Some(host) = Image::host() {
                    let patches = source.as_ref().map_or(&[][..], |source| &source.patches[..]);
                    let enabled = source.as_ref().is_some_and(Source::enabled);
                    if let Some(status) = declared::load(&host, &name, patches, enabled) {
                        log(&status);
                    }
                }
                match source {
                    Some(source) => {
                        self.load(source);
                        log(&format!("plugins: reloaded {name}"));
                    }
                    None => log(&format!("plugins: unloaded {name}")),
                }
            }
            Task::Image {
                plugin,
                id,
                result,
                slot,
            } => {
                drop(slot);
                if let Some(index) = self
                    .loaded
                    .iter()
                    .position(|loaded| loaded.running && loaded.plugin.name == plugin)
                {
                    self.call(index, TASK_LIMIT, |ctx, bridge| {
                        let done = bridge.get::<_, Function>("imageDone")?;
                        match result {
                            Err(err) => done.call::<_, ()>((id, err)),
                            Ok(Output::Bytes(bytes)) => done.call((id, (), TypedArray::new(ctx.clone(), bytes)?)),
                            Ok(Output::Frames(frames)) => {
                                let items = rquickjs::Array::new(ctx.clone())?;
                                for (i, frame) in frames.into_iter().enumerate() {
                                    let item = Object::new(ctx.clone())?;
                                    let (ms, divisor) = frame.delay().numer_denom_ms();
                                    item.set("delay", ms / divisor)?;
                                    let image = frame.into_buffer();
                                    item.set("width", image.width())?;
                                    item.set("height", image.height())?;
                                    item.set("data", TypedArray::new(ctx.clone(), image.into_raw())?)?;
                                    items.set(i, item)?;
                                }
                                done.call((id, (), items))
                            }
                        }
                    });
                }
            }
            Task::Settled { plugin, id, json } => {
                let is_file = serde_json::from_str::<Value>(&json)
                    .ok()
                    .is_some_and(|v| v["file"] == true);
                let ready = |loaded: &Loaded| loaded.plugin.name == plugin && (loaded.running || is_file);
                if let Some(index) = self.loaded.iter().position(ready) {
                    self.call(index, TASK_LIMIT, |_, bridge| {
                        bridge.get::<_, Function>("settled")?.call::<_, ()>((id, json.as_str()))
                    });
                }
            }
            Task::CheckSettings {
                plugin,
                check,
                deadline,
                reply,
            } => {
                if Instant::now() > deadline {
                    let _ = reply.try_send(None);
                    return;
                }
                let answer = self
                    .loaded
                    .iter()
                    .position(|loaded| loaded.plugin.name == plugin && loaded.checked)
                    .and_then(|index| {
                        if !self.ensure_live(index) {
                            return None;
                        }
                        self.call(index, TASK_LIMIT, |_, bridge| {
                            let value: JsValue = match &check {
                                Some((key, value)) => bridge
                                    .get::<_, Function>("checkSetting")?
                                    .call((key.as_str(), value.as_str()))?,
                                None => bridge.get::<_, Function>("settingStates")?.call(())?,
                            };
                            Ok(value.as_string().and_then(|s| s.to_string().ok()))
                        })
                        .flatten()
                    });
                let _ = reply.try_send(answer);
            }
            Task::RenderUi {
                plugin,
                key,
                deadline,
                reply,
            } => {
                if Instant::now() > deadline {
                    let _ = reply.try_send(None);
                    return;
                }
                let rendered = self
                    .loaded
                    .iter()
                    .position(|loaded| loaded.plugin.name == plugin)
                    .and_then(|index| {
                        if !self.ensure_live(index) {
                            return None;
                        }
                        self.call(index, TASK_LIMIT, |_, bridge| {
                            let value: JsValue = bridge.get::<_, Function>("renderUi")?.call((key.as_str(),))?;
                            Ok(value.as_string().and_then(|s| s.to_string().ok()))
                        })
                        .flatten()
                    });
                let _ = reply.try_send(rendered);
            }
            Task::UiAction {
                plugin,
                key,
                action,
                value,
                reply,
            } => {
                if let Some(index) = self.loaded.iter().position(|loaded| loaded.plugin.name == plugin)
                    && self.ensure_live(index)
                {
                    self.call(index, TASK_LIMIT, |_, bridge| {
                        bridge.get::<_, Function>("uiAction")?.call::<_, ()>((
                            key.as_str(),
                            action.as_str(),
                            value.as_deref(),
                        ))
                    });
                }
                let _ = reply.try_send(());
            }
            Task::RenderTab {
                plugin,
                deadline,
                reply,
            } => {
                if Instant::now() > deadline {
                    let _ = reply.try_send(None);
                    return;
                }
                let rendered = self
                    .loaded
                    .iter()
                    .position(|loaded| loaded.plugin.name == plugin && loaded.running)
                    .and_then(|index| {
                        self.call(index, TASK_LIMIT, |_, bridge| {
                            let value: JsValue = bridge.get::<_, Function>("renderTab")?.call(())?;
                            Ok(value.as_string().and_then(|s| s.to_string().ok()))
                        })
                        .flatten()
                    });
                let _ = reply.try_send(rendered);
            }
            Task::TabAction {
                plugin,
                action,
                value,
                reply,
            } => {
                if let Some(index) = self
                    .loaded
                    .iter()
                    .position(|loaded| loaded.plugin.name == plugin && loaded.running)
                {
                    self.call(index, TASK_LIMIT, |_, bridge| {
                        bridge
                            .get::<_, Function>("tabAction")?
                            .call::<_, ()>((action.as_str(), value.as_deref()))
                    });
                }
                let _ = reply.try_send(());
            }
            Task::LocalWsEvent { plugin, id, kind, data } => {
                if let Some(index) = self
                    .loaded
                    .iter()
                    .position(|loaded| loaded.plugin.name == plugin && loaded.running)
                {
                    self.call(index, TASK_LIMIT, |_, bridge| {
                        bridge.get::<_, Function>("localWsEvent")?.call::<_, ()>((
                            id as f64,
                            kind.as_str(),
                            data.as_str(),
                        ))
                    });
                }
            }
            Task::AudioEvent { plugin, id, kind, data } => {
                if let Some(index) = self
                    .loaded
                    .iter()
                    .position(|loaded| loaded.plugin.name == plugin && loaded.running)
                {
                    self.call(index, TASK_LIMIT, |_, bridge| {
                        bridge
                            .get::<_, Function>("audioEvent")?
                            .call::<_, ()>((id, kind, data.as_str()))
                    });
                }
            }
            Task::Wake => {}
        }
        self.run_audio();
    }

    // Processors of any plugin see a sound here, after the plugin that asked for it is done running.
    fn run_audio(&mut self) {
        let waiting = self.shared.audio.borrow().len();
        for _ in 0..waiting {
            let Some((owner, id, op)) = self.shared.audio.borrow_mut().pop_front() else {
                break;
            };
            if !self
                .loaded
                .iter()
                .any(|loaded| loaded.running && loaded.plugin.name == owner)
            {
                continue;
            }
            let mut processed = |sound: audio_player::Sound| {
                if self.listeners("before", audio_player::PROCESS).is_empty() {
                    return sound;
                }
                let deadline = Instant::now() + super::before_limit(audio_player::PROCESS);
                let verdict = self.before(audio_player::PROCESS, sound.describe().to_string(), deadline);
                let after = sound.clone().after(Some(verdict));
                if after != sound {
                    super::audio_event(&owner, id, "processed", after.describe());
                }
                after
            };
            let op = match op {
                audio_player::Op::Load(sound) => audio_player::Op::Load(processed(sound)),
                audio_player::Op::Set(sound) => audio_player::Op::Set(processed(sound)),
                op => op,
            };
            audio_player::run(&owner, id, op);
        }
        if !self.shared.audio.borrow().is_empty() {
            super::send_priority(Task::Alive);
        }
    }

    #[cfg(test)]
    pub fn fire_all_timers(&mut self) {
        let pending: Vec<_> = std::mem::take(&mut *self.shared.timers.borrow_mut())
            .into_iter()
            .collect();
        for ((_, id), name) in pending {
            if let Some(index) = self
                .loaded
                .iter()
                .position(|loaded| loaded.plugin.name == name && loaded.running)
            {
                self.call(index, TASK_LIMIT, |_, bridge| {
                    bridge.get::<_, Function>("timer")?.call::<_, ()>((id,))
                });
            }
            self.run_audio();
        }
    }

    #[allow(dead_code)]
    pub fn run(&mut self, tasks: &Receiver<Task>) {
        self.run_inner(None, tasks);
    }

    pub fn run_prioritized(&mut self, high: &Receiver<Task>, tasks: &Receiver<Task>) {
        self.run_inner(Some(high), tasks);
    }

    fn drain_high(&mut self, high: Option<&Receiver<Task>>) -> bool {
        let Some(high) = high else {
            return false;
        };
        let mut drained = false;
        while let Ok(task) = high.try_recv() {
            if matches!(task, Task::Wake) {
                continue;
            }
            self.handle(task);
            super::task_done();
            drained = true;
        }
        drained
    }

    fn run_inner(&mut self, high: Option<&Receiver<Task>>, tasks: &Receiver<Task>) {
        loop {
            self.drain_high(high);

            let now = Instant::now();
            let due: Vec<_> = {
                let mut timers = self.shared.timers.borrow_mut();
                let later = timers.split_off(&(now, u32::MAX));
                std::mem::replace(&mut *timers, later).into_iter().collect()
            };
            for ((_, id), name) in due {
                self.drain_high(high);
                if let Some(index) = self
                    .loaded
                    .iter()
                    .position(|loaded| loaded.plugin.name == name && loaded.running)
                {
                    self.call(index, TASK_LIMIT, |_, bridge| {
                        bridge.get::<_, Function>("timer")?.call::<_, ()>((id,))
                    });
                }
                self.run_audio();
            }

            if self.drain_high(high) {
                continue;
            }

            match tasks.try_recv() {
                Ok(Task::Wake) => {
                    super::clear_wake();
                    continue;
                }
                Ok(task) => {
                    if matches!(task, Task::After { .. }) {
                        super::after_taken();
                    }
                    self.handle(task);
                    super::task_done();
                    continue;
                }
                Err(TryRecvError::Disconnected) => return,
                Err(TryRecvError::Empty) => {}
            }

            if high.is_some() {
                super::clear_wake();
                if self.drain_high(high) {
                    continue;
                }
            }

            let next = self.shared.timers.borrow().keys().next().map(|(at, _)| *at);
            let task = match next {
                Some(at) => tasks.recv_timeout(at.saturating_duration_since(Instant::now())),
                None => tasks.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match task {
                Ok(Task::Wake) => {
                    super::clear_wake();
                }
                Ok(task) => {
                    if matches!(task, Task::After { .. }) {
                        super::after_taken();
                    }
                    self.handle(task);
                    super::task_done();
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}
