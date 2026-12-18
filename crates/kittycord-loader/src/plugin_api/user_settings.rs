// Cached Discord user settings populated from Gateway READY / USER_SETTINGS_UPDATE
// / USER_SETTINGS_PROTO_UPDATE, mirroring original Equicord's @api/UserSettings.

use std::sync::RwLock;

use serde_json::{Map, Value};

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
            if let Some(proto) = data
                .get("settings")
                .and_then(|v| v.get("proto"))
                .and_then(Value::as_str)
                .or_else(|| data.get("proto").and_then(Value::as_str))
            {
                with_mut(|s| {
                    s.proto = Some(proto.to_owned());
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

#[cfg(test)]
pub fn reset() {
    if let Ok(mut guard) = STATE.write() {
        *guard = None;
    }
}
