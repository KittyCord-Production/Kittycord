mod share;

use std::cell::RefCell;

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
    gateway::{
        Filter,
        subscribe,
    },
    host::{
        current_user,
        defer,
        now,
    },
    http::{
        Method,
        Request,
        fetch,
    },
    json::Value as Json,
    log::{
        Level,
        write,
    },
    types::Place,
};
use share::Track;

const TAG_TRACK: u32 = 0;
const TAG_ALBUM: u32 = 1;
const TAG_ARTIST: u32 = 2;
const TAG_FETCH: u32 = 3;
const RECENT_MS: u64 = 10 * 60 * 1000;

#[derive(Default)]
struct Held {
    _hooks: Vec<sunbird::plugin::gateway::Subscription>,
    _commands: Vec<Command>,
    track: Track,
    started: u64,
    fetched_for: String,
}

thread_local! {
    static HELD: RefCell<Held> = RefCell::default();
}

fn text_of(arguments: &[Argument], name: &str) -> String {
    arguments.iter().find_map(|argument| match &argument.value {
        CommandValue::Text(text) if argument.name == name => Some(text.clone()),
        _ => None,
    }).unwrap_or_default()
}

fn activity_track(activities: &Json, me: u64) -> Option<(Track, u64)> {
    for activity in activities.items() {
        if activity.get("name").and_then(|name| name.text()).as_deref() != Some("Spotify") {
            continue;
        }
        let sync_id = activity
            .get("sync_id")
            .and_then(|sync| sync.text())
            .unwrap_or_default();
        let Some(id) = share::id_from_sync(&sync_id) else {
            continue;
        };
        let started = activity
            .get("timestamps")
            .and_then(|times| times.get("start"))
            .and_then(|start| start.unsigned())
            .unwrap_or(0);
        let _ = me;
        return Some((
            Track {
                id: id.to_owned(),
                name: activity.get("details").and_then(|d| d.text()).unwrap_or_default(),
                ..Track::default()
            },
            started,
        ));
    }
    None
}

fn read(raw: &Json, me: u64) {
    let Some(list) = raw.get("activities") else {
        return;
    };
    if let Some((track, started)) = activity_track(&list, me) {
        let changed = HELD.with_borrow(|held| held.track.id != track.id);
        HELD.with_borrow_mut(|held| {
            held.started = started;
            if changed {
                held.track = Track {
                    id: track.id.clone(),
                    name: track.name.clone(),
                    ..Track::default()
                };
            }
        });
        if changed && !track.id.is_empty() {
            defer(TAG_FETCH, 0);
        }
    }
}

async fn fetch_one(url: &str, token: Option<&str>) -> Option<String> {
    let mut headers = vec![("User-Agent".to_owned(), "Mozilla/5.0".to_owned())];
    if let Some(token) = token {
        headers.push(("Authorization".to_owned(), format!("Bearer {token}")));
    }
    let response = fetch(Request {
        method: Method::Get,
        url: url.to_owned(),
        headers,
        body: None,
    }).await.ok()?;
    (200..300).contains(&response.status).then(|| String::from_utf8_lossy(&response.body).into_owned())
}

async fn enrich() {
    let track_id = HELD.with_borrow(|held| held.track.id.clone());
    if track_id.is_empty() || HELD.with_borrow(|held| held.fetched_for == track_id) {
        return;
    }
    HELD.with_borrow_mut(|held| held.fetched_for = track_id.clone());
    let Some(page) = fetch_one(&format!("https://open.spotify.com/embed/track/{track_id}"), None).await else {
        return;
    };
    let Some(token) = share::embed_token(&page) else {
        return;
    };
    let Some(body) = fetch_one(&format!("https://api.spotify.com/v1/tracks/{track_id}"), Some(&token)).await else {
        return;
    };
    let Some(json) = Json::parse(&body) else {
        return;
    };
    let album = json.get("album");
    let artist = json.get("artists").and_then(|artists| artists.items().into_iter().next());
    HELD.with_borrow_mut(|held| {
        if held.track.id != track_id {
            return;
        }
        if let Some(album) = &album {
            held.track.album_id = album.get("id").and_then(|v| v.text()).unwrap_or_default();
            held.track.album_name = album.get("name").and_then(|v| v.text()).unwrap_or_default();
        }
        if let Some(artist) = &artist {
            held.track.artist_id = artist.get("id").and_then(|v| v.text()).unwrap_or_default();
            held.track.artist_name = artist.get("name").and_then(|v| v.text()).unwrap_or_default();
        }
        held.track.name = json.get("name").and_then(|v| v.text()).unwrap_or_else(|| held.track.name.clone());
    });
}

fn run(tag: u32, arguments: &[Argument]) -> Outcome {
    let (track, started) = HELD.with_borrow(|held| (held.track.clone(), held.started));
    let fresh = started == 0 || now().saturating_sub(started) < RECENT_MS;
    if track.id.is_empty() || !fresh {
        return Outcome::Reply("You're not listening to anything on Spotify right now.".to_owned());
    }
    let message = text_of(arguments, "message");
    let url = match tag {
        TAG_TRACK => share::track_url(&track),
        TAG_ALBUM => share::album_url(&track),
        _ => share::artist_url(&track),
    };
    let Some(url) = url else {
        defer(TAG_FETCH, 0);
        return Outcome::Reply("Couldn't find that on Spotify yet. Try again in a moment.".to_owned());
    };
    Outcome::Send(share::with_message(&message, &url))
}

struct SpotifyShare;

#[sunbird_sdk::plugin(
    platform: "desktop",
    grants: [gateway, http],
    description: "Adds /track, /album and /artist to share what you are listening to on Spotify",
    version: "0.1.0",
    author: "Kittycord",
)]
impl Plugin for SpotifyShare {
    async fn init() -> Result<(), String> {
        let all = Filter {
            channel: None,
            guild:   None,
            author:  None,
        };
        let hooks = ["PRESENCE_UPDATE", "PRESENCES_REPLACE", "SESSIONS_REPLACE"]
            .into_iter()
            .filter_map(|event| subscribe(0, event, all).ok())
            .collect::<Vec<_>>();
        let parameters: &[Parameter] = &[Parameter {
            name:        "message".to_owned(),
            description: "Text to send before the link".to_owned(),
            kind:        ParameterKind::Text,
            required:    false,
        }];
        let mut commands = Vec::new();
        for (tag, name, description) in [
            (TAG_TRACK, "track", "Share your current Spotify track"),
            (TAG_ALBUM, "album", "Share the album of your current Spotify track"),
            (TAG_ARTIST, "artist", "Share the artist of your current Spotify track"),
        ] {
            match declare(tag, name, description, None, parameters) {
                Ok(command) => commands.push(command),
                Err(err) => write(Level::Warn, &format!("/{name} is unavailable ({err:?})")),
            }
        }
        HELD.with_borrow_mut(|held| {
            held._hooks = hooks;
            held._commands = commands;
        });
        Ok(())
    }

    async fn gateway_event(_tag: u32, payload: &sunbird::plugin::gateway::Payload) {
        let Some(me) = current_user() else {
            return;
        };
        let raw = payload.json();
        if payload.event() == "SESSIONS_REPLACE" {
            for session in raw.items() {
                read(&session, me);
            }
            return;
        }
        let owner = raw
            .get("user")
            .and_then(|user| user.get("id"))
            .and_then(|id| id.unsigned().or_else(|| id.text()?.parse().ok()));
        if owner != Some(me) {
            return;
        }
        read(&raw, me);
    }

    async fn deferred(tag: u32, _id: u64) {
        if tag == TAG_FETCH {
            enrich().await;
        }
    }

    async fn command_with(tag: u32, arguments: Vec<Argument>, _place: Place) -> Outcome {
        run(tag, &arguments)
    }
}
