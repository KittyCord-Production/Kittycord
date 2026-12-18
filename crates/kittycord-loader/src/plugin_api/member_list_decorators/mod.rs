pub mod header;
pub mod rows;

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::api::styles;
use crate::components::gpui::Gpui;
use crate::components::plugin_modal::parse_color;

const ASK_AGAIN: Duration = Duration::from_secs(1);
const MOST_ROWS: usize = 1024;
const MOST_ITEMS: usize = 8;
const MOST_TEXT: usize = 128;
const MOST_URL: usize = 512;
const MUTED: [f32; 4] = [0.63, 0.06, 0.65, 1.0];
const DEFAULT_SIZE: f32 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Row {
    Member { guild: u64, user: u64, owner: bool },
    Dm { channel: u64 },
}

impl Row {
    fn payload(self) -> Value {
        let id = |id: u64| if id == 0 { String::new() } else { id.to_string() };
        match self {
            Row::Member { guild, user, owner } => json!({
                "type": "guild", "guildId": id(guild), "userId": id(user), "channelId": "", "isOwner": owner,
            }),
            Row::Dm { channel } => json!({
                "type": "dm", "guildId": "", "userId": "", "channelId": id(channel), "isOwner": false,
            }),
        }
    }

    fn parse(payload: &Value) -> Option<Row> {
        let id = |field: &str| payload[field].as_str().and_then(|id| id.parse().ok());
        match payload["type"].as_str()? {
            "guild" => Some(Row::Member {
                guild: id("guildId").unwrap_or(0),
                user: id("userId")?,
                owner: payload["isOwner"] == true,
            }),
            "dm" => Some(Row::Dm {
                channel: id("channelId")?,
            }),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OnlyIn {
    Guilds,
    Dms,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Icon {
    Native(String),
    Picture(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Decoration {
    pub icon: Option<Icon>,
    pub text: Option<String>,
    pub tooltip: Option<String>,
    pub color: [f32; 4],
    pub background: Option<[f32; 4]>,
    pub size: f32,
    // The payload of the click event, None when the plugin does not listen.
    pub click: Option<String>,
}

impl Decoration {
    fn parse(value: &Value) -> Option<Decoration> {
        let text = |field: &str| {
            let text: String = value[field].as_str()?.trim().chars().take(MOST_TEXT).collect();
            (!text.is_empty()).then_some(text)
        };
        let color = |field: &str, fallback: [f32; 4]| {
            let raw = value[field].as_str();
            raw.and_then(styles::parse_css_color)
                .map_or_else(|| parse_color(raw, fallback), |(color, _)| color)
        };
        let icon = value["icon"].as_str().and_then(|icon| {
            if icon.starts_with("https://") {
                return (icon.len() <= MOST_URL).then(|| Icon::Picture(icon.to_owned()));
            }
            Gpui.has_icon(icon).then(|| Icon::Native(icon.to_owned()))
        });
        let decoration = Decoration {
            icon,
            text: text("text"),
            tooltip: text("tooltip"),
            color: color("color", MUTED),
            background: value["background"].is_string().then(|| color("background", MUTED)),
            size: value["size"]
                .as_f64()
                .map_or(DEFAULT_SIZE, |size| size.clamp(8.0, 24.0) as f32),
            click: None,
        };
        (decoration.icon.is_some() || decoration.text.is_some()).then_some(decoration)
    }
}

struct Registration {
    owner: String,
    identifier: String,
    only_in: Option<OnlyIn>,
}

impl Registration {
    fn shows_in(&self, row: Row) -> bool {
        !matches!(
            (self.only_in, row),
            (Some(OnlyIn::Guilds), Row::Dm { .. }) | (Some(OnlyIn::Dms), Row::Member { .. })
        )
    }
}

struct Answers {
    asked: Instant,
    shown: HashMap<(String, String), Vec<Decoration>>,
}

struct Registry {
    registrations: Vec<Registration>,
    answers: Option<HashMap<Row, Answers>>,
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    registrations: Vec::new(),
    answers: None,
});

fn registry() -> MutexGuard<'static, Registry> {
    REGISTRY.lock().unwrap_or_else(|err| err.into_inner())
}

fn redraw() {
    let _ = crate::plugin_api::notifications::on_app(Gpui::notify_current_view);
}

pub fn register(owner: &str, payload: &Value) -> Result<(), String> {
    let identifier = payload["identifier"]
        .as_str()
        .filter(|identifier| !identifier.is_empty())
        .ok_or("a member list decorator needs an identifier")?;
    let only_in = match payload["onlyIn"].as_str() {
        None => None,
        Some("guilds") => Some(OnlyIn::Guilds),
        Some("dms") => Some(OnlyIn::Dms),
        Some(other) => return Err(format!("onlyIn is \"guilds\" or \"dms\", not \"{other}\"")),
    };
    {
        let mut registry = registry();
        // Adding an identifier again keeps its place, like the Map in Equicord.
        match registry
            .registrations
            .iter_mut()
            .find(|known| known.owner == owner && known.identifier == identifier)
        {
            Some(known) => known.only_in = only_in,
            None => registry.registrations.push(Registration {
                owner: owner.to_owned(),
                identifier: identifier.to_owned(),
                only_in,
            }),
        }
    }
    refresh(None);
    redraw();
    Ok(())
}

pub fn unregister(owner: &str, identifier: &str) {
    drop_where(|known| known.owner == owner && known.identifier == identifier);
}

pub fn clear_owner(owner: &str) {
    drop_where(|known| known.owner == owner);
}

fn drop_where(gone: impl Fn(&Registration) -> bool) {
    {
        let mut registry = registry();
        let before = registry.registrations.len();
        registry.registrations.retain(|known| !gone(known));
        if registry.registrations.len() == before {
            return;
        }
        let Registry { registrations, answers } = &mut *registry;
        for row in answers.iter_mut().flat_map(HashMap::values_mut) {
            row.shown.retain(|(owner, identifier), _| {
                registrations
                    .iter()
                    .any(|known| known.owner == *owner && known.identifier == *identifier)
            });
        }
    }
    redraw();
}

fn ask(rows: &[Row]) {
    if !rows.is_empty() {
        let rows: Vec<_> = rows.iter().map(|row| row.payload()).collect();
        crate::bridge::dispatch_event("equicord:member-decorators", json!({ "rows": rows }));
    }
}

// Asks for the rows drawn so far again, or for those of one user. A DM row does not say whose it is.
pub fn refresh(user: Option<u64>) {
    let mut rows = Vec::new();
    for (&row, answers) in registry().answers.iter_mut().flatten() {
        if matches!((user, row), (Some(user), Row::Member { user: shown, .. }) if user != shown) {
            continue;
        }
        answers.asked = Instant::now();
        rows.push(row);
    }
    ask(&rows);
}

pub fn answer(owner: &str, payload: &Value) {
    let (Some(row), Some(answered)) = (Row::parse(payload), payload["decorators"].as_array()) else {
        return;
    };
    let mut changed = false;
    {
        let mut registry = registry();
        let Registry { registrations, answers } = &mut *registry;
        let Some(known) = answers.as_mut().and_then(|answers| answers.get_mut(&row)) else {
            return;
        };
        for entry in answered {
            let Some(identifier) = entry["identifier"].as_str() else {
                continue;
            };
            if !registrations
                .iter()
                .any(|known| known.owner == owner && known.identifier == identifier)
            {
                continue;
            }
            let items = entry["items"].as_array().map_or(&[][..], Vec::as_slice);
            let decorations: Vec<_> = items
                .iter()
                .take(MOST_ITEMS)
                .enumerate()
                .filter_map(|(index, item)| {
                    let click = (item["clickable"] == true).then(|| {
                        let mut click = row.payload();
                        click["owner"] = json!(owner);
                        click["identifier"] = json!(identifier);
                        click["index"] = json!(index);
                        click.to_string()
                    });
                    Some(Decoration {
                        click,
                        ..Decoration::parse(item)?
                    })
                })
                .collect();
            let shown = known
                .shown
                .entry((owner.to_owned(), identifier.to_owned()))
                .or_default();
            if *shown != decorations {
                *shown = decorations;
                changed = true;
            }
        }
    }
    if changed {
        redraw();
    }
}

pub fn for_row(row: Row) -> Vec<Decoration> {
    let (shown, asks) = {
        let mut registry = registry();
        let Registry { registrations, answers } = &mut *registry;
        if !registrations.iter().any(|known| known.shows_in(row)) {
            return Vec::new();
        }
        let answers = answers.get_or_insert_default();
        if answers.len() >= MOST_ROWS && !answers.contains_key(&row) {
            answers.clear();
        }
        let first = !answers.contains_key(&row);
        let answers = answers.entry(row).or_insert_with(|| Answers {
            asked: Instant::now(),
            shown: HashMap::new(),
        });
        let asks = first || answers.asked.elapsed() >= ASK_AGAIN;
        if asks {
            answers.asked = Instant::now();
        }
        let shown = registrations
            .iter()
            .filter(|known| known.shows_in(row))
            .filter_map(|known| answers.shown.get(&(known.owner.clone(), known.identifier.clone())))
            .flatten()
            .cloned()
            .collect();
        (shown, asks)
    };
    if asks {
        ask(&[row]);
    }
    shown
}

pub fn clicked(click: &str) {
    if let Ok(payload) = serde_json::from_str(click) {
        crate::bridge::dispatch_event("equicord:member-decorator-click", payload);
    }
}
