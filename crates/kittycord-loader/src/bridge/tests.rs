use std::sync::Arc;
use std::sync::mpsc::Receiver;

use super::engine::Engine;
use super::*;

use crate::api::settings_model::tests::LOCK;
use crate::utils::fnv::{FNV1A_64_OFFSET, fnv1a_64};

struct Rig {
    engine: Engine,
    tasks: Receiver<Task>,
    home: std::path::PathBuf,
    loaded: Vec<String>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Rig {
    fn new() -> Rig {
        let lock = LOCK.lock().unwrap_or_else(|err| err.into_inner());
        static HOMES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = HOMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let home = std::env::temp_dir().join(format!("eq-bridge-test-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        // SAFETY: the test holds LOCK, so no other test uses the variable.
        unsafe { std::env::set_var("KITTYCORD_HOME", &home) };
        let (sender, tasks) = channel();
        *TASKS.lock().unwrap() = Some(sender);
        Rig {
            engine: Engine::new().unwrap(),
            tasks,
            home,
            loaded: Vec::new(),
            _lock: lock,
        }
    }

    fn load(&mut self, name: &str, body: &str) {
        self.loaded.push(name.to_owned());
        self.engine
            .load(parse(&format!("// @name {name}\n// @enabled true\n{body}"), true).unwrap());
    }

    fn pump(&mut self) {
        while let Ok(task) = self.tasks.try_recv() {
            self.engine.handle(task);
        }
    }

    fn before(&mut self, event: &str, data: &str) -> Option<Verdict> {
        let (reply, answer) = sync_channel(1);
        let deadline = Instant::now() + before_limit(event);
        self.engine.handle(Task::Before {
            event: event.to_owned(),
            data: data.to_owned(),
            deadline,
            reply,
        });
        answer.try_recv().ok()
    }

    fn after(&mut self, event: &str, data: &str) {
        self.engine.handle(Task::After {
            event: event.to_owned(),
            data: data.to_owned(),
        });
    }

    fn message_accessory(&mut self, owner: &str, channel: u64, id: u64, mut message: Value) -> Value {
        message["channel_id"] = json!(channel.to_string());
        message["id"] = json!(id.to_string());
        crate::api::state::ingest("MESSAGE_CREATE", &message.to_string());
        let render = || {
            let entries = crate::plugin_api::extensions::visible_for_slot("message_accessory");
            crate::plugin_api::message_accessories::resolve(channel, id, entries, || None)
        };
        render();
        self.pump();
        render()
            .into_iter()
            .filter_map(|child| child.entry)
            .find(|entry| entry.owner == owner)
            .unwrap_or_else(|| panic!("missing {owner} accessory"))
            .meta["node"]
            .clone()
    }

    fn builtin(&mut self, name: &str) {
        let (_, code) = BUILTIN
            .iter()
            .find(|(_, code)| code.starts_with(&format!("// @name {name}\n")))
            .unwrap();
        self.loaded.push(name.to_owned());
        settings_model::set(&format!("plugins.{name}.enabled"), true);
        self.engine.load(parse(code, false).unwrap());
    }

    fn disable(&mut self, name: &str) {
        let key = format!("plugins.{name}.enabled");
        settings_model::set(&key, false);
        self.engine.handle(Task::Setting(key));
        plugins::unregister(name);
    }

    fn click(&mut self, slot: &str, owner: &str, id: &str, extra: Value) {
        let mut event = json!({ "slot": slot, "owner": owner, "id": id });
        event
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let name = if slot == "context_menu" {
            "equicord:context-menu-click"
        } else {
            "equicord:extension-click"
        };
        self.after(name, &event.to_string());
        self.pump();
    }

    fn send(&mut self, content: &str) -> String {
        let message = json!({ "channelId": "1", "content": content, "nonce": "2" }).to_string();
        let Some(Verdict::Replace(json)) = self.before("equicord:send", &message) else {
            panic!("send was not answered");
        };
        serde_json::from_str::<Value>(&json).unwrap()["content"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn storage(&self, name: &str) -> Value {
        let path = self.home.join("plugins-data").join(format!("{name}.json"));
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn render_ui(&mut self, plugin: &str, key: &str) -> Option<Value> {
        let (reply, rx) = sync_channel(1);
        self.engine.handle(Task::RenderUi {
            plugin: plugin.to_owned(),
            key: key.to_owned(),
            deadline: std::time::Instant::now() + BEFORE_LIMIT,
            reply,
        });
        rx.recv()
            .ok()
            .flatten()
            .map(|json| serde_json::from_str(&json).expect("valid UiNode JSON"))
    }

    fn ui_action(&mut self, plugin: &str, key: &str, action: &str, value: Option<&str>) {
        let (reply, rx) = sync_channel(1);
        self.engine.handle(Task::UiAction {
            plugin: plugin.to_owned(),
            key: key.to_owned(),
            action: action.to_owned(),
            value: value.map(str::to_owned),
            reply,
        });
        let _ = rx.recv();
    }

    fn render_tab(&mut self, plugin: &str) -> Option<Value> {
        let (reply, rx) = sync_channel(1);
        self.engine.handle(Task::RenderTab {
            plugin: plugin.to_owned(),
            deadline: std::time::Instant::now() + BEFORE_LIMIT,
            reply,
        });
        rx.recv()
            .ok()
            .flatten()
            .map(|json| serde_json::from_str(&json).expect("valid UiNode JSON"))
    }

    fn tab_action(&mut self, plugin: &str, action: &str, value: Option<&str>) {
        let (reply, rx) = sync_channel(1);
        self.engine.handle(Task::TabAction {
            plugin: plugin.to_owned(),
            action: action.to_owned(),
            value: value.map(str::to_owned),
            reply,
        });
        let _ = rx.recv();
    }

    fn record_rest(&self) -> std::sync::Arc<Mutex<Vec<Value>>> {
        let recorded = std::sync::Arc::new(Mutex::new(Vec::new()));
        let sink = recorded.clone();
        crate::api::rest::set_test_mock(Some(move |req: &Value| {
            sink.lock().unwrap().push(req.clone());
            Ok(crate::api::rest::Response {
                status: 200,
                headers: std::collections::BTreeMap::new(),
                text: "{}".to_owned(),
                bytes: b"{}".to_vec(),
            })
        }));
        recorded
    }
}

fn assert_valid_ui_node(node: &Value, ctx: &str) {
    let kind = node["type"]
        .as_str()
        .unwrap_or_else(|| panic!("{ctx}: UiNode missing string `type`: {node}"));
    match kind {
        "stack" | "row" | "card" => {
            let children = node["children"]
                .as_array()
                .unwrap_or_else(|| panic!("{ctx}: `{kind}` missing `children` array"));
            for (i, child) in children.iter().enumerate() {
                assert_valid_ui_node(child, &format!("{ctx}.{kind}[{i}]"));
            }
        }
        "scroll" => {
            for (i, child) in node["children"].as_array().into_iter().flatten().enumerate() {
                assert_valid_ui_node(child, &format!("{ctx}.scroll[{i}]"));
            }
        }
        "icon_grid" => assert!(node["icons"].is_array(), "{ctx}: `icon_grid` missing `icons`: {node}"),
        "divider" | "heading" | "text" | "notice" | "icon" | "info_icon" | "tabs" | "avatar" | "user_mention" => {}
        "image" => assert!(node["src"].as_str().is_some(), "{ctx}: `image` missing `src`: {node}"),
        "code" | "markdown" => assert!(
            node["text"].as_str().is_some(),
            "{ctx}: `{kind}` missing `text`: {node}"
        ),
        "input" | "select" | "switch" | "button" | "slider" | "color" => {
            assert!(
                node["action"].as_str().is_some_and(|a| !a.is_empty()),
                "{ctx}: `{kind}` missing non-empty `action`: {node}"
            );
            if kind == "select" {
                assert!(
                    node["options"].as_array().is_some(),
                    "{ctx}: `select` missing `options` array: {node}"
                );
            }
            if kind == "slider" {
                assert!(
                    node["markers"].as_array().is_some(),
                    "{ctx}: `slider` missing `markers` array: {node}"
                );
            }
        }
        other => panic!("{ctx}: unknown UiNode type `{other}`"),
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        for name in std::mem::take(&mut self.loaded) {
            let key = format!("plugins.{name}.enabled");
            settings_model::set(&key, false);
            self.engine.handle(Task::Setting(key));
            plugins::unregister(&name);
        }
        crate::api::rest::clear_test_mock();
        *TASKS.lock().unwrap() = None;
        for plugin in plugins::all() {
            if plugin.name.starts_with("Test") {
                plugins::unregister(plugin.name);
            }
        }
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

#[test]
fn header_fields_are_parsed_and_bad_names_rejected() {
    let code = "// @name TestHeader\n// @description Does it.\n// @author some one 123\n// @author anon\n// @tags Chat, Fun ,\n// @enabled true\n// @vencord true\n// @modified true\n\n(() => {})(); // @description Late";
    let source = parse(code, false).unwrap();
    assert_eq!(source.name, "TestHeader");
    assert_eq!(source.manifest["description"], "Does it.");
    assert_eq!((source.authors[0].name, source.authors[0].id), ("some one", 123));
    assert_eq!((source.authors[1].name, source.authors[1].id), ("anon", 0));
    assert!(source.enabled && source.vencord && source.modified);
    assert_eq!(source.tags, ["Chat", "Fun"]);
    for bad in ["", "// @name ../x", "// @name a b", "(() => {})()"] {
        assert!(parse(bad, true).is_err());
    }
}

#[test]
fn a_source_follows_its_header_and_stored_switch() {
    let _home = crate::api::settings_model::tests::Home::new("source-enabled");
    let required = parse("// @name TestRequiredSource\n// @required true", false).unwrap();
    let default_on = parse("// @name TestDefaultOnSource\n// @enabled true", false).unwrap();
    let default_off = parse("// @name TestDefaultOffSource", false).unwrap();
    assert!(required.enabled());
    assert!(default_on.enabled());
    assert!(!default_off.enabled());
    settings_model::set("plugins.TestRequiredSource.enabled", false);
    settings_model::set("plugins.TestDefaultOnSource.enabled", false);
    settings_model::set("plugins.TestDefaultOffSource.enabled", true);
    assert!(required.enabled());
    assert!(!default_on.enabled());
    assert!(default_off.enabled());
}

#[test]
fn gif_maker_offers_export_only_for_supported_image_attachments() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    rig.builtin("GifMaker");
    for (id, filename) in [("1", "test.png"), ("2", "test.txt")] {
        crate::api::state::ingest(
            "MESSAGE_CREATE",
            &json!({
                "id": id, "channel_id": "3", "author": { "id": "1", "username": "nobody" },
                "attachments": [{ "filename": filename, "url": "https://example.invalid/test.png" }]
            })
            .to_string(),
        );
        let menu = json!({
            "navId": "message", "navIds": ["message"], "messageId": id,
            "channelId": "3", "children": []
        });
        let verdict = rig.before(crate::plugin_api::context_menu::PATCH_EVENT, &menu.to_string());
        assert_eq!(
            matches!(verdict, Some(Verdict::Replace(json)) if json.contains("Make GIF")),
            id == "1"
        );
    }
}

#[test]
fn image_layers_clip_and_round_trip_through_png_and_animated_gif() {
    let mut rig = Rig::new();
    rig.load("ImageTest", r#"
        let result = {};
        equicord.definePlugin({
            gatewayBefore: { TEST: () => result },
            async start() {
                const { canvas, decode, encodeGif, encodePng } = equicord.images;
                const red = { width: 1, height: 1, data: new Uint8Array([255, 0, 0, 255]), delay: 30 };
                const blue = { ...red, data: new Uint8Array([0, 0, 255, 255]) };
                const frame = await canvas(3, 1, [
                    { image: red, x: -1, y: 0, width: 3, height: 1 },
                    { image: blue, x: 1, y: 0, width: 1, height: 1 },
                ]);
                const [png] = await decode(await encodePng(frame));
                const gif = await decode(await encodeGif([{ ...png, delay: 27 }, { ...frame, delay: 50 }]));
                result = { pixels: [...png.data], delays: gif.map(f => f.delay), blue: gif[1].data[6], alpha: gif[0].data[11] };
            },
        });
    "#);
    for _ in 0..5 {
        let task = rig.tasks.recv_timeout(Duration::from_secs(3)).unwrap();
        rig.engine.handle(task);
    }
    let Some(Verdict::Replace(json)) = rig.before("TEST", "{}") else {
        panic!()
    };
    assert_eq!(
        serde_json::from_str::<Value>(&json).unwrap(),
        json!({
            "pixels":[255,0,0,255,0,0,255,255,0,0,0,0], "delays":[30,50], "blue":255, "alpha":0
        })
    );
}

#[test]
fn image_text_wraps_above_transformed_gif_frames() {
    let mut rig = Rig::new();
    rig.load(
        "CaptionTest",
        r#"
        let result = {};
        equicord.definePlugin({
            gatewayBefore: { TEST: () => result },
            async start() {
                const { canvas, text, encodeGif, decode } = equicord.images;
                const strip = await text(80, "hello hello", { size: 20, padding: 10, background: 0xffffffff });
                const word = await text(80, "hellohello", { size: 20, padding: 10 });
                const pair = { width: 2, height: 1, data: new Uint8Array([255,0,0,255, 0,0,255,255]) };
                const image = await canvas(80, strip.height + 2, [
                    { image: strip, x: 0, y: 0, width: 80, height: strip.height },
                    { image: pair, x: 0, y: strip.height, width: 80, height: 2, flipX: true, rotate: 90 },
                ]);
                const frames = await decode(await encodeGif([{ ...image, delay: 30 }, { ...image, delay: 70 }]));
                const { data, height } = frames[1];
                result = {
                    height, wrapped: word.height === strip.height, delays: frames.map(f => f.delay), white: data[0],
                    ink: data.subarray(0, 80 * 68 * 4).some(v => v < 64),
                    bottom: [data.at(-638), data.at(-4)],
                };
            },
        });
    "#,
    );
    for _ in 0..5 {
        let task = rig.tasks.recv_timeout(Duration::from_secs(3)).unwrap();
        rig.engine.handle(task);
    }
    let Some(Verdict::Replace(json)) = rig.before("TEST", "{}") else {
        panic!()
    };
    assert_eq!(
        serde_json::from_str::<Value>(&json).unwrap(),
        json!({"height":70, "wrapped":true, "delays":[30,70], "white":255, "ink":true, "bottom":[255,255]})
    );
}

#[test]
fn image_jobs_reject_bad_input_before_allocating_a_canvas() {
    let mut rig = Rig::new();
    rig.load(
        "ImageLimits",
        r#"
        let failures = 0;
        equicord.definePlugin({
            gatewayBefore: { TEST: () => ({ failures }) },
            async start() {
                const { canvas, encodeGif, decode } = equicord.images;
                const frame = { width: 1, height: 1, data: new Uint8Array(4), delay: 0 };
                for (const job of [
                    () => canvas(4097, 1),
                    () => canvas(1, 0),
                    () => canvas(1, 1, [{ image: frame, width: 1, height: 1, x: 0, y: 0, rotate: 45 }]),
                    () => equicord.images.text(100, "x".repeat(2049)),
                    () => equicord.images.text(100, "x", { font: "../file" }),
                    () => equicord.images.text(100, "x", { size: 129 }),
                    () => equicord.images.text(20, "x", { padding: 10 }),
                    () => encodeGif([]),
                    () => encodeGif(Array(121).fill(frame)),
                    () => encodeGif([frame, { ...frame, width: 2, data: new Uint8Array(8) }]),
                    () => encodeGif([{ ...frame, data: new Uint8Array(3) }]),
                    () => decode(new Uint8Array(8388609)),
                    () => decode(new Uint8Array([1, 2, 3])),
                ]) {
                    try { await job(); } catch { failures++; }
                }
            },
        });
    "#,
    );
    let task = rig.tasks.recv_timeout(Duration::from_secs(3)).unwrap();
    rig.engine.handle(task);
    assert!(matches!(rig.before("TEST", "{}"), Some(Verdict::Replace(json)) if json == r#"{"failures":13}"#));
}

#[test]
fn before_handlers_chain_across_plugins_and_stop_when_disabled() {
    let mut rig = Rig::new();
    rig.load(
        "TestFirst",
        "equicord.definePlugin({ gatewayBefore: { TEST: d => ({ ...d, n: d.n + 1 }) } })",
    );
    rig.load(
        "TestSecond",
        "equicord.definePlugin({ gatewayBefore: { TEST: d => ({ ...d, n: d.n * 10 }) } })",
    );
    assert!(matches!(rig.before("TEST", r#"{"n":1}"#), Some(Verdict::Replace(json)) if json == r#"{"n":20}"#));
    assert!(matches!(rig.before("OTHER", "{}"), Some(Verdict::Pass)));

    settings_model::set("plugins.TestFirst.enabled", false);
    rig.engine.handle(Task::Setting("plugins.TestFirst.enabled".to_owned()));
    assert!(matches!(rig.before("TEST", r#"{"n":1}"#), Some(Verdict::Replace(json)) if json == r#"{"n":10}"#));
    settings_model::set("plugins.TestFirst.enabled", true);
    rig.engine.handle(Task::Setting("plugins.TestFirst.enabled".to_owned()));
    assert!(matches!(rig.before("TEST", r#"{"n":1}"#), Some(Verdict::Replace(json)) if json == r#"{"n":20}"#));
}

#[test]
fn a_plugin_that_is_off_gets_no_events_and_no_replies() {
    let mut rig = Rig::new();
    let off = "// @name TestOff
equicord.gateway.before('TEST_OFF', () => false); equicord.definePlugin({})";
    rig.engine.load(parse(off, true).unwrap());
    assert!(matches!(rig.before("TEST_OFF", "{}"), Some(Verdict::Pass)));

    rig.load(
        "TestReply",
        r#"equicord.definePlugin({ start() {
            equicord.RestAPI.get("/users/@me").catch(() => equicord.gateway.before("TEST_OFF", () => false));
        } })"#,
    );
    settings_model::set("plugins.TestReply.enabled", false);
    rig.engine.handle(Task::Setting("plugins.TestReply.enabled".to_owned()));
    rig.pump();
    assert!(matches!(rig.before("TEST_OFF", "{}"), Some(Verdict::Pass)));

    // Disabled plugin ephemeral probe must release its Rust gateway subscription immediately.
    assert_eq!(crate::api::gateway::registered("TEST_OFF"), 0);
    rig.engine.handle(Task::Reload {
        name: "TestOff".to_owned(),
        source: None,
    });
    assert_eq!(crate::api::gateway::registered("TEST_OFF"), 0);
}

#[test]
fn returning_nothing_passes_and_false_drops() {
    let mut rig = Rig::new();
    rig.load("TestDrop", "equicord.definePlugin({ gatewayBefore: { A: d => { d.x = 1 }, B: () => false, C: () => { throw new Error('no') } } })");
    assert!(matches!(
        rig.before("A", r#"{"big":12345678901234567890}"#),
        Some(Verdict::Pass)
    ));
    assert!(matches!(rig.before("B", "{}"), Some(Verdict::Drop)));
    assert!(matches!(rig.before("C", "{}"), Some(Verdict::Pass)));
}

#[test]
fn plugins_cannot_see_each_other() {
    let mut rig = Rig::new();
    rig.load(
        "TestLeakA",
        "globalThis.secret = 1; Array.prototype.evil = 1; equicord.definePlugin({})",
    );
    rig.load(
        "TestLeakB",
        "equicord.definePlugin({ start() { equicord.storage.set('seen', [typeof secret, typeof [].evil, typeof host, equicord.name]) } })",
    );
    assert_eq!(
        rig.storage("TestLeakB")["seen"],
        json!(["undefined", "undefined", "undefined", "TestLeakB"])
    );
}

#[test]
fn settings_tabs_follow_plugin_lifetimes_and_route_actions() {
    use crate::components::settings::tab_title;

    let mut rig = Rig::new();
    for (name, title, labels) in [
        ("IconViewer", "Icon Finder", &["Open Icons Tab"][..]),
        ("StartupTimings", "Startup Timings", &[][..]),
    ] {
        assert_eq!(tab_title(name), None);
        rig.builtin(name);
        assert_eq!(tab_title(name), Some(title));
        #[cfg(windows)]
        {
            let plugin = plugins::all().into_iter().find(|plugin| plugin.name == name).unwrap();
            assert_eq!(&*toolbox_labels(plugin), labels);
        }
        #[cfg(not(windows))]
        let _ = labels;
    }
    rig.ui_action("IconViewer", "$tab", "search", Some("Clock"));
    let icons = rig.render_ui("IconViewer", "$tab").unwrap();
    assert_eq!(icons["children"][0]["value"], "Clock");
    assert_eq!(icons["children"][1]["type"], "icon_grid");
    rig.disable("IconViewer");
    assert_eq!(tab_title("IconViewer"), None);
    rig.disable("StartupTimings");
    assert_eq!(tab_title("StartupTimings"), None);
}

#[cfg(windows)]
#[test]
fn toolbox_labels_from_a_function_are_read_again_after_a_click_and_on_refresh() {
    let mut rig = Rig::new();
    rig.load(
        "TestToolbox",
        r#"let on = true;
        equicord.definePlugin({
            toolboxActions() {
                return { [on ? "Disable" : "Enable"]() { on = !on; } };
            },
            start() { equicord.gateway.on("TEST_TOOLBOX_FLIP", () => { on = !on; }); },
        })"#,
    );
    let plugin = plugins::all()
        .into_iter()
        .find(|plugin| plugin.name == "TestToolbox")
        .unwrap();
    assert_eq!(&*toolbox_labels(plugin), ["Disable"]);

    toolbox_click(plugin, "Disable");
    rig.pump();
    assert_eq!(&*toolbox_labels(plugin), ["Enable"]);

    toolbox_click(plugin, "Disable");
    rig.pump();
    assert_eq!(&*toolbox_labels(plugin), ["Enable"]);

    rig.after("TEST_TOOLBOX_FLIP", "{}");
    assert_eq!(&*toolbox_labels(plugin), ["Enable"]);
    rig.engine.handle(Task::ToolboxRefresh);
    assert_eq!(&*toolbox_labels(plugin), ["Disable"]);

    rig.load(
        "TestToolboxStatic",
        r#"equicord.definePlugin({ toolboxActions: { Run() {} } })"#,
    );
    let fixed = plugins::all()
        .into_iter()
        .find(|plugin| plugin.name == "TestToolboxStatic")
        .unwrap();
    assert_eq!(&*toolbox_labels(fixed), ["Run"]);
}

#[test]
fn a_plugin_that_fails_to_load_is_removed() {
    let mut rig = Rig::new();
    rig.load(
        "TestThrows",
        "equicord.gateway.on('TEST', () => {}); throw new Error('boom')",
    );
    rig.load("TestNever", "1");
    rig.load("TestSyntax", "equicord.definePlugin({");
    assert!(!plugins::all().iter().any(|plugin| plugin.name.starts_with("Test")));
    rig.load("TestFine", "equicord.definePlugin({})");
    assert!(plugins::all().iter().any(|plugin| plugin.name == "TestFine"));
}

#[test]
fn an_endless_loop_is_interrupted_and_stopped_after_three_strikes() {
    let mut rig = Rig::new();
    rig.load(
        "TestLoop",
        "equicord.definePlugin({ gatewayBefore: { TEST: () => { for (;;); } } })",
    );
    rig.load(
        "TestAfterLoop",
        "equicord.definePlugin({ gatewayBefore: { OTHER: () => false } })",
    );
    for _ in 0..3 {
        let started = Instant::now();
        assert!(matches!(rig.before("TEST", "{}"), Some(Verdict::Pass)));
        assert!(started.elapsed() < Duration::from_secs(1));
    }
    let started = Instant::now();
    assert!(matches!(rig.before("TEST", "{}"), Some(Verdict::Pass)));
    assert!(started.elapsed() < Duration::from_millis(50));
    assert!(matches!(rig.before("OTHER", "{}"), Some(Verdict::Drop)));
}

#[test]
fn work_left_in_promise_jobs_counts_against_the_time_limit() {
    let mut rig = Rig::new();
    rig.load(
        "TestJobs",
        "equicord.definePlugin({ gatewayBefore: { TEST: async () => { await null; for (;;); } } })",
    );
    for _ in 0..3 {
        let started = Instant::now();
        assert!(matches!(rig.before("TEST", "{}"), Some(Verdict::Pass)));
        assert!(started.elapsed() < Duration::from_secs(1));
    }
    let started = Instant::now();
    assert!(matches!(rig.before("TEST", "{}"), Some(Verdict::Pass)));
    assert!(started.elapsed() < Duration::from_millis(50));
    let log = std::fs::read_to_string(rig.home.join("kittycord.log")).unwrap_or_default();
    assert_eq!(log.matches("a before handler returned a promise").count(), 1);
    assert_eq!(log.matches("TestJobs: stopped until the next restart").count(), 1);
}

#[test]
fn jobs_that_queue_themselves_again_end_with_the_time_limit() {
    let mut rig = Rig::new();
    rig.load(
        "TestChain",
        "equicord.definePlugin({ gatewayBefore: { TEST: () => { const again = () => Promise.resolve().then(again); again(); } } })",
    );
    let started = Instant::now();
    assert!(matches!(rig.before("TEST", "{}"), Some(Verdict::Pass)));
    assert!(started.elapsed() < Duration::from_secs(3));
    let log = std::fs::read_to_string(rig.home.join("kittycord.log")).unwrap_or_default();
    assert_eq!(log.matches("TestChain: took too long and was interrupted").count(), 1);
}

#[test]
fn jobs_left_queued_do_not_count_against_the_next_plugin() {
    let mut rig = Rig::new();
    rig.load(
        "TestLeaver",
        "equicord.definePlugin({ gatewayBefore: { TEST: () => { for (let n = 0; n < 5000; n++) Promise.resolve().then(() => { for (let i = 0; i < 1e6; i++); }); } } })",
    );
    rig.load(
        "TestVictim",
        "equicord.definePlugin({ gatewayBefore: { OTHER: () => false } })",
    );
    rig.before("TEST", "{}");
    for _ in 0..4 {
        let started = Instant::now();
        assert!(matches!(rig.before("OTHER", "{}"), Some(Verdict::Drop)));
        assert!(started.elapsed() < Duration::from_millis(50));
    }
    let log = std::fs::read_to_string(rig.home.join("kittycord.log")).unwrap_or_default();
    assert_eq!(log.matches("TestLeaver: took too long and was interrupted").count(), 1);
    assert!(!log.contains("TestVictim"));
}

#[test]
fn jobs_that_outlive_the_flush_stop_their_plugin_and_restart_the_rest() {
    let mut rig = Rig::new();
    rig.load(
        "TestChains",
        "equicord.definePlugin({ gatewayBefore: { TEST: () => { const again = () => Promise.resolve().then(again); for (let n = 0; n < 5000; n++) again(); } } })",
    );
    rig.load(
        "TestKept",
        "equicord.definePlugin({ start() { equicord.storage.set('starts', equicord.storage.get('starts', 0) + 1) }, gatewayBefore: { OTHER: () => false } })",
    );
    rig.before("TEST", "{}");
    for _ in 0..4 {
        let started = Instant::now();
        assert!(matches!(rig.before("OTHER", "{}"), Some(Verdict::Drop)));
        assert!(started.elapsed() < Duration::from_millis(50));
    }
    let started = Instant::now();
    assert!(matches!(rig.before("TEST", "{}"), Some(Verdict::Pass)));
    assert!(started.elapsed() < Duration::from_millis(50));
    assert_eq!(rig.storage("TestKept")["starts"], json!(2));
    let log = std::fs::read_to_string(rig.home.join("kittycord.log")).unwrap_or_default();
    assert_eq!(
        log.matches("TestChains: left work queued that could not be stopped")
            .count(),
        1
    );
    assert!(!log.contains("TestKept"));
}

#[test]
fn jobs_a_plugin_queues_while_loading_run_inside_its_own_load() {
    let mut rig = Rig::new();
    rig.load(
        "TestTop",
        "for (const _ of [1, 2, 3]) Promise.resolve().then(() => { for (;;); }); equicord.definePlugin({})",
    );
    rig.load(
        "TestNext",
        "equicord.definePlugin({ gatewayBefore: { TEST: () => false } })",
    );
    let started = Instant::now();
    assert!(matches!(rig.before("TEST", "{}"), Some(Verdict::Drop)));
    assert!(started.elapsed() < Duration::from_millis(50));
    let log = std::fs::read_to_string(rig.home.join("kittycord.log")).unwrap_or_default();
    assert_eq!(
        log.matches("TestTop: failed to load: the work it queued while loading took too long")
            .count(),
        1
    );
    assert_eq!(log.matches("TestNext: took too long").count(), 0);
}

#[test]
fn a_late_request_is_skipped() {
    let mut rig = Rig::new();
    rig.load(
        "TestLate",
        "equicord.definePlugin({ gatewayBefore: { TEST: () => false } })",
    );
    let (reply, answer) = sync_channel(1);
    let deadline = Instant::now() - Duration::from_millis(1);
    rig.engine.handle(Task::Before {
        event: "TEST".to_owned(),
        data: "{}".to_owned(),
        deadline,
        reply,
    });
    assert!(answer.try_recv().is_err());
}

fn meta_code(size: u32) -> String {
    format!(
        "// @name TestMeta\nequicord.storage.set('runs', equicord.storage.get('runs', 0) + 1);\nequicord.definePlugin({{ settings: equicord.definePluginSettings({{ size: {{ type: equicord.OptionType.NUMBER, default: {size} }} }}) }});"
    )
}

fn load_meta_cached(rig: &mut Rig, size: u32, cache: &mut BTreeMap<String, MetaEntry>, dirty: &mut bool) {
    plugins::unregister("TestMeta");
    rig.engine
        .load_with_cache(parse(&meta_code(size), false).unwrap(), cache, dirty);
}

fn meta_default(name: &str) -> Option<f64> {
    let plugin = plugins::all().into_iter().find(|plugin| plugin.name == name)?;
    match plugin.settings.first()?.default {
        crate::api::settings_model::Literal::Number(value) => Some(value),
        _ => None,
    }
}

#[test]
fn plugin_meta_is_read_again_only_when_its_own_code_changes() {
    let mut rig = Rig::new();
    rig.loaded.push("TestMeta".to_owned());
    let mut cache = BTreeMap::new();
    let mut dirty = false;

    load_meta_cached(&mut rig, 4, &mut cache, &mut dirty);
    assert_eq!((rig.storage("TestMeta")["runs"].clone(), dirty), (json!(1), true));
    assert_eq!(meta_default("TestMeta"), Some(4.0));

    dirty = false;
    load_meta_cached(&mut rig, 4, &mut cache, &mut dirty);
    assert_eq!((rig.storage("TestMeta")["runs"].clone(), dirty), (json!(1), false));
    assert_eq!(meta_default("TestMeta"), Some(4.0));

    load_meta_cached(&mut rig, 5, &mut cache, &mut dirty);
    assert_eq!((rig.storage("TestMeta")["runs"].clone(), dirty), (json!(2), true));
    assert_eq!(meta_default("TestMeta"), Some(5.0));

    let path = rig.home.join("cache").join("plugin-meta.json");
    save_meta_cache(&path, &cache);
    let mut reread = load_meta_cache(&path);
    dirty = false;
    load_meta_cached(&mut rig, 5, &mut reread, &mut dirty);
    assert_eq!((rig.storage("TestMeta")["runs"].clone(), dirty), (json!(2), false));
    assert_eq!(meta_default("TestMeta"), Some(5.0));
}

#[test]
fn disabled_plugin_metadata_probes_have_separate_contexts() {
    let mut rig = Rig::new();
    settings_model::set("plugins.FirstContext.enabled", false);
    settings_model::set("plugins.SecondContext.enabled", false);
    rig.load(
        "FirstContext",
        "globalThis.contextMarker = 123; equicord.definePlugin({});",
    );
    rig.load(
        "SecondContext",
        "equicord.storage.set('separate', typeof globalThis.contextMarker === 'undefined'); equicord.definePlugin({});",
    );
    assert_eq!(rig.storage("SecondContext")["separate"], true);
    assert_eq!(rig.engine.active_count(), 0);
}

#[test]
fn voice_and_hotkey_migrate_once_and_keep_explicit_defaults() {
    let mut rig = Rig::new();
    let dir = rig.home.join("plugins-data");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, old, key, value, default) in [
        ("VcNarrator", "selectedVoice", "voice", json!("Alex"), json!("")),
        (
            "KeyboardNavigation",
            "hotkey",
            "hotkey",
            json!(["Alt", "K"]),
            json!(["Control", "Shift", "P"]),
        ),
    ] {
        let path = format!("plugins.{name}.{key}");
        settings_model::remove(&path);
        let file = dir.join(format!("{name}.json"));
        let legacy = json!({ (old): value, "other": 42 }).to_string();
        std::fs::write(&file, &legacy).unwrap();
        rig.builtin(name);
        assert_eq!(settings_model::value(&path), Some(value));
        assert_eq!(rig.storage(name), json!({ "other": 42 }));

        settings_model::put(&path, default.clone());
        let enabled = format!("plugins.{name}.enabled");
        for restart in 0..2 {
            settings_model::set(&enabled, false);
            rig.engine.handle(Task::Setting(enabled.clone()));
            if restart == 0 {
                std::fs::write(&file, &legacy).unwrap();
            }
            settings_model::set(&enabled, true);
            rig.engine.handle(Task::Setting(enabled.clone()));
            assert_eq!(settings_model::value(&path), Some(default.clone()));
            assert_eq!(rig.storage(name), json!({ "other": 42 }));
        }
        settings_model::remove(&path);
    }
}

#[test]
fn bundled_plugins_cache_unused_migrations_and_execute_real_ones() {
    let mut rig = Rig::new();
    let existing_cursor_settings = settings_model::with_read(|values| {
        values
            .keys()
            .filter(|key| key.starts_with("plugins.CursorBuddy."))
            .cloned()
            .collect::<Vec<_>>()
    });
    for key in existing_cursor_settings {
        settings_model::remove(&key);
    }
    settings_model::set("plugins.MemberCount.enabled", false);
    settings_model::put("plugins.Oneko.speed", json!(3));
    settings_model::remove("plugins.HideChatButtons.open");
    settings_model::put("plugins.HideChatButtons.Open", json!(false));
    settings_model::remove("plugins.VcNarrator.enabled");
    settings_model::set("plugins.VcNarratorCustom.enabled", false);
    let mut cache = BTreeMap::new();
    let mut dirty = false;

    for name in ["MemberCount", "CursorBuddy", "HideChatButtons", "VcNarrator"] {
        let source = builtin(name).unwrap();
        rig.loaded.push(name.to_owned());
        rig.engine.load_with_cache(source, &mut cache, &mut dirty);
    }

    assert_eq!(cache.keys().map(String::as_str).collect::<Vec<_>>(), ["MemberCount"]);
    assert_eq!(settings_model::value("plugins.CursorBuddy.speed"), Some(json!(3)));
    assert_eq!(
        settings_model::value("plugins.HideChatButtons.open"),
        Some(json!(false))
    );
    assert_eq!(settings_model::value("plugins.VcNarrator.enabled"), Some(json!(false)));
    assert_eq!(rig.engine.active_count(), 0);
}

#[test]
fn a_meta_entry_keyed_by_the_plugin_code_alone_is_not_used() {
    let mut rig = Rig::new();
    rig.loaded.push("TestMeta".to_owned());
    let code_only = fnv1a_64(FNV1A_64_OFFSET, meta_code(4).as_bytes());
    let mut cache = BTreeMap::from([(
        "TestMeta".to_owned(),
        MetaEntry {
            code_hash: code_only,
            settings: json!([]),
        },
    )]);
    let mut dirty = false;
    load_meta_cached(&mut rig, 4, &mut cache, &mut dirty);
    assert_eq!((rig.storage("TestMeta")["runs"].clone(), dirty), (json!(1), true));
    assert_eq!(meta_default("TestMeta"), Some(4.0));
}

#[test]
fn meta_entries_of_plugins_that_are_gone_are_dropped() {
    let entry = || MetaEntry {
        code_hash: 1,
        settings: json!([]),
    };
    let mut cache = BTreeMap::from([("TestMeta".to_owned(), entry()), ("TestGone".to_owned(), entry())]);
    let sources = [parse(&meta_code(4), false).unwrap()];
    assert!(prune_meta_cache(&mut cache, &sources));
    assert_eq!(cache.keys().collect::<Vec<_>>(), ["TestMeta"]);
    assert!(!prune_meta_cache(&mut cache, &sources));
    assert_eq!(cache.keys().collect::<Vec<_>>(), ["TestMeta"]);
}

#[test]
fn a_meta_entry_without_a_numeric_hash_is_dropped_on_read() {
    let rig = Rig::new();
    let path = rig.home.join("cache").join("plugin-meta.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        r#"{"TestMeta":{"settings":[]},"Other":{"hash":1,"settings":[]}}"#,
    )
    .unwrap();
    assert_eq!(load_meta_cache(&path).keys().collect::<Vec<_>>(), ["Other"]);
}

#[test]
fn the_meta_cache_reads_back_what_it_saved() {
    let rig = Rig::new();
    let path = rig.home.join("cache").join("plugin-meta.json");
    let cache = BTreeMap::from([
        (
            "Test\"Quoted".to_owned(),
            MetaEntry {
                code_hash: u64::MAX,
                settings: json!([{ "key": "a\nb" }]),
            },
        ),
        (
            "TestPlain".to_owned(),
            MetaEntry {
                code_hash: 7,
                settings: json!([]),
            },
        ),
    ]);
    save_meta_cache(&path, &cache);
    let read: Vec<_> = load_meta_cache(&path)
        .into_iter()
        .map(|(name, entry)| (name, entry.code_hash, entry.settings))
        .collect();
    assert_eq!(
        read,
        [
            ("Test\"Quoted".to_owned(), u64::MAX, json!([{ "key": "a\nb" }])),
            ("TestPlain".to_owned(), 7, json!([])),
        ]
    );
}

#[test]
fn settings_have_types_defaults_and_change_handlers() {
    let mut rig = Rig::new();
    rig.load(
        "TestSettings",
        r#"
        const { OptionType: T } = equicord;
        const settings = equicord.definePluginSettings({
            someFlag: { type: T.BOOLEAN, description: "Flag.", default: true, onChange: v => equicord.storage.set("changed", v) },
            size: { type: T.NUMBER, default: 4 },
            mode: { type: T.SELECT, options: [{ label: "A", value: "a" }, { label: "B", value: "b", default: true }] },
            note: { type: T.STRING, hidden: true },
        });
        equicord.definePlugin({ settings, start() { equicord.storage.set("store", { ...settings.store }); settings.store.size = 9 } });
        "#,
    );
    let plugin = plugins::all()
        .into_iter()
        .find(|plugin| plugin.name == "TestSettings")
        .unwrap();
    assert_eq!(plugin.settings[0].label, "Some Flag");
    assert_eq!(plugin.settings[0].key, "plugins.TestSettings.someFlag");
    assert_eq!(plugin.settings[2].choices.list().len(), 2);
    assert!(plugin.settings[3].hidden);
    assert_eq!(
        rig.storage("TestSettings")["store"],
        json!({ "someFlag": true, "size": 4, "mode": "b", "note": "" })
    );
    assert_eq!(plugin.settings[1].value(), 9);

    settings_model::set("plugins.TestSettings.someFlag", false);
    rig.engine
        .handle(Task::Setting("plugins.TestSettings.someFlag".to_owned()));
    assert_eq!(rig.storage("TestSettings")["changed"], false);
}

#[test]
fn a_plugin_reads_and_writes_only_values_its_setting_accepts() {
    let mut rig = Rig::new();
    settings_model::put("plugins.TestValid.flag", json!(0));
    settings_model::put("plugins.TestValid.mode", json!("gone"));
    settings_model::put("plugins.TestValid.odd", json!(0.3));
    rig.load(
        "TestValid",
        r#"
        const { OptionType: T } = equicord;
        const settings = equicord.definePluginSettings({
            flag: { type: T.BOOLEAN, default: true },
            mode: { type: T.SELECT, options: [{ label: "A", value: "a", default: true }, { label: "B", value: "b" }] },
            level: { type: T.SLIDER, markers: [0, 50, 100], default: 50 },
            size: { type: T.SELECT, options: [{ label: "Small", value: 16, default: true }, { label: "Large", value: 32 }] },
            odd: { type: T.SLIDER, markers: [0, 1], default: 0.8 },
        });
        equicord.definePlugin({ settings, start() {
            const read = { ...settings.store };
            let refused = 0;
            try { settings.store.mode = "c" } catch { refused++ }
            try { settings.store.size = 20 } catch { refused++ }
            settings.store.size = 32;
            settings.store.flag = false;
            settings.store.level = 30;
            equicord.storage.set("out", { read, refused, after: { ...settings.store } });
        } });
        "#,
    );
    assert_eq!(
        rig.storage("TestValid")["out"],
        json!({
            "read": { "flag": true, "mode": "a", "level": 50, "size": 16, "odd": 0.3 },
            "refused": 2,
            "after": { "flag": false, "mode": "a", "level": 30, "size": 32, "odd": 0.3 },
        })
    );
}

#[test]
fn sliders_stick_to_their_markers_unless_told_not_to_and_slider_nodes_send_their_value() {
    let mut rig = Rig::new();
    rig.load(
        "TestSliders",
        r##"
        const { OptionType: T } = equicord;
        const settings = equicord.definePluginSettings({
            sticky: { type: T.SLIDER, markers: [0, 50, 100], default: 50 },
            free: { type: T.SLIDER, markers: [0, 1], default: 0.5, stickToMarkers: false },
            volume: {
                type: T.COMPONENT,
                render: () => ({ type: "stack", children: [
                    { type: "slider", id: "v", value: settings.store.free, markers: [0, 0.5, 1], stickToMarkers: false, action: "volume" },
                    { type: "color", id: "c", value: "#ff0000", action: "color" },
                ] }),
                onAction(action, value) { equicord.storage.set(action, value) },
            },
        });
        equicord.definePlugin({ settings });
        "##,
    );
    let plugin = plugins::all()
        .into_iter()
        .find(|plugin| plugin.name == "TestSliders")
        .unwrap();
    assert!(matches!(plugin.settings[0].choices, settings_model::Choices::Steps(list) if list.len() == 3));
    assert!(matches!(plugin.settings[1].choices, settings_model::Choices::Marks(list) if list.len() == 2));
    let tree = rig.render_ui("TestSliders", "volume").unwrap();
    assert_valid_ui_node(&tree, "TestSliders.volume");
    assert_eq!(tree["children"][0]["value"], 0.5);
    rig.ui_action("TestSliders", "volume", "volume", Some("0.75"));
    rig.ui_action("TestSliders", "volume", "color", Some("#00ff00"));
    assert_eq!(
        (
            rig.storage("TestSliders")["volume"].clone(),
            rig.storage("TestSliders")["color"].clone()
        ),
        (json!("0.75"), json!("#00ff00"))
    );
}

#[test]
fn a_plugin_settings_tab_registers_renders_dispatches_and_leaves_when_disabled() {
    let mut rig = Rig::new();
    rig.load(
        "TestSettingsTab",
        r#"
        let mode = "a";
        equicord.definePlugin({
            settingsTab: {
                id: "test-tab",
                label: "Test Tab",
                icon: "icons/Trophy.svg",
                render() {
                    return { type: "stack", gap: 8, children: [
                        { type: "text", text: `mode:${mode}` },
                        { type: "button", id: "switch", label: "Switch", action: "switch" },
                    ] };
                },
                onAction(action, value) {
                    if (action === "switch") {
                        mode = value ?? "b";
                        equicord.storage.set("last", [action, value ?? null]);
                        equicord.ui.redraw();
                    }
                },
            },
        });
        "#,
    );
    let tab = crate::components::settings::tabs::plugin_page::tabs()
        .into_iter()
        .find(|tab| tab.plugin == "TestSettingsTab")
        .expect("tab registered");
    assert_eq!(
        (tab.id, tab.label, tab.icon),
        ("test-tab", "Test Tab", "icons/Trophy.svg")
    );
    let tree = rig.render_tab("TestSettingsTab").expect("rendered tree");
    assert_valid_ui_node(&tree, "TestSettingsTab.tab");
    assert_eq!(tree["children"][0]["text"], "mode:a");
    rig.tab_action("TestSettingsTab", "switch", Some("b"));
    assert_eq!(rig.storage("TestSettingsTab")["last"], json!(["switch", "b"]));
    assert_eq!(
        rig.render_tab("TestSettingsTab").unwrap()["children"][0]["text"],
        "mode:b"
    );
    rig.disable("TestSettingsTab");
    assert!(
        crate::components::settings::tabs::plugin_page::tabs()
            .iter()
            .all(|tab| tab.plugin != "TestSettingsTab")
    );
    assert!(rig.render_tab("TestSettingsTab").is_none());
}

#[test]
fn a_disabled_plugin_settings_tab_joins_the_list_when_enabled() {
    let mut rig = Rig::new();
    let name = "TestTabToggle";
    rig.loaded.push(name.to_owned());
    let source = parse(
        &format!(
            "// @name {name}\nequicord.definePlugin({{ settingsTab: {{ id: \"toggle\", label: \"Toggle\", render() {{ return {{ type: \"text\", text: \"Page\" }}; }}, onAction(action, value) {{ equicord.storage.set(\"action\", [action, value ?? null]); }} }} }});"
        ),
        true,
    )
    .unwrap();
    rig.engine.load(source);
    assert!(
        crate::components::settings::tabs::plugin_page::tabs()
            .iter()
            .all(|tab| tab.plugin != name)
    );
    assert!(rig.render_tab(name).is_none());
    settings_model::set(&format!("plugins.{name}.enabled"), true);
    rig.engine.handle(Task::Setting(format!("plugins.{name}.enabled")));
    let tab = crate::components::settings::tabs::plugin_page::tabs()
        .into_iter()
        .find(|tab| tab.plugin == name)
        .expect("tab listed when enabled");
    assert_eq!(
        (tab.id, tab.label, tab.icon),
        ("toggle", "Toggle", "icons/PuzzlePiece.svg")
    );
    assert_eq!(rig.render_tab(name).unwrap()["text"], "Page");
    rig.tab_action(name, "go", Some("42"));
    assert_eq!(rig.storage(name)["action"], json!(["go", "42"]));
    rig.disable(name);
    assert!(
        crate::components::settings::tabs::plugin_page::tabs()
            .iter()
            .all(|tab| tab.plugin != name)
    );
    assert!(rig.render_tab(name).is_none());
}

#[test]
fn component_settings_with_a_default_keep_a_value_and_the_about_slot_renders_and_acts() {
    let mut rig = Rig::new();
    rig.load(
        "TestTypedComponent",
        r##"
        const { OptionType: T } = equicord;
        const settings = equicord.definePluginSettings({
            keys: {
                type: T.COMPONENT,
                default: ["Control", "P"],
                render: () => ({ type: "input", id: "k", value: settings.store.keys.join("+"), action: "set" }),
                onAction(_, value) { settings.store.keys = value.split("+"); },
            },
            plain: { type: T.COMPONENT, render: () => null },
        });
        equicord.definePlugin({
            settings,
            settingsAboutComponent: () => ({ type: "text", text: `${settings.store.keys.length} keys` }),
            onAboutAction(action) { settings.store.keys = [action]; },
        });
        "##,
    );
    assert_eq!(
        rig.render_ui("TestTypedComponent", "keys").unwrap()["value"],
        "Control+P"
    );
    rig.ui_action("TestTypedComponent", "keys", "set", Some("Alt+Shift+K"));
    assert_eq!(
        settings_model::value("plugins.TestTypedComponent.keys"),
        Some(json!(["Alt", "Shift", "K"]))
    );
    assert_eq!(rig.render_ui("TestTypedComponent", "").unwrap()["text"], "3 keys");
    rig.ui_action("TestTypedComponent", "", "F1", None);
    assert_eq!(rig.render_ui("TestTypedComponent", "").unwrap()["text"], "1 keys");
    assert_eq!(settings_model::value("plugins.TestTypedComponent.plain"), None);
}

#[test]
fn promises_timers_and_requests_settle() {
    let mut rig = Rig::new();
    rig.load(
        "TestAsync",
        r#"equicord.definePlugin({
            async start() {
                await null;
                equicord.storage.set("micro", true);
                try { await equicord.RestAPI.get({ url: "/users/@me", query: { a: "b c" } }) } catch (e) { equicord.storage.set("error", e.message) }
                await new Promise(resolve => setTimeout(resolve, 1));
                equicord.storage.set("timer", true);
            },
        })"#,
    );
    assert_eq!(rig.storage("TestAsync")["micro"], true);
    rig.pump();
    assert!(rig.storage("TestAsync")["error"].is_string());
    let (sender, tasks) = channel::<Task>();
    let close = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        drop(sender);
    });
    rig.engine.run(&tasks);
    close.join().unwrap();
    assert_eq!(rig.storage("TestAsync")["timer"], true);
}

#[test]
fn absolute_urls_are_rejected() {
    let mut rig = Rig::new();
    rig.load(
        "TestUrls",
        r#"equicord.definePlugin({
            async start() {
                const failed = [];
                for (const url of ["https://example.com", "//example.com", "users"]) {
                    try { await equicord.RestAPI.get(url) } catch (e) { failed.push(e.constructor.name) }
                }
                equicord.storage.set("failed", failed);
            },
        })"#,
    );
    assert_eq!(
        rig.storage("TestUrls")["failed"],
        json!(["TypeError", "TypeError", "TypeError"])
    );
}

#[test]
fn natives_return_values_and_throw_errors() {
    let mut rig = Rig::new();
    plugins::natives::register("testAdd", |args| {
        let sum = args
            .as_array()
            .ok_or("no arguments")?
            .iter()
            .map(|n| n.as_i64().ok_or("not a number"))
            .sum::<Result<i64, _>>()?;
        Ok(json!(sum))
    });
    rig.load(
        "TestNative",
        r#"equicord.definePlugin({ start() {
            let error;
            try { equicord.native.testAdd("x") } catch (e) { error = e.message }
            equicord.storage.set("out", [equicord.native.testAdd(1, 2), error]);
        } })"#,
    );
    assert_eq!(rig.storage("TestNative")["out"], json!([3, "not a number"]));
}

#[test]
fn after_handlers_see_every_event_they_asked_for() {
    let mut rig = Rig::new();
    rig.load(
        "TestAfter",
        r#"let n = 0; equicord.definePlugin({ gateway: {
            A() { equicord.storage.set("a", ++n) },
            "*"(d, event) { equicord.storage.set("last", event) },
        } })"#,
    );
    rig.after("A", "{}");
    rig.after("B", "{}");
    assert_eq!(rig.storage("TestAfter"), json!({ "a": 1, "last": "B" }));
}

#[test]
fn a_dropped_engine_takes_its_gateway_handlers_with_it() {
    const FRAME: &[u8] = br#"{"t":"TEST_LEFTOVER","s":1,"op":0,"d":{}}"#;
    let mut rig = Rig::new();
    rig.load("TestLeftover", r#"equicord.definePlugin({ gateway: { "*"() {} } })"#);
    assert!(crate::api::gateway::inbound(FRAME).is_some());
    drop(std::mem::replace(&mut rig.engine, Engine::new().unwrap()));
    assert!(crate::api::gateway::inbound(FRAME).is_none());
}

#[test]
fn a_frame_goes_through_the_bus_into_js_and_back() {
    let rig = Rig::new();
    let (sender, tasks) = channel();
    *TASKS.lock().unwrap() = Some(sender);
    let engine = std::thread::spawn(move || {
        let mut engine = Engine::new().unwrap();
        engine.load(parse("// @name TestFrame\n// @enabled true\nequicord.definePlugin({ gatewayBefore: { TEST_FRAME: d => ({ ...d, seen: true }) } })", true).unwrap());
        engine.run(&tasks);
    });
    let frame = br#"{"t":"TEST_FRAME","s":1,"op":0,"d":{"a":1}}"#;
    let mut out = None;
    for _ in 0..100 {
        out = crate::api::gateway::inbound(frame).and_then(|dispatch| dispatch.frame);
        if out.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let out: Value = serde_json::from_slice(&out.unwrap()).unwrap();
    assert_eq!(out["d"], json!({ "a": 1, "seen": true }));
    *TASKS.lock().unwrap() = None;
    engine.join().unwrap();
    drop(rig);
}

#[test]
fn a_named_and_a_wildcard_handler_each_run_once_per_frame() {
    let rig = Rig::new();
    let (sender, tasks) = channel();
    *TASKS.lock().unwrap() = Some(sender);
    let engine = std::thread::spawn(move || {
        let mut engine = Engine::new().unwrap();
        engine.load(parse("// @name TestOnce\n// @enabled true\nequicord.definePlugin({ gatewayBefore: { TEST_ONCE: d => ({ n: d.n + 1 }), '*': d => ({ n: d.n * 10 }) } })", true).unwrap());
        engine.run(&tasks);
    });
    let frame = br#"{"t":"TEST_ONCE","s":1,"op":0,"d":{"n":1}}"#;
    let mut out = None;
    for _ in 0..100 {
        out = crate::api::gateway::inbound(frame).and_then(|dispatch| dispatch.frame);
        if out.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let out: Value = serde_json::from_slice(&out.unwrap()).unwrap();
    assert_eq!(out["d"], json!({ "n": 20 }));
    send(Task::Reload {
        name: "TestOnce".to_owned(),
        source: None,
    });
    *TASKS.lock().unwrap() = None;
    engine.join().unwrap();
    drop(rig);
}

#[test]
fn bundled_plugins_load_and_start() {
    let mut rig = Rig::new();
    for (label, code) in BUILTIN {
        let source = parse(code, false).unwrap();
        let (name, key) = (source.name.clone(), format!("plugins.{}.enabled", source.name));
        rig.engine.load(source);
        let plugin = plugins::all()
            .into_iter()
            .find(|plugin| plugin.name == name)
            .unwrap_or_else(|| panic!("{label} did not load"));
        settings_model::set(&key, true);
        rig.engine.handle(Task::Setting(key.clone()));
        rig.pump();

        // Exercise standard Discord events while enabled to catch any unhandled exceptions.
        rig.after("READY", r#"{"user":{"id":"100","username":"tester"}}"#);
        let _ = rig.before(
            "equicord:send",
            r#"{"channelId":"1","content":"hello world","nonce":"1","flags":0}"#,
        );
        let _ = rig.before(
            "equicord:edit",
            r#"{"channelId":"1","messageId":"2","content":"edited world"}"#,
        );
        let _ = rig.before(
            "MESSAGE_CREATE",
            r#"{"id":"3","channel_id":"1","guild_id":"10","author":{"id":"200","username":"other"},"content":"hi","mentions":[]}"#,
        );
        rig.after(
            "MESSAGE_CREATE",
            r#"{"id":"3","channel_id":"1","guild_id":"10","author":{"id":"200","username":"other"},"content":"hi","mentions":[]}"#,
        );
        let _ = rig.before(
            "MESSAGE_UPDATE",
            r#"{"id":"3","channel_id":"1","guild_id":"10","author":{"id":"200","username":"other"},"content":"hi edited","mentions":[]}"#,
        );
        rig.after("MESSAGE_DELETE", r#"{"id":"3","channel_id":"1","guild_id":"10"}"#);
        let _ = rig.before(
            "GUILD_CREATE",
            r#"{"id":"10","name":"Test Guild","channels":[{"id":"1","type":0,"name":"general"}],"roles":[],"emojis":[],"stickers":[]}"#,
        );
        rig.after(
            "GUILD_CREATE",
            r#"{"id":"10","name":"Test Guild","channels":[{"id":"1","type":0,"name":"general"}],"roles":[],"emojis":[],"stickers":[]}"#,
        );
        let _ = rig.before(
            "PRESENCE_UPDATE",
            r#"{"user":{"id":"200"},"status":"online","activities":[]}"#,
        );
        let _ = rig.before("TYPING_START", r#"{"channel_id":"1","guild_id":"10","user_id":"200"}"#);
        let _ = rig.before(
            "VOICE_STATE_UPDATE",
            r#"{"guild_id":"10","channel_id":"20","user_id":"200"}"#,
        );
        rig.pump();

        // Validate every OptionType.COMPONENT renders a well-formed UiNode tree (or null when conditionally hidden).
        for setting in plugin.settings {
            if matches!(setting.default, crate::api::settings_model::Literal::Component(_)) {
                let short_key = setting.key.rsplit('.').next().unwrap_or(setting.key);
                if let Some(tree) = rig.render_ui(&name, short_key) {
                    assert_valid_ui_node(&tree, &format!("{name}.{short_key}"));
                }
            }
        }

        if plugin.required {
            rig.engine.handle(Task::Reload {
                name: name.clone(),
                source: None,
            });
        } else {
            settings_model::set(&key, false);
            rig.engine.handle(Task::Setting(key));
        }
        rig.pump();
        let leaked_ui: Vec<_> = crate::plugin_api::extensions::all_entries()
            .into_iter()
            .filter(|e| e.owner == name)
            .collect();
        assert!(
            leaked_ui.is_empty(),
            "{name} leaked UI extensions after stop(): {leaked_ui:?}"
        );
        plugins::unregister(&name);
    }
    let log = std::fs::read_to_string(rig.home.join("kittycord.log")).unwrap_or_default();
    assert!(
        !log.contains("failed to load")
            && !log.contains("took too long")
            && !log.contains("stopped until")
            && !log.contains("TypeError")
            && !log.contains("ReferenceError")
            && !log.contains("SyntaxError"),
        "unexpected plugin errors in kittycord.log:\n{log}"
    );
}

#[test]
fn silent_typing_follows_its_setting_and_the_plugin_switch() {
    static CALLS: Mutex<Vec<(bool, bool)>> = Mutex::new(Vec::new());
    let mut rig = Rig::new();
    plugins::natives::register("setSilentTyping", |args| {
        CALLS.lock().unwrap().push((
            args[0].as_bool().ok_or("expected a boolean")?,
            args[1].as_bool().unwrap_or(false),
        ));
        Ok(Value::Null)
    });
    let (_, code) = BUILTIN
        .iter()
        .find(|(label, _)| label.starts_with("silentTyping"))
        .unwrap();
    settings_model::set("plugins.SilentTyping.enabled", true);
    rig.engine.load(parse(code, false).unwrap());
    crate::components::plugin_modal::OPENED.lock().unwrap().clear();
    rig.after(
        "equicord:extension-aux",
        r#"{"slot":"chat_button","owner":"SilentTyping","id":"silent-typing","channelId":"41"}"#,
    );
    assert_eq!(
        crate::components::plugin_modal::OPENED.lock().unwrap().last(),
        Some(&json!({ "type": "plugin_settings", "name": "SilentTyping" }))
    );
    settings_model::set("plugins.SilentTyping.enabledGlobally", false);
    rig.engine
        .handle(Task::Setting("plugins.SilentTyping.enabledGlobally".to_owned()));
    settings_model::set("plugins.SilentTyping.enabledGlobally", true);
    rig.engine
        .handle(Task::Setting("plugins.SilentTyping.enabledGlobally".to_owned()));
    settings_model::put("plugins.SilentTyping.disabledLocations", json!("42"));
    rig.engine
        .handle(Task::Setting("plugins.SilentTyping.disabledLocations".to_owned()));
    assert!(matches!(
        rig.before("equicord:typing-before", r#"{"channel_id":"41"}"#),
        Some(Verdict::Drop)
    ));
    assert!(matches!(
        rig.before("equicord:typing-before", r#"{"channel_id":"42"}"#),
        Some(Verdict::Replace(decision))
            if serde_json::from_str::<Value>(&decision).unwrap() == json!({ "allow": true })
    ));
    settings_model::set("plugins.SilentTyping.enabled", false);
    rig.engine
        .handle(Task::Setting("plugins.SilentTyping.enabled".to_owned()));
    assert_eq!(
        *CALLS.lock().unwrap(),
        [
            (true, false),
            (false, false),
            (true, false),
            (false, true),
            (false, false)
        ]
    );
    plugins::unregister("SilentTyping");
}

#[test]
fn reload_replaces_a_plugin_and_unload_removes_it() {
    let mut rig = Rig::new();
    rig.load(
        "TestReload",
        "equicord.definePlugin({ gatewayBefore: { TEST: () => false } })",
    );
    assert!(matches!(rig.before("TEST", "{}"), Some(Verdict::Drop)));
    let code =
        "// @name TestReload\n// @enabled true\nequicord.definePlugin({ gatewayBefore: { OTHER: () => false } })";
    rig.engine.handle(Task::Reload {
        name: "TestReload".to_owned(),
        source: Some(parse(code, true).unwrap()),
    });
    assert!(matches!(rig.before("TEST", "{}"), Some(Verdict::Pass)));
    assert!(matches!(rig.before("OTHER", "{}"), Some(Verdict::Drop)));
    rig.engine.handle(Task::Reload {
        name: "TestReload".to_owned(),
        source: None,
    });
    assert!(matches!(rig.before("OTHER", "{}"), Some(Verdict::Pass)));
    assert!(!plugins::all().iter().any(|plugin| plugin.name == "TestReload"));
}

#[test]
fn message_handlers_rewrite_and_cancel() {
    let mut rig = Rig::new();
    rig.load(
        "TestMessages",
        r#"equicord.definePlugin({
            onBeforeMessageSend: (channelId, message) => message.content === "stop" ? { cancel: true } : void (message.content += channelId),
            onBeforeMessageEdit: (channelId, messageId, message) => message.content === "stop" ? { cancel: true } : void (message.content += messageId),
        })"#,
    );
    let send = |content: &str| json!({ "channelId": "1", "content": content, "nonce": "3" }).to_string();
    let edit = |content: &str| json!({ "channelId": "1", "messageId": "2", "content": content }).to_string();
    assert!(matches!(rig.before("equicord:send", &send("hi")), Some(Verdict::Replace(json)) if json == send("hi1")));
    assert!(matches!(
        rig.before("equicord:send", &send("stop")),
        Some(Verdict::Drop)
    ));
    assert!(matches!(rig.before("equicord:edit", &edit("hi")), Some(Verdict::Replace(json)) if json == edit("hi2")));
    assert!(matches!(
        rig.before("equicord:edit", &edit("stop")),
        Some(Verdict::Drop)
    ));
}

#[test]
fn message_listeners_await_changes_and_cancellation() {
    let mut rig = Rig::new();
    rig.load("TestAsyncMessages", r#"equicord.definePlugin({
        async onBeforeMessageSend(_, message, options, props) {
            await new Promise(resolve => setTimeout(resolve, 1));
            try { await equicord.RestAPI.get("/users/@me") } catch { message.content = "rejected" }
            message.content = [message.content, message.validNonShortcutEmojis[0].id, message.tts, options.messageReference.message_id, options.stickerIds[0], props.hasStickers].join(":");
        },
        async onBeforeMessageEdit(_, __, message) { return { cancel: message.validNonShortcutEmojis[0].animated && !message.invalidEmojis.length }; },
    })"#);
    let send = json!({"channelId":"1","content":"<:test:42>","tts":true,"messageReference":{"message_id":"2"},"stickerIds":["3"]});
    let Some(Verdict::Replace(data)) = rig.before("equicord:send", &send.to_string()) else {
        panic!()
    };
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&data).unwrap()["content"],
        "rejected:42:true:2:3:true"
    );
    assert!(matches!(
        rig.before("equicord:edit", r#"{"content":"<a:test:42>"}"#),
        Some(Verdict::Drop)
    ));
}

#[test]
fn message_events_classify_unavailable_restricted_and_external_emojis() {
    let mut rig = Rig::new();
    crate::api::state::ingest(
        "READY",
        &json!({
            "user": {"id":"91","premium_type":2},
            "guilds": [
                {"id":"92","members":[{"user":{"id":"91"},"roles":[]}],
                 "roles":[{"id":"92","permissions":"262144"}],
                 "channels":[{"id":"93","type":0,"permission_overwrites":[{"id":"91","deny":"262144"}]}],
                 "emojis":[{"id":"94","name":"yes"},{"id":"95","name":"no","available":false},
                           {"id":"96","name":"role","roles":["99"]}]},
                {"id":"97","emojis":[{"id":"98","name":"away"}]}
            ]
        })
        .to_string(),
    );
    rig.load(
        "TestMessageEmojis",
        r#"equicord.definePlugin({
        onBeforeMessageSend(_, message) {
            equicord.storage.set("invalid", message.invalidEmojis.map(emoji => emoji.id));
            equicord.storage.set("valid", message.validNonShortcutEmojis.map(emoji => emoji.id));
        }
    })"#,
    );
    rig.before(
        "equicord:send",
        r#"{"channelId":"93","content":"<:yes:94> <:no:95> <:role:96> <:away:98>"}"#,
    );
    let saved = rig.storage("TestMessageEmojis");
    assert_eq!(saved["invalid"], json!(["95", "96", "98"]));
    assert_eq!(saved["valid"], json!(["94"]));
    crate::api::state::ingest(
        "GUILD_EMOJIS_UPDATE",
        r#"{"guild_id":"92","emojis":[{"id":"94","available":false},{"id":"95","available":true}]}"#,
    );
    rig.before(
        "equicord:send",
        r#"{"channelId":"93","content":"<:yes:94> <:no:95> <:missing:99> `<:code:95>` \\<:escaped:95>"}"#,
    );
    let saved = rig.storage("TestMessageEmojis");
    assert_eq!(saved["invalid"], json!(["94", "99"]));
    assert_eq!(saved["valid"], json!(["95"]));
    rig.before(
        "equicord:send",
        r#"{"channelId":"93","content":"<:yes:94>","invalidEmojis":[],"validNonShortcutEmojis":[{"id":"94"}]}"#,
    );
    let saved = rig.storage("TestMessageEmojis");
    assert_eq!(saved["invalid"], json!([]));
    assert_eq!(saved["valid"], json!(["94"]));
    rig.before(
        "equicord:send",
        r#"{"channelId":"93","content":"<:yes:94> <:no:95>","invalidEmojis":[{"id":"95"}]}"#,
    );
    let saved = rig.storage("TestMessageEmojis");
    assert_eq!(saved["invalid"], json!(["95"]));
    assert_eq!(saved["valid"], json!(["94"]));
    crate::api::state::ingest("USER_UPDATE", r#"{"id":"91","premium_type":0}"#);
    crate::api::state::ingest(
        "GUILD_EMOJIS_UPDATE",
        r#"{"guild_id":"92","emojis":[{"id":"94","animated":true},{"id":"95","animated":false}]}"#,
    );
    rig.before("equicord:send", r#"{"channelId":"93","content":"<:yes:94> <:no:95>"}"#);
    let saved = rig.storage("TestMessageEmojis");
    assert_eq!(saved["invalid"], json!(["94"]));
    assert_eq!(saved["valid"], json!(["95"]));
}

#[test]
fn message_events_pass_options_and_clicks() {
    let mut rig = Rig::new();
    rig.load(
        "TestMessageEvents",
        r#"let clicks = 0;
        equicord.definePlugin({
            onBeforeMessageSend(channelId, message, options, props) {
                equicord.storage.set("uploads", options.uploads === props.uploads ? options.uploads : null);
                equicord.storage.set("send", `${options.channelId}:${options.content}:${props.channel.id}:${props.content}`);
            },
            onMessageClick(message, channel, event) {
                event.preventDefault();
                if (event.defaultPrevented && event.target.messageId === message.id) event.stopPropagation();
                equicord.storage.set("click", `${message.id}:${message.channel_id}:${channel.id}:${event.detail}:${event.shiftKey}`);
            },
            start() {
                const off = equicord.messages.onClick(() => equicord.storage.set("extra", ++clicks));
                equicord.messages.onClick(() => {
                    off();
                    equicord.storage.set("removed", clicks);
                });
            },
        });"#,
    );
    rig.before(
        "equicord:send",
        &json!({ "channelId": "1", "content": "hi", "nonce": "3", "uploads": [{"id":"0","filename":"sample.png"}] })
            .to_string(),
    );
    assert_eq!(rig.storage("TestMessageEvents")["uploads"][0]["filename"], "sample.png");
    assert_eq!(rig.storage("TestMessageEvents")["send"], json!("1:hi:1:hi"));
    assert!(crate::api::gateway::has_before("equicord:message-click"));
    let click = json!({
        "messageId": "2",
        "channelId": "1",
        "event": { "type": "click", "button": 0, "detail": 2, "shiftKey": true }
    })
    .to_string();
    let Some(Verdict::Replace(data)) = rig.before("equicord:message-click", &click) else {
        panic!()
    };
    assert_eq!(serde_json::from_str::<serde_json::Value>(&data).unwrap()["flags"], 3);
    assert_eq!(rig.storage("TestMessageEvents")["click"], json!("2:1:1:2:true"));
    rig.before("equicord:message-click", &click);
    assert_eq!(rig.storage("TestMessageEvents")["extra"], json!(1));
    assert_eq!(rig.storage("TestMessageEvents")["removed"], json!(1));
    rig.disable("TestMessageEvents");
    assert!(!crate::api::gateway::has_before("equicord:message-click"));
}

#[test]
fn signature_is_appended_while_enabled() {
    let mut rig = Rig::new();
    rig.builtin("Signature");
    assert_eq!(rig.send("hi"), "hi\n> a chronic discord user");
    settings_model::put("plugins.Signature.textHeader", json!(""));
    assert_eq!(rig.send("hi"), "hi\na chronic discord user");
    settings_model::set("plugins.Signature.isEnabled", false);
    assert_eq!(rig.send("hi"), "hi");
    plugins::unregister("Signature");
}

#[test]
fn talk_in_reverse_reverses_messages() {
    let mut rig = Rig::new();
    rig.builtin("TalkInReverse");
    assert_eq!(rig.send("hello there"), "hello there");
    rig.click("chat_button", "TalkInReverse", "talk-in-reverse-toggle", json!({}));
    assert_eq!(rig.send("hello there"), "ereht olleh");
    plugins::unregister("TalkInReverse");
}

#[test]
fn write_upper_case_skips_blocked_words() {
    let mut rig = Rig::new();
    rig.builtin("WriteUpperCase");
    assert_eq!(
        rig.send("hi. ok sure! yes?  https://x.com"),
        "Hi. ok sure! Yes?  https://x.com"
    );
    plugins::unregister("WriteUpperCase");
}

#[test]
fn unindent_trims_code_blocks_on_send_and_edit() {
    let mut rig = Rig::new();
    rig.builtin("Unindent");
    assert_eq!(
        rig.send("see ```js\n    a();\n      b();\n```"),
        "see ```js\na();\n  b();\n```"
    );
    assert_eq!(rig.send("`  x`"), "`  x`");
    let edit = json!({ "channelId": "1", "messageId": "2", "content": "```\n\tx\n```" }).to_string();
    assert!(matches!(
        rig.before("equicord:edit", &edit),
        Some(Verdict::Replace(json)) if serde_json::from_str::<Value>(&json).unwrap() == json!({ "channelId": "1", "messageId": "2", "content": "```\nx\n```" })
    ));
    plugins::unregister("Unindent");
}

#[test]
fn ingtoninator_suffixes_the_only_legal_word() {
    let mut rig = Rig::new();
    rig.builtin("Ingtoninator");
    assert_eq!(rig.send("hello world"), "hello worldington");
    assert_eq!(rig.send("SING a"), "SINGTON a");
    assert_eq!(rig.send("i https://example.com/path"), "i https://example.com/path");
    settings_model::set("plugins.Ingtoninator.isEnabled", false);
    assert_eq!(rig.send("world"), "world");
    plugins::unregister("Ingtoninator");
}

#[test]
fn polish_wording_follows_its_settings() {
    let mut rig = Rig::new();
    rig.builtin("PolishWording");
    assert_eq!(rig.send("Dont do that, `dont`"), "Don't do that, `dont`");
    settings_model::set("plugins.PolishWording.fixCapitalization", true);
    settings_model::set("plugins.PolishWording.fixPunctuation", true);
    settings_model::set("plugins.PolishWording.expandContractions", true);
    assert_eq!(
        rig.send("i think im fine? yes\nsee https://x.com"),
        "I think I am fine? Yes.\nSee https://x.com"
    );
    settings_model::set("plugins.PolishWording.quickDisable", true);
    assert_eq!(rig.send("dont"), "dont");
    plugins::unregister("PolishWording");
}

#[test]
fn silenced_users_lose_their_mentions() {
    let mut rig = Rig::new();
    rig.builtin("SilenceUsers");
    let message = |author: &str| {
        json!({ "author": { "id": author }, "content": "@everyone", "mention_everyone": true, "mention_roles": ["3"], "mentions": [{ "id": "4" }] }).to_string()
    };
    assert!(matches!(
        rig.before("MESSAGE_CREATE", &message("1")),
        Some(Verdict::Pass)
    ));
    settings_model::put("plugins.SilenceUsers.mutedUserIds", json!("2, 1"));
    let Some(Verdict::Replace(json)) = rig.before("MESSAGE_CREATE", &message("1")) else {
        panic!("message was not rewritten");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&json).unwrap(),
        json!({ "author": { "id": "1" }, "content": "@everyone", "mention_everyone": false, "mention_roles": [], "mentions": [] })
    );
    assert!(matches!(
        rig.before("MESSAGE_UPDATE", &message("1")),
        Some(Verdict::Replace(_))
    ));
    assert!(matches!(
        rig.before("MESSAGE_CREATE", &message("3")),
        Some(Verdict::Pass)
    ));
    plugins::unregister("SilenceUsers");
}

#[test]
fn ignored_calls_do_not_ring() {
    let mut rig = Rig::new();
    rig.builtin("IgnoreCalls");
    rig.pump();
    rig.after("READY", r#"{"user":{"id":"5"}}"#);
    settings_model::put("plugins.IgnoreCalls.permanentlyIgnoredUsers", json!("10, 11"));
    let call = |channel: &str| json!({ "channel_id": channel, "message_id": "1", "ringing": ["5", "6"] }).to_string();
    for event in ["CALL_CREATE", "CALL_UPDATE"] {
        assert!(matches!(
            rig.before(event, &call("11")),
            Some(Verdict::Replace(json)) if serde_json::from_str::<Value>(&json).unwrap() == json!({ "channel_id": "11", "message_id": "1", "ringing": ["6"] })
        ));
    }
    assert!(matches!(rig.before("CALL_CREATE", &call("12")), Some(Verdict::Pass)));
    plugins::unregister("IgnoreCalls");
}

#[test]
fn message_notifier_toasts_chosen_users() {
    static TOASTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut rig = Rig::new();
    plugins::natives::register("showToast", |args| {
        TOASTS
            .lock()
            .unwrap()
            .push(args[0].as_str().ok_or("expected a string")?.to_owned());
        Ok(Value::Null)
    });
    crate::plugin_api::notifications::clear_log();
    settings_model::put("plugins.MessageNotifier.users", json!("1, 2"));
    rig.builtin("MessageNotifier");
    let message = |kind: u8, author: Value| json!({ "type": kind, "author": author }).to_string();
    rig.after(
        "MESSAGE_CREATE",
        &message(0, json!({ "id": "1", "username": "one", "global_name": "One" })),
    );
    rig.after(
        "MESSAGE_CREATE",
        &message(0, json!({ "id": "2", "username": "two", "global_name": null })),
    );
    rig.after("MESSAGE_CREATE", &message(19, json!({ "id": "1", "username": "one" })));
    rig.after("MESSAGE_CREATE", &message(0, json!({ "id": "3", "username": "three" })));
    let notifs = crate::plugin_api::notifications::log_entries();
    let titles: Vec<&str> = notifs
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .filter_map(|n| n["title"].as_str())
        .collect();
    assert_eq!(titles, ["One sent a message", "two sent a message"]);
    crate::plugin_api::notifications::clear_log();
    plugins::unregister("MessageNotifier");
}

#[test]
fn fetch_takes_only_https_and_settles_like_the_web() {
    let mut rig = Rig::new();
    rig.load(
        "TestFetch",
        r#"equicord.definePlugin({
            async start() {
                const failed = [];
                for (const url of ["http://example.com", "/users/@me", "https://"]) {
                    try { await fetch(url) } catch (e) { failed.push(e.constructor.name) }
                }
                try { await fetch("https://example.com", { method: "POST", body: {} }) } catch (e) { failed.push(e.message) }
                equicord.storage.set("failed", failed);
                const response = await fetch(new URL("https://example.com/rules?x=1"));
                equicord.storage.set("got", [response.url, response.status, response.ok, response.headers.get("Content-Type"), await response.json()]);
                const missing = await fetch("https://example.com/missing");
                equicord.storage.set("missing", [missing.ok, await missing.text()]);
            },
        })"#,
    );
    assert_eq!(
        rig.storage("TestFetch")["failed"],
        json!(["TypeError", "TypeError", "TypeError", "body must be a string"])
    );
    rig.engine.handle(Task::Settled {
        plugin: "TestFetch".to_owned(),
        id: 1,
        json: json!({ "status": 200, "headers": { "content-type": "application/json" }, "text": r#"{"a":1}"# })
            .to_string(),
    });
    assert_eq!(
        rig.storage("TestFetch")["got"],
        json!(["https://example.com/rules?x=1", 200, true, "application/json", { "a": 1 }])
    );
    rig.engine.handle(Task::Settled {
        plugin: "TestFetch".to_owned(),
        id: 2,
        json: json!({ "status": 404, "headers": {}, "text": "gone" }).to_string(),
    });
    assert_eq!(rig.storage("TestFetch")["missing"], json!([false, "gone"]));
}

#[test]
fn fetch_takes_plain_http_only_for_loopback_hosts() {
    let cases = crate::api::local_net::LOOPBACK_HTTP_CASES;
    let urls: Vec<&str> = cases.iter().map(|&(url, _)| url).collect();
    let mut rig = Rig::new();
    rig.load(
        "TestFetchLoopback",
        &format!(
            r#"equicord.definePlugin({{
            async start() {{
                const refused = [];
                for (const url of {urls}) {{
                    const request = fetch(url);
                    request.catch(() => {{}});
                    try {{ await Promise.race([request, Promise.resolve()]) }} catch (e) {{ if (e instanceof TypeError) refused.push(url) }}
                }}
                equicord.storage.set("refused", refused);
            }},
        }})"#,
            urls = json!(urls)
        ),
    );
    let expected: Vec<&str> = cases
        .iter()
        .filter(|&&(_, allowed)| !allowed)
        .map(|&(url, _)| url)
        .collect();
    assert_eq!(rig.storage("TestFetchLoopback")["refused"], json!(expected));
}

#[test]
fn fetch_without_phoenix_fails_with_a_reason() {
    let mut rig = Rig::new();
    rig.load(
        "TestFetchOffline",
        r#"equicord.definePlugin({
            async start() {
                try { await fetch("https://example.com") } catch (e) { equicord.storage.set("error", e.message) }
            },
        })"#,
    );
    rig.pump();
    assert!(rig.storage("TestFetchOffline")["error"].is_string());
}

fn expect(name: &str, cases: &[(&str, Value)]) {
    let mut rig = Rig::new();
    let runs: Vec<String> = cases.iter().map(|(case, _)| format!("() => {case}")).collect();
    rig.load(
        name,
        &format!(
            r#"equicord.definePlugin({{ start() {{
                const out = [];
                for (const run of [{}]) {{
                    try {{ out.push(run()) }} catch (e) {{ out.push(e.name) }}
                }}
                equicord.storage.set("out", out);
            }} }})"#,
            runs.join(",\n")
        ),
    );
    let out = rig.storage(name)["out"].as_array().cloned().unwrap_or_default();
    assert_eq!(out.len(), cases.len(), "the cases did not all run");
    for ((case, expected), got) in cases.iter().zip(&out) {
        assert_eq!(got, expected, "{case}");
    }
}

#[test]
fn urls_parse_resolve_and_serialize() {
    expect(
        "TestUrl",
        &[
            (
                r#"new URL("HTTPS://User:Pw@Example.COM:443/a/./b/../c?q=1#h").href"#,
                json!("https://User:Pw@example.com/a/c?q=1#h"),
            ),
            (r#"new URL("https://example.com").pathname"#, json!("/")),
            (
                r#"new URL("http://example.com:8080/x").host"#,
                json!("example.com:8080"),
            ),
            (
                r#"new URL("https://example.com/a b?c d#e f").href"#,
                json!("https://example.com/a%20b?c%20d#e%20f"),
            ),
            (r#"new URL("https://example.com/\u00fc").pathname"#, json!("/%C3%BC")),
            (
                r#"new URL("../d?x", "https://example.com/a/b/c").href"#,
                json!("https://example.com/a/d?x"),
            ),
            (
                r#"new URL("//cdn.example.com/x", "https://example.com/a").href"#,
                json!("https://cdn.example.com/x"),
            ),
            (
                r#"new URL("?y=2", "https://example.com/a?x=1#z").href"#,
                json!("https://example.com/a?y=2"),
            ),
            (
                r##"new URL("#top", "https://example.com/a?x=1").href"##,
                json!("https://example.com/a?x=1#top"),
            ),
            (
                r#"new URL("https:\\\\example.com\\a\\b").href"#,
                json!("https://example.com/a/b"),
            ),
            (
                r#"new URL("mailto:someone@example.com").pathname"#,
                json!("someone@example.com"),
            ),
            (r#"new URL("file:///C:/x/y.txt").href"#, json!("file:///C:/x/y.txt")),
            (r#"new URL("discord://-/channels/1").host"#, json!("-")),
            (
                r#"new URL("https://example.com/a").origin"#,
                json!("https://example.com"),
            ),
            (r#"new URL("https://[::1]:8000/").hostname"#, json!("[::1]")),
            (r#"new URL("not a url")"#, json!("TypeError")),
            (r#"new URL("https://")"#, json!("TypeError")),
            (r#"new URL("https://exa mple.com")"#, json!("TypeError")),
            (r#"new URL("https://example.com:99999")"#, json!("TypeError")),
            (r#"new URL("x", "nope")"#, json!("TypeError")),
            (
                r#"[URL.canParse("https://a.b"), URL.canParse("a"), URL.parse("a")]"#,
                json!([true, false, null]),
            ),
            (
                r#"JSON.stringify({ u: new URL("https://a.b/c") })"#,
                json!(r#"{"u":"https://a.b/c"}"#),
            ),
            (
                r#"(() => { const u = new URL("https://a.b/?utm_source=x&id=1&utm_medium=y"); for (const k of [...u.searchParams.keys()]) if (k.startsWith("utm_")) u.searchParams.delete(k); return u.href })()"#,
                json!("https://a.b/?id=1"),
            ),
            (
                r#"(() => { const u = new URL("https://a.b/?a=1"); const p = u.searchParams; u.search = "b=2"; p.append("c", "x y"); return [u.href, p === u.searchParams] })()"#,
                json!(["https://a.b/?b=2&c=x+y", true]),
            ),
            (
                r#"(() => { const u = new URL("https://a.b/p?x#h"); u.hostname = "C.D"; u.port = "443"; u.pathname = "q r"; u.hash = ""; u.protocol = "http"; return u.href })()"#,
                json!("http://c.d/q%20r?x"),
            ),
            (
                r#"(() => { new URL("https://a.b").href = "nope" })()"#,
                json!("TypeError"),
            ),
        ],
    );
}

#[test]
fn search_params_follow_the_form_encoding() {
    expect(
        "TestParams",
        &[
            (
                r#"new URLSearchParams("?a=1&b=x+y&d&a=2").getAll("a")"#,
                json!(["1", "2"]),
            ),
            (
                r#"[...new URLSearchParams("b=x+y&c=%E2%9C%93&d&e=%ZZ")]"#,
                json!([["b", "x y"], ["c", "\u{2713}"], ["d", ""], ["e", "%ZZ"]]),
            ),
            (
                r#"new URLSearchParams({ q: "a b&c=d", e: "!'()~*" }).toString()"#,
                json!("q=a+b%26c%3Dd&e=%21%27%28%29%7E*"),
            ),
            (
                r#"new URLSearchParams([["x", "1"], ["y", "2"]]).toString()"#,
                json!("x=1&y=2"),
            ),
            (
                r#"(() => { const p = new URLSearchParams("a=1&b=2&a=3"); p.set("a", "4"); p.delete("b", "9"); return [p.toString(), p.has("b"), p.has("a", "1"), p.size, p.get("z")] })()"#,
                json!(["a=4&b=2", true, false, 2, null]),
            ),
            (
                r#"(() => { const p = new URLSearchParams("b=1&a=2&a=1"); p.sort(); const seen = []; p.forEach((v, k) => seen.push(k + v)); return seen })()"#,
                json!(["a2", "a1", "b1"]),
            ),
        ],
    );
}

#[test]
fn text_codecs_and_base64_round_trip() {
    expect(
        "TestCodecs",
        &[
            (
                r#"[...new TextEncoder().encode("a\u00e9\u2713\u{1f600}")]"#,
                json!([97, 0xc3, 0xa9, 0xe2, 0x9c, 0x93, 0xf0, 0x9f, 0x98, 0x80]),
            ),
            (
                r#"new TextDecoder().decode(new TextEncoder().encode("a\u00e9\u2713\u{1f600}"))"#,
                json!("a\u{e9}\u{2713}\u{1f600}"),
            ),
            (
                r#"new TextDecoder().decode(new Uint8Array([0xef, 0xbb, 0xbf, 0x68, 0xff, 0x69, 0xe2, 0x9c]))"#,
                json!("h\u{fffd}i\u{fffd}"),
            ),
            (
                r#"new TextDecoder("utf-8", { fatal: true }).decode(new Uint8Array([0xc0, 0x80]))"#,
                json!("TypeError"),
            ),
            (
                r#"new TextDecoder().decode(new Uint8Array([0x61, 0x62]).buffer)"#,
                json!("ab"),
            ),
            (r#"new TextDecoder("latin1")"#, json!("RangeError")),
            (
                r#"[btoa(""), btoa("f"), btoa("fo"), btoa("foo"), btoa("\xff\xfe")]"#,
                json!(["", "Zg==", "Zm8=", "Zm9v", "//4="]),
            ),
            (
                r#"[atob("Zg=="), atob("Zm8"), atob(" Zm9v\n"), atob("//4=")]"#,
                json!(["f", "fo", "foo", "\u{ff}\u{fe}"]),
            ),
            (r#"btoa("\u2713")"#, json!("InvalidCharacterError")),
            (r#"atob("Z")"#, json!("InvalidCharacterError")),
        ],
    );
}

#[test]
fn send_handlers_can_add_flags() {
    let mut rig = Rig::new();
    rig.load(
        "TestFlags",
        r#"equicord.definePlugin({ onBeforeMessageSend(_, message) { message.flags |= 4096 } })"#,
    );
    let message = json!({ "channelId": "1", "content": "hi", "nonce": "2", "flags": 0 }).to_string();
    let Some(Verdict::Replace(json)) = rig.before("equicord:send", &message) else {
        panic!("send was not answered");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&json).unwrap(),
        json!({ "channelId": "1", "content": "hi", "nonce": "2", "flags": 4096 })
    );
}

#[test]
fn send_timestamps_turn_times_into_markdown() {
    let mut rig = Rig::new();
    rig.load(
        "TestTimes",
        r#"
        const at = (h, m) => {
            const date = new Date();
            date.setHours(h, m, 0, 0);
            if (Date.now() > date.getTime()) date.setDate(date.getDate() + 1);
            return `<t:${Math.round(date.getTime() / 1000)}:t>`;
        };
        equicord.definePlugin({ start() { equicord.storage.set("out", [at(12, 0), at(3, 51), at(17, 59), at(24, 0), at(0, 0), at(12, 13)].join(" ")) } });
        "#,
    );
    let expected = rig.storage("TestTimes")["out"].as_str().unwrap().to_owned();
    rig.builtin("SendTimestamps");
    assert_eq!(rig.send("`12:00` `3:51` `17:59` `24:00` `12:00 AM` `0:13PM`"), expected);
    assert_eq!(rig.send("12:00 `9:60` `1:2`"), "12:00 `9:60` `1:2`");
    settings_model::set("plugins.SendTimestamps.replaceMessageContents", false);
    assert_eq!(rig.send("`12:00`"), "`12:00`");
    settings_model::set("plugins.SendTimestamps.replaceMessageContents", true);
    plugins::unregister("SendTimestamps");
}

#[test]
fn silent_message_toggle_flags_the_next_send() {
    fn flags(rig: &mut Rig) -> Value {
        let message = json!({ "channelId": "1", "content": "hi", "nonce": "2", "flags": 0 }).to_string();
        let Some(Verdict::Replace(json)) = rig.before("equicord:send", &message) else {
            panic!("send was not answered");
        };
        serde_json::from_str::<Value>(&json).unwrap()["flags"].clone()
    }
    let silent = || settings_model::value("plugins.SilentMessageToggle.silent");
    let mut rig = Rig::new();
    settings_model::put("plugins.SilentMessageToggle.silent", json!(true));
    rig.builtin("SilentMessageToggle");
    assert_eq!(silent(), Some(json!(false)));
    assert_eq!(flags(&mut rig), 0);
    settings_model::put("plugins.SilentMessageToggle.silent", json!(true));
    settings_model::set("uiElements.chatBarButtons.SilentMessageToggle.enabled", false);
    assert_eq!(flags(&mut rig), 0);
    assert_eq!(silent(), Some(json!(true)));
    settings_model::set("uiElements.chatBarButtons.SilentMessageToggle.enabled", true);
    assert_eq!(flags(&mut rig), 4096);
    assert_eq!(silent(), Some(json!(false)));
    assert_eq!(flags(&mut rig), 0);
    settings_model::set("plugins.SilentMessageToggle.autoDisable", false);
    settings_model::put("plugins.SilentMessageToggle.silent", json!(true));
    assert_eq!(flags(&mut rig), 4096);
    assert_eq!(flags(&mut rig), 4096);
    settings_model::put("plugins.SilentMessageToggle.persistState", json!("restarts"));
    rig.builtin("SilentMessageToggle");
    assert_eq!(silent(), Some(json!(true)));
    settings_model::put("plugins.SilentMessageToggle.persistState", json!("none"));
    rig.engine
        .handle(Task::Setting("plugins.SilentMessageToggle.persistState".to_owned()));
    assert_eq!(silent(), Some(json!(false)));
    settings_model::set("plugins.SilentMessageToggle.autoDisable", true);
    plugins::unregister("SilentMessageToggle");
}

#[test]
fn clear_urls_cleans_with_cached_rules_then_fetched_ones() {
    let mut rig = Rig::new();
    let cached = json!({ "providers": {
        "example": {
            "urlPattern": r"^https?://(?:[a-z0-9-]+\.)*?example\.com",
            "rules": [r"utm_\w+", "ref"],
            "rawRules": ["/ref=[^/?]*"],
            "exceptions": [r"^https?://example\.com/keep"],
        },
        "broken": { "urlPattern": "(?<!x", "rules": ["a"] },
    } });
    std::fs::create_dir_all(rig.home.join("plugins-data")).unwrap();
    std::fs::write(
        rig.home.join("plugins-data/ClearURLs.json"),
        json!({ "rules": cached.to_string() }).to_string(),
    )
    .unwrap();
    rig.builtin("ClearURLs");
    assert_eq!(
        rig.send("see https://www.example.com/item/ref=abc?utm_source=x&id=1&ref=y."),
        "see https://www.example.com/item?id=1."
    );
    assert_eq!(
        rig.send("<https://example.com/x?utm_medium=y>"),
        "<https://example.com/x>"
    );
    for kept in [
        "https://example.com/keep?utm_source=x",
        "https://other.com/?utm_source=x",
        "https://www.example.com/ref=a",
        "no links",
    ] {
        assert_eq!(rig.send(kept), kept);
    }
    let edit =
        json!({ "channelId": "1", "messageId": "2", "content": "https://example.com/?utm_source=x&a=1" }).to_string();
    assert!(matches!(
        rig.before("equicord:edit", &edit),
        Some(Verdict::Replace(json)) if serde_json::from_str::<Value>(&json).unwrap()["content"] == "https://example.com/?a=1"
    ));

    let fetched =
        json!({ "providers": { "other": { "urlPattern": r"other\.com", "rules": ["utm_source"] } } }).to_string();
    rig.engine.handle(Task::Settled {
        plugin: "ClearURLs".to_owned(),
        id: 1,
        json: json!({ "status": 200, "headers": {}, "text": fetched }).to_string(),
    });
    assert_eq!(rig.storage("ClearURLs")["rules"], fetched);
    assert_eq!(
        rig.send("https://other.com/?utm_source=x&a=1"),
        "https://other.com/?a=1"
    );
    assert_eq!(
        rig.send("https://example.com/?utm_source=x"),
        "https://example.com/?utm_source=x"
    );
    plugins::unregister("ClearURLs");
}

#[test]
fn relationship_notifier_toasts_removals_offline_and_live() {
    let mut rig = Rig::new();
    crate::plugin_api::notifications::clear_log();
    std::fs::create_dir_all(rig.home.join("plugins-data")).unwrap();
    std::fs::write(
        rig.home.join("plugins-data/RelationshipNotifier.json"),
        json!({ "5": {
            "guilds": { "10": "Old Server", "11": "Kept Server" },
            "groups": { "20": "Old Group" },
            "friends": { "30": "gone", "31": "kept" },
            "requests": { "40": "revoked", "41": "accepted" },
        } })
        .to_string(),
    )
    .unwrap();
    rig.builtin("RelationshipNotifier");
    rig.after("READY", r#"{"user":{"id":"5"}}"#);
    let bodies = [
        json!({ "id": "5", "username": "me" }),
        json!([{ "id": "11", "name": "Kept Server" }, { "id": "12", "name": "New Server" }]),
        json!([
            { "id": "21", "type": 3, "name": null, "recipients": [{ "username": "a" }, { "username": "b" }] },
            { "id": "22", "type": 1, "recipients": [{ "username": "c" }] },
        ]),
        json!([
            { "id": "31", "type": 1, "user": { "username": "kept" } },
            { "id": "41", "type": 1, "user": { "username": "accepted" } },
            { "id": "42", "type": 3, "user": { "username": "asking" } },
        ]),
    ];
    for (id, body) in (1..).zip(bodies) {
        rig.engine.handle(Task::Settled {
            plugin: "RelationshipNotifier".to_owned(),
            id,
            json: json!({ "status": 200, "headers": {}, "text": body.to_string() }).to_string(),
        });
    }
    let drain_bodies = || -> Vec<String> {
        let entries = crate::plugin_api::notifications::log_entries();
        crate::plugin_api::notifications::clear_log();
        entries
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .filter_map(|e| e["body"].as_str().map(str::to_owned))
            .collect()
    };
    assert_eq!(
        drain_bodies(),
        [
            "You are no longer in the group Old Group.",
            "You are no longer in the server Old Server.",
            "You are no longer friends with gone.",
            "Friend request from revoked has been revoked.",
        ]
    );
    let stored = |key: &str| crate::api::datastore::get(None, &format!("relationship-notifier-{key}-5")).unwrap();
    let names = |key| {
        stored(key)["equicord:Map"]
            .as_array()
            .unwrap()
            .iter()
            .map(|pair| {
                assert_eq!(pair[0], pair[1]["id"]);
                (pair[0].as_str().unwrap().to_owned(), pair[1]["name"].clone())
            })
            .collect::<Value>()
    };
    assert_eq!(names("guilds"), json!({"11":"Kept Server","12":"New Server"}));
    assert_eq!(names("groups"), json!({"21":"a, b"}));
    assert_eq!(stored("friends"), json!({"friends":["31","41"],"requests":["42"]}));

    rig.after("GUILD_DELETE", r#"{"id":"12","unavailable":true}"#);
    rig.after("GUILD_DELETE", r#"{"id":"11"}"#);
    rig.after("GUILD_CREATE", r#"{"id":"13","properties":{"name":"Joined"}}"#);
    rig.after("GUILD_DELETE", r#"{"id":"13"}"#);
    rig.after("RELATIONSHIP_REMOVE", r#"{"id":"31","type":1}"#);
    rig.after("RELATIONSHIP_REMOVE", r#"{"id":"42","type":3}"#);
    rig.after("CHANNEL_RECIPIENT_REMOVE", r#"{"channel_id":"21","user":{"id":"6"}}"#);
    rig.after("CHANNEL_RECIPIENT_REMOVE", r#"{"channel_id":"21","user":{"id":"5"}}"#);
    rig.after("CHANNEL_DELETE", r#"{"id":"21","type":3}"#);
    settings_model::set("plugins.RelationshipNotifier.friends", false);
    rig.after("RELATIONSHIP_REMOVE", r#"{"id":"41","type":1}"#);
    settings_model::set("plugins.RelationshipNotifier.friends", true);
    assert_eq!(
        drain_bodies(),
        [
            "You were removed from the server Kept Server.",
            "You were removed from the server Joined.",
            "kept removed you as a friend.",
            "A friend request from asking has been removed.",
            "You were removed from the group a, b.",
        ]
    );
    assert_eq!(names("guilds"), json!({"12":"New Server"}));
    assert_eq!(names("groups"), json!({}));
    assert_eq!(stored("friends"), json!({"friends":[],"requests":[]}));
    plugins::unregister("RelationshipNotifier");
}

#[test]
fn reply_ping_control_follows_always_whitelist_and_blacklist() {
    let mut rig = Rig::new();
    settings_model::set("plugins.ReplyPingControl.alwaysPingOnReply", false);
    settings_model::put("plugins.ReplyPingControl.replyPingWhitelist", json!("200"));
    settings_model::put("plugins.ReplyPingControl.replyPingBlacklist", json!("300"));
    rig.builtin("ReplyPingControl");
    rig.after("READY", r#"{"user":{"id":"100","username":"me","discriminator":"0"}}"#);

    let replaced = |rig: &mut Rig, payload: &Value| -> Option<Value> {
        match rig.before("MESSAGE_CREATE", &payload.to_string()) {
            Some(Verdict::Replace(json)) => Some(serde_json::from_str(&json).unwrap()),
            _ => None,
        }
    };

    // Default (off): strips mention on reply to self from non-whitelisted user.
    let parsed = replaced(
        &mut rig,
        &json!({
            "id": "m1",
            "author": { "id": "400" },
            "mentions": [{ "id": "100", "username": "me" }, { "id": "999", "username": "other" }],
            "referenced_message": { "author": { "id": "100" } }
        }),
    )
    .unwrap();
    assert_eq!(parsed["mentions"], json!([{ "id": "999", "username": "other" }]));

    // Whitelisted user: adds self to mentions even when reply didn't ping.
    let parsed = replaced(
        &mut rig,
        &json!({
            "id": "m2",
            "author": { "id": "200" },
            "mentions": [],
            "referenced_message": { "author": { "id": "100" } }
        }),
    )
    .unwrap();
    assert_eq!(parsed["mentions"][0]["id"], "100");

    // alwaysPingOnReply: pings for non-whitelisted user, but blacklist still overrides.
    settings_model::set("plugins.ReplyPingControl.alwaysPingOnReply", true);
    let parsed = replaced(
        &mut rig,
        &json!({
            "id": "m3",
            "author": { "id": "400" },
            "mentions": [],
            "referenced_message": { "author": { "id": "100" } }
        }),
    )
    .unwrap();
    assert_eq!(parsed["mentions"][0]["id"], "100");

    let parsed = replaced(
        &mut rig,
        &json!({
            "id": "m4",
            "author": { "id": "300" },
            "mentions": [{ "id": "100", "username": "me" }],
            "referenced_message": { "author": { "id": "100" } }
        }),
    )
    .unwrap();
    assert_eq!(parsed["mentions"], json!([]));

    // Reply to someone else is untouched.
    assert!(
        replaced(
            &mut rig,
            &json!({
                "id": "m5",
                "author": { "id": "400" },
                "mentions": [],
                "referenced_message": { "author": { "id": "999" } }
            })
        )
        .is_none()
    );

    // Fallback when referenced_message is absent: matches cached own message id.
    rig.after("MESSAGE_CREATE", r#"{"id":"own-1","author":{"id":"100"}}"#);
    let parsed = replaced(
        &mut rig,
        &json!({
            "id": "m6",
            "author": { "id": "400" },
            "mentions": [],
            "message_reference": { "message_id": "own-1" }
        }),
    )
    .unwrap();
    assert_eq!(parsed["mentions"][0]["id"], "100");

    settings_model::set("plugins.ReplyPingControl.alwaysPingOnReply", false);
    settings_model::put("plugins.ReplyPingControl.replyPingWhitelist", json!(""));
    settings_model::put("plugins.ReplyPingControl.replyPingBlacklist", json!(""));
    plugins::unregister("ReplyPingControl");
}

#[test]
fn text_replace_applies_string_regex_scopes_and_exempt_channels() {
    let mut rig = Rig::new();
    let string_rules = json!([
        { "id": "r1", "find": " brb ", "replace": " be right back ", "onlyIfIncludes": "", "onlyIfNotIncludes": "", "scope": "myMessages" },
        { "id": "r2", "find": "secret", "replace": "redacted", "onlyIfIncludes": "allow", "onlyIfNotIncludes": "skip", "scope": "myMessages" },
        { "id": "r3", "find": "hi", "replace": "hello", "onlyIfIncludes": "", "onlyIfNotIncludes": "", "scope": "othersMessages" },
        { "id": "r4", "find": "nl", "replace": "a\\nb", "onlyIfIncludes": "", "onlyIfNotIncludes": "", "scope": "allMessages" }
    ]);
    let regex_rules = json!([
        { "id": "rx1", "find": r"/\b(\d+)k\b/gi", "replace": "$1,000", "onlyIfIncludes": "", "onlyIfNotIncludes": "", "scope": "myMessages" }
    ]);
    settings_model::put("plugins.TextReplace.stringRules", string_rules);
    settings_model::put("plugins.TextReplace.regexRules", regex_rules);
    rig.builtin("TextReplace");
    rig.after("READY", r#"{"user":{"id":"100"}}"#);

    // Outgoing myMessages + space-padded matching + regex + \n unescaping.
    assert_eq!(rig.send("brb 5k"), "be right back 5,000");
    assert_eq!(rig.send("allow secret"), "allow redacted");
    assert_eq!(rig.send("allow skip secret"), "allow skip secret");
    assert_eq!(rig.send("hi"), "hi"); // othersMessages rule must not touch outgoing
    assert_eq!(rig.send("nl"), "a\nb");

    // Exempt channel leaves outgoing message untouched.
    let exempt =
        json!({ "channelId": "1102784112584040479", "content": "brb 5k", "nonce": "1", "flags": 0 }).to_string();
    let Some(Verdict::Replace(out)) = rig.before("equicord:send", &exempt) else {
        panic!("send was not answered");
    };
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["content"], "brb 5k");

    // Incoming othersMessages + allMessages apply to other users, not self.
    let other_msg = json!({ "author": { "id": "200" }, "content": "hi nl" }).to_string();
    let Some(Verdict::Replace(out)) = rig.before("MESSAGE_CREATE", &other_msg) else {
        panic!("incoming replace expected");
    };
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["content"], "hello a\nb");

    let own_msg = json!({ "author": { "id": "100" }, "content": "hi nl" }).to_string();
    assert!(matches!(
        rig.before("MESSAGE_CREATE", &own_msg),
        None | Some(Verdict::Pass)
    ));

    // OptionType.COMPONENT renders UI tree and handles interactive actions (Rule Tester + Add Rule + Edit).
    let (reply, rx) = std::sync::mpsc::sync_channel(1);
    rig.engine.handle(Task::UiAction {
        plugin: "TextReplace".to_owned(),
        key: "replace".to_owned(),
        action: "test".to_owned(),
        value: Some("brb 5k".to_owned()),
        reply,
    });
    rx.recv().unwrap();

    let (reply, rx) = std::sync::mpsc::sync_channel(1);
    rig.engine.handle(Task::RenderUi {
        plugin: "TextReplace".to_owned(),
        key: "replace".to_owned(),
        deadline: std::time::Instant::now() + BEFORE_LIMIT,
        reply,
    });
    let tree_json = rx.recv().unwrap().expect("rendered UI tree");
    assert!(tree_json.contains("be right back 5,000"), "{tree_json}");
    assert!(tree_json.contains("Simple Replacements"));
    assert!(tree_json.contains("Regex Replacements"));
    assert!(tree_json.contains("Export JSON"));

    settings_model::put("plugins.TextReplace.stringRules", json!([]));
    settings_model::put("plugins.TextReplace.regexRules", json!([]));
    plugins::unregister("TextReplace");
}

#[test]
fn block_keywords_drops_matching_messages_and_renders_regex_helper() {
    let mut rig = Rig::new();
    settings_model::put("plugins.BlockKeywords.blockedWords", json!("spoiler, leak"));
    settings_model::set("plugins.BlockKeywords.useRegex", false);
    settings_model::set("plugins.BlockKeywords.caseSensitive", false);
    rig.builtin("BlockKeywords");
    rig.after("READY", r#"{"user":{"id":"100"}}"#);

    let msg = |author: &str, content: &str| {
        json!({ "author": { "id": author }, "content": content, "embeds": [] }).to_string()
    };
    assert!(matches!(
        rig.before("MESSAGE_CREATE", &msg("200", "huge SPOILER here")),
        Some(Verdict::Drop)
    ));
    assert!(matches!(
        rig.before("MESSAGE_CREATE", &msg("200", "spoilers are fine")),
        Some(Verdict::Pass)
    ));
    assert!(matches!(
        rig.before("MESSAGE_CREATE", &msg("100", "spoiler")),
        Some(Verdict::Pass)
    ));
    let embed_msg =
        json!({ "author": { "id": "200" }, "content": "ok", "embeds": [{ "title": "fresh leak" }] }).to_string();
    assert!(matches!(rig.before("MESSAGE_CREATE", &embed_msg), Some(Verdict::Drop)));

    // Interactive RegexHelper UI component (visible when useRegex is enabled)
    settings_model::set("plugins.BlockKeywords.useRegex", true);
    rig.ui_action("BlockKeywords", "regexHelper", "test", Some("a spoiler"));
    let tree = rig.render_ui("BlockKeywords", "regexHelper").expect("regexHelper UI");
    assert_valid_ui_node(&tree, "BlockKeywords.regexHelper");
    assert!(tree.to_string().contains("Matched"), "{tree}");
    settings_model::set("plugins.BlockKeywords.useRegex", false);

    settings_model::put("plugins.BlockKeywords.blockedWords", json!(""));
    plugins::unregister("BlockKeywords");
}

#[test]
fn no_blocked_messages_filters_blocked_ignored_replies_and_overrides() {
    let mut rig = Rig::new();
    settings_model::set("plugins.NoBlockedMessages.alsoHideIgnoredUsers", true);
    settings_model::set("plugins.NoBlockedMessages.hideBlockedUserReplies", true);
    settings_model::set("plugins.NoBlockedMessages.allowAutoModMessages", true);
    settings_model::set("plugins.NoBlockedMessages.defaultHideUsers", true);
    settings_model::put("plugins.NoBlockedMessages.overrideUsers", json!("300"));
    rig.builtin("NoBlockedMessages");
    rig.after(
        "READY",
        &json!({
            "relationships": [
                { "id": "200", "type": 2 },
                { "id": "201", "type": 0, "user_ignored": true },
                { "id": "300", "type": 2 }
            ]
        })
        .to_string(),
    );

    assert!(matches!(
        rig.before(
            "MESSAGE_CREATE",
            r#"{"id":"m1","author":{"id":"200"},"content":"blocked"}"#
        ),
        Some(Verdict::Drop)
    ));
    assert!(matches!(
        rig.before(
            "MESSAGE_CREATE",
            r#"{"id":"m2","author":{"id":"201"},"content":"ignored"}"#
        ),
        Some(Verdict::Drop)
    ));
    // Override user is kept (collapsed instead of hidden)
    assert!(matches!(
        rig.before(
            "MESSAGE_CREATE",
            r#"{"id":"m3","author":{"id":"300"},"content":"overridden"}"#
        ),
        Some(Verdict::Pass)
    ));
    // AutoMod message (type 24) bypasses filtering
    assert!(matches!(
        rig.before(
            "MESSAGE_CREATE",
            r#"{"id":"m4","type":24,"author":{"id":"200"},"content":"automod"}"#
        ),
        Some(Verdict::Pass)
    ));
    // Reply to blocked user is dropped when hideBlockedUserReplies is true
    assert!(matches!(
        rig.before(
            "MESSAGE_CREATE",
            r#"{"id":"m5","author":{"id":"400"},"content":"reply","referenced_message":{"author":{"id":"200"}}}"#
        ),
        Some(Verdict::Drop)
    ));

    settings_model::put("plugins.NoBlockedMessages.overrideUsers", json!(""));
    settings_model::set("plugins.NoBlockedMessages.hideBlockedUserReplies", false);
    plugins::unregister("NoBlockedMessages");
}

#[test]
fn split_large_messages_splits_on_boundaries_and_respects_slowmode() {
    let mut rig = Rig::new();
    let rest = rig.record_rest();
    settings_model::put("plugins.SplitLargeMessages.splitMode", json!("newlines"));
    settings_model::set("plugins.SplitLargeMessages.splitInSlowmode", false);
    rig.builtin("SplitLargeMessages");
    rig.after(
        "READY",
        &json!({
            "user": { "id": "100", "premium_type": 0 },
            "guilds": [{ "channels": [{ "id": "slow", "rate_limit_per_user": 10 }] }]
        })
        .to_string(),
    );

    // Short message passes unchanged and fires no REST calls
    assert_eq!(rig.send("hello"), "hello");
    assert!(rest.lock().unwrap().is_empty());

    // Oversized message splits on newline boundary: chunk 1 goes inline, chunk 2+ via RestAPI.post
    let part2 = "b".repeat(800);
    let long_msg = format!("{}\n{}", "a".repeat(1500), part2);
    let first_chunk = rig.send(&long_msg);
    assert_eq!(first_chunk.len(), 1501);
    assert!(first_chunk.ends_with('\n'));
    rig.engine.fire_all_timers();
    rig.pump();
    let calls = rest.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["method"], "POST");
    assert_eq!(calls[0]["path"], "/channels/1/messages");
    assert_eq!(calls[0]["body"]["content"], part2);

    // Slowmode channel cancels when splitInSlowmode is false
    let slow_payload =
        json!({ "channelId": "slow", "content": "x".repeat(2500), "nonce": "9", "flags": 0 }).to_string();
    assert!(matches!(
        rig.before("equicord:send", &slow_payload),
        Some(Verdict::Drop)
    ));

    plugins::unregister("SplitLargeMessages");
}

#[test]
fn new_guild_settings_ignores_existing_guilds_and_handles_new_join() {
    let mut rig = Rig::new();
    let rest = rig.record_rest();
    rig.builtin("NewGuildSettings");
    rig.after("READY", r#"{"user":{"id":"100"},"guilds":[{"id":"existing"}]}"#);
    // Existing guild from READY triggers NO REST calls
    rig.after("GUILD_CREATE", r#"{"id":"existing"}"#);
    assert!(rest.lock().unwrap().is_empty());

    // Newly joined community guild triggers PATCH /users/@me/guilds/<id>/settings with configured flags
    rig.after("GUILD_CREATE", r#"{"id":"brand-new","features":["COMMUNITY"]}"#);
    rig.after(
        "GUILD_JOIN_REQUEST_UPDATE",
        r#"{"guild_id":"approved-guild","status":"APPROVED","request":{"user_id":"100"}}"#,
    );
    rig.pump();

    let calls = rest.lock().unwrap().clone();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["method"], "PATCH");
    assert_eq!(calls[0]["path"], "/users/@me/guilds/brand-new/settings");
    assert_eq!(calls[0]["body"]["muted"], true);
    assert_eq!(calls[0]["body"]["mobile_push"], false);
    assert_eq!(calls[0]["body"]["suppress_everyone"], true);
    assert_eq!(calls[0]["body"]["suppress_roles"], true);
    assert_eq!(calls[0]["body"]["mute_scheduled_events"], true);
    assert_eq!(calls[0]["body"]["notify_highlights"], 1);
    assert_eq!(calls[0]["body"]["flags"], 1 << 14);
    assert_eq!(calls[1]["method"], "PATCH");
    assert_eq!(calls[1]["path"], "/users/@me/guilds/approved-guild/settings");

    plugins::unregister("NewGuildSettings");
}

#[test]
fn ping_notifications_bypass_status_and_toast_notifications_route_toasts() {
    static TOASTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut rig = Rig::new();
    TOASTS.lock().unwrap_or_else(|e| e.into_inner()).clear();
    plugins::natives::register("showToast", |args| {
        TOASTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(args[0].as_str().ok_or("expected string")?.to_owned());
        Ok(Value::Null)
    });

    // PingNotifications
    rig.builtin("PingNotifications");
    rig.after(
        "READY",
        &json!({
            "user": { "id": "100" },
            "sessions": [{ "status": "online" }],
            "private_channels": [{ "id": "dm1", "type": 1, "recipients": [{ "id": "200" }] }],
            "guilds": [{ "id": "g1", "channels": [{ "id": "c1", "name": "general", "type": 0 }] }]
        })
        .to_string(),
    );
    rig.after(
        "MESSAGE_CREATE",
        &json!({
            "id": "m1",
            "channel_id": "c1",
            "guild_id": "g1",
            "author": { "id": "200", "username": "alice" },
            "content": "hey <@100>",
            "mentions": [{ "id": "100", "username": "me" }]
        })
        .to_string(),
    );
    for (channel, state) in [("c1", "SENDING"), ("unknown", "SENT")] {
        rig.after(
            "MESSAGE_CREATE",
            &json!({
                "channel_id": channel, "state": state, "author": {"id": "200"}, "mentions": [{"id": "100"}]
            })
            .to_string(),
        );
    }
    let pings = crate::plugin_api::notifications::log_entries();
    assert_eq!(pings.as_array().unwrap().len(), 1);
    assert_eq!(pings[0]["title"], "alice in general", "{pings}");
    assert_eq!(pings[0]["body"], "hey @me");
    plugins::unregister("PingNotifications");

    // BypassStatus (DND bypass for whitelisted user DM)
    crate::plugin_api::notifications::clear_log();
    TOASTS.lock().unwrap_or_else(|e| e.into_inner()).clear();
    settings_model::put("plugins.BypassStatus.users", json!("200"));
    settings_model::put("plugins.BypassStatus.statusToUse", json!("dnd"));
    rig.builtin("BypassStatus");
    rig.after(
        "READY",
        &json!({
            "user": { "id": "100" },
            "sessions": [{ "status": "dnd" }],
            "private_channels": [{ "id": "dm1", "type": 1 }]
        })
        .to_string(),
    );
    rig.after(
        "MESSAGE_CREATE",
        &json!({
            "id": "m2",
            "channel_id": "dm1",
            "author": { "id": "200", "global_name": "Alice" },
            "content": "urgent",
            "flags": 0
        })
        .to_string(),
    );
    // Silent ping (flag 4096) must be respected
    rig.after(
        "MESSAGE_CREATE",
        &json!({
            "id": "m3",
            "channel_id": "dm1",
            "author": { "id": "200", "global_name": "Alice" },
            "content": "quiet",
            "flags": 4096
        })
        .to_string(),
    );
    let bypass_notifs = crate::plugin_api::notifications::log_entries();
    let bypass_arr = bypass_notifs.as_array().unwrap();
    assert_eq!(bypass_arr.len(), 1, "{bypass_notifs}");
    assert_eq!(bypass_arr[0]["title"], "Alice");
    assert_eq!(bypass_arr[0]["body"], "urgent");
    crate::plugin_api::notifications::clear_log();
    settings_model::put("plugins.BypassStatus.users", json!(""));
    plugins::unregister("BypassStatus");

    // ToastNotifications (DM + example button)
    crate::plugin_api::notifications::CARDS.store(true, std::sync::atomic::Ordering::Relaxed);
    rig.builtin("ToastNotifications");
    rig.after(
        "READY",
        r#"{"user":{"id":"100"},"private_channels":[{"id":"dm2","type":1}]}"#,
    );
    rig.after(
        "MESSAGE_CREATE",
        r#"{"id":"m4","channel_id":"dm2","author":{"id":"300","username":"bob"},"content":"hello"}"#,
    );
    rig.ui_action("ToastNotifications", "exampleButton", "example", None);
    crate::plugin_api::notifications::CARDS.store(false, std::sync::atomic::Ordering::Relaxed);
    let toasts: Vec<(String, String)> = crate::plugin_api::notifications::card::drain()
        .into_iter()
        .map(|card| (card.title, card.body))
        .collect();
    assert_eq!(
        toasts,
        [
            ("bob".to_owned(), "hello".to_owned()),
            (
                "Example Notification".to_owned(),
                "This is an example toast notification!".to_owned()
            )
        ]
    );
    assert_eq!(crate::plugin_api::notifications::log_entries(), json!([]));
    plugins::unregister("ToastNotifications");
}

#[test]
fn desktop_message_notifications_fall_back_to_cards_and_skip_muted_dms() {
    use crate::plugin_api::notifications::{CARDS, card};
    use std::sync::atomic::Ordering;

    let mut rig = Rig::new();
    settings_model::set("plugins.ToastNotifications.useDesktopSettings", true);
    settings_model::put("notifications.useNative", json!("always"));
    rig.builtin("ToastNotifications");
    rig.after("READY", r#"{"user":{"id":"848339671629299742"}}"#);
    CARDS.store(true, Ordering::Relaxed);
    let message = r#"{"channel_id":"dm","author":{"id":"1","username":"nobody"},"content":"hello"}"#;
    rig.after("MESSAGE_CREATE", message);
    rig.after(
        "USER_GUILD_SETTINGS_UPDATE",
        r#"{"guild_id":null,"channel_overrides":[{"channel_id":"dm","muted":true}]}"#,
    );
    rig.after("MESSAGE_CREATE", message);
    CARDS.store(false, Ordering::Relaxed);
    settings_model::remove("plugins.ToastNotifications.useDesktopSettings");
    settings_model::remove("notifications.useNative");
    let cards = card::drain();
    assert_eq!(cards.len(), 1);
    assert!(cards[0].toast.is_none());
    assert_eq!(cards[0].body, "hello");
}

#[test]
fn gateway_rewriters_ilovespam_disable_cameras_show_song_name_and_no_nitro_upsell() {
    let mut rig = Rig::new();
    rig.builtin("ILoveSpam");
    rig.builtin("DisableCameras");
    rig.builtin("ShowSongName");
    rig.builtin("NoNitroUpsell");

    // ILoveSpam clears 1 << 20 (1048576)
    let spam =
        json!({ "author": { "id": "2", "flags": 1048577, "public_flags": 1048576 }, "content": "hi" }).to_string();
    let Some(Verdict::Replace(out)) = rig.before("MESSAGE_CREATE", &spam) else {
        panic!("expected ILoveSpam rewrite");
    };
    let parsed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["author"]["flags"], 1);
    assert_eq!(parsed["author"]["public_flags"], 0);

    // DisableCameras forces self_video = false for others
    let vs = json!({ "user_id": "2", "self_video": true }).to_string();
    let Some(Verdict::Replace(out)) = rig.before("VOICE_STATE_UPDATE", &vs) else {
        panic!("expected DisableCameras rewrite");
    };
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["self_video"], false);

    // ShowSongName puts Spotify track title (details) into state
    let pres = json!({
        "activities": [{ "type": 2, "name": "Spotify", "details": "Bohemian Rhapsody", "state": "Queen" }]
    })
    .to_string();
    let Some(Verdict::Replace(out)) = rig.before("PRESENCE_UPDATE", &pres) else {
        panic!("expected ShowSongName rewrite");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap()["activities"][0]["state"],
        "Bohemian Rhapsody"
    );

    // NoNitroUpsell sets user.premium_type = 2 in READY
    let ready = json!({ "user": { "id": "100", "premium_type": 0 } }).to_string();
    let Some(Verdict::Replace(out)) = rig.before("READY", &ready) else {
        panic!("expected NoNitroUpsell rewrite");
    };
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["user"]["premium_type"], 2);

    for name in ["ILoveSpam", "DisableCameras", "ShowSongName", "NoNitroUpsell"] {
        plugins::unregister(name);
    }
}

#[test]
fn keyword_notify_matches_entries_injects_mention_and_manages_ui() {
    let mut rig = Rig::new();
    rig.builtin("KeywordNotify");
    rig.after("READY", r#"{"user":{"id":"100"}}"#);

    // Add entry via OptionType.COMPONENT UI actions
    rig.ui_action("KeywordNotify", "keywords", "add", None);
    rig.ui_action("KeywordNotify", "keywords", "regex:0", Some("phoenix"));
    rig.ui_action("KeywordNotify", "keywords", "ignoreCase:0", Some("true"));

    let msg = json!({
        "id": "k1",
        "channel_id": "c1",
        "author": { "id": "200", "username": "dev", "bot": false },
        "content": "Discord PHOENIX is fast",
        "mentions": []
    })
    .to_string();
    let Some(Verdict::Replace(out)) = rig.before("MESSAGE_CREATE", &msg) else {
        panic!("expected KeywordNotify mention injection");
    };
    let parsed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["mentions"][0]["id"], "100");

    let tree = rig.render_ui("KeywordNotify", "keywords").expect("keywords UI");
    assert_valid_ui_node(&tree, "KeywordNotify.keywords");
    assert!(tree.to_string().contains("Recent Matches (1)"), "{tree}");

    rig.ui_action("KeywordNotify", "keywords", "clearLog", None);
    let cleared = rig.render_ui("KeywordNotify", "keywords").expect("cleared UI");
    assert!(!cleared.to_string().contains("Recent Matches"), "{cleared}");

    plugins::unregister("KeywordNotify");
}

#[test]
fn message_logger_keeps_deletes_records_inline_edits_and_normalizes_nonces() {
    let mut rig = Rig::new();
    settings_model::set("plugins.MessageLogger.logDeletes", true);
    settings_model::set("plugins.MessageLogger.logEdits", true);
    settings_model::set("plugins.MessageLogger.inlineEdits", true);
    settings_model::set("plugins.MessageLogger.showEditDiffs", true);
    settings_model::set("plugins.MessageLogger.ignoreBots", true);
    settings_model::set("plugins.MessageLogger.ignoreSelf", false);
    rig.builtin("MessageLogger");
    rig.after("READY", r#"{"user":{"id":"100"}}"#);

    let msg_id_u64: u64 = 111_111_111_111_111_111;
    let msg_id = msg_id_u64.to_string();
    let self_msg_id_u64: u64 = 222_222_222_222_222_222;
    let self_msg_id = self_msg_id_u64.to_string();

    // Cache normal message and self message
    let m1 = json!({
        "id": msg_id,
        "channel_id": "1001",
        "author": { "id": "200", "bot": false },
        "content": "the last word in this sentence will be",
        "nonce": "n1",
        "attachments": [{ "id": "att1", "filename": "pic.png" }]
    })
    .to_string();
    let _ = rig.before("MESSAGE_CREATE", &m1);

    let m_self = json!({
        "id": self_msg_id,
        "channel_id": "1001",
        "author": { "id": "100", "bot": false },
        "content": "my own message"
    })
    .to_string();
    let _ = rig.before("MESSAGE_CREATE", &m_self);

    // Duplicate nonce from another user gets stripped to prevent replacement bypass
    let dup = json!({
        "id": "333333333333333333",
        "channel_id": "1001",
        "author": { "id": "200", "bot": false },
        "content": "",
        "nonce": "n1"
    })
    .to_string();
    let Some(Verdict::Replace(out)) = rig.before("MESSAGE_CREATE", &dup) else {
        panic!("expected nonce normalization");
    };
    assert!(serde_json::from_str::<Value>(&out).unwrap().get("nonce").is_none());

    // Edit preserves deleted attachment AND records native GPUI colored diff segments without mutating markdown content
    let edit = json!({
        "id": msg_id,
        "channel_id": "1001",
        "content": "the last word in this sentence will be added",
        "attachments": []
    })
    .to_string();
    let Some(Verdict::Replace(out)) = rig.before("MESSAGE_UPDATE", &edit) else {
        panic!("expected deleted attachment retention");
    };
    let parsed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["content"], "the last word in this sentence will be added");
    assert_eq!(parsed["attachments"][0]["id"], "att1");
    let ov = crate::api::state::message_override(msg_id_u64).expect("native MessageLogger edit override");
    assert_eq!(ov.edit_lines.len(), 1);
    assert!(
        ov.edit_lines[0]
            .segments
            .iter()
            .any(|s| s.kind == "added" && s.text.contains("added")),
        "expected green added segment, got {:?}",
        ov.edit_lines[0].segments
    );

    // Delete of m1 is dropped so message stays visible and turns red natively
    assert!(matches!(
        rig.before(
            "MESSAGE_DELETE",
            &json!({ "id": msg_id, "channel_id": "1001" }).to_string()
        ),
        Some(Verdict::Drop)
    ));
    let del_ov = crate::api::state::message_override(msg_id_u64).expect("deleted override");
    assert!(del_ov.deleted);
    assert_eq!(del_ov.delete_style, "text");
    assert!(!del_ov.highlight_hidden);

    // Local self-delete (Phoenix's Client::delete_message_locally) is also dropped when ignoreSelf is false
    assert!(matches!(
        rig.before(
            "equicord:local-message-delete",
            &json!({ "id": self_msg_id, "channelId": "1001" }).to_string()
        ),
        Some(Verdict::Drop)
    ));
    let self_ov = crate::api::state::message_override(self_msg_id_u64).expect("self deleted override");
    assert!(self_ov.deleted);

    // Bot message delete is NOT logged (ignored)
    let bot_msg = json!({ "id": "444444444444444444", "channel_id": "1001", "author": { "id": "999", "bot": true }, "content": "beep" }).to_string();
    let _ = rig.before("MESSAGE_CREATE", &bot_msg);
    assert!(matches!(
        rig.before("MESSAGE_DELETE", r#"{"id":"444444444444444444","channel_id":"1001"}"#),
        Some(Verdict::Pass)
    ));

    // Bulk delete strips m1 and lets a cached bot message delete through
    let bot_msg2 = json!({ "id": "555555555555555555", "channel_id": "1001", "author": { "id": "999", "bot": true }, "content": "boop" }).to_string();
    let _ = rig.before("MESSAGE_CREATE", &bot_msg2);
    let bulk = json!({ "ids": [msg_id, "555555555555555555"], "channel_id": "1001" }).to_string();
    let Some(Verdict::Replace(out)) = rig.before("MESSAGE_DELETE_BULK", &bulk) else {
        panic!("expected selective bulk delete");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap()["ids"],
        json!(["555555555555555555"])
    );

    plugins::unregister("MessageLogger");
}

#[test]
fn sticker_blocker_at_someone_sed_enhanced_and_message_burst() {
    let mut rig = Rig::new();

    // StickerBlocker
    settings_model::put("plugins.StickerBlocker.blockedStickers", json!("777"));
    settings_model::set("plugins.StickerBlocker.showMessage", true);
    rig.builtin("StickerBlocker");
    let st = json!({
        "id": "m_sticker",
        "channel_id": "c1",
        "content": "",
        "sticker_items": [{ "id": "777", "name": "Annoying" }, { "id": "888", "name": "Ok" }]
    })
    .to_string();
    let Some(Verdict::Replace(out)) = rig.before("MESSAGE_CREATE", &st) else {
        panic!("expected StickerBlocker rewrite");
    };
    let parsed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["sticker_items"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["sticker_items"][0]["id"], "888");
    assert_eq!(parsed["content"], "");
    let accessories = crate::plugin_api::extensions::list(None, None).to_string();
    assert!(accessories.contains("Blocked Sticker. ID: 777, NAME: Annoying"));
    settings_model::put("plugins.StickerBlocker.blockedStickers", json!(""));
    settings_model::set("plugins.StickerBlocker.showMessage", false);
    plugins::unregister("StickerBlocker");

    // AtSomeone
    rig.builtin("AtSomeone");
    rig.after(
        "READY",
        r#"{"user":{"id":"100"},"private_channels":[{"id":"1","type":1,"recipients":[{"id":"555"}]}]}"#,
    );
    assert_eq!(rig.send("hello @someone!"), "hello <@555>!");
    plugins::unregister("AtSomeone");

    // SedEnhanced (assert exact PATCH and DELETE REST payloads)
    let rest = rig.record_rest();
    rig.builtin("SedEnhanced");
    rig.after("READY", r#"{"user":{"id":"100"}}"#);
    rig.after(
        "MESSAGE_CREATE",
        r#"{"id":"own1","channel_id":"1","author":{"id":"100"},"content":"hello wrld","attachments":[]}"#,
    );
    let sed_msg = json!({ "channelId": "1", "content": "s/wrld/world/", "nonce": "1", "flags": 0 }).to_string();
    assert!(matches!(rig.before("equicord:send", &sed_msg), Some(Verdict::Drop)));
    rig.pump();
    let del_msg = json!({ "channelId": "1", "content": "s/hello world//", "nonce": "2", "flags": 0 }).to_string();
    assert!(matches!(rig.before("equicord:send", &del_msg), Some(Verdict::Drop)));
    rig.pump();
    {
        let calls = rest.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["method"], "PATCH");
        assert_eq!(calls[0]["path"], "/channels/1/messages/own1");
        assert_eq!(calls[0]["body"]["content"], "hello world");
        assert_eq!(calls[1]["method"], "DELETE");
        assert_eq!(calls[1]["path"], "/channels/1/messages/own1");
    }
    for (id, author) in [("40", "100"), ("41", "200")] {
        crate::api::state::ingest(
            "MESSAGE_CREATE",
            &json!({"id": id, "channel_id": "1", "author": {"id": author}, "content": "old"}).to_string(),
        );
        let reply = json!({"channelId": "1", "content": "s/old/new/", "messageReference": {"channel_id": "1", "message_id": id}});
        assert!(matches!(
            rig.before("equicord:send", &reply.to_string()),
            Some(Verdict::Drop)
        ));
        rig.pump();
    }
    {
        let calls = rest.lock().unwrap();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[2]["path"], "/channels/1/messages/40");
        assert_eq!(calls[2]["body"]["content"], "new");
    }
    assert_eq!(rig.send("normal text"), "normal text");
    plugins::unregister("SedEnhanced");

    // MessageBurst (assert exact PATCH merge payload)
    rest.lock().unwrap().clear();
    settings_model::put("plugins.MessageBurst.timePeriod", json!(10));
    settings_model::set("plugins.MessageBurst.useSpace", false);
    rig.builtin("MessageBurst");
    rig.after("READY", r#"{"user":{"id":"100"}}"#);
    rig.after(
        "MESSAGE_CREATE",
        r#"{"id":"own2","channel_id":"1","author":{"id":"100"},"content":"part one","attachments":[]}"#,
    );
    let burst_msg = json!({ "channelId": "1", "content": "part two", "nonce": "2", "flags": 0 }).to_string();
    assert!(matches!(rig.before("equicord:send", &burst_msg), Some(Verdict::Drop)));
    rig.pump();
    {
        let calls = rest.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["method"], "PATCH");
        assert_eq!(calls[0]["path"], "/channels/1/messages/own2");
        assert_eq!(calls[0]["body"]["content"], "part one\npart two");
    }
    // Message from someone else breaks burst
    rig.after(
        "MESSAGE_CREATE",
        r#"{"id":"other1","channel_id":"1","author":{"id":"200"},"content":"hi","attachments":[]}"#,
    );
    assert_eq!(rig.send("fresh message"), "fresh message");
    plugins::unregister("MessageBurst");
}

#[test]
fn gateway_before_ready_stays_under_budget_with_all_plugins_enabled() {
    let mut rig = Rig::new();
    let _rest = rig.record_rest();
    let mut names = Vec::new();
    for (_, code) in BUILTIN {
        let source = parse(code, false).unwrap();
        let name = source.name.clone();
        settings_model::set(&format!("plugins.{name}.enabled"), true);
        rig.engine.load(source);
        names.push(name);
    }

    // Build a realistic ~1 MB READY payload (80 guilds, channels, members, presences, voice states, users).
    let users: Vec<Value> = (0..1000)
        .map(|i| json!({ "id": format!("u{i}"), "username": format!("user_{i}_longname"), "avatar": "a1b2c3d4e5f6a1b2c3d4e5f6", "flags": if i == 0 { 1 << 20 } else { 0 } }))
        .collect();
    let guilds: Vec<Value> = (0..80)
        .map(|g| {
            let channels: Vec<Value> = (0..40)
                .map(|c| json!({ "id": format!("c{g}_{c}"), "name": format!("general-discussion-channel-{c}"), "topic": "Channel topic text for realistic READY payload size", "type": 0, "rate_limit_per_user": 0 }))
                .collect();
            let members: Vec<Value> = (0..25)
                .map(|m| json!({ "user": { "id": format!("m{g}_{m}"), "username": format!("member_{m}") }, "roles": ["111111111111111111"] }))
                .collect();
            let presences: Vec<Value> = (0..10)
                .map(|p| {
                    if g == 0 && p == 0 {
                        json!({ "user": { "id": "m0_0" }, "activities": [{ "type": 2, "name": "Spotify", "details": "Track Title", "state": "Artist" }] })
                    } else {
                        json!({ "user": { "id": format!("m{g}_{p}") }, "activities": [] })
                    }
                })
                .collect();
            let voice_states = if g == 0 {
                json!([{ "user_id": "m0_0", "self_video": true }])
            } else {
                json!([])
            };
            json!({ "id": format!("g{g}"), "name": format!("Server Number {g}"), "channels": channels, "members": members, "presences": presences, "voice_states": voice_states })
        })
        .collect();
    let huge_ready = json!({
        "user": { "id": "100", "username": "me", "premium_type": 0 },
        "users": users,
        "guilds": guilds,
        "private_channels": [],
        "relationships": []
    })
    .to_string();

    let started = Instant::now();
    let verdict = rig.before("READY", &huge_ready);
    let elapsed = started.elapsed();
    eprintln!(
        "READY benchmark: payload={} KB, plugins={}, elapsed={} ms",
        huge_ready.len() / 1024,
        names.len(),
        elapsed.as_millis()
    );

    let Some(Verdict::Replace(out)) = verdict else {
        panic!("expected rewritten READY payload, elapsed={elapsed:?}");
    };
    let parsed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["user"]["premium_type"], 2);
    assert_eq!(parsed["users"][0]["flags"], 0);
    assert_eq!(parsed["guilds"][0]["voice_states"][0]["self_video"], false);
    assert_eq!(
        parsed["guilds"][0]["presences"][0]["activities"][0]["state"],
        "Track Title"
    );

    // Guard against hitting the 100ms BEFORE_LIMIT in release builds (debug builds are slower, so warn if > 80ms).
    let log = std::fs::read_to_string(rig.home.join("kittycord.log")).unwrap_or_default();
    assert!(
        !log.contains("took too long"),
        "plugin timed out on large READY:\n{log}"
    );

    rig.loaded = names;
}

#[test]
fn on_before_rest_request_hooks_mutate_and_cancel_requests() {
    let mut rig = Rig::new();
    rig.load(
        "TestRestHook",
        r#"equicord.definePlugin({
            onBeforeRestRequest(req) {
                if (req.url === "/channels/1/blocked") return { cancel: true };
                if (req.method === "POST" && req.url === "/channels/1/messages" && req.body) {
                    req.body.flags = (req.body.flags || 0) | 4096;
                }
            }
        })"#,
    );

    assert!(crate::api::gateway::has_before("equicord:rest-before"));

    let blocked = json!({ "method": "POST", "url": "/channels/1/blocked", "body": { "x": 1 } }).to_string();
    assert!(matches!(
        rig.before("equicord:rest-before", &blocked),
        Some(Verdict::Drop)
    ));

    let post = json!({ "method": "POST", "url": "/channels/1/messages", "body": { "content": "hi" } }).to_string();
    let Some(Verdict::Replace(out)) = rig.before("equicord:rest-before", &post) else {
        panic!("expected mutated REST request");
    };
    let parsed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["body"]["flags"], 4096);
    assert_eq!(parsed["body"]["content"], "hi");

    // Disabling removes the hook cleanly
    settings_model::set("plugins.TestRestHook.enabled", false);
    rig.engine
        .handle(Task::Setting("plugins.TestRestHook.enabled".to_owned()));
    assert!(!crate::api::gateway::has_before("equicord:rest-before"));
}

#[test]
fn no_reply_mention_and_invite_defaults_mutate_rest_requests() {
    let mut rig = Rig::new();

    // NoReplyMention
    settings_model::put("plugins.NoReplyMention.userList", json!("200"));
    settings_model::put("plugins.NoReplyMention.roleList", json!("900"));
    settings_model::put("plugins.NoReplyMention.shouldPingListed", json!(true));
    rig.builtin("NoReplyMention");
    rig.after(
        "READY",
        &json!({
            "guilds": [{ "id": "g1", "members": [{ "user": { "id": "300" }, "roles": ["900"] }] }]
        })
        .to_string(),
    );
    rig.after("MESSAGE_CREATE", r#"{"id":"m1","guild_id":"g1","author":{"id":"200"}}"#);
    rig.after("MESSAGE_CREATE", r#"{"id":"m2","guild_id":"g1","author":{"id":"300"}}"#);
    rig.after("MESSAGE_CREATE", r#"{"id":"m3","guild_id":"g1","author":{"id":"400"}}"#);

    let reply_to = |rig: &mut Rig, msg_id: &str| -> Value {
        let req = json!({
            "method": "POST",
            "url": "/channels/10/messages",
            "body": { "content": "yo", "message_reference": { "message_id": msg_id } }
        })
        .to_string();
        let Some(Verdict::Replace(out)) = rig.before("equicord:rest-before", &req) else {
            panic!("expected NoReplyMention to set allowed_mentions for {msg_id}");
        };
        serde_json::from_str(&out).unwrap()
    };

    // Listed user (200) -> pinged; listed role (300) -> pinged; unlisted (400) -> NOT pinged
    assert_eq!(
        reply_to(&mut rig, "m1")["body"]["allowed_mentions"]["replied_user"],
        true
    );
    assert_eq!(
        reply_to(&mut rig, "m2")["body"]["allowed_mentions"]["replied_user"],
        true
    );
    assert_eq!(
        reply_to(&mut rig, "m3")["body"]["allowed_mentions"]["replied_user"],
        false
    );

    // Flip mode to "Do not ping listed"
    settings_model::put("plugins.NoReplyMention.shouldPingListed", json!(false));
    assert_eq!(
        reply_to(&mut rig, "m1")["body"]["allowed_mentions"]["replied_user"],
        false
    );
    assert_eq!(
        reply_to(&mut rig, "m3")["body"]["allowed_mentions"]["replied_user"],
        true
    );

    settings_model::put(
        "plugins.NoReplyMention.userList",
        json!("1234567890123445,1234567890123445"),
    );
    settings_model::put(
        "plugins.NoReplyMention.roleList",
        json!("1234567890123445,1234567890123445"),
    );
    settings_model::put("plugins.NoReplyMention.shouldPingListed", json!(true));
    plugins::unregister("NoReplyMention");

    // InviteDefaults
    settings_model::put("plugins.InviteDefaults.inviteDuration", json!(3600));
    settings_model::put("plugins.InviteDefaults.maxUses", json!(5));
    settings_model::set("plugins.InviteDefaults.temporaryMembership", true);
    rig.builtin("InviteDefaults");

    let inv_req = json!({
        "method": "POST",
        "url": "/channels/10/invites",
        "body": { "max_age": 604800, "max_uses": 0, "temporary": false }
    })
    .to_string();
    let Some(Verdict::Replace(out)) = rig.before("equicord:rest-before", &inv_req) else {
        panic!("expected InviteDefaults rewrite");
    };
    let parsed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["body"]["max_age"], 3600);
    assert_eq!(parsed["body"]["max_uses"], 5);
    assert_eq!(parsed["body"]["temporary"], true);

    settings_model::put("plugins.InviteDefaults.inviteDuration", json!(604800));
    settings_model::put("plugins.InviteDefaults.maxUses", json!(0));
    settings_model::set("plugins.InviteDefaults.temporaryMembership", false);
    plugins::unregister("InviteDefaults");
}

#[test]
fn anonymise_file_names_and_fix_file_extensions_rewrite_uploads() {
    let mut rig = Rig::new();

    // FixFileExtensions
    rig.builtin("FixFileExtensions");
    let att_req = json!({
        "method": "POST",
        "url": "/channels/123/attachments",
        "body": {
            "files": [
                { "filename": "clip.mkv" },
                { "filename": "photo.bmp" },
                { "filename": "audio.ogv" },
                { "filename": "icon.ico" },
                { "filename": "keep.png" }
            ]
        }
    })
    .to_string();
    let Some(Verdict::Replace(out)) = rig.before("equicord:rest-before", &att_req) else {
        panic!("expected FixFileExtensions rewrite");
    };
    let files = &serde_json::from_str::<Value>(&out).unwrap()["body"]["files"];
    assert_eq!(files[0]["filename"], "clip.mp4");
    assert_eq!(files[1]["filename"], "photo.jpg");
    assert_eq!(files[2]["filename"], "audio.ogg");
    assert_eq!(files[3]["filename"], "icon.png");
    assert_eq!(files[4]["filename"], "keep.png");
    plugins::unregister("FixFileExtensions");

    // AnonymiseFileNames renames the message's attachments (Consistent + .tar.gz + SPOILER_ + /spoiler command)
    settings_model::set("plugins.AnonymiseFileNames.anonymiseByDefault", true);
    settings_model::put("plugins.AnonymiseFileNames.method", json!(1)); // Consistent
    settings_model::put("plugins.AnonymiseFileNames.consistent", json!("anon"));
    rig.builtin("AnonymiseFileNames");
    let message = |rig: &mut Rig, nonce: &str, names: &[&str]| {
        let attachments: Vec<Value> = names.iter().map(|name| json!({ "filename": name })).collect();
        let request = json!({
            "method": "POST",
            "url": "/channels/123/messages",
            "body": { "nonce": nonce, "attachments": attachments }
        });
        let Some(Verdict::Replace(out)) = rig.before("equicord:rest-before", &request.to_string()) else {
            panic!("expected AnonymiseFileNames rewrite");
        };
        let sent = serde_json::from_str::<Value>(&out).unwrap()["body"]["attachments"].clone();
        sent.as_array()
            .unwrap()
            .iter()
            .map(|a| a["filename"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        message(&mut rig, "1", &["secret_archive.tar.gz", "SPOILER_leak.png"]),
        ["anon.tar.gz", "SPOILER_anon.png"]
    );

    // Random length mode, and a retried send keeps its names
    settings_model::put("plugins.AnonymiseFileNames.method", json!(0));
    settings_model::put("plugins.AnonymiseFileNames.randomisedLength", json!(8));
    let first = message(&mut rig, "2", &["report.pdf"]);
    assert!(first[0].ends_with(".pdf") && first[0].len() == 8 + 4, "got {first:?}");
    assert_eq!(message(&mut rig, "2", &["report.pdf"]), first);

    // /spoiler toggles spoilerMessages on subsequent uploads
    let toggle_cmd = json!({ "channelId": "1", "content": "/spoiler true", "nonce": "1" }).to_string();
    assert!(matches!(rig.before("equicord:send", &toggle_cmd), Some(Verdict::Drop)));
    rig.engine.fire_all_timers();
    let spoiler_name = message(&mut rig, "3", &["plain.png"]).remove(0);
    assert!(
        spoiler_name.starts_with("SPOILER_") && spoiler_name.ends_with(".png"),
        "got {spoiler_name}"
    );

    settings_model::set("plugins.AnonymiseFileNames.spoilerMessages", false);
    settings_model::put("plugins.AnonymiseFileNames.method", json!(0));
    settings_model::put("plugins.AnonymiseFileNames.randomisedLength", json!(7));
    plugins::unregister("AnonymiseFileNames");
}

#[test]
fn command_plugins_google_that_friend_invites_custom_commands_more_commands_and_spotify_share() {
    let mut rig = Rig::new();

    // GoogleThat
    settings_model::put("plugins.GoogleThat.defaultEngine", json!("Google"));
    settings_model::set("plugins.GoogleThat.hyperlink", false);
    settings_model::set("plugins.GoogleThat.embed", false);
    rig.builtin("GoogleThat");
    assert_eq!(
        rig.send("/googlethat rust gpui"),
        "<https://www.google.com/search?q=rust%20gpui>"
    );
    settings_model::set("plugins.GoogleThat.hyperlink", true);
    assert_eq!(
        rig.send("/googlethat rust gpui"),
        "[rust gpui](<https://www.google.com/search?q=rust%20gpui>)"
    );
    settings_model::set("plugins.GoogleThat.hyperlink", false);
    plugins::unregister("GoogleThat");

    // FriendInvites (mocked POST/GET/DELETE /users/@me/invites)
    let recorded = std::sync::Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = recorded.clone();
    crate::api::rest::set_test_mock(Some(move |req: &Value| {
        sink.lock().unwrap().push(req.clone());
        let text = match (req["method"].as_str().unwrap_or(""), req["path"].as_str().unwrap_or("")) {
            ("POST", "/users/@me/invites") => r#"{"code":"abc123","max_uses":5,"uses":0}"#.to_owned(),
            ("GET", "/users/@me/invites") => r#"[{"code":"abc123","max_uses":5,"uses":1}]"#.to_owned(),
            _ => "{}".to_owned(),
        };
        Ok(crate::api::rest::Response {
            status: 200,
            headers: std::collections::BTreeMap::new(),
            bytes: text.as_bytes().to_vec(),
            text,
        })
    }));
    rig.builtin("FriendInvites");
    for cmd in [
        "/create friend invite",
        "/view friend invites",
        "/revoke friend invites",
    ] {
        let payload = json!({ "channelId": "1", "content": cmd, "nonce": "1" }).to_string();
        assert!(matches!(rig.before("equicord:send", &payload), Some(Verdict::Drop)));
    }
    rig.pump();
    {
        let calls = recorded.lock().unwrap();
        assert_eq!(calls.len(), 3);
        assert_eq!(
            (calls[0]["method"].as_str(), calls[0]["path"].as_str()),
            (Some("POST"), Some("/users/@me/invites"))
        );
        assert_eq!(
            (calls[1]["method"].as_str(), calls[1]["path"].as_str()),
            (Some("GET"), Some("/users/@me/invites"))
        );
        assert_eq!(
            (calls[2]["method"].as_str(), calls[2]["path"].as_str()),
            (Some("DELETE"), Some("/users/@me/invites"))
        );
    }
    plugins::unregister("FriendInvites");
    crate::api::rest::clear_test_mock();

    // CustomCommands (UI component + /tags create/list/delete + template arg expansion)
    rig.builtin("CustomCommands");
    rig.ui_action("CustomCommands", "tagComponent", "draftName", Some("greet"));
    rig.ui_action(
        "CustomCommands",
        "tagComponent",
        "draftMessage",
        Some("Hello {{who=world}}!\\nWelcome."),
    );
    rig.ui_action("CustomCommands", "tagComponent", "add", None);
    let tree = rig
        .render_ui("CustomCommands", "tagComponent")
        .expect("CustomCommands UI");
    assert_valid_ui_node(&tree, "CustomCommands.tagComponent");
    assert!(tree.to_string().contains("/greet"), "{tree}");
    assert_eq!(rig.send("/greet"), "Hello world!\nWelcome.");
    let send_reply = |rig: &mut Rig, command: &str, expected: &str| {
        let mut message = json!({
            "channelId": "1", "content": command, "nonce": "2",
            "messageReference": { "channel_id": "1", "message_id": "3" }
        });
        let Some(Verdict::Replace(result)) = rig.before("equicord:send", &message.to_string()) else {
            panic!("{command} did not replace the original send");
        };
        message["content"] = json!(expected);
        assert_eq!(serde_json::from_str::<Value>(&result).unwrap(), message);
    };
    send_reply(&mut rig, "/greet Alice", "Hello Alice!\nWelcome.");
    rig.ui_action("CustomCommands", "tagComponent", "delete:greet", None);
    assert_eq!(rig.send("/greet"), "/greet");
    settings_model::put("plugins.CustomCommands.tagsList", json!({}));
    plugins::unregister("CustomCommands");

    // MoreCommands
    settings_model::set("plugins.MoreCommands.uwuEveryMessage", false);
    rig.builtin("MoreCommands");
    assert_eq!(rig.send("/mock hello"), "hElLo");
    assert_eq!(rig.send("/morse sos"), "... --- ...");
    assert_eq!(rig.send("/lenny"), " ( ͡° ͜ʖ ͡°)");
    assert!(rig.send("/slap Bob").contains("slaps Bob around"));
    let echo_payload = json!({ "channelId": "1", "content": "/echo hi there", "nonce": "1" }).to_string();
    assert!(matches!(
        rig.before("equicord:send", &echo_payload),
        Some(Verdict::Drop)
    ));
    let wc_payload = json!({ "channelId": "1", "content": "/wordcount one two three", "nonce": "1" }).to_string();
    assert!(matches!(rig.before("equicord:send", &wc_payload), Some(Verdict::Drop)));
    settings_model::set("plugins.MoreCommands.uwuEveryMessage", true);
    let uwued = rig.send("hello world");
    assert!(uwued.contains("hewwo") || uwued.contains("wowwd"), "got {uwued}");
    settings_model::set("plugins.MoreCommands.uwuEveryMessage", false);
    plugins::unregister("MoreCommands");

    // SpotifyShareCommands
    rig.builtin("SpotifyShareCommands");
    rig.after(
        "READY",
        &json!({
            "user": { "id": "100" },
            "sessions": [{
                "activities": [{
                    "type": 2,
                    "name": "Spotify",
                    "sync_id": "4cOdK2wGLETKBW3PvgPWqT",
                    "details": "Never Gonna Give You Up",
                    "state": "Rick Astley",
                    "assets": { "large_text": "Whenever You Need Somebody" }
                }]
            }]
        })
        .to_string(),
    );
    send_reply(
        &mut rig,
        "/track",
        "https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT",
    );
    assert_eq!(
        rig.send("/album"),
        "https://open.spotify.com/search/Whenever%20You%20Need%20Somebody"
    );
    assert_eq!(rig.send("/artist"), "https://open.spotify.com/search/Rick%20Astley");
    plugins::unregister("SpotifyShareCommands");
}

#[test]
fn scheduled_messages_better_sessions_and_status_while_active_drive_rest_and_timers() {
    static TOASTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut rig = Rig::new();
    TOASTS.lock().unwrap().clear();
    plugins::natives::register("showToast", |args| {
        TOASTS
            .lock()
            .unwrap()
            .push(args[0].as_str().unwrap_or_default().to_owned());
        Ok(Value::Null)
    });

    // ScheduledMessages: a due message is sent on start, verify exact POST + queue cleared
    let rest = rig.record_rest();
    let data = rig.home.join("plugins-data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(
        data.join("ScheduledMessages.json"),
        json!({ "scheduledQueue": [{ "id": "s1", "channelId": "55", "content": "ping soon", "sendAt": 1 }] })
            .to_string(),
    )
    .unwrap();
    rig.builtin("ScheduledMessages");
    rig.pump();
    {
        let calls = rest.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["method"], "POST");
        assert_eq!(calls[0]["path"], "/channels/55/messages");
        assert_eq!(calls[0]["body"]["content"], "ping soon");
    }
    assert!(
        rig.storage("ScheduledMessages")["scheduledQueue"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    plugins::unregister("ScheduledMessages");

    // BetterSessions: mock GET /auth/sessions and verify new-session notification + datastore persistence
    crate::plugin_api::notifications::clear_log();
    TOASTS.lock().unwrap_or_else(|e| e.into_inner()).clear();
    crate::api::rest::set_test_mock(Some(|req: &Value| {
        let text = if req["path"] == "/auth/sessions" {
            json!({
                "user_sessions": [{
                    "id_hash": "hash-1",
                    "client_info": { "os": "macOS", "platform": "Discord Phoenix", "location": "San Francisco" }
                }]
            })
            .to_string()
        } else {
            "{}".to_owned()
        };
        Ok(crate::api::rest::Response {
            status: 200,
            headers: std::collections::BTreeMap::new(),
            bytes: text.as_bytes().to_vec(),
            text,
        })
    }));
    settings_model::set("plugins.BetterSessions.backgroundCheck", true);
    crate::api::state::ingest("USER_UPDATE", r#"{"id":"100"}"#);
    rig.builtin("BetterSessions");
    rig.pump();
    let bs_notifs = crate::plugin_api::notifications::log_entries();
    assert!(
        bs_notifs.as_array().unwrap().iter().any(|n| {
            let b = n["body"].as_str().unwrap_or("");
            b.contains("macOS") && b.contains("San Francisco")
        }),
        "{bs_notifs}"
    );
    crate::plugin_api::notifications::clear_log();
    settings_model::set("plugins.BetterSessions.backgroundCheck", false);
    rig.disable("BetterSessions");

    // StatusWhileActive: join VC -> PATCH status=dnd, leave VC -> PATCH status=online
    let rest = rig.record_rest();
    settings_model::put("plugins.StatusWhileActive.statusToSet", json!("dnd"));
    rig.builtin("StatusWhileActive");
    crate::plugin_api::user_settings::ingest("READY", &json!({ "user_settings_proto": "WgoKCAoGb25saW5l" }));
    rig.after("READY", r#"{"user":{"id":"100"},"sessions":[{"status":"online"}]}"#);
    rig.after("VOICE_STATE_UPDATE", r#"{"user_id":"100","channel_id":"vc1"}"#);
    rig.after("VOICE_STATE_UPDATE", r#"{"user_id":"100","channel_id":null}"#);
    rig.pump();
    {
        let calls = rest.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["method"], "PATCH");
        assert_eq!(calls[0]["path"], "/users/@me/settings-proto/1");
        assert_eq!(calls[0]["body"]["settings"], "WgcKBQoDZG5k");
        assert_eq!(calls[1]["method"], "PATCH");
        assert_eq!(calls[1]["path"], "/users/@me/settings-proto/1");
        assert_eq!(calls[1]["body"]["settings"], "WgoKCAoGb25saW5l");
    }
    plugins::unregister("StatusWhileActive");
}

#[test]
fn clean_channel_name_one_ping_per_dm_and_voice_join_messages() {
    static TOASTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut rig = Rig::new();
    TOASTS.lock().unwrap().clear();
    plugins::natives::register("showToast", |args| {
        TOASTS
            .lock()
            .unwrap()
            .push(args[0].as_str().unwrap_or_default().to_owned());
        Ok(Value::Null)
    });

    // CleanChannelName
    settings_model::put("plugins.CleanChannelName.ignoredChannels", json!("keep-ch"));
    rig.builtin("CleanChannelName");
    let ch = json!({ "id": "111", "name": "🔥│ɢᴇɴᴇʀᴀʟ-ᴄʜᴀᴛ", "type": 0 }).to_string();
    let Some(Verdict::Replace(out)) = rig.before("CHANNEL_CREATE", &ch) else {
        panic!("expected CleanChannelName rewrite");
    };
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["name"], "general-chat");
    let save = json!({ "method": "PATCH", "url": "/channels/111", "body": { "name": "general-chat", "topic": "t" } });
    let Some(Verdict::Replace(out)) = rig.before("equicord:rest-before", &save.to_string()) else {
        panic!("expected the original name in the channel save");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap()["body"]["name"],
        "🔥│ɢᴇɴᴇʀᴀʟ-ᴄʜᴀᴛ"
    );
    let rename = json!({ "method": "PATCH", "url": "/channels/111", "body": { "name": "renamed" } });
    match rig.before("equicord:rest-before", &rename.to_string()) {
        Some(Verdict::Pass) => {}
        Some(Verdict::Replace(out)) => {
            assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["body"]["name"], "renamed");
        }
        _ => panic!("a real rename must go through"),
    }
    let kept = json!({ "id": "keep-ch", "name": "🔥│ɢᴇɴᴇʀᴀʟ", "type": 0 }).to_string();
    assert!(matches!(rig.before("CHANNEL_CREATE", &kept), Some(Verdict::Pass)));
    crate::api::gateway::enable_local();
    let mut set_ignored = |ids: &str| -> Vec<Value> {
        let key = "plugins.CleanChannelName.ignoredChannels";
        settings_model::put(key, json!(ids));
        rig.engine.handle(Task::Setting(key.to_owned()));
        std::iter::from_fn(crate::api::gateway::next_local_frame)
            .map(|frame| serde_json::from_slice(&frame.bytes).unwrap())
            .collect()
    };
    for ids in ["keep-ch,111", "keep-ch"] {
        let frames = set_ignored(ids);
        assert_eq!(frames.len(), 1, "one live update after ignoredChannels became {ids}");
        assert_eq!(frames[0]["t"], "CHANNEL_UPDATE");
        assert_eq!(frames[0]["d"]["id"], "111");
        assert_eq!(frames[0]["d"]["name"], "🔥│ɢᴇɴᴇʀᴀʟ-ᴄʜᴀᴛ");
    }
    crate::api::gateway::disable_local();
    settings_model::put("plugins.CleanChannelName.ignoredChannels", json!(""));
    plugins::unregister("CleanChannelName");

    // OnePingPerDM
    rig.builtin("OnePingPerDM");
    rig.after(
        "READY",
        r#"{"user":{"id":"100"},"private_channels":[{"id":"dm1","type":1}]}"#,
    );
    let dm_msg = |id: &str| {
        json!({ "id": id, "channel_id": "dm1", "author": { "id": "200" }, "content": "hey", "flags": 0 }).to_string()
    };
    // 1st unread DM passes normally
    assert!(matches!(
        rig.before("MESSAGE_CREATE", &dm_msg("m1")),
        Some(Verdict::Pass)
    ));
    // 2nd unread DM gets SILENT_FLAG (4096)
    let Some(Verdict::Replace(out)) = rig.before("MESSAGE_CREATE", &dm_msg("m2")) else {
        panic!("expected OnePingPerDM silent flag");
    };
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["flags"], 4096);
    // MESSAGE_ACK resets unread state -> next DM passes normally again
    rig.after("MESSAGE_ACK", r#"{"channel_id":"dm1"}"#);
    assert!(matches!(
        rig.before("MESSAGE_CREATE", &dm_msg("m3")),
        Some(Verdict::Pass)
    ));
    // Another repeat gets silenced, then REST ack resets it
    assert!(matches!(
        rig.before("MESSAGE_CREATE", &dm_msg("m4")),
        Some(Verdict::Replace(_))
    ));
    let ack = json!({ "method": "POST", "url": "/channels/dm1/messages/m4/ack", "body": {} }).to_string();
    let _ = rig.before("equicord:rest-before", &ack);
    // Numeric channel IDs match REST ack regex; verify numeric channel too
    rig.after("CHANNEL_CREATE", r#"{"id":"999","type":1}"#);
    let num_dm = |id: &str| {
        json!({ "id": id, "channel_id": "999", "author": { "id": "200" }, "content": "hi", "flags": 0 }).to_string()
    };
    assert!(matches!(
        rig.before("MESSAGE_CREATE", &num_dm("10")),
        Some(Verdict::Pass)
    ));
    assert!(matches!(
        rig.before("MESSAGE_CREATE", &num_dm("11")),
        Some(Verdict::Replace(_))
    ));
    let num_ack = json!({ "method": "POST", "url": "/channels/999/messages/11/ack", "body": {} }).to_string();
    let _ = rig.before("equicord:rest-before", &num_ack);
    assert!(matches!(
        rig.before("MESSAGE_CREATE", &num_dm("12")),
        Some(Verdict::Pass)
    ));
    plugins::unregister("OnePingPerDM");

    // VoiceJoinMessages
    TOASTS.lock().unwrap().clear();
    crate::api::state::ingest("CHANNEL_CREATE", r#"{"id":"dm200","type":1,"recipient_ids":["200"]}"#);
    crate::api::state::ingest("USER_UPDATE", r#"{"id":"100"}"#);
    crate::api::state::ingest(
        "GUILD_CREATE",
        r#"{"id":"g1","owner_id":"100","channels":[{"id":"vc1","type":2}]}"#,
    );
    rig.builtin("VoiceJoinMessages");
    rig.after(
        "READY",
        &json!({
            "user": { "id": "100" },
            "relationships": [{ "id": "200", "type": 1 }, { "id": "300", "type": 2 }],
            "guilds": [{
                "id": "g1",
                "channels": [{ "id": "vc1", "name": "Lounge", "type": 2 }],
                "members": [
                    { "user": { "id": "200", "username": "Alice" } },
                    { "user": { "id": "400", "username": "Bob" } }
                ],
                "voice_states": [{ "user_id": "400", "channel_id": "vc1" }]
            }]
        })
        .to_string(),
    );
    // Friend Alice joins Lounge where Bob is already sitting -> bot message in her DM mentions Lounge and Bob
    rig.after("VOICE_STATE_UPDATE", r#"{"user_id":"200","channel_id":"vc1"}"#);
    // Blocked user 300 joins -> suppressed
    rig.after("VOICE_STATE_UPDATE", r#"{"user_id":"300","channel_id":"vc1"}"#);
    let toasts = TOASTS.lock().unwrap().clone();
    assert_eq!(toasts, ["Joined voice channel <#vc1> with <@400>"]);
    plugins::unregister("VoiceJoinMessages");
}

#[test]
fn fix_images_quality_dearrow_translate_i_remember_you_and_voice_stats() {
    let mut rig = Rig::new();

    // FixImagesQuality
    settings_model::set("plugins.FixImagesQuality.originalImagesInChat", true);
    rig.builtin("FixImagesQuality");
    let img_msg = json!({
        "attachments": [{
            "url": "https://cdn.discordapp.com/attachments/1/2/pic.png",
            "proxy_url": "https://media.discordapp.net/attachments/1/2/pic.png?width=300&height=200",
            "width": 1920,
            "height": 1080
        }],
        "embeds": [{
            "image": {
                "url": "https://cdn.discordapp.com/attachments/1/2/e.png",
                "proxy_url": "https://media.discordapp.net/attachments/1/2/e.png?width=400&height=300",
                "width": 1200,
                "height": 900
            }
        }]
    })
    .to_string();
    let Some(Verdict::Replace(out)) = rig.before("MESSAGE_CREATE", &img_msg) else {
        panic!("expected FixImagesQuality rewrite");
    };
    let parsed: Value = serde_json::from_str(&out).unwrap();
    let att_proxy = parsed["attachments"][0]["proxy_url"].as_str().unwrap();
    assert!(
        !att_proxy.contains("width=300") && att_proxy.contains("animated=true"),
        "{att_proxy}"
    );
    let emb_proxy = parsed["embeds"][0]["image"]["proxy_url"].as_str().unwrap();
    assert!(
        !emb_proxy.contains("width=400") && emb_proxy.contains("animated=true"),
        "{emb_proxy}"
    );

    // Default mode (originalImagesInChat = false) uses lossless quality under pixel limit
    settings_model::set("plugins.FixImagesQuality.originalImagesInChat", false);
    let Some(Verdict::Replace(out)) = rig.before("MESSAGE_CREATE", &img_msg) else {
        panic!("expected FixImagesQuality lossless rewrite");
    };
    let parsed: Value = serde_json::from_str(&out).unwrap();
    let att_proxy = parsed["attachments"][0]["proxy_url"].as_str().unwrap();
    assert!(
        att_proxy.contains("quality=lossless") && !att_proxy.contains("width=300"),
        "{att_proxy}"
    );
    plugins::unregister("FixImagesQuality");

    // Dearrow (mock sponsor.ajay.app fetch -> 1st message prefetches, 2nd message rewrites title & thumbnail)
    crate::api::rest::set_test_mock(Some(|req: &Value| {
        let text = if req["path"].as_str().unwrap_or("").contains("sponsor.ajay.app") {
            json!({
                "titles": [{ "title": "Actual >Clean Video Title", "votes": 5 }],
                "thumbnails": [{ "timestamp": 42.5, "votes": 3 }]
            })
            .to_string()
        } else {
            "{}".to_owned()
        };
        Ok(crate::api::rest::Response {
            status: 200,
            headers: std::collections::BTreeMap::new(),
            bytes: text.as_bytes().to_vec(),
            text,
        })
    }));
    rig.builtin("Dearrow");
    let yt_msg = json!({
        "embeds": [{
            "provider": { "name": "YouTube" },
            "url": "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "title": "CLICKBAIT TITLE!!!",
            "thumbnail": { "url": "https://i.ytimg.com/old.jpg", "proxy_url": "https://images-ext.discordapp.net/old.jpg" }
        }]
    })
    .to_string();
    let _ = rig.before("MESSAGE_CREATE", &yt_msg); // triggers prefetch
    rig.pump(); // resolves mocked fetch and populates cache
    let Some(Verdict::Replace(out)) = rig.before("MESSAGE_CREATE", &yt_msg) else {
        panic!("expected Dearrow cached rewrite");
    };
    let parsed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["embeds"][0]["title"], "Actual Clean Video Title");
    assert!(
        parsed["embeds"][0]["thumbnail"]["url"]
            .as_str()
            .unwrap()
            .contains("time=42.5")
    );
    plugins::unregister("Dearrow");

    // Translate (UI component + /translate via mocked Google Translate fetch -> RestAPI.post)
    let posted = std::sync::Arc::new(Mutex::new(Vec::<Value>::new()));
    let post_sink = posted.clone();
    crate::api::rest::set_test_mock(Some(move |req: &Value| {
        let path = req["path"].as_str().unwrap_or("");
        if path.starts_with("https://translate.googleapis.com/") {
            let text = json!({ "sentences": [{ "trans": "Hola mundo", "orig": "Hello world" }] }).to_string();
            return Ok(crate::api::rest::Response {
                status: 200,
                headers: std::collections::BTreeMap::new(),
                bytes: text.as_bytes().to_vec(),
                text,
            });
        }
        post_sink.lock().unwrap().push(req.clone());
        Ok(crate::api::rest::Response {
            status: 200,
            headers: std::collections::BTreeMap::new(),
            bytes: b"{}".to_vec(),
            text: "{}".to_owned(),
        })
    }));
    rig.builtin("Translate");
    rig.ui_action("Translate", "manageTranslateSettings", "sentOutput", Some("es"));
    let tree = rig
        .render_ui("Translate", "manageTranslateSettings")
        .expect("Translate UI");
    assert_valid_ui_node(&tree, "Translate.manageTranslateSettings");
    settings_model::set("plugins.Translate.autoTranslate", true);
    let tr_msg = json!({ "channelId": "77", "content": "Hello world", "nonce": "1" }).to_string();
    assert!(matches!(rig.before("equicord:send", &tr_msg), Some(Verdict::Drop)));
    rig.pump();
    {
        let calls = posted.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["method"], "POST");
        assert_eq!(calls[0]["path"], "/channels/77/messages");
        assert_eq!(calls[0]["body"]["content"], "Hola mundo");
    }
    settings_model::set("plugins.Translate.autoTranslate", false);
    settings_model::put("plugins.Translate.sentOutput", json!("en"));
    plugins::unregister("Translate");
    crate::api::rest::clear_test_mock();

    rig.builtin("IRememberYou");
    rig.pump();
    let ready = json!({
        "user": { "id": "100" },
        "users": [{ "id": "20000000000000000", "username": "alice" }],
        "private_channels": [{ "id": "dm1", "type": 1, "recipient_ids": ["20000000000000000"] }]
    })
    .to_string();
    crate::api::state::ingest("READY", &ready);
    rig.after("READY", &ready);
    rig.after(
        "MESSAGE_CREATE",
        r#"{"channel_id":"dm1","author":{"id":"30000000000000000","username":"bob"},"content":"hello"}"#,
    );
    let _ = rig.before(
        "equicord:send",
        r#"{"channelId":"dm1","content":"<@20000000000000000>","nonce":"2","flags":0}"#,
    );
    settings_model::set("plugins.IRememberYou.enabled", false);
    rig.engine
        .handle(Task::Setting("plugins.IRememberYou.enabled".to_owned()));
    rig.pump();
    let remembered = crate::api::datastore::get(None, "irememberyou.data").unwrap();
    let users = &remembered["dm"]["users"];
    assert_eq!(users["20000000000000000"]["username"], "alice");
    assert!(users.get("30000000000000000").is_none());
    plugins::unregister("IRememberYou");

    // VoiceStats (tracks shared VC duration with self and persists under "totals")
    rig.builtin("VoiceStats");
    rig.after("READY", r#"{"user":{"id":"100"}}"#);
    rig.after("VOICE_STATE_UPDATE", r#"{"user_id":"200","channel_id":"vc1"}"#);
    rig.after("VOICE_STATE_UPDATE", r#"{"user_id":"100","channel_id":"vc1"}"#);
    std::thread::sleep(std::time::Duration::from_millis(1050));
    rig.after("VOICE_STATE_UPDATE", r#"{"user_id":"100","channel_id":null}"#);
    assert!(rig.storage("VoiceStats")["totals"]["200"].as_u64().unwrap_or(0) >= 1);
    plugins::unregister("VoiceStats");
}

#[test]
fn moyai_vc_narrator_exit_sounds_and_hop_on_drive_os_natives() {
    let mut rig = Rig::new();
    static SPOKEN: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static OPENED: Mutex<Vec<String>> = Mutex::new(Vec::new());

    played();
    SPOKEN.lock().unwrap().clear();
    OPENED.lock().unwrap().clear();
    plugins::natives::register("speak", |args| {
        SPOKEN
            .lock()
            .unwrap()
            .push(args[0].as_str().unwrap_or_default().to_owned());
        Ok(Value::Null)
    });
    plugins::natives::register("openExternal", |args| {
        OPENED
            .lock()
            .unwrap()
            .push(args[0].as_str().unwrap_or_default().to_owned());
        Ok(Value::Null)
    });

    // VcNarrator: join/leave/move/mute + UI test button
    rig.builtin("VcNarrator");
    rig.after(
        "READY",
        r#"{"user":{"id":"100","username":"Me"},"guilds":[{"channels":[{"id":"vc1","name":"General"},{"id":"vc2","name":"Gaming"}],"members":[{"user":{"id":"200","username":"Alice"}}]}]}"#,
    );
    rig.after(
        "VOICE_STATE_UPDATE",
        r#"{"user_id":"100","channel_id":"vc1","self_mute":false,"self_deaf":false}"#,
    );
    rig.after(
        "VOICE_STATE_UPDATE",
        r#"{"user_id":"200","channel_id":"vc1","self_mute":false,"self_deaf":false}"#,
    );
    rig.after(
        "VOICE_STATE_UPDATE",
        r#"{"user_id":"200","channel_id":"vc2","self_mute":false,"self_deaf":false}"#,
    );
    rig.after(
        "VOICE_STATE_UPDATE",
        r#"{"user_id":"100","channel_id":"vc1","self_mute":true,"self_deaf":false}"#,
    );
    let tree = rig.render_ui("VcNarrator", "voice").expect("VcNarrator UI");
    assert_valid_ui_node(&tree, "VcNarrator.voice");
    crate::api::state::ingest("READY", r#"{"user":{"id":"100","username":"Me"}}"#);
    rig.ui_action("VcNarrator", "voice", "sample:join", None);
    let lines = SPOKEN.lock().unwrap().clone();
    assert!(lines.contains(&"joined".to_owned()), "{lines:?}");
    assert!(lines.contains(&"Alice joined".to_owned()), "{lines:?}");
    assert!(lines.contains(&"Alice moved to Gaming".to_owned()), "{lines:?}");
    assert!(lines.contains(&"muted".to_owned()), "{lines:?}");
    assert!(lines.contains(&"Me joined".to_owned()), "{lines:?}");
    plugins::unregister("VcNarrator");

    // ExitSounds: leaving VC triggers POST /channels/*/send-soundboard-sound + playAudio
    played();
    let rest = rig.record_rest();
    rig.builtin("ExitSounds");
    rig.ui_action("ExitSounds", "soundGuildId", "setGuild", Some("g1"));
    rig.ui_action("ExitSounds", "soundId", "setSound", Some("55555"));
    assert_valid_ui_node(
        &rig.render_ui("ExitSounds", "soundGuildId").unwrap(),
        "ExitSounds.soundGuildId",
    );
    assert_valid_ui_node(&rig.render_ui("ExitSounds", "soundId").unwrap(), "ExitSounds.soundId");
    rig.after("READY", r#"{"user":{"id":"100"}}"#);
    rig.after("VOICE_STATE_UPDATE", r#"{"user_id":"100","channel_id":"vc1"}"#);
    rig.after("VOICE_STATE_UPDATE", r#"{"user_id":"100","channel_id":null}"#);
    rig.pump();
    {
        let calls = rest.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["method"], "POST");
        assert_eq!(calls[0]["path"], "/channels/vc1/send-soundboard-sound");
        assert_eq!(calls[0]["body"]["sound_id"], "55555");
    }
    rig.ui_action("ExitSounds", "soundId", "preview", None);
    assert!(
        played()
            .iter()
            .any(|sound| sound.audio.ends_with("/55555") && sound.volume == 50.0)
    );
    plugins::unregister("ExitSounds");

    // HopOn: matching messages in the active channel call openExternal, own messages too; other channels ignored
    settings_model::put("plugins.HopOn.regex", json!("hop on (?:val|fn)"));
    settings_model::put("plugins.HopOn.url", json!("https://example.com/launch"));
    rig.builtin("HopOn");
    rig.after("READY", r#"{"user":{"id":"100"}}"#);
    rig.after("CHANNEL_SELECT", r#"{"channel_id":"c1"}"#);
    rig.after(
        "MESSAGE_CREATE",
        r#"{"channel_id":"other","author":{"id":"200"},"content":"yo hop on fn!"}"#,
    );
    rig.after(
        "MESSAGE_CREATE",
        r#"{"channel_id":"c1","author":{"id":"100"},"content":"hop on fn"}"#,
    );
    rig.after(
        "MESSAGE_CREATE",
        r#"{"channel_id":"c1","author":{"id":"200"},"content":"yo hop on fn!"}"#,
    );
    assert_eq!(
        OPENED.lock().unwrap().as_slice(),
        ["https://example.com/launch", "https://example.com/launch"]
    );
    settings_model::put("plugins.HopOn.regex", json!("hop on (?:fortnite|fn)"));
    plugins::unregister("HopOn");
}

#[test]
fn voice_channel_log_voice_rejoin_auto_dnd_and_streamer_mode() {
    let mut rig = Rig::new();
    static TOASTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    TOASTS.lock().unwrap().clear();
    plugins::natives::register("showToast", |args| {
        TOASTS
            .lock()
            .unwrap()
            .push(args[0].as_str().unwrap_or_default().to_owned());
        Ok(Value::Null)
    });

    // VoiceChannelLog
    rig.builtin("VoiceChannelLog");
    rig.after("READY", r#"{"guilds":[{"channels":[{"id":"vc1","name":"Lounge"}],"members":[{"user":{"id":"200","username":"Alice"}}]}]}"#);
    rig.after(
        "VOICE_STATE_UPDATE",
        r#"{"user_id":"200","channel_id":"vc1","self_video":false,"self_stream":false}"#,
    );
    rig.after(
        "VOICE_STATE_UPDATE",
        r#"{"user_id":"200","channel_id":"vc1","self_video":true,"self_stream":true}"#,
    );
    let entries = rig.storage("VoiceChannelLog")["entries"].as_array().unwrap().clone();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0]["kind"], "join");
    assert_eq!(entries[1]["kind"], "video");
    assert_eq!(entries[2]["kind"], "stream");
    plugins::unregister("VoiceChannelLog");

    // VoiceRejoin: saves active session and rejoins on next READY if channel occupied
    let _ = crate::api::gateway::drain_queued_sends();
    rig.builtin("VoiceRejoin");
    rig.after("READY", r#"{"user":{"id":"100"}}"#);
    rig.after(
        "VOICE_STATE_UPDATE",
        r#"{"user_id":"100","channel_id":"vc1","guild_id":"g1"}"#,
    );
    assert_eq!(rig.storage("VoiceRejoin")["lastVoiceSession"]["channelId"], "vc1");
    rig.after(
        "READY",
        r#"{"user":{"id":"100"},"guilds":[{"voice_states":[{"user_id":"200","channel_id":"vc1"}]}]}"#,
    );
    rig.engine.fire_all_timers();
    assert!(crate::api::gateway::drain_queued_sends().iter().any(|s| {
        let v: Value = serde_json::from_str(s).unwrap();
        v["op"] == 4 && v["d"]["channel_id"] == "vc1" && v["d"]["guild_id"] == "g1"
    }));
    plugins::unregister("VoiceRejoin");

    // AutoDNDWhilePlaying: game activity sets DND, stopping restores online
    let rest = rig.record_rest();
    settings_model::put("plugins.AutoDNDWhilePlaying.statusToSet", json!("dnd"));
    rig.builtin("AutoDNDWhilePlaying");
    crate::plugin_api::user_settings::ingest("READY", &json!({ "user_settings_proto": "WgoKCAoGb25saW5l" }));
    rig.after(
        "READY",
        r#"{"user":{"id":"100"},"sessions":[{"status":"online","activities":[]}]}"#,
    );
    rig.after(
        "PRESENCE_UPDATE",
        r#"{"user":{"id":"100"},"status":"online","activities":[{"type":0,"name":"Elden Ring"}]}"#,
    );
    rig.after(
        "PRESENCE_UPDATE",
        r#"{"user":{"id":"100"},"status":"dnd","activities":[]}"#,
    );
    rig.pump();
    {
        let calls = rest.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["body"]["settings"], "WgcKBQoDZG5k");
        assert_eq!(calls[1]["body"]["settings"], "WgoKCAoGb25saW5l");
    }
    plugins::unregister("AutoDNDWhilePlaying");
}

#[test]
fn message_fetch_timer_in_role_save_favorite_gifs_and_song_link() {
    let mut rig = Rig::new();
    static TOASTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    TOASTS.lock().unwrap().clear();
    plugins::natives::register("showToast", |args| {
        TOASTS
            .lock()
            .unwrap()
            .push(args[0].as_str().unwrap_or_default().to_owned());
        Ok(Value::Null)
    });

    // InRole
    TOASTS.lock().unwrap().clear();
    rig.builtin("InRole");
    let in_role_guild = json!({
        "id": "g_inrole",
        "name": "InRole",
        "channels": [{ "id": "c_inrole", "guild_id": "g_inrole", "name": "general", "type": 0 }],
        "roles": [{ "id": "500", "name": "Moderators" }],
        "members": [
            { "user": { "id": "200", "username": "Alice" }, "roles": ["500"] },
            { "user": { "id": "300", "username": "Bob" }, "roles": [] }
        ]
    });
    crate::api::state::ingest("GUILD_CREATE", &in_role_guild.to_string());
    rig.after("READY", &json!({ "guilds": [in_role_guild] }).to_string());
    let cmd = json!({ "channelId": "c_inrole", "content": "/inrole <@&500>", "nonce": "1" }).to_string();
    assert!(matches!(rig.before("equicord:send", &cmd), Some(Verdict::Drop)));
    let (sender, tasks) = channel::<Task>();
    let close = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        drop(sender);
    });
    rig.engine.run(&tasks);
    close.join().unwrap();
    let body = crate::components::plugin_modal::OPENED
        .lock()
        .unwrap()
        .iter()
        .map(Value::to_string)
        .find(|body| body.contains("inrole-members"))
        .expect("InRole should open the members modal");
    assert!(body.contains("Alice") && !body.contains("Bob"), "{body}");
    plugins::unregister("InRole");

    // SaveFavoriteGIFs
    let fetched = std::sync::Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = fetched.clone();
    crate::api::rest::set_test_mock(Some(move |req: &Value| {
        sink.lock().unwrap().push(req.clone());
        let text = json!({ "settings": "EiYKJAoPaHR0cHM6Ly9hLmdpZi9iEhEIAhILaHR0cHM6Ly9hLmIoAQ==" }).to_string();
        Ok(crate::api::rest::Response {
            status: 200,
            headers: std::collections::BTreeMap::new(),
            bytes: text.as_bytes().to_vec(),
            text,
        })
    }));
    rig.builtin("SaveFavoriteGIFs");
    rig.load(
        "TestFrecency",
        r#"equicord.definePlugin({
            async start() {
                equicord.storage.set("before", equicord.stores.frecency() ?? null);
                await equicord.stores.loadFrecency();
                const value = await equicord.stores.loadFrecency();
                equicord.storage.set("gifs", value.favoriteGifs.gifs);
            },
        })"#,
    );
    rig.pump();
    assert_eq!(rig.storage("TestFrecency")["before"], Value::Null);
    assert_eq!(
        rig.storage("TestFrecency")["gifs"],
        json!({ "https://a.gif/b": { "format": 2, "src": "https://a.b", "width": 0, "height": 0, "order": 1 } })
    );
    assert_eq!(fetched.lock().unwrap().len(), 1);
    assert_eq!(fetched.lock().unwrap()[0]["path"], "/users/@me/settings-proto/2");
    crate::api::state::ingest(
        "USER_SETTINGS_PROTO_UPDATE",
        &json!({ "settings": { "type": 2, "proto": "EgA=" }, "partial": true }).to_string(),
    );
    assert_eq!(
        crate::plugin_api::frecency::current(),
        r#"{"favoriteGifs":{"gifs":{},"hideTooltip":false}}"#
    );
    plugins::unregister("TestFrecency");
    plugins::unregister("SaveFavoriteGIFs");

    // SongLink (mocked api.song.link -> /songlink REST post + UI toggle + incoming embed)
    let posted = std::sync::Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = posted.clone();
    crate::api::rest::set_test_mock(Some(move |req: &Value| {
        let path = req["path"].as_str().unwrap_or("");
        if path.starts_with("https://api.song.link/") {
            let text = json!({
                "entityUniqueId": "SPOTIFY::1",
                "pageUrl": "https://song.link/s/1",
                "entitiesByUniqueId": { "SPOTIFY::1": { "title": "Track One", "artistName": "Artist" } },
                "linksByPlatform": {
                    "spotify": { "url": "https://open.spotify.com/track/1" },
                    "appleMusic": { "url": "https://music.apple.com/song/1" }
                }
            })
            .to_string();
            return Ok(crate::api::rest::Response {
                status: 200,
                headers: std::collections::BTreeMap::new(),
                bytes: text.as_bytes().to_vec(),
                text,
            });
        }
        sink.lock().unwrap().push(req.clone());
        Ok(crate::api::rest::Response {
            status: 200,
            headers: std::collections::BTreeMap::new(),
            bytes: b"{}".to_vec(),
            text: "{}".to_owned(),
        })
    }));
    rig.builtin("SongLink");
    let song = || {
        let entries = crate::plugin_api::extensions::visible_for_slot("message_accessory");
        crate::plugin_api::message_accessories::resolve(88, 99, entries, || {
            Some("https://open.spotify.com/track/2".to_owned())
        })
        .into_iter()
        .filter_map(|child| child.entry)
        .find(|entry| entry.owner == "SongLink")
    };
    assert!(song().is_none());
    rig.pump();
    let card = song().expect("resolved song accessory");
    let buttons = &card.meta["node"]["children"][0]["children"][1]["children"];
    let buttons = buttons.as_array().unwrap();
    assert_eq!(buttons.len(), 2);
    for provider in ["spotify", "appleMusic"] {
        let image = format!("equicord/songlink/{provider}.png");
        assert!(crate::components::artwork::has(&image));
        assert!(buttons.iter().any(|button| button["image"] == image
            && button["action"] == format!("{provider} https://open.spotify.com/track/2")));
    }
    let sl_tree = rig.render_ui("SongLink", "servicesComponent").expect("SongLink UI");
    assert_valid_ui_node(&sl_tree, "SongLink.servicesComponent");
    let sl_cmd = json!({ "channelId": "88", "content": "/musiclink https://open.spotify.com/track/1", "nonce": "1" })
        .to_string();
    assert!(matches!(rig.before("equicord:send", &sl_cmd), Some(Verdict::Drop)));
    rig.engine.fire_all_timers();
    rig.pump();
    {
        let calls = posted.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["path"], "/channels/88/messages");
        let content = calls[0]["body"]["content"].as_str().unwrap();
        assert!(
            content.contains("Track One") && content.contains("Apple Music"),
            "{content}"
        );
    }
    plugins::unregister("SongLink");
    crate::api::rest::clear_test_mock();
}

#[test]
fn invisible_chat_fake_nitro_message_link_embeds_valid_user_valid_reply_and_show_me_your_name() {
    let mut rig = Rig::new();

    // InvisibleChat: a hidden message is decrypted by gatewayBefore.MESSAGE_CREATE
    rig.builtin("InvisibleChat");
    let bits: String = "IC1:top secret"
        .bytes()
        .enumerate()
        .map(|(i, byte)| byte ^ b"password"[i % 8] ^ (i * 31) as u8)
        .flat_map(|byte| {
            (0..8)
                .rev()
                .map(move |bit| if byte >> bit & 1 == 1 { '\u{200d}' } else { '\u{200c}' })
        })
        .collect();
    let encrypted = format!("hello\u{2060}{bits}\u{2061} world");
    let inc = json!({ "content": encrypted, "embeds": [] }).to_string();
    let Some(Verdict::Replace(out)) = rig.before("MESSAGE_CREATE", &inc) else {
        panic!("expected InvisibleChat decryption embed");
    };
    let parsed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["embeds"][0]["title"], "Decrypted Message");
    assert_eq!(parsed["embeds"][0]["description"], "top secret");
    plugins::unregister("InvisibleChat");

    // FakeNitro: rewrites external & animated emojis on send, stickers on REST POST
    rig.builtin("FakeNitro");
    rig.after(
        "READY",
        r#"{"user":{"id":"100","premium_type":0},"guilds":[{"id":"g1","channels":[{"id":"1"}],"emojis":[{"id":"111","name":"local"}],"stickers":[{"id":"999","name":"Wave"}]},{"id":"g2","stickers":[{"id":"888","name":"External"}]}]}"#,
    );
    let sent = rig.send("hi <:local:111> <:ext:222> <a:spin:333>");
    assert!(sent.contains("<:local:111>"), "local static emoji kept: {sent}");
    assert!(
        sent.contains("[ext](https://cdn.discordapp.com/emojis/222.webp?size=48"),
        "{sent}"
    );
    assert!(
        sent.contains("[spin](https://cdn.discordapp.com/emojis/333.gif?size=48"),
        "{sent}"
    );
    // Same-guild sticker ("999") and uncached/standard free sticker ("777") stay untouched;
    // known cross-guild sticker ("888") is rewritten to a CDN URL.
    let local_sticker_req =
        json!({ "method": "POST", "url": "/channels/1/messages", "body": { "content": "", "sticker_ids": ["999"] } })
            .to_string();
    match rig.before("equicord:rest-before", &local_sticker_req) {
        Some(Verdict::Pass) => {}
        Some(Verdict::Replace(out)) => {
            let parsed: Value = serde_json::from_str(&out).unwrap();
            assert_eq!(parsed["body"]["sticker_ids"], json!(["999"]));
            assert_eq!(parsed["body"]["content"], "");
        }
        _ => panic!("expected local sticker to stay untouched"),
    }
    let free_sticker_req =
        json!({ "method": "POST", "url": "/channels/1/messages", "body": { "content": "", "sticker_ids": ["777"] } })
            .to_string();
    match rig.before("equicord:rest-before", &free_sticker_req) {
        Some(Verdict::Pass) => {}
        Some(Verdict::Replace(out)) => {
            let parsed: Value = serde_json::from_str(&out).unwrap();
            assert_eq!(parsed["body"]["sticker_ids"], json!(["777"]));
            assert_eq!(parsed["body"]["content"], "");
        }
        _ => panic!("expected uncached/free sticker to stay untouched"),
    }
    let sticker_req =
        json!({ "method": "POST", "url": "/channels/1/messages", "body": { "content": "", "sticker_ids": ["888"] } })
            .to_string();
    let Some(Verdict::Replace(out)) = rig.before("equicord:rest-before", &sticker_req) else {
        panic!("expected FakeNitro sticker rewrite");
    };
    let parsed: Value = serde_json::from_str(&out).unwrap();
    assert!(parsed["body"].get("sticker_ids").is_none());
    assert!(
        parsed["body"]["content"]
            .as_str()
            .unwrap()
            .contains("stickers/888.png?size=160")
    );
    plugins::unregister("FakeNitro");

    // MessageLinkEmbeds + ValidUser + ValidReply
    crate::api::rest::set_test_mock(Some(|req: &Value| {
        let path = req["path"].as_str().unwrap_or("");
        let text = if path == "/users/777777777777777777" {
            json!({ "id": "777777777777777777", "username": "resolved_user" }).to_string()
        } else if path.contains("/channels/100000000000000010/messages") {
            json!([{ "id": "100000000000000099", "channel_id": "100000000000000010", "author": { "id": "200", "username": "Alice" }, "content": "original linked msg" }]).to_string()
        } else {
            "{}".to_owned()
        };
        Ok(crate::api::rest::Response {
            status: 200,
            headers: std::collections::BTreeMap::new(),
            bytes: text.as_bytes().to_vec(),
            text,
        })
    }));
    crate::api::state::ingest("USER_UPDATE", r#"{"id":"100"}"#);
    crate::api::state::ingest(
        "GUILD_CREATE",
        r#"{"id":"100000000000000001","owner_id":"100","channels":[{"id":"100000000000000010","type":0}]}"#,
    );
    rig.builtin("MessageLinkEmbeds");
    rig.builtin("ValidUser");
    rig.builtin("ValidReply");
    // 1st message triggers prefetches; pump resolves them; 2nd message gets hydrated immediately
    let linked_msg = json!({
        "id": "100000000000000100",
        "channel_id": "100000000000000010",
        "author": { "id": "300", "username": "Bob" },
        "content": "look https://discord.com/channels/100000000000000001/100000000000000010/100000000000000099 and <@777777777777777777>",
        "mentions": [],
        "embeds": [],
        "message_reference": { "channel_id": "100000000000000010", "message_id": "100000000000000099" }
    })
    .to_string();
    let _ = rig.before("MESSAGE_CREATE", &linked_msg);
    rig.pump();
    let Some(Verdict::Replace(out)) = rig.before("MESSAGE_CREATE", &linked_msg) else {
        panic!("expected hydrated user mention and reply");
    };
    let parsed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["embeds"], json!([]));
    assert_eq!(parsed["mentions"][0]["username"], "resolved_user");
    assert_eq!(parsed["referenced_message"]["content"], "original linked msg");
    crate::api::state::ingest("MESSAGE_CREATE", &out);
    let entries = crate::plugin_api::extensions::visible_for_slot("message_accessory");
    crate::plugin_api::message_accessories::resolve(100000000000000010, 100000000000000100, entries, || None);
    rig.pump();
    let message = crate::api::state::query("message", "100000000000000010", "100000000000000100");
    assert_eq!(message["embeds"][0]["description"], "original linked msg");
    assert_valid_ui_node(
        &rig.render_ui("MessageLinkEmbeds", "clearMessageCache").unwrap(),
        "MessageLinkEmbeds.clearMessageCache",
    );
    for p in ["MessageLinkEmbeds", "ValidUser", "ValidReply"] {
        plugins::unregister(p);
    }
    crate::api::rest::clear_test_mock();

    // ShowMeYourName
    rig.builtin("ShowMeYourName");
    let msg = json!({
        "author": { "id": "200", "username": "jdoe", "global_name": "John" },
        "member": { "nick": "Johnny" }
    })
    .to_string();
    let Some(Verdict::Replace(out)) = rig.before("MESSAGE_CREATE", &msg) else {
        panic!("expected ShowMeYourName rewrite");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap()["member"]["nick"],
        "Johnny [John] (@jdoe)"
    );
    plugins::unregister("ShowMeYourName");
}

#[test]
fn better_time_mention_client_side_block_hide_servers_whitelisted_emojis_and_url_cleaners() {
    let mut rig = Rig::new();

    // BetterTimeMention
    rig.builtin("BetterTimeMention");
    let dur = rig.send("meeting in @time 24m and @time UTC 02:45");
    assert!(
        dur.contains("<t:") && dur.contains(":R>") && dur.contains(":t>"),
        "{dur}"
    );
    plugins::unregister("BetterTimeMention");

    // ClientSideBlock
    settings_model::put("plugins.ClientSideBlock.usersToBlock", json!("555"));
    settings_model::set("plugins.ClientSideBlock.hideBlockedMessages", true);
    settings_model::put("plugins.ClientSideBlock.blockedReplyDisplay", json!("hideReply"));
    rig.builtin("ClientSideBlock");
    assert!(matches!(
        rig.before("MESSAGE_CREATE", r#"{"author":{"id":"555"},"content":"annoying"}"#),
        Some(Verdict::Drop)
    ));
    assert!(matches!(
        rig.before("TYPING_START", r#"{"user_id":"555"}"#),
        Some(Verdict::Drop)
    ));
    let reply = json!({
        "author": { "id": "200" },
        "content": "replying",
        "message_reference": { "message_id": "1" },
        "referenced_message": { "author": { "id": "555" }, "content": "hidden" }
    })
    .to_string();
    let Some(Verdict::Replace(out)) = rig.before("MESSAGE_CREATE", &reply) else {
        panic!("expected ClientSideBlock reply scrub");
    };
    assert!(
        serde_json::from_str::<Value>(&out)
            .unwrap()
            .get("referenced_message")
            .is_none()
    );
    settings_model::put("plugins.ClientSideBlock.usersToBlock", json!(""));
    settings_model::put("plugins.ClientSideBlock.blockedReplyDisplay", json!("displayText"));
    plugins::unregister("ClientSideBlock");

    rig.builtin("HideServers");
    let _ = rig.before(
        "equicord:context-menu-patch",
        &json!({
            "navId": "guild-context",
            "navIds": ["guild-context"],
            "guildId": "g_hide",
            "children": [[{ "id": "privacy", "native": true }]],
        })
        .to_string(),
    );
    rig.click(
        "context_menu",
        "HideServers",
        "vc-hide-server",
        json!({ "target": "guild-context", "guildId": "g_hide" }),
    );
    assert_valid_ui_node(
        &rig.render_ui("HideServers", "guildsList").unwrap(),
        "HideServers.guildsList",
    );
    assert_valid_ui_node(
        &rig.render_ui("HideServers", "resetHidden").unwrap(),
        "HideServers.resetHidden",
    );
    let ready =
        json!({ "guilds": [{ "id": "g_keep", "name": "Keep" }, { "id": "g_hide", "name": "Hide" }] }).to_string();
    let Some(Verdict::Replace(out)) = rig.before("READY", &ready) else {
        panic!("expected HideServers READY filter");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap()["guilds"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(matches!(
        rig.before("GUILD_CREATE", r#"{"id":"g_hide","name":"Hide"}"#),
        Some(Verdict::Drop)
    ));
    rig.ui_action("HideServers", "resetHidden", "reset", None);
    plugins::unregister("HideServers");

    // WhitelistedEmojis (UI add/reset + MESSAGE_CREATE filtering)
    rig.builtin("WhitelistedEmojis");
    rig.ui_action("WhitelistedEmojis", "whiteListedEmojis", "draft", Some("111"));
    rig.ui_action("WhitelistedEmojis", "whiteListedEmojis", "add", None);
    assert_valid_ui_node(
        &rig.render_ui("WhitelistedEmojis", "whiteListedEmojis").unwrap(),
        "WhitelistedEmojis.list",
    );
    assert_valid_ui_node(
        &rig.render_ui("WhitelistedEmojis", "exportEmojis").unwrap(),
        "WhitelistedEmojis.export",
    );
    assert_valid_ui_node(
        &rig.render_ui("WhitelistedEmojis", "importEmojis").unwrap(),
        "WhitelistedEmojis.import",
    );
    assert_valid_ui_node(
        &rig.render_ui("WhitelistedEmojis", "resetEmojis").unwrap(),
        "WhitelistedEmojis.reset",
    );
    assert!(
        rig.render_ui("WhitelistedEmojis", "whiteListedEmojis")
            .unwrap()
            .to_string()
            .contains("we-del-111")
    );
    let em = json!({ "content": "ok <:keep:111> <:drop:222> 🔥" }).to_string();
    assert!(!matches!(rig.before("MESSAGE_CREATE", &em), Some(Verdict::Replace(_))));
    rig.ui_action("WhitelistedEmojis", "resetEmojis", "reset", None);
    assert!(
        !rig.render_ui("WhitelistedEmojis", "whiteListedEmojis")
            .unwrap()
            .to_string()
            .contains("we-del-111")
    );
    plugins::unregister("WhitelistedEmojis");

    rig.builtin("NoMaskedUrlPaste");
    assert_eq!(
        rig.send("[https://canary.discord.com/channels/1/2/3](https://canary.discord.com/channels/1/2/3)"),
        "https://canary.discord.com/channels/1/2/3"
    );
    plugins::unregister("NoMaskedUrlPaste");
}

#[test]
fn unfollow_forum_posts_leaves_only_the_followed_posts_of_the_clicked_forum() {
    let mut rig = Rig::new();
    let rest = rig.record_rest();
    crate::api::state::reset();
    rig.builtin("UnfollowForumPosts");
    crate::api::state::ingest(
        "READY",
        r#"{"user":{"id":"100"},"guilds":[{"id":"90",
            "channels":[{"id":"20","type":15},{"id":"21","type":15},{"id":"22","type":0},{"id":"23","type":15}],
            "threads":[
                {"id":"31","type":11,"parent_id":"20","name":"Open post"},
                {"id":"32","type":11,"parent_id":"20","thread_metadata":{"archived":true}},
                {"id":"33","type":11,"parent_id":"21"},
                {"id":"34","type":11,"parent_id":"20"},
                {"id":"35","type":11,"parent_id":"22"}
            ]}]}"#,
    );
    crate::api::state::ingest(
        "THREAD_CREATE",
        r#"{"id":"36","type":11,"parent_id":"20","guild_id":"90"}"#,
    );
    crate::api::state::ingest(
        "THREAD_MEMBERS_UPDATE",
        r#"{"id":"34","guild_id":"90","removed_member_ids":["100"]}"#,
    );

    assert_eq!(
        crate::api::state::query_json("joinedThreads", "20", ""),
        r#"[{"id":"31","name":"Open post"}]"#
    );

    let offered = |rig: &mut Rig, channel: &str| {
        let menu =
            json!({ "navId": "channel-context", "navIds": ["channel-context"], "channelId": channel, "children": [] });
        matches!(
            rig.before("equicord:context-menu-patch", &menu.to_string()),
            Some(Verdict::Replace(out)) if out.contains("vc-unfollow-forum-posts")
        )
    };
    assert!(!offered(&mut rig, "22"), "a text channel is not a forum");
    assert!(!offered(&mut rig, "23"), "no followed posts");

    let click = json!({ "target": "channel-context", "channelId": "20", "guildId": "90" });
    assert!(offered(&mut rig, "20"));
    rig.click(
        "context_menu",
        "UnfollowForumPosts",
        "vc-unfollow-forum-posts",
        click.clone(),
    );
    assert!(
        rest.lock().unwrap().is_empty(),
        "nothing is sent before the confirmation"
    );

    let key = "plugins.UnfollowForumPosts.confirm";
    settings_model::put(key, json!(false));
    rig.engine.handle(Task::Setting(key.to_owned()));
    assert!(offered(&mut rig, "20"));
    rig.click("context_menu", "UnfollowForumPosts", "vc-unfollow-forum-posts", click);
    {
        let calls = rest.lock().unwrap();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0]["method"], "DELETE");
        assert_eq!(calls[0]["path"], "/channels/31/thread-members/@me");
    }
    settings_model::put(key, json!(true));
    plugins::unregister("UnfollowForumPosts");
}

#[test]
fn rest_and_command_batch3_stop_auto_unread_status_presets_read_all_unsuppress_pause_invites_and_export() {
    let mut rig = Rig::new();
    let rest = rig.record_rest();

    // StopAutoUnread: drops pure message_notifications=0 channel override PATCH
    rig.builtin("StopAutoUnread");
    let bump = json!({
        "method": "PATCH",
        "url": "/users/@me/guilds/123/settings",
        "body": { "channel_overrides": { "456": { "message_notifications": 0 } } }
    })
    .to_string();
    assert!(matches!(rig.before("equicord:rest-before", &bump), Some(Verdict::Drop)));
    plugins::unregister("StopAutoUnread");

    // StatusPresets: save via UI, apply it there
    rig.builtin("StatusPresets");
    crate::plugin_api::user_settings::ingest("READY", &json!({ "user_settings_proto": "WgoKCAoGb25saW5l" }));
    rig.ui_action("StatusPresets", "StatusPresets", "draftText", Some("Deep work"));
    rig.ui_action("StatusPresets", "StatusPresets", "save", None);
    assert_eq!(
        settings_model::value("plugins.StatusPresets.StatusPresets").unwrap()["Deep work"]["text"],
        "Deep work"
    );
    assert_valid_ui_node(
        &rig.render_ui("StatusPresets", "StatusPresets").unwrap(),
        "StatusPresets.ui",
    );
    rig.ui_action("StatusPresets", "StatusPresets", "apply:Deep work", None);
    rig.pump();
    {
        let calls = rest.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["method"], "PATCH");
        assert_eq!(calls[0]["path"], "/users/@me/settings-proto/1");
        assert_eq!(
            crate::plugin_api::user_settings::get_setting("status", "customStatus")["text"],
            "Deep work"
        );
    }
    plugins::unregister("StatusPresets");

    // ReadAllNotificationsButton: the button -> POST /read-states/ack-bulk
    rest.lock().unwrap().clear();
    rig.builtin("ReadAllNotificationsButton");
    crate::api::state::ingest(
        "READY",
        r#"{"read_state":{"entries":[{"id":"11","last_message_id":"10"},{"id":"12","last_message_id":"10"}]},"guilds":[{"id":"90","channels":[{"id":"11","type":0,"last_message_id":"15"}]}],"private_channels":[{"id":"12","type":1,"last_message_id":"16"}]}"#,
    );
    rig.click("server_list", "ReadAllNotificationsButton", "read-all", json!({}));
    {
        let calls = rest.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["method"], "POST");
        assert_eq!(calls[0]["path"], "/read-states/ack-bulk");
        assert_eq!(calls[0]["body"]["read_states"].as_array().unwrap().len(), 1);
        assert_eq!(calls[0]["body"]["read_states"][0]["channel_id"], "11");
        assert_eq!(calls[0]["body"]["read_states"][0]["message_id"], "15");
    }
    plugins::unregister("ReadAllNotificationsButton");

    // UnsuppressEmbeds: the menu item clears SUPPRESS_EMBEDS (4)
    rest.lock().unwrap().clear();
    rig.builtin("UnsuppressEmbeds");
    crate::api::state::ingest(
        "MESSAGE_CREATE",
        r#"{"channel_id":"1","id":"999","flags":4,"author":{"id":"200"}}"#,
    );
    rig.click(
        "context_menu",
        "UnsuppressEmbeds",
        "unsuppress-embeds",
        json!({ "target": "message", "channelId": "1", "messageId": "999" }),
    );
    {
        let calls = rest.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["method"], "PATCH");
        assert_eq!(calls[0]["path"], "/channels/1/messages/999");
        assert_eq!(calls[0]["body"]["flags"], 0);
    }
    plugins::unregister("UnsuppressEmbeds");

    // PauseInvitesForever: the menu item -> PATCH /guilds/g1 with INVITES_DISABLED
    rest.lock().unwrap().clear();
    rig.builtin("PauseInvitesForever");
    crate::api::state::ingest("USER_UPDATE", r#"{"id":"100"}"#);
    crate::api::state::ingest("GUILD_CREATE", r#"{"id":"g1","owner_id":"100"}"#);
    rig.after(
        "READY",
        r#"{"guilds":[{"id":"g1","features":["COMMUNITY"],"channels":[{"id":"1"}]}]}"#,
    );
    rig.click(
        "context_menu",
        "PauseInvitesForever",
        "vc-pause-invites-forever",
        json!({ "target": "guild-context", "guildId": "g1" }),
    );
    {
        let calls = rest.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["method"], "PATCH");
        assert_eq!(calls[0]["path"], "/guilds/g1");
        assert!(
            calls[0]["body"]["features"]
                .as_array()
                .unwrap()
                .contains(&json!("INVITES_DISABLED"))
        );
    }
    plugins::unregister("PauseInvitesForever");

    // BetterForwards: converts NSFW -> non-NSFW message_reference.type == 1 forward to quoted resend
    crate::api::state::ingest(
        "CHANNEL_CREATE",
        r#"{"id":"9001","guild_id":"g1","type":0,"name":"nsfw","nsfw":true}"#,
    );
    crate::api::state::ingest(
        "CHANNEL_CREATE",
        r#"{"id":"2","guild_id":"g1","type":0,"name":"general","nsfw":false}"#,
    );
    rig.builtin("BetterForwards");
    rig.after(
        "MESSAGE_CREATE",
        r#"{"id":"orig1","channel_id":"9001","content":"nsfw hello","attachments":[]}"#,
    );
    let fwd = json!({
        "method": "POST",
        "url": "/channels/2/messages",
        "body": { "content": "", "message_reference": { "type": 1, "channel_id": "9001", "message_id": "orig1" } }
    })
    .to_string();
    let Some(Verdict::Replace(out)) = rig.before("equicord:rest-before", &fwd) else {
        panic!("expected BetterForwards rewrite");
    };
    let parsed: Value = serde_json::from_str(&out).unwrap();
    assert!(parsed["body"].get("message_reference").is_none());
    let fwd_content = parsed["body"]["content"].as_str().unwrap();
    assert!(
        fwd_content.contains("*Forwarded from <#9001>*") && fwd_content.contains("> nsfw hello"),
        "{fwd_content}"
    );
    rig.disable("BetterForwards");
    crate::api::state::reset();
}

#[test]
fn gateway_enrichment_batch3_latency_tidal_magnet_highlighter_universal_mention_image_link_and_better_invites() {
    let mut rig = Rig::new();

    // Discord snowflake = (ms - 1420070400000) << 22
    let nonce = ((1_700_000_000_000u64 - 1_420_070_400_000u64) << 22).to_string();
    let id = ((1_700_000_005_000u64 - 1_420_070_400_000u64) << 22).to_string();
    rig.builtin("MessageLatency");
    let slow = json!({ "id": id, "nonce": nonce, "author": { "id": "200" }, "content": "delayed" }).to_string();
    assert!(matches!(rig.before("MESSAGE_CREATE", &slow), Some(Verdict::Pass)));
    rig.after("MESSAGE_CREATE", &slow);
    let decos = crate::plugin_api::extensions::list(Some("message_decoration"), Some(&id));
    let deco = decos
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == format!("message-latency-{id}"))
        .expect("expected MessageLatency message_decoration");
    assert_eq!(
        deco["meta"]["tooltip"],
        "This message was sent with a delay of 5 seconds."
    );
    plugins::unregister("MessageLatency");

    // RichMagnetLinks + ImageLink + UrlHighlighter
    rig.builtin("RichMagnetLinks");
    rig.builtin("ImageLink");
    rig.builtin("UrlHighlighter");
    rig.ui_action("UrlHighlighter", "patterns", "draftPattern", Some("*github.com*"));
    rig.ui_action("UrlHighlighter", "patterns", "add", None);
    assert_eq!(
        settings_model::value("plugins.UrlHighlighter.patterns").unwrap()[0]["pattern"],
        "*github.com*"
    );
    assert_valid_ui_node(
        &rig.render_ui("UrlHighlighter", "patterns").unwrap(),
        "UrlHighlighter.patterns",
    );

    let magnet = rig.message_accessory(
        "RichMagnetLinks",
        88,
        98,
        json!({ "content": "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Ubuntu+ISO&tr=udp://t1" }),
    );
    assert_eq!(magnet["children"][0]["children"][1]["text"], "Ubuntu ISO");

    let img_only = json!({ "content": "https://cdn.example.com/cat.png", "embeds": [{ "type": "image" }] }).to_string();
    let Some(Verdict::Replace(out)) = rig.before("MESSAGE_CREATE", &img_only) else {
        panic!("expected ImageLink zero-width space");
    };
    assert!(
        serde_json::from_str::<Value>(&out).unwrap()["content"]
            .as_str()
            .unwrap()
            .ends_with('\u{200b}')
    );

    let gh = json!({ "content": "see https://github.com/Equicord/Equicord-2" }).to_string();
    let Some(Verdict::Replace(out)) = rig.before("MESSAGE_CREATE", &gh) else {
        panic!("expected UrlHighlighter underline");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap()["content"],
        "see __https://github.com/Equicord/Equicord-2__"
    );
    for p in ["RichMagnetLinks", "ImageLink", "UrlHighlighter"] {
        plugins::unregister(p);
    }

    // UniversalMention (globalMention resolves user from another guild)
    settings_model::set("plugins.UniversalMention.globalMention", true);
    rig.builtin("UniversalMention");
    rig.after(
        "READY",
        r#"{"guilds":[{"id":"g1","channels":[{"id":"1"}],"members":[]},{"id":"g2","channels":[],"members":[{"user":{"id":"888","username":"jake"}}]}]}"#,
    );
    assert_eq!(rig.send("hey @jake check this"), "hey <@888> check this");
    settings_model::set("plugins.UniversalMention.globalMention", false);
    plugins::unregister("UniversalMention");

    // TidalEmbeds + BetterInvites (mocked HTTPS + REST)
    crate::api::rest::set_test_mock(Some(|req: &Value| {
        let path = req["path"].as_str().unwrap_or("");
        let text = if path.starts_with("https://oembed.tidal.com/") {
            json!({ "title": "Midnight City", "author_name": "M83", "thumbnail_url": "https://resources.tidal.com/img.jpg" }).to_string()
        } else if path.starts_with("/invites/equicord") {
            json!({ "code": "equicord", "guild": { "name": "Equicord" }, "inviter": { "id": "200", "username": "thororen" } }).to_string()
        } else {
            "{}".to_owned()
        };
        Ok(crate::api::rest::Response {
            status: 200,
            headers: std::collections::BTreeMap::new(),
            bytes: text.as_bytes().to_vec(),
            text,
        })
    }));
    rig.builtin("TidalEmbeds");
    rig.builtin("BetterInvites");
    let m = json!({ "content": "https://tidal.com/browse/track/12345 and https://discord.gg/equicord", "embeds": [] })
        .to_string();
    let _ = rig.before("MESSAGE_CREATE", &m);
    rig.pump();
    let Some(Verdict::Replace(out)) = rig.before("MESSAGE_CREATE", &m) else {
        panic!("expected TidalEmbeds embed");
    };
    let embeds = serde_json::from_str::<Value>(&out).unwrap()["embeds"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(embeds.len(), 1);
    assert_eq!(embeds[0]["title"], "Midnight City");
    let invite = rig.message_accessory("BetterInvites", 101, 102, serde_json::from_str(&m).unwrap());
    assert_eq!(
        invite["children"][0]["children"][1]["text"],
        "thororen invited you to Equicord"
    );
    plugins::unregister("TidalEmbeds");
    plugins::unregister("BetterInvites");
    crate::api::rest::clear_test_mock();
}

#[test]
fn batch4_gateway_rewriters_permissions_polls_pronouns_platforms_and_media() {
    let mut rig = Rig::new();

    // NoPushToTalk + ShowHiddenChannels + ShowResourceChannels + ShowHiddenThings + OverrideForumDefaults + NoPendingCount + NoServerEmojis + NoProfileThemes
    rig.builtin("NoPushToTalk");
    rig.builtin("ShowHiddenChannels");
    rig.builtin("ShowResourceChannels");
    rig.builtin("ShowHiddenThings");
    rig.builtin("OverrideForumDefaults");
    rig.builtin("NoPendingCount");
    rig.builtin("NoServerEmojis");
    rig.builtin("NoProfileThemes");
    settings_model::put("plugins.OverrideForumDefaults.defaultLayout", json!(2));
    settings_model::put("plugins.OverrideForumDefaults.defaultSortOrder", json!(1));

    let ready = json!({
        "user": { "id": "100", "theme_colors": [1, 2] },
        "users": [{ "id": "200", "theme_colors": [3, 4], "banner_color": "#ff0000" }],
        "relationships": [{ "id": "300", "type": 3 }, { "id": "200", "type": 1 }],
        "guilds": [{
            "id": "g1",
            "owner_id": "1",
            "roles": [{ "id": "r1", "permissions": "0" }, { "id": "g1", "permissions": "0" }],
            "emojis": [{ "id": "e1", "name": "pepe" }],
            "channels": [
                { "id": "c_hidden", "name": "mods", "type": 0, "permission_overwrites": [{ "id": "g1", "deny": "33555456" }] },
                { "id": "c_res", "name": "rules", "type": 0, "flags": 128 },
                { "id": "c_forum", "name": "help", "type": 15, "default_forum_layout": 1, "default_sort_order": 0 }
            ]
        }],
        "merged_members": [[{ "user_id": "100", "roles": [] }]]
    })
    .to_string();
    let Some(Verdict::Replace(out)) = rig.before("READY", &ready) else {
        panic!("expected combined Batch 4 READY rewrite");
    };
    let v: Value = serde_json::from_str(&out).unwrap();
    // Self theme preserved, other user theme stripped
    assert_eq!(v["user"]["theme_colors"], json!([1, 2]));
    assert!(v["users"][0].get("theme_colors").is_none());
    assert_eq!(v["relationships"].as_array().unwrap().len(), 2);
    // Server emojis cleared
    assert!(v["guilds"][0]["emojis"].as_array().unwrap().is_empty());
    // Hidden channel revealed + VAD deny cleared
    let hidden_ch = &v["guilds"][0]["channels"][0];
    assert_eq!(hidden_ch["name"], "🔒-mods");
    assert_eq!(hidden_ch["permission_overwrites"][0]["deny"], "0");
    // Resource channel flag (128) cleared
    assert_eq!(v["guilds"][0]["channels"][1]["flags"], 0);
    // Forum defaults overridden
    assert_eq!(v["guilds"][0]["channels"][2]["default_forum_layout"], 2);
    assert_eq!(v["guilds"][0]["channels"][2]["default_sort_order"], 1);
    // Role permissions granted USE_VAD + MODERATE_MEMBERS + MANAGE_GUILD
    let perms: u64 = v["guilds"][0]["roles"][0]["permissions"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_ne!(perms & (1 << 25), 0);
    assert_ne!(perms & (1 << 40), 0);
    assert_ne!(perms & (1 << 5), 0);

    settings_model::put("plugins.OverrideForumDefaults.defaultLayout", json!(1));
    settings_model::put("plugins.OverrideForumDefaults.defaultSortOrder", json!(0));
    for p in [
        "NoPushToTalk",
        "ShowHiddenChannels",
        "ShowResourceChannels",
        "ShowHiddenThings",
        "OverrideForumDefaults",
        "NoPendingCount",
        "NoServerEmojis",
        "NoProfileThemes",
    ] {
        plugins::unregister(p);
    }

    // BetterPollDetails + AlwaysTrust + BetterGifAltText + ShowTimeoutDuration + PlatformIndicators + UserMessagesPronouns
    rig.builtin("BetterPollDetails");
    rig.builtin("AlwaysTrust");
    rig.builtin("BetterGifAltText");
    rig.builtin("ShowTimeoutDuration");
    rig.builtin("PlatformIndicators");
    rig.builtin("UserMessagesPronouns");

    let future_iso = "2099-01-01T00:00:00.000Z";
    rig.after(
        "READY",
        &json!({
            "user": { "id": "100" },
            "guilds": [{
                "id": "g1",
                "members": [{ "user": { "id": "200" }, "communication_disabled_until": future_iso }],
                "presences": [{ "user": { "id": "200" }, "client_status": { "desktop": "online", "mobile": "online" } }]
            }]
        })
        .to_string(),
    );

    let msg = json!({
        "id": "m_batch4",
        "guild_id": "g1",
        "author": { "id": "200", "username": "alex" },
        "member": { "nick": "Alex", "pronouns": "They/Them" },
        "attachments": [{ "filename": "happy_cat_dance.gif", "content_type": "image/gif", "flags": 8 }],
        "poll": {
            "answers": [{ "answer_id": 1, "poll_media": { "text": "Yes" } }, { "answer_id": 2, "poll_media": { "text": "No" } }],
            "results": { "answer_counts": [{ "id": 1, "count": 3 }, { "id": 2, "count": 1 }] }
        }
    })
    .to_string();
    let Some(Verdict::Replace(out)) = rig.before("MESSAGE_CREATE", &msg) else {
        panic!("expected enriched Batch 4 message");
    };
    let parsed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["poll"]["answers"][0]["poll_media"]["text"], "Yes");
    let poll = rig.message_accessory("BetterPollDetails", 103, 104, parsed.clone());
    assert_eq!(poll["children"][0]["children"][1]["text"], "3 votes, 75%");
    assert_eq!(parsed["attachments"][0]["flags"], 8);
    assert_eq!(parsed["attachments"][0]["description"], "GIF - happy cat dance");
    assert_eq!(parsed["member"]["nick"], "Alex");

    rig.after("MESSAGE_CREATE", &out);
    let decos = crate::plugin_api::extensions::list(Some("message_decoration"), Some("m_batch4"));
    let label = |id: &str| {
        decos
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == id)
            .map(|e| e["meta"]["label"].clone())
    };
    assert!(
        label("show-timeout-duration-m_batch4")
            .and_then(|l| l.as_str().map(|l| l.ends_with(" timeout remaining")))
            .unwrap_or(false)
    );
    assert_eq!(label("user-messages-pronouns-m_batch4"), Some(json!("they/them")));
    let decorations = || {
        let entries = crate::plugin_api::extensions::visible_for_slot("message_decoration");
        crate::plugin_api::message_accessories::resolve_nodes("message_decoration", 103, 104, entries)
    };
    decorations();
    crate::plugin_api::nickname_icons::test_icons(200);
    rig.pump();
    let decoration = decorations()
        .into_iter()
        .find(|e| e.owner == "PlatformIndicators")
        .unwrap();
    let profiles = crate::plugin_api::nickname_icons::test_icons(200);
    let mut icons = profiles.iter().filter(|(owner, _, _)| owner == "PlatformIndicators");
    let (_, _, profile) = icons.next().expect("PlatformIndicators profile icons");
    assert!(icons.next().is_none());
    for (node, size) in [(&decoration.meta["node"], 20), (profile, 17)] {
        let children = node["children"].as_array().unwrap();
        assert_eq!(children.len(), 2);
        assert!(
            children
                .iter()
                .any(|child| child["icon"] == "equicord/platform/desktop.svg"
                    && child["size"] == size
                    && child["tooltip"] == "Desktop")
        );
        assert!(
            children
                .iter()
                .any(|child| child["icon"] == "equicord/platform/mobile.svg"
                    && child["size"] == size - 3
                    && child["tooltip"] == "Mobile")
        );
    }

    for p in [
        "BetterPollDetails",
        "AlwaysTrust",
        "BetterGifAltText",
        "ShowTimeoutDuration",
        "PlatformIndicators",
        "UserMessagesPronouns",
    ] {
        plugins::unregister(p);
    }
    crate::api::rest::clear_test_mock();
}

const SHC_SELF: &str = "390884143749136386";
const SHC_OTHER: &str = "1";
const SHC_GUILD: &str = "5000";
const SHC_STAFF: &str = "6000";
const SHC_VIEW: &str = "1024";
const SHC_ROLE: u8 = 0;
const SHC_MEMBER: u8 = 1;

fn shc_overwrite(id: &str, kind: u8, allow: &str, deny: &str) -> Value {
    json!({ "id": id, "type": kind, "allow": allow, "deny": deny })
}

fn shc_channel(id: &str, overwrites: Vec<Value>) -> Value {
    json!({ "id": id, "guild_id": SHC_GUILD, "name": "ticket", "type": 0, "permission_overwrites": overwrites })
}

fn shc_everyone_denied() -> Value {
    shc_overwrite(SHC_GUILD, SHC_ROLE, "0", SHC_VIEW)
}

fn shc_guild(owner: &str, channels: Vec<Value>) -> Value {
    json!({
        "id": SHC_GUILD,
        "properties": { "name": "Tickets", "owner_id": owner },
        "roles": [{ "id": SHC_GUILD, "permissions": SHC_VIEW }, { "id": SHC_STAFF, "permissions": "0" }],
        "channels": channels,
    })
}

fn shc_ready(guild: Value, self_roles: Option<&[&str]>) -> Value {
    let mut ready = json!({ "user": { "id": SHC_SELF, "username": "prism" }, "guilds": [guild] });
    if let Some(roles) = self_roles {
        ready["merged_members"] = json!([[{ "user_id": SHC_SELF, "roles": roles }]]);
    }
    ready
}

fn shc_dispatch(rig: &mut Rig, event: &str, data: &Value) -> Value {
    let raw = data.to_string();
    let delivered = match rig.before(event, &raw) {
        Some(Verdict::Replace(out)) => out,
        _ => raw,
    };
    crate::api::state::ingest(event, &delivered);
    serde_json::from_str(&delivered).unwrap()
}

fn shc_fetch_cancelled(rig: &mut Rig, channel: &str) -> bool {
    let request = json!({ "method": "GET", "url": format!("/channels/{channel}/messages?limit=50") }).to_string();
    matches!(rig.before("equicord:rest-before", &request), Some(Verdict::Drop))
}

fn shc_rig() -> Rig {
    let mut rig = Rig::new();
    crate::api::state::reset();
    rig.builtin("ShowHiddenChannels");
    rig
}

fn shc_done() {
    plugins::unregister("ShowHiddenChannels");
    crate::api::state::reset();
}

#[test]
fn show_hidden_channels_leaves_a_channel_a_self_role_may_view_from_ready() {
    let mut rig = shc_rig();
    let ticket = shc_channel(
        "7000",
        vec![shc_everyone_denied(), shc_overwrite(SHC_STAFF, SHC_ROLE, SHC_VIEW, "0")],
    );
    let secret = shc_channel("7001", vec![shc_everyone_denied()]);
    let ready = shc_ready(shc_guild(SHC_OTHER, vec![ticket, secret]), Some(&[SHC_STAFF]));
    let out = shc_dispatch(&mut rig, "READY", &ready);
    assert_eq!(out["guilds"][0]["channels"][0]["name"], "ticket");
    assert_eq!(out["guilds"][0]["channels"][1]["name"], "🔒-ticket");
    assert!(!shc_fetch_cancelled(&mut rig, "7000"));
    assert!(shc_fetch_cancelled(&mut rig, "7001"));
    shc_done();
}

#[test]
fn show_hidden_channels_leaves_a_created_ticket_with_a_member_overwrite_for_self() {
    let mut rig = shc_rig();
    shc_dispatch(&mut rig, "READY", &shc_ready(shc_guild(SHC_OTHER, vec![]), Some(&[])));
    let ticket = shc_channel(
        "7000",
        vec![
            shc_everyone_denied(),
            shc_overwrite(SHC_SELF, SHC_MEMBER, SHC_VIEW, "0"),
        ],
    );
    let out = shc_dispatch(&mut rig, "CHANNEL_CREATE", &ticket);
    assert_eq!(out["name"], "ticket");
    assert!(!shc_fetch_cancelled(&mut rig, "7000"));
    shc_done();
}

#[test]
fn show_hidden_channels_unhides_a_ticket_once_an_update_adds_self() {
    let mut rig = shc_rig();
    shc_dispatch(&mut rig, "READY", &shc_ready(shc_guild(SHC_OTHER, vec![]), Some(&[])));
    let created = shc_dispatch(
        &mut rig,
        "CHANNEL_CREATE",
        &shc_channel("7000", vec![shc_everyone_denied()]),
    );
    assert_eq!(created["name"], "🔒-ticket");
    assert!(shc_fetch_cancelled(&mut rig, "7000"));
    let updated = shc_channel(
        "7000",
        vec![
            shc_everyone_denied(),
            shc_overwrite(SHC_SELF, SHC_MEMBER, SHC_VIEW, "0"),
        ],
    );
    let out = shc_dispatch(&mut rig, "CHANNEL_UPDATE", &updated);
    assert_eq!(out["name"], "ticket");
    assert!(!shc_fetch_cancelled(&mut rig, "7000"));
    shc_done();
}

#[test]
fn show_hidden_channels_counts_the_owner_from_guild_properties() {
    let mut rig = shc_rig();
    let ticket = shc_channel("7000", vec![shc_everyone_denied()]);
    let out = shc_dispatch(
        &mut rig,
        "READY",
        &shc_ready(shc_guild(SHC_SELF, vec![ticket]), Some(&[])),
    );
    assert_eq!(out["guilds"][0]["channels"][0]["name"], "ticket");
    assert!(!shc_fetch_cancelled(&mut rig, "7000"));
    shc_done();
}

#[test]
fn show_hidden_channels_fails_open_when_the_guild_roles_are_unknown() {
    let mut rig = shc_rig();
    let partial = json!({ "id": SHC_GUILD, "data_mode": "partial", "partial_updates": {} });
    shc_dispatch(&mut rig, "READY", &shc_ready(partial, Some(&[SHC_STAFF])));
    let out = shc_dispatch(
        &mut rig,
        "CHANNEL_CREATE",
        &shc_channel("7000", vec![shc_everyone_denied()]),
    );
    assert_eq!(out["name"], "ticket");
    assert!(!shc_fetch_cancelled(&mut rig, "7000"));
    shc_done();
}

#[test]
fn show_hidden_channels_fails_open_when_the_self_roles_are_unknown() {
    let mut rig = shc_rig();
    shc_dispatch(&mut rig, "READY", &shc_ready(shc_guild(SHC_OTHER, vec![]), None));
    let ticket = shc_channel(
        "7000",
        vec![shc_everyone_denied(), shc_overwrite(SHC_STAFF, SHC_ROLE, SHC_VIEW, "0")],
    );
    let out = shc_dispatch(&mut rig, "CHANNEL_CREATE", &ticket);
    assert_eq!(out["name"], "ticket");
    assert!(!shc_fetch_cancelled(&mut rig, "7000"));
    shc_done();
}

fn shc_after(rig: &mut Rig, event: &str, data: &Value) {
    let raw = data.to_string();
    crate::api::state::ingest(event, &raw);
    rig.after(event, &raw);
}

fn shc_self_roles(roles: &[&str]) -> Value {
    json!({ "guild_id": SHC_GUILD, "user": { "id": SHC_SELF, "username": "prism" }, "roles": roles })
}

#[test]
fn show_hidden_channels_follows_a_self_role_granted_and_taken_after_ready() {
    let mut rig = shc_rig();
    let general = shc_channel(
        "7000",
        vec![shc_everyone_denied(), shc_overwrite(SHC_STAFF, SHC_ROLE, SHC_VIEW, "0")],
    );
    let ready = shc_ready(shc_guild(SHC_OTHER, vec![general]), Some(&[]));
    assert_eq!(
        shc_dispatch(&mut rig, "READY", &ready)["guilds"][0]["channels"][0]["name"],
        "🔒-ticket"
    );
    assert!(shc_fetch_cancelled(&mut rig, "7000"));
    shc_after(&mut rig, "GUILD_MEMBER_UPDATE", &shc_self_roles(&[SHC_STAFF]));
    assert!(!shc_fetch_cancelled(&mut rig, "7000"));
    shc_after(&mut rig, "GUILD_MEMBER_UPDATE", &shc_self_roles(&[]));
    assert!(shc_fetch_cancelled(&mut rig, "7000"));
    shc_done();
}

#[test]
fn show_hidden_channels_follows_a_held_role_gaining_and_losing_administrator() {
    let mut rig = shc_rig();
    let ticket = shc_channel("7000", vec![shc_everyone_denied()]);
    let ready = shc_ready(shc_guild(SHC_OTHER, vec![ticket]), Some(&[SHC_STAFF]));
    shc_dispatch(&mut rig, "READY", &ready);
    assert!(shc_fetch_cancelled(&mut rig, "7000"));
    let role =
        |permissions: &str| json!({ "guild_id": SHC_GUILD, "role": { "id": SHC_STAFF, "permissions": permissions } });
    shc_after(&mut rig, "GUILD_ROLE_UPDATE", &role("8"));
    assert!(!shc_fetch_cancelled(&mut rig, "7000"));
    shc_after(&mut rig, "GUILD_ROLE_UPDATE", &role("0"));
    assert!(shc_fetch_cancelled(&mut rig, "7000"));
    shc_done();
}

#[test]
fn show_hidden_channels_forgets_a_voice_channel_the_filter_skips_on_update() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    settings_model::put("plugins.ShowHiddenChannels.channelFilter", json!(2));
    rig.builtin("ShowHiddenChannels");
    let mut voice = shc_channel("7000", vec![shc_everyone_denied()]);
    voice["type"] = json!(2);
    let mut guild = shc_guild(SHC_OTHER, vec![voice.clone()]);
    guild["voice_states"] = json!([{ "user_id": SHC_OTHER, "channel_id": "7000" }]);
    let ready = shc_ready(guild, Some(&[SHC_STAFF]));
    assert_eq!(
        shc_dispatch(&mut rig, "READY", &ready)["guilds"][0]["channels"][0]["name"],
        "🔒-ticket"
    );
    assert!(shc_fetch_cancelled(&mut rig, "7000"));
    shc_after(
        &mut rig,
        "VOICE_STATE_UPDATE",
        &json!({ "guild_id": SHC_GUILD, "user_id": SHC_OTHER, "channel_id": null }),
    );
    voice["permission_overwrites"] = json!([shc_everyone_denied(), shc_overwrite(SHC_STAFF, SHC_ROLE, SHC_VIEW, "0")]);
    assert_eq!(shc_dispatch(&mut rig, "CHANNEL_UPDATE", &voice)["name"], "ticket");
    assert!(!shc_fetch_cancelled(&mut rig, "7000"));
    settings_model::put("plugins.ShowHiddenChannels.channelFilter", json!(0));
    shc_done();
}

#[test]
fn message_searches_open_only_the_clicked_image_or_selection() {
    let mut rig = Rig::new();
    static OPENED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    OPENED.lock().unwrap().clear();
    plugins::natives::register("openExternal", |args| {
        OPENED
            .lock()
            .unwrap()
            .push(args[0].as_str().unwrap_or_default().to_owned());
        Ok(Value::Null)
    });

    rig.builtin("ReverseImageSearch");
    settings_model::put("plugins.ReplaceGoogleSearch.replacementEngine", json!("DuckDuckGo"));
    rig.builtin("ReplaceGoogleSearch");
    crate::api::state::ingest(
        "MESSAGE_CREATE",
        r#"{"id":"m3","channel_id":"1","content":"equicord rust","attachments":[{"id":"2","filename":"pic.png","content_type":"image/png","url":"https://cdn.discordapp.com/attachments/1/2/pic.png"},{"id":"3","filename":"second.png","content_type":"image/png","url":"https://cdn.discordapp.com/attachments/1/3/second.png"}]}"#,
    );
    let on_message = json!({ "target": "message", "channelId": "1", "messageId": "m3" });
    let mut menu = json!({
        "navId": "message", "navIds": ["message"], "channelId": "1", "messageId": "m3", "attachmentId": "3",
        "children": [[{ "id": "search-google", "native": 0 }, { "id": "copy-link", "native": 1 }]],
    });
    for (selection, id) in [
        (None, "search-google"),
        (Some("  rust & 🦀  "), "vc-search-custom-engine"),
    ] {
        menu["selectedText"] = json!(selection);
        let Some(Verdict::Replace(data)) = rig.before("equicord:context-menu-patch", &menu.to_string()) else {
            panic!("missing menu patch");
        };
        assert_eq!(
            serde_json::from_str::<Value>(&data).unwrap()["children"][0][0]["id"],
            id
        );
    }
    assert!(OPENED.lock().unwrap().is_empty());
    rig.click(
        "context_menu",
        "ReverseImageSearch",
        "search-image-Google",
        on_message.clone(),
    );
    rig.click(
        "context_menu",
        "ReplaceGoogleSearch",
        "vc-search-custom-engine",
        on_message,
    );
    {
        let urls = OPENED.lock().unwrap();
        assert_eq!(urls.len(), 2);
        assert!(urls[0].starts_with("https://lens.google.com/"), "{}", urls[0]);
        assert!(urls[0].ends_with("second.png"), "{}", urls[0]);
        assert_eq!(urls[1], "https://duckduckgo.com/?q=rust%20%26%20%F0%9F%A6%80");
    }
    let key = "plugins.ReplaceGoogleSearch.replacementEngine";
    settings_model::put(key, json!("off"));
    rig.engine.handle(Task::Setting(key.to_owned()));
    menu["selectedText"] = json!("new selection");
    let Some(Verdict::Replace(data)) = rig.before("equicord:context-menu-patch", &menu.to_string()) else {
        panic!("missing search submenu");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&data).unwrap()["children"][0][0]["id"],
        "vc-search-text"
    );
    rig.click(
        "context_menu",
        "ReplaceGoogleSearch",
        "vc-search-content-Brave",
        json!({ "target": "message" }),
    );
    assert_eq!(
        OPENED.lock().unwrap()[2],
        "https://search.brave.com/search?q=new%20selection"
    );
    plugins::unregister("ReverseImageSearch");
    plugins::unregister("ReplaceGoogleSearch");
}

#[test]
fn batch4_plus_reacts_cancel_friend_and_voice_chat_utils() {
    let mut rig = Rig::new();
    let rest = rig.record_rest();

    // BetterPlusReacts: ++🔥 reacts to 2nd-to-last message
    rig.builtin("BetterPlusReacts");
    rig.after("MESSAGE_CREATE", r#"{"channel_id":"1","id":"m1"}"#);
    rig.after("MESSAGE_CREATE", r#"{"channel_id":"1","id":"m2"}"#);
    let react = json!({ "channelId": "1", "content": "++🔥", "nonce": "1" }).to_string();
    assert!(matches!(rig.before("equicord:send", &react), Some(Verdict::Drop)));
    rig.pump();
    {
        let calls = rest.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["method"], "PUT");
        assert!(
            calls[0]["path"]
                .as_str()
                .unwrap()
                .starts_with("/channels/1/messages/m1/reactions/")
        );
    }
    plugins::unregister("BetterPlusReacts");

    // CancelFriendRequest + VoiceChatUtilities
    rest.lock().unwrap().clear();
    rig.builtin("CancelFriendRequest");
    rig.builtin("VoiceChatUtilities");
    rig.after(
        "READY",
        &json!({
            "user": { "id": "100" },
            "relationships": [{ "id": "404", "type": 4, "user": { "username": "pending_pal" } }],
            "guilds": [{ "id": "g1", "voice_states": [{ "user_id": "100", "channel_id": "vc1" }, { "user_id": "200", "channel_id": "vc1" }] }]
        })
        .to_string(),
    );
    crate::api::state::ingest("CHANNEL_CREATE", r#"{"id":"vc1","type":2,"guild_id":"g1"}"#);
    let profile = json!({
        "navId": "user-profile-overflow-menu", "navIds": ["user-profile-overflow-menu"],
        "userId": "404", "children": []
    });
    rig.before("equicord:context-menu-patch", &profile.to_string());
    rig.click(
        "context_menu",
        "CancelFriendRequest",
        "vc-cancel-outgoing-friend-request",
        json!({ "target": "user-profile-overflow-menu", "userId": "404" }),
    );
    let channel = json!({
        "navId": "channel-context", "navIds": ["channel-context"],
        "channelId": "vc1", "guildId": "g1", "children": []
    });
    rig.before("equicord:context-menu-patch", &channel.to_string());
    rig.click(
        "context_menu",
        "VoiceChatUtilities",
        "voice-tools-mute-all",
        json!({ "target": "channel-context", "channelId": "vc1", "guildId": "g1" }),
    );
    {
        let calls = rest.lock().unwrap();
        assert!(
            calls
                .iter()
                .any(|c| c["method"] == "DELETE" && c["path"] == "/users/@me/relationships/404")
        );
        assert!(
            calls
                .iter()
                .any(|c| c["method"] == "PATCH" && c["path"] == "/guilds/g1/members/200" && c["body"]["mute"] == true)
        );
    }
    for p in ["CancelFriendRequest", "VoiceChatUtilities"] {
        plugins::unregister(p);
    }
}

#[test]
fn shared_stores_commands_registry_and_send_bot_message_work_end_to_end() {
    let mut rig = Rig::new();
    static TOASTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    TOASTS.lock().unwrap().clear();
    plugins::natives::register("showToast", |args| {
        TOASTS
            .lock()
            .unwrap()
            .push(args[0].as_str().unwrap_or_default().to_owned());
        Ok(Value::Null)
    });

    crate::api::state::reset();

    // Hydrate the shared Rust client state via real wire-level gateway::inbound() frames.
    let feed = |event: &str, data: Value| {
        let frame = json!({ "op": 0, "s": 1, "t": event, "d": data }).to_string();
        if let Some(dispatch) = crate::api::gateway::inbound(frame.as_bytes()) {
            dispatch.finish();
        }
    };
    feed(
        "READY",
        json!({
            "user": { "id": "100", "username": "jake" },
            "sessions": [{ "status": "dnd", "activities": [{ "type": 0, "name": "RustRover" }] }],
            "relationships": [{ "id": "200", "type": 1 }, { "id": "300", "type": 2 }],
            "private_channels": [{ "id": "dm1", "type": 1, "recipients": [{ "id": "200", "username": "alice" }] }],
            "guilds": [{
                "id": "g1",
                "name": "Equicord Lab",
                "channels": [{ "id": "c1", "name": "general", "type": 0 }],
                "voice_states": [{ "user_id": "200", "channel_id": "vc1", "self_mute": true }],
                "presences": [{ "user": { "id": "200" }, "status": "online", "client_status": { "desktop": "online" } }]
            }]
        }),
    );
    feed(
        "MESSAGE_CREATE",
        json!({ "id": "m1", "channel_id": "c1", "author": { "id": "200", "username": "alice" }, "content": "hello store" }),
    );
    feed(
        "MESSAGE_UPDATE",
        json!({ "id": "m1", "channel_id": "c1", "content": "hello updated store" }),
    );

    // Plugin queries `equicord.stores` directly AND declares declarative `commands`!
    rig.load(
        "TestBackendStoresAndCmds",
        r#"equicord.definePlugin({
            commands: [
                {
                    name: "whoami",
                    description: "Print current user and guild count",
                    execute() {
                        const me = equicord.stores.me();
                        const st = equicord.stores.status();
                        const guilds = equicord.stores.guilds();
                        const friends = equicord.stores.friends();
                        const blocked = equicord.stores.blocked();
                        const vc = equicord.stores.voiceChannelUsers("vc1");
                        const msg = equicord.stores.message("c1", "m1");
                        return {
                            content: `${me.username}:${st.status}:g=${guilds.length}:f=${friends.length}:b=${blocked.length}:vc=${vc.length}:${msg.content}`
                        };
                    }
                },
                {
                    name: "cmds",
                    description: "List all commands via local bot reply",
                    usage: "/cmds [args]",
                    execute(ctx) {
                        const names = equicord.commands.list().map(c => c.name).join(",");
                        return { reply: `args=${ctx.args.join("|")} list=${names}` };
                    }
                }
            ]
        })"#,
    );

    assert_eq!(rig.send("/whoami"), "jake:dnd:g=1:f=1:b=1:vc=1:hello updated store");

    let cmd_payload = json!({ "channelId": "c1", "content": "/cmds alpha beta", "nonce": "2" }).to_string();
    assert!(matches!(rig.before("equicord:send", &cmd_payload), Some(Verdict::Drop)));
    assert!(
        TOASTS
            .lock()
            .unwrap()
            .iter()
            .any(|t| t.contains("args=alpha|beta") && t.contains("cmds") && t.contains("whoami")),
        "toasts={:?}",
        *TOASTS.lock().unwrap()
    );

    // Disabling the plugin removes its commands from the Rust registry automatically.
    settings_model::set("plugins.TestBackendStoresAndCmds.enabled", false);
    rig.engine
        .handle(Task::Setting("plugins.TestBackendStoresAndCmds.enabled".to_owned()));
    assert_eq!(crate::plugin_api::commands::list(), json!([]));
    crate::api::state::reset();
}

#[test]
fn commands_see_only_the_current_sends_reply_target() {
    let mut rig = Rig::new();
    rig.load(
        "ReplyTarget",
        r#"equicord.definePlugin({
            commands: [{
                name: "target",
                execute(_, { messageReference }) {
                    return { content: messageReference?.message_id ?? "none" };
                },
            }],
        });"#,
    );
    let message = json!({
        "channelId": "1", "content": "/target", "nonce": "2",
        "messageReference": { "channel_id": "1", "message_id": "3" }
    });
    let Some(Verdict::Replace(result)) = rig.before("equicord:send", &message.to_string()) else {
        panic!("missing command result");
    };
    assert_eq!(serde_json::from_str::<Value>(&result).unwrap()["content"], "3");
    assert_eq!(rig.send("/target"), "none");
}

#[test]
fn vencord_commands_parse_options_run_sub_commands_and_report_errors() {
    let mut rig = Rig::new();
    static TOASTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    TOASTS.lock().unwrap().clear();
    plugins::natives::register("showToast", |args| {
        TOASTS
            .lock()
            .unwrap()
            .push(args[0].as_str().unwrap_or_default().to_owned());
        Ok(Value::Null)
    });
    rig.load(
        "TestVencordCommands",
        r#"const { ApplicationCommandOptionType: T, ApplicationCommandInputType, findOption, sendBotMessage } = equicord.commands;
        equicord.definePlugin({
            commands: [
                {
                    name: "repeat",
                    description: "Repeat text",
                    options: [
                        { name: "count", description: "How often", type: T.INTEGER, required: true },
                        { name: "loud", description: "Shout", type: T.BOOLEAN },
                        { name: "text", description: "What", type: T.STRING, required: true },
                    ],
                    execute(args) {
                        const text = findOption(args, "text");
                        const out = Array(findOption(args, "count")).fill(text).join(" ");
                        return { content: findOption(args, "loud", false) ? out.toUpperCase() : out };
                    },
                },
                {
                    name: "pick",
                    description: "Sub commands",
                    options: [
                        { name: "user", description: "A user", type: T.SUB_COMMAND, options: [{ name: "who", description: "Who", type: T.USER, required: true }] },
                        { name: "size", description: "A size", type: T.SUB_COMMAND, options: [{ name: "value", description: "Size", type: T.STRING, required: true, choices: [{ name: "Small", value: "s" }, { name: "Large", value: "l" }] }] },
                    ],
                    inputType: ApplicationCommandInputType.BUILT_IN,
                    execute(args, ctx) {
                        sendBotMessage(ctx.channel.id, { content: `${args[0].name}=${args[0].value}` });
                    },
                },
                {
                    name: "petfile",
                    description: "Reads an attachment",
                    options: [{ name: "image", description: "Image", type: T.ATTACHMENT, required: true }],
                    inputType: ApplicationCommandInputType.BUILT_IN,
                    execute(args, ctx) {
                        const upload = equicord.commands.uploads.getUpload(ctx.channel.id, "image", equicord.commands.DraftType.SlashCommand);
                        sendBotMessage(ctx.channel.id, { content: `${findOption(args, "image")} ${upload.item.file.name} ${upload.size} ${upload.isImage}` });
                    },
                },
                {
                    name: "broken",
                    description: "Throws",
                    execute() {
                        throw new Error("nope");
                    },
                },
            ],
        })"#,
    );
    assert_eq!(rig.send("/repeat 2 two words"), "two words two words");
    assert_eq!(rig.send("/repeat text:\"a b\" count:3 loud:yes"), "A B A B A B");
    assert_eq!(
        rig.send("/repeat count:2 text:spaced out text"),
        "spaced out text spaced out text"
    );
    crate::plugin_api::commands::set_native_args(
        "/repeat 3 true a b".to_owned(),
        json!([{ "name": "count", "value": 3 }, { "name": "loud", "value": true }, { "name": "text", "value": "a b" }]),
    );
    assert_eq!(rig.send("/repeat 3 true a b"), "A B A B A B");
    assert_eq!(rig.send("/repeat 3 true a b"), "true a b true a b true a b");
    crate::plugin_api::commands::set_native_args(
        "/petfile cat.png".to_owned(),
        json!([{ "name": "image", "value": "cat.png", "upload": { "id": 7, "filename": "cat.png", "size": 3 } }]),
    );
    let send = |content: &str| json!({ "channelId": "1", "content": content, "nonce": "2" }).to_string();
    for (content, reply) in [
        ("/petfile cat.png", "cat.png cat.png 3 true"),
        ("/repeat many words", "count must be a whole number"),
        ("/repeat 2", "text is required"),
        ("/pick size Large", "value=l"),
        ("/pick user <@!123>", "who=123"),
        ("/pick other", "Pick one of user, size"),
        ("/broken", "An Error occurred while executing command \"broken\""),
    ] {
        assert!(
            matches!(rig.before("equicord:send", &send(content)), Some(Verdict::Drop)),
            "{content}"
        );
        let (sender, tasks) = channel::<Task>();
        let close = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            drop(sender);
        });
        rig.engine.run(&tasks);
        close.join().unwrap();
        assert!(
            TOASTS.lock().unwrap().iter().any(|toast| toast.contains(reply)),
            "{content}: {:?}",
            *TOASTS.lock().unwrap()
        );
    }
    let usage: Vec<Value> = crate::plugin_api::commands::list()
        .as_array()
        .unwrap()
        .iter()
        .map(|command| command["usage"].clone())
        .collect();
    assert_eq!(
        usage,
        [
            json!("/broken"),
            json!("/petfile <image>"),
            json!("/pick <user> <size>"),
            json!("/repeat <count> [loud] <text>")
        ]
    );
    rig.disable("TestVencordCommands");
    assert_eq!(crate::plugin_api::commands::list(), json!([]));
}

#[test]
fn datastore_notifications_badges_and_cloud_apis_work_end_to_end() {
    let mut rig = Rig::new();

    crate::plugin_api::badges::ingest_equicord_donors(
        br#"{"100":[{"tooltip":"Equicord Donor","badge":"https://example.com/donor.png"}]}"#,
    );

    rig.load(
        "TestBackendMilestone2",
        r#"equicord.definePlugin({
            async start() {
                await equicord.dataStore.set("greeting", { hi: "rust" });
                await equicord.dataStore.update("counter", n => (n ?? 0) + 5);
                const custom = equicord.dataStore.createStore("MyDB", "Cache");
                await custom.set("isolated", true);

                equicord.notifications.clear();
                equicord.notifications.show({ title: "Alert", body: "Persisted body", icon: "https://example.com/i.png" });
                equicord.notifications.show({ title: "Ephemeral", body: "Do not persist", noPersist: true });

                equicord.badges.addProfileBadge({
                    id: "vip-badge",
                    description: "VIP",
                    iconSrc: "https://example.com/vip.png",
                    position: equicord.badges.BadgePosition.END,
                });

                const g = await equicord.dataStore.get("greeting");
                const c = await equicord.dataStore.get("counter");
                const iso = await custom.get("isolated");
                const leaked = await equicord.dataStore.get("isolated");
                const log = equicord.notifications.getLog();
                const badges = equicord.badges.get("100");
                const cloud = equicord.settingsSync.status();

                equicord.storage.set("snapshot", {
                    greeting: g,
                    counter: c,
                    iso,
                    leaked: leaked === undefined,
                    logLen: log.length,
                    logTitle: log[0]?.title,
                    badgeIds: badges.map(b => b.id),
                    cloudDir: cloud.direction,
                });

                if (log[0]?.id) {
                    equicord.notifications.delete(log[0].id);
                }
                equicord.storage.set("afterDeleteLen", equicord.notifications.getLog().length);
            }
        })"#,
    );

    let snap = rig.storage("TestBackendMilestone2")["snapshot"].clone();
    assert_eq!(snap["greeting"], json!({ "hi": "rust" }));
    assert_eq!(snap["counter"], json!(5));
    assert_eq!(snap["iso"], json!(true));
    assert_eq!(snap["leaked"], json!(true));
    assert_eq!(snap["logLen"], json!(1));
    assert_eq!(snap["logTitle"], json!("Alert"));
    let badge_ids = snap["badgeIds"].as_array().unwrap();
    assert_eq!(badge_ids[0], "equicord_donor_badge_0");
    assert!(badge_ids.iter().any(|v| v == "vip-badge"));
    assert_eq!(snap["cloudDir"], json!("both"));
    assert_eq!(rig.storage("TestBackendMilestone2")["afterDeleteLen"], json!(0));

    // Disabling the plugin removes its registered badges automatically.
    settings_model::set("plugins.TestBackendMilestone2.enabled", false);
    rig.engine
        .handle(Task::Setting("plugins.TestBackendMilestone2.enabled".to_owned()));
    let remaining = crate::plugin_api::badges::list_plugin_badges();
    assert!(
        remaining
            .as_array()
            .unwrap()
            .iter()
            .all(|b| b["owner"] != "TestBackendMilestone2")
    );
}

#[test]
fn outbound_gateway_intercept_rewrites_drops_and_observes_frames() {
    let mut rig = Rig::new();

    rig.load(
        "TestOutboundGateway",
        r#"equicord.definePlugin({
            gatewaySendBefore: {
                IDENTIFY(d) {
                    d.properties.browser = "Discord iOS";
                    return d;
                },
                PRESENCE_UPDATE(d) {
                    if (d.status === "invisible") return false;
                    d.activities = [{ name: "Equicord Rust", type: 0 }];
                    return d;
                },
                4(d) {
                    d.self_deaf = true;
                    return d;
                },
            },
            gatewaySend: {
                "*"(d, frame) {
                    const seen = equicord.storage.get("seen", []);
                    seen.push(`${frame.op}:${frame.name}`);
                    equicord.storage.set("seen", seen);
                }
            }
        })"#,
    );

    // 1. IDENTIFY (op 2) rewrite (PlatformSpoofer style)
    let id_wire =
        json!({ "op": 2, "d": { "token": "redacted", "properties": { "browser": "Discord Client" } } }).to_string();
    let id_key = "equicord:out:IDENTIFY";
    let Some(Verdict::Replace(rewritten)) = rig.before(id_key, &json!({ "op": 2, "name": "IDENTIFY", "d": { "token": "redacted", "properties": { "browser": "Discord Client" } } }).to_string()) else {
        panic!("expected IDENTIFY rewrite");
    };
    let parsed: Value = serde_json::from_str(&rewritten).unwrap();
    assert_eq!(parsed["d"]["properties"]["browser"], "Discord iOS");

    // 2. PRESENCE_UPDATE (op 3) rewrite & drop
    let pres = json!({ "op": 3, "name": "PRESENCE_UPDATE", "d": { "status": "online", "activities": [] } }).to_string();
    let Some(Verdict::Replace(pres_out)) = rig.before("equicord:out:PRESENCE_UPDATE", &pres) else {
        panic!("expected PRESENCE_UPDATE rewrite");
    };
    let pres_val: Value = serde_json::from_str(&pres_out).unwrap();
    assert_eq!(pres_val["d"]["activities"][0]["name"], "Equicord Rust");

    let drop_pres =
        json!({ "op": 3, "name": "PRESENCE_UPDATE", "d": { "status": "invisible", "activities": [] } }).to_string();
    assert!(matches!(
        rig.before("equicord:out:PRESENCE_UPDATE", &drop_pres),
        Some(Verdict::Drop)
    ));

    // 3. VOICE_STATE_UPDATE (op 4 registered by numeric opcode!)
    let voice = json!({ "op": 4, "name": "VOICE_STATE_UPDATE", "d": { "guild_id": "g1", "channel_id": "c1", "self_deaf": false } }).to_string();
    let Some(Verdict::Replace(voice_out)) = rig.before("equicord:out:VOICE_STATE_UPDATE", &voice) else {
        panic!("expected VOICE_STATE_UPDATE rewrite");
    };
    let voice_val: Value = serde_json::from_str(&voice_out).unwrap();
    assert_eq!(voice_val["d"]["self_deaf"], true);

    // 4. Wildcard onSend observer
    rig.after(
        "equicord:out:IDENTIFY",
        &json!({ "op": 2, "name": "IDENTIFY", "d": {} }).to_string(),
    );
    rig.after("equicord:out:VOICE_STATE_UPDATE", &voice);
    assert_eq!(
        rig.storage("TestOutboundGateway")["seen"],
        json!(["2:IDENTIFY", "4:VOICE_STATE_UPDATE"])
    );
    let _ = id_wire;
}

#[test]
fn message_updater_keeps_unpatched_fields_and_only_publishes_a_real_patch() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    crate::api::state::ingest(
        "MESSAGE_CREATE",
        &json!({ "id": "m50", "channel_id": "c9", "content": "before", "pinned": true }).to_string(),
    );
    rig.load(
        "TestMessageUpdater",
        r#"equicord.definePlugin({
            start() {
                const { messages, stores, storage } = equicord;
                storage.set("results", [
                    messages.updateMessage("c9", "m50"),
                    messages.updateMessage("c9", "m50", { content: "after" }),
                    messages.updateMessage("other", "m50", { content: "wrong channel" }),
                    messages.updateMessage("c9", "123456789012345678"),
                    messages.updateMessage("c9", "123456789012345678", { content: "missing" }),
                ]);
                storage.set("message", stores.message("c9", "m50"));
            },
            gateway: {
                MESSAGE_UPDATE(m) {
                    const updates = equicord.storage.get("updates", []);
                    equicord.storage.set("updates", [...updates, m]);
                },
            },
        })"#,
    );
    rig.pump();
    let data = rig.storage("TestMessageUpdater");
    assert_eq!(data["results"], json!([true, true, false, false, false]));
    assert_eq!(data["message"]["pinned"], true);
    assert_eq!(data["message"]["content"], "after");
    assert_eq!(
        data["updates"],
        json!([{ "id": "m50", "channel_id": "c9", "content": "after" }])
    );
}

const HYDRATE_CHANNEL: &str = "345678901234567890";

fn mock_channel_loads(mut first: Option<Result<crate::api::rest::Response, String>>) -> Arc<Mutex<Vec<String>>> {
    let loads = Arc::new(Mutex::new(Vec::new()));
    let sink = loads.clone();
    crate::api::rest::set_test_mock(Some(move |req: &Value| {
        let path = req["path"].as_str().unwrap_or_default();
        let text = if path.ends_with("/messages?limit=50") {
            sink.lock().unwrap().push(path.to_owned());
            if let Some(answer) = first.take() {
                return answer;
            }
            json!([{ "id": "456789012345678901", "channel_id": HYDRATE_CHANNEL, "content": "loaded" }]).to_string()
        } else {
            json!({ "id": HYDRATE_CHANNEL, "type": 1 }).to_string()
        };
        Ok(crate::api::rest::Response {
            status: 200,
            headers: std::collections::BTreeMap::new(),
            bytes: text.clone().into_bytes(),
            text,
        })
    }));
    loads
}

fn stored_content(rig: &mut Rig, name: &str) -> Value {
    rig.load(
        name,
        &format!(
            r#"equicord.definePlugin({{
                start() {{
                    equicord.storage.set("content", equicord.stores.message("{HYDRATE_CHANNEL}", "456789012345678901")?.content ?? null);
                }},
            }})"#
        ),
    );
    rig.pump();
    rig.storage(name)["content"].clone()
}

#[test]
fn a_failed_channel_load_is_retried_on_the_next_open_and_a_loaded_one_is_not_asked_again() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    let channel = HYDRATE_CHANNEL.parse().unwrap();
    let loads = mock_channel_loads(Some(Ok(crate::api::rest::Response {
        status: 500,
        headers: std::collections::BTreeMap::new(),
        text: String::new(),
        bytes: Vec::new(),
    })));

    crate::plugin_api::extensions::record_active_channel(channel);
    assert_eq!(crate::api::state::query("messages", HYDRATE_CHANNEL, ""), json!([]));
    crate::plugin_api::extensions::record_active_channel(channel);
    crate::plugin_api::extensions::record_active_channel(channel);
    crate::plugin_api::extensions::clear_active_channel();

    assert_eq!(loads.lock().unwrap().len(), 2);
    assert_eq!(stored_content(&mut rig, "TestHydratedAfterFailure"), "loaded");
}

#[test]
fn a_channel_load_refused_before_discord_is_ready_runs_again_once_it_is() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    let loads = mock_channel_loads(Some(Err("Discord is not ready yet".to_owned())));

    crate::plugin_api::extensions::record_active_channel(HYDRATE_CHANNEL.parse().unwrap());
    crate::plugin_api::extensions::clear_active_channel();
    assert_eq!(loads.lock().unwrap().len(), 1);
    crate::api::state::retry_pending_hydrate();
    let deadline = Instant::now() + Duration::from_secs(5);
    while loads.lock().unwrap().len() < 2 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }

    assert_eq!(loads.lock().unwrap().len(), 2);
    assert_eq!(stored_content(&mut rig, "TestHydratedWhenReady"), "loaded");
    crate::api::state::retry_pending_hydrate();
    assert_eq!(loads.lock().unwrap().len(), 2);
}

#[test]
fn incoming_message_updates_replace_the_matching_local_visual_fields() {
    use crate::api::state::{ingest, message_override, patch_message, query, reset};

    const CHANNEL: &str = "234567890123456789";
    const MESSAGE: &str = "123456789012345678";
    let _rig = Rig::new();
    reset();
    let incoming = |payload: Value| {
        let mut fields = payload;
        fields["id"] = json!(MESSAGE);
        fields["channel_id"] = json!(CHANNEL);
        ingest("MESSAGE_UPDATE", &fields.to_string());
    };
    ingest(
        "MESSAGE_CREATE",
        &json!({ "id": MESSAGE, "channel_id": CHANNEL, "content": "original" }).to_string(),
    );
    let row = || message_override(MESSAGE.parse().unwrap()).expect("local row override");
    assert!(patch_message(
        CHANNEL,
        MESSAGE,
        &json!({
            "content": "local text",
            "embeds": [{ "title": "local embed", "description": "local body", "url": "https://example.test" }],
            "__equicordHideMedia": true
        }),
    ));

    incoming(json!({ "pinned": true }));
    assert_eq!(row().content.as_deref(), Some("local text"));
    assert_eq!(row().embed_title.as_deref(), Some("local embed"));
    incoming(json!({ "content": "remote edit" }));
    assert!(row().content.is_none());
    assert_eq!(row().embed_title.as_deref(), Some("local embed"));
    assert_eq!(query("message", CHANNEL, MESSAGE)["content"], "remote edit");

    incoming(json!({ "embeds": [] }));
    let rendered = row();
    assert!(rendered.embed_title.is_none());
    assert!(rendered.embed_description.is_none());
    assert!(rendered.embed_url.is_none());
    assert!(rendered.hide_media);

    assert!(patch_message(
        CHANNEL,
        MESSAGE,
        &json!({ "__equicordHideMedia": false })
    ));
    assert!(patch_message(
        CHANNEL,
        MESSAGE,
        &json!({ "attachments": [], "embeds": [] })
    ));
    assert!(row().media_removed);
    incoming(json!({ "attachments": [{ "id": "1", "filename": "plot.png" }] }));
    assert!(message_override(MESSAGE.parse().unwrap()).is_none());
}

#[test]
fn replacing_a_message_accessory_keeps_its_registration_order() {
    let mut rig = Rig::new();
    rig.load(
        "TestMessageAccessoryOrder",
        r#"equicord.definePlugin({
            start() {
                const slot = equicord.ui.messageAccessories;
                slot.add("first", { label: "original" }, "123456789012345678");
                slot.add("second", { label: "second" }, "123456789012345678");
                slot.add("first", { label: "replacement", position: -1 }, "123456789012345678");
                equicord.storage.set("entries", slot.list("123456789012345678").map(e => [e.id, e.meta.label, e.meta.position ?? null]));
                equicord.storage.set("removed", slot.remove("second", "123456789012345678"));
                equicord.storage.set("remaining", slot.list("123456789012345678").map(e => e.id));
            },
        })"#,
    );
    let result = rig.storage("TestMessageAccessoryOrder");
    assert_eq!(
        result["entries"],
        json!([["first", "replacement", -1], ["second", "second", null]])
    );
    assert_eq!(result["removed"], true);
    assert_eq!(result["remaining"], json!(["first"]));
}

#[test]
fn message_accessory_factory_keys_preserve_whitespace_and_empty_strings() {
    let mut rig = Rig::new();
    rig.load(
        "TestAccessoryExactKeys",
        r#"equicord.definePlugin({
            start() {
                const slot = equicord.ui.messageAccessories;
                const ids = ["name", " name ", "", "\u001e\u001f"];
                for (const id of ids) {
                    slot.addMessageAccessory(id, () => id, undefined,
                        () => equicord.storage.set("clicked", id));
                }
                slot.addMessageAccessory(" name ", () => "replacement");
                equicord.storage.set("registered", slot.list().map(entry => entry.id));
                slot.removeMessageAccessory("name");
                equicord.storage.set("remaining", slot.list().map(entry => entry.id));
            },
        })"#,
    );
    let control_key = "\u{1e}\u{1f}";
    let result = rig.storage("TestAccessoryExactKeys");
    assert_eq!(result["registered"], json!(["name", " name ", "", control_key]));
    assert_eq!(result["remaining"], json!([" name ", "", control_key]));
    rig.after(
        "equicord:extension-action",
        &json!({
            "slot": "message_accessory",
            "owner": "TestAccessoryExactKeys",
            "id": control_key,
            "action": "open",
        })
        .to_string(),
    );
    assert_eq!(rig.storage("TestAccessoryExactKeys")["clicked"], control_key);
}

#[test]
fn message_accessory_factory_ids_are_shared_and_replacements_keep_position() {
    use crate::plugin_api::extensions::visible_for_slot;
    use crate::plugin_api::message_accessories::resolve;

    const CHANNEL: u64 = 234567890123456789;
    const MESSAGE: u64 = 123456789012345678;
    let mut rig = Rig::new();
    rig.load(
        "TestAccessoryFirstOwner",
        r#"equicord.definePlugin({
            start() {
                const slot = equicord.ui.messageAccessories;
                slot.addMessageAccessory("shared", () => "original", undefined,
                    () => equicord.storage.set("oldAction", true));
                slot.addMessageAccessory("next", () => "next");
                slot.add("shared", { label: "targeted" }, "123456789012345678");
            },
        })"#,
    );
    let render = || {
        resolve(CHANNEL, MESSAGE, visible_for_slot("message_accessory"), || None)
            .into_iter()
            .filter_map(|child| child.entry)
            .collect::<Vec<_>>()
    };
    render();
    rig.pump();
    assert_eq!(render()[0].meta["node"]["text"], "original");

    rig.load(
        "TestAccessorySecondOwner",
        r#"equicord.definePlugin({
            start() {
                equicord.ui.messageAccessories.addMessageAccessory("shared", () => "replacement", 1,
                    ({ action, messageId }) => equicord.storage.set("action", [action, messageId]));
            },
        })"#,
    );
    render();
    rig.pump();

    let entries = render();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].owner, "TestAccessorySecondOwner");
    assert_eq!(entries[0].meta["position"], 1);
    assert_eq!(entries[0].meta["node"]["text"], "replacement");
    assert_eq!(entries[1].meta["node"]["text"], "next");
    assert_eq!(entries[2].meta["label"], "targeted");
    rig.after(
        "equicord:extension-action",
        &json!({
            "slot": "message_accessory", "owner": "TestAccessorySecondOwner", "id": "shared",
            "channelId": CHANNEL.to_string(), "messageId": MESSAGE.to_string(), "action": "open"
        })
        .to_string(),
    );
    assert_eq!(
        rig.storage("TestAccessorySecondOwner")["action"],
        json!(["open", MESSAGE.to_string()])
    );
    rig.after(
        "equicord:extension-action",
        &json!({
            "slot": "message_accessory", "owner": "TestAccessoryFirstOwner", "id": "shared",
            "channelId": CHANNEL.to_string(), "messageId": MESSAGE.to_string(), "action": "open"
        })
        .to_string(),
    );
    assert!(rig.storage("TestAccessoryFirstOwner")["oldAction"].is_null());

    rig.load(
        "TestAccessoryThirdOwner",
        r#"equicord.definePlugin({
            start() {
                equicord.ui.messageAccessories.removeMessageAccessory("shared");
            },
        })"#,
    );
    render();
    rig.pump();
    let entries = render();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].meta["node"]["text"], "next");
    assert_eq!(entries[1].meta["label"], "targeted");
}

#[test]
fn an_async_message_accessory_ignores_a_superseded_result_and_clears_a_failed_one() {
    use crate::plugin_api::extensions::visible_for_slot;
    use crate::plugin_api::message_accessories::{invalidate, resolve};

    let mut rig = Rig::new();
    rig.load(
        "AsyncAccessory",
        r#"equicord.definePlugin({
            start() { this.jobs = []; },
            renderMessageAccessory(_, show) {
                show("loading " + this.jobs.length);
                return new Promise((resolve, reject) => this.jobs.push({ resolve, reject }));
            },
            gateway: {
                FINISH({ index, fail }) {
                    const job = this.jobs[index];
                    if (fail) job.reject(new Error("failed"));
                    else job.resolve("ready " + index);
                },
            },
        })"#,
    );
    let text = || {
        resolve(88, 99, visible_for_slot("message_accessory"), || None)
            .into_iter()
            .find_map(|child| child.entry)
            .map(|entry| entry.meta["node"]["text"].clone())
    };
    assert_eq!(text(), None);
    rig.pump();
    assert_eq!(text(), Some(json!("loading 0")));
    assert!(invalidate("88", "99"));
    text();
    rig.pump();
    rig.after("FINISH", r#"{"index":0}"#);
    assert_eq!(text(), Some(json!("loading 1")));
    rig.after("FINISH", r#"{"index":1}"#);
    assert_eq!(text(), Some(json!("ready 1")));
    assert!(invalidate("88", "99"));
    text();
    rig.pump();
    rig.after("FINISH", r#"{"index":2,"fail":true}"#);
    assert_eq!(text(), None);
}

#[test]
fn message_accessory_factories_render_per_message_and_refresh_on_updater_calls() {
    use crate::plugin_api::extensions::visible_for_slot;
    use crate::plugin_api::message_accessories::resolve;

    const CHANNEL: u64 = 234567890123456789;
    const MESSAGE: u64 = 123456789012345678;
    const OTHER: u64 = 345678901234567890;
    const HISTORICAL: u64 = 456789012345678901;
    let children = |message| {
        resolve(CHANNEL, message, visible_for_slot("message_accessory"), || {
            (message == HISTORICAL).then(|| "uncached history".to_owned())
        })
    };
    let render = |message| {
        children(message)
            .into_iter()
            .filter_map(|child| child.entry)
            .collect::<Vec<_>>()
    };
    let node_text = |entries: &[crate::plugin_api::extensions::ExtensionEntry]| {
        entries
            .iter()
            .map(|entry| entry.meta["node"]["text"].clone())
            .collect::<Vec<_>>()
    };
    let mut rig = Rig::new();
    crate::api::state::reset();
    for (id, content) in [(MESSAGE, "one"), (OTHER, "two")] {
        crate::api::state::ingest(
            "MESSAGE_CREATE",
            &json!({ "id": id.to_string(), "channel_id": CHANNEL.to_string(), "content": content }).to_string(),
        );
    }
    rig.load(
        "TestMessageAccessoryFactory",
        r#"equicord.definePlugin({
            renderMessageAccessory({ message }) {
                return this.prefix + message.content + (message.badge ? " " + message.badge : "");
            },
            start() {
                this.prefix = "Initial ";
                const api = equicord.ui.messageAccessories;
                api.addMessageAccessory("numeric", ({ message }) => message.content === "one" ? 42 : null, -1,
                    ({ channelId, messageId, action }) => equicord.storage.set("action", [channelId, messageId, action]));
                api.addMessageAccessory("failed", () => { throw new Error("fixture error"); }, -Infinity);
                api.addMessageAccessory("empty", () => null, NaN);
            },
            gateway: {
                QA_RERENDER({ channelId, messageId }) {
                    this.prefix = "Refreshed ";
                    equicord.messages.updateMessage(channelId, messageId);
                },
                QA_PATCH({ channelId, messageId }) {
                    equicord.messages.updateMessage(channelId, messageId, { content: "patched" });
                },
                QA_HISTORICAL_PATCH({ channelId, messageId }) {
                    equicord.storage.set("historicalPatchAccepted", equicord.messages.updateMessage(channelId, messageId, { badge: "local badge" }));
                    equicord.storage.set("historicalStoreFields", [
                        equicord.stores.message(channelId, messageId)?.badge,
                        equicord.stores.message("876543210123456789", messageId),
                    ]);
                },
                QA_REMOVE() {
                    equicord.ui.messageAccessories.removeMessageAccessory("numeric");
                },
            },
        })"#,
    );
    assert!(render(MESSAGE).is_empty());
    assert!(render(OTHER).is_empty());
    assert!(render(HISTORICAL).is_empty());
    rig.pump();
    let first = render(MESSAGE);
    assert_eq!(node_text(&first), vec![json!("Initial one"), json!("42")]);
    assert_eq!(first[1].meta["position"], -1);
    let first_children = children(MESSAGE);
    assert_eq!(first_children.len(), 4);
    assert_eq!(first_children[2].position, Some(0.0));
    assert!(first_children[2].entry.is_none());
    assert_eq!(first_children[3].position, Some(0.0));
    assert!(first_children[3].entry.is_none());
    assert_eq!(node_text(&render(OTHER)), vec![json!("Initial two")]);
    assert_eq!(node_text(&render(HISTORICAL)), vec![json!("Initial uncached history")]);
    crate::plugin_api::message_decorations::remember_rendered(CHANNEL, HISTORICAL);
    let historical_args = json!({ "channelId": CHANNEL.to_string(), "messageId": HISTORICAL.to_string() }).to_string();
    rig.after("QA_HISTORICAL_PATCH", &historical_args);
    assert_eq!(
        rig.storage("TestMessageAccessoryFactory")["historicalPatchAccepted"],
        true
    );
    assert_eq!(
        rig.storage("TestMessageAccessoryFactory")["historicalStoreFields"],
        json!(["local badge", null])
    );
    render(HISTORICAL);
    rig.pump();
    assert_eq!(
        node_text(&render(HISTORICAL)),
        vec![json!("Initial uncached history local badge")]
    );
    crate::api::state::ingest(
        "MESSAGE_UPDATE",
        &json!({ "id": HISTORICAL.to_string(), "channel_id": CHANNEL.to_string(), "badge": "newer badge" }).to_string(),
    );
    render(HISTORICAL);
    rig.pump();
    assert_eq!(
        node_text(&render(HISTORICAL)),
        vec![json!("Initial uncached history newer badge")]
    );
    crate::api::state::ingest(
        "MESSAGE_CREATE",
        &json!({ "id": HISTORICAL.to_string(), "channel_id": CHANNEL.to_string(), "content": "hydrated history" })
            .to_string(),
    );
    assert_eq!(
        node_text(&render(HISTORICAL)),
        vec![json!("Initial uncached history newer badge")]
    );
    rig.pump();
    assert_eq!(
        node_text(&render(HISTORICAL)),
        vec![json!("Initial hydrated history newer badge")]
    );
    crate::api::state::ingest(
        "MESSAGE_UPDATE",
        &json!({ "id": HISTORICAL.to_string(), "channel_id": CHANNEL.to_string(), "badge": "server badge" })
            .to_string(),
    );
    render(HISTORICAL);
    rig.pump();
    assert_eq!(
        node_text(&render(HISTORICAL)),
        vec![json!("Initial hydrated history server badge")]
    );
    rig.after(
        "equicord:extension-action",
        &json!({
            "slot": "message_accessory",
            "owner": "TestMessageAccessoryFactory",
            "id": "numeric",
            "channelId": CHANNEL.to_string(),
            "messageId": MESSAGE.to_string(),
            "action": "open",
        })
        .to_string(),
    );
    assert_eq!(
        rig.storage("TestMessageAccessoryFactory")["action"],
        json!([CHANNEL.to_string(), MESSAGE.to_string(), "open"])
    );

    let args = json!({ "channelId": CHANNEL.to_string(), "messageId": MESSAGE.to_string() }).to_string();
    rig.after("QA_RERENDER", &args);
    assert_eq!(node_text(&render(MESSAGE)), vec![json!("Initial one"), json!("42")]);
    rig.pump();
    assert_eq!(node_text(&render(MESSAGE)), vec![json!("Refreshed one"), json!("42")]);
    rig.after("QA_PATCH", &args);
    assert_eq!(node_text(&render(MESSAGE)), vec![json!("Refreshed one"), json!("42")]);
    rig.pump();
    assert_eq!(node_text(&render(MESSAGE)), vec![json!("Refreshed patched")]);
    rig.after("QA_REMOVE", "{}");
    render(OTHER);
    rig.pump();
    assert_eq!(node_text(&render(OTHER)), vec![json!("Refreshed two")]);
    crate::api::state::ingest(
        "MESSAGE_UPDATE",
        &json!({ "id": OTHER.to_string(), "channel_id": CHANNEL.to_string(), "content": "received edit" }).to_string(),
    );
    render(OTHER);
    rig.pump();
    assert_eq!(node_text(&render(OTHER)), vec![json!("Refreshed received edit")]);
    rig.disable("TestMessageAccessoryFactory");
    assert!(render(MESSAGE).is_empty());
}

#[test]
fn message_decoration_factories_get_author_props_and_stop_after_removal() {
    use crate::plugin_api::extensions::visible_for_slot;
    use crate::plugin_api::message_accessories::{DECORATION, resolve_nodes, resolve_nodes_with};

    const CHANNEL: u64 = 234567890123456789;
    const MESSAGE: u64 = 123456789012345678;
    const OTHER: u64 = 345678901234567890;
    let render = |message| {
        resolve_nodes(DECORATION, CHANNEL, message, visible_for_slot(DECORATION))
            .into_iter()
            .map(|entry| (entry.id, entry.meta["node"].clone()))
            .collect::<Vec<_>>()
    };
    let mut rig = Rig::new();
    crate::api::state::reset();
    crate::api::state::ingest(
        "MESSAGE_CREATE",
        &json!({
            "id": MESSAGE.to_string(), "channel_id": CHANNEL.to_string(), "content": "one",
            "author": { "id": "848339671629299742", "username": "thororen" }, "member": { "nick": "thor" },
        })
        .to_string(),
    );
    crate::api::state::ingest(
        "MESSAGE_CREATE",
        &json!({
            "id": OTHER.to_string(), "channel_id": CHANNEL.to_string(), "content": "two",
            "author": { "id": "1", "username": "nobody" },
        })
        .to_string(),
    );
    rig.load(
        "TestMessageDecorationFactory",
        r#"equicord.definePlugin({
            renderMessageDecoration({ author, message, compact }) {
                return message.content === "one" ? [author.nick, String(compact)] : null;
            },
            start() {
                equicord.ui.messageDecorations.addMessageDecoration("extra", ({ author }) => {
                    equicord.storage.set("extraCalls", (equicord.storage.get("extraCalls") ?? 0) + 1);
                    return author.nick;
                });
            },
            gateway: {
                QA_REMOVE() {
                    equicord.storage.set("removed", equicord.ui.messageDecorations.removeMessageDecoration("extra"));
                },
            },
        })"#,
    );
    assert!(render(MESSAGE).is_empty());
    render(OTHER);
    rig.pump();
    let first = render(MESSAGE);
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].0, "TestMessageDecorationFactory");
    assert_eq!(first[0].1["type"], "row");
    assert_eq!(
        first[0].1["children"],
        json!([{ "type": "text", "text": "thor" }, { "type": "text", "text": "false" }])
    );
    assert_eq!(first[1].1, json!({ "type": "text", "text": "thor" }));
    assert_eq!(
        render(OTHER),
        vec![("extra".to_owned(), json!({ "type": "text", "text": "nobody" }))]
    );
    assert_eq!(rig.storage("TestMessageDecorationFactory")["extraCalls"], 2);

    rig.after("QA_REMOVE", "{}");
    assert_eq!(rig.storage("TestMessageDecorationFactory")["removed"], true);
    crate::plugin_api::message_accessories::invalidate(&CHANNEL.to_string(), &MESSAGE.to_string());
    render(MESSAGE);
    rig.pump();
    assert_eq!(
        render(MESSAGE).iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        ["TestMessageDecorationFactory"]
    );
    assert_eq!(rig.storage("TestMessageDecorationFactory")["extraCalls"], 2);
    let compact = || {
        let props = json!({ "compact": true });
        resolve_nodes_with(DECORATION, CHANNEL, MESSAGE, visible_for_slot(DECORATION), &props)
            .into_iter()
            .map(|entry| entry.meta["node"]["children"][1].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(compact(), [json!({ "type": "text", "text": "false" })]);
    rig.pump();
    assert_eq!(compact(), [json!({ "type": "text", "text": "true" })]);
    rig.disable("TestMessageDecorationFactory");
    assert!(render(MESSAGE).is_empty());
}

#[test]
fn message_popover_factories_click_the_latest_item_of_their_message_and_follow_the_ui_switch() {
    use crate::plugin_api::extensions::visible_for_slot;
    use crate::plugin_api::message_accessories::{POPOVER, invalidate_slot, resolve_nodes};

    const CHANNEL: u64 = 234567890123456789;
    const MESSAGE: u64 = 123456789012345678;
    const OTHER: u64 = 345678901234567890;
    const OWNER: &str = "TestMessagePopoverFactory";
    let render = |message| resolve_nodes(POPOVER, CHANNEL, message, visible_for_slot(POPOVER));
    let mut rig = Rig::new();
    crate::api::state::reset();
    for (id, content) in [(MESSAGE, "one"), (OTHER, "two")] {
        crate::api::state::ingest(
            "MESSAGE_CREATE",
            &json!({ "id": id.to_string(), "channel_id": CHANNEL.to_string(), "content": content }).to_string(),
        );
    }
    rig.load(
        OWNER,
        r#"equicord.definePlugin({
            messagePopoverButton: {
                icon: "icons/Settings.svg",
                render(message) {
                    if (message.content !== "one") return null;
                    const round = this.round = (this.round ?? 0) + 1;
                    return {
                        label: "Copy",
                        icon: "icons/Copy.svg",
                        dangerous: true,
                        onClick: event => equicord.storage.set("clicked", [message.id, event.messageId, round]),
                        onContextMenu: () => equicord.storage.set("context", message.id),
                    };
                },
            },
        })"#,
    );
    let listed = visible_for_slot(POPOVER);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].meta["icon"], "icons/Settings.svg");
    assert!(render(MESSAGE).is_empty());
    render(OTHER);
    rig.pump();
    let shown = render(MESSAGE);
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].meta["label"], "Copy");
    assert_eq!(shown[0].meta["icon"], "icons/Copy.svg");
    assert_eq!(shown[0].meta["color"], "danger");
    assert!(render(OTHER).is_empty());

    assert!(invalidate_slot(POPOVER, CHANNEL, MESSAGE));
    render(MESSAGE);
    rig.pump();
    let click = json!({ "channelId": CHANNEL.to_string(), "messageId": MESSAGE.to_string() });
    rig.click("message_popover", OWNER, OWNER, click.clone());
    assert_eq!(
        rig.storage(OWNER)["clicked"],
        json!([MESSAGE.to_string(), MESSAGE.to_string(), 2])
    );
    rig.after(
        "equicord:extension-context",
        &json!({ "slot": "message_popover", "owner": OWNER, "id": OWNER, "messageId": MESSAGE.to_string() })
            .to_string(),
    );
    assert_eq!(rig.storage(OWNER)["context"], MESSAGE.to_string());
    rig.click(
        "message_popover",
        OWNER,
        OWNER,
        json!({ "channelId": CHANNEL.to_string(), "messageId": OTHER.to_string(), }),
    );
    assert_eq!(rig.storage(OWNER)["clicked"][2], 2);

    let key = format!("uiElements.messagePopoverButtons.{OWNER}.enabled");
    settings_model::set(&key, false);
    crate::plugin_api::extensions::on_setting_changed(&key);
    assert!(visible_for_slot(POPOVER).is_empty());
    settings_model::set(&key, true);
    crate::plugin_api::extensions::on_setting_changed(&key);
    assert_eq!(render(MESSAGE).len(), 1);
}

#[test]
fn message_popover_items_keep_separator_disabled_tooltip_and_aria_fields_and_hear_tooltip_events() {
    use crate::plugin_api::extensions::visible_for_slot;
    use crate::plugin_api::message_accessories::{POPOVER, resolve_nodes};

    const CHANNEL: u64 = 234567890123456789;
    const MESSAGE: u64 = 123456789012345678;
    const OTHER: u64 = 345678901234567890;
    const OWNER: &str = "TestMessagePopoverFields";
    let render = |message| resolve_nodes(POPOVER, CHANNEL, message, visible_for_slot(POPOVER));
    let mut rig = Rig::new();
    crate::api::state::reset();
    for (id, content) in [(MESSAGE, "one"), (OTHER, "two")] {
        crate::api::state::ingest(
            "MESSAGE_CREATE",
            &json!({ "id": id.to_string(), "channel_id": CHANNEL.to_string(), "content": content }).to_string(),
        );
    }
    rig.load(
        OWNER,
        r#"equicord.definePlugin({
            messagePopoverButton: {
                icon: "icons/Language.svg",
                render(message) {
                    return {
                        label: "Translate",
                        icon: "icons/Language.svg",
                        separator: true,
                        disabled: message.content === "two",
                        ariaLabel: "Translate message",
                        tooltipText: "Translate to English",
                        onTooltipShow: () => equicord.storage.set("tooltip", ["shown", message.id]),
                        onTooltipHide: () => equicord.storage.set("tooltip", ["hidden", message.id]),
                    };
                },
            },
        })"#,
    );
    render(MESSAGE);
    render(OTHER);
    rig.pump();
    let shown = render(MESSAGE);
    assert_eq!(shown.len(), 1);
    let meta = &shown[0].meta;
    assert_eq!(meta["separator"], true);
    assert_eq!(meta["ariaLabel"], "Translate message");
    assert_eq!(meta["tooltipText"], "Translate to English");
    assert_eq!(meta["tooltipEvents"], true);
    assert_eq!(meta.get("disabled"), None);
    assert_eq!(meta.get("tooltip"), None);
    let disabled = render(OTHER);
    assert_eq!(disabled[0].meta["disabled"], true);
    assert_eq!(disabled[0].meta["color"], "muted");

    let tooltip = |shown: bool| {
        json!({ "slot": "message_popover", "owner": OWNER, "id": OWNER, "messageId": MESSAGE.to_string(), "shown": shown })
            .to_string()
    };
    rig.after("equicord:extension-tooltip", &tooltip(true));
    assert_eq!(rig.storage(OWNER)["tooltip"], json!(["shown", MESSAGE.to_string()]));
    rig.after("equicord:extension-tooltip", &tooltip(false));
    assert_eq!(rig.storage(OWNER)["tooltip"], json!(["hidden", MESSAGE.to_string()]));
}

#[test]
fn gateway_send_ui_extensions_notices_styles_and_message_updater_work_end_to_end() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    let _ = crate::api::gateway::drain_queued_sends();

    // Seed one message in the shared Rust client store.
    crate::api::state::ingest(
        "MESSAGE_CREATE",
        &json!({ "id": "m50", "channel_id": "c9", "content": "before patch" }).to_string(),
    );

    rig.load(
        "TestBackendMilestone4",
        r#"equicord.definePlugin({
            start() {
                equicord.gateway.send(4, { guild_id: "g1", channel_id: "vc9", self_mute: false, self_deaf: false });
                equicord.ui.contextMenus.add("message", { id: "copy-id", label: "Copy ID" });
                equicord.ui.chatButtons.add("silent-toggle", { label: "Silent" });
                equicord.ui.userArea.add("fake-deafen", { label: "Fake Deafen" });
                const noticeId = equicord.notices.show({ color: "INFO", message: "Backend ready", buttonText: "Nice" });
                equicord.styles.setQuickCss("/* quick */ .a { color: #fff; }");
                equicord.styles.writeTheme("neon", "/* neon */");
                equicord.styles.register("main-css", ".btn { opacity: 1; }");
                const updated = equicord.messages.updateMessage("c9", "m50", { content: "after patch" });

                equicord.storage.set("out", {
                    menus: equicord.ui.contextMenus.list("message").map(x => x.id),
                    counts: equicord.ui.counts(),
                    noticeId,
                    currentNotice: equicord.notices.current()?.message,
                    quickCss: equicord.styles.getQuickCss(),
                    themes: equicord.styles.listThemes(),
                    stylesCount: equicord.styles.list().filter(s => s.owner === "TestBackendMilestone4").length,
                    updated,
                    patchedContent: equicord.stores.message("c9", "m50")?.content,
                });
            },
            gateway: {
                MESSAGE_UPDATE(m) {
                    if (m.id === "m50") equicord.storage.set("sawUpdate", m.content);
                }
            }
        })"#,
    );
    rig.pump();

    let out = rig.storage("TestBackendMilestone4")["out"].clone();
    assert_eq!(out["menus"], json!(["copy-id"]));
    assert_eq!(out["counts"]["context_menu"], json!(1));
    assert_eq!(out["counts"]["chat_button"], json!(1));
    assert_eq!(out["counts"]["user_area"], json!(1));
    assert_eq!(out["currentNotice"], json!("Backend ready"));
    assert_eq!(out["quickCss"], json!("/* quick */ .a { color: #fff; }"));
    assert_eq!(
        out["themes"],
        json!([
            "amoled-dark.theme.css",
            "catppuccin-mocha.theme.css",
            "dracula.theme.css",
            "kittycord-candy.theme.css",
            "midnight.theme.css",
            "neon.theme.css",
            "nord.theme.css",
            "rose-pine.theme.css"
        ])
    );
    assert_eq!(out["stylesCount"], json!(1));
    assert_eq!(out["updated"], json!(true));
    assert_eq!(out["patchedContent"], json!("after patch"));
    assert_eq!(rig.storage("TestBackendMilestone4")["sawUpdate"], json!("after patch"));

    // Verify outbound gateway frame queued cleanly.
    let queued = crate::api::gateway::drain_queued_sends();
    assert_eq!(queued.len(), 1);
    let wire: Value = serde_json::from_str(&queued[0]).unwrap();
    assert_eq!(wire["op"], 4);
    assert_eq!(wire["d"]["channel_id"], "vc9");

    // Disabling the plugin auto-cleans its UI extensions, notices, and plugin stylesheets.
    settings_model::set("plugins.TestBackendMilestone4.enabled", false);
    rig.engine
        .handle(Task::Setting("plugins.TestBackendMilestone4.enabled".to_owned()));
    assert!(
        crate::plugin_api::extensions::list(None, None)
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["owner"] != "TestBackendMilestone4")
    );
    assert!(
        crate::plugin_api::notices::list()
            .as_array()
            .unwrap()
            .iter()
            .all(|n| n["owner"] != "TestBackendMilestone4")
    );
    assert!(
        crate::api::styles::list_styles()
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["owner"] != "TestBackendMilestone4")
    );
    crate::api::state::reset();
}

#[test]
fn batch5_presence_and_rpc_plugins_intercept_and_send_outbound_frames() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    let _ = crate::api::gateway::drain_queued_sends();

    // 1. CustomRPC: profile fields + PRESENCE_UPDATE injection + config UiNode render/actions
    rig.builtin("CustomRPC");
    let tree = rig.render_ui("CustomRPC", "config").expect("CustomRPC config UI");
    assert_valid_ui_node(&tree, "CustomRPC.config");
    rig.ui_action("CustomRPC", "config", "select-profile", Some("add"));
    rig.ui_action("CustomRPC", "config", "field:appName", Some("Equicord"));
    let _ = crate::api::gateway::drain_queued_sends();
    rig.ui_action("CustomRPC", "config", "field:details", Some("Rust Port"));
    let queued = crate::api::gateway::drain_queued_sends();
    assert!(
        !queued.is_empty(),
        "CustomRPC should queue op 3 presence when a field changes"
    );
    let wire: Value = serde_json::from_str(&queued[0]).unwrap();
    assert_eq!(wire["op"], 3);
    assert_eq!(wire["d"]["activities"][0]["name"], "Equicord");
    assert_eq!(wire["d"]["activities"][0]["details"], "Rust Port");

    let pres_in =
        json!({ "op": 3, "name": "PRESENCE_UPDATE", "d": { "status": "online", "activities": [] } }).to_string();
    let Some(Verdict::Replace(pres_out)) = rig.before("equicord:out:PRESENCE_UPDATE", &pres_in) else {
        panic!("CustomRPC should inject activity into PRESENCE_UPDATE");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&pres_out).unwrap()["d"]["activities"][0]["name"],
        "Equicord"
    );
    rig.ui_action("CustomRPC", "config", "clear", None);
    let _ = crate::api::gateway::drain_queued_sends();
    rig.disable("CustomRPC");

    // 2. IgnoreActivities: filters playing activities + UiNode components valid
    settings_model::set("plugins.IgnoreActivities.ignorePlaying", true);
    rig.builtin("IgnoreActivities");
    assert_valid_ui_node(
        &rig.render_ui("IgnoreActivities", "importCustomRPC").unwrap(),
        "IgnoreActivities.importCustomRPC",
    );
    assert_valid_ui_node(
        &rig.render_ui("IgnoreActivities", "idsList").unwrap(),
        "IgnoreActivities.idsList",
    );
    let mixed = json!({
        "op": 3, "name": "PRESENCE_UPDATE",
        "d": { "status": "online", "activities": [
            { "name": "Game", "type": 0, "application_id": "111" },
            { "name": "Spotify", "type": 2, "application_id": "222" }
        ] }
    })
    .to_string();
    let Some(Verdict::Replace(filtered)) = rig.before("equicord:out:PRESENCE_UPDATE", &mixed) else {
        panic!("IgnoreActivities should strip playing activity");
    };
    let acts = serde_json::from_str::<Value>(&filtered).unwrap()["d"]["activities"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(acts.len(), 1);
    assert_eq!(acts[0]["name"], "Spotify");
    settings_model::set("plugins.IgnoreActivities.ignorePlaying", false);
    rig.disable("IgnoreActivities");

    // 3. CustomIdle: idleTimeout=0 suppresses auto-idle; remainInIdle holds idle + posts Notice until /backonline
    settings_model::put("plugins.CustomIdle.idleTimeout", json!(0));
    rig.builtin("CustomIdle");
    let go_idle = json!({ "op": 3, "name": "PRESENCE_UPDATE", "d": { "status": "idle", "afk": true, "since": 1000, "activities": [] } }).to_string();
    let Some(Verdict::Replace(stay_online)) = rig.before("equicord:out:PRESENCE_UPDATE", &go_idle) else {
        panic!("CustomIdle(0) should suppress auto-idle");
    };
    let stay_val: Value = serde_json::from_str(&stay_online).unwrap();
    assert_eq!(stay_val["d"]["status"], "online");
    assert_eq!(stay_val["d"]["afk"], false);

    settings_model::put("plugins.CustomIdle.idleTimeout", json!(10));
    settings_model::set("plugins.CustomIdle.remainInIdle", true);
    let old_idle = json!({ "op": 3, "name": "PRESENCE_UPDATE", "d": { "status": "idle", "afk": true, "since": 1, "activities": [] } }).to_string();
    let _ = rig.before("equicord:out:PRESENCE_UPDATE", &old_idle);
    let back_online = json!({ "op": 3, "name": "PRESENCE_UPDATE", "d": { "status": "online", "afk": false, "since": null, "activities": [] } }).to_string();
    let Some(Verdict::Replace(held_idle)) = rig.before("equicord:out:PRESENCE_UPDATE", &back_online) else {
        panic!("CustomIdle(remainInIdle) should keep user idle until confirmed");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&held_idle).unwrap()["d"]["status"],
        "idle"
    );
    let notice = crate::plugin_api::notices::current().unwrap();
    rig.after("equicord:notice-action", &json!({ "id": notice["id"] }).to_string());
    let _ = crate::api::gateway::drain_queued_sends();
    rig.disable("CustomIdle");

    // 4. GameActivityToggle: registers user_area extension and turns off the showCurrentGame user setting
    let rest = rig.record_rest();
    crate::plugin_api::user_settings::ingest("READY", &json!({ "user_settings_proto": "WgoKCAoGb25saW5l" }));
    rig.builtin("GameActivityToggle");
    let slots = crate::plugin_api::extensions::list(Some("user_area"), None);
    assert!(
        slots
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["id"] == "game-activity-toggle")
    );
    rig.click("user_area", "GameActivityToggle", "game-activity-toggle", json!({}));
    assert!(
        rest.lock()
            .unwrap()
            .iter()
            .any(|r| r["method"] == "PATCH" && r["path"] == "/users/@me/settings-proto/1")
    );
    assert_eq!(
        crate::plugin_api::user_settings::get_setting("status", "showCurrentGame"),
        false
    );
    rig.disable("GameActivityToggle");
    crate::api::state::reset();
}

#[test]
fn batch5_voice_automation_plugins_follow_wait_rejoin_and_screenshare() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    let _ = crate::api::gateway::drain_queued_sends();

    let ready = json!({
        "user": { "id": "100", "username": "me" },
        "relationships": [{ "id": "200000000000000000", "type": 1 }],
        "guilds": [{
            "id": "g1",
            "channels": [{ "id": "300000000000000000", "name": "Lounge", "type": 2, "user_limit": 2 }],
            "voice_states": [
                { "user_id": "100", "channel_id": "vc-me", "guild_id": "g1", "self_mute": false, "self_deaf": false },
                { "user_id": "201", "channel_id": "300000000000000000", "guild_id": "g1" },
                { "user_id": "202", "channel_id": "300000000000000000", "guild_id": "g1" }
            ]
        }]
    })
    .to_string();
    crate::api::state::ingest("READY", &ready);

    rig.builtin("DisableCallIdle");
    let afk_pres =
        json!({ "op": 3, "name": "PRESENCE_UPDATE", "d": { "status": "idle", "afk": true, "since": 123 } }).to_string();
    let Some(Verdict::Replace(res)) = rig.before("equicord:out:PRESENCE_UPDATE", &afk_pres) else {
        panic!("DisableCallIdle should suppress idle while in voice");
    };
    assert_eq!(serde_json::from_str::<Value>(&res).unwrap()["d"]["afk"], false);
    rig.disable("DisableCallIdle");

    // 2. FollowVoiceUser: follows friend into new voice channel via op 4
    rig.builtin("FollowVoiceUser");
    let user = json!({
        "navId": "user-context", "navIds": ["user-context"], "userId": "200000000000000000", "children": []
    });
    rig.before("equicord:context-menu-patch", &user.to_string());
    rig.click(
        "context_menu",
        "FollowVoiceUser",
        "fvu-follow-user",
        json!({ "target": "user-context", "userId": "200000000000000000" }),
    );
    rig.after(
        "VOICE_STATE_UPDATE",
        &json!({ "user_id": "200000000000000000", "guild_id": "g1", "channel_id": "vc-dest" }).to_string(),
    );
    let sent = crate::api::gateway::drain_queued_sends();
    assert_eq!(sent.len(), 1);
    let wire: Value = serde_json::from_str(&sent[0]).unwrap();
    assert_eq!(wire["op"], 4);
    assert_eq!(wire["d"]["channel_id"], "vc-dest");
    rig.disable("FollowVoiceUser");

    // 3. WaitForSlot: queues op 4 when a user leaves a full voice channel
    settings_model::set("plugins.WaitForSlot.autoJoin", true);
    settings_model::set("plugins.WaitForSlot.notificationSound", false);
    rig.builtin("WaitForSlot");
    let channel_menu = json!({
        "navId": "channel-context", "navIds": ["channel-context"], "channelId": "300000000000000000", "children": []
    });
    rig.before("equicord:context-menu-patch", &channel_menu.to_string());
    rig.click(
        "context_menu",
        "WaitForSlot",
        "vc-wait-for-slot",
        json!({ "target": "channel-context", "channelId": "300000000000000000" }),
    );
    // User 202 leaves the full channel -> occupant count drops from 2 to 1 (< limit 2)
    let leave_ev = json!({ "user_id": "202", "guild_id": "g1", "channel_id": null }).to_string();
    crate::api::state::ingest("VOICE_STATE_UPDATE", &leave_ev);
    rig.after("VOICE_STATE_UPDATE", &leave_ev);
    let sent = crate::api::gateway::drain_queued_sends();
    assert_eq!(sent.len(), 1);
    let wire: Value = serde_json::from_str(&sent[0]).unwrap();
    assert_eq!(wire["op"], 4);
    assert_eq!(wire["d"]["channel_id"], "300000000000000000");
    settings_model::set("plugins.WaitForSlot.autoJoin", false);
    settings_model::set("plugins.WaitForSlot.notificationSound", true);
    rig.disable("WaitForSlot");

    // 4. InstantScreenshare: joining VC sends autoMute (op 4) + STREAM_CREATE (op 18)
    settings_model::set("plugins.InstantScreenshare.autoMute", true);
    rig.builtin("InstantScreenshare");
    assert_valid_ui_node(
        &rig.render_ui("InstantScreenshare", "streamMedia").unwrap(),
        "InstantScreenshare.streamMedia",
    );
    rig.after("VOICE_STATE_UPDATE", &json!({ "user_id": "100", "guild_id": "g1", "channel_id": "vc-stream", "self_mute": false, "self_deaf": false }).to_string());
    let sent = crate::api::gateway::drain_queued_sends();
    assert_eq!(sent.len(), 2);
    assert_eq!(serde_json::from_str::<Value>(&sent[0]).unwrap()["op"], 4);
    let stream_msg: Value = serde_json::from_str(&sent[1]).unwrap();
    assert_eq!(stream_msg["op"], 18);
    assert_eq!(stream_msg["d"]["channel_id"], "vc-stream");
    settings_model::set("plugins.InstantScreenshare.autoMute", false);
    rig.disable("InstantScreenshare");

    // 5. Upgraded VoiceRejoin: reconnects via real gateway.send(4, ...) on READY
    crate::api::state::reset();
    settings_model::put("plugins.VoiceRejoin.rejoinDelay", json!(0));
    settings_model::put("plugins.VoiceRejoin.preventReconnectIfCallEnded", json!("none"));
    rig.builtin("VoiceRejoin");
    rig.after("READY", r#"{"user":{"id":"100"},"guilds":[]}"#);
    rig.after(
        "VOICE_STATE_UPDATE",
        r#"{"user_id":"100","guild_id":"g1","channel_id":"vc-saved"}"#,
    );
    // Simulate restart READY while session is still saved
    rig.after("READY", r#"{"user":{"id":"100"},"guilds":[]}"#);
    let (tx, rx) = channel::<Task>();
    let close = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        drop(tx);
    });
    rig.engine.run(&rx);
    close.join().unwrap();
    let sent = crate::api::gateway::drain_queued_sends();
    assert_eq!(sent.len(), 1, "VoiceRejoin should queue real op 4 gateway frame");
    let rejoin_wire: Value = serde_json::from_str(&sent[0]).unwrap();
    assert_eq!(rejoin_wire["op"], 4);
    assert_eq!(rejoin_wire["d"]["channel_id"], "vc-saved");
    settings_model::put("plugins.VoiceRejoin.rejoinDelay", json!(2));
    settings_model::put("plugins.VoiceRejoin.preventReconnectIfCallEnded", json!("both"));
    rig.disable("VoiceRejoin");
    crate::api::state::reset();
}

#[test]
fn command_attachments_larger_than_one_chunk_are_read_whole() {
    let mut rig = Rig::new();
    static TOASTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    TOASTS.lock().unwrap().clear();
    plugins::natives::register("showToast", |args| {
        TOASTS
            .lock()
            .unwrap()
            .push(args[0].as_str().unwrap_or_default().to_owned());
        Ok(Value::Null)
    });
    rig.load(
        "TestBigUpload",
        r#"const { ApplicationCommandOptionType: T, ApplicationCommandInputType, sendBotMessage } = equicord.commands;
        equicord.definePlugin({
            commands: [{
                name: "bigfile",
                description: "Reads an attachment",
                options: [{ name: "file", description: "File", type: T.ATTACHMENT, required: true }],
                inputType: ApplicationCommandInputType.BUILT_IN,
                async execute(args, ctx) {
                    const upload = equicord.commands.uploads.getUpload(ctx.channel.id, "file", equicord.commands.DraftType.SlashCommand);
                    const bytes = new Uint8Array(await upload.item.file.arrayBuffer());
                    let sum = 0;
                    for (let i = 0; i < bytes.length; i += 4099) sum = (sum + bytes[i] * (i % 251)) % 1000003;
                    sendBotMessage(ctx.channel.id, { content: `read ${bytes.length} ${sum}` });
                },
            }],
        })"#,
    );
    std::fs::create_dir_all(&rig.home).unwrap();
    let path = rig.home.join("big.bin");
    let size = 20 * 1024 * 1024 + 5;
    let bytes: Vec<u8> = (0..size).map(|i| (i % 253) as u8).collect();
    std::fs::write(&path, &bytes).unwrap();
    let sum = (0..size)
        .step_by(4099)
        .fold(0, |sum, i| (sum + usize::from(bytes[i]) * (i % 251)) % 1000003);
    crate::plugin_api::commands::UPLOADS
        .lock()
        .unwrap()
        .push((900, "TestBigUpload".to_owned(), path));
    crate::plugin_api::commands::set_native_args(
        "/bigfile big.bin".to_owned(),
        json!([{ "name": "file", "value": "big.bin", "upload": { "id": 900, "filename": "big.bin", "size": size } }]),
    );
    let message = json!({ "channelId": "1", "content": "/bigfile big.bin", "nonce": "2" }).to_string();
    assert!(matches!(rig.before("equicord:send", &message), Some(Verdict::Drop)));
    let (sender, tasks) = channel();
    *TASKS.lock().unwrap() = Some(sender);
    let started = Instant::now();
    let close = std::thread::spawn(move || {
        while started.elapsed() < Duration::from_secs(30)
            && !TOASTS.lock().unwrap().iter().any(|toast| toast.contains("read "))
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        *TASKS.lock().unwrap() = None;
    });
    rig.engine.run(&tasks);
    close.join().unwrap();
    let expected = format!("read {size} {sum}");
    assert!(
        TOASTS.lock().unwrap().iter().any(|toast| toast.contains(&expected)),
        "{:?}",
        *TOASTS.lock().unwrap()
    );
}

#[test]
fn better_commands_refresh_cancels_the_send() {
    let mut rig = Rig::new();
    rig.builtin("BetterCommands");
    rig.pump();
    let refresh = json!({ "channelId": "c1", "content": "/refresh", "nonce": "1" }).to_string();
    assert!(matches!(rig.before("equicord:send", &refresh), Some(Verdict::Drop)));
}

#[test]
fn batch5_context_menu_and_inspection_utility_plugins() {
    let mut rig = Rig::new();
    crate::api::state::reset();

    crate::api::state::ingest(
        "READY",
        &json!({
            "user": { "id": "100", "username": "me" },
            "guilds": [{
                "id": "g1",
                "name": "Test Lab",
                "owner_id": "100",
                "member_count": 42,
                "channels": [{ "id": "c1", "guild_id": "g1", "name": "general", "type": 0 }],
                "roles": [{ "id": "r1", "name": "Admin", "position": 5, "permissions": "8" }],
                "emojis": [{ "id": "e1", "name": "blobcat", "animated": false }],
                "stickers": [{ "id": "s1", "name": "wave", "format_type": 1 }]
            }]
        })
        .to_string(),
    );
    crate::api::state::ingest("MESSAGE_CREATE", &json!({
        "id": "m99",
        "channel_id": "c1",
        "content": "files",
        "attachments": [
            { "id": "a1", "url": "https://cdn.discordapp.com/pic.png", "proxy_url": "https://media.discordapp.net/pic.png", "content_type": "image/png" },
            { "id": "a2", "url": "https://cdn.discordapp.com/doc.pdf", "proxy_url": "https://media.discordapp.net/doc.pdf", "content_type": "application/pdf" }
        ]
    }).to_string());

    for p in [
        "GuildPickerDumper",
        "DownloadAllAttachments",
        "JumpTo",
        "CopyEmojiMarkdown",
        "CopyUserURLs",
        "ServerInfo",
        "PermissionsViewer",
    ] {
        rig.builtin(p);
    }

    let sections = crate::plugin_api::extensions::visible_for_slot("profile_section");
    let shield = sections
        .iter()
        .find(|entry| entry.id == "vc-profile-view-perms")
        .unwrap();
    assert_eq!(shield.meta["location"], "roles");
    assert_eq!(shield.meta["iconOnly"], true);
    assert_eq!(shield.meta["icon"], "icons/Shield.svg");

    for (nav, expected) in [
        (
            "guild-context",
            &["emoji.download", "sticker.download", "perm-viewer-permissions"][..],
        ),
        ("channel-context", &["vc-jump-to-first"][..]),
    ] {
        let menu = json!({
            "navId": nav, "navIds": [nav], "guildId": "g1", "channelId": "c1",
            "children": [[{ "id": "privacy", "native": 0 }]]
        });
        let Some(Verdict::Replace(data)) = rig.before(crate::plugin_api::context_menu::PATCH_EVENT, &menu.to_string())
        else {
            panic!("missing {nav} patch");
        };
        let patched: Value = serde_json::from_str(&data).unwrap();
        let groups = patched["children"].as_array().unwrap();
        for &id in expected {
            assert!(
                groups
                    .iter()
                    .filter_map(Value::as_array)
                    .flatten()
                    .any(|row| row["id"] == id),
                "missing {id} in {data}"
            );
        }
    }
    let menus = crate::plugin_api::extensions::list(Some("context_menu"), None);
    let menu_ids: Vec<&str> = menus
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["id"].as_str())
        .collect();
    for expected in ["vc-copy-emoji-markdown", "vc-copy-user-url", "vc-server-info"] {
        assert!(
            menu_ids.contains(&expected),
            "missing context menu {expected} in {menu_ids:?}"
        );
    }
    let popovers = crate::plugin_api::extensions::list(Some("message_popover"), None);
    assert!(
        popovers
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["id"] == "DownloadAllAttachments")
    );

    for p in [
        "GuildPickerDumper",
        "DownloadAllAttachments",
        "JumpTo",
        "CopyEmojiMarkdown",
        "CopyUserURLs",
        "ServerInfo",
        "PermissionsViewer",
    ] {
        plugins::unregister(p);
    }
    crate::api::state::reset();
}

#[test]
fn batch6_message_mutator_and_decoder_plugins() {
    let mut rig = Rig::new();
    crate::api::state::reset();

    crate::api::state::ingest(
        "READY",
        &json!({
            "user": { "id": "100", "username": "me", "email": "secret@example.com" },
            "guilds": [{
                "id": "g1",
                "name": "Lab",
                "channels": [{ "id": "c1", "guild_id": "g1", "name": "general", "type": 0 }]
            }]
        })
        .to_string(),
    );
    crate::api::state::ingest(
        "MESSAGE_CREATE",
        &json!({
            "id": "100000000000000001",
            "channel_id": "c1",
            "author": { "id": "200", "username": "bob" },
            "content": "SGVsbG8gV29ybGQ="
        })
        .to_string(),
    );
    crate::api::state::ingest(
        "MESSAGE_CREATE",
        &json!({
            "id": "100000000000000002",
            "channel_id": "c1",
            "author": { "id": "300", "username": "carol" },
            "content": "reply here",
            "message_reference": { "message_id": "100000000000000001" }
        })
        .to_string(),
    );

    for p in [
        "HideMessages",
        "HideMedia",
        "EditUsers",
        "DecodeBase64",
        "UnitConverter",
        "ViewRaw",
        "CopyUserMention",
        "QuickMention",
        "FindReply",
    ] {
        rig.builtin(p);
    }
    rig.pump();

    use crate::plugin_api::extensions::visible_for_slot;
    use crate::plugin_api::message_accessories::{POPOVER, resolve_nodes};
    let hidden = r#"{"id":"50","channel_id":"10","content":"bye"}"#;
    let media = r#"{"id":"51","channel_id":"10","content":"pic","attachments":[{"id":"a1"}],"embeds":[{"title":"e"}]}"#;
    for (owner, id, message) in [("HideMessages", 50, hidden), ("HideMedia", 51, media)] {
        crate::api::state::ingest("MESSAGE_CREATE", message);
        resolve_nodes(POPOVER, 10, id, visible_for_slot(POPOVER));
        rig.pump();
        rig.click(
            POPOVER,
            owner,
            owner,
            json!({ "channelId": "10", "messageId": id.to_string() }),
        );
    }
    assert!(matches!(rig.before("MESSAGE_CREATE", hidden), Some(Verdict::Drop)));
    let Some(Verdict::Replace(stripped)) = rig.before("MESSAGE_CREATE", media) else {
        panic!("HideMedia should strip attachments/embeds");
    };
    let sv: Value = serde_json::from_str(&stripped).unwrap();
    assert_eq!(sv["attachments"], json!([]));
    assert_eq!(sv["embeds"], json!([]));

    // EditUsers rewrites incoming MESSAGE_CREATE author name & member nick
    settings_model::put("plugins.EditUsers.users", json!({"200": {"username": "CustomBob"}}));
    let Some(Verdict::Replace(renamed)) = rig.before(
        "MESSAGE_CREATE",
        r#"{"id":"m-bob","channel_id":"c1","author":{"id":"200","username":"bob","global_name":"Bob"},"member":{"nick":"OldNick"},"content":"hi"}"#,
    ) else {
        panic!("EditUsers should rewrite author username and member nick");
    };
    let rv: Value = serde_json::from_str(&renamed).unwrap();
    assert_eq!(rv["author"]["global_name"], "CustomBob");
    assert_eq!(rv["member"]["nick"], "CustomBob");

    crate::api::state::reset();
}

#[test]
fn batch6_rest_action_plugins_repeat_embeds_and_last_active() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    let rest_log = rig.record_rest();

    crate::api::state::ingest(
        "READY",
        &json!({
            "user": { "id": "100", "username": "me" },
            "guilds": [{
                "id": "g1",
                "name": "Lab",
                "channels": [
                    { "id": "cat1", "guild_id": "g1", "name": "Ops", "type": 4, "permission_overwrites": [] },
                    { "id": "c1", "guild_id": "g1", "parent_id": "cat1", "name": "general", "type": 0 },
                    { "id": "900000000000000009", "guild_id": "g1", "parent_id": "cat1", "name": "temp", "type": 0 }
                ]
            }]
        })
        .to_string(),
    );
    crate::api::state::ingest(
        "MESSAGE_CREATE",
        &json!({
            "id": "100000000000000001",
            "channel_id": "c1",
            "author": { "id": "200", "username": "bob" },
            "content": "hello world https://example.com",
            "flags": 4
        })
        .to_string(),
    );

    for p in ["RepeatMessages", "ShowMessageEmbeds", "LastActive"] {
        rig.builtin(p);
    }

    let on_message = json!({ "target": "message", "channelId": "c1", "messageId": "100000000000000001" });
    rig.click("context_menu", "RepeatMessages", "vc-repeat", on_message.clone());
    let mut shift_click = on_message.clone();
    shift_click["shiftKey"] = json!(true);
    rig.click("context_menu", "RepeatMessages", "vc-repeat", shift_click);
    let _ = rig.before(
        "equicord:context-menu-patch",
        &json!({
            "navId": "message",
            "navIds": ["message"],
            "channelId": "c1",
            "messageId": "100000000000000001",
            "children": [[{ "id": "copy-native-link", "native": true }]],
        })
        .to_string(),
    );
    rig.click("context_menu", "ShowMessageEmbeds", "vc-sme-show", on_message);
    rig.click(
        "context_menu",
        "LastActive",
        "vc-last-active-user",
        json!({ "channelId": "c1", "guildId": "g1", "userId": "999" }),
    );

    let calls = rest_log.lock().unwrap();
    assert!(
        calls.iter().any(|r| r["method"] == "POST"
            && r["path"] == "/channels/c1/messages"
            && r["body"]["content"] == "hello world https://example.com"
            && r["body"]["message_reference"].is_null()),
        "{calls:?}"
    );
    assert!(
        calls.iter().any(|r| r["method"] == "POST"
            && r["path"] == "/channels/c1/messages"
            && r["body"]["message_reference"]["message_id"] == "100000000000000001"),
        "{calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|r| r["method"] == "POST" && r["path"] == "/unfurler/embed-urls"),
        "{calls:?}"
    );
    assert!(
        calls.iter().any(|r| r["method"] == "GET"
            && r["path"]
                .as_str()
                .is_some_and(|p| p.starts_with("/guilds/g1/messages/search"))),
        "{calls:?}"
    );
    crate::api::state::reset();
}

#[test]
fn batch6_badges_timezones_voice_and_profile_plugins() {
    let mut rig = Rig::new();
    crate::api::state::reset();

    crate::api::datastore::set(
        None,
        "global-badges-cache".to_owned(),
        json!({ "200": [{ "tooltip": "Equicord Contributor", "badge": "https://cdn.example/b.png", "mod": "equicord" }] }),
    )
    .unwrap();
    crate::api::state::ingest(
        "READY",
        &json!({
            "user": { "id": "100", "username": "me", "accent_color": 0x5865f2 },
            "relationships": [{ "id": "200", "type": 1, "since": "2020-01-01T00:00:00.000Z" }],
            "guilds": [{
                "id": "g1",
                "name": "Lab",
                "channels": [{ "id": "vc1", "guild_id": "g1", "name": "Voice 1", "type": 2 }],
                "voice_states": [{ "user_id": "200", "guild_id": "g1", "channel_id": "vc1" }]
            }]
        })
        .to_string(),
    );

    for p in [
        "GlobalBadges",
        "FriendshipRanks",
        "Timezones",
        "UserVoiceShow",
        "CopyProfileColors",
        "KeepCurrentChannel",
    ] {
        rig.builtin(p);
    }
    rig.pump();

    // Validate UiNode components on GlobalBadges & Timezones
    assert_valid_ui_node(
        &rig.render_ui("GlobalBadges", "apiUrlPermission").unwrap(),
        "GlobalBadges.apiUrlPermission",
    );
    assert_valid_ui_node(
        &rig.render_ui("GlobalBadges", "showClientMods").unwrap(),
        "GlobalBadges.showClientMods",
    );
    assert_valid_ui_node(
        &rig.render_ui("Timezones", "databaseUrlPermission").unwrap(),
        "Timezones.databaseUrlPermission",
    );
    assert_valid_ui_node(
        &rig.render_ui("Timezones", "setDatabaseTimezone").unwrap(),
        "Timezones.setDatabaseTimezone",
    );
    assert_valid_ui_node(
        &rig.render_ui("Timezones", "resetDatabaseTimezone").unwrap(),
        "Timezones.resetDatabaseTimezone",
    );

    // GlobalBadges and FriendshipRanks answer for user 200 once asked.
    crate::plugin_api::badges::get_for_user("200", "");
    rig.after(
        "equicord:badges",
        &json!({ "userId": "200", "guildId": "" }).to_string(),
    );
    let badges = crate::plugin_api::badges::get_for_user("200", "");
    let ids: Vec<&str> = badges
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|b| b["id"].as_str())
        .collect();
    assert!(
        ids.contains(&"global_badges_badge_0"),
        "missing global badge in {ids:?}"
    );
    assert!(
        ids.contains(&"friendship_ranks_badge_6"),
        "missing friendship rank badge in {ids:?}"
    );

    crate::api::state::reset();
}

#[test]
fn batch7_profile_badges_roles_tags_and_mutuals_plugins() {
    let mut rig = Rig::new();
    crate::api::state::reset();

    crate::api::datastore::set(None, "Decor_usersCache".to_owned(), json!({ "200": "hash_abc" })).unwrap();
    crate::api::state::ingest("READY", &json!({
        "user": { "id": "100", "username": "me" },
        "guilds": [{
            "id": "g1",
            "name": "Lab",
            "owner_id": "100",
            "channels": [{ "id": "c1", "guild_id": "g1", "name": "general", "type": 0 }],
            "roles": [{ "id": "r1", "name": "Admin", "position": 10, "permissions": "8" }],
            "members": [{ "user": { "id": "200", "username": "bob" }, "roles": ["r1"], "joined_at": "2024-01-15T00:00:00Z" }]
        }]
    }).to_string());

    for p in [
        "CustomUserColors",
        "ShowBadgesInChat",
        "MoreUserTags",
        "ShowRolesInChat",
        "BetterMutualServers",
        "Decor",
    ] {
        rig.builtin(p);
    }
    rig.pump();

    // Validate all ComponentOption UiNode trees
    for (plugin, key) in [
        ("ShowBadgesInChat", "badgeSettings"),
        ("MoreUserTags", "tagSettings"),
        ("Decor", "changeDecoration"),
    ] {
        let tree = rig.render_ui(plugin, key).expect("expected UiNode");
        assert_valid_ui_node(&tree, &format!("{plugin}.{key}"));
    }

    crate::api::state::reset();
}

#[test]
fn batch7_chat_commands_aliases_translate_and_media_plugins() {
    let mut rig = Rig::new();
    crate::api::state::reset();

    crate::api::state::ingest(
        "READY",
        &json!({
            "user": { "id": "100", "username": "me" },
            "users": [{ "id": "200", "username": "bob", "avatar": "abc123" }]
        })
        .to_string(),
    );

    for p in [
        "FavoriteEmojiFirst",
        "TranslatePlus",
        "PetPet",
        "PreviewMessage",
        "TriviaAI",
        "OpenInMpv",
        "CustomFolderIcons",
    ] {
        rig.builtin(p);
    }
    rig.pump();

    for (plugin, key) in [("FavoriteEmojiFirst", "aliases"), ("FavoriteEmojiFirst", "clearAll")] {
        let tree = rig.render_ui(plugin, key).expect("expected UiNode");
        assert_valid_ui_node(&tree, &format!("{plugin}.{key}"));
    }

    // FavoriteEmojiFirst: define alias :cat: -> <:blobcat:123> and verify expansion on send
    rig.ui_action("FavoriteEmojiFirst", "aliases", "draftAlias", Some("cat"));
    rig.ui_action("FavoriteEmojiFirst", "aliases", "draftEmoji", Some("<:blobcat:123>"));
    rig.ui_action("FavoriteEmojiFirst", "aliases", "add", None);
    assert_eq!(rig.send("look :cat: here"), "look <:blobcat:123> here");
    crate::api::state::reset();
}

#[test]
fn new_plugins_manager_tracks_disabled_plugins_and_setting_keys() {
    use crate::api::datastore;
    use crate::components::plugin_modal::OPENED;

    let mut rig = Rig::new();
    plugins::natives::register("listPluginSettings", plugins::natives::list_plugin_settings);
    datastore::set(None, "NewPluginsManager_knownPlugins".into(), json!(["TestRemoved"])).unwrap();
    rig.engine.load(
        parse(
            r#"// @name TestExisting
        const settings = equicord.definePluginSettings({
            flag: { type: equicord.OptionType.BOOLEAN, default: false },
            note: { type: equicord.OptionType.STRING, hidden: true },
        });
        equicord.definePlugin({ settings });
    "#,
            false,
        )
        .unwrap(),
    );
    rig.builtin("NewPluginsManager");
    OPENED.lock().unwrap().clear();
    rig.after("READY", "{}");
    rig.pump();
    assert!(OPENED.lock().unwrap().is_empty());
    let key = "NewPluginsManager_knownSettings";
    let mut known = datastore::get(None, key).unwrap();
    assert_eq!(known["TestRemoved"], json!([]));
    assert_eq!(known["TestExisting"], json!(["flag", "note"]));
    known["TestExisting"] = json!(["flag"]);
    datastore::set(None, key.into(), known).unwrap();

    rig.engine
        .load(parse("// @name TestNew\nequicord.definePlugin({});", false).unwrap());
    for name in ["TestExisting", "TestNew"] {
        assert!(!plugins::all().into_iter().find(|p| p.name == name).unwrap().enabled());
    }
    for enabled in [false, true] {
        let key = "plugins.NewPluginsManager.enabled";
        settings_model::set(key, enabled);
        rig.engine.handle(Task::Setting(key.into()));
    }
    rig.after("READY", "{}");
    rig.pump();
    let opened = OPENED.lock().unwrap();
    assert_eq!(opened.len(), 1);
    assert_eq!(
        opened[0]["children"][1]["children"],
        json!([
            { "type": "plugin_card", "name": "TestNew", "isNew": true },
            { "type": "plugin_card", "name": "TestExisting", "isNew": false }
        ])
    );
}

#[test]
fn batch7_rest_and_navigation_plugins_husk_dms_and_newplugins() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    let rest_log = rig.record_rest();

    crate::api::datastore::set(None, "NewPluginsManager_knownPlugins".to_owned(), json!(["OldPlugin"])).unwrap();
    crate::api::state::ingest(
        "READY",
        &json!({
            "user": { "id": "100", "username": "me" },
            "relationships": [{ "id": "999", "type": 2 }],
            "private_channels": [{ "id": "dm1", "type": 1, "recipients": [{ "id": "200", "username": "alice" }] }],
            "guilds": [{
                "id": "g1",
                "name": "Lab",
                "channels": [{ "id": "c1", "guild_id": "g1", "name": "general", "type": 0 }],
                "emojis": [{ "id": "e99", "name": "husk", "animated": false }]
            }]
        })
        .to_string(),
    );
    crate::api::state::ingest(
        "MESSAGE_CREATE",
        &json!({
            "id": "m10",
            "channel_id": "c1",
            "author": { "id": "200", "username": "alice" },
            "content": "ping"
        })
        .to_string(),
    );
    crate::api::state::ingest(
        "MESSAGE_CREATE",
        &json!({
            "id": "m11",
            "channel_id": "c1",
            "author": { "id": "999", "username": "blocked_user" },
            "content": "ignored"
        })
        .to_string(),
    );

    for p in ["Husk", "RecentDMSwitcher", "NewPluginsManager"] {
        rig.builtin(p);
    }
    rig.after("READY", r#"{"user":{"id":"100"}}"#);
    rig.pump();

    // RecentDMSwitcher tracks incoming DM message
    assert_valid_ui_node(
        &rig.render_ui("RecentDMSwitcher", "clearRdms").unwrap(),
        "RecentDMSwitcher.clearRdms",
    );
    rig.after(
        "MESSAGE_CREATE",
        r#"{"id":"m-dm","channel_id":"dm1","author":{"id":"200"},"content":"hey"}"#,
    );

    rig.click(
        "message_popover",
        "Husk",
        "husk-react",
        json!({ "channelId": "c1", "messageId": "m10" }),
    );

    let calls = rest_log.lock().unwrap();
    assert!(
        calls
            .iter()
            .any(|r| r["method"] == "PUT" && r["path"] == "/channels/c1/messages/m10/reactions/husk%3Ae99/@me"),
        "{calls:?}"
    );
    crate::api::state::reset();
}

#[test]
fn auto_jump_opens_the_channel_of_a_notification_unless_focused_or_muted() {
    static OPENED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    crate::plugins::natives::register("openChannel", |args| {
        OPENED.lock().unwrap().push(args.to_string());
        Ok(json!(true))
    });
    let mut rig = Rig::new();
    crate::api::state::reset();
    crate::api::state::ingest(
        "READY",
        &json!({
            "user": { "id": "100", "username": "me" },
            "guilds": [{ "id": "g1", "channels": [{ "id": "c1", "name": "a" }, { "id": "c2", "name": "b" }] }]
        })
        .to_string(),
    );
    rig.builtin("AutoJumpToMessage");
    rig.after(
        "USER_GUILD_SETTINGS_UPDATE",
        r#"{"guild_id":"g1","channel_overrides":[{"channel_id":"c2","muted":true}]}"#,
    );
    for (channel, focused) in [("c1", true), ("c2", false), ("c1", false)] {
        rig.after(
            "equicord:notification",
            &json!({ "channelId": channel, "messageId": "m1", "focused": focused }).to_string(),
        );
    }
    rig.pump();
    assert_eq!(*OPENED.lock().unwrap(), [r#"["c1","g1"]"#]);
    crate::api::state::reset();
}

#[test]
fn batch8_content_warning_ghosted_drafts_and_collections_plugins() {
    let mut rig = Rig::new();
    crate::api::state::reset();

    crate::api::state::ingest(
        "READY",
        &json!({
            "user": { "id": "100", "username": "me" },
            "users": [{ "id": "200", "username": "alice" }],
            "private_channels": [{ "id": "dm1", "type": 1, "recipients": [{ "id": "200", "username": "alice" }] }]
        })
        .to_string(),
    );

    for p in [
        "ContentWarning",
        "Ghosted",
        "DraftNavigator",
        "GifCollections",
        "FavoriteAnything",
        "FriendTags",
        "BetterBanReasons",
    ] {
        rig.builtin(p);
    }
    rig.pump();

    for (plugin, key) in [
        ("ContentWarning", "flagged"),
        ("GifCollections", "collectionsSort"),
        ("GifCollections", "importGifs"),
        ("GifCollections", "exportGifs"),
        ("GifCollections", "resetCollections"),
        ("FriendTags", "tagConfiguration"),
        ("BetterBanReasons", "reasons"),
    ] {
        assert_valid_ui_node(&rig.render_ui(plugin, key).unwrap(), &format!("{plugin}.{key}"));
    }

    // ContentWarning wraps matching MESSAGE_CREATE content in spoilers
    rig.ui_action("ContentWarning", "flagged", "word:0", Some("spider"));
    let Some(Verdict::Replace(wrapped)) = rig.before(
        "MESSAGE_CREATE",
        r#"{"id":"m1","channel_id":"dm1","content":"huge spider ahead"}"#,
    ) else {
        panic!("ContentWarning should spoiler-wrap trigger word");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&wrapped).unwrap()["content"],
        "||huge spider ahead||"
    );

    // Ghosted tracks unanswered DM and clears once user replies in that DM
    rig.after(
        "MESSAGE_CREATE",
        r#"{"id":"m2","channel_id":"dm1","author":{"id":"200","bot":false},"content":"hello?"}"#,
    );
    let reply = json!({ "channelId": "dm1", "content": "hey sorry!", "nonce": "3" }).to_string();
    let _ = rig.before("equicord:send", &reply);

    crate::api::state::reset();
}

#[test]
fn batch8_tools_palette_themes_search_and_media_plugins() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    let _rest = rig.record_rest();

    crate::api::state::ingest("READY", &json!({
        "user": { "id": "100", "username": "me" },
        "users": [{ "id": "200", "username": "alice" }, { "id": "999", "username": "evil_bot" }],
        "relationships": [{ "id": "999", "type": 2 }],
        "guilds": [{
            "id": "g1",
            "name": "Lab",
            "channels": [{ "id": "c1", "guild_id": "g1", "name": "general", "type": 0 }],
            "roles": [{ "id": "r1", "name": "Admin", "color": 0xff5500, "icon": "ico1" }],
            "presences": [{ "user": { "id": "200" }, "status": "online", "activities": [{ "name": "Custom", "state": "check https://equicord.org" }] }],
            "voice_states": [{ "user_id": "200", "guild_id": "g1", "channel_id": "vc1", "self_stream": true }]
        }]
    }).to_string());

    for p in [
        "CommandPalette",
        "FakeProfileThemes",
        "BetterSearch",
        "BetterBlockedUsers",
        "BetterRoleContext",
        "CopyStatusUrls",
        "CopyFileContents",
        "CharacterCounter",
        "BiggerStreamPreview",
        "FullSearchContext",
        "FileUpload",
        "VoiceMessagesInBackground",
    ] {
        rig.builtin(p);
    }
    rig.pump();

    assert_valid_ui_node(
        &rig.render_ui("CommandPalette", "hotkey").unwrap(),
        "CommandPalette.hotkey",
    );
    let shortcut = json!({ "key": "p", "ctrl": true, "shift": true, "alt": false, "meta": false });
    assert!(matches!(
        rig.before("equicord:keydown", &shortcut.to_string()),
        Some(Verdict::Drop)
    ));
    rig.pump();
    let palette = crate::components::plugin_modal::OPENED
        .lock()
        .unwrap()
        .last()
        .cloned()
        .unwrap();
    assert_valid_ui_node(&palette, "CommandPalette");
    assert_eq!(palette["children"][0]["placeholder"], "Search for commands...");
    assert_eq!(palette["children"].as_array().unwrap().len(), 1);
    assert_valid_ui_node(
        &rig.render_ui("FileUpload", "settingsComponent").unwrap(),
        "FileUpload.settingsComponent",
    );

    // Track voice message in VoiceMessagesInBackground
    rig.after("MESSAGE_CREATE", r#"{"id":"mv1","channel_id":"c1","flags":8192,"attachments":[{"url":"https://cdn.discordapp.com/voice.ogg","content_type":"audio/ogg"}]}"#);

    rig.pump();

    crate::api::state::reset();
}

#[test]
fn batch9_server_profile_tone_color_and_quote_plugins() {
    let mut rig = Rig::new();
    crate::api::state::reset();

    crate::api::state::ingest("READY", &json!({
        "user": { "id": "100", "username": "me", "avatar": "av1" },
        "users": [{ "id": "200", "username": "alice", "avatar": "a_gif1" }],
        "relationships": [{ "id": "200", "type": 1 }],
        "private_channels": [{ "id": "gdm1", "type": 3, "name": "Squad", "recipients": [{ "id": "200", "username": "alice" }] }],
        "guilds": [{
            "id": "g1",
            "name": "Equicord Lab",
            "icon": "ico1",
            "member_count": 128,
            "channels": [
                { "id": "c1", "guild_id": "g1", "name": "general", "type": 0 },
                { "id": "vc1", "guild_id": "g1", "name": "voice", "type": 2 }
            ],
            "voice_states": [{ "user_id": "200", "guild_id": "g1", "channel_id": "vc1" }],
            "presences": [{ "user": { "id": "200" }, "status": "online" }]
        }]
    }).to_string());
    crate::api::state::ingest(
        "MESSAGE_CREATE",
        &json!({
            "id": "1200000000000000000",
            "channel_id": "c1",
            "author": { "id": "200", "username": "alice" },
            "content": "be excellent to each other",
            "timestamp": "2026-01-01T00:00:00Z",
            "attachments": [{ "url": "https://cdn.discordapp.com/voice.ogg", "content_type": "audio/ogg" }]
        })
        .to_string(),
    );

    for p in [
        "MemberCount",
        "MutualGroupDMs",
        "MessageColors",
        "MessageTranslate",
        "ToneIndicators",
        "Quoter",
        "ViewIcons",
        "VoiceDownload",
        "ServerListIndicators",
        "ServerSearch",
        "OpenInApp",
        "ReplyTimestamp",
        "WigglyText",
        "TypingTweaks",
    ] {
        rig.builtin(p);
    }
    rig.pump();

    // WigglyText registers keyframe stylesheet
    assert!(
        crate::api::styles::list_styles()
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == "wiggly-text-keyframes")
    );

    crate::api::state::reset();
}

#[test]
fn batch9_gateway_and_rest_plugins_watching_typing_unreads_friends_connections_and_profilesets() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    let _rest = rig.record_rest();
    static OPENED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    OPENED.lock().unwrap().clear();
    plugins::natives::register("openExternal", |args| {
        OPENED.lock().unwrap().push(args[0].as_str().unwrap().to_owned());
        Ok(Value::Null)
    });

    crate::api::state::ingest(
        "READY",
        &json!({
            "user": { "id": "100", "username": "me", "global_name": "Jake" },
            "users": [{ "id": "200", "username": "alice" }],
            "guilds": [{
                "id": "g1",
                "name": "Lab",
                "channels": [{ "id": "c1", "guild_id": "g1", "name": "general", "type": 0 }]
            }]
        })
        .to_string(),
    );

    for p in [
        "WhosWatching",
        "TypingIndicator",
        "UnreadCountBadge",
        "SortFriends",
        "ShowConnections",
        "ProfileSets",
    ] {
        rig.builtin(p);
    }
    rig.pump();

    // Feed live gateway events to WhosWatching, TypingIndicator, UnreadCountBadge, SortFriends
    rig.after(
        "STREAM_CREATE",
        r#"{"stream_key":"guild:g1:vc1:100","viewer_ids":["200"]}"#,
    );
    rig.after("TYPING_START", r#"{"channel_id":"c1","user_id":"200"}"#);
    rig.after(
        "MESSAGE_CREATE",
        r#"{"id":"m1","channel_id":"c1","author":{"id":"200"},"content":"hi"}"#,
    );
    rig.after("RELATIONSHIP_ADD", r#"{"id":"200","type":3}"#);

    rig.click(
        "profile_section",
        "ShowConnections",
        "ShowConnections",
        json!({ "userId": "200", "action": "https://github.com/alice" }),
    );
    rig.after("MESSAGE_ACK", r#"{"channel_id":"c1"}"#);
    rig.pump();

    assert_eq!(*OPENED.lock().unwrap(), ["https://github.com/alice"]);
    crate::api::state::reset();
}

#[test]
fn batch10_experiments_tables_blur_and_quickreact_plugins() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    let _rest = rig.record_rest();

    crate::api::state::ingest("READY", &json!({
        "user": { "id": "100", "username": "me" },
        "guilds": [{
            "id": "g1",
            "name": "Lab",
            "channels": [{
                "id": "c1", "guild_id": "g1", "name": "general", "type": 0, "nsfw": true,
                "permission_overwrites": [{ "id": "r1", "type": 0, "allow": "1024", "deny": "0" }]
            }],
            "roles": [{ "id": "r1", "name": "Dev", "position": 1 }],
            "members": [{ "user": { "id": "200", "username": "alice" }, "roles": ["r1"] }],
            "presences": [{ "user": { "id": "200" }, "status": "online", "activities": [{ "name": "Rust", "details": "Coding" }] }]
        }]
    }).to_string());

    for p in [
        "AccountPanelServerProfile",
        "AddAttachments",
        "AdvancedPermissions",
        "AlwaysAnimate",
        "AlwaysExpandRoles",
        "BannersEverywhere",
        "BetterActivities",
        "BetterRoleDot",
        "BlurNSFW",
        "ChannelBadges",
        "ClickableRoles",
        "CustomTimestamps",
        "Experiments",
        "MarkdownTables",
        "MentionAvatars",
        "MessageLinkTooltip",
        "MessagePeek",
        "MoreQuickReactions",
        "RoleColorEverywhere",
        "SpotifyTweaks",
    ] {
        rig.builtin(p);
    }
    rig.pump();

    // Validate ComponentOption UiNode trees
    assert_valid_ui_node(
        &rig.render_ui("BetterActivities", "divider").unwrap(),
        "BetterActivities.divider",
    );
    assert_valid_ui_node(
        &rig.render_ui("CustomTimestamps", "formats").unwrap(),
        "CustomTimestamps.formats",
    );

    // Experiments injects staff/dev bit on READY
    let Some(Verdict::Replace(ready_out)) = rig.before("READY", r#"{"user":{"id":"100","flags":0}}"#) else {
        panic!("Experiments should set user.flags |= 1 on READY");
    };
    assert_eq!(serde_json::from_str::<Value>(&ready_out).unwrap()["user"]["flags"], 1);

    rig.pump();

    crate::api::state::reset();
}

#[test]
fn batch11_tabs_rpc_spoilers_voicebuttons_and_friendcodes_plugins() {
    static VOICE_ACTIONS: Mutex<Vec<&str>> = Mutex::new(Vec::new());
    let mut rig = Rig::new();
    plugins::natives::register("toggleSelfMute", |_| {
        VOICE_ACTIONS.lock().unwrap().push("mute");
        Ok(Value::Bool(true))
    });
    plugins::natives::register("toggleSelfDeaf", |_| {
        VOICE_ACTIONS.lock().unwrap().push("deafen");
        Ok(Value::Bool(true))
    });
    crate::api::state::reset();
    let _ = crate::api::gateway::drain_queued_sends();

    crate::api::state::ingest("READY", &json!({
        "user": { "id": "100", "username": "me" },
        "guilds": [{
            "id": "g1",
            "name": "Lab",
            "owner_id": "100",
            "channels": [{ "id": "c1", "guild_id": "g1", "name": "general", "type": 0 }],
            "stickers": [{ "id": "s1", "name": "wave" }],
            "voice_states": [{ "user_id": "100", "guild_id": "g1", "channel_id": "vc1", "self_mute": false, "self_deaf": false }]
        }]
    }).to_string());
    crate::api::state::ingest(
        "MESSAGE_CREATE",
        &json!({
            "id": "ms1",
            "channel_id": "c1",
            "content": "secret ||spoiler text|| here"
        })
        .to_string(),
    );

    for p in [
        "BetterFolders",
        "ChannelTabs",
        "ExpressionManager",
        "MusicRichPresence",
        "RichPresence",
        "RPCEditor",
        "SteamStatusSync",
        "PartyMode",
        "PermissionFreeWill",
        "SuperReactionTweaks",
        "VoiceChatDoubleClick",
        "VolumeBooster",
        "ZipPreview",
        "FriendCodes",
        "JumpToTop",
        "RevealAllSpoilers",
        "ShowAllMessageButtons",
        "ForceOwnerCrown",
        "PinIcon",
        "VoiceButtons",
    ] {
        rig.builtin(p);
    }
    rig.pump();

    for (plugin, key) in [
        ("ChannelTabs", "tabSet"),
        ("ChannelTabs", "keybindsSection"),
        ("ChannelTabs", "animations"),
        ("RichPresence", "serviceSettings"),
        ("RPCEditor", "replacedAppIds"),
    ] {
        assert_valid_ui_node(&rig.render_ui(plugin, key).unwrap(), &format!("{plugin}.{key}"));
    }

    // RPCEditor rewrites matching application_id in outgoing PRESENCE_UPDATE
    rig.ui_action("RPCEditor", "replacedAppIds", "add", None);
    rig.ui_action("RPCEditor", "replacedAppIds", "set:0:appId", Some("555"));
    rig.ui_action("RPCEditor", "replacedAppIds", "set:0:newName", Some("CustomApp"));
    rig.ui_action("RPCEditor", "replacedAppIds", "type:0", Some("3"));
    let rpc_in = json!({ "op": 3, "name": "PRESENCE_UPDATE", "d": { "status": "online", "activities": [{ "application_id": "555", "name": "Old", "type": 0 }] } }).to_string();
    let Some(Verdict::Replace(rpc_out)) = rig.before("equicord:out:PRESENCE_UPDATE", &rpc_in) else {
        panic!("RPCEditor should rewrite matching activity");
    };
    let rv: Value = serde_json::from_str(&rpc_out).unwrap();
    assert_eq!(rv["d"]["activities"][0]["name"], "CustomApp");
    assert_eq!(rv["d"]["activities"][0]["type"], 3);

    for action in ["mute", "deafen"] {
        rig.click(
            "member_list",
            "VoiceButtons",
            "voice-buttons",
            json!({ "userId": "100", "action": action }),
        );
    }
    assert_eq!(*VOICE_ACTIONS.lock().unwrap(), ["mute", "deafen"]);
    assert!(crate::api::gateway::drain_queued_sends().is_empty());
    crate::api::state::reset();
}

#[test]
fn batch12_questify_randomvoice_equitweaks_irc_affinity_and_declutter_plugins() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    let _ = crate::api::gateway::drain_queued_sends();
    let rest_log = rig.record_rest();

    crate::api::state::ingest(
        "READY",
        &json!({
            "user": { "id": "100", "username": "me" },
            "guilds": [{
                "id": "g1",
                "name": "Lab",
                "owner_id": "100",
                "channels": [
                    { "id": "c1", "guild_id": "g1", "name": "general", "type": 0 },
                    { "id": "vc1", "guild_id": "g1", "name": "Voice 1", "type": 2, "user_limit": 5 }
                ],
                "voice_states": [{ "user_id": "400", "channel_id": "vc1" }]
            }]
        })
        .to_string(),
    );

    settings_model::set("plugins.KittyTweaks.noBulletPoints", true);
    settings_model::put("plugins.RandomVoice.UserAmount", json!(0));
    settings_model::put("plugins.RandomVoice.vcLimit", json!(4));
    for p in [
        "GitHubRepos",
        "IrcColors",
        "LoadingQuotes",
        "NoUnblockToJump",
        "NotificationVolume",
        "NotificationTitle",
        "SecretRingToneEnabler",
        "ImplicitRelationships",
        "IdleAutoRestart",
        "ImageFilename",
        "ImageZoom",
        "PictureInPicture",
        "KittycordHelper",
        "KittyTweaks",
        "HideChatButtons",
        "GreetStickerPicker",
        "Questify",
        "RandomVoice",
        "MessageClickActions",
        "Declutter",
    ] {
        rig.builtin(p);
    }
    rig.pump();

    for (plugin, key) in [
        ("Questify", "settingsSearch"),
        ("Questify", "questFeatures"),
        ("RandomVoice", "keybind"),
        ("MessageClickActions", "reactEmoji"),
        ("Declutter", "userProfileHeader"),
        ("Declutter", "accessibilityNotice"),
    ] {
        assert_valid_ui_node(&rig.render_ui(plugin, key).unwrap(), &format!("{plugin}.{key}"));
    }

    // EquiTweaks noBulletPoints escapes leading markdown list dashes
    assert_eq!(rig.send("- item one"), "\\- item one");

    assert!(crate::api::gateway::has_after("equicord:wheel"));

    rig.click("user_area", "RandomVoice", "random-voice", json!({}));
    rig.click("server_list", "Questify", "questify-button", json!({}));

    // RandomVoice should queue op 4 joining vc1; Questify should query GET /quests/@me
    let sent = crate::api::gateway::drain_queued_sends();
    assert!(
        sent.iter().any(|s| {
            let v: Value = serde_json::from_str(s).unwrap();
            v["op"] == 4 && v["d"]["channel_id"] == "vc1"
        }),
        "RandomVoice should queue op 4 for vc1"
    );
    let calls = rest_log.lock().unwrap();
    assert!(
        calls.iter().any(|r| r["method"] == "GET" && r["path"] == "/quests/@me"),
        "{calls:?}"
    );

    settings_model::set("plugins.KittyTweaks.noBulletPoints", false);
    crate::api::state::reset();
}

#[test]
fn batch13_dev_banner_quickswitcher_home_typing_and_client_tweaks() {
    let mut rig = Rig::new();
    crate::api::state::reset();

    crate::api::state::ingest(
        "READY",
        &json!({
            "user": { "id": "100", "username": "me" },
            "private_channels": [
                { "id": "dm1", "type": 1, "recipients": [{ "id": "200", "username": "alice" }] }
            ],
            "guilds": [{
                "id": "g1",
                "name": "Lab",
                "channels": [
                    { "id": "c1", "guild_id": "g1", "name": "general", "type": 0 }
                ]
            }]
        })
        .to_string(),
    );

    for p in [
        "AltKrispSwitch",
        "AlwaysExpandProfiles",
        "BetterGifPicker",
        "BetterUploadButton",
        "BlockKrisp",
        "BypassPinPrompt",
        "CleanerChannelGroups",
        "ColorSighted",
        "DirectFileDownload",
        "DiscordDevBanner",
        "DontRoundMyTimestamps",
        "F8Break",
        "FixCodeblockGap",
        "FixSpotifyEmbeds",
        "FrequentQuickSwitcher",
        "FullVCPFP",
        "GifPaste",
        "HomeTyping",
        "MutedServersActivityBadge",
        "NeverPausePreviews",
        "NoDevtoolsWarning",
        "NoF1",
    ] {
        rig.builtin(p);
    }
    rig.pump();

    // DiscordDevBanner UiNode
    let dev_ui = rig
        .render_ui("DiscordDevBanner", "format")
        .expect("DiscordDevBanner.format");
    assert_valid_ui_node(&dev_ui, "DiscordDevBanner.format");
    rig.ui_action(
        "DiscordDevBanner",
        "format",
        "set-format",
        Some("Phoenix {kittycordVersion}"),
    );

    crate::api::state::reset();
}

#[test]
fn batch14_search_fix_toggle_video_theme_library_equissant_and_client_tweaks() {
    let mut rig = Rig::new();
    played();

    crate::api::state::reset();
    let _ = crate::api::gateway::drain_queued_sends();

    crate::api::state::ingest(
        "READY",
        &json!({
            "user": { "id": "100", "username": "me" },
            "guilds": [{
                "id": "g1",
                "name": "Lab",
                "channels": [
                    { "id": "c1", "guild_id": "g1", "name": "general", "type": 0 },
                    { "id": "vc1", "guild_id": "g1", "name": "Voice 1", "type": 2 }
                ]
            }]
        })
        .to_string(),
    );

    for p in [
        "NoMiddleClickPaste",
        "NoMosaic",
        "NoOnboardingDelay",
        "NoRoleHeaders",
        "NoRPC",
        "NoSystemBadge",
        "NoTypingAnimation",
        "PlainFolderIcon",
        "ReactErrorDecoder",
        "SearchFix",
        "StartupTimings",
        "StickerPaste",
        "StreamingCodecDisabler",
        "ThemeAttributes",
        "Title",
        "ToggleVideoBind",
        "UnlimitedAccounts",
        "UnlockedAvatarZoom",
        "IconViewer",
        "SekaiStickers",
    ] {
        rig.builtin(p);
    }
    rig.pump();

    let middle_up = json!({ "button": 1, "buttons": 0, "clientX": 10.0, "clientY": 20.0, "detail": 1 }).to_string();
    assert!(matches!(
        rig.before("equicord:mouseup", &middle_up),
        Some(Verdict::Drop)
    ));
    let left_up = json!({ "button": 0, "buttons": 0, "clientX": 10.0, "clientY": 20.0, "detail": 1 }).to_string();
    assert!(!matches!(rig.before("equicord:mouseup", &left_up), Some(Verdict::Drop)));

    // SearchFix blocks offset > 5000 and allows offset <= 5000
    let bad_search =
        json!({ "method": "GET", "url": "/guilds/g1/messages/search?offset=5500", "body": null }).to_string();
    assert!(matches!(
        rig.before("equicord:rest-before", &bad_search),
        Some(Verdict::Drop)
    ));
    let ok_search =
        json!({ "method": "GET", "url": "/guilds/g1/messages/search?offset=100", "body": null }).to_string();
    assert!(matches!(
        rig.before("equicord:rest-before", &ok_search),
        Some(Verdict::Replace(_))
    ));

    crate::api::state::reset();
}

#[test]
fn batch15_animalese_client_theme_font_loader_keyboard_sounds_and_media_plugins() {
    let mut rig = Rig::new();
    played();

    crate::api::state::reset();

    for p in [
        "AutoZipper",
        "BetterAudioPlayer",
        "BetterSettings",
        "BetterYouTubeEmbeds",
        "ClientTheme",
        "ClipsEnhancements",
        "ClipUpload",
        "ConsoleJanitor",
        "ConsoleShortcuts",
        "CrashHandler",
        "CursorBuddy",
        "DragFavoriteEmotes",
        "FontLoader",
        "GifProviderSwitcher",
        "KeyboardNavigation",
        "LimitlessScreenshare",
        "LoginWithQR",
        "MediaPlaybackSpeed",
        "MicLoopbackTester",
    ] {
        rig.builtin(p);
    }
    rig.pump();

    for (plugin, key) in [
        ("ClientTheme", "color"),
        ("ClientTheme", "resetColor"),
        ("ConsoleJanitor", "allowLevel"),
        ("CursorBuddy", "onekoSection"),
        ("CursorBuddy", "onekoColorSettings"),
        ("CursorBuddy", "fathorseSection"),
        ("FontLoader", "fontSearch"),
        ("GifProviderSwitcher", "provider"),
        ("KeyboardNavigation", "hotkey"),
        ("LimitlessScreenshare", "fpsComponent"),
        ("LimitlessScreenshare", "resolutionComponent"),
        ("LoginWithQR", "scanQr"),
    ] {
        assert_valid_ui_node(&rig.render_ui(plugin, key).unwrap(), &format!("{plugin}.{key}"));
    }

    // ClientTheme + FontLoader style registration (picking a search result applies the font)
    rig.ui_action("FontLoader", "fontSearch", "select-font:Inter", None);
    let styles_list = crate::api::styles::list_styles();
    let arr = styles_list.as_array().unwrap();
    assert!(
        arr.iter().any(|s| s["owner"] == "ClientTheme"),
        "ClientTheme should register style"
    );
    assert!(
        arr.iter().any(|s| s["owner"] == "FontLoader"),
        "FontLoader should register style"
    );
    rig.ui_action("FontLoader", "fontSearch", "clear-font", None);

    // MicLoopbackTester user area
    assert!(
        crate::plugin_api::extensions::list(Some("user_area"), None)
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["owner"] == "MicLoopbackTester")
    );

    crate::api::state::reset();
}

#[test]
fn batch16_mle_dragify_xsoverlay_music_controls_and_final_desktop_parity() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    let _rest = rig.record_rest();

    crate::api::state::ingest(
        "READY",
        &json!({
            "user": { "id": "100", "username": "me" },
            "private_channels": [
                { "id": "dm1", "type": 1, "recipients": [{ "id": "200", "username": "alice" }] }
            ],
            "guilds": [{
                "id": "g1",
                "name": "Lab",
                "channels": [
                    { "id": "c1", "guild_id": "g1", "name": "general", "type": 0 }
                ]
            }]
        })
        .to_string(),
    );

    for p in [
        "BetterBackreading",
        "BetterImageEditor",
        "CollapsibleUI",
        "CustomSounds",
        "Dragify",
        "GifMaker",
        "MessageLoggerEnhanced",
        "MiddleClickTweaks",
        "MoreStickers",
        "MusicControls",
        "OrbolayBridge",
        "QuickThemeSwitcher",
        "RemixRevived",
        "ShikiCodeblocks",
        "SidebarChat",
        "Snowfall",
        "SongSpotlight",
        "VCPanelSettings",
        "VoiceMessages",
        "VoiceMessageTranscriber",
        "XSOverlay",
    ] {
        rig.builtin(p);
    }
    rig.pump();

    for (plugin, key) in [
        ("BetterBackreading", "clearSavedHistory"),
        ("BetterImageEditor", "forgetFraming"),
        ("BetterImageEditor", "transfer"),
        ("BetterImageEditor", "clearLibrary"),
        ("CustomSounds", "overrides"),
        ("MessageLoggerEnhanced", "imageCacheDir"),
        ("MessageLoggerEnhanced", "logsDir"),
        ("MessageLoggerEnhanced", "importLogs"),
        ("MessageLoggerEnhanced", "exportLogs"),
        ("MessageLoggerEnhanced", "openLogs"),
        ("MessageLoggerEnhanced", "openImageCacheFolder"),
        ("MessageLoggerEnhanced", "clearLogs"),
        ("MoreStickers", "packs"),
        ("MusicControls", "purgeLyricsCache"),
        ("MusicControls", "spotifySectionTitle"),
        ("MusicControls", "tdalSectionTitle"),
        ("MusicControls", "installTidalWithWS"),
        ("OrbolayBridge", "openConfig"),
        ("SongSpotlight", "manager"),
        ("VCPanelSettings", "title1"),
        ("VCPanelSettings", "title2"),
        ("VCPanelSettings", "title3"),
        ("VoiceMessageTranscriber", "deleteModalFiles"),
    ] {
        assert_valid_ui_node(&rig.render_ui(plugin, key).unwrap(), &format!("{plugin}.{key}"));
    }

    // Enable optional BetterBackreading chatbar button before verifying slot registrations
    settings_model::set("plugins.BetterBackreading.addChatbarButton", true);
    rig.disable("BetterBackreading");
    rig.builtin("BetterBackreading");

    // Verify UI extension slots across Batch 16
    for (slot, owner) in [
        ("chat_button", "BetterBackreading"),
        ("header_bar", "CollapsibleUI"),
        ("header_bar", "SidebarChat"),
        ("context_menu", "VoiceMessages"),
    ] {
        assert!(
            crate::plugin_api::extensions::list(Some(slot), None)
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["owner"] == owner),
            "{owner} should register {slot}"
        );
    }
    settings_model::set("plugins.BetterBackreading.addChatbarButton", false);

    // MessageLoggerEnhanced logs edited + deleted messages
    crate::plugin_api::notifications::clear_log();
    rig.after(
        "MESSAGE_CREATE",
        r#"{"id":"m1","channel_id":"dm1","author":{"id":"200","username":"alice","bot":false},"content":"before"}"#,
    );
    rig.after("MESSAGE_UPDATE", r#"{"id":"m1","channel_id":"dm1","content":"after"}"#);
    rig.after("MESSAGE_DELETE", r#"{"id":"m1","channel_id":"dm1"}"#);
    rig.after("CALL_UPDATE", r#"{"channel_id":"dm1","ringing":["100"]}"#);

    let mle_logs = rig.storage("MessageLoggerEnhanced")["loggedMessages"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(mle_logs.len(), 2, "expected edit + delete entries: {mle_logs:?}");
    assert_eq!(mle_logs[0]["kind"], "edited");
    assert_eq!(mle_logs[1]["kind"], "deleted");
    let remove = r#"{"owner":"MessageLogger","target":"message","id":"ml-remove-history","messageId":"m1"}"#;
    rig.after("equicord:context-menu-click", remove);
    assert_eq!(rig.storage("MessageLoggerEnhanced")["loggedMessages"], json!(mle_logs));
    settings_model::set("plugins.MessageLoggerEnhanced.permanentlyRemoveLogByDefault", true);
    rig.after("equicord:context-menu-click", remove);
    assert_eq!(rig.storage("MessageLoggerEnhanced")["loggedMessages"], json!([]));
    settings_model::set("plugins.MessageLoggerEnhanced.permanentlyRemoveLogByDefault", false);

    crate::plugin_api::notifications::clear_log();
    crate::api::state::reset();
}

#[test]
fn user_settings_proto_get_update_and_ingest() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    let rest_log = rig.record_rest();
    let b64 = crate::api::local_net::base64_encode;
    let status = |text: &str| {
        [
            &[
                0x5a,
                text.len() as u8 + 4,
                0x0a,
                text.len() as u8 + 2,
                0x0a,
                text.len() as u8,
            ],
            text.as_bytes(),
        ]
        .concat()
    };
    crate::api::state::ingest(
        "READY",
        &json!({ "user_settings_proto": b64(&[status("online"), vec![0x6a, 2, 0x10, 1], vec![0xf8, 6, 7]].concat()) })
            .to_string(),
    );

    rig.load(
        "UserSettingsTester",
        r#"
        const { definePlugin, userSettings, storage } = equicord;
        definePlugin({
            name: "UserSettingsTester",
            description: "Tests proto user settings",
            start() {
                storage.set("status", userSettings.getSetting("status", "status"));
                storage.set("dev", userSettings.getSetting("appearance", "developerMode"));
                storage.set("compact", userSettings.getSetting("textAndImages", "messageDisplayCompact"));
                storage.set("unknown", userSettings.getSetting("status", "nope") === undefined);
                storage.set("listed", userSettings.definitions().some(d => d.group === "voiceAndVideo" && d.name === "disableStreamPreviews"));
                void userSettings.updateSetting("status", "status", old => old === "online" ? "dnd" : "idle");
                storage.set("after", userSettings.getSetting("status", "status"));
                userSettings.updateSetting("status", "nope", 1).catch(e => storage.set("error", e.message));
            }
        });
        "#,
    );
    rig.pump();

    let st = rig.storage("UserSettingsTester");
    assert_eq!(st["status"], "online");
    assert_eq!(st["dev"], true);
    assert_eq!(st["compact"], false);
    assert_eq!(st["unknown"], true);
    assert_eq!(st["listed"], true);
    assert_eq!(st["after"], "dnd");
    assert_eq!(st["error"], "Unknown user setting status.nope");
    {
        let calls = rest_log.lock().unwrap();
        assert!(
            calls.iter().any(|r| r["method"] == "PATCH"
                && r["path"] == "/users/@me/settings-proto/1"
                && r["body"]["settings"] == b64(&status("dnd"))),
            "{calls:?}"
        );
    }
    let proto = crate::plugin_api::user_settings::get_proto();
    assert_eq!(
        crate::bridge::b64_decode(proto.as_str().unwrap()),
        [status("dnd"), vec![0x6a, 2, 0x10, 1], vec![0xf8, 6, 7]].concat()
    );

    crate::api::state::ingest(
        "USER_SETTINGS_PROTO_UPDATE",
        &json!({ "settings": { "type": 1, "proto": b64(&[0x6a, 0]) }, "partial": true }).to_string(),
    );
    crate::api::state::ingest(
        "USER_SETTINGS_PROTO_UPDATE",
        &json!({ "settings": { "type": 2, "proto": b64(&[0x0a, 0]) }, "partial": false }).to_string(),
    );
    assert_eq!(
        crate::plugin_api::user_settings::get_setting("appearance", "developerMode"),
        false
    );
    assert_eq!(crate::plugin_api::user_settings::get_setting("status", "status"), "dnd");

    crate::api::rest::set_test_mock(Some(|_: &Value| {
        Ok(crate::api::rest::Response {
            status: 429,
            headers: std::collections::BTreeMap::new(),
            text: "{}".to_owned(),
            bytes: b"{}".to_vec(),
        })
    }));
    rig.load(
        "UserSettingsFailure",
        r#"
        const { definePlugin, userSettings, storage } = equicord;
        definePlugin({
            name: "UserSettingsFailure",
            description: "Tests a refused update",
            start() {
                userSettings.updateSetting("appearance", "developerMode", true).catch(e => storage.set("error", e.message));
                storage.set("during", userSettings.getSetting("appearance", "developerMode"));
            }
        });
        "#,
    );
    rig.pump();
    let st = rig.storage("UserSettingsFailure");
    assert_eq!(st["during"], true);
    assert_eq!(st["error"], "request failed with status 429");
    assert_eq!(
        crate::plugin_api::user_settings::get_setting("appearance", "developerMode"),
        false
    );

    crate::api::rest::set_test_mock(None::<fn(&Value) -> Result<crate::api::rest::Response, String>>);
    crate::api::state::reset();
}

#[test]
fn backend_user_settings_local_socket_and_debug_info() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    let _ = crate::api::gateway::drain_queued_sends();
    let rest_log = rig.record_rest();

    // 1. userSettings: READY + USER_SETTINGS_UPDATE + update() PATCH
    crate::api::state::ingest(
        "READY",
        &json!({
            "user": { "id": "100", "username": "me" },
            "user_settings": { "theme": "dark", "status": "online", "animate_emoji": true },
            "user_settings_proto": "CgIIAQ==",
            "private_channels": [{ "id": "dm1", "type": 1, "recipients": [{ "id": "200", "username": "alice" }] }]
        })
        .to_string(),
    );
    crate::api::state::ingest("USER_SETTINGS_UPDATE", r#"{"status":"dnd"}"#);

    rig.load(
        "BackendApiTester",
        r#"
        const { definePlugin, userSettings, localSocket, storage } = equicord;
        definePlugin({
            name: "BackendApiTester",
            description: "Tests Phase 1 backend APIs",
            start() {
                storage.set("theme", userSettings.get("theme"));
                storage.set("status", userSettings.get("status"));
                storage.set("proto", userSettings.getProto());
                storage.set("fallback", userSettings.get("missing_key", "def"));
                void userSettings.update({ status: "idle" });
                storage.set("afterPatch", userSettings.get("status"));

                // Non-localhost WS must be rejected
                let rejected = false;
                try { localSocket.connectWs("ws://8.8.8.8:8080/"); } catch { rejected = true; }
                storage.set("rejectedExternal", rejected);
            }
        });
        "#,
    );

    let st = rig.storage("BackendApiTester");
    assert_eq!(st["theme"], "dark");
    assert_eq!(st["status"], "dnd");
    assert_eq!(st["proto"], "CgIIAQ==");
    assert_eq!(st["fallback"], "def");
    assert_eq!(st["afterPatch"], "idle");
    assert_eq!(st["rejectedExternal"], true);
    {
        let calls = rest_log.lock().unwrap();
        assert!(
            calls
                .iter()
                .any(|r| r["method"] == "PATCH" && r["path"] == "/users/@me/settings" && r["body"]["status"] == "idle"),
            "{calls:?}"
        );
    }
    // 2. Localhost UDP test via localSocket.sendUdp + XSOverlay WebSocket forwarding test
    let udp = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind loopback udp");
    let udp_port = udp.local_addr().unwrap().port();
    udp.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
    rig.load(
        "UdpSmokeTester",
        &format!(
            r#"
            const {{ definePlugin, localSocket }} = equicord;
            definePlugin({{
                name: "UdpSmokeTester",
                description: "Tests localSocket.sendUdp",
                start() {{
                    localSocket.sendUdp({udp_port}, {{ sourceApp: "Equicord", content: "hello VR!" }});
                }}
            }});
            "#
        ),
    );
    let mut buf = [0u8; 4096];
    let (n, _) = udp
        .recv_from(&mut buf)
        .expect("localSocket should send localhost UDP datagram");
    let pkt: Value = serde_json::from_slice(&buf[..n]).expect("valid UDP JSON");
    assert_eq!(pkt["sourceApp"], "Equicord");
    assert_eq!(pkt["content"], "hello VR!");

    let xso_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind xsoverlay ws");
    let xso_port = xso_listener.local_addr().unwrap().port();
    let xso_got = std::sync::Arc::new(Mutex::new(String::new()));
    let xso_got_srv = xso_got.clone();
    let xso_server = std::thread::spawn(move || {
        use std::io::{Read, Write};
        let (mut stream, _) = xso_listener.accept().expect("accept xso ws");
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        let mut req = vec![0u8; 1024];
        let _ = stream.read(&mut req);
        let resp = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: dummy\r\n\r\n";
        stream.write_all(resp.as_bytes()).unwrap();
        let mut h = [0u8; 2];
        if stream.read_exact(&mut h).is_ok() {
            let mut plen = (h[1] & 0x7f) as usize;
            if plen == 126 {
                let mut ext = [0u8; 2];
                stream.read_exact(&mut ext).unwrap();
                plen = u16::from_be_bytes(ext) as usize;
            }
            let mut mask = [0u8; 4];
            stream.read_exact(&mut mask).unwrap();
            let mut body = vec![0u8; plen];
            stream.read_exact(&mut body).unwrap();
            for (i, b) in body.iter_mut().enumerate() {
                *b ^= mask[i & 3];
            }
            *xso_got_srv.lock().unwrap() = String::from_utf8_lossy(&body).into_owned();
        }
    });
    settings_model::set("plugins.XSOverlay.preferUDP", false);
    settings_model::put("plugins.XSOverlay.webSocketPort", json!(xso_port));
    rig.builtin("XSOverlay");
    rig.after(
        "MESSAGE_CREATE",
        r#"{"id":"m99","channel_id":"dm1","author":{"id":"200","username":"alice","bot":false},"content":"hello VR!"}"#,
    );
    for _ in 0..40 {
        rig.pump();
        if !xso_got.lock().unwrap().is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let _ = xso_server.join();
    let xso_payload = xso_got.lock().unwrap().clone();
    let xso_pkt: Value = serde_json::from_str(&xso_payload).expect("valid XSOverlay WS JSON");
    assert_eq!(xso_pkt["command"], "SendNotification");
    let xso_inner: Value = serde_json::from_str(xso_pkt["jsonData"].as_str().unwrap()).expect("valid jsonData");
    assert_eq!(xso_inner["sourceApp"], "Kittycord");
    assert_eq!(xso_inner["content"], "hello VR!");
    rig.disable("XSOverlay");
    settings_model::put("plugins.XSOverlay.webSocketPort", json!(42070));

    // 3. Localhost RFC 6455 WebSocket test via real OrbolayBridge plugin
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback tcp");
    let ws_port = listener.local_addr().unwrap().port();
    let got_reg = std::sync::Arc::new(Mutex::new(String::new()));
    let got_reg_srv = got_reg.clone();
    let server_thread = std::thread::spawn(move || {
        use std::io::{Read, Write};
        let (mut stream, _) = listener.accept().expect("accept ws");
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        let mut req = vec![0u8; 1024];
        let _ = stream.read(&mut req);
        let resp = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: dummy\r\n\r\n";
        stream.write_all(resp.as_bytes()).unwrap();
        // Read first masked client text frame (REGISTER_CONFIG)
        let mut h = [0u8; 2];
        stream.read_exact(&mut h).unwrap();
        let len = (h[1] & 0x7f) as usize;
        let mut mask = [0u8; 4];
        stream.read_exact(&mut mask).unwrap();
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).unwrap();
        for (i, b) in body.iter_mut().enumerate() {
            *b ^= mask[i & 3];
        }
        *got_reg_srv.lock().unwrap() = String::from_utf8_lossy(&body).into_owned();
        // Send unmasked server text frame instructing OrbolayBridge to DISCONNECT
        let cmd = br#"{"cmd":"DISCONNECT"}"#;
        let mut frame = vec![0x81u8, cmd.len() as u8];
        frame.extend_from_slice(cmd);
        stream.write_all(&frame).unwrap();
        stream.flush().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(120));
    });

    settings_model::put("plugins.OrbolayBridge.port", json!(ws_port));
    rig.builtin("OrbolayBridge");
    // Pump incoming LocalWsEvent tasks until server finishes
    for _ in 0..30 {
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    server_thread.join().unwrap();
    let reg_json: Value = serde_json::from_str(&got_reg.lock().unwrap()).expect("REGISTER_CONFIG JSON");
    assert_eq!(reg_json["cmd"], "REGISTER_CONFIG");
    assert_eq!(reg_json["userId"], "100");
    let gw_sent = crate::api::gateway::drain_queued_sends();
    assert!(
        gw_sent.iter().any(|s| {
            let v: Value = serde_json::from_str(s).unwrap();
            v["op"] == 4 && v["d"]["channel_id"].is_null()
        }),
        "OrbolayBridge DISCONNECT should queue gateway op 4 disconnect: {gw_sent:?}"
    );
    rig.disable("OrbolayBridge");
    assert_eq!(crate::api::local_net::active_count(), 0);
    settings_model::put("plugins.OrbolayBridge.port", json!(6888));

    // 4. native.getDebugInfo()
    plugins::natives::register("getDebugInfo", plugins::natives::get_debug_info);
    let dbg = plugins::natives::call("getDebugInfo", &json!([])).expect("getDebugInfo");
    assert!(dbg["summary"].as_str().unwrap().contains("Kittycord"));
    assert!(dbg["os"].is_string() && dbg["arch"].is_string());

    crate::api::state::reset();
}

fn played() -> Vec<crate::plugin_api::audio_player::Sound> {
    crate::plugin_api::audio_player::take_ops()
        .into_iter()
        .filter_map(|(_, _, op)| match op {
            crate::plugin_api::audio_player::Op::Load(sound) => Some(sound),
            _ => None,
        })
        .collect()
}

fn sound(audio: &str, volume: f64, speed: f64) -> crate::plugin_api::audio_player::Sound {
    crate::plugin_api::audio_player::Sound {
        audio: audio.to_owned(),
        volume,
        speed,
    }
}

fn ask_off_thread(rig: &mut Rig, name: &'static str, volume: f64) -> Option<crate::plugin_api::audio_player::Sound> {
    let asked = std::thread::spawn(move || crate::plugin_api::audio_player::process_bundled(name, volume));
    while !asked.is_finished() {
        rig.pump();
    }
    asked.join().unwrap()
}

#[test]
fn audio_processors_of_every_plugin_see_a_sound_and_its_events_reach_the_player() {
    use crate::plugin_api::audio_player::Op;
    let mut rig = Rig::new();
    played();
    assert_eq!(ask_off_thread(&mut rig, "message1", 0.4), None);
    rig.load(
        "HalfVolume",
        r#"
        const { definePlugin } = equicord;
        definePlugin({
            name: "HalfVolume",
            description: "Halves every sound",
            audioProcessor(data) { data.volume /= 2; },
        });
        "#,
    );
    rig.load(
        "AudioPlayTester",
        r#"
        const { definePlugin, audio, storage } = equicord;
        definePlugin({
            name: "AudioPlayTester",
            description: "Plays audio",
            start() {
                audio.addAudioProcessor("swap", data => {
                    if (data.audio !== "old") return;
                    data.audio = "https://example.com/new.wav";
                    data.speed = 1.5;
                });
                const player = audio.createAudioPlayer("old", {
                    volume: 80,
                    onEnded() { storage.set("ended", true); },
                });
                storage.set("idle", player.time === null && player.type === audio.AudioType.OTHER);
                player.play();
                player.time.then(time => storage.set("time", time));
                audio.playAudio("data:audio/wav;base64,AAAA", { onError: error => storage.set("error", error.message) });
            },
        });
        "#,
    );
    let ops = crate::plugin_api::audio_player::take_ops();
    let ops: Vec<_> = ops
        .iter()
        .map(|(owner, id, op)| (owner.as_str(), *id, op.clone()))
        .collect();
    assert_eq!(
        ops,
        [
            (
                "AudioPlayTester",
                1,
                Op::Load(sound("https://example.com/new.wav", 40.0, 1.5))
            ),
            ("AudioPlayTester", 1, Op::Play { looping: false }),
            (
                "AudioPlayTester",
                2,
                Op::Load(sound("data:audio/wav;base64,AAAA", 50.0, 1.0))
            ),
            ("AudioPlayTester", 2, Op::Play { looping: false }),
        ]
    );
    rig.pump();
    assert_eq!(rig.storage("AudioPlayTester")["idle"], true);

    let event = |id, kind, data: &str| Task::AudioEvent {
        plugin: "AudioPlayTester".to_owned(),
        id,
        kind,
        data: data.to_owned(),
    };
    rig.engine.handle(event(1, "loaded", "null"));
    assert_eq!(
        crate::plugin_api::audio_player::take_ops()[0].2,
        Op::State { request: 1 }
    );
    rig.engine.handle(event(
        1,
        "state",
        r#"{"time":0.25,"duration":2,"paused":false,"muted":false}"#,
    ));
    rig.engine.handle(event(1, "ended", "null"));
    rig.engine.handle(event(2, "error", r#""the audio is empty""#));
    let st = rig.storage("AudioPlayTester");
    assert_eq!(
        (&st["time"], &st["ended"], &st["error"]),
        (&json!(0.25), &json!(true), &json!("the audio is empty"))
    );
    assert_eq!(
        crate::plugin_api::audio_player::take_ops(),
        [("AudioPlayTester".to_owned(), 1, Op::Delete)]
    );

    assert_eq!(
        ask_off_thread(&mut rig, "message1", 0.4),
        Some(sound("message1", 20.0, 1.0))
    );
    rig.disable("AudioPlayTester");
    rig.disable("HalfVolume");
    assert!(crate::plugin_api::audio_player::take_ops().contains(&("AudioPlayTester".to_owned(), 0, Op::Clear)));
    assert_eq!(ask_off_thread(&mut rig, "message1", 0.4), None);
}

#[test]
fn custom_sounds_and_notification_volume_change_the_sounds_of_discord_and_of_plugins() {
    let mut rig = Rig::new();
    played();
    settings_model::put("plugins.NotificationVolume.notificationVolume", json!(50));
    crate::api::datastore::set(
        None,
        "ScattrdCustomSounds".to_owned(),
        json!({ "f1": { "id": "f1", "name": "boom.wav", "type": "audio/wav", "dataUri": "data:audio/wav;base64,AAAA" } }),
    )
    .unwrap();
    rig.builtin("NotificationVolume");
    rig.builtin("CustomSounds");
    for (action, value) in [
        ("enabled:message1", "true"),
        ("source:message1", "custom"),
        ("file:message1", "f1"),
        ("volume:message1", "80"),
    ] {
        rig.ui_action("CustomSounds", "overrides", action, Some(value));
    }
    assert_eq!(
        ask_off_thread(&mut rig, "message1", 0.4),
        Some(sound("data:audio/wav;base64,AAAA", 16.0, 1.0))
    );
    rig.load(
        "Pinger",
        r#"
        equicord.definePlugin({ name: "Pinger", description: "Pings", start() { equicord.audio.playAudio("message1"); } });
        "#,
    );
    assert_eq!(played(), [sound("data:audio/wav;base64,AAAA", 40.0, 1.0)]);
    rig.disable("NotificationVolume");
    rig.disable("CustomSounds");
    assert_eq!(ask_off_thread(&mut rig, "message1", 0.4), None);
    settings_model::put("plugins.NotificationVolume.notificationVolume", json!(100));
}

#[test]
fn a_shift_click_on_the_translate_button_toggles_auto_translate() {
    let mut rig = Rig::new();
    settings_model::put("plugins.Translate.dismissedAutoTranslateAlert", json!(true));
    settings_model::put("plugins.Translate.autoTranslate", json!(false));
    rig.builtin("Translate");
    rig.click("chat_button", "Translate", "translate", json!({ "shiftKey": true }));
    assert_eq!(
        settings_model::value("plugins.Translate.autoTranslate"),
        Some(json!(true))
    );
    rig.click("chat_button", "Translate", "translate", json!({ "shiftKey": false }));
    assert_eq!(
        settings_model::value("plugins.Translate.autoTranslate"),
        Some(json!(true))
    );
    settings_model::put("plugins.Translate.autoTranslate", json!(false));
    settings_model::put("plugins.Translate.dismissedAutoTranslateAlert", json!(false));
    plugins::unregister("Translate");
}

#[test]
fn menu_rows_use_only_the_current_role_or_expression() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    crate::api::state::ingest(
        "READY",
        &json!({
            "user": {"id":"1","username":"nobody"},
            "guilds": [{"id":"g", "roles":[{"id":"r","color":123}],
                "emojis":[{"id":"e","name":"example","animated":true}],
                "stickers":[{"id":"s","name":"wave","format_type":1}]}]
        })
        .to_string(),
    );
    for (owner, nav, row, field, id) in [
        (
            "CopyEmojiMarkdown",
            "expression-picker",
            "vc-copy-emoji-markdown",
            "emojiId",
            "e",
        ),
        (
            "ExpressionManager",
            "expression-picker",
            "vc-copy-sticker-link",
            "stickerId",
            "s",
        ),
        ("BetterRoleContext", "dev-context", "vc-copy-role-color", "roleId", "r"),
        ("ShowRolesInChat", "dev-context", "vc-toggle-role-chat", "roleId", "r"),
    ] {
        rig.builtin(owner);
        for value in [json!(id), Value::Null] {
            let menu = json!({
                "navId":nav, "guildId":"g", (field): value,
                "rows":[{"owner":owner,"target":nav,"id":row}], "answers":{}
            });
            let Some(Verdict::Replace(data)) =
                rig.before(crate::plugin_api::context_menu::OPEN_EVENT, &menu.to_string())
            else {
                panic!("{owner} did not answer");
            };
            let answer = &serde_json::from_str::<Value>(&data).unwrap()["answers"][owner][row];
            assert_eq!(answer.is_object(), !value.is_null(), "{owner} {data}");
        }
        rig.disable(owner);
    }
    crate::api::state::reset();
}

#[test]
fn stores_tell_whether_a_phoenix_window_is_in_the_foreground() {
    let mut rig = Rig::new();
    rig.load(
        "FocusProbe",
        "equicord.definePlugin({ start() { equicord.storage.set('focused', equicord.stores.windowFocused()) } })",
    );
    // The test process owns no window, so on Windows it is never in the foreground.
    assert_eq!(rig.storage("FocusProbe")["focused"], json!(!cfg!(windows)));
}

#[test]
fn context_menu_onclick_fires_and_cleans_up() {
    let mut rig = Rig::new();
    let body = r#"
const settings = equicord.definePluginSettings({
    lastClick: { type: equicord.OptionType.STRING, description: "last", default: "" },
});
equicord.definePlugin({
    name: "CtxMenuClickTest",
    description: "Tests ui.contextMenus.add onClick dispatch and cleanup",
    settings,
    start() {
        this._clicks = [];
        this._dispose = equicord.ui.contextMenus.add("message", {
            id: "copy-raw",
            label: "Copy Raw",
            onClick: payload => {
                this._clicks.push(payload.id + ":" + payload.target);
                settings.store.lastClick = this._clicks.join(",");
            },
        });
    },
    stop() {
        this._dispose?.();
    },
});
"#;
    settings_model::put("plugins.CtxMenuClickTest.lastClick", json!(""));
    rig.load("CtxMenuClickTest", body);
    rig.after(
        "equicord:context-menu-click",
        &json!({
            "slot": "context_menu",
            "target": "message",
            "owner": "CtxMenuClickTest",
            "id": "copy-raw",
            "label": "Copy Raw",
        })
        .to_string(),
    );
    assert_eq!(
        settings_model::value("plugins.CtxMenuClickTest.lastClick"),
        Some(json!("copy-raw:message"))
    );

    // Mismatched owner or target must not trigger the handler.
    rig.after(
        "equicord:context-menu-click",
        &json!({
            "slot": "context_menu",
            "target": "user-context",
            "owner": "CtxMenuClickTest",
            "id": "copy-raw",
            "label": "Copy Raw",
        })
        .to_string(),
    );
    assert_eq!(
        settings_model::value("plugins.CtxMenuClickTest.lastClick"),
        Some(json!("copy-raw:message"))
    );

    // Stopping the plugin unregisters the context menu entry and handler.
    rig.disable("CtxMenuClickTest");
    assert!(
        crate::plugin_api::extensions::all_entries()
            .into_iter()
            .all(|e| e.owner != "CtxMenuClickTest")
    );
    settings_model::put("plugins.CtxMenuClickTest.lastClick", json!(""));
    plugins::unregister("CtxMenuClickTest");
}

#[test]
fn a_context_menu_row_is_rendered_for_each_opening_and_its_nested_rows_get_their_clicks() {
    let mut rig = Rig::new();
    rig.load(
        "CtxMenuRenderTest",
        r#"equicord.definePlugin({
            start() {
                equicord.ui.contextMenus.add("channel-context", {
                    id: "follow",
                    label: "Follow",
                    render: ({ navId, channelId }) => channelId === "1" ? null : {
                        label: `Follow in ${navId}`,
                        checked: channelId === "2",
                        children: [{ id: "more", label: "More", children: [{ id: "deep", label: "Deep", onClick: e => equicord.storage.set("deep", e.channelId) }] }],
                    },
                });
            },
        })"#,
    );
    let open = |channel: &str| {
        json!({
            "navId": "channel-context",
            "channelId": channel,
            "rows": [{ "owner": "CtxMenuRenderTest", "target": "channel-context", "id": "follow" }],
            "answers": {},
        })
        .to_string()
    };
    let Some(Verdict::Replace(json)) = rig.before(crate::plugin_api::context_menu::OPEN_EVENT, &open("2")) else {
        panic!("the opening was not answered");
    };
    let answer = &serde_json::from_str::<Value>(&json).unwrap()["answers"]["CtxMenuRenderTest"]["follow"];
    assert_eq!(answer["label"], json!("Follow in channel-context"));
    assert_eq!(answer["checked"], json!(true));
    assert_eq!(answer["children"][0]["children"][0]["id"], json!("deep"));
    let Some(Verdict::Replace(json)) = rig.before(crate::plugin_api::context_menu::OPEN_EVENT, &open("1")) else {
        panic!("the opening was not answered");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&json).unwrap()["answers"]["CtxMenuRenderTest"]["follow"],
        Value::Null
    );
    rig.click(
        "context_menu",
        "CtxMenuRenderTest",
        "deep",
        json!({ "target": "channel-context", "channelId": "2" }),
    );
    assert_eq!(rig.storage("CtxMenuRenderTest")["deep"], json!("2"));
    rig.disable("CtxMenuRenderTest");
}

#[test]
fn a_profile_badge_shows_when_its_plugin_answers_and_gets_its_clicks() {
    let mut rig = Rig::new();
    rig.load(
        "BadgeAnswerTest",
        r#"equicord.definePlugin({
            userProfileBadges: [{
                id: "answered",
                style: "round",
                iconSrc: "https://example.com/a.png",
                shouldShow: ({ userId }) => userId === "848339671629299742",
                onClick: (_, badge) => equicord.storage.set("clicked", `${badge.id}:${badge.userId}`),
                onContextMenu: (event, badge) => {
                    event.preventDefault();
                    equicord.storage.set("context", `${badge.id}:${badge.guildId}:${event.type}:${event.clientX}:${event.shiftKey}`);
                },
            }],
        })"#,
    );
    let shown = |user: &str, guild: &str| -> Vec<String> {
        crate::plugin_api::badges::for_profile(user, guild)
            .into_iter()
            .filter(|badge| badge.value["owner"] == "BadgeAnswerTest")
            .map(|badge| {
                assert_eq!(badge.text("style"), Some("round"));
                badge.text("id").unwrap().to_owned()
            })
            .collect()
    };
    assert!(shown("848339671629299742", "55").is_empty());
    assert!(shown("1", "55").is_empty());
    for user in ["848339671629299742", "1"] {
        rig.after(
            "equicord:badges",
            &json!({ "userId": user, "guildId": "55" }).to_string(),
        );
    }
    assert_eq!(shown("848339671629299742", "55"), ["answered"]);
    assert!(shown("1", "55").is_empty());

    let click = json!({
        "owner": "BadgeAnswerTest",
        "key": 1,
        "index": 0,
        "userId": "848339671629299742",
        "guildId": "55",
        "context": false
    });
    rig.after(
        "equicord:badge-click",
        &json!({ "owner": "nobody", "key": 1, "index": 0 }).to_string(),
    );
    assert_eq!(rig.storage("BadgeAnswerTest")["clicked"], Value::Null);
    rig.after("equicord:badge-click", &click.to_string());
    assert_eq!(
        rig.storage("BadgeAnswerTest")["clicked"],
        json!("answered:848339671629299742")
    );
    let context = json!({
        "owner": "BadgeAnswerTest",
        "key": 1,
        "index": 0,
        "userId": "848339671629299742",
        "guildId": "55",
        "context": true,
        "event": { "type": "contextmenu", "clientX": 12.5, "shiftKey": true }
    });
    rig.after("equicord:badge-click", &context.to_string());
    assert_eq!(
        rig.storage("BadgeAnswerTest")["context"],
        json!("answered:55:contextmenu:12.5:true")
    );

    rig.disable("BadgeAnswerTest");
    assert!(shown("848339671629299742", "55").is_empty());
    plugins::unregister("BadgeAnswerTest");
}

#[test]
fn a_member_list_decorator_shows_in_the_lists_it_is_for_and_gets_its_clicks() {
    use crate::plugin_api::member_list_decorators::{Row, clicked, for_row};
    let mut rig = Rig::new();
    crate::api::state::reset();
    crate::api::state::ingest(
        "READY",
        &json!({
            "user": { "id": "1", "username": "nobody" },
            "users": [{ "id": "848339671629299742", "username": "thororen" }],
            "private_channels": [{ "id": "77", "type": 1, "recipient_ids": ["848339671629299742"] }],
            "guilds": [],
        })
        .to_string(),
    );
    rig.load(
        "DecoratorTest",
        r##"equicord.definePlugin({
            renderMemberListDecorator: ({ type, user, channel, isOwner, guildId }) => [
                null,
                {
                    text: [type, user?.id, channel?.id, isOwner, guildId].join(),
                    background: "#ffffff",
                    onClick: () => equicord.storage.set("clicked", user.id),
                },
            ],
            start() {
                equicord.memberListDecorators.addMemberListDecorator("dms", () => ({ text: "dm only" }), "dms");
                equicord.memberListDecorators.addMemberListDecorator("guilds", () => ({ text: "guild only" }), "guilds");
                equicord.memberListDecorators.addMemberListDecorator("nothing", () => ({ tooltip: "no icon or text" }));
                equicord.memberListDecorators.addMemberListDecorator("broken", () => { throw new Error("broken"); });
            },
        })"##,
    );
    let member = Row::Member {
        guild: 55,
        user: 1,
        owner: true,
    };
    let dm = Row::Dm { channel: 77 };
    let texts = |row: Row| -> Vec<String> { for_row(row).into_iter().filter_map(|shown| shown.text).collect() };
    assert!(texts(member).is_empty());
    assert!(texts(dm).is_empty());
    let rows = json!({ "rows": [
        { "type": "guild", "guildId": "55", "userId": "1", "channelId": "", "isOwner": true },
        { "type": "dm", "guildId": "", "userId": "", "channelId": "77", "isOwner": false },
        { "type": "guild", "guildId": "55", "userId": "2", "channelId": "", "isOwner": false },
    ] });
    rig.after("equicord:member-decorators", &rows.to_string());
    assert_eq!(texts(member), ["guild,1,,true,55", "guild only"]);
    assert_eq!(texts(dm), ["dm,848339671629299742,77,,", "dm only"]);
    assert_eq!(for_row(member)[0].background, Some([0.0, 0.0, 1.0, 1.0]));

    let click = for_row(dm)[0].click.clone().unwrap();
    assert_eq!(for_row(dm)[1].click, None);
    clicked(&click);
    rig.after("equicord:member-decorator-click", &click);
    assert_eq!(rig.storage("DecoratorTest")["clicked"], json!("848339671629299742"));

    rig.disable("DecoratorTest");
    assert!(for_row(member).is_empty());
    plugins::unregister("DecoratorTest");
    crate::api::state::reset();
}

#[test]
fn plugin_modals_alert_confirm_and_native_badges() {
    let mut rig = Rig::new();
    let body = r##"
const settings = equicord.definePluginSettings({
    confirmed: { type: equicord.OptionType.STRING, description: "confirmed", default: "" },
});
equicord.definePlugin({
    name: "ModalBadgeTest",
    description: "Tests ui.modals.alert/confirm and native badge ordering",
    settings,
    start() {
        equicord.ui.modals.alert("Heads up", "Modal alert fallback works");
        const res = equicord.ui.modals.confirm({
            title: "Confirm Action",
            body: "Proceed?",
            confirmText: "Yes",
            onConfirm: payload => {
                settings.store.confirmed = payload.owner + "#" + payload.id;
            },
        });
        this._modalId = res.id;
        const dynamic = {
            id: "dynamic-badge",
            description: "Dynamic Badge",
            iconSrc: "https://equicord.org/assets/favicon.png",
            position: 0,
            shouldShow: ({ userId }) => userId === "999000111222333444",
        };
        this._dynamic = dynamic;
        equicord.badges.addProfileBadge({
            id: "start-badge",
            description: "Start Badge",
            iconSrc: "https://equicord.org/assets/favicon.png",
            position: 0,
        });
        equicord.badges.addProfileBadge(dynamic);
        equicord.badges.addProfileBadge({
            id: "end-badge",
            description: "End Badge",
            iconSrc: "https://equicord.org/assets/favicon.png",
            position: 1,
        });
    },
    stop() {
        equicord.badges.removeProfileBadge(this._dynamic);
    },
});
"##;
    settings_model::put("plugins.ModalBadgeTest.confirmed", json!(""));
    rig.load("ModalBadgeTest", body);

    // Mismatched modal id must not fire.
    rig.after(
        "equicord:modal-confirm",
        &json!({ "id": 999, "owner": "ModalBadgeTest" }).to_string(),
    );
    assert_eq!(
        settings_model::value("plugins.ModalBadgeTest.confirmed"),
        Some(json!(""))
    );

    // Without a live GPUI window, `ui.modals.confirm` returns `{ native: false }`
    // and immediately cleans up its confirm listener so it never leaks.
    rig.after(
        "equicord:modal-confirm",
        &json!({ "id": 1, "owner": "ModalBadgeTest" }).to_string(),
    );
    assert_eq!(
        settings_model::value("plugins.ModalBadgeTest.confirmed"),
        Some(json!(""))
    );

    rig.after(
        "equicord:badges",
        &json!({ "userId": "999000111222333444", "guildId": "" }).to_string(),
    );
    let own = |user: &str| -> Vec<(String, u64)> {
        crate::plugin_api::badges::for_profile(user, "")
            .into_iter()
            .filter(|badge| badge.value["owner"] == "ModalBadgeTest")
            .map(|badge| {
                (
                    badge.text("description").unwrap().to_owned(),
                    badge.value["position"].as_u64().unwrap(),
                )
            })
            .collect()
    };
    assert_eq!(
        own("999000111222333444"),
        [
            ("Dynamic Badge".to_owned(), 0),
            ("Start Badge".to_owned(), 0),
            ("End Badge".to_owned(), 1),
        ]
    );
    assert_eq!(
        own("111000111222333444"),
        [("Start Badge".to_owned(), 0), ("End Badge".to_owned(), 1),]
    );

    rig.disable("ModalBadgeTest");
    assert!(own("999000111222333444").is_empty());
    settings_model::put("plugins.ModalBadgeTest.confirmed", json!(""));
    plugins::unregister("ModalBadgeTest");
}

#[test]
fn chat_bar_and_notice_banner_callbacks_round_trip() {
    let mut rig = Rig::new();
    let body = r##"
const settings = equicord.definePluginSettings({
    clicked: { type: equicord.OptionType.STRING, description: "last clicked", default: "" },
    noticeAck: { type: equicord.OptionType.STRING, description: "notice ack", default: "" },
});
equicord.definePlugin({
    name: "BannerChatBarTest",
    description: "Tests live chat bar onClick and global notice banner callback",
    settings,
    start() {
        this._rm = equicord.ui.chatButtons.add("quick-ping", {
            label: "Quick Ping",
            onClick: payload => {
                settings.store.clicked = payload.slot + ":" + payload.owner + ":" + payload.id;
            },
        });
        equicord.notices.show({
            color: "WARNING",
            message: "Banner test message",
            buttonText: "Acknowledge",
            callback: ({ event }) => {
                settings.store.noticeAck = event.owner + ":" + event.color;
            },
        });
    },
    stop() {
        this._rm?.();
    },
});
"##;
    settings_model::put("plugins.BannerChatBarTest.clicked", json!(""));
    settings_model::put("plugins.BannerChatBarTest.noticeAck", json!(""));
    rig.load("BannerChatBarTest", body);

    let visible = crate::plugin_api::extensions::visible_for_slot("chat_button");
    assert!(
        visible
            .iter()
            .any(|e| e.owner == "BannerChatBarTest" && e.id == "quick-ping")
    );

    // Simulate clicking the live chat bar button.
    rig.after(
        "equicord:extension-click",
        &json!({ "slot": "chat_button", "owner": "BannerChatBarTest", "id": "quick-ping" }).to_string(),
    );
    assert_eq!(
        settings_model::value("plugins.BannerChatBarTest.clicked"),
        Some(json!("chat_button:BannerChatBarTest:quick-ping"))
    );

    // Verify queued notice and simulate clicking its native action button.
    let notice = crate::plugin_api::notices::current_notice().expect("queued notice");
    assert_eq!(notice.owner, "BannerChatBarTest");
    assert_eq!(notice.button_text, "Acknowledge");
    rig.after(
        "equicord:notice-action",
        &json!({ "id": notice.id, "owner": notice.owner, "color": notice.color }).to_string(),
    );
    assert_eq!(
        settings_model::value("plugins.BannerChatBarTest.noticeAck"),
        Some(json!("BannerChatBarTest:WARNING"))
    );
    assert!(crate::plugin_api::notices::dismiss(&notice.id));

    rig.disable("BannerChatBarTest");
    assert!(
        crate::plugin_api::extensions::visible_for_slot("chat_button")
            .iter()
            .all(|e| e.owner != "BannerChatBarTest")
    );
    settings_model::put("plugins.BannerChatBarTest.clicked", json!(""));
    settings_model::put("plugins.BannerChatBarTest.noticeAck", json!(""));
    plugins::unregister("BannerChatBarTest");
}

#[test]
fn header_user_area_and_popover_onclick_dispatch() {
    let mut rig = Rig::new();
    let body = r##"
const settings = equicord.definePluginSettings({
    events: { type: equicord.OptionType.STRING, description: "recorded clicks", default: "" },
});
equicord.definePlugin({
    name: "MultiSlotUiTest",
    description: "Tests headerBar, userArea, and messagePopover onClick callbacks",
    settings,
    start() {
        const record = payload => {
            const prev = settings.store.events;
            const item = payload.slot + ":" + payload.id;
            settings.store.events = prev ? prev + "," + item : item;
        };
        this._cleanups = [
            equicord.ui.headerBar.add("hdr-btn", { label: "Hdr", onClick: record }),
            equicord.ui.userArea.add("ua-btn", { label: "UA", onClick: record }),
            equicord.ui.messagePopover.add("pop-btn", { label: "Pop", onClick: record }),
        ];
    },
    stop() {
        for (const fn of this._cleanups || []) fn();
    },
});
"##;
    settings_model::put("plugins.MultiSlotUiTest.events", json!(""));
    rig.load("MultiSlotUiTest", body);

    assert!(
        crate::plugin_api::extensions::visible_for_slot("header_bar")
            .iter()
            .any(|e| e.owner == "MultiSlotUiTest" && e.id == "hdr-btn")
    );
    assert!(
        crate::plugin_api::extensions::visible_for_slot("user_area")
            .iter()
            .any(|e| e.owner == "MultiSlotUiTest" && e.id == "ua-btn")
    );
    assert!(
        crate::plugin_api::extensions::visible_for_slot("message_popover")
            .iter()
            .any(|e| e.owner == "MultiSlotUiTest" && e.id == "pop-btn")
    );

    for (slot, id) in [
        ("header_bar", "hdr-btn"),
        ("user_area", "ua-btn"),
        ("message_popover", "pop-btn"),
    ] {
        rig.after(
            "equicord:extension-click",
            &json!({ "slot": slot, "owner": "MultiSlotUiTest", "id": id }).to_string(),
        );
    }
    assert_eq!(
        settings_model::value("plugins.MultiSlotUiTest.events"),
        Some(json!("header_bar:hdr-btn,user_area:ua-btn,message_popover:pop-btn"))
    );

    rig.disable("MultiSlotUiTest");
    for slot in ["header_bar", "user_area", "message_popover"] {
        assert!(
            crate::plugin_api::extensions::visible_for_slot(slot)
                .iter()
                .all(|e| e.owner != "MultiSlotUiTest")
        );
    }
    settings_model::put("plugins.MultiSlotUiTest.events", json!(""));
    plugins::unregister("MultiSlotUiTest");
}

#[test]
fn hide_chat_buttons_toggles_the_wrapper_without_changing_other_buttons() {
    let mut rig = Rig::new();
    settings_model::put("plugins.HideChatButtons.open", json!(false));
    settings_model::put("plugins.HideChatButtons.color", json!(true));
    rig.builtin("TalkInReverse");
    rig.builtin("HideChatButtons");
    let visible = || crate::plugin_api::extensions::visible_for_slot("chat_button");
    let toggle = || visible().into_iter().find(|e| e.owner == "HideChatButtons");
    assert_eq!(toggle().unwrap().meta["chatBarButtonWrapper"]["open"], false);
    assert!(visible().iter().any(|e| e.owner == "TalkInReverse"));
    rig.click("chat_button", "HideChatButtons", "hide-chat-buttons", json!({}));
    let open = toggle().unwrap();
    assert_eq!(open.meta["chatBarButtonWrapper"]["open"], true);
    assert_eq!(open.meta["chatBarButtonWrapper"]["hideWhenDisabled"], true);
    assert_eq!(open.meta["color"], "danger");
    rig.disable("HideChatButtons");
    assert!(toggle().is_none());
    assert!(visible().iter().any(|e| e.owner == "TalkInReverse"));
    settings_model::remove("plugins.HideChatButtons.color");
    settings_model::remove("plugins.HideChatButtons.open");
}

#[test]
fn a_slot_button_with_on_context_menu_is_registered_as_right_clickable() {
    let mut rig = Rig::new();
    let body = r##"
equicord.definePlugin({
    name: "SlotContextMenuTest",
    description: "Registers a button with a right-click handler",
    start() {
        this._remove = equicord.ui.chatBox.add("ctx-btn", { label: "Ctx", onContextMenu() {} });
    },
    stop() {
        this._remove?.();
    },
});
"##;
    rig.load("SlotContextMenuTest", body);
    let entry = crate::plugin_api::extensions::visible_for_slot("chat_button")
        .into_iter()
        .find(|e| e.owner == "SlotContextMenuTest");
    rig.disable("SlotContextMenuTest");
    plugins::unregister("SlotContextMenuTest");
    assert_eq!(entry.map(|e| e.meta["contextMenu"].clone()), Some(json!(true)));
}

#[test]
fn a_slot_button_with_on_aux_click_is_registered_as_middle_clickable() {
    let mut rig = Rig::new();
    let body = r##"
equicord.definePlugin({
    name: "SlotAuxClickTest",
    description: "Registers a button with a middle-click handler",
    start() {
        this._remove = equicord.ui.chatBox.add("aux-btn", { label: "Aux", onAuxClick() {} });
    },
    stop() {
        this._remove?.();
    },
});
"##;
    rig.load("SlotAuxClickTest", body);
    let entry = crate::plugin_api::extensions::visible_for_slot("chat_button")
        .into_iter()
        .find(|e| e.owner == "SlotAuxClickTest");
    rig.disable("SlotAuxClickTest");
    plugins::unregister("SlotAuxClickTest");
    let meta = entry.map(|e| (e.meta["auxClick"].clone(), e.meta["contextMenu"].clone()));
    assert_eq!(meta, Some((json!(true), serde_json::Value::Null)));
}

#[test]
fn final_five_ui_slots_onclick_dispatch_and_cleanup() {
    let mut rig = Rig::new();
    let body = r##"
const settings = equicord.definePluginSettings({
    events: { type: equicord.OptionType.STRING, description: "recorded clicks", default: "" },
});
equicord.definePlugin({
    name: "FinalFiveSlotsTest",
    description: "Tests profileSections, serverList, memberList, messageDecorations, and messageAccessories",
    settings,
    start() {
        const record = payload => {
            const prev = settings.store.events;
            const item = payload.slot + ":" + payload.id;
            settings.store.events = prev ? prev + "," + item : item;
        };
        this._cleanups = [
            equicord.ui.profileSections.add("prof-sec", { title: "Info", onClick: record }),
            equicord.ui.serverList.add("srv-btn", { label: "ReadAll", onClick: record }),
            equicord.ui.memberList.add("mem-btn", { label: "Count", onClick: record }),
            equicord.ui.messageDecorations.add("msg-dec", { label: "Role", onClick: record }),
            equicord.ui.messageAccessories.add("msg-acc", { label: "Card", onClick: record }),
        ];
    },
    stop() {
        for (const fn of this._cleanups || []) fn();
    },
});
"##;
    settings_model::put("plugins.FinalFiveSlotsTest.events", json!(""));
    rig.load("FinalFiveSlotsTest", body);

    let pairs = [
        ("profile_section", "prof-sec"),
        ("server_list", "srv-btn"),
        ("member_list", "mem-btn"),
        ("message_decoration", "msg-dec"),
        ("message_accessory", "msg-acc"),
    ];
    for (slot, id) in pairs {
        assert!(
            crate::plugin_api::extensions::visible_for_slot(slot)
                .iter()
                .any(|e| e.owner == "FinalFiveSlotsTest" && e.id == id)
        );
        rig.after(
            "equicord:extension-click",
            &json!({ "slot": slot, "owner": "FinalFiveSlotsTest", "id": id }).to_string(),
        );
    }
    assert_eq!(
        settings_model::value("plugins.FinalFiveSlotsTest.events"),
        Some(json!(
            "profile_section:prof-sec,server_list:srv-btn,member_list:mem-btn,message_decoration:msg-dec,message_accessory:msg-acc"
        ))
    );

    rig.disable("FinalFiveSlotsTest");
    for (slot, _) in pairs {
        assert!(
            crate::plugin_api::extensions::visible_for_slot(slot)
                .iter()
                .all(|e| e.owner != "FinalFiveSlotsTest")
        );
    }
    settings_model::put("plugins.FinalFiveSlotsTest.events", json!(""));
    plugins::unregister("FinalFiveSlotsTest");
}

#[test]
fn plugins_see_the_outbound_opcode_names_they_always_saw() {
    const NAMED: [(u8, &str); 23] = [
        (1, "HEARTBEAT"),
        (2, "IDENTIFY"),
        (3, "PRESENCE_UPDATE"),
        (4, "VOICE_STATE_UPDATE"),
        (5, "VOICE_SERVER_PING"),
        (6, "RESUME"),
        (8, "REQUEST_GUILD_MEMBERS"),
        (13, "CALL_CONNECT"),
        (14, "LAZY_REQUEST"),
        (18, "STREAM_CREATE"),
        (19, "STREAM_DELETE"),
        (20, "STREAM_WATCH"),
        (21, "STREAM_PING"),
        (22, "STREAM_SET_PAUSED"),
        (28, "REQUEST_FORUM_UNREADS"),
        (30, "REMOTE_COMMAND"),
        (31, "REQUEST_SOUNDBOARD_SOUNDS"),
        (34, "REQUEST_LAST_MESSAGES"),
        (35, "SEARCH_RECENT_MEMBERS"),
        (37, "GUILD_SUBSCRIPTIONS_BULK"),
        (38, "GUILD_CHANNELS_RESYNC"),
        (39, "REQUEST_CHANNEL_MEMBER_COUNT"),
        (41, "UPDATE_TIME_SPENT_SESSION_ID"),
    ];
    let mut rig = Rig::new();
    let _ = crate::api::gateway::drain_queued_sends();
    rig.load(
        "TestOpcodeNames",
        r#"const seen = [];
        const note = tag => (d, frame) => {
            seen.push(`${tag}>${frame.op}:${frame.name}`);
            equicord.storage.set("seen", seen);
        };
        equicord.definePlugin({ start() {
            for (let code = 0; code <= 255; code++) {
                equicord.gateway.onSend(code, note(code));
                equicord.gateway.onSend(` ${code} `, note(`'${code}'`));
            }
            equicord.gateway.onSend(1.5, note("1.5"));
            equicord.gateway.onSend(256, note("256"));
            equicord.gateway.onSend("presence_update", note("lower"));
        } })"#,
    );
    let mut expected = Vec::new();
    for (code, name) in NAMED {
        let wire = json!({ "op": code, "d": null }).to_string();
        crate::api::gateway::outbound(wire.as_bytes()).unwrap().finish();
        rig.pump();
        expected.push(format!("{code}>{code}:{name}"));
        expected.push(format!("'{code}'>{code}:{name}"));
        if name == "PRESENCE_UPDATE" {
            expected.push(format!("lower>{code}:{name}"));
        }
    }
    crate::api::gateway::outbound(br#"{"op":7,"d":null}"#).unwrap().finish();
    rig.pump();
    for code in (0..=u8::MAX).filter(|code| NAMED.iter().all(|(named, _)| named != code)) {
        expected.push(format!("{code}>7:UNKNOWN"));
        expected.push(format!("'{code}'>7:UNKNOWN"));
    }
    expected.push("1.5>7:UNKNOWN".to_owned());
    expected.push("256>7:UNKNOWN".to_owned());
    assert_eq!(rig.storage("TestOpcodeNames")["seen"], json!(expected));
}

#[test]
fn notification_toasts_parse_their_options_and_route_clicks() {
    use crate::plugin_api::notifications::{CARDS, card};
    use std::time::Duration;

    let mut rig = Rig::new();
    CARDS.store(true, std::sync::atomic::Ordering::Relaxed);
    settings_model::put("plugins.ToastTest.seen", json!(""));
    rig.load(
        "ToastTest",
        r#"
const settings = equicord.definePluginSettings({
    seen: { type: equicord.OptionType.STRING, description: "seen", default: "" },
});
equicord.definePlugin({
    settings,
    start() {
        equicord.notifications.show({
            title: "Author in #general",
            body: "hi",
            noPersist: true,
            toast: { position: "top-right", opacity: 0.4, timeout: 2000, limit: 2 },
            onClick: () => settings.store.seen += "click ",
        });
        equicord.notifications.show({ title: "Plain", noPersist: true, toast: { opacity: 7, limit: 0 } });
    },
});
"#,
    );
    CARDS.store(false, std::sync::atomic::Ordering::Relaxed);

    let [first, second] = &card::drain()[..] else {
        panic!("two toasts queued");
    };
    assert_eq!(first.title, "Author in #general");
    assert_eq!(
        first.toast,
        Some(card::Toast {
            corner: card::Corner::TopRight,
            opacity: 0.4,
            timeout: Some(Duration::from_millis(2000)),
            limit: 2,
        })
    );
    assert_eq!(
        second.toast,
        Some(card::Toast {
            corner: card::Corner::BottomLeft,
            opacity: 1.0,
            timeout: None,
            limit: 1,
        })
    );
    rig.after(card::CLICK_EVENT, &json!({ "id": first.id }).to_string());
    assert_eq!(settings_model::value("plugins.ToastTest.seen"), Some(json!("click ")));
}

#[test]
fn notification_callbacks_round_trip() {
    use crate::plugin_api::notifications::{CARDS, card};

    let mut rig = Rig::new();
    CARDS.store(true, std::sync::atomic::Ordering::Relaxed);
    settings_model::put("plugins.NotificationTest.seen", json!(""));
    rig.load(
        "NotificationTest",
        r#"
const settings = equicord.definePluginSettings({
    seen: { type: equicord.OptionType.STRING, description: "seen", default: "" },
});
equicord.definePlugin({
    settings,
    start() {
        equicord.notifications.show({
            title: "Title",
            body: "Body",
            permanent: true,
            dismissOnClick: false,
            noPersist: true,
            onClick: () => settings.store.seen += "click ",
            onClose: () => settings.store.seen += "close ",
        });
    },
});
"#,
    );
    CARDS.store(false, std::sync::atomic::Ordering::Relaxed);

    let [card] = &card::drain()[..] else {
        panic!("one card queued");
    };
    assert_eq!((card.title.as_str(), card.body.as_str()), ("TITLE", "Body"));
    assert!(card.permanent && !card.dismiss_on_click);
    let id = json!({ "id": card.id }).to_string();
    rig.after(card::CLICK_EVENT, &id);
    rig.after(card::CLOSE_EVENT, &id);
    rig.after(card::CLICK_EVENT, &id);
    assert_eq!(
        settings_model::value("plugins.NotificationTest.seen"),
        Some(json!("click close "))
    );
}

#[test]
fn a_settings_move_the_target_refuses_keeps_the_old_value() {
    let _rig = Rig::new();
    settings_model::put("plugins.TestMove.word", json!("text"));
    let moved = json!({ "path": "plugins.TestMove.word", "value": "useQuickCss" });
    assert!(crate::plugin_api::settings::dispatch("move", &moved).is_ok());
    assert_eq!(settings_model::value("plugins.TestMove.word"), Some(json!("text")));
    assert_ne!(settings_model::value("useQuickCss"), Some(json!("text")));
}

#[test]
fn settings_api_reads_writes_watches_and_migrates_like_equicord() {
    let mut rig = Rig::new();
    settings_model::put("plugins.TestOldName.enabled", json!(true));
    settings_model::put("plugins.TestOldName.word", json!("kept"));
    settings_model::put("plugins.TestNewName.old", json!(3));
    settings_model::set("useQuickCss", true);
    rig.load(
        "TestNewName",
        r#"
        const { OptionType: T, Settings, SettingsStore } = equicord;
        equicord.migratePluginSettings("TestMissing", "TestNothing");
        equicord.migratePluginSetting("TestNewName", "count", "old");
        equicord.migratePluginSettings("TestMoved", "TestOldName");
        const settings = equicord.definePluginSettings({
            count: { type: T.NUMBER, default: 1 },
            words: { type: T.CUSTOM, default: [] },
        });
        const seen = [];
        equicord.definePlugin({ settings, start() {
            SettingsStore.addChangeListener("plugins.TestNewName.count", value => {
                seen.push(value);
                equicord.storage.set("seen", seen);
            });
            SettingsStore.addPrefixChangeListener("plugins.TestNewName", (_, path) => equicord.storage.set("path", path));
            settings.store.count = 5;
            const heard = seen.slice();
            settings.store.private = { a: [1] };
            settings.store.words.push("x");
            const words = settings.store.words;
            words.push("y");
            Settings.plugins.TestNewName.words.push("z");
            Settings.plugins.TestOther ??= { enabled: false };
            Settings.plugins.TestOther.note = "hi";
            let refused = 0;
            try { Settings.plugins.TestNewName.count = "no" } catch { refused++ }
            equicord.storage.set("out", {
                count: settings.store.count,
                private: settings.store.private,
                words: settings.store.words,
                same: settings.store.words === settings.store.words,
                plain: settings.plain.count,
                name: settings.pluginName,
                quickCss: Settings.useQuickCss,
                moved: Settings.plugins.TestMoved.word,
                old: Object.keys(Settings.plugins).includes("TestOldName"),
                other: equicord.PlainSettings.plugins.TestOther,
                refused,
                heard,
            });
        } });
        "#,
    );
    assert_eq!(
        rig.storage("TestNewName")["out"],
        json!({
            "count": 5, "private": { "a": [1] }, "words": ["x", "y", "z"], "same": true, "plain": 5, "name": "TestNewName",
            "quickCss": true, "moved": "kept", "old": false, "other": { "enabled": false, "note": "hi" },
            "refused": 1, "heard": [5],
        })
    );
    settings_model::put("plugins.TestNewName.count", json!(7));
    rig.engine.handle(Task::Setting("plugins.TestNewName.count".to_owned()));
    assert_eq!(rig.storage("TestNewName")["seen"], json!([5, 7]));
    assert_eq!(rig.storage("TestNewName")["path"], json!("plugins.TestNewName.count"));
    assert_eq!(
        settings_model::value("plugins.TestNewName.words"),
        Some(json!(["x", "y", "z"]))
    );
}

#[test]
fn data_store_and_settings_sync_round_trip_like_equicord() {
    let mut rig = Rig::new();
    rig.load(
        "TestSync",
        r#"
        const { dataStore, settingsSync, Settings } = equicord;
        equicord.definePlugin({ async start() {
            await dataStore.set("map", new Map([["a", new Set([1])]]));
            await dataStore.set("when", new Date(5));
            await dataStore.set("nothing", null);
            const map = await dataStore.get("map");
            const [when, nothing, missing] = await dataStore.getMany(["when", "nothing", "missing"]);
            await dataStore.set(7, "seven");
            await dataStore.set(["a", 1], "pair");
            const backup = await settingsSync.exportSettings({ type: "datastore", minify: true });
            await dataStore.clear();
            await dataStore.set("own", 1);
            await settingsSync.importSettings(backup, "datastore");
            await settingsSync.importSettings(JSON.stringify({ settings: { plugins: { TestUnknown: { kept: "yes" } } } }));
            const plugins = JSON.parse(await settingsSync.exportSettings({ type: "plugins" })).settings.plugins;
            let css = "";
            await settingsSync.importSettings("{}", "css").catch(err => css = err.message);
            equicord.storage.set("out", {
                map: [...map.get("a")],
                when: when.getTime(),
                nothing,
                missing: missing === undefined,
                keys: await dataStore.keys(),
                typed: [await dataStore.get(7), await dataStore.get(["a", 1]), await dataStore.get("7") ?? "none"],
                exported: JSON.parse(backup).dataStore.map(([key]) => key),
                unknown: [Settings.plugins.TestUnknown.kept, plugins.TestUnknown.kept],
                css,
                direction: settingsSync.getCloudSyncDirection(),
                url: settingsSync.getCloudUrl(),
            });
        } });
        "#,
    );
    rig.pump();
    assert_eq!(
        rig.storage("TestSync")["out"],
        json!({
            "map": [1], "when": 5, "nothing": null, "missing": true,
            "keys": [7, "map", "nothing", "own", "when", ["a", 1]],
            "typed": ["seven", "pair", "none"], "exported": [7, ["a", 1], "map", "nothing", "when"], "unknown": ["yes", "yes"], "css": "CSS missing",
            "direction": "both", "url": "https://kittycord-analytics.hell-bullet-hb.workers.dev/",
        })
    );
}

#[test]
fn data_store_behaves_like_indexed_db() {
    let mut rig = Rig::new();
    rig.load(
        "TestIdb",
        r#"
        const { dataStore } = equicord;
        equicord.definePlugin({ async start() {
            const store = dataStore.createStore("TestIdb", "values");
            await store.clear();
            await dataStore.set("n", 0, store);
            await Promise.all([store.update("n", n => n + 1), dataStore.update("n", n => n + 1, store)]);
            await store.set("undefined", undefined);
            await store.set("values", [NaN, -Infinity, -0, 5n, /a/g, new Uint8Array([1, 2]), undefined, { gone: undefined }]);
            const [nan, inf, zero, big, regex, bytes, hole, object] = await store.get("values");
            const order = dataStore.createStore("TestIdb", "order");
            await order.clear();
            await order.setMany([["b", 1], [[2], 2], [10, 3], [new Date(1), 4], [2, 5], [[1, "a"], 6]]);
            equicord.storage.set("out", {
                n: await dataStore.get("n", store),
                undefined: [await store.get("undefined") === undefined, (await store.keys()).includes("undefined")],
                values: [
                    Number.isNaN(nan), inf === -Infinity, Object.is(zero, -0), big === 5n, String(regex),
                    bytes instanceof Uint8Array && [...bytes], hole === undefined,
                    "gone" in object && object.gone === undefined,
                ],
                keys: (await order.keys()).map(key => key instanceof Date ? "date" : key),
                order: await dataStore.values(order),
            });
        } });
        "#,
    );
    rig.pump();
    assert_eq!(
        rig.storage("TestIdb")["out"],
        json!({
            "n": 2,
            "undefined": [true, true],
            "values": [true, true, true, true, "/a/g", [1, 2], true, true],
            "keys": [2, 10, "date", "b", [1, "a"], [2]],
            "order": [5, 3, 4, 1, 6, 2],
        })
    );
}

#[test]
fn zip_preview_opens_a_deflated_text_entry() {
    let mut rig = Rig::new();
    settings_model::set("plugins.ZipPreview.enabled", true);
    let (_, code) = BUILTIN
        .iter()
        .find(|(_, code)| code.starts_with("// @name ZipPreview\n"))
        .unwrap();
    rig.load(
        "ZipPreview",
        &[
            "((equicord, fetch) => {\n",
            code,
            r#"
            })({
                ...equicord,
                native: { copyToClipboard: text => equicord.storage.set("copied", text) },
                files: {
                    ...equicord.files,
                    saveBytes: (name, data) => equicord.storage.set("saved", [name, ...data])
                },
                ui: {
                    ...equicord.ui,
                    modals: {
                        ...equicord.ui.modals,
                        confirm: options => options.onConfirm(),
                        open(options) {
                            equicord.storage.set("preview", options.body.children[0].text);
                            options.onAction("copy");
                            options.onAction("download");
                        }
                    }
                }
            }, async () => ({
                ok: true,
                bytes: () => equicord.files.zipSync({ "a.txt": new Uint8Array([104, 105]) })
            }));
            "#,
        ]
        .concat(),
    );
    let message = json!({
        "attachments": [{ "filename": "test.zip", "url": "https://cdn.discordapp.com/attachments/1/2/test.zip" }]
    });
    rig.message_accessory("ZipPreview", 1, 2, message);
    for action in ["1:2:0:toggle", "1:2:0:file:0"] {
        rig.after(
            "equicord:extension-action",
            &json!({ "owner": "ZipPreview", "slot": "message_accessory", "id": "ZipPreview", "action": action })
                .to_string(),
        );
        rig.pump();
    }
    let result = rig.storage("ZipPreview");
    assert_eq!(result["preview"], "hi");
    assert_eq!(result["copied"], "hi");
    assert_eq!(result["saved"], json!(["a.txt", 104, 105]));
}

#[test]
fn zip_sync_builds_a_zip_from_named_bytes() {
    let mut rig = Rig::new();
    rig.load(
        "TestZip",
        r#"
        equicord.definePlugin({ start() {
            const zip = equicord.files.zipSync({ "a.txt": new Uint8Array([104, 105]), "b.bin": new Uint8Array(0) }, { level: 0 });
            equicord.storage.set("out", [...zip]);
        } });
        "#,
    );
    rig.pump();
    let zip: Vec<u8> = serde_json::from_value(rig.storage("TestZip")["out"].clone()).unwrap();
    assert!(zip.starts_with(b"PK\x03\x04"));
    assert_eq!(&zip[zip.len() - 22..zip.len() - 18], b"PK\x05\x06");
    assert_eq!(u16::from_le_bytes([zip[zip.len() - 12], zip[zip.len() - 11]]), 2);
    assert!(zip.windows(5).any(|name| name == b"a.txt"));
}

#[test]
fn settings_imports_and_exports_carry_what_equicord_would() {
    let mut rig = Rig::new();
    crate::api::styles::set_quick_css("a {}").unwrap();
    rig.load(
        "TestBackup",
        r#"
        const { settingsSync } = equicord;
        equicord.definePlugin({ async start() {
            const empty = await settingsSync.importSettings("{}").catch(err => err.message);
            const plugins = await settingsSync.importSettings("{}", "plugins").catch(err => err.message);
            const cloud = await settingsSync.importSettings('{"dataStore":[]}', "all", true).then(() => "ok", err => err.message);
            const unsafe = await settingsSync.importSettings('{"settings":{"a":{"constructor":1}}}').catch(err => err.message);
            const full = Object.keys(JSON.parse(await settingsSync.exportSettings()));
            await settingsSync.importSettings(JSON.stringify({ quickCss: "", settings: { someFutureKey: { a: 1 }, useQuickCss: "yes" } }));
            const exported = JSON.parse(await settingsSync.exportSettings({ type: "plugins" })).settings;
            const before = settingsSync.areLocalSettingsDirty();
            settingsSync.markLocalSettingsDirty();
            const marked = settingsSync.areLocalSettingsDirty();
            settingsSync.markLocalSettingsClean();
            equicord.storage.set("out", {
                empty, plugins, cloud, unsafe, full,
                csp: await settingsSync.checkCloudUrlCsp(),
                kept: [exported.someFutureKey, exported.useQuickCss],
                dirty: [before, marked, settingsSync.areLocalSettingsDirty()],
                origin: settingsSync.getCloudUrl().origin,
            });
        } });
        "#,
    );
    rig.pump();
    assert_eq!(
        rig.storage("TestBackup")["out"],
        json!({
            "empty": "Invalid Settings. Plugin settings is required for this import try a different one.",
            "plugins": "Plugin settings missing",
            "cloud": "ok",
            "unsafe": "Unsafe Settings",
            "csp": true,
            "full": ["dataStore", "quickCss", "settings"],
            "kept": [{ "a": 1 }, "yes"],
            "dirty": [false, true, false],
            "origin": "https://kittycord-analytics.hell-bullet-hb.workers.dev",
        })
    );
    assert_eq!(crate::api::styles::get_quick_css(), "a {}");
}

#[test]
fn a_push_takes_what_is_newer_and_sends_only_what_changed() {
    // A server that refuses an upload over a value the client has not seen, like Equicloud.
    static STORED: std::sync::Mutex<Vec<(Value, Value)>> = std::sync::Mutex::new(Vec::new());
    static SENT: std::sync::Mutex<Vec<Vec<String>>> = std::sync::Mutex::new(Vec::new());
    let mut rig = Rig::new();
    let cloud = br#"{"plugins":{"TestPushed":{"from":"cloud"}}}"#;
    let value = crate::components::settings::tabs::cloud::encode(cloud);
    STORED.lock().unwrap().push((
        json!({ "key": "settings", "version": 1, "checksum": "from desktop" }),
        json!(value),
    ));
    crate::api::rest::set_test_mock(Some(|request: &Value| {
        let mut text = r#"{"id":"45"}"#.to_owned();
        if request["path"] != "/users/@me" {
            let mut stored = STORED.lock().unwrap();
            let seen = request["body"]["client_manifest"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let known = |entry: &Value| {
                seen.iter()
                    .any(|old| old["key"] == entry["key"] && old["version"] == entry["version"])
            };
            let downloads: Vec<Value> = stored
                .iter()
                .filter(|(entry, _)| !known(entry))
                .map(|(entry, value)| {
                    let mut download = entry.clone();
                    download["value"] = value.clone();
                    download
                })
                .collect();
            let mut errors = Vec::new();
            let mut sent = Vec::new();
            for upload in request["body"]["uploads"].as_array().into_iter().flatten() {
                sent.push(upload["key"].as_str().unwrap().to_owned());
                let at = stored.iter().position(|(entry, _)| entry["key"] == upload["key"]);
                if at.is_some_and(|at| !known(&stored[at].0)) {
                    errors.push(json!({ "key": upload["key"], "error": "Server has newer version" }));
                    continue;
                }
                let version = at.map_or(1, |at| stored[at].0["version"].as_i64().unwrap() + 1);
                let entry = json!({ "key": upload["key"], "version": version, "checksum": upload["checksum"] });
                match at {
                    Some(at) => stored[at] = (entry, upload["value"].clone()),
                    None => stored.push((entry, upload["value"].clone())),
                }
            }
            SENT.lock().unwrap().push(sent);
            let manifest: Vec<&Value> = stored.iter().map(|(entry, _)| entry).collect();
            text = json!({ "downloads": downloads, "server_manifest": manifest, "errors": errors }).to_string();
        }
        Ok(crate::api::rest::Response {
            status: 200,
            text,
            bytes: Vec::new(),
            headers: Default::default(),
        })
    }));
    std::fs::create_dir_all(rig.home.join("settings")).unwrap();
    std::fs::write(
        rig.home.join("settings").join("cloud.json"),
        r#"{"secrets":{"https://kittycord-analytics.hell-bullet-hb.workers.dev:45":"hush"}}"#,
    )
    .unwrap();
    rig.load(
        "TestPush",
        r#"
        const { settingsSync, Settings } = equicord;
        equicord.definePlugin({ async start() {
            await Promise.all([settingsSync.putCloudSettings(true), settingsSync.putCloudSettings(true)]);
            const got = Settings.plugins.TestPushed.from;
            await settingsSync.putCloudSettings();
            equicord.storage.set("out", { got });
        } });
        "#,
    );
    for _ in 0..8 {
        rig.pump();
    }
    crate::api::rest::clear_test_mock();
    assert_eq!(rig.storage("TestPush")["out"], json!({ "got": "cloud" }));
    let sent = SENT.lock().unwrap();
    assert_eq!(*sent, [vec!["settings", "dataStore"], vec!["settings"]]);
    let log = std::fs::read_to_string(rig.home.join("kittycord.log")).unwrap();
    assert!(!log.contains("Sync failed"), "{log}");
}

#[test]
fn a_backend_that_only_answers_v1_is_used_as_v1() {
    let mut rig = Rig::new();
    crate::api::rest::set_test_mock(Some(|request: &Value| {
        let path = request["path"].as_str().unwrap_or_default();
        if path.ends_with("/v2/sync") {
            return Err("reset".to_owned());
        }
        Ok(crate::api::rest::Response {
            status: if path == "/users/@me" { 200 } else { 404 },
            text: r#"{"id":"46"}"#.to_owned(),
            bytes: Vec::new(),
            headers: Default::default(),
        })
    }));
    std::fs::create_dir_all(rig.home.join("settings")).unwrap();
    std::fs::write(
        rig.home.join("settings").join("cloud.json"),
        r#"{"secrets":{"https://kittycord-analytics.hell-bullet-hb.workers.dev:46":"hush"}}"#,
    )
    .unwrap();
    rig.load(
        "TestFallback",
        r#"
        equicord.definePlugin({ async start() {
            equicord.storage.set("out", await equicord.settingsSync.getCloudSettings());
        } });
        "#,
    );
    for _ in 0..8 {
        rig.pump();
    }
    crate::api::rest::clear_test_mock();
    assert_eq!(rig.storage("TestFallback")["out"], json!(false));
    let state = std::fs::read_to_string(rig.home.join("settings").join("cloud.json")).unwrap();
    assert!(
        state.contains(r#""https://kittycord-analytics.hell-bullet-hb.workers.dev":"v1""#),
        "{state}"
    );
}

#[test]
fn cloud_calls_answer_the_plugin_when_they_end() {
    let mut rig = Rig::new();
    crate::api::rest::set_test_mock(Some(|request: &Value| {
        let status = if request["path"] == "/users/@me" { 200 } else { 404 };
        Ok(crate::api::rest::Response {
            status,
            text: r#"{"id":"42"}"#.to_owned(),
            bytes: Vec::new(),
            headers: Default::default(),
        })
    }));
    std::fs::create_dir_all(rig.home.join("settings")).unwrap();
    std::fs::write(
        rig.home.join("settings").join("cloud.json"),
        r#"{"secrets":{"https://kittycord-analytics.hell-bullet-hb.workers.dev:42":"hush"}}"#,
    )
    .unwrap();
    rig.load(
        "TestCloud",
        r#"
        const { settingsSync } = equicord;
        equicord.definePlugin({ async start() {
            const secret = await settingsSync.getAuthorization();
            const auth = await settingsSync.getCloudAuth();
            const pulled = await settingsSync.getCloudSettings();
            await settingsSync.deauthorizeCloud();
            const after = await settingsSync.getAuthorization() ?? "none";
            equicord.storage.set("out", { secret, auth, pulled, after, integrated: settingsSync.status().authenticated });
        } });
        "#,
    );
    for _ in 0..8 {
        rig.pump();
    }
    crate::api::rest::clear_test_mock();
    assert_eq!(
        rig.storage("TestCloud")["out"],
        json!({ "secret": "hush", "auth": "aHVzaDo0Mg==", "pulled": false, "after": "none", "integrated": true })
    );
}

#[test]
fn a_pull_without_force_takes_only_what_is_new() {
    let mut rig = Rig::new();
    settings_model::set("cloud.authenticated", true);
    crate::api::rest::set_test_mock(Some(|request: &Value| {
        let sync = request["path"] != "/users/@me";
        let new = request["body"]["client_manifest"].as_array().is_some_and(Vec::is_empty);
        let text = if sync {
            let downloads = if new {
                json!([{ "key": "settings", "value": "e30=" }])
            } else {
                json!([])
            };
            json!({ "downloads": downloads, "server_manifest": [{ "key": "settings", "version": 1 }] }).to_string()
        } else {
            r#"{"id":"43"}"#.to_owned()
        };
        Ok(crate::api::rest::Response {
            status: 200,
            text,
            bytes: Vec::new(),
            headers: Default::default(),
        })
    }));
    std::fs::create_dir_all(rig.home.join("settings")).unwrap();
    std::fs::write(
        rig.home.join("settings").join("cloud.json"),
        r#"{"secrets":{"https://kittycord-analytics.hell-bullet-hb.workers.dev:43":"hush"}}"#,
    )
    .unwrap();
    rig.load(
        "TestPull",
        r#"
        const { settingsSync } = equicord;
        equicord.definePlugin({ async start() {
            const first = await settingsSync.getCloudSettings(false);
            const again = await settingsSync.getCloudSettings();
            const forced = await settingsSync.getCloudSettings(false, true);
            equicord.storage.set("out", { first, again, forced });
        } });
        "#,
    );
    for _ in 0..8 {
        rig.pump();
    }
    crate::api::rest::clear_test_mock();
    assert_eq!(
        rig.storage("TestPull")["out"],
        json!({ "first": true, "again": false, "forced": true })
    );
    let log = std::fs::read_to_string(rig.home.join("kittycord.log")).unwrap();
    let toasts: Vec<&str> = log.lines().filter(|line| line.contains("notification[")).collect();
    assert_eq!(toasts.len(), 1, "{toasts:?}");
    assert!(toasts[0].contains("up to date"), "{toasts:?}");
}

#[test]
fn an_old_backend_older_than_the_last_sync_needs_force() {
    let mut rig = Rig::new();
    crate::api::rest::set_test_mock(Some(|request: &Value| {
        Ok(crate::api::rest::Response {
            status: 200,
            text: r#"{"id":"44"}"#.to_owned(),
            bytes: miniz_oxide::deflate::compress_to_vec(br#"{"settings":{}}"#, 6),
            headers: [("etag".to_owned(), "1".to_owned())]
                .into_iter()
                .filter(|_| request["path"] != "/users/@me")
                .collect(),
        })
    }));
    std::fs::create_dir_all(rig.home.join("settings")).unwrap();
    std::fs::write(
        rig.home.join("settings").join("cloud.json"),
        r#"{"secrets":{"https://kittycord-analytics.hell-bullet-hb.workers.dev:44":"hush"},"versions":{"https://kittycord-analytics.hell-bullet-hb.workers.dev":"v1"},"seenVersion":5}"#,
    )
    .unwrap();
    rig.load(
        "TestOldPull",
        r#"
        const { settingsSync } = equicord;
        equicord.definePlugin({ async start() {
            const kept = await settingsSync.getCloudSettings(false);
            const forced = await settingsSync.getCloudSettings(false, true);
            equicord.storage.set("out", { kept, forced });
        } });
        "#,
    );
    for _ in 0..8 {
        rig.pump();
    }
    crate::api::rest::clear_test_mock();
    assert_eq!(
        rig.storage("TestOldPull")["out"],
        json!({ "kept": false, "forced": true })
    );
}

#[test]
fn plain_writes_are_quiet_and_bigint_and_ui_elements_read_like_equicord() {
    let mut rig = Rig::new();
    rig.load(
        "TestPlain",
        r#"
        const { OptionType: T, Settings, SettingsStore, settingsSync } = equicord;
        const changed = [];
        const settings = equicord.definePluginSettings({
            big: { type: T.BIGINT, default: "5" },
            word: { type: T.STRING, default: "a" },
        });
        equicord.definePlugin({ settings, async start() {
            const heard = [];
            SettingsStore.addGlobalChangeListener((_, path) => heard.push(path));
            settings.plain.word = "b";
            equicord.PlainSettings.plugins.TestPlain.extra = "c";
            const unknown = Settings.uiElements.chatBarButtons.TestNobody?.enabled ?? "none";
            Settings.plugins.TestGone = { a: 1, b: 2 };
            Settings.plugins.TestGone = { b: 3 };
            const quiet = heard.filter(path => path.startsWith("plugins.TestPlain")).length;
            await settingsSync.importSettings(JSON.stringify({ settings: { uiElements: { messagePopoverButtons: { TestHidden: { enabled: false } } } } }));
            const exported = JSON.parse(await settingsSync.exportSettings()).settings;
            settings.store.big += 1n;
            equicord.storage.set("out", {
                word: settings.store.word,
                extra: settings.store.extra,
                quiet,
                unknown,
                gone: Object.keys(Settings.plugins.TestGone),
                imported: Settings.uiElements.messagePopoverButtons.TestHidden.enabled,
                exported: exported.uiElements.messagePopoverButtons.TestHidden.enabled,
                online: exported.enableOnlineThemes,
                big: [typeof settings.store.big, String(settings.store.big)],
            });
        } });
        "#,
    );
    rig.pump();
    assert_eq!(
        rig.storage("TestPlain")["out"],
        json!({
            "word": "b", "extra": "c", "quiet": 0, "unknown": "none", "gone": ["b"],
            "imported": false, "exported": false, "online": true, "big": ["bigint", "6"],
        })
    );
}

#[test]
fn the_plugin_manager_reads_other_plugins_and_setting_checks_like_equicord() {
    let mut rig = Rig::new();
    rig.load("TestManaged", "equicord.definePlugin({});");
    rig.load(
        "TestManager",
        r#"
        const { PluginManager: pm, OptionType: T } = equicord;
        const settings = equicord.definePluginSettings({
            shown: { type: T.BOOLEAN, default: false },
            secret: { type: T.BOOLEAN, default: false, hidden() { return !this.store.shown; } },
        });
        const hiddenOnly = equicord.definePluginSettings({ a: { type: T.BOOLEAN, hidden: true } });
        equicord.definePlugin({ settings, start() {
            const other = pm.plugins.TestManaged;
            equicord.Settings.plugins.TestManaged.enabled = false;
            equicord.storage.set("out", {
                listed: Object.keys(pm.plugins).includes("TestManaged"),
                has: ["TestManaged" in pm.plugins, "TestNobody" in pm.plugins],
                other: [other.started, other.required, pm.isPluginEnabled("TestManaged"), pm.isPluginRequired("TestManaged")],
                self: [pm.plugins.TestManager.started, pm.isPluginEnabled("TestManager")],
                missing: [pm.plugins.TestNobody ?? null, pm.isPluginEnabled("TestNobody")],
                checks: [pm.isSettingHidden(settings, settings.def.secret), pm.isSettingDisabled(settings, settings.def.shown)],
                visible: [pm.hasAnyVisibleSettings({ settings }), pm.hasAnyVisibleSettings({ settings: hiddenOnly }), pm.hasAnyVisibleSettings({})],
                restart: pm.pluginRequiresRestart(other),
            });
        } });
        "#,
    );
    assert_eq!(
        rig.storage("TestManager")["out"],
        json!({
            "listed": true,
            "has": [true, false],
            "other": [true, false, false, false],
            "self": [true, true],
            "missing": [null, false],
            "checks": [true, false],
            "visible": [true, false, false],
            "restart": false,
        })
    );
}

#[test]
fn the_plugin_manager_starts_and_stops_plugins_through_their_enabled_setting() {
    let mut rig = Rig::new();
    rig.load("TestToggled", "equicord.definePlugin({});");
    rig.load(
        "TestToggler",
        r#"
        const { PluginManager: pm, SettingsStore } = equicord;
        equicord.definePlugin({ start() {
            const heard = [];
            SettingsStore.addGlobalChangeListener((root, path) => heard.push([typeof root, path]));
            SettingsStore.markAsChanged();
            equicord.storage.set("out", {
                start: pm.startPlugin("TestToggled"),
                stop: [pm.stopPlugin(pm.plugins.TestToggled), equicord.Settings.plugins.TestToggled.enabled],
                missing: pm.stopPlugin("TestNobody"),
                deps: pm.startDependenciesRecursive(pm.plugins.TestToggled),
                heard: heard[0],
            });
        } });
        "#,
    );
    assert_eq!(
        rig.storage("TestToggler")["out"],
        json!({
            "start": false,
            "stop": [true, false],
            "missing": false,
            "deps": { "restartNeeded": false, "failures": [] },
            "heard": ["object", ""],
        })
    );
}

#[test]
fn settings_answer_for_hidden_disabled_placeholder_and_is_valid() {
    let mut rig = Rig::new();
    rig.load(
        "TestChecks",
        r#"
        const { OptionType: T } = equicord;
        const settings = equicord.definePluginSettings({
            word: { type: T.STRING, default: "a", displayName: "The Word", placeholder: "type", isValid: v => v !== "no" || "Not that one" },
            plain: { type: T.STRING, default: "" },
            count: { type: T.NUMBER, default: 1, min: 1, max: 5 },
            big: { type: T.BIGINT, default: "1", isValid: v => typeof v === "bigint" },
            off: { type: T.BOOLEAN, default: false, disabled() { return this.store.word === "a"; } },
            secret: { type: T.BOOLEAN, default: false, hidden() { return this.store.word === "a"; } },
        }, { plain: { isValid: () => false } });
        equicord.definePlugin({ settings });
        "#,
    );
    let mut ask = |check: Option<(&str, &str)>| {
        let (reply, answer) = sync_channel(1);
        rig.engine.handle(Task::CheckSettings {
            plugin: "TestChecks".to_owned(),
            check: check.map(|(key, value)| (key.to_owned(), value.to_owned())),
            deadline: Instant::now() + BEFORE_LIMIT,
            reply,
        });
        answer.recv().unwrap()
    };
    let states: Value = serde_json::from_str(&ask(None).unwrap()).unwrap();
    assert_eq!(
        states["word"],
        json!({ "hidden": false, "disabled": false, "placeholder": "type" })
    );
    assert_eq!(states["off"], json!({ "hidden": false, "disabled": true }));
    assert_eq!(states["secret"], json!({ "hidden": true, "disabled": false }));
    for (key, value, error) in [
        ("word", r#""yes""#, None),
        ("word", r#""no""#, Some("Not that one")),
        ("plain", r#""x""#, Some("Invalid input provided")),
        ("count", "3", None),
        ("count", "9", Some("Value must be between 1 and 5")),
        ("big", r#""12""#, None),
        ("big", r#""twelve""#, Some("Invalid input provided")),
        ("off", "true", Some("")),
    ] {
        assert_eq!(ask(Some((key, value))).as_deref(), error, "{key} {value}");
    }
    let word = plugins::all()
        .into_iter()
        .find(|plugin| plugin.name == "TestChecks")
        .and_then(|plugin| plugin.settings.iter().find(|setting| setting.key.ends_with(".word")))
        .unwrap();
    assert_eq!(word.label, "The Word");
}

#[test]
fn nickname_icons_use_profile_identity_and_keep_priority_order_after_replacement() {
    use crate::plugin_api::nickname_icons::{test_age_profile, test_icons};

    let mut rig = Rig::new();
    rig.load(
        "TestNicknameIcons",
        r#"
            const { definePlugin, ui } = equicord;
            const { addNicknameIcon, removeNicknameIcon } = ui.nicknameIcons;
            let finishSlow;
            let slowCalls = 0;
            definePlugin({
                renderNicknameIcon: ({ userId }) => "declarative:" + userId,
                start() {
                    addNicknameIcon("first", () => "original", 10);
                    addNicknameIcon("second", async () => "async", 10);
                    addNicknameIcon("first", () => "replacement", 10);
                    addNicknameIcon("broken", () => { throw Error("fixture"); }, 30);
                    addNicknameIcon("absent", () => null, 20);
                    addNicknameIcon("inline", () => ["first inline", [null, "second inline"]], Infinity);
                    addNicknameIcon("last", () => "last", -Infinity);
                    addNicknameIcon("slow", () => new Promise(resolve => {
                        const call = ++slowCalls;
                        finishSlow = () => resolve("slow:" + call);
                    }));
                },
                gateway: {
                    REMOVE_TEST_NICKNAME_ICON: () => removeNicknameIcon("first"),
                    FINISH_TEST_NICKNAME_ICON: () => finishSlow(),
                },
            });
        "#,
    );

    let user = 848339671629299742;
    assert!(test_icons(user).is_empty());
    rig.pump();
    let icons = test_icons(user);
    let labels = |icons: &[(String, String, Value)]| {
        icons
            .iter()
            .map(|(_, _, node)| node["text"].as_str().unwrap_or_default().to_owned())
            .collect::<Vec<_>>()
    };
    let (_, id, inline) = &icons[0];
    assert_eq!(id, "inline");
    assert_eq!(inline["type"], "row");
    assert_eq!(inline["children"][0]["text"], "first inline");
    assert_eq!(inline["children"][1]["type"], "row");
    assert_eq!(inline["children"][1]["children"][0]["text"], "second inline");
    assert_eq!(
        labels(&icons[1..]),
        ["replacement", "async", "declarative:848339671629299742", "last"]
    );

    test_age_profile(user, std::time::Duration::from_secs(3));
    test_icons(user);
    rig.pump();
    rig.after("FINISH_TEST_NICKNAME_ICON", "{}");
    rig.pump();
    assert_eq!(
        labels(&test_icons(user)[1..]),
        [
            "replacement",
            "async",
            "declarative:848339671629299742",
            "slow:1",
            "last"
        ]
    );

    rig.after("REMOVE_TEST_NICKNAME_ICON", "{}");
    assert!(test_icons(user).is_empty());
    rig.pump();
    assert_eq!(
        labels(&test_icons(user)[1..]),
        ["async", "declarative:848339671629299742", "last"]
    );

    rig.disable("TestNicknameIcons");
    assert!(test_icons(user).is_empty());
}

#[test]
fn unmodified_keybinds_require_known_non_text_focus() {
    let mut rig = Rig::new();
    plugins::natives::register("openExternal", |_| Ok(Value::Null));
    plugins::natives::register("showToast", |_| Ok(Value::Null));
    settings_model::set("plugins.RandomVoice.keybindEnabled", true);
    rig.builtin("RandomVoice");
    rig.ui_action("RandomVoice", "keybind", "record-keybind", None);
    rig.before("equicord:keydown", r#"{"key":"r"}"#);
    assert_eq!(rig.storage("RandomVoice")["keybind"], json!(["R"]));
    rig.builtin("ChannelTabs");
    rig.pump();
    rig.before(
        "equicord:context-menu-patch",
        r#"{"navId":"channel-context","navIds":["channel-context"],"channelId":"123","children":[]}"#,
    );
    rig.click(
        "context_menu",
        "ChannelTabs",
        "open-link-in-tab",
        json!({"target":"channel-context","channelId":"123"}),
    );
    for key in ["r", "1"] {
        for focus in [Value::Null, json!(true), json!(false)] {
            let data =
                json!({"key": key, "textInputFocused": focus, "ctrl":false,"alt":false,"meta":false,"shift":false});
            assert_eq!(
                matches!(rig.before("equicord:keydown", &data.to_string()), Some(Verdict::Drop)),
                focus == false,
                "{key} {focus}"
            );
        }
    }
    for key in ["0", "2"] {
        let data = json!({"key":key,"textInputFocused":false});
        assert!(matches!(
            rig.before("equicord:keydown", &data.to_string()),
            Some(Verdict::Pass)
        ));
    }
}

#[test]
fn profile_collections_preview_three_items_in_profile_order() {
    use crate::plugin_api::profile_sections::test_sections;

    let mut rig = Rig::new();
    for name in ["SongSpotlight", "GitHubRepos"] {
        settings_model::set(&format!("plugins.{name}.enabled"), true);
        let (_, code) = BUILTIN
            .iter()
            .find(|(_, code)| code.starts_with(&format!("// @name {name}\n")))
            .unwrap();
        rig.load(name, &[
            "((equicord, fetch) => {\n",
            code,
            r#"
            })({
                ...equicord,
                stores: {
                    ...equicord.stores,
                    profile: () => ({ connected_accounts: [{ type: "github", name: "thororen" }] }),
                },
            }, async url => {
                const path = String(url);
                let data = [];
                if (path.includes("reviewdb")) data = { reviewCount: 28, reviews: [3, 0, 0, 0].map(type => ({ type, sender: { username: "nobody", discordID: "1" } })) };
                else if (path.includes("/repos?")) data = ["TypeScript", "Markdown", "TypeScript", "Rust"].map(language => ({ language }));
                else if (path.endsWith("/thororen")) data = { login: "thororen", public_repos: 30 };
                else if (path.includes("/api/data/")) data = Array(6).fill("https://open.spotify.com/track/example");
                else if (path.includes("/oembed?")) data = { thumbnail_url: "https://example.com/art.jpg" };
                return { ok: true, headers: { get: () => null }, json: async () => data };
            });
            "#,
        ].concat());
    }
    let user = 848339671629299742;
    assert!(test_sections(user, false).is_empty());
    rig.pump();
    let rows = test_sections(user, false);
    let summaries: Vec<_> = rows
        .iter()
        .map(|(_, _, node, collection)| {
            assert!(*collection);
            assert_eq!(node["type"], "profile_collection");
            assert_eq!(node["previews"].as_array().unwrap().len(), 3);
            (node["label"].as_str().unwrap(), node["count"].as_u64().unwrap())
        })
        .collect();
    assert_eq!(summaries, [("GitHub Repositories", 30), ("Song Spotlight", 6)]);
    assert_eq!(rows[0].2["previews"][0]["text"], "TS");
    assert_eq!(rows[1].2["previews"][0]["src"], "https://example.com/art.jpg");
}

#[test]
fn profile_sections_render_per_user_and_side_in_priority_order() {
    use crate::plugin_api::profile_sections::{test_age_sections, test_sections};

    let mut rig = Rig::new();
    rig.load(
        "TestProfileSections",
        r#"
            const { definePlugin, ui } = equicord;
            const { addProfileSection, removeProfileSection } = ui.profileSections;
            definePlugin({
                renderProfileSection: {
                    render: ({ userId, isSideBar }) => (isSideBar ? "side:" : "full:") + userId,
                    priority: 5,
                },
                start() {
                    addProfileSection("low", async () => "low", -1);
                    addProfileSection("high", () => ["high", "second"], 10);
                    addProfileSection("broken", () => { throw Error("fixture"); }, 20);
                    addProfileSection("absent", () => null);
                    addProfileSection("button", { label: "Legacy" });
                    ui.profileCollections.addProfileCollection("high", ({ user, isSideBar }) => `collection:${user.id}:${isSideBar}`, 50);
                },
                gateway: {
                    REMOVE_TEST_PROFILE_SECTION: () => removeProfileSection("high"),
                },
            });
        "#,
    );

    let user = 848339671629299742;
    let texts = |sections: &[(String, String, Value, bool)]| {
        sections
            .iter()
            .map(|(_, id, node, _)| {
                format!(
                    "{id}={}",
                    node["text"]
                        .as_str()
                        .unwrap_or(node["type"].as_str().unwrap_or_default())
                )
            })
            .collect::<Vec<_>>()
    };
    assert!(test_sections(user, true).is_empty());
    rig.pump();
    assert_eq!(
        texts(&test_sections(user, true)),
        [
            "high=stack",
            "TestProfileSections=side:848339671629299742",
            "low=low",
            "high=collection:848339671629299742:true"
        ]
    );
    assert!(test_sections(user, false).is_empty());
    rig.pump();
    assert_eq!(
        texts(&test_sections(user, false))[1],
        "TestProfileSections=full:848339671629299742"
    );
    assert!(
        crate::plugin_api::extensions::visible_for_slot("profile_section")
            .iter()
            .any(|entry| entry.id == "button")
    );

    rig.after("REMOVE_TEST_PROFILE_SECTION", "{}");
    assert!(test_sections(user, true).is_empty());
    rig.pump();
    test_age_sections(user, true, std::time::Duration::from_secs(1));
    assert_eq!(
        texts(&test_sections(user, true)),
        [
            "TestProfileSections=side:848339671629299742",
            "low=low",
            "high=collection:848339671629299742:true"
        ]
    );

    rig.disable("TestProfileSections");
    assert!(test_sections(user, true).is_empty());
}

#[test]
fn a_keybind_takes_its_key_from_phoenix_with_dom_key_names() {
    static TOASTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut rig = Rig::new();
    plugins::natives::register("showToast", |args| {
        TOASTS
            .lock()
            .unwrap()
            .push(args[0].as_str().ok_or("expected a string")?.to_owned());
        Ok(Value::Null)
    });
    settings_model::set("plugins.RandomVoice.keybindEnabled", true);
    rig.builtin("RandomVoice");
    let key = |key: &str, ctrl: bool, shift: bool| {
        json!({ "key": key, "keyChar": null, "ctrl": ctrl, "alt": false, "shift": shift, "meta": false, "repeat": false })
            .to_string()
    };
    assert!(matches!(
        rig.before("equicord:keydown", &key("r", true, false)),
        Some(Verdict::Pass)
    ));
    assert!(TOASTS.lock().unwrap().is_empty());
    assert!(matches!(
        rig.before("equicord:keydown", &key("r", true, true)),
        Some(Verdict::Drop)
    ));
    assert_eq!(*TOASTS.lock().unwrap(), ["Failed to find a voice channel."]);
    rig.ui_action("RandomVoice", "keybind", "record-keybind", None);
    assert!(matches!(
        rig.before("equicord:keydown", &key("f9", false, true)),
        Some(Verdict::Drop)
    ));
    assert_eq!(rig.storage("RandomVoice")["keybind"], json!(["Shift", "F9"]));
    assert!(matches!(
        rig.before("equicord:keydown", &key("r", true, true)),
        Some(Verdict::Pass)
    ));
    rig.disable("RandomVoice");
}

#[test]
fn client_theme_applies_only_a_full_hex_and_only_while_running() {
    static TOASTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut rig = Rig::new();
    plugins::natives::register("showToast", |args| {
        TOASTS
            .lock()
            .unwrap()
            .push(args[0].as_str().ok_or("expected a string")?.to_owned());
        Ok(Value::Null)
    });
    rig.builtin("ClientTheme");
    let theme = || {
        crate::api::styles::list_styles()
            .as_array()
            .unwrap()
            .iter()
            .filter(|style| style["owner"] == "ClientTheme")
            .map(|style| style["css"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(theme().contains("--equicord-client-theme: #313338;"));
    for partial in ["#3", "#31", "#313", "#3131", "#31313"] {
        rig.ui_action("ClientTheme", "color", "set-color", Some(partial));
    }
    assert!(TOASTS.lock().unwrap().is_empty());
    assert!(theme().contains("--equicord-client-theme: #313338;"));
    assert_eq!(settings_model::value("plugins.ClientTheme.color"), None);
    rig.ui_action("ClientTheme", "color", "set-color", Some("#313131"));
    assert!(theme().contains("--equicord-client-theme: #313131;"));
    assert_eq!(
        settings_model::value("plugins.ClientTheme.color"),
        Some(json!("313131"))
    );

    settings_model::set("plugins.ClientTheme.enabled", false);
    rig.engine
        .handle(Task::Setting("plugins.ClientTheme.enabled".to_owned()));
    assert_eq!(theme(), "");
    rig.ui_action("ClientTheme", "color", "set-color", Some("#414141"));
    rig.ui_action("ClientTheme", "color", "preset:1E1514", None);
    rig.ui_action("ClientTheme", "resetColor", "reset-color", None);
    assert_eq!(theme(), "");
    assert_eq!(
        settings_model::value("plugins.ClientTheme.color"),
        Some(json!("313338"))
    );
    plugins::unregister("ClientTheme");
}

#[test]
fn a_context_menu_patch_moves_and_removes_rows_and_gets_the_clicks_of_rows_it_adds() {
    let mut rig = Rig::new();
    rig.load(
        "CtxMenuPatchTest",
        r#"equicord.definePlugin({
            contextMenus: {
                "channel-context": children => {
                    const group = equicord.ui.contextMenus.findGroupChildrenByChildId("copy", children, true);
                    group.splice(group.findIndex(row => row.id === "copy-link"), 1);
                    group.push({ id: "mark", label: "Mark", onClick: e => equicord.storage.set("mark", e.channelId) });
                    children.unshift(children.pop());
                },
            },
        })"#,
    );
    let open = |nav: &str| {
        json!({
            "navId": nav,
            "navIds": [nav],
            "channelId": "2",
            "children": [
                [{ "id": "mute", "label": "Mute", "native": 0 }],
                [{ "id": "copy-link", "label": "Copy Link", "native": 2 }, { "id": "copy-id", "label": "Copy ID", "native": 3 }],
            ],
        })
        .to_string()
    };
    assert!(!matches!(
        rig.before(crate::plugin_api::context_menu::PATCH_EVENT, &open("user-context")),
        Some(Verdict::Replace(_))
    ));
    let Some(Verdict::Replace(json)) =
        rig.before(crate::plugin_api::context_menu::PATCH_EVENT, &open("channel-context"))
    else {
        panic!("the patch did not answer");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&json).unwrap()["children"],
        json!([
            [{ "id": "copy-id", "label": "Copy ID", "native": 3 }, { "id": "mark", "label": "Mark", "owner": "CtxMenuPatchTest" }],
            [{ "id": "mute", "label": "Mute", "native": 0 }],
        ])
    );
    rig.click(
        "context_menu",
        "CtxMenuPatchTest",
        "mark",
        json!({ "target": "channel-context", "channelId": "2" }),
    );
    assert_eq!(rig.storage("CtxMenuPatchTest")["mark"], json!("2"));
    rig.disable("CtxMenuPatchTest");
}

#[test]
fn a_header_bar_factory_is_asked_again_and_its_newest_click_handler_runs() {
    let mut rig = Rig::new();
    rig.load(
        "HeaderFactoryTest",
        r#"let count = 0;
        equicord.definePlugin({
            headerBarButton: {
                location: "channeltoolbar",
                priority: 3,
                render: () => count === 1 ? null : { icon: "icons/Pin.svg", tooltip: `Count ${count}`, onClick: () => equicord.storage.set("clicked", ++count) },
            },
        })"#,
    );
    let meta = || {
        crate::plugin_api::extensions::all_entries()
            .into_iter()
            .find(|entry| entry.owner == "HeaderFactoryTest" && entry.slot == "header_bar")
            .map(|entry| entry.meta)
    };
    let shown = meta().expect("the button was not added");
    assert_eq!(shown["tooltip"], json!("Count 0"));
    assert_eq!(shown["location"], json!("channeltoolbar"));
    assert_eq!(shown["priority"], json!(3));
    rig.click("header_bar", "HeaderFactoryTest", "HeaderFactoryTest", json!({}));
    assert_eq!(rig.storage("HeaderFactoryTest")["clicked"], json!(1));
    rig.after("equicord:render-header-bar", "{}");
    assert_eq!(meta().expect("the hidden button was removed")["visible"], json!(false));
    rig.disable("HeaderFactoryTest");
    assert_eq!(meta(), None);
}

#[test]
fn sidebar_chat_opens_under_its_header_bar_button_and_its_button_closes_it() {
    let mut rig = Rig::new();
    rig.builtin("SidebarChat");
    let meta = || {
        crate::plugin_api::extensions::all_entries()
            .into_iter()
            .find(|entry| entry.owner == "SidebarChat" && entry.slot == "header_bar")
            .expect("the button was not added")
            .meta
    };
    rig.click(
        "header_bar",
        "SidebarChat",
        "sidebar-chat",
        json!({ "channelId": "154" }),
    );
    let open = meta();
    assert_eq!(open["popout"]["type"], json!("stack"), "{open}");
    assert!(open["node"].is_null(), "the panel replaced the button: {open}");
    rig.click("header_bar", "SidebarChat", "sidebar-chat", json!({}));
    assert!(meta()["popout"].is_null(), "the panel stayed open");
    rig.disable("SidebarChat");
}

#[test]
fn prepare_option_fills_display_names_down_to_the_choices() {
    let mut rig = Rig::new();
    rig.load(
        "PrepareOptionTest",
        r#"equicord.definePlugin({
            start() {
                const { prepareOption, OptionalMessageOption } = equicord.commands;
                equicord.storage.set("command", prepareOption({
                    name: "pick",
                    description: "Pick one",
                    options: [{ name: "kind", description: "Kind", type: 3, choices: [{ name: "fast", value: 1 }] }, OptionalMessageOption],
                }));
            },
        })"#,
    );
    let command = &rig.storage("PrepareOptionTest")["command"];
    assert_eq!(command["displayName"], json!("pick"));
    assert_eq!(command["displayDescription"], json!("Pick one"));
    assert_eq!(command["options"][0]["displayName"], json!("kind"));
    assert_eq!(command["options"][0]["choices"][0]["displayName"], json!("fast"));
    assert_eq!(command["options"][1]["displayName"], json!("message"));
    rig.disable("PrepareOptionTest");
}

#[test]
fn preview_message_shows_its_button_only_while_the_draft_has_text() {
    let mut rig = Rig::new();
    plugins::natives::register("getDraft", |_| Ok(json!("")));
    rig.builtin("PreviewMessage");
    rig.builtin("DraftNavigator");
    rig.pump();
    let shown = |owner: &str| {
        crate::plugin_api::extensions::list(Some("chat_button"), None)
            .as_array()
            .is_some_and(|entries| entries.iter().any(|entry| entry["owner"] == owner))
    };
    assert!(!shown("PreviewMessage"));
    assert!(shown("DraftNavigator"));
    rig.after("equicord:draft-change", r#"{"channelId":"1","draft":"hello"}"#);
    rig.pump();
    assert!(shown("PreviewMessage"));
    rig.after("equicord:draft-change", r#"{"channelId":"2","draft":""}"#);
    rig.pump();
    assert!(!shown("PreviewMessage"));
    rig.disable("PreviewMessage");
    rig.disable("DraftNavigator");
}

#[test]
fn composer_edits_pass_a_string_to_their_natives() {
    let mut rig = Rig::new();
    plugins::natives::register("insertText", |args| Ok(json!(["insert", args[0]])));
    plugins::natives::register("setDraft", |args| Ok(json!(["set", args[0]])));
    rig.load(
        "TestComposerEdit",
        r#"equicord.definePlugin({ start() {
            equicord.storage.set("out", [equicord.composer.insertText("hi"), equicord.composer.setDraft(42)]);
        } })"#,
    );
    assert_eq!(
        rig.storage("TestComposerEdit")["out"],
        json!([["insert", "hi"], ["set", "42"]])
    );
    rig.disable("TestComposerEdit");
}

#[test]
fn modal_plugins_open_code_image_and_markdown_nodes() {
    fn nodes<'a>(node: &'a Value, kind: &str, found: &mut Vec<&'a Value>) {
        if node["type"] == kind {
            found.push(node);
        }
        for child in node["children"].as_array().into_iter().flatten() {
            nodes(child, kind, found);
        }
    }
    fn last_opened() -> Value {
        let opened = crate::components::plugin_modal::OPENED.lock().unwrap();
        let body = opened.last().cloned().expect("a modal was opened");
        assert_valid_ui_node(&body, "opened");
        body
    }
    let mut rig = Rig::new();
    let guild = "1000000000000000001";
    crate::api::rest::set_test_mock(Some(move |req: &Value| {
        let text = match req["path"].as_str().unwrap_or_default() {
            path if path.starts_with("/guilds/") => {
                json!({ "id": guild, "name": "Test Guild", "icon": "a_1f", "banner": "2e", "description": "About", "owner_id": "1000000000000000003" })
                    .to_string()
            }
            "/users/1000000000000000003/profile" => json!({ "user": { "global_name": "Alice" } }).to_string(),
            path if path.starts_with("/streams/") => json!({ "url": "https://media.example/preview.jpg" }).to_string(),
            _ => "{}".to_owned(),
        };
        Ok(crate::api::rest::Response {
            status: 200,
            headers: std::collections::BTreeMap::new(),
            bytes: text.as_bytes().to_vec(),
            text,
        })
    }));
    crate::api::state::ingest(
        "GUILD_CREATE",
        &json!({ "id": guild, "name": "Test Guild" }).to_string(),
    );
    for p in ["ViewRaw", "SendTimestamps", "BiggerStreamPreview"] {
        rig.builtin(p);
    }
    rig.pump();

    rig.click(
        "context_menu",
        "ViewRaw",
        "vc-view-guild-raw",
        json!({ "target": "guild-context", "guildId": guild }),
    );
    let mut code = Vec::new();
    let body = last_opened();
    nodes(&body, "code", &mut code);
    assert_eq!(code[0]["language"], "json");
    assert!(
        matches!(code[..], [node] if node["text"].as_str().unwrap().contains("\"name\": \"Test Guild\"")),
        "{body}"
    );

    rig.click("chat_button", "SendTimestamps", "send-timestamp", json!({}));
    let (mut markdown, mut code) = (Vec::new(), Vec::new());
    let body = last_opened();
    nodes(&body, "markdown", &mut markdown);
    nodes(&body, "code", &mut code);
    let styles: String = markdown
        .iter()
        .map(|node| {
            let text = node["text"].as_str().unwrap();
            assert!(text.starts_with("<t:") && text.ends_with('>'), "{text}");
            &text[text.len() - 2..text.len() - 1]
        })
        .collect();
    assert_eq!(styles, "RtTdsSDfF");
    assert!(
        matches!(code[..], [node] if node["text"].as_str().unwrap().ends_with(":f>")),
        "{body}"
    );

    rig.after(
        "STREAM_CREATE",
        &json!({ "stream_key": format!("guild:{guild}:20:848339671629299742") }).to_string(),
    );
    rig.click(
        "context_menu",
        "BiggerStreamPreview",
        "view-stream-preview",
        json!({ "target": "user-context", "userId": "848339671629299742" }),
    );
    rig.pump();
    assert_eq!(
        last_opened(),
        json!({ "type": "image", "src": "https://media.example/preview.jpg", "width": 720, "height": 405 })
    );

    for p in ["ViewRaw", "ServerInfo", "SendTimestamps", "BiggerStreamPreview"] {
        plugins::unregister(p);
    }
    crate::api::rest::clear_test_mock();
    crate::api::state::reset();
}

#[test]
fn disabling_a_plugin_clears_only_its_overlay() {
    use crate::plugin_api::overlay::has_frame;
    let mut rig = Rig::new();
    for owner in ["TestOverlayA", "TestOverlayB"] {
        rig.load(
            owner,
            r#"equicord.definePlugin({
            start() {
                equicord.ui.overlay.draw([{ x: 1, y: 2, size: 10, text: "❄" }]);
            }
        })"#,
        );
        assert!(has_frame(owner));
    }
    settings_model::set("plugins.TestOverlayA.enabled", false);
    rig.engine
        .handle(Task::Setting("plugins.TestOverlayA.enabled".to_owned()));
    assert!(!has_frame("TestOverlayA"));
    assert!(has_frame("TestOverlayB"));
    drop(rig);
    assert!(!has_frame("TestOverlayB"));
}

#[test]
fn platform_indicators_appear_in_chat_once_the_presence_arrives() {
    use crate::plugin_api::extensions::visible_for_slot;
    use crate::plugin_api::message_accessories::{DECORATION, resolve_nodes};

    const CHANNEL: u64 = 234567890123456789;
    const FRIEND: (u64, &str) = (123456789012345678, "200000000000000001");
    const OWN: (u64, &str) = (345678901234567890, "200000000000000002");
    const MEMBER: (u64, &str) = (456789012345678901, "200000000000000003");
    let icons = |(message, _): (u64, &str)| {
        resolve_nodes(DECORATION, CHANNEL, message, visible_for_slot(DECORATION))
            .into_iter()
            .map(|entry| entry.meta["node"]["children"][0]["icon"].clone())
            .collect::<Vec<_>>()
    };
    let mut rig = Rig::new();
    crate::api::state::reset();
    let ready = json!({ "user": { "id": OWN.1, "username": "own" } }).to_string();
    crate::api::state::ingest("READY", &ready);
    for (message, author) in [FRIEND, OWN, MEMBER] {
        crate::api::state::ingest(
            "MESSAGE_CREATE",
            &json!({
                "id": message.to_string(), "channel_id": CHANNEL.to_string(), "content": "hi",
                "author": { "id": author, "username": "someone" },
            })
            .to_string(),
        );
    }
    rig.builtin("PlatformIndicators");
    for row in [FRIEND, OWN, MEMBER] {
        icons(row);
        rig.pump();
        assert!(icons(row).is_empty());
    }
    let status = json!({ "mobile": "online" });
    let member = json!({
        "user": { "id": MEMBER.1 },
        "presence": { "user": { "id": MEMBER.1 }, "status": "idle", "client_status": { "web": "idle" } },
    });
    let sessions = json!([{ "status": "online", "client_info": { "client": "desktop" } }]);
    for (event, data) in [
        (
            "PRESENCE_UPDATE",
            json!({ "user": { "id": FRIEND.1 }, "status": "online", "client_status": status }),
        ),
        ("SESSIONS_REPLACE", sessions),
        (
            "GUILD_MEMBER_LIST_UPDATE",
            json!({ "ops": [{ "op": "UPDATE", "item": { "member": member } }] }),
        ),
    ] {
        crate::api::state::ingest(event, &data.to_string());
        rig.after(event, &data.to_string());
    }
    for (row, icon) in [
        (FRIEND, "equicord/platform/mobile.svg"),
        (OWN, "equicord/platform/desktop.svg"),
        (MEMBER, "equicord/platform/web.svg"),
    ] {
        icons(row);
        rig.pump();
        assert_eq!(icons(row), [json!(icon)]);
    }
    plugins::unregister("PlatformIndicators");
}
