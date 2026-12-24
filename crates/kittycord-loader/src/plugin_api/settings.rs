use std::collections::{BTreeSet, HashSet};

use serde_json::{Value, json};

use crate::api::settings_model::{self, CLOUD_KEYS, CORE_KEYS, Literal, TEXT_LIMIT, TOGGLES};
use crate::plugins;

pub const CHANGE_EVENT: &str = "equicord:setting";

fn core_keys() -> impl Iterator<Item = (&'static str, Literal)> {
    TOGGLES
        .iter()
        .map(|toggle| (toggle.key, Literal::Bool(toggle.default)))
        .chain(CORE_KEYS)
        .chain(CLOUD_KEYS)
}

const UI_ELEMENTS: [&str; 2] = ["chatBarButtons", "messagePopoverButtons"];

// An object at such a path holds more settings, anywhere else it is one value.
fn is_node(path: &str) -> bool {
    matches!(path, "plugins" | "notifications" | "cloud" | "uiElements")
        || path.starts_with("uiElements.") && !path.ends_with(".enabled")
        || path.starts_with("plugins.") && path.matches('.').count() == 1 && path != "plugins.favorites"
}

// The declared plugin settings and every other setting of the import, or of the store, so both carry what this build
// does not declare.
pub fn plugin_keys(import: Option<&Value>) -> Vec<(String, Literal)> {
    let mut keys = plugins::setting_keys();
    let found: Vec<String> = match import {
        Some(json) => {
            let mut found = Vec::new();
            // A raw settings.json has no "settings" around it.
            let root = json.get("settings").or_else(|| json.get("plugins").map(|_| json));
            let mut nodes: Vec<(String, &Value)> = root.map(|root| (String::new(), root)).into_iter().collect();
            while let Some((path, node)) = nodes.pop() {
                let children = node.as_object().into_iter().flatten();
                for (name, value) in children.filter(|(name, _)| !name.contains('.')) {
                    let path = match path.is_empty() {
                        true => name.clone(),
                        false => format!("{path}.{name}"),
                    };
                    match is_node(&path) {
                        true => nodes.push((path, value)),
                        false => found.push(path),
                    }
                }
            }
            found
        }
        None => settings_model::with_read(|values| values.keys().cloned().collect()),
    };
    let known: HashSet<String> = core_keys()
        .map(|(key, _)| key.to_owned())
        .chain(keys.iter().map(|(key, _)| key.clone()))
        .collect();
    keys.extend(
        found
            .into_iter()
            .filter(|key| !known.contains(key))
            .map(|key| (key, Literal::Custom("null"))),
    );
    keys
}

fn stored_children(path: &str) -> BTreeSet<String> {
    let prefix = if path.is_empty() {
        String::new()
    } else {
        format!("{path}.")
    };
    settings_model::with_read(|values| {
        values
            .keys()
            .filter_map(|key| key.strip_prefix(&prefix)?.split('.').next())
            .map(str::to_owned)
            .collect()
    })
}

fn children(path: &str) -> BTreeSet<String> {
    let mut children = stored_children(path);
    let prefix = if path.is_empty() {
        String::new()
    } else {
        format!("{path}.")
    };
    children.extend(
        core_keys()
            .filter_map(|(key, _)| key.strip_prefix(&prefix)?.split('.').next())
            .map(str::to_owned),
    );
    if path.is_empty() {
        children.extend(["plugins".to_owned(), "uiElements".to_owned()]);
    } else if path == "uiElements" {
        children.extend(UI_ELEMENTS.map(str::to_owned));
    } else if path == "plugins" {
        children.extend(plugins::all().iter().map(|plugin| plugin.name.to_owned()));
    } else if let Some(name) = path.strip_prefix("plugins.")
        && let Some(plugin) = plugins::all().into_iter().find(|plugin| plugin.name == name)
    {
        children.insert("enabled".to_owned());
        children.extend(
            plugin
                .settings
                .iter()
                .filter(|setting| !matches!(setting.default, Literal::Component(None)))
                .filter_map(|setting| setting.key.strip_prefix(&prefix))
                .map(str::to_owned),
        );
    }
    children
}

fn get(path: &str) -> Value {
    if let Some(value) = settings_model::value(path) {
        return json!({ "value": value });
    }
    if let Some((_, default)) = core_keys().find(|(key, _)| *key == path) {
        return json!({ "value": default.value() });
    }
    if let Some((name, key)) = path.strip_prefix("plugins.").and_then(|rest| rest.split_once('.'))
        && let Some(plugin) = plugins::all().into_iter().find(|plugin| plugin.name == name)
    {
        if key == "enabled" {
            return json!({ "value": plugin.enabled() });
        }
        if let Some(setting) = plugin.settings.iter().find(|setting| setting.key == path) {
            return json!({ "value": setting.default.value() });
        }
    }
    let empty_node = path
        .strip_prefix("uiElements.")
        .is_some_and(|kind| UI_ELEMENTS.contains(&kind));
    json!({ "node": empty_node || !children(path).is_empty() })
}

fn delete(path: &str, quiet: bool) {
    let under = format!("{path}.");
    let keys: Vec<String> = settings_model::with_read(|values| {
        values
            .keys()
            .filter(|key| *key == path || key.starts_with(&under))
            .cloned()
            .collect()
    });
    for key in keys {
        match quiet {
            true => settings_model::write_quiet(&key, None),
            false => settings_model::remove(&key),
        }
    }
}

fn set(path: &str, value: &Value, quiet: bool) -> Result<(), String> {
    let plugin_path = path.strip_prefix("plugins.").and_then(|rest| rest.split_once('.'));
    if is_node(path)
        && let Some(object) = value.as_object()
    {
        // An assigned object replaces what was there.
        for child in stored_children(path)
            .into_iter()
            .filter(|child| !object.contains_key(child))
        {
            delete(&format!("{path}.{child}"), quiet);
        }
        return object
            .iter()
            .try_for_each(|(key, value)| set(&format!("{path}.{key}"), value, quiet));
    }
    let fits = match plugin_path {
        Some((_, "enabled")) => value.is_boolean(),
        Some((name, _)) => plugins::all()
            .into_iter()
            .find(|plugin| plugin.name == name)
            .and_then(|plugin| plugin.settings.iter().find(|setting| setting.key == path))
            .is_none_or(|setting| setting.accepts(value)),
        None => core_keys()
            .find(|(key, _)| *key == path)
            .is_none_or(|(_, default)| default.accepts(value)),
    };
    if !fits || value.to_string().len() > TEXT_LIMIT {
        return Err(format!("{path} does not take that value"));
    }
    match quiet {
        true => settings_model::write_quiet(path, Some(value.clone())),
        false => settings_model::put(path, value.clone()),
    }
    Ok(())
}

pub fn dispatch(op: &str, payload: &Value) -> Result<Value, String> {
    let path = payload["path"].as_str().unwrap_or_default();
    let quiet = payload["quiet"] == true;
    match op {
        "get" => Ok(get(path)),
        "set" => set(path, &payload["value"], quiet).map(|()| Value::Null),
        "delete" => {
            delete(path, quiet);
            Ok(Value::Null)
        }
        "move" => {
            let to = payload["value"].as_str().ok_or("move expects a target path")?;
            if let Some(value) = settings_model::value(path)
                && set(to, &value, false).is_ok()
            {
                settings_model::remove(path);
            }
            Ok(Value::Null)
        }
        "keys" => Ok(json!({ "value": children(path) })),
        "stored" => Ok(json!({ "value": stored_children(path) })),
        _ => Err(format!("unknown settings op: {op}")),
    }
}
