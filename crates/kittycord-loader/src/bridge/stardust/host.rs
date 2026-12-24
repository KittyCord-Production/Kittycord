use crate::api::{datastore, state, styles};
use crate::plugin_api::{audio_player, extensions, notifications};
use serde_json::{Value, json};

static SECTIONS: std::sync::Mutex<std::collections::BTreeMap<String, std::collections::BTreeSet<String>>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

pub(super) const METHODS: &[&str] = &[
    "host.image",
    "host.fetch",
    "host.webSocket",
    "host.pluginName",
    "host.userSettings",
    "host.surface",
    "host.audio",
    "equicord.PluginManager.isPluginEnabled",
    "equicord.styles.listThemes",
    "equicord.notifications.show",
    "host.log",
    "host.readStorage",
    "host.writeStorage",
    "host.readDataStore",
    "host.writeDataStore",
    "host.styleOp",
    "host.extension",
    "equicord.audio.soundpacks",
    "equicord.stores.activeChannelId",
    "equicord.stores.windowFocused",
    "equicord.stores.cachedDmSummaries",
    "equicord.stores.me",
    "equicord.stores.message",
    "equicord.stores.messages",
    "equicord.messages.updateMessage",
    "equicord.stores.status",
    "equicord.stores.guilds",
    "equicord.stores.channels",
    "equicord.stores.friends",
    "equicord.stores.blocked",
    "equicord.stores.user",
    "equicord.stores.guild",
    "equicord.stores.channel",
    "equicord.stores.relationship",
    "equicord.stores.voiceState",
    "equicord.stores.voiceChannelUsers",
    "equicord.stores.presence",
];

pub(super) fn fetch(request: &Value, allow: impl FnOnce(&str, &str) -> bool) -> Result<Value, String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let url = request["path"].as_str().ok_or("missing URL")?;
    let origin = crate::api::fetch::origin(url)?;
    if !allow(&origin, url) {
        return Err("fetch origin is not granted".into());
    }
    if url.len() > 8192 || request["headers"].to_string().len() > 32768 {
        return Err("request headers or URL too large".into());
    }
    let body = match &request["body"] {
        Value::Null => None,
        Value::String(b64) if b64.len() <= 2 << 20 => Some((
            STANDARD.decode(b64).map_err(|_| "invalid request body")?,
            "application/octet-stream",
        )),
        _ => return Err("invalid or oversized request body".into()),
    };
    let mut response = crate::api::fetch::send(request, body, crate::api::fetch::Mode::Plugin)?;
    response.headers.remove("set-cookie");
    Ok(json!({"status": response.status, "headers": response.headers, "body": STANDARD.encode(response.bytes)}))
}

fn socket(owner: &str, args: &[Value]) -> Result<Value, String> {
    match args {
        [Value::String(action), Value::String(url)] if action == "open" => {
            use crate::api::{local_net, settings_model};
            if url.len() > 4096 || url.contains('#') {
                return Err("invalid WebSocket URL".into());
            }
            let (addr, _, _) = local_net::parse_localhost_ws_url(url)?;
            let ports = settings_model::value(&format!("stardust.wsPorts.{owner}"));
            if !ports
                .as_ref()
                .and_then(Value::as_array)
                .is_some_and(|ports| ports.iter().any(|port| port.as_u64() == Some(u64::from(addr.port()))))
            {
                return Err("WebSocket port is not granted".into());
            }
            let plugin = owner.to_owned();
            let sink = std::sync::Arc::new(move |id, kind: &str, data: Value| {
                super::super::send(super::Task::LocalWsEvent {
                    plugin: plugin.clone(),
                    id,
                    kind: kind.into(),
                    data: data.to_string(),
                });
            });
            local_net::connect_ws(owner, url, sink).map(Value::from)
        }
        [Value::String(action), id, Value::String(text)] if action == "send" && text.len() <= 256 << 10 => {
            crate::api::local_net::send_ws(owner, id.as_u64().ok_or("invalid socket ID")?, text)?;
            Ok(Value::Null)
        }
        [Value::String(action), id] if action == "close" => Ok(json!(crate::api::local_net::close_ws(
            owner,
            id.as_u64().ok_or("invalid socket ID")?
        ))),
        _ => Err("invalid WebSocket request".into()),
    }
}

pub(super) fn call(owner: &str, method: &str, args: &[Value]) -> Result<Value, String> {
    use crate::plugin_api::{surface_classes, user_settings};
    if method == "host.webSocket" {
        return Ok(socket(owner, args).unwrap_or_else(|error| json!({"error": error})));
    }
    let valid_id = |id: &str| {
        !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit()) && id.parse::<u64>().is_ok()
    };
    match (method, args) {
        ("equicord.messages.updateMessage", [Value::String(channel), Value::String(message), patch])
            if valid_id(channel) && valid_id(message) && patch.is_object() && patch.to_string().len() <= 256 << 10 =>
        {
            return Ok(json!(super::super::update_message(channel, message, patch.clone())));
        }
        ("host.image", _) => {
            return Ok(crate::plugin_api::images::stardust::run(args).unwrap_or_else(|error| json!({"error":error})));
        }
        ("host.fetch", [request]) => {
            let result = fetch(request, |origin, _| {
                crate::api::settings_model::with_read(|all| {
                    all.get(&format!("stardust.fetchOrigins.{owner}"))
                        .and_then(Value::as_array)
                        .is_some_and(|origins| origins.iter().any(|v| v.as_str() == Some(origin)))
                })
            });
            return Ok(result.unwrap_or_else(|error| json!({"error":error})));
        }
        ("host.pluginName", []) => return Ok(json!(owner)),
        ("equicord.PluginManager.isPluginEnabled", [Value::String(name)]) => {
            return Ok(json!(
                crate::plugins::all().iter().any(|p| p.name == name && p.enabled())
            ));
        }
        ("equicord.styles.listThemes", []) => return Ok(json!(styles::list_themes())),
        ("equicord.notifications.show", [msg]) if msg.is_object() && msg.to_string().len() <= 8192 => {
            return Ok(json!(notifications::show_rich(msg)));
        }
        ("host.userSettings", [Value::String(op)]) if op == "getAll" => return Ok(user_settings::get_all()),
        ("host.userSettings", [Value::String(op), Value::String(key)]) if op == "get" => {
            return Ok(user_settings::get(key));
        }
        ("host.userSettings", [Value::String(op), Value::String(group), Value::String(key)]) if op == "getSetting" => {
            return Ok(user_settings::get_setting(group, key));
        }
        ("host.surface", [Value::String(action), surface]) if action == "available" => {
            return Ok(json!(surface_classes::available(surface.as_str().map(str::to_owned))));
        }
        ("host.surface", [Value::String(action), Value::String(surface)]) if action == "data" => {
            return Ok(json!(surface_classes::data(surface)));
        }
        ("host.surface", [Value::String(action), Value::String(surface)]) if action == "refresh" => {
            if surface_classes::native_id(surface).is_none() {
                return Err("unknown surface".into());
            }
            if !super::super::send(super::Task::RefreshSurface {
                owner: owner.into(),
                surface: surface.clone(),
            }) {
                surface_classes::redraw();
            }
            return Ok(Value::Null);
        }
        ("host.surface", [Value::String(action), Value::String(surface), id, props]) => {
            let id = id
                .as_u64()
                .filter(|n| (1..=256).contains(n))
                .ok_or("invalid surface provider")? as u32;
            match action.as_str() {
                "publish" if props.is_object() => surface_classes::publish(owner, surface, id, &props.to_string())?,
                "remove" => surface_classes::remove(owner, surface, id),
                _ => return Err("invalid surface action".into()),
            }
            return Ok(Value::Null);
        }
        ("host.audio", [Value::String(action), id, value]) => {
            let id = id
                .as_u64()
                .filter(|n| (1..=512).contains(n))
                .ok_or("invalid audio player")? as u32;
            if action == "load" {
                let url = value["audio"].as_str().ok_or("missing audio source")?;
                if url.len() > 2048
                    || !url.starts_with("https://raw.githubusercontent.com/Equicord/Equibored/main/sounds/")
                    || url.contains("..")
                    || !url.bytes().all(|b| b.is_ascii_alphanumeric() || b":/_.-".contains(&b))
                {
                    return Err("unsupported audio source".into());
                }
            } else if !matches!(action.as_str(), "play" | "restart" | "pause" | "stop" | "delete") {
                return Err("unsupported audio action".into());
            }
            let op = audio_player::Op::read(action, value).ok_or("invalid audio request")?;
            audio_player::run(owner, id, op);
            return Ok(Value::Null);
        }
        ("host.readStorage" | "host.readDataStore", []) => {
            let key = format!(
                "{owner}/{}",
                if method == "host.readStorage" {
                    "storage"
                } else {
                    "data"
                }
            );
            return Ok(datastore::get(Some("stardust"), &key).unwrap_or_else(|| Value::String("{}".into())));
        }
        ("host.writeStorage" | "host.writeDataStore", [Value::String(raw)]) => {
            if raw.len() > 1 << 20 || !matches!(serde_json::from_str::<Value>(raw), Ok(Value::Object(_))) {
                return Err("expected a JSON object up to 1 MiB".into());
            }
            let key = format!(
                "{owner}/{}",
                if method == "host.writeStorage" {
                    "storage"
                } else {
                    "data"
                }
            );
            datastore::set(Some("stardust"), key, Value::String(raw.clone()))?;
            return Ok(Value::Null);
        }
        ("host.log", [Value::String(level), Value::String(message)])
            if matches!(level.as_str(), "info" | "warn" | "error") && message.len() <= 4096 =>
        {
            crate::log(&format!("{owner} {level}: {message:?}"));
            return Ok(Value::Null);
        }
        ("host.extension", [Value::String(action), payload]) => {
            use crate::plugin_api::{message_accessories, profile_sections};
            if action == "owner" {
                return Ok(json!(owner));
            }
            if !payload.is_object() || payload.to_string().len() > 128 << 10 {
                return Err("invalid extension payload".into());
            }
            if action == "refreshMembers" {
                crate::plugin_api::member_list_decorators::refresh(
                    payload["userId"].as_str().and_then(|id| id.parse().ok()),
                );
                return Ok(json!(true));
            }
            if action == "refreshMessageDecorations" {
                message_accessories::refresh_decorations(payload["userId"].as_str());
                return Ok(json!(true));
            }
            let id = payload["id"].as_str().unwrap_or_default();
            let target = payload["target"].as_str().unwrap_or_default();
            let slot = payload["slot"].as_str().unwrap_or_default();
            if id.len() > 512 || target.len() > 512 || (action != "list" && id.trim().is_empty()) {
                return Err("invalid extension ID or target".into());
            }
            let scoped = format!("{}:{owner}:{id}", owner.len());
            match action.as_str() {
                "addProfileSection" => {
                    let mut sections = SECTIONS.lock().unwrap_or_else(|e| e.into_inner());
                    let ids = sections.entry(owner.to_owned()).or_default();
                    if ids.len() >= 128 && !ids.contains(id) {
                        return Err("profile section limit reached".into());
                    }
                    ids.insert(id.to_owned());
                    drop(sections);
                    profile_sections::register(owner, &scoped, payload["priority"].as_f64().unwrap_or_default(), false);
                    return Ok(json!(true));
                }
                "removeProfileSection" => {
                    if let Some(ids) = SECTIONS.lock().unwrap_or_else(|e| e.into_inner()).get_mut(owner) {
                        ids.remove(id);
                    }
                    return Ok(json!(profile_sections::remove(&scoped, false)));
                }
                "profileSectionResult" => return Ok(json!(profile_sections::accept(owner, payload))),
                "messageAccessoryResult" => {
                    return Ok(json!(message_accessories::accept(
                        message_accessories::ACCESSORY,
                        owner,
                        payload
                    )));
                }
                _ => {}
            }
            if !extensions::VALID_SLOTS.contains(&slot) {
                return Err("invalid extension slot".into());
            }
            let id = if slot == "message_accessory" {
                scoped.as_str()
            } else {
                id
            };
            return match action.as_str() {
                "setHidden" => {
                    if !extensions::all_entries()
                        .iter()
                        .any(|e| e.owner == owner && e.slot == slot && e.id == id)
                    {
                        return Ok(json!(false));
                    }
                    extensions::set_hidden(
                        slot,
                        owner,
                        id,
                        payload["hidden"].as_bool().ok_or("expected a visibility flag")?,
                    );
                    Ok(json!(true))
                }
                "list" => {
                    let mut entries = extensions::list(Some(slot), Some(target));
                    if let Some(rows) = entries.as_array_mut() {
                        rows.retain(|row| row["owner"] == owner);
                        if slot == "message_accessory" {
                            let prefix = format!("{}:{owner}:", owner.len());
                            for row in rows {
                                if let Some(id) = row["id"].as_str().and_then(|s| s.strip_prefix(&prefix)) {
                                    row["id"] = json!(id);
                                }
                            }
                        }
                    }
                    Ok(entries)
                }
                "register" | "update" if payload["meta"].is_object() => {
                    let meta = payload["meta"].clone();
                    let entries = extensions::all_entries();
                    if action == "update" {
                        let Some(existing) = entries
                            .iter()
                            .find(|e| e.owner == owner && e.slot == slot && e.target == target && e.id == id)
                        else {
                            return Ok(json!(false));
                        };
                        let mut merged = existing.meta.clone();
                        if let (Some(dst), Some(src)) = (merged.as_object_mut(), meta.as_object()) {
                            dst.extend(src.clone());
                        }
                        if merged.to_string().len() > 128 << 10 {
                            return Err("extension metadata limit reached".into());
                        }
                        return Ok(json!(extensions::update(owner, slot, target, id, meta)));
                    }
                    if entries.iter().filter(|e| e.owner == owner).count() >= 256
                        && !entries
                            .iter()
                            .any(|e| e.owner == owner && e.slot == slot && e.target == target && e.id == id)
                    {
                        return Err("extension limit reached".into());
                    }
                    extensions::register(owner, slot, target, id, meta)?;
                    Ok(json!(true))
                }
                "unregister" => Ok(json!(extensions::unregister(owner, slot, target, id))),
                _ => Err("invalid extension operation".into()),
            };
        }
        ("host.styleOp", [Value::String(action), Value::String(raw)]) if raw.len() <= 256 << 10 => {
            let payload: Value = serde_json::from_str(raw).map_err(|_| "invalid style request")?;
            let id = payload["id"].as_str().unwrap_or_default().trim();
            if id.is_empty() || id.len() > 128 || id.chars().any(char::is_control) {
                return Err("invalid style id".into());
            }
            let ok = match action.as_str() {
                "register" => {
                    let css = payload["css"].as_str().ok_or("missing stylesheet")?;
                    if css.len() > 128 << 10 {
                        return Err("stylesheet too large".into());
                    }
                    let list = styles::list_styles();
                    let others = list
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|style| style["owner"] == owner && style["id"] != id);
                    if others.count() >= 32 {
                        return Err("plugin style limit exceeded".into());
                    }
                    styles::register_style(owner, id, css)?;
                    true
                }
                "unregister" => styles::unregister_style(owner, id),
                "setEnabled" => {
                    styles::set_style_enabled(owner, id, payload["enabled"].as_bool().ok_or("missing enabled flag")?)
                }
                _ => return Err("unsupported style operation".into()),
            };
            return Ok(Value::String(json!({"ok":ok}).to_string()));
        }
        ("equicord.audio.soundpacks", []) => return Ok(json!(audio_player::soundpacks())),
        ("equicord.stores.activeChannelId", []) => {
            let id = extensions::live_context().channel_id;
            return Ok(json!((id != 0).then(|| id.to_string())));
        }
        ("equicord.stores.windowFocused", []) => return Ok(json!(notifications::card::focused())),
        _ => {}
    }

    let op = method
        .strip_prefix("equicord.stores.")
        .ok_or("unsupported host request")?;
    let mut extra = String::new();
    let (query, arg) = match (op, args) {
        ("message", [Value::String(channel), Value::String(message)]) if valid_id(channel) && valid_id(message) => {
            extra.clone_from(message);
            (op, channel.as_str())
        }
        ("messages", [Value::String(channel), rest @ ..]) if valid_id(channel) => {
            let limit = match rest {
                [] => 50,
                [n] => n.as_u64().ok_or("invalid message limit")?.min(100),
                _ => return Err("invalid message query".into()),
            };
            extra = limit.to_string();
            (op, channel.as_str())
        }
        ("me" | "status" | "guilds" | "channels" | "cachedDmSummaries", []) | ("channels", [Value::Null]) => (op, ""),
        ("friends", []) => ("relationships", "1"),
        ("blocked", []) => ("relationships", "2"),
        (
            "user" | "guild" | "channel" | "channels" | "relationship" | "voiceState" | "voiceChannelUsers"
            | "presence",
            [Value::String(id)],
        ) if valid_id(id) => (op, id.as_str()),
        _ => return Err("unsupported store request".into()),
    };
    let raw = state::query_json(query, arg, &extra);
    if raw.len() > 4 << 20 {
        return Err("store response too large".into());
    }
    let mut value: Value = serde_json::from_str(&raw).map_err(|_| "invalid store response")?;
    let records = match &mut value {
        Value::Array(records) => records.as_mut_slice(),
        other => std::slice::from_mut(other),
    };
    for record in records {
        let Some(fields) = record.as_object_mut() else { continue };
        let allowed: &[&str] = match query {
            "message" | "messages" => &[
                "id",
                "channel_id",
                "guild_id",
                "author",
                "content",
                "timestamp",
                "edited_timestamp",
                "attachments",
                "embeds",
                "mentions",
                "flags",
                "type",
                "message_reference",
            ],
            "cachedDmSummaries" => &["channel_id", "id", "authorId", "hasQuestion", "isBot", "group"],
            "me" | "user" => &[
                "id",
                "username",
                "global_name",
                "avatar",
                "discriminator",
                "bot",
                "flags",
                "public_flags",
                "banner",
                "accent_color",
            ],
            "guild" | "guilds" => &[
                "id",
                "name",
                "icon",
                "owner_id",
                "channel_ids",
                "features",
                "member_count",
            ],
            "channel" | "channels" => &[
                "id",
                "guild_id",
                "name",
                "parent_id",
                "type",
                "position",
                "flags",
                "nsfw",
            ],
            "relationship" | "relationships" => &["id", "type", "nickname"],
            "voiceState" | "voiceChannelUsers" => &[
                "user_id",
                "guild_id",
                "channel_id",
                "mute",
                "deaf",
                "self_mute",
                "self_deaf",
                "self_video",
                "self_stream",
                "suppress",
            ],
            _ => &["user_id", "status", "activities"],
        };
        fields.retain(|key, _| allowed.contains(&key.as_str()));
        if let Some(Value::Array(activities)) = fields.get_mut("activities") {
            for activity in activities {
                if let Some(obj) = activity.as_object_mut() {
                    obj.retain(|key, _| {
                        matches!(
                            key.as_str(),
                            "name" | "type" | "application_id" | "state" | "details" | "created_at"
                        )
                    });
                }
            }
        }
    }
    Ok(value)
}

pub(super) fn release(owner: &str) {
    #[cfg(windows)]
    super::super::TOOLBOX
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(owner);
    crate::api::local_net::clear_owner(owner);
    audio_player::clear_owner(owner);
    if !crate::plugin_api::surface_classes::release(owner).is_empty() {
        crate::plugin_api::surface_classes::redraw();
    }
    styles::clear_owner(owner);
    extensions::clear_owner(owner);
    SECTIONS.lock().unwrap_or_else(|e| e.into_inner()).remove(owner);
    crate::plugin_api::profile_sections::clear_owner(owner);
}

#[cfg(test)]
#[test]
fn cached_message_reads_and_local_edits() {
    let _lock = crate::api::settings_model::tests::LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let channel = "123456789012345678";
    let id = "234567890123456789";
    state::reset();
    state::ingest(
        "MESSAGE_CREATE",
        &json!({"id":id, "channel_id":channel, "content":"old", "nonce":"private"}).to_string(),
    );
    let args = [json!(channel), json!(id)];
    let msg = call("Test", "equicord.stores.message", &args).unwrap();
    assert_eq!(msg["content"], "old");
    assert!(msg.get("nonce").is_none());
    assert_eq!(
        call(
            "Test",
            "equicord.messages.updateMessage",
            &[json!(channel), json!(id), json!({"content":"local"})]
        )
        .unwrap(),
        true
    );
    let recent = call("Test", "equicord.stores.messages", &[json!(channel), json!(1)]).unwrap();
    assert_eq!(recent[0]["content"], "local");
    assert!(call("Test", "equicord.stores.message", &[json!(channel), json!("invalid")]).is_err());
    state::reset();
}
