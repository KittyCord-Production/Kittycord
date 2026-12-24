pub mod picker;

// Cross-plugin slash command registry (mirrors original Equicord's src/api/Commands).
// Each plugin executes its own command handler in its isolated QuickJS sandbox while
// sharing metadata here so `/eqhelp` and `equicord.commands.list()` see all active commands.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub struct CommandEntry {
    pub owner: String,
    pub name: String,
    pub description: String,
    pub usage: String,
    pub options: Vec<CommandOption>,
}

#[derive(Clone, Debug)]
pub struct CommandOption {
    pub name: String,
    pub description: String,
    pub kind: u8,
    pub required: bool,
    pub choices: bool,
}

pub const SUB_COMMAND: u8 = 1;

const DISCORD_EPOCH: u64 = 1_420_070_400_000;

/// A snowflake for the current time, never the same twice. No leading "-" as upstream, Phoenix rejects negative ids.
pub fn generate_id() -> String {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let now = millis.saturating_sub(DISCORD_EPOCH) << 22;
    let mut last = LAST.load(Ordering::Relaxed);
    loop {
        let next = now.max(last + 1);
        match LAST.compare_exchange_weak(last, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next.to_string(),
            Err(other) => last = other,
        }
    }
}

/// Shows a message only this client sees. `message` is its content or an object of message fields.
pub fn send_bot_message(channel_id: &str, message: &Value) -> Value {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    // Civil date from days since 1970, Howard Hinnant's algorithm.
    let days = (millis / 86_400_000) as i64 + 719_468;
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let seconds = millis / 1000 % 86_400;
    let timestamp = format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        millis % 1000
    );

    let mut full = json!({
        "id": generate_id(),
        "channel_id": channel_id,
        "type": 0,
        "content": "",
        "flags": 64,
        "timestamp": timestamp,
        "edited_timestamp": null,
        "tts": false,
        "mention_everyone": false,
        "mentions": [],
        "mention_roles": [],
        "attachments": [],
        "embeds": [],
        "components": [],
        "pinned": false,
    });
    let guild_id = crate::api::state::query("channel", channel_id, "")["guild_id"].clone();
    if !guild_id.is_null() {
        full["guild_id"] = guild_id;
    }
    let mut author = json!({
        "id": "1",
        "username": "Kittycord",
        "discriminator": "0000",
        "global_name": null,
        "avatar": null,
        "bot": true,
    });
    match message {
        Value::String(content) => full["content"] = json!(content),
        Value::Object(fields) => {
            for (key, value) in fields {
                match key.as_str() {
                    "title" => {}
                    "author" => {
                        for (key, value) in value.as_object().into_iter().flatten() {
                            author[key.as_str()] = value.clone();
                        }
                    }
                    _ => full[key.as_str()] = value.clone(),
                }
            }
        }
        _ => {}
    }
    full["author"] = author;
    if let Some(title) = message["title"].as_str().filter(|title| !title.is_empty()) {
        full["content"] = match full["content"].as_str().filter(|content| !content.is_empty()) {
            Some(content) => json!(format!("**{title}**\n{content}")),
            None => json!(title),
        };
    }

    let channel = full["channel_id"].as_str().unwrap_or_default();
    let shown = !channel.is_empty()
        && channel.bytes().all(|byte| byte.is_ascii_digit())
        && crate::api::gateway::dispatch_local("MESSAGE_CREATE", &full.to_string()).is_ok();
    if !shown {
        let embed = &full["embeds"][0];
        let text = full["content"]
            .as_str()
            .filter(|content| !content.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                [&embed["title"], &embed["description"]]
                    .into_iter()
                    .filter_map(|part| part.as_str().filter(|part| !part.is_empty()))
                    .collect::<Vec<_>>()
                    .join(": ")
            });
        if !text.is_empty()
            && let Err(err) = crate::plugins::natives::call("showToast", &json!([text]))
        {
            crate::log(&format!("commands: a bot message was not shown: {err}"));
        }
    }
    full
}

/// The value of the option `name` in a command's arguments.
#[allow(dead_code)]
pub fn find_option<'a>(args: &'a [Value], name: &str) -> Option<&'a Value> {
    args.iter()
        .find(|arg| arg["name"] == name)
        .map(|arg| &arg["value"])
        .filter(|value| !value.is_null())
}

fn options(definition: &Value) -> Vec<CommandOption> {
    definition["options"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|option| {
            let choices: Vec<&str> = option["choices"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|choice| choice["name"].as_str())
                .collect();
            let description = option["description"].as_str().unwrap_or_default();
            Some(CommandOption {
                name: option["name"].as_str()?.to_owned(),
                description: if choices.is_empty() {
                    description.to_owned()
                } else {
                    format!("{description} ({})", choices.join(", "))
                },
                kind: option["type"].as_u64().and_then(|kind| kind.try_into().ok())?,
                required: option["required"].as_bool().unwrap_or(false),
                choices: !choices.is_empty(),
            })
        })
        .collect()
}

static COMMANDS: RwLock<Vec<CommandEntry>> = RwLock::new(Vec::new());
static NATIVE_ARGS: Mutex<Option<(String, Value)>> = Mutex::new(None);
pub const MOST_UPLOADS: usize = 32;
pub static NEXT_UPLOAD: AtomicU64 = AtomicU64::new(0);
/// Files picked for ATTACHMENT options: upload id, the plugin whose command got it, path.
pub static UPLOADS: Mutex<Vec<(u64, String, PathBuf)>> = Mutex::new(Vec::new());

pub fn set_native_args(text: String, args: Value) {
    *NATIVE_ARGS.lock().unwrap_or_else(|e| e.into_inner()) = Some((text, args));
}

pub fn take_native_args(content: &str) -> Option<String> {
    let mut pending = NATIVE_ARGS.lock().unwrap_or_else(|e| e.into_inner());
    if pending.as_ref()?.0.trim() != content.trim() {
        return None;
    }
    pending.take().map(|(_, args)| args.to_string())
}
static VERSION: AtomicU64 = AtomicU64::new(0);

#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
pub fn version() -> u64 {
    VERSION.load(Ordering::Acquire)
}

#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
pub fn has_command(name: &str) -> bool {
    let key = name.trim().trim_start_matches('/').to_ascii_lowercase();
    if key.is_empty() {
        return false;
    }
    COMMANDS
        .read()
        .map(|list| list.iter().any(|e| e.name == key))
        .unwrap_or(false)
}

#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
pub fn all_entries() -> Vec<CommandEntry> {
    let Ok(list) = COMMANDS.read() else {
        return Vec::new();
    };
    let mut sorted = list.clone();
    sorted.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.owner.cmp(&b.owner)));
    sorted
}

pub fn register(owner: &str, name: &str, definition: &Value) -> bool {
    let Ok(mut list) = COMMANDS.write() else {
        return false;
    };
    if list.iter().any(|entry| entry.name == name) {
        return false;
    }
    let options = options(definition);
    let usage = definition["usage"].as_str().map(str::to_owned).unwrap_or_else(|| {
        options.iter().fold(format!("/{name}"), |usage, option| {
            if option.required || option.kind == SUB_COMMAND {
                format!("{usage} <{}>", option.name)
            } else {
                format!("{usage} [{}]", option.name)
            }
        })
    });
    list.push(CommandEntry {
        owner: owner.to_owned(),
        name: name.to_owned(),
        description: definition["description"].as_str().unwrap_or_default().to_owned(),
        usage,
        options,
    });
    VERSION.fetch_add(1, Ordering::Release);
    true
}

pub fn unregister(owner: &str, name: &str) {
    if let Ok(mut list) = COMMANDS.write() {
        let before = list.len();
        list.retain(|e| !(e.owner == owner && e.name == name));
        if list.len() != before {
            VERSION.fetch_add(1, Ordering::Release);
        }
    }
}

pub fn clear_owner(owner: &str) {
    if let Ok(mut list) = COMMANDS.write() {
        let before = list.len();
        list.retain(|e| e.owner != owner);
        if list.len() != before {
            VERSION.fetch_add(1, Ordering::Release);
        }
    }
}

pub fn list() -> Value {
    let Ok(list) = COMMANDS.read() else {
        return json!([]);
    };
    let mut sorted = list.clone();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    Value::Array(
        sorted
            .into_iter()
            .map(|e| {
                json!({
                    "plugin": e.owner,
                    "name": e.name,
                    "description": e.description,
                    "usage": e.usage,
                })
            })
            .collect(),
    )
}
