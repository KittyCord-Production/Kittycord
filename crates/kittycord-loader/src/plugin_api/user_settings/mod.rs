// Cached Discord user settings populated from Gateway READY / USER_SETTINGS_UPDATE
// / USER_SETTINGS_PROTO_UPDATE, mirroring original Equicord's @api/UserSettings.

mod proto;

use std::sync::RwLock;

use serde_json::{Map, Value, json};

use crate::api::local_net::base64_encode;
use crate::bridge::b64_decode;

#[derive(Default)]
struct UserSettingsState {
    settings: Map<String, Value>,
    proto: Option<String>,
}

static STATE: RwLock<Option<UserSettingsState>> = RwLock::new(None);

fn with_mut(f: impl FnOnce(&mut UserSettingsState)) {
    if let Ok(mut guard) = STATE.write() {
        let state = guard.get_or_insert_with(UserSettingsState::default);
        f(state);
    }
}

pub fn ingest(event: &str, data: &Value) {
    match event {
        "READY" => {
            with_mut(|s| {
                if let Some(obj) = data.get("user_settings").and_then(Value::as_object) {
                    s.settings = obj.clone();
                }
                if let Some(proto) = data.get("user_settings_proto").and_then(Value::as_str) {
                    s.proto = Some(proto.to_owned());
                }
            });
        }
        "USER_SETTINGS_UPDATE" => {
            if let Some(obj) = data.as_object() {
                with_mut(|s| {
                    for (k, v) in obj {
                        s.settings.insert(k.clone(), v.clone());
                    }
                });
            }
        }
        "USER_SETTINGS_PROTO_UPDATE" => {
            let settings = data.get("settings").unwrap_or(data);
            if settings.get("type").and_then(Value::as_u64).is_some_and(|t| t != 1) {
                return;
            }
            if let Some(proto) = settings.get("proto").and_then(Value::as_str) {
                with_mut(|s| {
                    let merged = data["partial"]
                        .as_bool()
                        .unwrap_or_default()
                        .then(|| proto::merge(&b64_decode(s.proto.as_deref().unwrap_or_default()), &b64_decode(proto)))
                        .flatten();
                    s.proto = Some(merged.map_or_else(|| proto.to_owned(), |bytes| base64_encode(&bytes)));
                });
            }
        }
        _ => {}
    }
}

pub fn apply_local_patch(patch: &Value) {
    if let Some(obj) = patch.as_object() {
        with_mut(|s| {
            for (k, v) in obj {
                s.settings.insert(k.clone(), v.clone());
            }
        });
    }
}

pub fn get(key: &str) -> Value {
    STATE
        .read()
        .ok()
        .and_then(|g| g.as_ref().and_then(|s| s.settings.get(key).cloned()))
        .unwrap_or(Value::Null)
}

pub fn get_all() -> Value {
    let map = STATE
        .read()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.settings.clone()))
        .unwrap_or_default();
    Value::Object(map)
}

pub fn get_proto() -> Value {
    STATE
        .read()
        .ok()
        .and_then(|g| g.as_ref().and_then(|s| s.proto.clone()))
        .map(Value::String)
        .unwrap_or(Value::Null)
}

pub fn definitions() -> Value {
    Value::Array(proto::list())
}

pub fn get_setting(group: &str, name: &str) -> Value {
    let proto = get_proto();
    proto::get(&b64_decode(proto.as_str().unwrap_or_default()), group, name).unwrap_or_default()
}

pub fn update_setting(group: &str, name: &str, value: &Value) -> Value {
    let mut result = json!({ "error": "User settings are not loaded yet" });
    with_mut(|s| {
        let Some(proto) = &s.proto else { return };
        let Some((next, patch)) = proto::set(&b64_decode(proto), group, name, value) else {
            result = json!({ "error": format!("Unknown user setting {group}.{name}") });
            return;
        };
        result = json!({ "settings": base64_encode(&patch) });
        s.proto = Some(base64_encode(&next));
    });
    result
}

#[cfg(test)]
pub fn reset() {
    if let Ok(mut guard) = STATE.write() {
        *guard = None;
    }
}
