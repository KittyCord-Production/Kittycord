use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::REPO_URL;
use crate::api::rest;
use crate::components::gpui::{Ask, Div, Gpui, SharedString};
use crate::plugin_api::notifications;
use crate::{home, log, plugins};

const REPO: &str = crate::branding::REPO;
const HASH: &str = env!("KITTYCORD_GIT_HASH");
const BUILD_URL: &str = crate::branding::COMMIT_URL;
const SURFACE: [f32; 4] = [0.65, 0.08, 0.52, 0.05];
const TEXT: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const MUTED: [f32; 4] = [0.0, 0.0, 0.86, 1.0];
const LINK: [f32; 4] = [0.6, 0.85, 0.62, 1.0];
const RED: [f32; 4] = [0.0, 0.8, 0.65, 1.0];

// GPUI AlignItems / JustifyContent discriminants.
const CENTER: u8 = 4;
const SPACE_BETWEEN: u8 = 6;

// Mana button variants and size.
const PRIMARY: u8 = 0;
const SECONDARY: u8 = 1;
const DANGER: u8 = 2;
const DANGER_SECONDARY: u8 = 3;
const POSITIVE: u8 = 4;
const SMALL: u8 = 1;

const CLEAR: Ask = Ask {
    title: "Clear All Logs",
    message: "Are you sure you would like to clear all logs? This can't be undone.",
    confirm: "Clear All",
    action: clear_all,
};

#[derive(Clone)]
struct Commit {
    short: String,
    url: String,
    by: String,
    message: String,
}

#[derive(Clone)]
struct Log {
    id: String,
    timestamp: u64,
    title: String,
    commits: Vec<Commit>,
    plugins: Vec<String>,
}

#[derive(Clone)]
struct Changes {
    started: bool,
    loading: bool,
    checked: bool,
    error: Option<String>,
    commits: Vec<Commit>,
    plugins: Vec<&'static str>,
    history: Vec<Log>,
    logs: bool,
    expanded: BTreeSet<String>,
}

static CHANGES: Mutex<Changes> = Mutex::new(Changes {
    started: false,
    loading: false,
    checked: false,
    error: None,
    commits: Vec::new(),
    plugins: Vec::new(),
    history: Vec::new(),
    logs: false,
    expanded: BTreeSet::new(),
});
static ARMED: AtomicBool = AtomicBool::new(false);
static ARMED_LOG: Mutex<Option<String>> = Mutex::new(None);

fn lock() -> MutexGuard<'static, Changes> {
    CHANGES.lock().unwrap_or_else(|err| err.into_inner())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn short(hash: &str) -> &str {
    hash.get(..7).unwrap_or(hash)
}

// The last seen build, the last repository check, the plugins known at the last
// version and the update logs. Kept out of settings.json so exports leave them out.
fn state() -> Value {
    std::fs::read(home().join("settings").join("changelog.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

fn save(update: impl FnOnce(&mut Value)) {
    // Held from the read of changelog.json to the end of its write.
    static FILE: Mutex<()> = Mutex::new(());
    let _file = FILE.lock().unwrap_or_else(|err| err.into_inner());
    let mut state = state();
    update(&mut state);
    if let Err(err) = super::store("changelog.json", &state) {
        log(&format!("changelog: changelog.json could not be saved: {err}"));
    }
}

fn entries(list: &Value) -> Vec<Commit> {
    list.as_array()
        .into_iter()
        .flatten()
        .map(|entry| {
            let hash = entry["hash"].as_str().unwrap_or_default();
            Commit {
                short: short(hash).to_owned(),
                url: format!("{}/commit/{hash}", crate::branding::GITHUB),
                by: format!("by {}", entry["author"].as_str().unwrap_or("Unknown")),
                message: entry["message"].as_str().unwrap_or_default().to_owned(),
            }
        })
        .collect()
}

fn history(state: &Value) -> Vec<Log> {
    state["history"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|log| {
            let from = short(log["fromHash"].as_str().unwrap_or("unknown"));
            let to = short(log["toHash"].as_str().unwrap_or("unknown"));
            let title = match (log["type"] == "update", from == to) {
                (true, _) => format!("Update: {from} → {to}"),
                (false, true) => format!("Repository check: {from} (up to date)"),
                (false, false) => format!("Repository check: {from} → {to}"),
            };
            Log {
                id: log["id"].as_str().unwrap_or_default().to_owned(),
                timestamp: log["timestamp"].as_u64().unwrap_or_default(),
                title,
                commits: entries(&log["commits"]),
                plugins: log["newPlugins"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|name| Some(name.as_str()?.to_owned()))
                    .collect(),
            }
        })
        .collect()
}

fn names() -> Value {
    plugins::all().iter().map(|plugin| plugin.name).collect()
}

fn new_plugins(state: &Value) -> Vec<&'static str> {
    let known = state["knownPlugins"].as_array();
    let mut found: Vec<&'static str> = plugins::all()
        .into_iter()
        .filter(|plugin| !plugin.required && !known.into_iter().flatten().any(|name| *name == plugin.name))
        .map(|plugin| plugin.name)
        .collect();
    found.sort_unstable();
    found
}

// Commits from..to, newest first, as {hash, author, message}.
fn compare(from: &str, to: &str, done: impl FnOnce(Result<Value, String>) + Send + 'static) {
    let request = json!({
        "method": "GET",
        "path": format!("https://api.github.com/repos/{REPO}/compare/{from}...{to}"),
        "headers": {
            "Accept": "application/vnd.github+json",
            "User-Agent": "Kittycord/2.0",
            "Cache-Control": "no-cache",
        },
    });
    rest::public_get(request, |result| {
        done(match result {
            Ok(response) if response.status == 200 => {
                let json: Value = serde_json::from_str(&response.text).unwrap_or_default();
                Ok(json["commits"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .rev()
                    .map(|commit| {
                        json!({
                            "hash": commit["sha"],
                            "author": commit["commit"]["author"]["name"]
                                .as_str()
                                .or(commit["author"]["login"].as_str())
                                .unwrap_or("Unknown"),
                            "message": commit["commit"]["message"]
                                .as_str()
                                .and_then(|message| message.lines().next())
                                .filter(|line| !line.is_empty())
                                .unwrap_or("No message"),
                        })
                    })
                    .collect())
            }
            Ok(response) if response.status == 404 => Err("This build's commit is not on GitHub.".to_owned()),
            Ok(response) => Err(format!("GitHub returned status {}.", response.status)),
            Err(err) => Err(format!("Could not reach GitHub: {err}")),
        })
    });
}

// A repository fetch logs once per repository state; an update moves the last seen build.
fn log_session(commits: &Value, plugins: &[&str], fetch: bool) {
    let latest = commits[0]["hash"].as_str().unwrap_or(HASH).to_owned();
    save(|state| {
        if fetch && state["lastRepoCheck"] == latest.as_str() {
            return;
        }
        let timestamp = now();
        let (from, to, kind) = match fetch {
            true => (HASH, latest.as_str(), "repository_fetch"),
            false => (state["lastSeen"].as_str().unwrap_or("unknown"), HASH, "update"),
        };
        let session = json!({
            "id": format!("{timestamp:x}"),
            "timestamp": timestamp,
            "fromHash": from,
            "toHash": to,
            "commits": commits,
            "newPlugins": plugins,
            "type": kind,
        });
        let mut history = match state["history"].take() {
            Value::Array(history) => history,
            _ => Vec::new(),
        };
        history.insert(0, session);
        history.truncate(50);
        state["history"] = Value::Array(history);
        match fetch {
            true => state["lastRepoCheck"] = Value::from(latest.as_str()),
            false => state["lastSeen"] = Value::from(HASH),
        }
        state["knownPlugins"] = names();
    });
    lock().history = history(&state());
}

// Logs the commits between the last seen build and this one, if they differ.
fn log_update(done: impl FnOnce(bool) + Send + 'static) {
    let last = state()["lastSeen"].as_str().unwrap_or_default().to_owned();
    if last.is_empty() || last == "unknown" || last == HASH {
        return done(false);
    }
    compare(&last, HASH, |result| {
        let commits = result.unwrap_or_default();
        if commits.as_array().is_none_or(Vec::is_empty) {
            return done(false);
        }
        let plugins = new_plugins(&state());
        log_session(&commits, &plugins, false);
        let mut changes = lock();
        changes.commits = entries(&commits);
        changes.plugins = plugins;
        drop(changes);
        done(true);
    });
}

fn check() {
    if HASH.is_empty() {
        let mut changes = lock();
        changes.loading = false;
        changes.error = Some("This build has no commit hash.".to_owned());
        return;
    }
    compare(HASH, crate::branding::BRANCH, |result| {
        let commits = match result {
            Ok(commits) => commits,
            Err(err) => {
                log(&format!("changelog: {err}"));
                let mut changes = lock();
                changes.loading = false;
                changes.error = Some(err);
                drop(changes);
                return notifications::show("Could not fetch commits from repository");
            }
        };
        let count = commits.as_array().map_or(0, Vec::len);
        let checked = state()["lastRepoCheck"] == commits[0]["hash"].as_str().unwrap_or(HASH);
        let mut changes = lock();
        changes.commits = entries(&commits);
        changes.checked = count == 0;
        drop(changes);
        if !checked && count > 0 {
            let plugins = new_plugins(&state());
            log_session(&commits, &plugins, true);
            let mut changes = lock();
            changes.plugins = plugins;
            changes.loading = false;
            drop(changes);
            let plural = if count == 1 { "" } else { "s" };
            return notifications::show(format!("Found {count} commit{plural} from repository"));
        }
        log_update(move |logged| {
            lock().loading = false;
            notifications::show(match (checked, logged) {
                (true, true) => return,
                (true, false) => "Already up to date with repository",
                (false, true) => "Logged commits from your latest update",
                (false, false) => "Repository is up to date with your local copy",
            });
        });
    });
}

fn fetch() {
    let mut changes = lock();
    if changes.loading {
        return;
    }
    changes.loading = true;
    changes.error = None;
    drop(changes);
    check();
}

fn start() {
    if state()["lastSeen"].is_null() {
        save(|state| {
            state["lastSeen"] = Value::from(HASH);
            state["knownPlugins"] = names();
        });
    }
    let state = state();
    let mut changes = lock();
    changes.started = true;
    changes.loading = true;
    changes.plugins = new_plugins(&state);
    changes.history = history(&state);
    drop(changes);
    log_update(|logged| match logged {
        true => lock().loading = false,
        false => check(),
    });
}

fn toggle_logs() {
    ARMED.store(false, Ordering::Relaxed);
    *ARMED_LOG.lock().unwrap_or_else(|err| err.into_inner()) = None;
    let mut changes = lock();
    changes.logs = !changes.logs;
}

fn clear_all() {
    ARMED.store(false, Ordering::Relaxed);
    *ARMED_LOG.lock().unwrap_or_else(|err| err.into_inner()) = None;
    save(|state| {
        if let Some(state) = state.as_object_mut() {
            state.remove("history");
            state.remove("lastSeen");
            state.remove("lastRepoCheck");
        }
    });
    let mut changes = lock();
    changes.history.clear();
    changes.commits.clear();
    changes.checked = false;
    changes.logs = false;
    drop(changes);
    notifications::show("All logs have been cleared");
}

fn clear_armed() {
    if ARMED.swap(true, Ordering::Relaxed) {
        clear_all();
    }
}

fn clear_log(arg: &'static str) {
    let Some(id) = arg.strip_suffix(" clear") else { return };
    {
        let mut armed = ARMED_LOG.lock().unwrap_or_else(|err| err.into_inner());
        if armed.as_deref() != Some(id) {
            *armed = Some(id.to_owned());
            return;
        }
        *armed = None;
    }
    save(|state| {
        if let Some(history) = state["history"].as_array_mut() {
            history.retain(|log| log["id"] != id);
        }
    });
    let mut changes = lock();
    changes.history = history(&state());
    changes.expanded.remove(id);
    drop(changes);
    notifications::show("Log has been cleared");
}

fn expand(token: &'static str) {
    let id = token.split_once('\x1f').map_or(token, |(_, rest)| rest);
    *ARMED_LOG.lock().unwrap_or_else(|err| err.into_inner()) = None;
    let mut changes = lock();
    if !changes.expanded.remove(id) {
        changes.expanded.insert(id.to_owned());
    }
}

fn link(arg: &'static str) {
    let url = arg.split_once('\x1f').map_or(arg, |(_, url)| url);
    super::equicord::open(OsStr::new(url));
}

pub fn render(g: &Gpui) -> Div {
    if !lock().started {
        start();
    }
    let changes = lock().clone();
    let heading = |title, text| g.heading(SharedString::new(title), SharedString::new(text));
    let row = |justify: u8| {
        g.style(g.flex(g.div()), |style| {
            style.px::<2>(style.layout.gap, 8.0);
            style.put(style.layout.align_items, CENTER);
            style.put(style.layout.justify_content, justify);
        })
    };
    let commit = |commit: &Commit, scope: Option<&str>| {
        let target = super::LOG_IDS
            .get(&format!("{}\x1f{}", scope.unwrap_or("recent"), commit.url))
            .ok();
        let header = g.rich_text(&[(&commit.short, target), (&commit.by, None)], 12.0, LINK, link);
        let card = g.child(g.card(4.0, 12.0, SURFACE, true), header);
        g.child(card, g.text(&commit.message, 14.0, 0.0, TEXT))
    };

    let mut page = g.child(
        g.stack(16.0),
        heading(
            "Fetch Changes",
            "Check the repository for new commits, plugin updates, and code changes. This will compare your current version with the latest available and show you what's new.",
        ),
    );
    let label = match (changes.loading, changes.checked) {
        (true, _) => "Loading...",
        (false, true) => "Repository Up to Date",
        (false, false) => "Fetch from Repository",
    };
    let variant = if changes.checked { POSITIVE } else { PRIMARY };
    let mut controls = g.button_with(row(0), label, variant, SMALL, false, None, changes.loading, fetch);
    if !changes.history.is_empty() {
        let (label, variant) = match changes.logs {
            true => ("Hide Logs", PRIMARY),
            false => ("Show Logs", SECONDARY),
        };
        controls = g.button_with(controls, label, variant, SMALL, false, None, false, toggle_logs);
        let clear = g
            .confirm_button(|| g.div(), "Clear All Logs", DANGER, SMALL, None, false, &CLEAR)
            .unwrap_or_else(|| {
                let label = match ARMED.load(Ordering::Relaxed) {
                    true => "Confirm Clear All",
                    false => "Clear All Logs",
                };
                g.button_with(g.div(), label, DANGER, SMALL, false, None, false, clear_armed)
            });
        controls = g.child(controls, clear);
    }
    page = g.child(page, controls);
    if let Some(error) = &changes.error {
        let content = g.rich_text(
            &[
                (error, None),
                ("Make sure you have an internet connection and try again.", None),
            ],
            14.0,
            RED,
            link,
        );
        page = g.child(page, g.notice("icons/Warning.svg", RED, content));
    }

    page = g.child(page, g.divider());
    page = g.child(
        page,
        heading(
            "Repository",
            "This is the GitHub repository where Kittycord fetches updates from.",
        ),
    );
    if HASH.is_empty() {
        page = g.child(page, g.rich_text(&[(REPO, Some(REPO_URL))], 14.0, LINK, link));
    } else {
        let hash = format!("({})", short(HASH));
        page = g.child(
            page,
            g.rich_text(&[(REPO, Some(REPO_URL)), (&hash, Some(BUILD_URL))], 14.0, LINK, link),
        );
    }

    if !changes.commits.is_empty() || !changes.plugins.is_empty() {
        page = g.child(page, g.divider());
        page = g.child(
            page,
            heading(
                "Recent Changes",
                "These are the new commits and plugin updates since your last version. You can see what features were added, bugs were fixed, and which plugins received updates.",
            ),
        );
        let new_set: HashSet<&'static str> = changes.plugins.iter().copied().collect();
        let mut found: Vec<_> = plugins::all()
            .into_iter()
            .filter(|plugin| new_set.contains(plugin.name))
            .collect();
        found.sort_unstable_by_key(|plugin| plugin.name);
        if !found.is_empty() {
            let title = format!("New Plugins ({})", found.len());
            let mut section = g.child(g.card(8.0, 16.0, SURFACE, true), g.text(&title, 16.0, 600.0, TEXT));
            section = g.child(
                section,
                g.text(
                    "The following plugins have been added in recent updates:",
                    14.0,
                    0.0,
                    MUTED,
                ),
            );
            section = g.child(section, super::plugins::plugin_cards_grid(g, &found, 360.0));
            page = g.child(page, section);
        }
        if !changes.commits.is_empty() {
            let count = changes.commits.len();
            let unit = if count == 1 { "commit" } else { "commits" };
            let title = format!("Code Changes ({count} {unit})");
            let list = changes.commits.iter().fold(
                g.child(g.stack(8.0), g.text(&title, 16.0, 600.0, TEXT)),
                |list, entry| g.child(list, commit(entry, None)),
            );
            page = g.child(page, list);
        }
    } else if !changes.loading && changes.error.is_none() {
        page = g.child(page, g.divider());
        page = g.child(
            page,
            heading(
                "Recent Changes",
                "No commits available ahead of your current version. Click \"Fetch from Repository\" to check for new changes.",
            ),
        );
    }

    if changes.logs && !changes.history.is_empty() {
        let count = changes.history.len();
        let unit = if count == 1 { "log" } else { "logs" };
        page = g.child(page, g.divider());
        page = g.child(
            page,
            g.heading(
                SharedString::owned(&format!("Update Logs ({count} {unit})")),
                SharedString::new(
                    "A history of your previous update sessions with their commit history and plugin changes. Click on a log to expand it and see the details.",
                ),
            ),
        );
        let now = now();
        let plugin_by_name: HashMap<&'static str, &'static plugins::Plugin> =
            plugins::all().into_iter().map(|plugin| (plugin.name, plugin)).collect();
        let armed_log = ARMED_LOG.lock().unwrap_or_else(|err| err.into_inner()).clone();
        for log in &changes.history {
            let expanded = changes.expanded.contains(&log.id);
            let minutes = now.saturating_sub(log.timestamp) / 60_000;
            let (amount, unit) = match minutes {
                0..60 => (minutes, "minute"),
                60..1440 => (minutes / 60, "hour"),
                _ => (minutes / 1440, "day"),
            };
            let mut meta = format!("{amount} {unit}{} ago", if amount == 1 { "" } else { "s" });
            match log.commits.len() {
                0 => meta.push_str(" • No new commits"),
                1 => meta.push_str(" • 1 commit available"),
                count => meta.push_str(&format!(" • {count} commits available")),
            }
            if !log.plugins.is_empty() {
                let unit = if log.plugins.len() == 1 { "plugin" } else { "plugins" };
                meta.push_str(&format!(" • {} new {unit}", log.plugins.len()));
            }
            let (Ok(title_id), Ok(toggle_id), Ok(clear_id)) = (
                super::LOG_IDS.get(&format!("title\x1f{}", log.id)),
                super::LOG_IDS.get(&format!("toggle\x1f{}", log.id)),
                super::LOG_IDS.get(&format!("{} clear", log.id)),
            ) else {
                continue;
            };
            let info = g.child(
                g.child(
                    g.stack(2.0),
                    g.rich_text(&[(&log.title, Some(title_id))], 14.0, TEXT, expand),
                ),
                g.text(&meta, 12.0, 0.0, MUTED),
            );
            let toggle_label = match expanded {
                true => "Hide",
                false => "Details",
            };
            let actions = g.button_for(row(0), toggle_id, toggle_label, SECONDARY, expand);
            let is_armed = armed_log.as_ref() == Some(&log.id);
            let actions = g.button_for(
                actions,
                clear_id,
                if is_armed { "Confirm Clear" } else { "Clear Log" },
                if is_armed { DANGER } else { DANGER_SECONDARY },
                clear_log,
            );
            let mut card = g.child(
                g.card(8.0, 12.0, SURFACE, true),
                g.child(g.child(row(SPACE_BETWEEN), info), actions),
            );
            if expanded {
                for name in &log.plugins {
                    let plugin = plugin_by_name.get(name.as_str()).copied();
                    let author = plugin
                        .and_then(|plugin| plugin.authors.first())
                        .map_or("Unknown", |dev| dev.name);
                    let description = plugin.map_or("No description available", |plugin| plugin.description);
                    let entry = g.rich_text(&[(name, None), (" by ", None), (author, None)], 14.0, LINK, link);
                    let entry = g.child(
                        g.child(g.card(4.0, 12.0, SURFACE, true), entry),
                        g.text(description, 14.0, 0.0, MUTED),
                    );
                    card = g.child(card, entry);
                }
                for entry in &log.commits {
                    card = g.child(card, commit(entry, Some(&log.id)));
                }
            }
            page = g.child(page, card);
        }
    }
    g.center(page)
}
