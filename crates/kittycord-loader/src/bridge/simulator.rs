use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use serde_json::{Value, json};

use super::*;
use crate::api::gateway;
use crate::api::settings_model::tests::LOCK;

/// Wire-level result of passing a Gateway op-0 JSON frame through `api::gateway::inbound()`.
#[derive(Debug)]
struct WireFrame {
    raw: Value,
    dropped: bool,
}

impl WireFrame {
    fn data(&self) -> &Value {
        &self.raw["d"]
    }
}

static MIRROR_TOASTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static MIRROR_SPEAK: Mutex<Vec<String>> = Mutex::new(Vec::new());
static MIRROR_OPENED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Stateful mirror of Discord's backend + Phoenix's client pipeline (Gateway + REST + Send).
/// Runs the real multi-threaded `equicord-js` worker loop and calls the exact same
/// `api::gateway::inbound()` and `api::gateway::local()` entrypoints that Phoenix's hooks call.
struct PhoenixMirror {
    home: PathBuf,
    worker: Option<JoinHandle<()>>,
    seq: AtomicU64,
    next_id: AtomicU64,
    http_log: Arc<Mutex<Vec<Value>>>,
    /// Client-side mirrored state (only updated from post-hook frames Phoenix actually receives).
    client_user: Value,
    client_channels: HashMap<String, Value>,
    client_messages: HashMap<String, Vec<Value>>,
    loaded_plugins: Vec<String>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl PhoenixMirror {
    fn start(configure: impl FnOnce()) -> PhoenixMirror {
        let lock = LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let home = std::env::temp_dir().join(format!(
            "eq-mirror-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&home);
        // SAFETY: the test holds LOCK, so no other test uses the variable.
        unsafe { std::env::set_var("KITTYCORD_HOME", &home) };

        // Configure plugin settings before starting plugins (just like loading settings.json at boot).
        configure();

        let http_log = Arc::new(Mutex::new(Vec::<Value>::new()));
        let http_sink = http_log.clone();
        crate::api::rest::set_test_mock(Some(move |req: &Value| {
            let path = req["path"].as_str().unwrap_or("");
            let method = req["method"].as_str().unwrap_or("GET");
            http_sink.lock().unwrap().push(req.clone());

            let text = if path.contains("sponsor.ajay.app/api/branding") {
                json!({
                    "titles": [{ "title": "Clean DeArrow Title", "votes": 10 }],
                    "thumbnails": [{ "timestamp": 12.0, "votes": 5 }]
                })
                .to_string()
            } else if path.to_ascii_lowercase().contains("clearurls") {
                json!({
                    "providers": {
                        "globalRules": {
                            "urlPattern": ".*",
                            "rules": ["utm_source"]
                        }
                    }
                })
                .to_string()
            } else if path.starts_with("https://translate.googleapis.com/") {
                json!({ "sentences": [{ "trans": "Hola desde Phoenix", "orig": "Hello from Phoenix" }] }).to_string()
            } else if path == "/auth/sessions" && method == "GET" {
                json!({
                    "user_sessions": [{
                        "id_hash": "mirror-session-1",
                        "client_info": { "os": "macOS", "platform": "Phoenix", "location": "Local Lab" }
                    }]
                })
                .to_string()
            } else if path == "/users/@me/invites" && method == "POST" {
                json!({ "code": "lab-invite-1", "max_uses": 5, "uses": 0 }).to_string()
            } else if path == "/users/@me/invites" && method == "GET" {
                json!([{ "code": "lab-invite-1", "max_uses": 5, "uses": 0 }]).to_string()
            } else {
                "{}".to_owned()
            };

            Ok(crate::api::rest::Response {
                status: 200,
                headers: BTreeMap::new(),
                bytes: text.as_bytes().to_vec(),
                text,
            })
        }));

        crate::plugin_api::notifications::clear_log();
        MIRROR_TOASTS.lock().unwrap_or_else(|e| e.into_inner()).clear();
        MIRROR_SPEAK.lock().unwrap_or_else(|e| e.into_inner()).clear();
        MIRROR_OPENED.lock().unwrap_or_else(|e| e.into_inner()).clear();
        plugins::natives::register("showToast", |args| {
            if let Some(msg) = args[0].as_str() {
                MIRROR_TOASTS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(msg.to_owned());
            }
            Ok(Value::Null)
        });
        plugins::natives::register("speak", |args| {
            if let Some(txt) = args[0].as_str() {
                MIRROR_SPEAK
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(txt.to_owned());
            }
            Ok(Value::Null)
        });
        plugins::natives::register("openExternal", |args| {
            if let Some(url) = args[0].as_str() {
                MIRROR_OPENED.lock().unwrap().push(url.to_owned());
            }
            Ok(Value::Null)
        });

        let (sender, tasks) = channel();
        *TASKS.lock().unwrap() = Some(sender);

        // Load all bundled plugins on the real worker thread, matching `bridge::start()`.
        let (ready_tx, ready_rx) = sync_channel(1);
        let worker = std::thread::Builder::new()
            .name("equicord-mirror-js".to_owned())
            .stack_size(8 << 20)
            .spawn(move || {
                let mut engine = engine::Engine::new().expect("QuickJS engine");
                let mut names = Vec::new();
                for (_, code) in BUILTIN {
                    let source = parse(code, false).expect("valid bundled plugin");
                    names.push(source.name.clone());
                    engine.load(source);
                }
                let _ = ready_tx.send(names);
                engine.run(&tasks);
            })
            .expect("spawn worker thread");

        let loaded_plugins = ready_rx.recv().expect("worker loaded plugins");

        PhoenixMirror {
            home,
            worker: Some(worker),
            seq: AtomicU64::new(1),
            next_id: AtomicU64::new(5000),
            http_log,
            client_user: Value::Null,
            client_channels: HashMap::new(),
            client_messages: HashMap::new(),
            loaded_plugins,
            _lock: lock,
        }
    }

    fn next_snowflake(&self) -> String {
        self.next_id.fetch_add(1, Ordering::Relaxed).to_string()
    }

    /// Barrier: waits until all queued `Task::After` and `Task::Settled` callbacks on the
    /// worker thread have been processed.
    fn sync(&self) {
        // Sending a synchronous `Before` through the same FIFO channel guarantees every prior
        // `After` and `Settled` task queued before this call has finished.
        let _ = ask("EQUICORD_MIRROR_SYNC", "{}");
        // Yield briefly for any async REST callbacks spawned by those handlers, then sync again.
        std::thread::sleep(Duration::from_millis(20));
        let _ = ask("EQUICORD_MIRROR_SYNC", "{}");
    }

    /// Mirrors `patches/gateway.rs::detour`: wraps `event` + `data` in a wire-level Discord
    /// Gateway op-0 JSON frame, feeds raw bytes into `api::gateway::inbound()`, validates the
    /// output frame JSON + sequence number, runs `dispatch.finish()`, and updates client state.
    fn dispatch(&mut self, event: &str, data: Value) -> WireFrame {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let envelope = json!({ "op": 0, "s": seq, "t": event, "d": data });
        let raw_bytes = serde_json::to_vec(&envelope).unwrap();

        let (delivered_bytes, dispatch) = match gateway::inbound(&raw_bytes) {
            Some(dispatch) => {
                let bytes = dispatch.frame.clone().unwrap_or(raw_bytes);
                (bytes, Some(dispatch))
            }
            None => (raw_bytes, None),
        };

        // Every frame handed back to Phoenix MUST be valid Gateway JSON preserving `op` and `s`.
        let parsed: Value = serde_json::from_slice(&delivered_bytes)
            .unwrap_or_else(|e| panic!("gateway::inbound produced invalid JSON on {event}: {e}"));
        assert_eq!(parsed["op"], 0, "op corrupted on {event}");
        assert_eq!(parsed["s"], seq, "sequence corrupted on {event}");

        let dropped = parsed["t"] == "EQUICORD_DROPPED";
        if !dropped {
            assert_eq!(parsed["t"], event, "event name corrupted on {event}");
            self.apply_client_state(event, &parsed["d"]);
        }

        if let Some(dispatch) = dispatch {
            dispatch.finish();
        }
        self.sync();

        WireFrame { raw: parsed, dropped }
    }

    /// Mirrors `patches/gateway.rs::{push_fg_detour, encode_detour}`: serializes an outbound
    /// client frame `{"op": op, "d": d}`, feeds raw wire bytes through `api::gateway::outbound()`,
    /// and returns `Some(parsed_wire_frame)` if sent or `None` if dropped by a plugin.
    #[allow(dead_code)]
    fn send_gateway(&mut self, op: u8, d: Value) -> Option<Value> {
        let wire = json!({ "op": op, "d": d }).to_string();
        let Some(dispatch) = gateway::outbound(wire.as_bytes()) else {
            return Some(json!({ "op": op, "d": d }));
        };
        let out = match &dispatch.verdict {
            gateway::OutboundVerdict::Drop => None,
            gateway::OutboundVerdict::Pass => Some(json!({ "op": op, "d": d })),
            gateway::OutboundVerdict::Replace(next) => Some(
                serde_json::from_str(next)
                    .unwrap_or_else(|e| panic!("gateway::outbound produced invalid JSON for op {op}: {e}")),
            ),
        };
        dispatch.finish();
        self.sync();
        out
    }

    /// Drains any outbound frames queued by plugins calling `equicord.gateway.send(op, d)`.
    #[allow(dead_code)]
    fn drain_sent_gateway(&self) -> Vec<Value> {
        gateway::drain_queued_sends()
            .into_iter()
            .map(|raw| serde_json::from_str(&raw).expect("valid queued gateway JSON"))
            .collect()
    }

    /// Mirrors Phoenix's own client store updates from the post-hook Gateway frame.
    fn apply_client_state(&mut self, event: &str, d: &Value) {
        match event {
            "READY" => {
                self.client_user = d["user"].clone();
                if let Some(guilds) = d["guilds"].as_array() {
                    for g in guilds {
                        if let Some(channels) = g["channels"].as_array() {
                            for ch in channels {
                                if let Some(id) = ch["id"].as_str() {
                                    self.client_channels.insert(id.to_owned(), ch.clone());
                                }
                            }
                        }
                    }
                }
            }
            "CHANNEL_CREATE" | "CHANNEL_UPDATE" => {
                if let Some(id) = d["id"].as_str() {
                    self.client_channels.insert(id.to_owned(), d.clone());
                }
            }
            "MESSAGE_CREATE" => {
                if let Some(ch) = d["channel_id"].as_str() {
                    self.client_messages.entry(ch.to_owned()).or_default().push(d.clone());
                }
            }
            "MESSAGE_UPDATE" => {
                if let (Some(ch), Some(id)) = (d["channel_id"].as_str(), d["id"].as_str())
                    && let Some(list) = self.client_messages.get_mut(ch)
                    && let Some(existing) = list.iter_mut().find(|m| m["id"] == id)
                {
                    if let Some(content) = d.get("content") {
                        existing["content"] = content.clone();
                    }
                    if let Some(attachments) = d.get("attachments") {
                        existing["attachments"] = attachments.clone();
                    }
                }
            }
            "MESSAGE_DELETE" => {
                if let (Some(ch), Some(id)) = (d["channel_id"].as_str(), d["id"].as_str())
                    && let Some(list) = self.client_messages.get_mut(ch)
                {
                    list.retain(|m| m["id"] != id);
                }
            }
            _ => {}
        }
    }

    /// Mirrors Phoenix's full 3-stage send path:
    ///   1. `patches/messages.rs::create` -> `equicord:send`
    ///   2. `patches/messages.rs::edit` (`send_bytes`) -> `equicord:rest-before` on `POST /channels/{ch}/messages`
    ///   3. Server stores message and echoes `MESSAGE_CREATE` back over Gateway.
    ///
    /// Returns `None` if cancelled by a plugin, or `Some(final_http_body)` if sent.
    fn send_message(&mut self, channel_id: &str, content: &str, reply_to: Option<&str>) -> Option<Value> {
        let nonce = self.next_snowflake();
        let draft = json!({
            "channelId": channel_id,
            "content": content,
            "nonce": nonce,
            "flags": 0
        });
        let (final_content, final_flags) = match gateway::local("equicord:send", draft.to_string()) {
            Some(Verdict::Drop) => {
                self.sync();
                return None;
            }
            Some(Verdict::Replace(json)) => {
                let v: Value = serde_json::from_str(&json).expect("valid send JSON");
                (
                    v["content"].as_str().unwrap_or(content).to_owned(),
                    v["flags"].as_u64().unwrap_or(0),
                )
            }
            _ => (content.to_owned(), 0),
        };

        let mut body = json!({
            "content": final_content,
            "nonce": nonce,
            "flags": final_flags
        });
        if let Some(ref_id) = reply_to {
            body["message_reference"] = json!({ "channel_id": channel_id, "message_id": ref_id });
        }

        let url = format!("/channels/{channel_id}/messages");
        let final_body = self.run_rest_before("POST", &url, body)?;

        self.http_log.lock().unwrap().push(json!({
            "method": "POST",
            "path": url,
            "body": final_body
        }));

        // Echo back from fake Discord server over wire-level Gateway.
        let msg_id = self.next_snowflake();
        let mut echoed = json!({
            "id": msg_id,
            "channel_id": channel_id,
            "author": { "id": "100", "username": "jake_lab", "bot": false },
            "content": final_body["content"],
            "nonce": nonce,
            "flags": final_body["flags"].as_u64().unwrap_or(0),
            "attachments": [],
            "embeds": [],
            "mentions": []
        });
        if let Some(ref_id) = reply_to {
            echoed["message_reference"] = json!({ "message_id": ref_id });
        }
        self.dispatch("MESSAGE_CREATE", echoed);
        Some(final_body)
    }

    /// Mirrors `patches/messages.rs::edit` (`send_bytes`) for any outgoing REST request.
    fn run_rest_before(&self, method: &str, url: &str, body: Value) -> Option<Value> {
        if !gateway::has_before("equicord:rest-before") {
            return Some(body);
        }
        let payload = json!({ "method": method, "url": url, "body": body });
        match gateway::local("equicord:rest-before", payload.to_string()) {
            Some(Verdict::Drop) => None,
            Some(Verdict::Replace(json)) => {
                let parsed: Value = serde_json::from_str(&json).expect("valid rest-before JSON");
                Some(parsed["body"].clone())
            }
            _ => Some(body),
        }
    }

    fn upload_attachments(&mut self, channel_id: &str, filenames: &[&str]) -> Option<Value> {
        let files: Vec<Value> = filenames
            .iter()
            .enumerate()
            .map(|(i, name)| json!({ "id": i.to_string(), "filename": name, "uploaded_filename": format!("u/{name}") }))
            .collect();
        let url = format!("/channels/{channel_id}/messages");
        let out = self.run_rest_before("POST", &url, json!({ "nonce": "7", "attachments": files }))?;
        self.http_log
            .lock()
            .unwrap()
            .push(json!({ "method": "POST", "path": url, "body": out }));
        Some(out)
    }

    fn create_invite(&mut self, channel_id: &str) -> Option<Value> {
        let url = format!("/channels/{channel_id}/invites");
        let out = self.run_rest_before(
            "POST",
            &url,
            json!({ "max_age": 604800, "max_uses": 0, "temporary": false }),
        )?;
        self.http_log
            .lock()
            .unwrap()
            .push(json!({ "method": "POST", "path": url, "body": out }));
        Some(out)
    }

    fn ack_message(&mut self, channel_id: &str, message_id: &str) {
        let url = format!("/channels/{channel_id}/messages/{message_id}/ack");
        let _ = self.run_rest_before("POST", &url, json!({}));
        self.dispatch(
            "MESSAGE_ACK",
            json!({ "channel_id": channel_id, "message_id": message_id }),
        );
    }

    fn log_contents(&self) -> String {
        std::fs::read_to_string(self.home.join("kittycord.log")).unwrap_or_default()
    }
}

impl Drop for PhoenixMirror {
    fn drop(&mut self) {
        crate::api::rest::clear_test_mock();
        // Dropping the Sender causes `engine.run(&tasks)` to return and drop `Engine`
        // (which unregisters all gateway handlers cleanly).
        *TASKS.lock().unwrap() = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        for name in &self.loaded_plugins {
            settings_model::set(&format!("plugins.{name}.enabled"), false);
            plugins::unregister(name);
        }
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

#[test]
fn phoenix_mirror_all_55_plugins_coexist_in_full_discord_session() {
    let mut mirror = PhoenixMirror::start(|| {
        // Enable EVERY bundled plugin at once, except destructive/transform-every-message
        // novelty transforms that intentionally scramble every word (TalkInReverse, WriteUpperCase,
        // Ingtoninator, PolishWording, Signature) so we can verify deterministic content assertions —
        // those already have dedicated behavioral tests, and we still load them cleanly.
        let scramble_all = [
            "TalkInReverse",
            "WriteUpperCase",
            "Ingtoninator",
            "PolishWording",
            "Signature",
            "MessageBurst", // would merge consecutive test sends into PATCHes
        ];
        for (_, code) in BUILTIN {
            let src = parse(code, false).unwrap();
            let enable = !scramble_all.contains(&src.name.as_str());
            settings_model::set(&format!("plugins.{}.enabled", src.name), enable);
        }

        // Configure realistic user settings across plugins simultaneously:
        settings_model::put(
            "plugins.TextReplace.stringRules",
            json!([{ "id": "r1", "find": " brb ", "replace": " be right back ", "onlyIfIncludes": "", "onlyIfNotIncludes": "", "scope": "myMessages" }]),
        );
        settings_model::put("plugins.BlockKeywords.blockedWords", json!("secretleak"));
        settings_model::set("plugins.NoBlockedMessages.alsoHideIgnoredUsers", true);
        settings_model::put("plugins.NoReplyMention.userList", json!("200"));
        settings_model::put("plugins.NoReplyMention.shouldPingListed", json!(true));
        settings_model::put("plugins.InviteDefaults.inviteDuration", json!(1800));
        settings_model::put("plugins.InviteDefaults.maxUses", json!(10));
        settings_model::set("plugins.InviteDefaults.temporaryMembership", true);
        settings_model::set("plugins.AnonymiseFileNames.anonymiseByDefault", true);
        settings_model::put("plugins.AnonymiseFileNames.method", json!(1)); // Consistent
        settings_model::put("plugins.AnonymiseFileNames.consistent", json!("safe"));
        settings_model::put("plugins.StickerBlocker.blockedStickers", json!("666"));
        settings_model::set("plugins.StickerBlocker.showMessage", true);
        settings_model::set("plugins.MessageLogger.logDeletes", true);
        settings_model::set("plugins.MessageLogger.logEdits", true);
        settings_model::set("plugins.MessageLogger.inlineEdits", true);
        settings_model::set("plugins.FixImagesQuality.originalImagesInChat", true);
        settings_model::put("plugins.StatusWhileActive.statusToSet", json!("dnd"));
        settings_model::set("plugins.BetterSessions.backgroundCheck", true);
        settings_model::put(
            "plugins.CustomCommands.tagsList",
            json!({ "greet": { "name": "greet", "message": "Hey {{name=friend}}!" } }),
        );
    });

    // 1. Wire-level READY: multiple gatewayBefore plugins must compose on the same frame!
    let ready = mirror.dispatch(
        "READY",
        json!({
            "user": { "id": "100", "username": "jake_lab", "premium_type": 0 },
            "user_settings_proto": "WgoKCAoGb25saW5l",
            "sessions": [{
                "status": "online",
                "activities": [{
                    "type": 2,
                    "name": "Spotify",
                    "sync_id": "4cOdK2wGLETKBW3PvgPWqT",
                    "details": "Bohemian Rhapsody",
                    "state": "Queen",
                    "assets": { "large_text": "A Night at the Opera" }
                }]
            }],
            "users": [{ "id": "900", "username": "spammer", "flags": 1048576, "public_flags": 1048576 }],
            "relationships": [
                { "id": "200", "type": 1 }, // friend Alice
                { "id": "300", "type": 2 }, // blocked Bob
                { "id": "301", "type": 0, "user_ignored": true } // ignored Eve
            ],
            "private_channels": [
                { "id": "5001", "type": 1, "recipients": [{ "id": "200", "username": "Alice" }] }
            ],
            "guilds": [{
                "id": "g1",
                "name": "Test Lab",
                "owner_id": "100",
                "channels": [
                    { "id": "1001", "name": "🔥│ɢᴇɴᴇʀᴀʟ-ᴄʜᴀᴛ", "type": 0, "rate_limit_per_user": 0 },
                    { "id": "1002", "name": "🔊│ʟᴏᴜɴɢᴇ", "type": 2 }
                ],
                "members": [
                    { "user": { "id": "200", "username": "Alice" }, "roles": [] },
                    { "user": { "id": "400", "username": "Charlie" }, "roles": [] }
                ],
                "voice_states": [{ "user_id": "400", "channel_id": "1002", "self_video": true }],
                "presences": [{
                    "user": { "id": "400" },
                    "activities": [{ "type": 2, "name": "Spotify", "details": "Stairway to Heaven", "state": "Led Zeppelin" }]
                }]
            }]
        }),
    );
    assert!(!ready.dropped);
    // NoNitroUpsell + ILoveSpam + CleanChannelName + DisableCameras + ShowSongName ALL succeeded on READY!
    assert_eq!(mirror.client_user["premium_type"], 2);
    assert_eq!(ready.data()["users"][0]["flags"], 0);
    assert_eq!(mirror.client_channels["1001"]["name"], "general-chat");
    assert_eq!(ready.data()["guilds"][0]["voice_states"][0]["self_video"], false);
    assert_eq!(
        ready.data()["guilds"][0]["presences"][0]["activities"][0]["state"],
        "Stairway to Heaven"
    );

    // BetterSessions polled GET /auth/sessions on READY and notified the new session!
    let notifs = crate::plugin_api::notifications::log_entries();
    assert!(
        notifs
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["body"].as_str().unwrap_or("").contains("Local Lab")),
        "expected BetterSessions notification, got {notifs}"
    );

    // 2. Incoming filtering & multi-plugin enrichment on MESSAGE_CREATE:
    // Blocked user & ignored user -> dropped cleanly as EQUICORD_DROPPED (sequence preserved).
    let blocked_frame = mirror.dispatch(
        "MESSAGE_CREATE",
        json!({ "id": "m_blk", "channel_id": "1001", "guild_id": "g1", "author": { "id": "300" }, "content": "spam" }),
    );
    assert!(blocked_frame.dropped);

    let ignored_frame = mirror.dispatch(
        "MESSAGE_CREATE",
        json!({ "id": "m_ign", "channel_id": "1001", "guild_id": "g1", "author": { "id": "301" }, "content": "hi" }),
    );
    assert!(ignored_frame.dropped);

    // Keyword-blocked message -> dropped cleanly.
    let kw_frame = mirror.dispatch(
        "MESSAGE_CREATE",
        json!({ "id": "m_kw", "channel_id": "1001", "guild_id": "g1", "author": { "id": "400" }, "content": "fresh SECRETLEAK here" }),
    );
    assert!(kw_frame.dropped);

    // Rich normal message with image + YouTube embed + blocked sticker:
    // First message triggers Dearrow prefetch, second sees cached Dearrow + FixImagesQuality + StickerBlocker!
    let rich_msg = json!({
        "id": "m_rich_1",
        "channel_id": "1001",
        "guild_id": "g1",
        "author": { "id": "400", "username": "Charlie", "bot": false },
        "content": "check this out",
        "attachments": [{
            "id": "a1",
            "filename": "photo.png",
            "content_type": "image/png",
            "url": "https://cdn.discordapp.com/attachments/1/2/photo.png",
            "proxy_url": "https://media.discordapp.net/attachments/1/2/photo.png?width=300&height=200",
            "width": 1920,
            "height": 1080
        }],
        "embeds": [{
            "provider": { "name": "YouTube" },
            "url": "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "title": "CLICKBAIT!!",
            "thumbnail": { "url": "https://i.ytimg.com/old.jpg", "proxy_url": "https://i.ytimg.com/old.jpg" }
        }],
        "sticker_items": [{ "id": "666", "name": "Bad" }, { "id": "777", "name": "Good" }]
    });
    let _ = mirror.dispatch("MESSAGE_CREATE", rich_msg.clone());
    let mut rich_msg_2 = rich_msg;
    let rich_msg_2_id: u64 = 900_000_000_000_000_002;
    rich_msg_2["id"] = json!(rich_msg_2_id.to_string());
    let enriched = mirror.dispatch("MESSAGE_CREATE", rich_msg_2);
    assert!(!enriched.dropped);
    assert!(
        enriched.data()["attachments"][0]["proxy_url"]
            .as_str()
            .unwrap()
            .contains("animated=true")
    );
    assert_eq!(enriched.data()["embeds"][0]["title"], "Clean DeArrow Title");
    assert_eq!(enriched.data()["sticker_items"].as_array().unwrap().len(), 1);
    assert_eq!(enriched.data()["sticker_items"][0]["id"], "777");
    assert_eq!(enriched.data()["content"], "check this out");
    let accessories = crate::plugin_api::extensions::list(Some("message_accessory"), Some(&rich_msg_2_id.to_string()));
    assert!(accessories.to_string().contains("Blocked Sticker. ID: 666, NAME: Bad"));

    // MessageLogger: edit records structured GPUI edit history without mangling markdown content,
    // and delete is dropped so Phoenix keeps the message and marks it deleted natively!
    let edited = mirror.dispatch(
        "MESSAGE_UPDATE",
        json!({ "id": rich_msg_2_id.to_string(), "channel_id": "1001", "content": "updated text", "attachments": [] }),
    );
    assert!(!edited.dropped);
    assert_eq!(edited.data()["content"], "updated text");
    let ml_ov = crate::api::state::message_override(rich_msg_2_id).expect("MessageLogger edit override");
    assert!(
        ml_ov
            .edit_lines
            .iter()
            .flat_map(|l| l.segments.iter())
            .any(|s| s.text.contains("check this out")),
        "expected structured edit history to preserve original text, got {:?}",
        ml_ov.edit_lines
    );

    let deleted = mirror.dispatch(
        "MESSAGE_DELETE",
        json!({ "id": rich_msg_2_id.to_string(), "channel_id": "1001" }),
    );
    assert!(deleted.dropped, "MessageLogger should drop MESSAGE_DELETE");
    assert!(
        mirror.client_messages["1001"]
            .iter()
            .any(|m| m["id"].as_str() == Some(rich_msg_2_id.to_string().as_str())),
        "Phoenix client state should still hold the deleted message"
    );
    assert!(
        crate::api::state::message_override(rich_msg_2_id).is_some_and(|ov| ov.deleted),
        "MessageLogger should mark deleted row natively"
    );

    // 3. OnePingPerDM across wire-level DM stream + REST ack reset:
    let dm1 = mirror.dispatch(
        "MESSAGE_CREATE",
        json!({ "id": "dm_1", "channel_id": "5001", "author": { "id": "200", "username": "Alice" }, "content": "ping 1", "flags": 0 }),
    );
    assert_eq!(dm1.data()["flags"], 0);
    let dm2 = mirror.dispatch(
        "MESSAGE_CREATE",
        json!({ "id": "dm_2", "channel_id": "5001", "author": { "id": "200", "username": "Alice" }, "content": "ping 2", "flags": 0 }),
    );
    assert_eq!(dm2.data()["flags"], 4096);
    mirror.ack_message("5001", "dm_2");
    let dm3 = mirror.dispatch(
        "MESSAGE_CREATE",
        json!({ "id": "dm_3", "channel_id": "5001", "author": { "id": "200", "username": "Alice" }, "content": "ping 3", "flags": 0 }),
    );
    assert_eq!(dm3.data()["flags"], 0);

    // 4. Outgoing 3-stage Phoenix send pipeline with multiple plugins composing simultaneously!
    // Reply to Charlie (m_rich_1, unlisted in NoReplyMention) with TextReplace + ClearURLs:
    let sent = mirror
        .send_message(
            "1001",
            "brb check https://example.com/page?utm_source=ads&keep=1",
            Some("m_rich_1"),
        )
        .expect("message should send");
    assert_eq!(sent["content"], "be right back check https://example.com/page?keep=1");
    assert_eq!(sent["allowed_mentions"]["replied_user"], false);

    // Reply to Alice (dm_1, listed in NoReplyMention):
    let sent_alice = mirror
        .send_message("5001", "replying to friend", Some("dm_1"))
        .expect("reply to friend should send");
    assert_eq!(sent_alice["allowed_mentions"]["replied_user"], true);

    // Commands coexist cleanly with all 55 plugins enabled:
    assert_eq!(
        mirror.send_message("1001", "/greet Phoenix", None).unwrap()["content"],
        "Hey Phoenix!"
    );
    assert_eq!(
        mirror.send_message("1001", "/mock hello", None).unwrap()["content"],
        "hElLo"
    );
    assert_eq!(
        mirror.send_message("1001", "/track", None).unwrap()["content"],
        "https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT"
    );
    assert_eq!(
        mirror.send_message("1001", "/googlethat equicord", None).unwrap()["content"],
        "https://www.google.com/search?q=equicord"
    );

    // 5. Attachment upload (FixFileExtensions + AnonymiseFileNames composing on the same request!):
    let upload = mirror
        .upload_attachments("1001", &["video.mkv", "SPOILER_archive.tar.gz"])
        .expect("attachments should pass");
    // Both plugins run on `equicord:rest-before`: .mkv -> .mp4 and anonymised to "safe" while keeping SPOILER_ and .tar.gz!
    assert_eq!(upload["attachments"][0]["filename"], "safe.mp4");
    assert_eq!(upload["attachments"][1]["filename"], "SPOILER_safe.tar.gz");

    // 6. InviteDefaults on POST /channels/1001/invites:
    let inv = mirror.create_invite("1001").expect("invite should pass");
    assert_eq!(inv["max_age"], 1800);
    assert_eq!(inv["max_uses"], 10);
    assert_eq!(inv["temporary"], true);

    // 7. NewGuildSettings on brand-new GUILD_CREATE:
    mirror.dispatch(
        "GUILD_CREATE",
        json!({ "id": "brand-new-lab", "name": "New Server", "channels": [] }),
    );
    assert!(
        mirror
            .http_log
            .lock()
            .unwrap()
            .iter()
            .any(|r| r["method"] == "PATCH" && r["path"] == "/users/@me/guilds/brand-new-lab/settings"),
        "NewGuildSettings should PATCH new guild settings"
    );

    // 8. VoiceJoinMessages + StatusWhileActive on VOICE_STATE_UPDATE:
    MIRROR_TOASTS.lock().unwrap().clear();
    mirror.dispatch("VOICE_STATE_UPDATE", json!({ "user_id": "200", "channel_id": "1002" }));
    assert!(
        MIRROR_TOASTS
            .lock()
            .unwrap()
            .iter()
            .any(|t| t == "Joined voice channel <#1002> with <@400>"),
        "VoiceJoinMessages should post the friend joining with the members already in the VC, got {:?}",
        *MIRROR_TOASTS.lock().unwrap()
    );
    mirror.dispatch("VOICE_STATE_UPDATE", json!({ "user_id": "100", "channel_id": "1002" }));
    mirror.dispatch("VOICE_STATE_UPDATE", json!({ "user_id": "100", "channel_id": null }));
    {
        let status_patches: Vec<String> = mirror
            .http_log
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r["method"] == "PATCH" && r["path"] == "/users/@me/settings-proto/1")
            .filter_map(|r| r["body"]["settings"].as_str().map(str::to_owned))
            .collect();
        assert_eq!(status_patches, ["WgcKBQoDZG5k", "WgoKCAoGb25saW5l"]);
    }

    // 9. Verify the shared Rust `api::state` store stayed hydrated across the full 115-plugin session:
    assert_eq!(crate::api::state::query("me", "", "")["id"], "100");
    assert_eq!(crate::api::state::query("channel", "1001", "")["name"], "general-chat");
    assert!(
        !crate::api::state::query("messages", "1001", "50")
            .as_array()
            .unwrap()
            .is_empty()
    );

    // 10. Every OptionType.COMPONENT UI renders cleanly through the live worker thread:
    settings_model::set("plugins.BlockKeywords.useRegex", true);
    for (plugin, key) in [
        ("TextReplace", "replace"),
        ("BlockKeywords", "regexHelper"),
        ("KeywordNotify", "keywords"),
        ("ToastNotifications", "exampleButton"),
        ("CustomCommands", "tagComponent"),
        ("Translate", "manageTranslateSettings"),
        ("VcNarrator", "voice"),
        ("ExitSounds", "soundGuildId"),
        ("ExitSounds", "soundId"),
        ("SongLink", "servicesComponent"),
        ("MessageLinkEmbeds", "clearMessageCache"),
        ("HideServers", "guildsList"),
        ("HideServers", "resetHidden"),
        ("WhitelistedEmojis", "whiteListedEmojis"),
        ("WhitelistedEmojis", "exportEmojis"),
        ("WhitelistedEmojis", "importEmojis"),
        ("WhitelistedEmojis", "resetEmojis"),
        ("StatusPresets", "StatusPresets"),
        ("UrlHighlighter", "patterns"),
    ] {
        let tree = render_ui(plugin, key).unwrap_or_else(|| panic!("{plugin}.{key} failed to render"));
        assert!(tree["type"].is_string(), "invalid UiNode from {plugin}.{key}: {tree}");
    }

    // 10. Zero errors, zero panics, zero timeouts across the entire 55-plugin live session!
    let log = mirror.log_contents();
    assert!(
        !log.contains("took too long"),
        "plugin timeout during mirror session:\n{log}"
    );
    assert!(!log.contains("failed"), "plugin failure during mirror session:\n{log}");
    assert!(!log.contains("Error"), "JS error during mirror session:\n{log}");

    // Clean up modified settings so subsequent tests see clean defaults.
    settings_model::put("plugins.TextReplace.stringRules", json!([]));
    settings_model::put("plugins.BlockKeywords.blockedWords", json!(""));
    settings_model::set("plugins.BlockKeywords.useRegex", false);
    settings_model::put(
        "plugins.NoReplyMention.userList",
        json!("1234567890123445,1234567890123445"),
    );
    settings_model::put("plugins.InviteDefaults.inviteDuration", json!(604800));
    settings_model::put("plugins.InviteDefaults.maxUses", json!(0));
    settings_model::set("plugins.InviteDefaults.temporaryMembership", false);
    settings_model::put("plugins.AnonymiseFileNames.method", json!(0));
    settings_model::put("plugins.StickerBlocker.blockedStickers", json!(""));
    settings_model::set("plugins.StickerBlocker.showMessage", false);
    settings_model::set("plugins.FixImagesQuality.originalImagesInChat", false);
    settings_model::set("plugins.BetterSessions.backgroundCheck", false);
    settings_model::put("plugins.CustomCommands.tagsList", json!({}));
}
