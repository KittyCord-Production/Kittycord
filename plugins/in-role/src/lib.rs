mod members;

use std::cell::RefCell;

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
    commands::{
        Argument,
        Command,
        Outcome,
        Parameter,
        ParameterKind,
        Value as CommandValue,
        declare,
    },
    json::Value as Json,
    log::{
        Level,
        write,
    },
    stores::{
        Cell,
        sql,
    },
    types::Place,
    ui::{
        Align,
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
        open_dialog,
        toast,
    },
};

const TAG: u32 = 0;
const ROOT: u32 = 1;
const LIST_HEIGHT: u32 = 420;

struct Open {
    _dialog: Mounted,
}

thread_local! {
    static HELD: RefCell<Option<Command>> = const { RefCell::new(None) };
    static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
}

fn stack(gap: Space, align: Align) -> Stack {
    Stack {
        gap,
        align,
        wrap: false,
    }
}

fn node(tag: u32, component: &Component) -> Result<Node, String> {
    Node::create(tag, component).map_err(|err| err.name().to_owned())
}

fn text(value: &str, style: TextStyle) -> Result<Node, String> {
    node(
        0,
        &Component::Text(Text {
            value: value.to_owned(),
            style,
            color: None,
        }),
    )
}

fn cell_text(cell: Option<&Cell>) -> Option<String> {
    match cell? {
        Cell::Text(text) if !text.is_empty() => Some(text.clone()),
        Cell::Blob(bytes) => String::from_utf8(bytes.clone()).ok().filter(|t| !t.is_empty()),
        Cell::Integer(value) => Some(value.to_string()),
        _ => None,
    }
}

async fn row_value(table: &str, key: &str) -> Option<Json> {
    let rows = sql(
        format!("SELECT CAST(v AS TEXT) AS v FROM {table} WHERE k = ? LIMIT 1"),
        vec![key.to_owned()],
    ).await.ok()?;
    let index = rows.columns.iter().position(|name| name == "v")?;
    let text = cell_text(rows.rows.first()?.get(index))?;
    Json::parse(&text)
}

async fn guild_of(place: &Place) -> Option<u64> {
    if let Some(guild) = place.guild {
        return Some(guild);
    }
    let channel = place.channel?;
    let rows = sql(
        "SELECT k FROM channels WHERE k LIKE ? LIMIT 1".to_owned(),
        vec![format!("%:{}", members::pad(channel))],
    ).await.ok()?;
    let index = rows.columns.iter().position(|name| name == "k")?;
    let key = cell_text(rows.rows.first()?.get(index))?;
    Some(members::unpad(key.split(':').next()?)).filter(|guild| *guild != 0)
}

fn role_name(guild: &Json, role_id: u64) -> String {
    let roles = guild.get("roles");
    let found = match roles {
        Some(value) if value.kind() == sunbird::plugin::json::Kind::Array => value
            .items()
            .iter()
            .find(|item| item.get("id").and_then(|id| id.unsigned()) == Some(role_id))
            .and_then(|item| item.get("name"))
            .and_then(|name| name.text()),
        Some(value) if value.kind() == sunbird::plugin::json::Kind::Object => value
            .entries()
            .into_iter()
            .map(|(_, item)| item)
            .find(|item| item.get("id").and_then(|id| id.unsigned()) == Some(role_id))
            .and_then(|item| item.get("name"))
            .and_then(|name| name.text()),
        _ => None,
    };
    found.unwrap_or_else(|| role_id.to_string())
}

fn member_roles(member: &Json) -> Vec<u64> {
    member
        .get("roles")
        .map(|roles| roles.items().iter().filter_map(|role| role.unsigned()).collect())
        .unwrap_or_default()
}

fn display_name(member: &Json, user_id: u64) -> String {
    let nick = member.get("nick").and_then(|nick| nick.text()).filter(|nick| !nick.is_empty());
    if let Some(nick) = nick {
        return nick;
    }
    let user = member.get("user");
    let field = |key: &str| {
        user.as_ref()
            .and_then(|user| user.get(key))
            .and_then(|value| value.text())
            .filter(|value| !value.is_empty())
    };
    field("global_name").or_else(|| field("username")).unwrap_or_else(|| user_id.to_string())
}

async fn cached_name(user_id: u64) -> Option<String> {
    let user = row_value("users", &members::pad(user_id)).await?;
    let field = |key: &str| {
        user.get(key)
            .and_then(|value| value.text())
            .filter(|value| !value.is_empty())
    };
    field("global_name").or_else(|| field("username"))
}

async fn members_in(guild_id: u64, role_id: u64) -> Vec<(u64, String)> {
    let rows = match sql(
        "SELECT k, CAST(v AS TEXT) AS v FROM members WHERE k LIKE ?".to_owned(),
        vec![format!("{}:%", members::pad(guild_id))],
    ).await {
        Ok(rows) => rows,
        Err(err) => {
            write(Level::Warn, &format!("in-role: {err}"));
            return Vec::new();
        },
    };
    let key_index = rows.columns.iter().position(|name| name == "k").unwrap_or(0);
    let value_index = rows.columns.iter().position(|name| name == "v").unwrap_or(1);
    let mut found = Vec::new();
    for row in &rows.rows {
        let Some(text) = cell_text(row.get(value_index)) else {
            continue;
        };
        let Some(member) = Json::parse(&text) else {
            continue;
        };
        if !members::has_role(&member_roles(&member), role_id) {
            continue;
        }
        let user_id = cell_text(row.get(key_index))
            .and_then(|key| key.rsplit(':').next().map(str::to_owned))
            .and_then(|key| key.parse::<u64>().ok())
            .or_else(|| member.get("user").and_then(|user| user.get("id")).and_then(|id| id.unsigned()))
            .unwrap_or(0);
        if user_id == 0 {
            continue;
        }
        let mut name = display_name(&member, user_id);
        if name == user_id.to_string()
            && let Some(cached) = cached_name(user_id).await
        {
            name = cached;
        }
        found.push((user_id, name));
    }
    found.sort_by_key(|entry| entry.1.to_lowercase());
    found
}

fn show(title: &str, found: &[(u64, String)]) -> Result<(), String> {
    let root = node(ROOT, &Component::Column(stack(Space::Md, Align::Stretch)))?;
    let scroll = node(
        0,
        &Component::Scroll(Scroll {
            max_height: Some(LIST_HEIGHT),
            columns:    1,
        }),
    )?;
    let list = node(0, &Component::Column(stack(Space::Sm, Align::Stretch)))?;
    if found.is_empty() {
        list.insert(&text(members::empty_text(), TextStyle::Muted)?, None);
    } else {
        for (user_id, name) in found {
            let row = node(0, &Component::Row(stack(Space::Md, Align::Center)))?;
            row.insert(&text(name, TextStyle::Body)?, None);
            row.insert(&text(&format!("<@{user_id}>"), TextStyle::Code)?, None);
            list.insert(&row, None);
        }
    }
    scroll.insert(&list, None);
    root.insert(&scroll, None);
    let dialog = open_dialog(
        &Dialog {
            title:    title.to_owned(),
            subtitle: None,
            size:     DialogSize::Medium,
        },
        &root,
        None,
    ).map_err(|err| err.name().to_owned())?;
    OPEN.set(Some(Open { _dialog: dialog }));
    Ok(())
}

struct InRole;

#[sunbird_sdk::plugin(
    platform: "desktop",
    grants: [gateway],
    description: "Adds /inrole to list the cached members of a role in this server",
    version: "0.1.0",
    author: "Kittycord",
)]
impl Plugin for InRole {
    async fn init() -> Result<(), String> {
        let command = declare(
            TAG,
            "inrole",
            "Know who is in a role",
            None,
            &[Parameter {
                name:        "role".to_owned(),
                description: "The role".to_owned(),
                kind:        ParameterKind::Role,
                required:    true,
            }],
        )
        .map_err(|err| format!("no /inrole command: {err:?}"))?;
        HELD.set(Some(command));
        Ok(())
    }

    async fn command_with(_tag: u32, arguments: Vec<Argument>, place: Place) -> Outcome {
        let role_id = arguments.iter().find_map(|argument| match &argument.value {
            CommandValue::Role(id) if argument.name == "role" => Some(*id),
            _ => None,
        });
        let Some(role_id) = role_id else {
            return Outcome::Reply("Pick a role first.".to_owned());
        };
        let Some(guild_id) = guild_of(&place).await else {
            return Outcome::Reply("Open a server first.".to_owned());
        };
        let guild = row_value("guilds", &members::pad(guild_id)).await;
        let name = guild.as_ref().map_or_else(|| role_id.to_string(), |guild| role_name(guild, role_id));
        let found = members_in(guild_id, role_id).await;
        match show(&members::title(&name, found.len()), &found) {
            Ok(()) => Outcome::Reply(format!("{} ({})", members::title(&name, found.len()), found.len())),
            Err(err) => {
                toast(&format!("Couldn't open the list ({err})."));
                Outcome::Reply("Couldn't open the list.".to_owned())
            },
        }
    }

    async fn ui_event(tag: u32, event: Event, _place: Place) {
        if tag == ROOT && matches!(event, Event::Dismissed) {
            OPEN.set(None);
        }
    }
}
