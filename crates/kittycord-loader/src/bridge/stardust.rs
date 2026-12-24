use super::{Source, Task};
use crate::api::{
    gateway::{self, Verdict},
    settings_model,
};
use crate::{home, log, plugins};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

#[path = "stardust/host.rs"]
mod host;
#[path = "plugin_settings.rs"]
mod plugin_settings;
#[path = "stardust/ui.rs"]
mod ui;
mod client {
    include!(concat!(env!("STARDUST_DIR"), "/src/worker.rs"));
}
use client::{PendingWorker, Worker};

const PRELUDE: &str = concat!(
    include_str!("stardust/fetch.js"),
    "\n",
    include_str!("stardust/prelude.js"),
    "\n",
    include_str!("stardust/optional.js")
);

#[path = "stardust/trusted.rs"]
mod trusted;

pub(crate) fn fetch_public(request: Value) -> Result<crate::api::rest::Response, String> {
    let executable = home().join(format!("stardust-worker{}", std::env::consts::EXE_SUFFIX));
    trusted::fetch(&executable, request)
}

#[derive(Debug)]
enum Error {
    Closed,
    HeapLimit,
    Timeout,
    Script(String),
    Host(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Host(reason) | Self::Script(reason) => f.write_str(reason),
            Self::Closed => f.write_str("worker disconnected"),
            Self::HeapLimit => f.write_str("worker message too large"),
            Self::Timeout => f.write_str("worker timed out"),
        }
    }
}

const TASK_LIMIT: Duration = Duration::from_secs(2);

struct Loaded {
    source: Source,
    worker: Option<Worker>,
    settings_loaded: bool,
    cleanup: Option<std::thread::JoinHandle<()>>,
}

impl Loaded {
    fn retire(&mut self) {
        let Some(worker) = self.worker.take() else { return };
        let owner = self.source.name.clone();
        match std::thread::Builder::new()
            .name("stardust-cleanup".into())
            .spawn(move || {
                drop(worker);
                host::release(&owner);
            }) {
            Ok(handle) => self.cleanup = Some(handle),
            Err(_) => host::release(&self.source.name),
        }
    }

    fn shutdown(&mut self) {
        if let Some(cleanup) = self.cleanup.take()
            && cleanup.join().is_ok()
        {
            return;
        }
        let Some(worker) = self.worker.take() else { return };
        if let Err(err) = worker.stop(TASK_LIMIT) {
            log(&format!("{}: stop failed: {err}", self.source.name));
        }
        host::release(&self.source.name);
    }
}

pub struct Engine {
    executable: PathBuf,
    loaded: Vec<Loaded>,
    owner: gateway::Owner,
    subscriptions: Vec<u64>,
}

impl Engine {
    pub fn new() -> Result<Self, String> {
        let executable = home().join(format!("stardust-worker{}", std::env::consts::EXE_SUFFIX));
        if !executable.is_file() {
            return Err(format!("missing {}", executable.display()));
        }
        Ok(Self {
            executable,
            loaded: Vec::new(),
            owner: gateway::Owner::new(),
            subscriptions: Vec::new(),
        })
    }

    pub fn active_count(&self) -> usize {
        self.loaded.iter().filter(|p| p.worker.is_some()).count()
    }

    pub fn load_all(&mut self, sources: Vec<Source>, mut before: impl FnMut(&Source)) {
        let count = sources.iter().filter(|source| source.enabled()).count();
        let executable = self.executable.clone();
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::sync_channel(0);
            let lanes = count.min(4);
            for lane in 0..lanes {
                let tx = tx.clone();
                let path = &executable;
                let _ = std::thread::Builder::new()
                    .name("stardust-launch".into())
                    .spawn_scoped(scope, move || {
                        for _ in (lane..count).step_by(lanes) {
                            if tx.send(PendingWorker::spawn(path)).is_err() {
                                break;
                            }
                        }
                    });
            }
            drop(tx);
            let mut pending = rx.into_iter();
            for source in sources {
                before(&source);
                self.load_with_pending(source, &mut pending);
            }
        });
    }

    pub fn load(&mut self, source: Source) {
        self.load_with_pending(source, &mut std::iter::empty());
    }

    fn load_with_pending(&mut self, source: Source, pending: &mut impl Iterator<Item = Result<PendingWorker, Error>>) {
        let plugin = Box::leak(Box::new(plugins::Plugin {
            name: source.name.clone().leak(),
            description: source.manifest["description"].as_str().unwrap_or("").to_string().leak(),
            authors: source.authors,
            tags: source.tags,
            required: source.required,
            vencord: source.vencord,
            modified: source.modified,
            enabled_by_default: source.enabled,
            userplugin: source.userplugin,
            ..plugins::Plugin::DEFAULT
        }));
        plugins::register(plugin);
        self.loaded.push(Loaded {
            source,
            worker: None,
            settings_loaded: false,
            cleanup: None,
        });
        self.sync(self.loaded.len() - 1, pending);
    }

    fn sync(&mut self, index: usize, pending: &mut impl Iterator<Item = Result<PendingWorker, Error>>) {
        let loaded = &mut self.loaded[index];
        loaded.shutdown();
        let source = &loaded.source;
        if !source.enabled() {
            return;
        }
        let prefix = format!("plugins.{}.", source.name);
        let owner = source.name.clone();
        let (settings, grants) = settings_model::with_read(|all| {
            let settings = Value::Object(
                all.range(prefix.clone()..)
                    .take_while(|(key, _)| key.starts_with(&prefix))
                    .filter_map(|(k, v)| {
                        let key = k.strip_prefix(&prefix)?;
                        (key != "enabled").then(|| (key.to_owned(), v.clone()))
                    })
                    .collect(),
            );
            let grants: Vec<_> = host::METHODS
                .iter()
                .copied()
                .filter(|method| {
                    let builtin = !source.userplugin
                        && matches!(
                            *method,
                            "host.pluginName"
                                | "equicord.PluginManager.isPluginEnabled"
                                | "host.log"
                                | "host.styleOp"
                                | "host.extension"
                                | "equicord.audio.soundpacks"
                                | "host.readStorage"
                                | "host.writeStorage"
                                | "host.readDataStore"
                                | "host.writeDataStore"
                        );
                    all.get(&format!("stardust.grants.{owner}.{method}"))
                        .and_then(Value::as_bool)
                        .unwrap_or(builtin)
                })
                .collect();
            (settings, grants)
        });
        let prelude = if grants.iter().any(|grant| {
            matches!(
                *grant,
                "host.webSocket" | "host.surface" | "host.audio" | "host.image" | "host.fetch"
            )
        }) {
            PRELUDE
        } else {
            concat!(
                "globalThis.fetch = async function () { throw \"fetch is not granted\"; };\n",
                include_str!("stardust/prelude.js")
            )
        };
        let process = pending.next().unwrap_or_else(|| PendingWorker::spawn(&self.executable));
        match process.and_then(|mut worker| {
            if !loaded.settings_loaded || cfg!(windows) && grants.contains(&"host.extension") {
                worker.initial_before = Some((
                    "equicord:settings-bridge".into(),
                    serde_json::json!({"op": if loaded.settings_loaded { "restart" } else { "definitions" }}),
                ));
            }
            let name = owner.clone();
            let mut expected = settings.as_object().unwrap().clone();
            worker.on_settings = Some(Box::new(move |changes, removed| {
                settings_model::save_worker_settings(&name, &mut expected, changes, removed);
            }));
            worker.start_with_host(
                &source.code,
                &settings,
                TASK_LIMIT,
                prelude,
                &grants,
                move |method, args| host::call(&owner, method, args),
            )
        }) {
            Ok(mut worker) => {
                if !loaded.settings_loaded {
                    if let Some(defs) = worker.startup_result.take()
                        && defs.as_array().is_some_and(|a| !a.is_empty() && a.len() <= 512)
                        && defs.to_string().len() <= 256 << 10
                        && let Some(plugin) = plugins::all().into_iter().find(|p| p.name == source.name)
                    {
                        plugins::register(Box::leak(Box::new(plugins::Plugin {
                            settings: plugin_settings::settings(&source.name, &defs),
                            ..*plugin
                        })));
                    }
                    loaded.settings_loaded = true;
                }
                loaded.worker = Some(worker);
                #[cfg(windows)]
                self.toolbox(index, None);
            }
            Err(e) => {
                host::release(&source.name);
                log(&format!("{}: Stardust could not start the plugin: {e}", source.name))
            }
        }
    }

    fn subscribe(&mut self) {
        for id in self.subscriptions.drain(..) {
            gateway::remove(id)
        }
        let mut hooks = BTreeSet::new();
        for worker in self.loaded.iter().filter_map(|p| p.worker.as_ref()) {
            for event in &worker.before_events {
                if matches!(event.as_str(), "equicord:settings-bridge" | "equicord:toolbox") {
                    continue;
                }
                hooks.insert((true, event));
            }
            for event in &worker.after_events {
                hooks.insert((false, event));
            }
        }
        for (before, event) in hooks {
            let id = if before {
                gateway::before(self.owner, event, super::ask)
            } else {
                gateway::after(self.owner, event, |event, data| {
                    super::send_after(event, data);
                })
            };
            self.subscriptions.push(id);
        }
    }

    fn dispatch(&mut self, event: &str, data: &str, deadline: Option<Instant>) -> Verdict {
        if matches!(event, "equicord:settings-bridge" | "equicord:toolbox") {
            return Verdict::Pass;
        }
        let Ok(payload) = serde_json::from_str::<Value>(data) else {
            return Verdict::Pass;
        };
        let mut frame = client::EventFrame::new(event, std::borrow::Cow::Owned(payload), deadline.is_some());
        let wildcard = if event.starts_with("equicord:out:") {
            Some("equicord:out:*")
        } else if event.starts_with("equicord:") {
            None
        } else {
            Some("*")
        };
        let mut changed = false;
        let mut dropped = false;
        let mut refresh = false;
        for loaded in &mut self.loaded {
            let Some(worker) = loaded.worker.as_mut() else { continue };
            let events = if deadline.is_some() {
                &worker.before_events
            } else {
                &worker.after_events
            };
            if !events.iter().any(|k| k == event || Some(k.as_str()) == wildcard) {
                continue;
            }
            let timeout = if let Some(end) = deadline {
                let left = end.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                left
            } else {
                TASK_LIMIT
            };
            let result = worker.dispatch(&mut frame, timeout);
            refresh |= worker.subscriptions_changed;
            match result {
                Ok(None) => {}
                Ok(Some(Value::Bool(false))) => {
                    dropped = true;
                    break;
                }
                Ok(Some(v)) => {
                    frame.replace(v);
                    changed = true;
                }
                Err(e) => {
                    log(&format!("{}: Stardust stopped the plugin: {e}", loaded.source.name));
                    loaded.retire();
                    refresh = true;
                }
            }
        }
        if refresh {
            self.subscribe()
        }
        if dropped {
            Verdict::Drop
        } else if changed {
            Verdict::Replace(frame.into_data().to_string())
        } else {
            Verdict::Pass
        }
    }

    fn deliver(&mut self, owner: &str, event: &str, data: Value, deadline: Option<Instant>) -> Option<Value> {
        let loaded = self.loaded.iter_mut().find(|p| p.source.name == owner)?;
        let worker = loaded.worker.as_mut()?;
        let result = if let Some(end) = deadline {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            worker.before(event, &data, left)
        } else {
            worker.after(event, &data, TASK_LIMIT).map(|_| None)
        };
        match result {
            Ok(value) => {
                if worker.subscriptions_changed {
                    self.subscribe();
                }
                value
            }
            Err(err) => {
                log(&format!("{owner}: {event} failed: {err}"));
                loaded.retire();
                self.subscribe();
                None
            }
        }
    }

    fn handle(&mut self, task: Task) {
        match task {
            #[cfg(windows)]
            Task::ToolboxRefresh => {
                for index in 0..self.loaded.len() {
                    self.toolbox(index, None);
                }
            }
            #[cfg(windows)]
            Task::ToolboxClick { owner, label } => {
                if super::toolbox_labels(owner).contains(&label)
                    && let Some(index) = self.loaded.iter().position(|p| p.source.name == owner.name)
                {
                    self.toolbox(index, Some(label));
                }
            }
            Task::RefreshSurface { owner, surface } => {
                for other in crate::plugin_api::surface_classes::owners(&surface) {
                    if other != owner {
                        self.deliver(
                            &other,
                            "equicord:surface-refresh",
                            serde_json::json!({"surface":surface}),
                            Some(Instant::now() + TASK_LIMIT),
                        );
                    }
                }
                crate::plugin_api::surface_classes::redraw();
            }
            Task::Before {
                event,
                data,
                deadline,
                reply,
            } => {
                let _ = reply.send(self.dispatch(&event, &data, Some(deadline)));
            }
            Task::After { event, data } => {
                super::after_taken();
                self.dispatch(&event, &data, None);
            }
            Task::LocalWsEvent { plugin, id, kind, data } => {
                if let Ok(payload) = serde_json::from_str::<Value>(&data) {
                    self.deliver(
                        &plugin,
                        "equicord:local-ws",
                        serde_json::json!({"id":id,"kind":kind,"payload":payload}),
                        None,
                    );
                }
            }
            Task::AudioEvent { plugin, id, kind, data } => {
                if let Ok(data) = serde_json::from_str::<Value>(&data) {
                    self.deliver(
                        &plugin,
                        "equicord:audio-event",
                        serde_json::json!({"id":id,"kind":kind,"data":data}),
                        None,
                    );
                }
            }
            Task::Setting(key) => {
                if matches!(
                    key.as_str(),
                    "themeLinks" | "themeNames" | "enabledThemes" | "enabledThemeLinks"
                ) {
                    self.dispatch("equicord:setting", &serde_json::json!(key).to_string(), None);
                }
                if let Some((name, _)) = key
                    .strip_prefix("plugins.")
                    .or_else(|| key.strip_prefix("stardust.grants."))
                    .and_then(|k| k.split_once('.'))
                    .or_else(|| key.strip_prefix("stardust.wsPorts.").map(|name| (name, "")))
                    && let Some(i) = self.loaded.iter().position(|p| p.source.name == name)
                {
                    self.sync(i, &mut std::iter::empty());
                    self.subscribe();
                    if let Some((_, setting)) = key.strip_prefix("plugins.").and_then(|k| k.split_once('.')) {
                        self.deliver(
                            name,
                            "equicord:settings-bridge",
                            serde_json::json!({"op":"changed","key":setting}),
                            Some(Instant::now() + TASK_LIMIT),
                        );
                    }
                }
            }
            Task::Reload { name, source } => {
                if let Some(i) = self.loaded.iter().position(|p| p.source.name == name) {
                    self.loaded.remove(i).shutdown();
                    plugins::unregister(&name);
                }
                if let Some(source) = source {
                    self.load(source)
                }
                self.subscribe();
            }
            Task::CheckSettings {
                plugin,
                check,
                deadline,
                reply,
            } => {
                let data = match check {
                    Some((key, value)) => serde_json::json!({"op":"check","key":key,"value":value}),
                    None => serde_json::json!({"op":"states"}),
                };
                let answer = self
                    .deliver(&plugin, "equicord:settings-bridge", data, Some(deadline))
                    .and_then(|v| v.as_str().map(str::to_owned));
                let _ = reply.try_send(answer);
            }
            Task::RenderUi {
                plugin,
                key,
                deadline,
                reply,
            } => {
                let data = serde_json::json!({"op":"render","key":key});
                let answer = self
                    .deliver(&plugin, "equicord:settings-bridge", data, Some(deadline))
                    .and_then(|v| v.as_str().map(str::to_owned));
                let _ = reply.try_send(answer);
            }
            Task::UiAction {
                plugin,
                key,
                action,
                value,
                reply,
            } => {
                let data = serde_json::json!({"op":"action","key":key,"action":action,"value":value});
                self.deliver(
                    &plugin,
                    "equicord:settings-bridge",
                    data,
                    Some(Instant::now() + TASK_LIMIT),
                );
                let _ = reply.send(());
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
                for owner in crate::plugin_api::surface_classes::owners(surface) {
                    self.deliver(
                        &owner,
                        "equicord:surface-refresh",
                        serde_json::json!({"surface":surface}),
                        Some(deadline),
                    );
                }
                let _ = reply.send(());
            }
            #[cfg(any(
                all(any(windows, target_os = "linux"), target_arch = "x86_64"),
                all(target_os = "macos", target_arch = "aarch64")
            ))]
            Task::SurfaceFrame { window, elements } => {
                let owners = crate::plugin_api::surface_classes::ref_owners();
                if !owners.is_empty()
                    && let Ok(frame) = serde_json::from_str::<Vec<Value>>(&elements)
                {
                    let data = serde_json::json!({"window":window.to_string(), "elements":frame});
                    for owner in owners {
                        self.deliver(&owner, "equicord:surface-frame", data.clone(), None);
                    }
                }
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
                let data = serde_json::json!({"focusVisible":target.focus_visible,"target":ui::surface::focus(target),"relatedTarget":related.map(ui::surface::focus)});
                for (element, surface) in path {
                    let flags = self.surface_event(surface, element, event, data.clone(), 0, None);
                    if flags & crate::plugin_api::surface_classes::STOP_PROPAGATION != 0 {
                        break;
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
                let data = serde_json::json!({
                    "target":targets.target.map(ui::surface::target),"relatedTarget":targets.related.map(ui::surface::target),
                    "clientX":input.position[0],"clientY":input.position[1],"button":input.button,
                    "buttons":input.buttons,"detail":input.detail,"ctrlKey":input.modifiers & 1 != 0,
                    "altKey":input.modifiers & 2 != 0,"shiftKey":input.modifiers & 4 != 0,"metaKey":input.modifiers & 8 != 0
                });
                let flags = self.surface_event(surface, element, event, data, flags, Some(deadline));
                let _ = reply.send(flags);
            }
            Task::Wake => super::clear_wake(),
            Task::Alive => {}
        }
        super::task_done();
    }

    pub fn run_prioritized(&mut self, high: &Receiver<Task>, normal: &Receiver<Task>) {
        self.subscribe();
        loop {
            while let Ok(task) = high.try_recv() {
                self.handle(task)
            }
            let Ok(task) = normal.recv() else { break };
            self.handle(task);
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        trusted::shutdown();
        for id in self.subscriptions.drain(..) {
            gateway::remove(id)
        }
        for loaded in &mut self.loaded {
            loaded.shutdown();
        }
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires a built worker and scratch profile"]
fn startup_preserves_order_across_failed_and_disabled_plugins() {
    assert!(home().starts_with(PathBuf::from(env!("STARDUST_DIR")).join("target")));
    let mut engine = Engine {
        executable: std::env::var_os("STARDUST_TEST_WORKER")
            .expect("set STARDUST_TEST_WORKER")
            .into(),
        loaded: Vec::new(),
        owner: gateway::Owner::new(),
        subscriptions: Vec::new(),
    };
    let sources = (0..8).map(|i| {
        let mut source = super::parse(&format!("// @name Startup{i}\n// @enabled true\ndefinePlugin({{ gatewayBefore: {{ STARTUP(data) {{ data.order += '{i}'; return data; }} }} }});"), false).unwrap();
        if i == 1 {
            source.enabled = false;
        }
        if i == 2 {
            source.code = "throw 'unavailable'".into();
        }
        source
    }).collect();
    let mut order = Vec::new();
    engine.load_all(sources, |source| order.push(source.name.clone()));
    assert_eq!(order, (0..8).map(|i| format!("Startup{i}")).collect::<Vec<_>>());
    assert_eq!(engine.active_count(), 6);
    let Verdict::Replace(data) = engine.dispatch("STARTUP", r#"{"order":""}"#, Some(Instant::now() + TASK_LIMIT))
    else {
        panic!("startup handlers did not run");
    };
    assert_eq!(data, r#"{"order":"034567"}"#);
}

#[cfg(test)]
#[test]
fn workers_handle_bundled_events_and_unsubscribe() {
    use serde_json::json;
    let exe = std::env::var_os("STARDUST_TEST_WORKER").expect("set STARDUST_TEST_WORKER to the built worker");
    let mut engine = Engine {
        executable: exe.into(),
        loaded: Vec::new(),
        owner: gateway::Owner::new(),
        subscriptions: Vec::new(),
    };
    for name in ["AlwaysAnimate", "Experiments"] {
        let mut source = super::builtin(name).unwrap();
        source.enabled = true;
        engine.load(source);
    }
    assert_eq!(engine.active_count(), 2);
    engine.subscribe();
    assert!(gateway::has_before("USER_SETTINGS_UPDATE"));
    let data = json!({"user":{"flags":16},"user_settings":{"animate_emoji":false,"animate_stickers":2}});
    let Verdict::Replace(result) = engine.dispatch("READY", &data.to_string(), Some(Instant::now() + TASK_LIMIT))
    else {
        panic!("expected a changed READY packet")
    };
    let result: Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["user"]["flags"], 17);
    assert_eq!(result["user_settings"]["animate_emoji"], true);
    assert_eq!(result["user_settings"]["animate_stickers"], 0);
    assert!(matches!(
        engine.dispatch("OTHER", "{}", Some(Instant::now() + TASK_LIMIT)),
        Verdict::Pass
    ));
    for name in ["AlwaysAnimate", "Experiments"] {
        engine.handle(Task::Reload {
            name: name.into(),
            source: None,
        });
    }
    assert_eq!(engine.active_count(), 0);
    assert!(!gateway::has_before("USER_SETTINGS_UPDATE"));
    let mut storage = super::builtin("AlwaysAnimate").unwrap();
    storage.name = "StardustStorageTest".to_owned();
    storage.enabled = true;
    storage.code = std::borrow::Cow::Borrowed(
        r#"
        const db=equicord.dataStore.createStore("test","counter");
        definePlugin({
            async start(){
                await db.set("value",42);
                equicord.storage.set("value",7);
            },
            gatewayBefore:{async READ(){return [await db.get("value"),equicord.storage.get("value")]}}
        });
    "#,
    );
    engine.load(storage);
    assert_eq!(engine.active_count(), 1);
    let Verdict::Replace(result) = engine.dispatch("READ", "{}", Some(Instant::now() + TASK_LIMIT)) else {
        panic!("missing storage response")
    };
    assert_eq!(result, "[42,7]");
    assert_eq!(host::call("AnotherPlugin", "host.readDataStore", &[]).unwrap(), "{}");
    assert!(host::call("StardustStorageTest", "host.writeStorage", &[json!("[]")]).is_err());
    engine.handle(Task::Reload {
        name: "StardustStorageTest".into(),
        source: None,
    });
    use crate::plugin_api::extensions;
    let mut ui = super::builtin("AlwaysAnimate").unwrap();
    ui.name = "StardustUiTest".into();
    ui.enabled = true;
    ui.code = std::borrow::Cow::Borrowed(
        r#"
        let clicked = 0;
        definePlugin({
            start() {
                equicord.ui.chatBox.add("button", { label: "Click", onClick() { clicked++; } });
                equicord.ui.chatBox.openMenu("button", [{ id: "option", action() { clicked += 4; } }]);
                equicord.ui.profileSections.addProfileSection("bio", async ({userId}) => {
                    if (userId === "456") clicked += 8;
                    return "profile";
                });
                equicord.ui.messageAccessories.addMessageAccessory("note", ({message}) => {
                    if (message.content === "sample") clicked += 16;
                    return "accessory";
                });
                equicord.ui.contextMenus.add("message", { id: "menu", render(data) {
                    return { label: data.messageId, children: [{ id: "child", onClick() { clicked += 2; } }] };
                } });
            },
            gatewayBefore: { READ() { return { clicked }; } }
        });
    "#,
    );
    engine.load(ui);
    assert_eq!(engine.active_count(), 1);
    assert!(
        extensions::all_entries()
            .iter()
            .any(|entry| entry.owner == "StardustUiTest" && entry.meta["label"] == "Click")
    );
    for owner in ["OtherPlugin", "StardustUiTest"] {
        let click = json!({"slot":"chat_button","id":"button","owner":owner});
        engine.dispatch("equicord:extension-click", &click.to_string(), None);
    }
    let owner = "StardustUiTest";
    let selection = json!({"slot":"chat_button","id":"button","owner":owner,"item":"option"});
    engine.dispatch("equicord:extension-menu", &selection.to_string(), None);
    let profile = json!({"userId":"456","isSideBar":false,"request":"1","factories":[[owner,format!("{}:{owner}:bio",owner.len()),false]]});
    engine.dispatch("equicord:render-profile-sections", &profile.to_string(), None);
    let accessory = json!({"channelId":"123","messageId":"456","renderedContent":"sample","request":"1","factories":[[owner,format!("{}:{owner}:note",owner.len())]]});
    engine.dispatch("equicord:render-message-accessories", &accessory.to_string(), None);
    let open =
        json!({"answers": {}, "messageId":"123", "rows":[{"target":"message","owner":"StardustUiTest","id":"menu"}]});
    let Verdict::Replace(result) = engine.dispatch(
        "equicord:context-menu-open",
        &open.to_string(),
        Some(Instant::now() + TASK_LIMIT),
    ) else {
        panic!("missing menu answer")
    };
    let answer: Value = serde_json::from_str(&result).unwrap();
    assert_eq!(answer["answers"]["StardustUiTest"]["menu"]["label"], "123");
    let click = json!({"target":"message","owner":"StardustUiTest","id":"child"});
    engine.dispatch("equicord:context-menu-click", &click.to_string(), None);
    let Verdict::Replace(result) = engine.dispatch("READ", "{}", Some(Instant::now() + TASK_LIMIT)) else {
        panic!("missing click result")
    };
    assert_eq!(result, r#"{"clicked":31}"#);
    engine.handle(Task::Reload {
        name: "StardustUiTest".into(),
        source: None,
    });
    assert!(!extensions::all_entries().iter().any(|e| e.owner == "StardustUiTest"));
}

#[cfg(test)]
#[test]
#[ignore = "requires a built worker and scratch profile"]
fn bundled_worker_lifecycles() {
    use serde_json::json;
    let exe = PathBuf::from(std::env::var_os("STARDUST_TEST_WORKER").expect("set STARDUST_TEST_WORKER"));
    let root = PathBuf::from(std::env::var_os("EQUICORD_HOME").expect("set EQUICORD_HOME"));
    assert!(root.starts_with(PathBuf::from(env!("STARDUST_DIR")).join("target")));
    let mut failures = Vec::new();
    for &(label, code) in super::BUILTIN {
        let source = super::parse_static(code).unwrap();
        let owner = source.name.clone();
        let mut pending = PendingWorker::spawn(&exe).unwrap();
        pending.on_settings = Some(Box::new(|_, _| {}));
        pending.initial_before = Some(("equicord:settings-bridge".into(), json!({"op":"definitions"})));
        let result = pending
            .start_with_host(
                &source.code,
                &json!({}),
                TASK_LIMIT,
                PRELUDE,
                host::METHODS,
                move |method, args| match method {
                    "equicord.stores.me" => Ok(json!({"id":"12345678912345678","username":"offline"})),
                    "equicord.notifications.show" => {
                        assert!(args[0]["title"].is_string() || args[0]["body"].is_string());
                        Ok(json!(1))
                    }
                    _ => host::call(&owner, method, args),
                },
            )
            .and_then(|worker| worker.stop(TASK_LIMIT));
        host::release(&source.name);
        if let Err(error) = result {
            failures.push(format!("{label}: {error}"));
        }
    }
    assert!(!super::BUILTIN.is_empty());
    eprintln!("{} bundled workers, {} failures", super::BUILTIN.len(), failures.len());
    assert!(failures.is_empty(), "{failures:#?}");
}

#[cfg(test)]
#[test]
#[ignore = "requires a built worker and scratch profile"]
fn plugin_writes_survive_restarts_and_respect_newer_edits() {
    let mut engine = Engine {
        executable: std::env::var_os("STARDUST_TEST_WORKER").unwrap().into(),
        loaded: Vec::new(),
        owner: gateway::Owner::new(),
        subscriptions: Vec::new(),
    };
    let mut source = super::builtin("AlwaysAnimate").unwrap();
    source.name = "StardustWriteback".into();
    source.enabled = true;
    source.code = std::borrow::Cow::Borrowed(
        r#"
        const settings = equicord.definePluginSettings({
            count: {type: "number", default: 1, onChange(value) {
                settings.store.count = value + 1;
                settings.store.changed = (settings.store.changed ?? 0) + 1;
            }},
            unused: {type: "boolean", default: false}
        });
        settings.store.migrated = 12;
        definePlugin({settings,
            start() { settings.store.started = (settings.store.started ?? 0) + 1; },
            gateway: {WRITE() {
                settings.store.count = 4;
                settings.store.enabled = false;
                settings.store["other.enabled"] = true;
                settings.store.saved = {n: 9};
            }},
            stop() { settings.store.count = 99; settings.store.stopped = true; }
        });
    "#,
    );
    let plugin = source.name.clone();
    let key = format!("plugins.{plugin}.count");
    let read = |name: &str| settings_model::value(&format!("plugins.{plugin}.{name}"));
    engine.load(source);
    assert_eq!(read("started"), Some(1.into()));
    assert_eq!(read("unused"), None);
    assert_eq!(read("migrated"), Some(12.into()));
    engine.dispatch("WRITE", "{}", None);
    assert_eq!(read("count"), Some(4.into()));
    assert_eq!(read("saved"), Some(serde_json::json!({"n":9})));
    assert_eq!(read("enabled"), None);
    assert_eq!(read("other.enabled"), None);
    settings_model::put(&key, 7.into());
    engine.handle(Task::Setting(key));
    assert_eq!(read("count"), Some(8.into()));
    assert_eq!(read("changed"), Some(1.into()));
    assert_eq!(read("started"), Some(2.into()));
    assert_eq!(read("stopped"), Some(true.into()));
    assert_eq!(engine.active_count(), 1);
    engine.handle(Task::Reload {
        name: plugin.clone(),
        source: None,
    });
    assert_eq!(read("count"), Some(99.into()));
}

#[cfg(test)]
#[test]
fn settings_round_trip_through_worker() {
    use std::sync::mpsc::sync_channel;
    let mut engine = Engine {
        executable: std::env::var_os("STARDUST_TEST_WORKER").unwrap().into(),
        loaded: Vec::new(),
        owner: gateway::Owner::new(),
        subscriptions: Vec::new(),
    };
    let mut source = super::builtin("AlwaysAnimate").unwrap();
    source.name = "StardustSettingsTest".into();
    source.enabled = true;
    source.code = std::borrow::Cow::Borrowed(
        r#"
        let label = "one";
        const settings = equicord.definePluginSettings({
            count:{ type:"number", default:1, min:0, disabled:()=>false, onChange(value){label="count "+value} },
            lockedCount:{ type:"number", default:1, disabled(){return this.store.count===1} },
            hiddenCount:{ type:"number", default:1, hidden(){return this.store.count===1} },
            largerCount:{ type:"number", default:2, isValid(value){return value>this.store.count||"Too small"} },
            panel:{ type:"component", render(){return {type:"text",text:label}}, onAction(action,value){label=value} }
        });
        definePlugin({settings});
    "#,
    );
    let plugin = source.name.clone();
    engine.load(source);
    let settings = plugins::all().iter().find(|p| p.name == plugin).unwrap().settings;
    assert_eq!(settings.len(), 5);
    assert_eq!(settings[1].label, "Locked Count");
    let deadline = Instant::now() + TASK_LIMIT;
    let mut ask = |check: Option<(&str, &str)>| {
        let (reply, rx) = sync_channel(1);
        engine.handle(Task::CheckSettings {
            plugin: plugin.clone(),
            check: check.map(|(key, value)| (key.into(), value.into())),
            deadline,
            reply,
        });
        rx.recv().unwrap()
    };
    let states: Value = serde_json::from_str(&ask(None).expect("setting states")).unwrap();
    assert_eq!(states["count"]["disabled"], false);
    assert_eq!(states["lockedCount"]["disabled"], true);
    assert_eq!(states["hiddenCount"]["hidden"], true);
    assert_eq!(ask(Some(("lockedCount", "3"))).as_deref(), Some(""));
    assert_eq!(ask(Some(("largerCount", "1"))).as_deref(), Some("Too small"));
    assert_eq!(ask(Some(("largerCount", "3"))), None);
    let (reply, rx) = sync_channel(1);
    engine.handle(Task::CheckSettings {
        plugin: plugin.clone(),
        check: Some(("count".into(), "-1".into())),
        deadline,
        reply,
    });
    assert_eq!(rx.recv().unwrap().as_deref(), Some("Value outside allowed range"));
    let (reply, rx) = sync_channel(1);
    engine.handle(Task::UiAction {
        plugin: plugin.clone(),
        key: "panel".into(),
        action: "change".into(),
        value: Some("two".into()),
        reply,
    });
    rx.recv().unwrap();
    let (reply, rx) = sync_channel(1);
    engine.handle(Task::RenderUi {
        plugin: plugin.clone(),
        key: "panel".into(),
        deadline,
        reply,
    });
    let tree: Value = serde_json::from_str(&rx.recv().unwrap().unwrap()).unwrap();
    assert_eq!(tree["text"], "two");
    let key = format!("plugins.{plugin}.count");
    settings_model::put(&key, 7.into());
    engine.handle(Task::Setting(key));
    let (reply, rx) = sync_channel(1);
    engine.handle(Task::RenderUi {
        plugin: plugin.clone(),
        key: "panel".into(),
        deadline: Instant::now() + TASK_LIMIT,
        reply,
    });
    let tree: Value = serde_json::from_str(&rx.recv().unwrap().unwrap()).unwrap();
    assert_eq!(tree["text"], "count 7");
    engine.handle(Task::Reload {
        name: plugin,
        source: None,
    });
}

#[cfg(test)]
#[test]
#[ignore = "requires a built worker and scratch profile"]
fn stardust_fetch_and_oauth() {
    use serde_json::json;
    use tiny_http::{Header, Response, Server};
    let exe = PathBuf::from(std::env::var_os("STARDUST_TEST_WORKER").unwrap());
    let home = PathBuf::from(std::env::var_os("EQUICORD_HOME").unwrap());
    assert!(home.starts_with(PathBuf::from(env!("STARDUST_DIR")).join("target")));
    let server = Server::http("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", server.server_addr());
    let fixture = std::thread::spawn(move || {
        for path in ["/v1/oauth/settings", "/binary", "/status", "/redirect"] {
            let mut req = server.recv_timeout(Duration::from_secs(8)).unwrap().unwrap();
            assert_eq!(req.url(), path);
            assert!(
                !req.headers()
                    .iter()
                    .any(|h| h.field.equiv("authorization") || h.field.equiv("cookie"))
            );
            let response = match path {
                "/v1/oauth/settings" => Response::from_data(
                    br#"{"clientId":"fixture","redirectUri":"https://example.test/callback"}"#.to_vec(),
                ),
                "/binary" => {
                    assert_eq!(req.method().as_str(), "POST");
                    let mut bytes = Vec::new();
                    req.as_reader().read_to_end(&mut bytes).unwrap();
                    assert_eq!(bytes, [0, 255, 3]);
                    Response::from_data(bytes).with_header(Header::from_bytes("X-Test", "yes").unwrap())
                }
                "/status" => Response::from_data(br#"{"message":"no"}"#.to_vec()).with_status_code(404),
                _ => Response::from_data(Vec::new())
                    .with_status_code(302)
                    .with_header(Header::from_bytes("Location", "/unexpected").unwrap()),
            };
            req.respond(response).unwrap();
        }
    });
    let config = trusted::fetch(
        &exe,
        json!({"path":format!("{origin}/v1/oauth/settings"),"method":"GET"}),
    )
    .unwrap();
    trusted::shutdown();
    assert_eq!(config.status, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&config.text).unwrap()["clientId"],
        "fixture"
    );
    let key = "stardust.fetchOrigins.FetchTest";
    settings_model::write_quiet(key, Some(json!([origin])));
    let mut worker = Worker::start_with_host(&exe,r#"
        definePlugin({gatewayBefore:{async RUN(url) {
            const binary = await fetch(url+"/binary", {method:"post",body:new Uint8Array([0,255,3])});
            const bytes = new Uint8Array(await binary.arrayBuffer());
            const missing = await fetch(url+"/status");
            const data = await missing.json();
            const redirect = await fetch(url+"/redirect");
            return [binary.headers.get("X-Test"),bytes[1],binary.bodyUsed,missing.ok,missing.status,data.message,redirect.status];
        }}})
    "#,&json!({}),TASK_LIMIT,PRELUDE,&["host.fetch"],|method,args|host::call("FetchTest",method,args)).unwrap();
    let result = worker.before("RUN", &json!(origin), TASK_LIMIT);
    settings_model::write_quiet(key, None);
    assert_eq!(result.unwrap(), Some(json!(["yes", 255, true, false, 404, "no", 302])));
    fixture.join().unwrap();
    let request = json!({"path":origin,"method":"GET","headers":{},"body":null});
    assert_eq!(
        host::call("FetchTest", "host.fetch", &[request]).unwrap()["error"],
        "fetch origin is not granted"
    );
}

#[cfg(test)]
#[test]
#[ignore = "requires a built worker and scratch profile"]
fn local_websocket_round_trip() {
    use serde_json::json;
    use std::io::{Read, Write};
    let root = PathBuf::from(std::env::var_os("EQUICORD_HOME").unwrap());
    assert!(root.starts_with(PathBuf::from(env!("STARDUST_DIR")).join("target")));
    let owner = "StardustSocketTest";
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let url = format!("ws://127.0.0.1:{port}/test");
    assert_eq!(
        host::call(owner, "host.webSocket", &[json!("open"), json!(url)]).unwrap()["error"],
        "WebSocket port is not granted"
    );
    let key = format!("stardust.wsPorts.{owner}");
    let (tx, rx) = std::sync::mpsc::channel();
    assert!(super::TASKS.lock().unwrap().replace(tx).is_none());
    let mut worker = Worker::start_with_host(
        &PathBuf::from(std::env::var_os("STARDUST_TEST_WORKER").unwrap()),
        r#"
        let ws, result;
        definePlugin({
            denied(url) {
                try { equicord.localSocket.connectWs(url); } catch (error) { return error; }
            },
            connect(url) {
                ws = new WebSocket(url);
                ws.onopen = () => ws.send("hi");
                ws.addEventListener("message", event => { result = event.data; });
                return ws.id;
            },
            read() { return [ws.readyState, result]; },
            stop() { ws.close(); }
        });
        "#,
        &json!({}),
        TASK_LIMIT,
        PRELUDE,
        &["host.webSocket"],
        move |method, args| host::call(owner, method, args),
    )
    .unwrap();
    assert_eq!(
        worker.call("denied", &[json!(url)], TASK_LIMIT).unwrap(),
        "WebSocket port is not granted"
    );
    settings_model::write_quiet(&key, Some(json!([port])));
    let id = worker.call("connect", &[json!(url)], TASK_LIMIT).unwrap();
    let fixture = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut headers = Vec::new();
        while !headers.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            socket.read_exact(&mut byte).unwrap();
            headers.push(byte[0]);
            assert!(headers.len() < 8192);
        }
        socket
            .write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n")
            .unwrap();
        let mut frame = [0; 8];
        socket.read_exact(&mut frame).unwrap();
        assert_eq!([frame[0], frame[1]], [0x81, 0x82]);
        assert_eq!([frame[6] ^ frame[2], frame[7] ^ frame[3]], *b"hi");
        socket.write_all(b"\x81\x02ok").unwrap();
        let mut close = [0; 6];
        socket.read_exact(&mut close).unwrap();
        assert_eq!(close[0], 0x88);
    });
    for expected in ["open", "message"] {
        let Task::LocalWsEvent {
            plugin,
            id: actual,
            kind,
            data,
        } = rx.recv_timeout(TASK_LIMIT).unwrap()
        else {
            panic!("missing WebSocket event")
        };
        assert_eq!(plugin, owner);
        assert_eq!(id, actual);
        assert_eq!(kind, expected);
        assert!(!crate::api::local_net::close_ws("AnotherPlugin", actual));
        worker
            .after(
                "equicord:local-ws",
                &json!({"id":actual,"kind":kind,"payload":serde_json::from_str::<Value>(&data).unwrap()}),
                TASK_LIMIT,
            )
            .unwrap();
    }
    assert_eq!(worker.call("read", &[], TASK_LIMIT).unwrap(), json!([1, "ok"]));
    worker.stop(TASK_LIMIT).unwrap();
    fixture.join().unwrap();
    host::release(owner);
    super::TASKS.lock().unwrap().take();
    settings_model::write_quiet(&key, None);
}

#[cfg(test)]
#[test]
#[ignore = "requires a built worker"]
fn image_worker_round_trip() {
    use serde_json::json;
    let exe = PathBuf::from(std::env::var_os("STARDUST_TEST_WORKER").unwrap());
    let mut worker = Worker::start_with_host(
        &exe,
        r#"
        let result;
        definePlugin({
            async start() {
                const { canvas, decode, text, encodeGif, encodePng } = equicord.images;
                const pixel = { width: 1, height: 1, data: new Uint8Array([255, 0, 0, 255]) };
                const frame = await canvas(2, 1, [{ image: pixel, x: 1, y: 0, width: 1, height: 1 }]);
                const [png] = await decode(await encodePng(frame));
                const gif = await decode(await encodeGif([{ ...png, delay: 27 }, { ...frame, delay: 50 }]));
                const caption = await text(128, "Test", { padding: 3 });
                let rejected = false;
                try { await canvas(4097, 1); } catch { rejected = true; }
                result = [png.data[3], gif[0].data[4], gif[0].delay, gif[1].delay, caption.width, rejected];
            },
            read() { return result; }
        });
        "#,
        &json!({}),
        TASK_LIMIT,
        PRELUDE,
        &["host.image"],
        |method, args| host::call("ImageTest", method, args),
    )
    .unwrap();
    assert_eq!(
        worker.call("read", &[], TASK_LIMIT).unwrap(),
        json!([0, 255, 30, 50, 128, true])
    );
    worker.stop(TASK_LIMIT).unwrap();
}
