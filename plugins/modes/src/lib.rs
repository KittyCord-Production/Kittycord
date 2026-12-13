mod logic;

use std::cell::RefCell;

use exports::sunbird::plugin::ui_handler::Event;
use logic::inner::{
    Mode,
    Trigger,
    best_match,
    clean_games,
    clean_guilds,
    default_mode,

    looks_like_css,
    to_json,
    trigger_label,
    valid_time,
};
use sunbird::plugin::{
    appearance::{
        Look,
        LookError,
        apply_theme,
        theme_css,
    },
    gateway::{
        Filter,
        Subscription,
        subscribe,
    },
    host::{
        defer,
        local_offset,
        now,
        sleep,
    },
    json::{
        Kind as JsonKind,
        Value as Json,
    },
    log::{
        Level,
        write,
    },
    settings::{
        Kind,
        Spec,
        SwitchSpec,
        Value,
        define,
        get,
    },
    storage,
    stores::sql,
    types::Place,
    ui::{
        Align,
        Button,
        ButtonStyle,
        Component,
        Dialog,
        DialogSize,
        Mounted,
        Node,
        Scroll,
        Space,
        Stack,
        Text,
        TextStyle,
        current_place,
        open_dialog,
        toast,
    },
};
use sunbird_sdk::Event as Dispatch;

const KEY: &str = "modes";
const AUTO_KEY: &str = "autoSwitch";
const OPEN_KEY: &str = "openModes";
const CHECK_MS: u32 = 30_000;
const ROOT: u32 = 3;
const CLOSE: u32 = 4;
const FIRST: u32 = 100;

#[derive(sunbird_sdk::FromJson)]
struct Stored {
    #[json(default)]
    modes: Vec<StoredMode>,
    #[json(default)]
    active_id: Option<String>,
}

#[derive(sunbird_sdk::FromJson)]
struct StoredMode {
    #[json(default)]
    id: String,
    #[json(default)]
    name: String,
    #[json(default)]
    css: Option<String>,
    #[json(default)]
    theme_file: Option<String>,
    #[json(default)]
    trigger: Option<StoredTrigger>,
    #[json(default)]
    is_default: bool,
}

#[derive(sunbird_sdk::FromJson)]
struct StoredTrigger {
    #[json(default)]
    kind: String,
    #[json(default)]
    start: Option<String>,
    #[json(default)]
    end: Option<String>,
    #[json(default)]
    guilds: Option<Vec<String>>,
    #[json(default)]
    games: Option<Vec<String>>,
}

impl StoredTrigger {
    fn into_trigger(self) -> Option<Trigger> {
        match self.kind.as_str() {
            "time" => Some(Trigger::Time {
                start: self.start.unwrap_or_default(),
                end: self.end.unwrap_or_default(),
            }),
            "guild" => Some(Trigger::Guild {
                guilds: clean_guilds(&self.guilds.unwrap_or_default()),
            }),
            "game" => Some(Trigger::Game {
                games: clean_games(&self.games.unwrap_or_default()),
            }),
            _ => None,
        }
    }
}

impl StoredMode {
    fn into_mode(self) -> Option<Mode> {
        if self.id.trim().is_empty() {
            return None;
        }
        Some(Mode {
            id: self.id,
            name: self.name.trim().to_owned(),
            css: self.css,
            theme_file: self.theme_file,
            trigger: self.trigger.and_then(StoredTrigger::into_trigger),
            is_default: self.is_default,
        })
    }
}

struct Open {
    _dialog: Mounted,
    scroll: Node,
    list: Node,
    ids: Vec<String>,
    first: u32,
}

#[derive(Default)]
struct Held {
    modes: Vec<Mode>,
    active: Option<String>,
    games: Vec<String>,
    look: Option<Look>,
    manual_until: u64,
    last_best: Option<String>,
    _hooks: Vec<Subscription>,
    open: Option<Open>,
}

thread_local! {
    static HELD: RefCell<Held> = RefCell::new(Held::default());
}

fn load() {
    let Some(raw) = storage::get(KEY) else {
        return;
    };
    let Some(stored) = Stored::parse(&raw) else {
        return;
    };
    let modes: Vec<Mode> = stored.modes.into_iter().filter_map(StoredMode::into_mode).collect();
    let active = stored
        .active_id
        .filter(|id| modes.iter().any(|mode| &mode.id == id));
    HELD.with_borrow_mut(|held| {
        held.modes = modes;
        held.active = active;
    });
}

fn save() {
    let raw = HELD.with_borrow(|held| to_json(&held.modes, held.active.as_deref()));
    if storage::set(KEY, &raw).is_err() {
        write(Level::Warn, "could not save modes");
    }
}

fn auto_on() -> bool {
    match get(AUTO_KEY) {
        Value::Switch(on) => on,
        _ => true,
    }
}

fn local_now() -> String {
    let at = now();
    let offset = local_offset(at).unwrap_or(0);
    let local = (at as i64 + i64::from(offset) * 1000).rem_euclid(86_400_000);
    format!("{:02}:{:02}", local / 3_600_000, (local % 3_600_000) / 60_000)
}

fn pad(id: u64) -> String {
    format!("{id:020}")
}

fn unpad(text: &str) -> Option<u64> {
    text.trim_start_matches('0').parse().ok()
}

async fn guild_of(channel: u64) -> Option<String> {
    let rows = sql(
        "SELECT k FROM channels WHERE k LIKE ? LIMIT 1".to_owned(),
        vec![format!("%:{}", pad(channel))],
    )
    .await
    .ok()?;
    let first = rows.rows.first()?;
    let cell = first.first()?;
    let sunbird::plugin::stores::Cell::Text(text) = cell else {
        return None;
    };
    let guild = unpad(text.split(':').next()?)?;
    (guild != 0).then(|| guild.to_string())
}

async fn current_guild() -> Option<String> {
    match current_place().guild {
        Some(guild) => Some(guild.to_string()),
        None => match current_place().channel {
            Some(channel) => guild_of(channel).await,
            None => None,
        },
    }
}

fn read_games(raw: &Json) {
    let Some(user) = raw.get("user").and_then(|user| user.get("id")) else {
        return;
    };
    let Some(id) = user.text().and_then(|text| text.parse::<u64>().ok()) else {
        return;
    };
    if Some(id) != sunbird::plugin::host::current_user() {
        return;
    }
    let status = raw.get("status").and_then(|status| status.text());
    let activities = raw.get("activities").filter(|value| value.kind() == JsonKind::Array);
    let mut games: Vec<String> = Vec::new();
    if let Some(activities) = activities {
        for activity in activities.items() {
            if activity.get("type").and_then(|value| value.unsigned()) == Some(0)
                && let Some(name) = activity.get("name").and_then(|value| value.text())
            {
                let name = name.trim().to_owned();
                if !name.is_empty() && !games.iter().any(|item| item == &name) {
                    games.push(name);
                }
            }
        }
    }
    if status.as_deref() == Some("offline") {
        games.clear();
    }
    HELD.with_borrow_mut(|held| held.games = games);
}

fn apply_mode(mode: &Mode) -> bool {
    HELD.with_borrow_mut(|held| held.look = None);
    let result = if let Some(file) = &mode.theme_file {
        apply_theme(file).map(Some)
    } else if let Some(css) = &mode.css {
        theme_css(css).map(Some)
    } else {
        Ok(None)
    };
    match result {
        Ok(look) => {
            HELD.with_borrow_mut(|held| {
                held.look = look;
                held.active = Some(mode.id.clone());
            });
            save();
            true
        },
        Err(LookError::NotOnThisPlatform) => {
            toast("This Discord build can't be themed.");
            false
        },
        Err(LookError::Failed(why)) => {
            toast(&why);
            false
        },
    }
}

async fn evaluate() {
    if !auto_on() {
        return;
    }
    let (modes, active, games, manual) = HELD.with_borrow(|held| {
        let manual = now() < held.manual_until;
        (
            held.modes.clone(),
            held.active.clone(),
            held.games.clone(),
            manual,
        )
    });
    if manual || !modes.iter().any(|mode| mode.trigger.is_some()) {
        return;
    }
    let guild = current_guild().await;
    let best = best_match(&modes, &local_now(), guild.as_deref(), &games);
    let best_id = best.map(|mode| mode.id.clone());
    let current = HELD.with_borrow(|held| held.last_best.clone());
    if current == best_id && best_id.is_some() {
        return;
    }
    HELD.with_borrow_mut(|held| held.last_best = best_id.clone());
    match best {
        Some(mode) if active.as_deref() != Some(mode.id.as_str()) => {
            let mode = mode.clone();
            if apply_mode(&mode) {
                toast(&format!("Switched to {}.", mode.name));
            }
        },
        None => {
            if let Some(def) = default_mode(&modes) {
                let def = def.clone();
                if active.as_deref() != Some(def.id.as_str()) && apply_mode(&def) {
                    toast(&format!("Switched to {}.", def.name));
                }
            }
        },
        _ => {},
    }
}

const fn stack(gap: Space, align: Align) -> Stack {
    Stack {
        gap,
        align,
        wrap: false,
    }
}

fn node(tag: u32, component: &Component) -> Option<Node> {
    Node::create(tag, component).ok()
}

fn text_node(value: &str, style: TextStyle) -> Option<Node> {
    node(
        0,
        &Component::Text(Text {
            value: value.to_owned(),
            style,
            color: None,
        }),
    )
}

fn button(tag: u32, label: &str, style: ButtonStyle) -> Option<Node> {
    node(
        tag,
        &Component::Button(Button {
            label: label.to_owned(),
            icon: None,
            style,
            active: false,
            disabled: false,
        }),
    )
}

fn rows() -> Option<(Node, Vec<String>, u32)> {
    let list = node(0, &Component::Column(stack(Space::Md, Align::Stretch)))?;
    let (modes, active) = HELD.with_borrow(|held| (held.modes.clone(), held.active.clone()));
    if modes.is_empty() {
        list.insert(
            &text_node(
                "No modes yet. Add one in the Modes settings, with a theme file or theme CSS and a trigger.",
                TextStyle::Muted,
            )?,
            None,
        );
        return Some((list, Vec::new(), FIRST));
    }
    let mut ids = Vec::new();
    for (index, mode) in modes.iter().enumerate() {
        let tag = FIRST + index as u32 * 3;
        let row = node(0, &Component::Row(stack(Space::Md, Align::Center)))?;
        let details = node(0, &Component::Column(stack(Space::Xs, Align::Start)))?;
        let mut title = mode.name.clone();
        if active.as_deref() == Some(mode.id.as_str()) {
            title.push_str(" (active)");
        }
        if mode.is_default {
            title.push_str(" (default)");
        }
        details.insert(&text_node(&title, TextStyle::Heading)?, None);
        let label = trigger_label(mode);
        if !label.is_empty() {
            details.insert(&text_node(&label, TextStyle::Muted)?, None);
        }
        row.insert(&details, None);
        row.insert(&button(tag, "Activate", ButtonStyle::Secondary)?, None);
        row.insert(&button(tag + 1, "Delete", ButtonStyle::Secondary)?, None);
        if mode.is_default {
            row.insert(&button(tag + 2, "Default", ButtonStyle::Secondary)?, None);
        } else {
            row.insert(&button(tag + 2, "Make default", ButtonStyle::Secondary)?, None);
        }
        list.insert(&row, None);
        ids.push(mode.id.clone());
    }
    Some((list, ids, FIRST))
}

fn show() -> bool {
    let Some((list, ids, first)) = rows() else {
        return false;
    };
    let root = match node(ROOT, &Component::Column(stack(Space::Md, Align::Stretch))) {
        Some(root) => root,
        None => return false,
    };
    let scroll = match node(
        0,
        &Component::Scroll(Scroll {
            max_height: Some(480),
            columns: 1,
        }),
    ) {
        Some(scroll) => scroll,
        None => return false,
    };
    scroll.insert(&list, None);
    root.insert(&scroll, None);
    let footer = match node(0, &Component::Row(stack(Space::Sm, Align::Center))) {
        Some(footer) => footer,
        None => return false,
    };
    let Some(close) = button(CLOSE, "Close", ButtonStyle::Secondary) else {
        return false;
    };
    footer.insert(&close, None);
    let dialog = match open_dialog(
        &Dialog {
            title: "Modes".to_owned(),
            subtitle: Some("Switch your theme by time, game or open server.".to_owned()),
            size: DialogSize::Medium,
        },
        &root,
        Some(&footer),
    ) {
        Ok(dialog) => dialog,
        Err(_) => return false,
    };
    HELD.with_borrow_mut(|held| {
        held.open = Some(Open {
            _dialog: dialog,
            scroll,
            list,
            ids,
            first,
        });
    });
    true
}

fn redraw() {
    let Some((list, ids, first)) = rows() else {
        return;
    };
    HELD.with_borrow_mut(|held| {
        if let Some(open) = held.open.as_mut() {
            open.scroll.remove(&open.list);
            open.scroll.insert(&list, None);
            open.list = list;
            open.ids = ids;
            open.first = first;
        }
    });
}

fn delete_mode(id: &str) {
    HELD.with_borrow_mut(|held| {
        let was_active = held.active.as_deref() == Some(id);
        held.modes.retain(|mode| mode.id != id);
        if was_active {
            held.look = None;
            held.active = None;
        }
        if held.last_best.as_deref() == Some(id) {
            held.last_best = None;
        }
    });
    save();
    redraw();
}

fn set_default(id: &str) {
    HELD.with_borrow_mut(|held| {
        for mode in &mut held.modes {
            mode.is_default = mode.id == id;
        }
    });
    save();
    redraw();
}

fn activate(id: &str) {
    let mode = HELD.with_borrow(|held| held.modes.iter().find(|mode| mode.id == id).cloned());
    let Some(mode) = mode else {
        return;
    };
    HELD.with_borrow_mut(|held| held.manual_until = now() + 10 * 60 * 1000);
    if apply_mode(&mode) {
        toast(&format!("Switched to {}.", mode.name));
    }
    redraw();
}

fn add_mode(spec: &str) -> Result<(), String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err("Add a mode with a name, a theme file or theme CSS, and a trigger.".to_owned());
    }
    let (head, rest) = match trimmed.split_once('|') {
        Some(pair) => pair,
        None => {
            return Err(
                "Format: Name | file:theme.css | time 23:00 07:00. Use css: followed by theme CSS, or guild: followed by server IDs.".to_owned(),
            );
        },
    };
    let name = head.trim();
    if name.is_empty() || name.len() > 60 {
        return Err("Give the mode a name (up to 60 characters).".to_owned());
    }
    let rest = rest.trim();
    let (kind, css, theme_file) = if let Some(file) = rest.strip_prefix("file:") {
        ("file", None, Some(file.trim().to_owned()))
    } else if let Some(css) = rest.strip_prefix("css:") {
        ("css", Some(css.trim().to_owned()), None)
    } else {
        return Err("Use file: or css: for the theme.".to_owned());
    };
    if theme_file.as_deref().is_some_and(|file| file.is_empty() || file.len() > 200) {
        return Err("Give a theme file name.".to_owned());
    }
    if css.as_deref().is_some_and(|css| !looks_like_css(css)) {
        return Err("That does not look like theme CSS.".to_owned());
    }
    let (_head, tail) = match rest.rsplit_once('|') {
        Some(pair) => pair,
        None => (kind, ""),
    };
    let tail = tail.trim();
    let trigger = if tail.is_empty() {
        None
    } else if let Some(times) = tail.strip_prefix("time ") {
        let parts: Vec<&str> = times.split_whitespace().collect();
        if parts.len() != 2 || !valid_time(parts[0]) || !valid_time(parts[1]) {
            return Err("Time trigger looks like: time 23:00 07:00.".to_owned());
        }
        Some(Trigger::Time {
            start: parts[0].to_owned(),
            end: parts[1].to_owned(),
        })
    } else if let Some(ids) = tail.strip_prefix("guild ") {
        let guilds = clean_guilds(&ids.split_whitespace().map(str::to_owned).collect::<Vec<_>>());
        if guilds.is_empty() {
            return Err("Guild trigger needs at least one server ID.".to_owned());
        }
        Some(Trigger::Guild { guilds })
    } else if let Some(games) = tail.strip_prefix("game ") {
        let games = clean_games(&[games.trim().to_owned()]);
        if games.is_empty() {
            return Err("Game trigger needs a game name.".to_owned());
        }
        Some(Trigger::Game { games })
    } else {
        return Err("Trigger options: time 23:00 07:00, guild ID, or game Name.".to_owned());
    };
    let id = format!("mode{}", now());
    HELD.with_borrow_mut(|held| {
        if trigger.is_some() {
            for mode in &mut held.modes {
                mode.is_default = false;
            }
        }
        let is_default = held.modes.is_empty() && trigger.is_none();
        held.modes.push(Mode {
            id: id.clone(),
            name: name.to_owned(),
            css,
            theme_file,
            trigger,
            is_default,
        });
    });
    save();
    redraw();
    Ok(())
}

fn switch_spec(key: &str, title: &str, description: &str, default: bool) -> Spec {
    Spec {
        key: key.to_owned(),
        title: title.to_owned(),
        description: Some(description.to_owned()),
        kind: Kind::Switch(SwitchSpec {
            default,
            holds: None,
        }),
    }
}

struct Modes;

#[sunbird_sdk::plugin(
    platform: "desktop",
    grants: [gateway],
    description: "Switch your theme by time of day, running game or open server, with one tap or on its own",
    version: "0.1.0",
    author: "Kittycord",
    enabled: false
)]
impl Plugin for Modes {
    async fn init() -> Result<(), String> {
        define(&[
            switch_spec(
                AUTO_KEY,
                "Auto switch",
                "Let modes switch themselves based on their triggers.",
                true,
            ),
            Spec {
                key: "addMode".to_owned(),
                title: "Add a mode".to_owned(),
                description: Some(
                    "Format: Name | file:theme.css | time 23:00 07:00. Use css: with theme CSS, guild: with server IDs, or game: with a game name. Leave the trigger off for a manual mode."
                        .to_owned(),
                ),
                kind: Kind::Text(String::new()),
            },
            Spec {
                key: OPEN_KEY.to_owned(),
                title: "Open Modes".to_owned(),
                description: Some("List, activate and delete your modes.".to_owned()),
                kind: Kind::Button(None),
            },
        ]);
        load();
        let all = Filter {
            channel: None,
            guild: None,
            author: None,
        };
        let hooks = ["PRESENCE_UPDATE", "PRESENCES_REPLACE", Dispatch::ReadySupplemental.name()]
            .into_iter()
            .filter_map(|event| subscribe(0, event, all).ok())
            .collect();
        HELD.with_borrow_mut(|held| held._hooks = hooks);
        defer(0, 0);
        Ok(())
    }

    async fn deferred(_tag: u32, _id: u64) {
        loop {
            evaluate().await;
            sleep(CHECK_MS).await;
        }
    }

    async fn gateway_event(_tag: u32, payload: &sunbird::plugin::gateway::Payload) {
        if payload.event() == Dispatch::ReadySupplemental.name()
            || payload.event() == "PRESENCES_REPLACE"
            || payload.event() == "PRESENCE_UPDATE"
        {
            read_games(&payload.json());
        }
    }

    async fn setting_changed(key: String, value: Value) {
        if key == "addMode"
            && let Value::Text(spec) = value
            && !spec.trim().is_empty()
        {
            match add_mode(&spec) {
                Ok(()) => toast("Mode added. Open Modes to use it."),
                Err(why) => toast(&why),
            }
        }
    }

    async fn setting_pressed(key: String) {
        if key == OPEN_KEY && !show() {
            toast("Could not open Modes.");
        }
    }

    async fn ui_event(tag: u32, event: Event, _place: Place) {
        let open = HELD.with_borrow(|held| held.open.as_ref().map(|open| (open.first, open.ids.clone())));
        let Some((first, ids)) = open else {
            return;
        };
        match event {
            Event::Dismissed if tag == ROOT => HELD.with_borrow_mut(|held| held.open = None),
            Event::Press if tag == CLOSE => HELD.with_borrow_mut(|held| held.open = None),
            Event::Press => {
                let offset = tag.saturating_sub(first);
                let index = usize::try_from(offset / 3).ok();
                let Some(index) = index else {
                    return;
                };
                let Some(id) = ids.get(index) else {
                    return;
                };
                match offset % 3 {
                    0 => activate(id),
                    1 => delete_mode(id),
                    _ => set_default(id),
                }
            },
            _ => {},
        }
    }
}
