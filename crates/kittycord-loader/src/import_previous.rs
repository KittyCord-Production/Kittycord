use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Map, Value, json};

use crate::api::settings_model;

const MARKER: &str = "import-previous-version.done";
const DEFAULTS_MARKER: &str = "import-previous-defaults.done";
const PENDING: &str = "import-pending.json";
const OLD_FORMAT: &str = "old format not compatible with the new plugin";

struct LegacyNames {
    env: &'static str,
    dir: &'static str,
    channel_dir: &'static str,
    channel_prefix: &'static str,
    #[cfg(windows)]
    local_dir: &'static str,
    #[cfg(windows)]
    fallback_dir: &'static str,
    #[cfg(windows)]
    local_appdata: &'static str,
    #[cfg(target_os = "linux")]
    xdg_data_home: &'static str,
    #[cfg(not(windows))]
    libdiscord_data_dir: &'static str,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    home: &'static str,
    #[cfg(target_os = "linux")]
    linux_data_dir: &'static str,
    #[cfg(target_os = "macos")]
    macos_data_dir: &'static str,
}

const LEGACY: LegacyNames = LegacyNames {
    env: "PHOENIX_HOME",
    dir: "sunbird",
    channel_dir: "phoenix",
    channel_prefix: "phoenix-",
    #[cfg(windows)]
    local_dir: "Discord-PhoenixData",
    #[cfg(windows)]
    fallback_dir: "DiscordPhoenix",
    #[cfg(windows)]
    local_appdata: "LOCALAPPDATA",
    #[cfg(target_os = "linux")]
    xdg_data_home: "XDG_DATA_HOME",
    #[cfg(not(windows))]
    libdiscord_data_dir: "LIBDISCORD_DATA_DIR",
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    home: "HOME",
    #[cfg(target_os = "linux")]
    linux_data_dir: "discord-phoenix",
    #[cfg(target_os = "macos")]
    macos_data_dir: "libdiscord",
};

const OLD_PLUGINS: &[&str] = &[
    "always-expand-roles",
    "always-super",
    "anonymise-file-names",
    "anti-move",
    "anti-ping",
    "better-role-context",
    "bigger-stream-preview",
    "block-keywords",
    "blur-nsfw",
    "bookmarks",
    "canary",
    "clear-urls",
    "client-side-block",
    "collapse-channels",
    "command-studio",
    "copy-emoji",
    "copy-user-urls",
    "ctrl-enter-send",
    "dearrow",
    "desktop-themes",
    "disable-call-idle",
    "disguise",
    "double-click-voice-channel",
    "emoji-spam",
    "example",
    "fake-nitro",
    "fake-voice",
    "favorite-anything",
    "find-reply",
    "fix-embeds",
    "follow-majority",
    "font-changer",
    "friend-invites",
    "game-activity-toggle",
    "ghost-typing",
    "gif-names",
    "gif-paste",
    "gif-provider-switcher",
    "gif-shuffle",
    "global-badges",
    "hide-composer-buttons",
    "icon-export",
    "ignore-calls",
    "in-role",
    "invite-friend",
    "invite-leaderboard",
    "jump-to",
    "keyword-notify",
    "kitty-search",
    "kittycord-badges",
    "kittycord-studio",
    "mass-mover",
    "member-count",
    "message-latency",
    "message-logger",
    "message-tags",
    "modes",
    "more-quick-reactions",
    "move-to-me",
    "mutual-group-dms",
    "native-titlebar",
    "new-guild-settings",
    "no-accidental-calls",
    "no-ads",
    "no-animations",
    "no-blocked-messages",
    "no-f1",
    "no-haptics",
    "no-pending-count",
    "no-profile-themes",
    "no-reply-mention",
    "no-telemetry",
    "notification-volume",
    "permissions-viewer",
    "pin-icon",
    "platform-indicators",
    "profile-media",
    "questify",
    "quick-delete",
    "read-all",
    "relationship-notifier",
    "reminders",
    "reverse-image-search",
    "reviewdb",
    "scheduled-messages",
    "scroll-speed-fix",
    "send-and-forget",
    "send-timestamps",
    "server-info",
    "server-list-indicators",
    "session-notifier",
    "show-me-your-name",
    "show-timeout-duration",
    "signature",
    "silent-message-toggle",
    "silent-typing",
    "split-large-messages",
    "spoiler-mode",
    "spotify-share",
    "spotify-tweaks",
    "status-watch",
    "taptap",
    "text-replace",
    "timezones",
    "translate",
    "typing-indicator",
    "unsuppress-embeds",
    "user-tags",
    "valid-user",
    "view-icons",
    "view-raw",
    "voice-channel-info",
    "voice-indicator",
    "voice-log",
];

const OLD_DEFAULT_OFF: &[&str] = &[
    "canary",
    "collapse-channels",
    "example",
    "fake-voice",
    "follow-majority",
    "ghost-typing",
    "mass-mover",
    "modes",
    "no-accidental-calls",
    "no-haptics",
    "split-large-messages",
];

const ALIASES: &[(&str, &str)] = &[
    ("copy-emoji", "CopyEmojiMarkdown"),
    ("double-click-voice-channel", "VoiceChatDoubleClick"),
    ("font-changer", "FontLoader"),
    ("read-all", "ReadAllNotificationsButton"),
    ("session-notifier", "BetterSessions"),
    ("spotify-share", "SpotifyShareCommands"),
    ("voice-indicator", "UserVoiceShow"),
    ("voice-log", "VoiceChannelLog"),
];

const EXCLUDED_STORAGE: &[&str] = &["global-badges", "kittycord-badges"];

static PENDING_ACTIVE: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug)]
pub(crate) struct BundledPlugin {
    pub name: String,
    pub required: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct OldChoices {
    disabled: BTreeSet<String>,
    enabled: BTreeSet<String>,
    settings: BTreeMap<String, BTreeMap<String, Value>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Summary {
    enabled_flags: usize,
    settings: usize,
    storage_imported: usize,
    storage_skipped: usize,
    unmatched: Vec<String>,
    skipped_storage: BTreeMap<String, String>,
    choices_missing: bool,
    error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct DefaultsSummary {
    enabled: Vec<String>,
    skipped: BTreeMap<String, String>,
    error: Option<String>,
}

fn normalize_name(name: &str) -> String {
    name.chars()
        .filter(|character| character.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn parse_old(text: &str) -> Result<OldChoices, String> {
    let value: Value = serde_json::from_str(text).map_err(|err| err.to_string())?;
    let object = value
        .as_object()
        .ok_or_else(|| "the file is not a JSON object".to_owned())?;
    let read_list = |key: &str| -> Result<BTreeSet<String>, String> {
        match object.get(key) {
            None | Some(Value::Null) => Ok(BTreeSet::new()),
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| format!("{key} holds a value that is not text"))
                })
                .collect(),
            Some(_) => Err(format!("{key} is not a list")),
        }
    };
    let settings = match object.get("settings") {
        None | Some(Value::Null) => BTreeMap::new(),
        Some(Value::Object(entries)) => entries
            .iter()
            .map(|(name, entry)| {
                let values = entry
                    .as_object()
                    .ok_or_else(|| format!("settings.{name} is not an object"))?;
                Ok((name.clone(), values.clone().into_iter().collect()))
            })
            .collect::<Result<_, String>>()?,
        Some(_) => return Err("settings is not an object".to_owned()),
    };
    Ok(OldChoices {
        disabled: read_list("disabled")?,
        enabled: read_list("enabled")?,
        settings,
    })
}

fn mapping(bundled: &[BundledPlugin]) -> BTreeMap<String, String> {
    let normalized: BTreeMap<String, &str> = bundled
        .iter()
        .map(|plugin| (normalize_name(&plugin.name), plugin.name.as_str()))
        .collect();
    let names: BTreeSet<&str> = bundled.iter().map(|plugin| plugin.name.as_str()).collect();
    let mut map = BTreeMap::new();
    for old in OLD_PLUGINS {
        if let Some(new) = normalized.get(&normalize_name(old)) {
            map.insert((*old).to_owned(), (*new).to_owned());
            continue;
        }
        if let Some((_, target)) = ALIASES.iter().find(|(name, _)| name == old)
            && names.contains(target)
        {
            map.insert((*old).to_owned(), (*target).to_owned());
        }
    }
    map
}

fn unmatched_names(old: &OldChoices, mapping: &BTreeMap<String, String>) -> Vec<String> {
    let mut unmatched: BTreeSet<String> = OLD_PLUGINS
        .iter()
        .filter(|name| !mapping.contains_key(**name))
        .map(|name| (*name).to_owned())
        .collect();
    for name in old.disabled.iter().chain(&old.enabled).chain(old.settings.keys()) {
        if !mapping.contains_key(name) {
            unmatched.insert(name.clone());
        }
    }
    unmatched.into_iter().collect()
}

fn plan_enabled(
    old: &OldChoices,
    mapping: &BTreeMap<String, String>,
    required: &BTreeSet<String>,
    existing: &BTreeMap<String, Value>,
) -> BTreeMap<String, bool> {
    let mut flags = BTreeMap::new();
    for name in &old.disabled {
        let Some(new) = mapping.get(name) else { continue };
        if required.contains(new) {
            continue;
        }
        let key = format!("plugins.{new}.enabled");
        if !existing.contains_key(&key) {
            flags.insert(key, false);
        }
    }
    for name in &old.enabled {
        let Some(new) = mapping.get(name) else { continue };
        if required.contains(new) {
            continue;
        }
        let key = format!("plugins.{new}.enabled");
        if !existing.contains_key(&key) && !flags.contains_key(&key) {
            flags.insert(key, true);
        }
    }
    flags
}

fn plan_pending(old: &OldChoices, mapping: &BTreeMap<String, String>) -> BTreeMap<String, BTreeMap<String, Value>> {
    let mut pending: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
    for (old_name, values) in &old.settings {
        let Some(new_name) = mapping.get(old_name) else {
            continue;
        };
        for (key, value) in values {
            // The previous kittycord-badges had customBadges and dmTag, never memberTag, so a value under that name
            // was not a choice about the member list tag.
            if old_name == "kittycord-badges" && normalize_name(key) == "membertag" {
                continue;
            }
            pending
                .entry(new_name.clone())
                .or_default()
                .entry(key.clone())
                .or_insert_with(|| value.clone());
        }
    }
    pending
}

fn pending_plan(
    plugin: &str,
    defined: &Value,
    existing: &BTreeMap<String, Value>,
    candidates: &BTreeMap<String, Value>,
) -> BTreeMap<String, Value> {
    let defs: &[Value] = defined.as_array().map(Vec::as_slice).unwrap_or(&[]);
    let mut values = existing.clone();
    let mut writes = BTreeMap::new();
    for (old_key, value) in candidates {
        let normalized = normalize_name(old_key);
        if normalized == "enabled" {
            continue;
        }
        let Some(def) = defs
            .iter()
            .find(|def| def["key"].as_str().is_some_and(|key| normalize_name(key) == normalized))
        else {
            continue;
        };
        let Some(key) = def["key"].as_str() else { continue };
        if normalize_name(key) == "enabled" {
            continue;
        }
        let full_key = format!("plugins.{plugin}.{key}");
        if values.contains_key(&full_key) || !crate::bridge::fits_pending(def, value) {
            continue;
        }
        values.insert(full_key.clone(), value.clone());
        writes.insert(full_key, value.clone());
    }
    writes
}

fn id_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) if number.as_u64().is_some() => Some(number.to_string()),
        _ => None,
    }
}

fn nullable_id(value: Option<&Value>) -> Option<Value> {
    match value {
        None | Some(Value::Null) => Some(Value::Null),
        Some(other) => id_text(other).map(Value::String),
    }
}

fn string_field(object: &Map<String, Value>, key: &str) -> Result<Value, &'static str> {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(|text| Value::String(text.to_owned()))
        .ok_or(OLD_FORMAT)
}

fn nullable_string_field(object: &Map<String, Value>, key: &str) -> Result<Value, &'static str> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(Value::Null),
        Some(Value::String(text)) if !text.is_empty() => Ok(Value::String(text.clone())),
        _ => Err(OLD_FORMAT),
    }
}

fn stored_ids(value: &Value) -> Result<Value, &'static str> {
    let items = value.as_array().ok_or(OLD_FORMAT)?;
    items
        .iter()
        .map(|item| id_text(item).map(Value::String).ok_or(OLD_FORMAT))
        .collect::<Result<Vec<_>, _>>()
        .map(Value::Array)
}

fn convert_message_record(object: &Map<String, Value>) -> Result<Value, &'static str> {
    let id = object.get("id").and_then(id_text).ok_or(OLD_FORMAT)?;
    let channel = object.get("channel").and_then(id_text).ok_or(OLD_FORMAT)?;
    let guild = nullable_id(object.get("guild")).ok_or(OLD_FORMAT)?;
    let author = string_field(object, "author")?;
    let preview = string_field(object, "preview")?;
    Ok(json!({
        "id": id,
        "channel": channel,
        "guild": guild,
        "author": author,
        "preview": preview,
    }))
}

fn convert_storage(old_name: &str, value: &Value) -> Result<Value, &'static str> {
    let root = value.as_object().ok_or(OLD_FORMAT)?;
    match old_name {
        "status-watch" => {
            let items = root.get("watched").and_then(Value::as_array).ok_or(OLD_FORMAT)?;
            let mut watched = Vec::with_capacity(items.len());
            for item in items {
                let object = item.as_object().ok_or(OLD_FORMAT)?;
                let id = object.get("id").and_then(id_text).ok_or(OLD_FORMAT)?;
                let name = match object.get("name") {
                    None | Some(Value::Null) => Value::Null,
                    Some(Value::String(text)) => Value::String(text.clone()),
                    Some(_) => return Err(OLD_FORMAT),
                };
                watched.push(json!({ "id": id, "name": name }));
            }
            Ok(json!({ "watched": watched }))
        }
        "user-tags" => {
            let ranks = root.get("ranks").and_then(Value::as_object).ok_or(OLD_FORMAT)?;
            let mut out = Map::new();
            for (key, roles) in ranks {
                out.insert(key.clone(), stored_ids(roles)?);
            }
            Ok(json!({ "ranks": out }))
        }
        "message-tags" => {
            let items = root.get("tagged").and_then(Value::as_array).ok_or(OLD_FORMAT)?;
            let mut tagged = Vec::with_capacity(items.len());
            for item in items {
                let object = item.as_object().ok_or(OLD_FORMAT)?;
                let mut record = convert_message_record(object)?;
                let tags = object.get("tags").and_then(Value::as_array).ok_or(OLD_FORMAT)?;
                let tags: Vec<Value> = tags
                    .iter()
                    .map(|tag| {
                        tag.as_str()
                            .map(|text| Value::String(text.to_owned()))
                            .ok_or(OLD_FORMAT)
                    })
                    .collect::<Result<_, _>>()?;
                record["tags"] = Value::Array(tags);
                tagged.push(record);
            }
            Ok(json!({ "tagged": tagged }))
        }
        "reminders" => {
            let items = root.get("reminders").and_then(Value::as_array).ok_or(OLD_FORMAT)?;
            let mut reminders = Vec::with_capacity(items.len());
            for item in items {
                let object = item.as_object().ok_or(OLD_FORMAT)?;
                let mut record = convert_message_record(object)?;
                let due = object.get("due").filter(|due| due.is_number()).ok_or(OLD_FORMAT)?;
                record["due"] = due.clone();
                reminders.push(record);
            }
            Ok(json!({ "reminders": reminders }))
        }
        "bookmarks" => {
            let mut out = Map::new();
            if let Some(items) = root.get("bookmarks") {
                let items = items.as_array().ok_or(OLD_FORMAT)?;
                let mut bookmarks = Vec::with_capacity(items.len());
                for item in items {
                    let object = item.as_object().ok_or(OLD_FORMAT)?;
                    let mut record = convert_message_record(object)?;
                    let saved = object
                        .get("saved")
                        .filter(|saved| saved.is_number())
                        .ok_or(OLD_FORMAT)?;
                    record["saved"] = saved.clone();
                    record["folder"] = nullable_string_field(object, "folder")?;
                    bookmarks.push(record);
                }
                out.insert("bookmarks".to_owned(), Value::Array(bookmarks));
            }
            if let Some(folders) = root.get("folders") {
                let folders = folders.as_array().ok_or(OLD_FORMAT)?;
                let folders: Vec<Value> = folders
                    .iter()
                    .map(|folder| {
                        folder
                            .as_str()
                            .map(|text| Value::String(text.to_owned()))
                            .ok_or(OLD_FORMAT)
                    })
                    .collect::<Result<_, _>>()?;
                out.insert("folders".to_owned(), Value::Array(folders));
            }
            if out.is_empty() {
                return Err(OLD_FORMAT);
            }
            Ok(Value::Object(out))
        }
        "spoiler-mode" => {
            let on = match root.get("enabled") {
                Some(Value::Bool(on)) => *on,
                Some(Value::String(text)) if text == "true" => true,
                Some(Value::String(text)) if text == "false" => false,
                _ => return Err(OLD_FORMAT),
            };
            Ok(json!({ "enabled": if on { "true" } else { "false" } }))
        }
        "anti-ping" => {
            let mut out = Map::new();
            for key in ["servers", "silencedUsers"] {
                if let Some(list) = root.get(key) {
                    out.insert(key.to_owned(), stored_ids(list)?);
                }
            }
            if out.is_empty() {
                return Err(OLD_FORMAT);
            }
            Ok(Value::Object(out))
        }
        "collapse-channels" => {
            let collapsed = match root.get("collapsed") {
                Some(Value::Bool(value)) => *value,
                Some(Value::String(text)) if text == "true" => true,
                Some(Value::String(text)) if text == "false" => false,
                _ => return Err(OLD_FORMAT),
            };
            Ok(json!({ "collapsed": collapsed }))
        }
        "gif-provider-switcher" => {
            let picked = root.get("picked").and_then(Value::as_str).ok_or(OLD_FORMAT)?;
            let provider = match picked {
                "Tenor" | "tenor" => "tenor",
                "Giphy" | "giphy" => "giphy",
                "Klipy" | "klipy" => "klipy",
                _ => return Err(OLD_FORMAT),
            };
            Ok(json!({ "provider": [provider] }))
        }
        _ => Err(OLD_FORMAT),
    }
}

fn write_json(path: &Path, value: &Value) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let bytes = serde_json::to_vec(value)?;
    if let Err(err) = std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

fn marker_json(summary: &Summary) -> Value {
    let mut map = Map::new();
    map.insert("enabledFlags".to_owned(), json!(summary.enabled_flags));
    map.insert("settings".to_owned(), json!(summary.settings));
    map.insert("storageImported".to_owned(), json!(summary.storage_imported));
    map.insert("storageSkipped".to_owned(), json!(summary.storage_skipped));
    map.insert("unmatched".to_owned(), json!(summary.unmatched));
    map.insert("skippedStorage".to_owned(), json!(summary.skipped_storage));
    map.insert(
        "notImported".to_owned(),
        json!({
            "themes.json": "not imported",
            "launcher.conf": "not imported",
            "staff": "not imported",
            "remote_shell": "not imported",
        }),
    );
    if summary.choices_missing {
        map.insert("choicesFile".to_owned(), json!("no previous choices file"));
    }
    if let Some(error) = &summary.error {
        map.insert("error".to_owned(), json!(error));
    }
    Value::Object(map)
}

fn defaults_marker_json(summary: &DefaultsSummary) -> Value {
    let mut map = Map::new();
    map.insert("enabledCount".to_owned(), json!(summary.enabled.len()));
    map.insert("enabled".to_owned(), json!(summary.enabled));
    map.insert("skippedCount".to_owned(), json!(summary.skipped.len()));
    map.insert("skipped".to_owned(), json!(summary.skipped));
    if let Some(error) = &summary.error {
        map.insert("error".to_owned(), json!(error));
    }
    Value::Object(map)
}

fn load_old_choices(old_home: &Path) -> Result<(OldChoices, bool), String> {
    let old_path = old_home.join("plugins.json");
    let text = match std::fs::read_to_string(&old_path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok((OldChoices::default(), true)),
        Err(_) => return Err("the previous settings file could not be read".to_owned()),
    };
    match parse_old(&text) {
        Ok(old) => Ok((old, false)),
        Err(err) => Err(format!("previous plugins.json could not be read: {err}")),
    }
}

fn run_import(
    old_home: &Path,
    new_home: &Path,
    bundled: &[BundledPlugin],
    existing: &BTreeMap<String, Value>,
    mut write_setting: impl FnMut(&str, &Value),
) -> Option<Summary> {
    if new_home.join(MARKER).exists() {
        return None;
    }
    let (old, choices_missing) = match load_old_choices(old_home) {
        Ok(loaded) => loaded,
        Err(error) => {
            let summary = Summary {
                error: Some(error),
                ..Summary::default()
            };
            let _ = write_json(&new_home.join(MARKER), &marker_json(&summary));
            return Some(summary);
        }
    };
    let map = mapping(bundled);
    let required: BTreeSet<String> = bundled
        .iter()
        .filter(|plugin| plugin.required)
        .map(|plugin| plugin.name.clone())
        .collect();
    let flags = plan_enabled(&old, &map, &required, existing);
    for (key, on) in &flags {
        write_setting(key, &Value::Bool(*on));
    }
    let pending = plan_pending(&old, &map);
    let settings_count = pending.values().map(BTreeMap::len).sum();
    if !pending.is_empty() {
        let _ = write_json(&new_home.join(PENDING), &json!(pending));
    }
    let mut summary = Summary {
        enabled_flags: flags.len(),
        settings: settings_count,
        unmatched: unmatched_names(&old, &map),
        choices_missing,
        ..Summary::default()
    };
    let storage_dir = old_home.join("storage");
    let mut storage_files: Vec<(String, PathBuf)> = std::fs::read_dir(&storage_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?.strip_suffix(".json")?.to_owned();
            Some((name, path))
        })
        .collect();
    storage_files.sort();
    for (old_name, path) in storage_files {
        let Some(new_name) = map.get(&old_name) else {
            summary.storage_skipped += 1;
            summary
                .skipped_storage
                .insert(old_name, "no matching plugin".to_owned());
            continue;
        };
        if EXCLUDED_STORAGE.contains(&old_name.as_str()) {
            summary.storage_skipped += 1;
            summary.skipped_storage.insert(old_name, "not imported".to_owned());
            continue;
        }
        let target = new_home.join("plugins-data").join(format!("{new_name}.json"));
        if target.exists() {
            summary.storage_skipped += 1;
            summary
                .skipped_storage
                .insert(old_name, "the new file already exists".to_owned());
            continue;
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(_) => {
                summary.storage_skipped += 1;
                summary
                    .skipped_storage
                    .insert(old_name, "the old file could not be read".to_owned());
                continue;
            }
        };
        let value: Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(_) => {
                summary.storage_skipped += 1;
                summary
                    .skipped_storage
                    .insert(old_name, "the old file is not valid JSON".to_owned());
                continue;
            }
        };
        match convert_storage(&old_name, &value) {
            Ok(converted) => {
                if write_json(&target, &converted).is_ok() {
                    summary.storage_imported += 1;
                } else {
                    summary.storage_skipped += 1;
                    summary
                        .skipped_storage
                        .insert(old_name, "the new file could not be saved".to_owned());
                }
            }
            Err(reason) => {
                summary.storage_skipped += 1;
                summary.skipped_storage.insert(old_name, reason.to_owned());
            }
        }
    }
    let _ = write_json(&new_home.join(MARKER), &marker_json(&summary));
    Some(summary)
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn channel_old_home(exe: &Path) -> Option<PathBuf> {
    let build = exe.parent()?;
    let name = build.file_name()?.to_str()?;
    let version = name.strip_prefix(LEGACY.channel_prefix)?;
    if version.is_empty()
        || !version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return None;
    }
    let root = build.parent()?;
    root.join("Update.exe")
        .is_file()
        .then(|| root.join(LEGACY.channel_dir).join(LEGACY.dir))
}

#[cfg(windows)]
fn candidate_homes(phoenix_home: Option<PathBuf>, exe: Option<&Path>, local: Option<&Path>) -> Vec<PathBuf> {
    let mut homes = Vec::new();
    if let Some(home) = phoenix_home {
        homes.push(home);
    }
    if let Some(home) = exe.and_then(channel_old_home) {
        homes.push(home);
    }
    if let Some(local) = local {
        homes.push(local.join(LEGACY.local_dir).join(LEGACY.dir));
        homes.push(local.join(LEGACY.fallback_dir).join(LEGACY.dir));
    }
    homes
}

#[cfg(windows)]
fn legacy_homes() -> Vec<PathBuf> {
    let phoenix_home = env_path(LEGACY.env);
    let exe = std::env::current_exe().ok();
    let local = env_path(LEGACY.local_appdata);
    candidate_homes(phoenix_home, exe.as_deref(), local.as_deref())
}

#[cfg(not(windows))]
fn legacy_homes() -> Vec<PathBuf> {
    let mut homes = Vec::new();
    if let Some(home) = env_path(LEGACY.env) {
        homes.push(home);
    }
    if let Some(home) = std::env::current_exe().ok().and_then(|exe| channel_old_home(&exe)) {
        homes.push(home);
    }
    let data = env_path(LEGACY.libdiscord_data_dir).or_else(|| {
        #[cfg(target_os = "linux")]
        {
            env_path(LEGACY.xdg_data_home)
                .or_else(|| env_path(LEGACY.home).map(|home| home.join(".local/share")))
                .map(|data| data.join(LEGACY.linux_data_dir))
        }
        #[cfg(target_os = "macos")]
        {
            env_path(LEGACY.home).map(|home| home.join("Library/Application Support").join(LEGACY.macos_data_dir))
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            None
        }
    });
    if let Some(data) = data {
        homes.push(data.join(LEGACY.dir));
    }
    homes
}

fn installed_plugins(old_home: &Path) -> Option<BTreeSet<String>> {
    let entries = std::fs::read_dir(old_home.join("plugins")).ok()?;
    let mut names = BTreeSet::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if let Some(name) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".wasm"))
        {
            names.insert(name.to_owned());
        }
    }
    Some(names)
}

fn plan_defaults(
    old: &OldChoices,
    mapping: &BTreeMap<String, String>,
    required: &BTreeSet<String>,
    existing: &BTreeMap<String, Value>,
    installed: Option<&BTreeSet<String>>,
) -> (BTreeMap<String, bool>, BTreeMap<String, String>) {
    let disabled_targets: BTreeSet<&str> = old
        .disabled
        .iter()
        .filter_map(|name| mapping.get(name).map(String::as_str))
        .collect();
    let mut flags = BTreeMap::new();
    let mut skipped = BTreeMap::new();
    for (old_name, new_name) in mapping {
        if old.disabled.contains(old_name) || disabled_targets.contains(new_name.as_str()) {
            skipped.insert(old_name.clone(), "disabled in the previous version".to_owned());
            continue;
        }
        if OLD_DEFAULT_OFF.contains(&old_name.as_str()) {
            skipped.insert(old_name.clone(), "off by default in the previous version".to_owned());
            continue;
        }
        if installed.is_some_and(|names| !names.contains(old_name)) {
            skipped.insert(old_name.clone(), "not installed in the previous version".to_owned());
            continue;
        }
        if required.contains(new_name) {
            skipped.insert(old_name.clone(), "required plugin".to_owned());
            continue;
        }
        let key = format!("plugins.{new_name}.enabled");
        if existing.contains_key(&key) || flags.contains_key(&key) {
            skipped.insert(old_name.clone(), "the new setting already exists".to_owned());
            continue;
        }
        flags.insert(key, true);
    }
    (flags, skipped)
}

fn run_defaults(
    old_home: &Path,
    new_home: &Path,
    bundled: &[BundledPlugin],
    existing: &BTreeMap<String, Value>,
    mut write_setting: impl FnMut(&str, &Value),
) -> Option<DefaultsSummary> {
    if new_home.join(DEFAULTS_MARKER).exists() {
        return None;
    }
    let (old, _) = match load_old_choices(old_home) {
        Ok(loaded) => loaded,
        Err(error) => {
            let summary = DefaultsSummary {
                error: Some(error),
                ..DefaultsSummary::default()
            };
            let _ = write_json(&new_home.join(DEFAULTS_MARKER), &defaults_marker_json(&summary));
            return Some(summary);
        }
    };
    let map = mapping(bundled);
    let required: BTreeSet<String> = bundled
        .iter()
        .filter(|plugin| plugin.required)
        .map(|plugin| plugin.name.clone())
        .collect();
    let installed = installed_plugins(old_home);
    let (flags, skipped) = plan_defaults(&old, &map, &required, existing, installed.as_ref());
    for (key, on) in &flags {
        write_setting(key, &Value::Bool(*on));
    }
    let enabled = flags
        .keys()
        .filter_map(|key| {
            key.strip_prefix("plugins.")
                .and_then(|name| name.strip_suffix(".enabled"))
                .map(str::to_owned)
        })
        .collect();
    let summary = DefaultsSummary {
        enabled,
        skipped,
        error: None,
    };
    let _ = write_json(&new_home.join(DEFAULTS_MARKER), &defaults_marker_json(&summary));
    Some(summary)
}

fn run_start(
    old_home: Option<&Path>,
    new_home: &Path,
    bundled: &[BundledPlugin],
    current: impl Fn() -> BTreeMap<String, Value>,
    mut write_setting: impl FnMut(&str, &Value),
) -> (Option<Summary>, Option<DefaultsSummary>) {
    let Some(old_home) = old_home else {
        return (None, None);
    };
    let first = if new_home.join(MARKER).exists() {
        None
    } else {
        let existing = current();
        let summary = run_import(old_home, new_home, bundled, &existing, &mut write_setting);
        if let Some(summary) = &summary {
            if let Some(error) = &summary.error {
                crate::log(&format!("import: {error}"));
            } else {
                if summary.settings > 0 {
                    PENDING_ACTIVE.store(true, Ordering::Release);
                }
                crate::log(&format!("import: enabled flags: {}", summary.enabled_flags));
                crate::log(&format!("import: settings: {}", summary.settings));
                crate::log(&format!(
                    "import: storage files: {} imported, {} skipped",
                    summary.storage_imported, summary.storage_skipped
                ));
                crate::log(&format!("import: unmatched: {}", summary.unmatched.len()));
            }
        }
        summary
    };
    let defaults = if new_home.join(DEFAULTS_MARKER).exists() {
        None
    } else {
        let existing = current();
        let summary = run_defaults(old_home, new_home, bundled, &existing, &mut write_setting);
        if let Some(summary) = &summary {
            if let Some(error) = &summary.error {
                crate::log(&format!("import defaults: {error}"));
            } else {
                crate::log(&format!(
                    "import defaults: {} enabled, {} skipped",
                    summary.enabled.len(),
                    summary.skipped.len()
                ));
            }
        }
        summary
    };
    (first, defaults)
}

fn legacy_home() -> Option<PathBuf> {
    let homes = legacy_homes();
    if let Some(home) = homes.iter().find(|home| home.join("plugins.json").is_file()) {
        return Some(home.clone());
    }
    homes.into_iter().find(|home| home.is_dir())
}

pub(crate) fn start() {
    let new_home = crate::home();
    if new_home.join(MARKER).exists() && new_home.join(DEFAULTS_MARKER).exists() {
        return;
    }
    let Some(old_home) = legacy_home() else { return };
    let bundled = crate::bridge::bundled_plugins();
    run_start(
        Some(&old_home),
        &new_home,
        &bundled,
        || settings_model::with_read(|values| values.clone()),
        |key, value| settings_model::write_quiet(key, Some(value.clone())),
    );
}

pub(crate) fn apply_pending_defs(plugin: &str, defined: &Value) {
    if !PENDING_ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let path = crate::home().join(PENDING);
    let Ok(text) = std::fs::read_to_string(&path) else {
        PENDING_ACTIVE.store(false, Ordering::Release);
        return;
    };
    let Ok(mut entries) = serde_json::from_str::<BTreeMap<String, BTreeMap<String, Value>>>(&text) else {
        PENDING_ACTIVE.store(false, Ordering::Release);
        let _ = std::fs::remove_file(&path);
        return;
    };
    let Some(candidates) = entries.remove(plugin) else {
        return;
    };
    let existing = settings_model::with_read(|values| values.clone());
    let writes = pending_plan(plugin, defined, &existing, &candidates);
    for (key, value) in writes {
        settings_model::write_quiet(&key, Some(value));
    }
    if entries.is_empty() {
        PENDING_ACTIVE.store(false, Ordering::Release);
        let _ = std::fs::remove_file(&path);
    } else if let Ok(value) = serde_json::to_value(&entries) {
        let _ = write_json(&path, &value);
    }
}

pub(crate) fn finish_pending() {
    if PENDING_ACTIVE.swap(false, Ordering::AcqRel) {
        let _ = std::fs::remove_file(crate::home().join(PENDING));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct Fixture {
        path: PathBuf,
    }

    impl Fixture {
        fn new(tag: &str) -> Fixture {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "kittycord-import-{tag}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Fixture { path }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn bundled(names: &[&str], required: &[&str]) -> Vec<BundledPlugin> {
        names
            .iter()
            .map(|name| BundledPlugin {
                name: (*name).to_owned(),
                required: required.contains(name),
            })
            .collect()
    }

    type SettingEntry = (&'static str, Value, Vec<(&'static str, Value)>);

    fn setting_defs(entries: &[SettingEntry]) -> Value {
        Value::Array(
            entries
                .iter()
                .map(|(key, default, choices)| {
                    json!({
                        "key": key,
                        "default": default,
                        "choices": choices
                            .iter()
                            .map(|(label, value)| json!({ "label": label, "value": value }))
                            .collect::<Vec<_>>(),
                        "component": false,
                        "custom": false,
                        "marks": false,
                    })
                })
                .collect(),
        )
    }

    fn write_text(path: &Path, text: &str) {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(path, text).unwrap();
    }

    fn map_of(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(old, new)| ((*old).to_owned(), (*new).to_owned()))
            .collect()
    }

    fn installed(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn write_wasm(old_home: &Path, names: &[&str]) {
        let dir = old_home.join("plugins");
        std::fs::create_dir_all(&dir).unwrap();
        for name in names {
            std::fs::write(dir.join(format!("{name}.wasm")), "").unwrap();
        }
    }

    #[test]
    fn normalized_names_match_bundled_plugins() {
        let bundled = bundled(
            &[
                "MessageTags",
                "StatusWatch",
                "CopyUserURLs",
                "AlwaysSuper",
                "DisableCallIdle",
            ],
            &[],
        );
        let map = mapping(&bundled);
        assert_eq!(map.get("message-tags").map(String::as_str), Some("MessageTags"));
        assert_eq!(map.get("status-watch").map(String::as_str), Some("StatusWatch"));
        assert_eq!(map.get("copy-user-urls").map(String::as_str), Some("CopyUserURLs"));
        assert_eq!(map.get("always-super").map(String::as_str), Some("AlwaysSuper"));
        assert_eq!(
            map.get("disable-call-idle").map(String::as_str),
            Some("DisableCallIdle")
        );
        assert!(!map.contains_key("canary"));
    }

    #[test]
    fn aliases_resolve_to_existing_bundled_plugins() {
        let bundled = bundled(
            &[
                "CopyEmojiMarkdown",
                "VoiceChatDoubleClick",
                "FontLoader",
                "ReadAllNotificationsButton",
                "BetterSessions",
                "SpotifyShareCommands",
                "UserVoiceShow",
                "VoiceChannelLog",
            ],
            &[],
        );
        let map = mapping(&bundled);
        for (old, target) in ALIASES {
            assert_eq!(map.get(*old).map(String::as_str), Some(*target), "{old}");
        }
        let real = crate::bridge::bundled_plugins();
        let names: BTreeSet<&str> = real.iter().map(|plugin| plugin.name.as_str()).collect();
        for (old, target) in ALIASES {
            assert!(names.contains(target), "{old} -> {target}");
        }
    }

    #[test]
    fn real_table_has_expected_match_counts() {
        let real = crate::bridge::bundled_plugins();
        let map = mapping(&real);
        let normalized = OLD_PLUGINS
            .iter()
            .filter(|old| !ALIASES.iter().any(|(alias, _)| alias == *old) && map.contains_key(**old))
            .count();
        let aliased = ALIASES.iter().filter(|(old, _)| map.contains_key(*old)).count();
        let unmatched = unmatched_names(&OldChoices::default(), &map);
        assert_eq!(OLD_PLUGINS.len(), 114);
        assert_eq!(OLD_DEFAULT_OFF.len(), 11);
        assert!(OLD_DEFAULT_OFF.iter().all(|name| OLD_PLUGINS.contains(name)));
        assert!(OLD_DEFAULT_OFF.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(normalized, 92);
        assert_eq!(aliased, 8);
        assert_eq!(unmatched.len(), 14);
        assert_eq!(
            unmatched,
            vec![
                "canary",
                "ctrl-enter-send",
                "desktop-themes",
                "disguise",
                "example",
                "fake-voice",
                "gif-names",
                "gif-shuffle",
                "invite-friend",
                "native-titlebar",
                "no-haptics",
                "reviewdb",
                "scroll-speed-fix",
                "taptap",
            ]
        );
    }

    #[test]
    fn enabled_flags_merge_and_disabled_wins() {
        let old = OldChoices {
            disabled: ["always-super", "anti-move"].into_iter().map(str::to_owned).collect(),
            enabled: ["anti-move", "no-ads"].into_iter().map(str::to_owned).collect(),
            ..OldChoices::default()
        };
        let map: BTreeMap<String, String> = [
            ("always-super".to_owned(), "AlwaysSuper".to_owned()),
            ("anti-move".to_owned(), "AntiMove".to_owned()),
            ("no-ads".to_owned(), "NoAds".to_owned()),
        ]
        .into_iter()
        .collect();
        let flags = plan_enabled(&old, &map, &BTreeSet::new(), &BTreeMap::new());
        assert_eq!(flags.get("plugins.AlwaysSuper.enabled"), Some(&false));
        assert_eq!(flags.get("plugins.AntiMove.enabled"), Some(&false));
        assert_eq!(flags.get("plugins.NoAds.enabled"), Some(&true));
        assert_eq!(flags.len(), 3);
    }

    #[test]
    fn two_old_names_for_one_plugin_keep_disabled() {
        let old = OldChoices {
            disabled: ["first-old"].into_iter().map(str::to_owned).collect(),
            enabled: ["second-old"].into_iter().map(str::to_owned).collect(),
            ..OldChoices::default()
        };
        let map: BTreeMap<String, String> = [
            ("first-old".to_owned(), "Same".to_owned()),
            ("second-old".to_owned(), "Same".to_owned()),
        ]
        .into_iter()
        .collect();
        let flags = plan_enabled(&old, &map, &BTreeSet::new(), &BTreeMap::new());
        assert_eq!(
            flags,
            [("plugins.Same.enabled".to_owned(), false)].into_iter().collect()
        );
    }

    #[test]
    fn required_and_existing_enabled_keys_stay_untouched() {
        let old = OldChoices {
            disabled: ["req", "existing", "fresh"].into_iter().map(str::to_owned).collect(),
            enabled: ["existing-on"].into_iter().map(str::to_owned).collect(),
            ..OldChoices::default()
        };
        let map: BTreeMap<String, String> = [
            ("req".to_owned(), "Required".to_owned()),
            ("existing".to_owned(), "Existing".to_owned()),
            ("existing-on".to_owned(), "ExistingOn".to_owned()),
            ("fresh".to_owned(), "Fresh".to_owned()),
        ]
        .into_iter()
        .collect();
        let required: BTreeSet<String> = ["Required".to_owned()].into_iter().collect();
        let existing: BTreeMap<String, Value> = [
            ("plugins.Existing.enabled".to_owned(), json!(true)),
            ("plugins.ExistingOn.enabled".to_owned(), json!(false)),
        ]
        .into_iter()
        .collect();
        let flags = plan_enabled(&old, &map, &required, &existing);
        assert_eq!(
            flags,
            [("plugins.Fresh.enabled".to_owned(), false)].into_iter().collect()
        );
    }

    #[test]
    fn a_previous_member_tag_value_is_not_imported_for_kittycord_badges() {
        let old = OldChoices {
            settings: [
                (
                    "kittycord-badges".to_owned(),
                    [
                        ("memberTag".to_owned(), json!(false)),
                        ("customBadges".to_owned(), json!(false)),
                    ]
                    .into_iter()
                    .collect(),
                ),
                (
                    "signature".to_owned(),
                    [("text".to_owned(), json!("hi"))].into_iter().collect(),
                ),
            ]
            .into_iter()
            .collect(),
            ..OldChoices::default()
        };
        let pending = plan_pending(
            &old,
            &map_of(&[("kittycord-badges", "KittycordBadges"), ("signature", "Signature")]),
        );
        assert_eq!(
            pending,
            [
                (
                    "KittycordBadges".to_owned(),
                    [("customBadges".to_owned(), json!(false))].into_iter().collect()
                ),
                (
                    "Signature".to_owned(),
                    [("text".to_owned(), json!("hi"))].into_iter().collect()
                ),
            ]
            .into_iter()
            .collect()
        );
    }

    #[test]
    fn pending_plan_maps_snake_case_and_drops_unknown_keys() {
        let defined = setting_defs(&[
            ("memberList", json!(true), vec![]),
            ("messageHeaders", json!(true), vec![]),
            ("showButton", json!(false), vec![]),
            ("mode", json!("a"), vec![("A", json!("a")), ("B", json!("b"))]),
            ("count", json!(0), vec![]),
        ]);
        let candidates: BTreeMap<String, Value> = [
            ("memberList".to_owned(), json!(false)),
            ("show_button".to_owned(), json!(true)),
            ("messageHeaders".to_owned(), json!("wrong")),
            ("enabled".to_owned(), json!(true)),
            ("gone".to_owned(), json!(true)),
            ("mode".to_owned(), json!("b")),
            ("COUNT".to_owned(), json!("7")),
        ]
        .into_iter()
        .collect();
        let writes = pending_plan("Test", &defined, &BTreeMap::new(), &candidates);
        let expected: BTreeMap<String, Value> = [
            ("plugins.Test.memberList".to_owned(), json!(false)),
            ("plugins.Test.showButton".to_owned(), json!(true)),
            ("plugins.Test.mode".to_owned(), json!("b")),
        ]
        .into_iter()
        .collect();
        assert_eq!(writes, expected);
    }

    #[test]
    fn pending_plan_drops_bad_select_values_and_keeps_existing() {
        let defined = setting_defs(&[
            ("mode", json!("a"), vec![("A", json!("a")), ("B", json!(2))]),
            ("flag", json!(true), vec![]),
            ("number", json!(1), vec![]),
        ]);
        let candidates: BTreeMap<String, Value> = [
            ("mode".to_owned(), json!("missing")),
            ("flag".to_owned(), json!(false)),
            ("number".to_owned(), json!(5)),
        ]
        .into_iter()
        .collect();
        let existing: BTreeMap<String, Value> = [("plugins.Test.flag".to_owned(), json!(true))].into_iter().collect();
        let writes = pending_plan("Test", &defined, &existing, &candidates);
        assert_eq!(
            writes,
            [("plugins.Test.number".to_owned(), json!(5))].into_iter().collect()
        );

        let numeric_select = setting_defs(&[("mode", json!(1), vec![("One", json!(1)), ("Two", json!(2))])]);
        let valid: BTreeMap<String, Value> = [("mode".to_owned(), json!(2))].into_iter().collect();
        let invalid: BTreeMap<String, Value> = [("mode".to_owned(), json!(3))].into_iter().collect();
        assert_eq!(
            pending_plan("Test", &numeric_select, &BTreeMap::new(), &valid),
            [("plugins.Test.mode".to_owned(), json!(2))].into_iter().collect()
        );
        assert!(pending_plan("Test", &numeric_select, &BTreeMap::new(), &invalid).is_empty());
    }

    #[test]
    fn pending_plan_writes_a_shared_normalized_key_once() {
        let defined = setting_defs(&[("showButton", json!(false), vec![])]);
        let candidates: BTreeMap<String, Value> = [
            ("show_button".to_owned(), json!(true)),
            ("show-button".to_owned(), json!(false)),
        ]
        .into_iter()
        .collect();
        let writes = pending_plan("Test", &defined, &BTreeMap::new(), &candidates);
        assert_eq!(writes.len(), 1);
        assert!(writes.contains_key("plugins.Test.showButton"));
    }

    #[test]
    fn storage_conversion_keeps_compatible_shapes() {
        let status = convert_storage(
            "status-watch",
            &json!({"watched": [{"id": 1, "name": "nobody"}, {"id": "2", "name": null}]}),
        )
        .unwrap();
        assert_eq!(
            status,
            json!({"watched": [{"id": "1", "name": "nobody"}, {"id": "2", "name": null}]})
        );
        let tags = convert_storage("user-tags", &json!({"ranks": {"10:20": [30, "40"]}})).unwrap();
        assert_eq!(tags, json!({"ranks": {"10:20": ["30", "40"]}}));
        let message_tags = convert_storage(
            "message-tags",
            &json!({"tagged": [{
                "id": 1, "channel": 2, "guild": 3, "author": "a", "preview": "p", "tags": ["t"]
            }]}),
        )
        .unwrap();
        assert_eq!(
            message_tags,
            json!({"tagged": [{
                "id": "1", "channel": "2", "guild": "3", "author": "a", "preview": "p", "tags": ["t"]
            }]})
        );
        let reminders = convert_storage(
            "reminders",
            &json!({"reminders": [{
                "id": 1, "channel": 2, "guild": null, "author": "a", "preview": "p", "due": 99
            }]}),
        )
        .unwrap();
        assert_eq!(
            reminders,
            json!({"reminders": [{
                "id": "1", "channel": "2", "guild": null, "author": "a", "preview": "p", "due": 99
            }]})
        );
        let bookmarks = convert_storage(
            "bookmarks",
            &json!({
                "bookmarks": [{
                    "id": 1, "channel": 2, "guild": null, "author": "a", "preview": "p",
                    "saved": 5, "folder": "f"
                }],
                "folders": ["f"]
            }),
        )
        .unwrap();
        assert_eq!(
            bookmarks,
            json!({
                "bookmarks": [{
                    "id": "1", "channel": "2", "guild": null, "author": "a", "preview": "p",
                    "saved": 5, "folder": "f"
                }],
                "folders": ["f"]
            })
        );
        assert_eq!(
            convert_storage("spoiler-mode", &json!({"enabled": true})).unwrap(),
            json!({"enabled": "true"})
        );
        assert_eq!(
            convert_storage("anti-ping", &json!({"servers": [10], "silencedUsers": ["20"]})).unwrap(),
            json!({"servers": ["10"], "silencedUsers": ["20"]})
        );
        assert_eq!(
            convert_storage("collapse-channels", &json!({"collapsed": true})).unwrap(),
            json!({"collapsed": true})
        );
        assert_eq!(
            convert_storage("gif-provider-switcher", &json!({"picked": "Tenor"})).unwrap(),
            json!({"provider": ["tenor"]})
        );
        assert!(convert_storage("relationship-notifier", &json!({"snapshot:1": {}})).is_err());
    }

    #[test]
    fn missing_old_file_runs_with_empty_choices_and_writes_marker() {
        let fixture = Fixture::new("missing");
        let old_home = fixture.path.join("old");
        let new_home = fixture.path.join("new");
        std::fs::create_dir_all(&old_home).unwrap();
        let mut writes = 0;
        let summary = run_import(
            &old_home,
            &new_home,
            &bundled(&["AlwaysSuper"], &[]),
            &BTreeMap::new(),
            |_, _| {
                writes += 1;
            },
        )
        .unwrap();
        assert_eq!(writes, 0);
        assert_eq!(summary.enabled_flags, 0);
        assert!(summary.choices_missing);
        assert!(!new_home.join(PENDING).exists());
        assert!(!new_home.join("plugins-data").exists());
        let marker: Value = serde_json::from_str(&std::fs::read_to_string(new_home.join(MARKER)).unwrap()).unwrap();
        assert_eq!(marker["choicesFile"], "no previous choices file");
    }

    #[test]
    fn corrupt_old_json_writes_error_marker_and_keeps_settings() {
        let fixture = Fixture::new("corrupt");
        let old_home = fixture.path.join("old");
        let new_home = fixture.path.join("new");
        write_text(&old_home.join("plugins.json"), "{broken");
        let settings_path = new_home.join("settings").join("settings.json");
        write_text(&settings_path, r#"{"plugins.AlwaysSuper.enabled":true}"#);
        let mut writes = 0;
        let existing: BTreeMap<String, Value> = [("plugins.AlwaysSuper.enabled".to_owned(), json!(true))]
            .into_iter()
            .collect();
        let summary = run_import(
            &old_home,
            &new_home,
            &bundled(&["AlwaysSuper"], &[]),
            &existing,
            |_, _| writes += 1,
        )
        .unwrap();
        assert!(summary.error.is_some());
        assert_eq!(writes, 0);
        assert_eq!(
            std::fs::read_to_string(&settings_path).unwrap(),
            r#"{"plugins.AlwaysSuper.enabled":true}"#
        );
        let marker: Value = serde_json::from_str(&std::fs::read_to_string(new_home.join(MARKER)).unwrap()).unwrap();
        assert!(marker["error"].as_str().is_some_and(|error| !error.is_empty()));
        assert!(!new_home.join(PENDING).exists());
        assert!(!new_home.join("plugins-data").exists());
    }

    #[test]
    fn second_run_is_a_noop_because_of_the_marker() {
        let fixture = Fixture::new("idempotent");
        let old_home = fixture.path.join("old");
        let new_home = fixture.path.join("new");
        write_text(
            &old_home.join("plugins.json"),
            r#"{"disabled":["always-super"],"enabled":["no-ads"],"settings":{}}"#,
        );
        write_text(&old_home.join("storage").join("status-watch.json"), r#"{"watched":[]}"#);
        let plugins = bundled(&["AlwaysSuper", "NoAds", "StatusWatch"], &[]);
        let mut settings = BTreeMap::new();
        let mut writes = 0;
        let first = run_import(&old_home, &new_home, &plugins, &BTreeMap::new(), |key, value| {
            writes += 1;
            settings.insert(key.to_owned(), value.clone());
        })
        .unwrap();
        assert_eq!(first.enabled_flags, 2);
        assert_eq!(writes, 2);
        write_text(
            &new_home.join("settings").join("settings.json"),
            &serde_json::to_string(&settings).unwrap(),
        );
        let settings_before = std::fs::read_to_string(new_home.join("settings").join("settings.json")).unwrap();
        let marker_before = std::fs::read_to_string(new_home.join(MARKER)).unwrap();
        let existing: BTreeMap<String, Value> = settings.clone();
        let second = run_import(&old_home, &new_home, &plugins, &existing, |_, _| writes += 1);
        assert!(second.is_none());
        assert_eq!(writes, 2);
        assert_eq!(
            std::fs::read_to_string(new_home.join("settings").join("settings.json")).unwrap(),
            settings_before
        );
        assert_eq!(std::fs::read_to_string(new_home.join(MARKER)).unwrap(), marker_before);
    }

    #[test]
    fn storage_import_skips_excluded_and_existing_files() {
        let fixture = Fixture::new("storage-skip");
        let old_home = fixture.path.join("old");
        let new_home = fixture.path.join("new");
        write_text(
            &old_home.join("plugins.json"),
            r#"{"disabled":[],"enabled":[],"settings":{}}"#,
        );
        write_text(
            &old_home.join("storage").join("global-badges.json"),
            r#"{"equibadges":{}}"#,
        );
        write_text(
            &old_home.join("storage").join("kittycord-badges.json"),
            r#"{"kittycordbadges":{}}"#,
        );
        write_text(
            &old_home.join("storage").join("status-watch.json"),
            r#"{"watched":[{"id":1,"name":"nobody"}]}"#,
        );
        write_text(
            &old_home.join("storage").join("relationship-notifier.json"),
            r#"{"snapshot:1":{"friends":{}}}"#,
        );
        let existing_target = new_home.join("plugins-data").join("StatusWatch.json");
        write_text(&existing_target, r#"{"keep":true}"#);
        let plugins = bundled(
            &["GlobalBadges", "KittycordBadges", "StatusWatch", "RelationshipNotifier"],
            &[],
        );
        let summary = run_import(&old_home, &new_home, &plugins, &BTreeMap::new(), |_, _| {}).unwrap();
        assert_eq!(summary.storage_imported, 0);
        assert_eq!(summary.storage_skipped, 4);
        assert_eq!(
            summary.skipped_storage.get("global-badges").map(String::as_str),
            Some("not imported")
        );
        assert_eq!(
            summary.skipped_storage.get("kittycord-badges").map(String::as_str),
            Some("not imported")
        );
        assert_eq!(
            summary.skipped_storage.get("status-watch").map(String::as_str),
            Some("the new file already exists")
        );
        assert_eq!(
            summary.skipped_storage.get("relationship-notifier").map(String::as_str),
            Some(OLD_FORMAT)
        );
        assert_eq!(std::fs::read_to_string(existing_target).unwrap(), r#"{"keep":true}"#);
    }

    #[test]
    fn owner_shaped_fixture_lands_in_settings_json_and_plugins_data() {
        let fixture = Fixture::new("owner");
        let old_home = fixture.path.join("old");
        let new_home = fixture.path.join("new");
        let old_settings = json!({
            "disabled": [
                "always-super", "anti-move", "block-keywords", "blur-nsfw", "ctrl-enter-send",
                "font-changer", "no-animations", "no-profile-themes", "reverse-image-search",
                "show-me-your-name", "signature", "silent-message-toggle", "spoiler-mode"
            ],
            "enabled": ["no-ads", "follow-majority", "mass-mover"],
            "settings": {
                "kittycord-badges": {"customBadges": false},
                "show-me-your-name": {"memberList": false, "messageHeaders": false},
                "signature": {"text": "test signature", "blankLine": true},
                "silent-typing": {"enabled": true, "show_button": true}
            },
            "staff": true,
            "remote_shell": false
        });
        write_text(&old_home.join("plugins.json"), &old_settings.to_string());
        write_text(
            &old_home.join("storage").join("status-watch.json"),
            r#"{"watched":[{"id":1,"name":"nobody"},{"id":2,"name":null}]}"#,
        );
        write_text(
            &old_home.join("storage").join("user-tags.json"),
            r#"{"ranks":{"100:200":["300",400]}}"#,
        );
        write_text(
            &old_home.join("storage").join("spoiler-mode.json"),
            r#"{"enabled":true}"#,
        );
        write_text(
            &old_home.join("storage").join("relationship-notifier.json"),
            r#"{"snapshot:1":{"friends":{}}}"#,
        );
        write_text(
            &old_home.join("storage").join("global-badges.json"),
            r#"{"equibadges":{}}"#,
        );
        write_text(
            &old_home.join("storage").join("kittycord-badges.json"),
            r#"{"kittycordbadges":{}}"#,
        );
        write_text(&old_home.join("themes.json"), "[]");
        let plugins = crate::bridge::bundled_plugins();
        let mut settings = BTreeMap::new();
        let summary = run_import(&old_home, &new_home, &plugins, &BTreeMap::new(), |key, value| {
            settings.insert(key.to_owned(), value.clone());
        })
        .unwrap();
        write_text(
            &new_home.join("settings").join("settings.json"),
            &serde_json::to_string(&settings).unwrap(),
        );
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(new_home.join("settings").join("settings.json")).unwrap())
                .unwrap();
        let expected = json!({
            "plugins.AlwaysSuper.enabled": false,
            "plugins.AntiMove.enabled": false,
            "plugins.BlockKeywords.enabled": false,
            "plugins.BlurNSFW.enabled": false,
            "plugins.FontLoader.enabled": false,
            "plugins.NoAnimations.enabled": false,
            "plugins.NoProfileThemes.enabled": false,
            "plugins.ReverseImageSearch.enabled": false,
            "plugins.ShowMeYourName.enabled": false,
            "plugins.Signature.enabled": false,
            "plugins.SilentMessageToggle.enabled": false,
            "plugins.SpoilerMode.enabled": false,
            "plugins.NoAds.enabled": true,
            "plugins.FollowMajority.enabled": true,
            "plugins.MassMover.enabled": true
        });
        assert_eq!(saved, expected);
        assert_eq!(summary.enabled_flags, 15);
        assert_eq!(summary.settings, 7);
        assert_eq!(summary.storage_imported, 3);
        assert_eq!(summary.storage_skipped, 3);
        assert!(summary.unmatched.contains(&"ctrl-enter-send".to_owned()));
        assert!(summary.unmatched.contains(&"canary".to_owned()));
        let pending: Value = serde_json::from_str(&std::fs::read_to_string(new_home.join(PENDING)).unwrap()).unwrap();
        assert_eq!(
            pending,
            json!({
                "KittycordBadges": {"customBadges": false},
                "ShowMeYourName": {"memberList": false, "messageHeaders": false},
                "Signature": {"blankLine": true, "text": "test signature"},
                "SilentTyping": {"enabled": true, "show_button": true}
            })
        );
        assert_eq!(
            serde_json::from_str::<Value>(
                &std::fs::read_to_string(new_home.join("plugins-data").join("StatusWatch.json")).unwrap()
            )
            .unwrap(),
            json!({"watched": [{"id": "1", "name": "nobody"}, {"id": "2", "name": null}]})
        );
        assert_eq!(
            serde_json::from_str::<Value>(
                &std::fs::read_to_string(new_home.join("plugins-data").join("UserTags.json")).unwrap()
            )
            .unwrap(),
            json!({"ranks": {"100:200": ["300", "400"]}})
        );
        assert_eq!(
            serde_json::from_str::<Value>(
                &std::fs::read_to_string(new_home.join("plugins-data").join("SpoilerMode.json")).unwrap()
            )
            .unwrap(),
            json!({"enabled": "true"})
        );
        assert!(!new_home.join("plugins-data").join("GlobalBadges.json").exists());
        assert!(!new_home.join("plugins-data").join("KittycordBadges.json").exists());
        assert!(!new_home.join("plugins-data").join("RelationshipNotifier.json").exists());
        let marker: Value = serde_json::from_str(&std::fs::read_to_string(new_home.join(MARKER)).unwrap()).unwrap();
        assert_eq!(marker["enabledFlags"], 15);
        assert_eq!(marker["settings"], 7);
        assert_eq!(marker["storageImported"], 3);
        assert_eq!(marker["skippedStorage"]["relationship-notifier"], json!(OLD_FORMAT));
        assert_eq!(marker["notImported"]["themes.json"], "not imported");
        assert_eq!(marker["notImported"]["staff"], "not imported");
        assert_eq!(marker["notImported"]["remote_shell"], "not imported");
    }

    #[test]
    fn existing_new_settings_are_never_overwritten() {
        let fixture = Fixture::new("existing");
        let old_home = fixture.path.join("old");
        let new_home = fixture.path.join("new");
        write_text(
            &old_home.join("plugins.json"),
            r#"{"disabled":["always-super"],"enabled":["no-ads"],"settings":{}}"#,
        );
        let existing: BTreeMap<String, Value> = [
            ("plugins.AlwaysSuper.enabled".to_owned(), json!(true)),
            ("plugins.NoAds.enabled".to_owned(), json!(false)),
        ]
        .into_iter()
        .collect();
        let mut settings = existing.clone();
        let mut writes = 0;
        let summary = run_import(
            &old_home,
            &new_home,
            &bundled(&["AlwaysSuper", "NoAds"], &[]),
            &existing,
            |key, value| {
                writes += 1;
                settings.insert(key.to_owned(), value.clone());
            },
        )
        .unwrap();
        assert_eq!(summary.enabled_flags, 0);
        assert_eq!(writes, 0);
        assert_eq!(settings, existing);
    }

    #[cfg(windows)]
    #[test]
    fn legacy_homes_follow_the_old_resolution_order() {
        let fixture = Fixture::new("paths");
        let root = fixture.path.join("Discord");
        std::fs::create_dir_all(root.join("phoenix-2.0.101652")).unwrap();
        write_text(&root.join("Update.exe"), "");
        let exe = root.join("phoenix-2.0.101652").join("Discord.exe");
        write_text(&exe, "");
        let local = fixture.path.join("Local");
        std::fs::create_dir_all(&local).unwrap();
        let channel = root.join("phoenix").join("sunbird");
        let homes = candidate_homes(Some(fixture.path.join("explicit")), Some(&exe), Some(&local));
        assert_eq!(
            homes,
            vec![
                fixture.path.join("explicit"),
                channel,
                local.join("Discord-PhoenixData").join("sunbird"),
                local.join("DiscordPhoenix").join("sunbird"),
            ]
        );
    }

    #[test]
    fn defaults_plan_enables_untouched_default_on_plugins() {
        let map = map_of(&[("always-super", "AlwaysSuper"), ("no-ads", "NoAds")]);
        let names = installed(&["always-super", "no-ads"]);
        let (flags, skipped) = plan_defaults(
            &OldChoices::default(),
            &map,
            &BTreeSet::new(),
            &BTreeMap::new(),
            Some(&names),
        );
        assert_eq!(
            flags,
            [
                ("plugins.AlwaysSuper.enabled".to_owned(), true),
                ("plugins.NoAds.enabled".to_owned(), true),
            ]
            .into_iter()
            .collect()
        );
        assert!(skipped.is_empty());
    }

    #[test]
    fn defaults_plan_leaves_old_disabled_off() {
        let old = OldChoices {
            disabled: ["always-super"].into_iter().map(str::to_owned).collect(),
            ..OldChoices::default()
        };
        let map = map_of(&[("always-super", "AlwaysSuper")]);
        let names = installed(&["always-super"]);
        let (flags, skipped) = plan_defaults(&old, &map, &BTreeSet::new(), &BTreeMap::new(), Some(&names));
        assert!(flags.is_empty());
        assert_eq!(
            skipped.get("always-super").map(String::as_str),
            Some("disabled in the previous version")
        );
    }

    #[test]
    fn defaults_plan_skips_plugins_off_by_default_in_the_old_version() {
        let map = map_of(&[
            ("collapse-channels", "CollapseChannels"),
            ("always-super", "AlwaysSuper"),
        ]);
        let names = installed(&["collapse-channels", "always-super"]);
        let (flags, skipped) = plan_defaults(
            &OldChoices::default(),
            &map,
            &BTreeSet::new(),
            &BTreeMap::new(),
            Some(&names),
        );
        assert_eq!(
            flags,
            [("plugins.AlwaysSuper.enabled".to_owned(), true)].into_iter().collect()
        );
        assert_eq!(
            skipped.get("collapse-channels").map(String::as_str),
            Some("off by default in the previous version")
        );
    }

    #[test]
    fn missing_wasm_file_is_not_enabled() {
        let fixture = Fixture::new("wasm");
        let old_home = fixture.path.join("old");
        write_wasm(&old_home, &["always-super"]);
        let names = installed_plugins(&old_home).unwrap();
        assert!(names.contains("always-super"));
        assert!(!names.contains("no-ads"));
        let map = map_of(&[("always-super", "AlwaysSuper"), ("no-ads", "NoAds")]);
        let (flags, skipped) = plan_defaults(
            &OldChoices::default(),
            &map,
            &BTreeSet::new(),
            &BTreeMap::new(),
            Some(&names),
        );
        assert_eq!(
            flags,
            [("plugins.AlwaysSuper.enabled".to_owned(), true)].into_iter().collect()
        );
        assert_eq!(
            skipped.get("no-ads").map(String::as_str),
            Some("not installed in the previous version")
        );
    }

    #[test]
    fn unreadable_plugins_dir_treats_all_as_installed() {
        let fixture = Fixture::new("unreadable");
        let old_home = fixture.path.join("old");
        write_text(&old_home.join("plugins"), "not a directory");
        assert!(installed_plugins(&old_home).is_none());
        let map = map_of(&[("always-super", "AlwaysSuper"), ("no-ads", "NoAds")]);
        let (flags, skipped) = plan_defaults(&OldChoices::default(), &map, &BTreeSet::new(), &BTreeMap::new(), None);
        assert_eq!(flags.len(), 2);
        assert!(skipped.is_empty());
    }

    #[test]
    fn existing_new_settings_stay_untouched_by_defaults() {
        let map = map_of(&[
            ("always-super", "AlwaysSuper"),
            ("no-ads", "NoAds"),
            ("anti-move", "AntiMove"),
        ]);
        let names = installed(&["always-super", "no-ads", "anti-move"]);
        let existing: BTreeMap<String, Value> = [
            ("plugins.AlwaysSuper.enabled".to_owned(), json!(true)),
            ("plugins.NoAds.enabled".to_owned(), json!(false)),
        ]
        .into_iter()
        .collect();
        let (flags, skipped) = plan_defaults(&OldChoices::default(), &map, &BTreeSet::new(), &existing, Some(&names));
        assert_eq!(
            flags,
            [("plugins.AntiMove.enabled".to_owned(), true)].into_iter().collect()
        );
        assert_eq!(
            skipped.get("always-super").map(String::as_str),
            Some("the new setting already exists")
        );
        assert_eq!(
            skipped.get("no-ads").map(String::as_str),
            Some("the new setting already exists")
        );
    }

    #[test]
    fn required_plugins_are_not_enabled_by_defaults() {
        let map = map_of(&[("always-super", "AlwaysSuper"), ("no-ads", "NoAds")]);
        let names = installed(&["always-super", "no-ads"]);
        let required = installed(&["AlwaysSuper"]);
        let (flags, skipped) = plan_defaults(&OldChoices::default(), &map, &required, &BTreeMap::new(), Some(&names));
        assert_eq!(
            flags,
            [("plugins.NoAds.enabled".to_owned(), true)].into_iter().collect()
        );
        assert_eq!(skipped.get("always-super").map(String::as_str), Some("required plugin"));
    }

    #[test]
    fn two_old_names_for_one_plugin_keep_disabled_in_defaults() {
        let old = OldChoices {
            disabled: ["first-old"].into_iter().map(str::to_owned).collect(),
            enabled: ["second-old"].into_iter().map(str::to_owned).collect(),
            ..OldChoices::default()
        };
        let map = map_of(&[("first-old", "Same"), ("second-old", "Same")]);
        let names = installed(&["first-old", "second-old"]);
        let (flags, skipped) = plan_defaults(&old, &map, &BTreeSet::new(), &BTreeMap::new(), Some(&names));
        assert!(flags.is_empty());
        assert_eq!(
            skipped.get("first-old").map(String::as_str),
            Some("disabled in the previous version")
        );
        assert_eq!(
            skipped.get("second-old").map(String::as_str),
            Some("disabled in the previous version")
        );
    }

    #[test]
    fn defaults_marker_makes_second_run_a_noop() {
        let fixture = Fixture::new("defaults-marker");
        let old_home = fixture.path.join("old");
        let new_home = fixture.path.join("new");
        write_text(
            &old_home.join("plugins.json"),
            r#"{"disabled":[],"enabled":[],"settings":{}}"#,
        );
        write_wasm(&old_home, &["always-super"]);
        let plugins = bundled(&["AlwaysSuper", "NoAds"], &[]);
        let settings = std::cell::RefCell::new(BTreeMap::new());
        let mut writes = 0;
        let (_, first_defaults) = run_start(
            Some(&old_home),
            &new_home,
            &plugins,
            || settings.borrow().clone(),
            |key, value| {
                writes += 1;
                settings.borrow_mut().insert(key.to_owned(), value.clone());
            },
        );
        assert_eq!(first_defaults.unwrap().enabled, vec!["AlwaysSuper".to_owned()]);
        assert_eq!(writes, 1);
        let marker_before = std::fs::read_to_string(new_home.join(DEFAULTS_MARKER)).unwrap();
        let (first, defaults) = run_start(
            Some(&old_home),
            &new_home,
            &plugins,
            || settings.borrow().clone(),
            |key, value| {
                writes += 1;
                settings.borrow_mut().insert(key.to_owned(), value.clone());
            },
        );
        assert!(first.is_none());
        assert!(defaults.is_none());
        assert_eq!(writes, 1);
        assert_eq!(
            std::fs::read_to_string(new_home.join(DEFAULTS_MARKER)).unwrap(),
            marker_before
        );
    }

    #[test]
    fn first_marker_present_runs_only_the_defaults_pass() {
        let fixture = Fixture::new("only-defaults");
        let old_home = fixture.path.join("old");
        let new_home = fixture.path.join("new");
        write_text(
            &old_home.join("plugins.json"),
            r#"{"disabled":["always-super"],"enabled":[],"settings":{}}"#,
        );
        write_wasm(&old_home, &["always-super", "no-ads"]);
        write_text(&new_home.join(MARKER), "keep");
        let plugins = bundled(&["AlwaysSuper", "NoAds"], &[]);
        let settings = std::cell::RefCell::new(BTreeMap::new());
        let (first, defaults) = run_start(
            Some(&old_home),
            &new_home,
            &plugins,
            || settings.borrow().clone(),
            |key, value| {
                settings.borrow_mut().insert(key.to_owned(), value.clone());
            },
        );
        assert!(first.is_none());
        assert_eq!(defaults.unwrap().enabled, vec!["NoAds".to_owned()]);
        assert_eq!(std::fs::read_to_string(new_home.join(MARKER)).unwrap(), "keep");
        assert_eq!(
            settings.borrow().keys().cloned().collect::<Vec<_>>(),
            vec!["plugins.NoAds.enabled".to_owned()]
        );
        assert!(new_home.join(DEFAULTS_MARKER).exists());
    }

    #[test]
    fn old_home_without_choices_file_runs_with_empty_choices_and_writes_both_markers() {
        let fixture = Fixture::new("empty-choices");
        let old_home = fixture.path.join("old");
        let new_home = fixture.path.join("new");
        std::fs::create_dir_all(&old_home).unwrap();
        let plugins = bundled(&["AlwaysSuper", "NoAds"], &[]);
        let settings = std::cell::RefCell::new(BTreeMap::new());
        let (first, defaults) = run_start(
            Some(&old_home),
            &new_home,
            &plugins,
            || settings.borrow().clone(),
            |key, value| {
                settings.borrow_mut().insert(key.to_owned(), value.clone());
            },
        );
        let first = first.unwrap();
        assert_eq!(first.enabled_flags, 0);
        assert!(first.choices_missing);
        let defaults = defaults.unwrap();
        assert_eq!(defaults.enabled, vec!["AlwaysSuper".to_owned(), "NoAds".to_owned()]);
        assert!(new_home.join(MARKER).exists());
        assert!(new_home.join(DEFAULTS_MARKER).exists());
        let marker: Value = serde_json::from_str(&std::fs::read_to_string(new_home.join(MARKER)).unwrap()).unwrap();
        assert_eq!(marker["choicesFile"], "no previous choices file");
        assert_eq!(settings.borrow().len(), 2);
    }

    #[test]
    fn no_old_home_writes_nothing() {
        let fixture = Fixture::new("no-old-home");
        let new_home = fixture.path.join("new");
        let plugins = bundled(&["AlwaysSuper", "NoAds"], &[]);
        let mut writes = 0;
        let (first, defaults) = run_start(None, &new_home, &plugins, BTreeMap::new, |_, _| writes += 1);
        assert!(first.is_none());
        assert!(defaults.is_none());
        assert_eq!(writes, 0);
        assert!(!new_home.join(MARKER).exists());
        assert!(!new_home.join(DEFAULTS_MARKER).exists());
    }

    #[test]
    fn owner_shaped_defaults_fixture_turns_on_expected_keys() {
        let fixture = Fixture::new("owner-defaults");
        let old_home = fixture.path.join("old");
        let new_home = fixture.path.join("new");
        let old_settings = json!({
            "disabled": [
                "always-super", "anti-move", "block-keywords", "blur-nsfw", "ctrl-enter-send",
                "font-changer", "no-animations", "no-profile-themes", "reverse-image-search",
                "show-me-your-name", "signature", "silent-message-toggle", "spoiler-mode"
            ],
            "enabled": ["fake-voice", "follow-majority", "mass-mover"],
            "settings": {}
        });
        write_text(&old_home.join("plugins.json"), &old_settings.to_string());
        let owner_installed = [
            "always-expand-roles",
            "always-super",
            "anonymise-file-names",
            "anti-move",
            "anti-ping",
            "bigger-stream-preview",
            "block-keywords",
            "blur-nsfw",
            "bookmarks",
            "call-timer",
            "clear-urls",
            "collapse-channels",
            "command-studio",
            "ctrl-enter-send",
            "dearrow",
            "desktop-themes",
            "disable-call-idle",
            "emoji-spam",
            "fake-nitro",
            "fake-voice",
            "favorite-anything",
            "fix-embeds",
            "follow-majority",
            "font-changer",
            "game-activity-toggle",
            "gif-names",
            "gif-paste",
            "gif-shuffle",
            "hide-composer-buttons",
            "icon-export",
            "in-role",
            "invite-leaderboard",
            "kitty-search",
            "kittycord-badges",
            "kittycord-studio",
            "mass-mover",
            "member-count",
            "message-latency",
            "message-logger",
            "message-tags",
            "more-quick-reactions",
            "move-to-me",
            "native-titlebar",
            "new-guild-settings",
            "no-accidental-calls",
            "no-ads",
            "no-animations",
            "no-blocked-messages",
            "no-f1",
            "no-haptics",
            "no-pending-count",
            "no-profile-themes",
            "no-reply-mention",
            "no-telemetry",
            "notification-volume",
            "permissions-viewer",
            "platform-indicators",
            "questify",
            "quick-delete",
            "read-all",
            "relationship-notifier",
            "reminders",
            "reverse-image-search",
            "scheduled-messages",
            "scroll-speed-fix",
            "send-and-forget",
            "send-timestamps",
            "server-info",
            "server-list-indicators",
            "session-notifier",
            "show-me-your-name",
            "show-timeout-duration",
            "signature",
            "silent-message-toggle",
            "silent-typing",
            "split-large-messages",
            "spoiler-mode",
            "spotify-share",
            "spotify-tweaks",
            "status-watch",
            "taptap",
            "text-replace",
            "timezones",
            "translate",
            "typing-indicator",
            "unsuppress-embeds",
            "user-tags",
            "valid-user",
            "view-icons",
            "view-raw",
            "voice-channel-info",
            "voice-indicator",
            "voice-log",
        ];
        assert_eq!(owner_installed.len(), 93);
        write_wasm(&old_home, &owner_installed);
        let plugins = crate::bridge::bundled_plugins();
        let settings = std::cell::RefCell::new(BTreeMap::new());
        let (first, defaults) = run_start(
            Some(&old_home),
            &new_home,
            &plugins,
            || settings.borrow().clone(),
            |key, value| {
                settings.borrow_mut().insert(key.to_owned(), value.clone());
            },
        );
        let first = first.unwrap();
        let defaults = defaults.unwrap();
        assert_eq!(first.enabled_flags, 14);
        assert_eq!(defaults.enabled.len(), 66);
        let saved = settings.borrow();
        assert_eq!(saved.len(), 80);
        assert_eq!(saved.get("plugins.AlwaysSuper.enabled"), Some(&json!(false)));
        assert_eq!(saved.get("plugins.FollowMajority.enabled"), Some(&json!(true)));
        assert_eq!(saved.get("plugins.NoAds.enabled"), Some(&json!(true)));
        assert_eq!(saved.get("plugins.SpoilerMode.enabled"), Some(&json!(false)));
        assert!(!saved.contains_key("plugins.CollapseChannels.enabled"));
        let marker: Value =
            serde_json::from_str(&std::fs::read_to_string(new_home.join(DEFAULTS_MARKER)).unwrap()).unwrap();
        assert_eq!(marker["enabledCount"], 66);
        assert_eq!(marker["enabled"].as_array().map(Vec::len), Some(66));
    }
}
