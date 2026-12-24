use std::collections::VecDeque;
use std::ffi::OsStr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::api::rest::{self, Response};
use crate::api::settings_model::{self, CLOUD_KEYS, CORE_KEYS, Literal, TOGGLES};
use crate::api::{datastore, gateway, local_net, styles};
use crate::components::artwork;
use crate::components::gpui::{Ask, Choice, Div, Gpui, SharedString};
use crate::patches::middle_click_tweaks;
use crate::plugin_api::notifications::{self, card::Click};
use crate::plugin_api::settings;
use crate::{home, log, plugins};

const AUTHENTICATED: &str = "cloud.authenticated";
const SYNC: &str = "cloud.settingsSync";
const URL: &str = "cloud.url";
const DEFAULT_URL: &str = crate::branding::API_SLASH;
const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const POLICY: &str = crate::branding::POLICY;
// The most cloud entries one delete asks for, each is a request of its own.
const MOST_KEYS: usize = 256;

// Label, URL and bundled icon asset.
const BACKENDS: [(&str, &str, &str); 1] = [("Kittycord Cloud", DEFAULT_URL, artwork::EQUICORD_BADGE)];

const DIRECTIONS: [Choice; 4] = [
    Choice {
        label: "Two-way synchronization (changes go both directions)",
        value: "both",
        icon: None,
    },
    Choice {
        label: "This device is the source (upload only)",
        value: "push",
        icon: None,
    },
    Choice {
        label: "The cloud is the source (download only)",
        value: "pull",
        icon: None,
    },
    Choice {
        label: "Do not synchronize automatically (manual synchronization via buttons below only)",
        value: "manual",
        icon: None,
    },
];

const ERASE_SETTINGS: Ask = Ask {
    title: "Delete Cloud Settings",
    message: "Are you sure you want to delete your synchronized settings from the cloud? Your local settings won't be affected.",
    confirm: "Delete Settings",
    action: delete_settings,
};

const ERASE: Ask = Ask {
    title: "Delete Cloud Account",
    message: "Are you sure you want to permanently delete your cloud account and all associated data? This action cannot be undone.",
    confirm: "Delete Account",
    action: erase,
};

// Mana button variants and size.
const PRIMARY: u8 = 0;
const SECONDARY: u8 = 1;
const DANGER: u8 = 2;
const DANGER_SECONDARY: u8 = 3;
const SMALL: u8 = 1;
const MEDIUM: u8 = 2;

const MUTED: [f32; 4] = [0.0, 0.0, 0.86, 1.0];
const BLUE: [f32; 4] = [0.6, 0.85, 0.62, 1.0];
const YELLOW: [f32; 4] = [0.11, 0.9, 0.55, 1.0];
const RED: [f32; 4] = [0.0, 0.8, 0.65, 1.0];

static STATUS: Mutex<Option<String>> = Mutex::new(None);
static BUSY: AtomicBool = AtomicBool::new(false);
static ARMED: AtomicBool = AtomicBool::new(false);
static ARMED_SETTINGS: AtomicBool = AtomicBool::new(false);
static INVALID: AtomicBool = AtomicBool::new(false);
static CUSTOM: AtomicBool = AtomicBool::new(false);
static APPLYING_PULL: AtomicBool = AtomicBool::new(false);
static AUTO_STARTED: AtomicBool = AtomicBool::new(false);
// Counts local changes, so a push does not mark one made while it ran as sent.
static PUSH_GEN: AtomicU64 = AtomicU64::new(0);
static PUSH_PENDING: AtomicBool = AtomicBool::new(false);
// Set from the click that turns integration on until its check of the account ends.
static ENABLING: AtomicBool = AtomicBool::new(false);
type Waiter = Box<dyn FnOnce(bool) + Send>;
static WAITER: Mutex<Option<Waiter>> = Mutex::new(None);
type Job = (fn(), bool, Waiter);
static QUEUE: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());
// The authorization Phoenix's authorize page is open for, then with the redirect it opened.
static AWAITED: Mutex<Option<Grant>> = Mutex::new(None);
static REDIRECTED: Mutex<Option<(Grant, String)>> = Mutex::new(None);
static APPLIED: AtomicBool = AtomicBool::new(false);
static QUIET: AtomicBool = AtomicBool::new(false);
static USER: Mutex<Option<String>> = Mutex::new(None);
// Counts every click that turns integration off or changes the backend, so a
// setup started before it cannot turn integration on afterwards.
static SETUP: AtomicUsize = AtomicUsize::new(0);
// Held from the read of cloud.json to the end of its write.
static FILE: Mutex<()> = Mutex::new(());

fn report(status: String) {
    notifications::show(status.clone());
    settle(status);
}

// A success or nothing new, which a caller that asked for quiet is not notified of.
fn inform(status: String) {
    if !QUIET.load(Ordering::Acquire) {
        notifications::show(status.clone());
    }
    settle(status);
}

fn settle(status: String) {
    log(&format!("cloud: {status}"));
    if let Ok(mut slot) = STATUS.lock() {
        *slot = Some(status);
    }
    finish();
}

fn finish() {
    QUIET.store(false, Ordering::Release);
    ENABLING.store(false, Ordering::Release);
    let waiter = WAITER.lock().unwrap_or_else(|err| err.into_inner()).take();
    let applied = waiter.is_some() && APPLIED.swap(false, Ordering::AcqRel);
    BUSY.store(false, Ordering::Release);
    if let Some(done) = waiter {
        done(applied);
    }
    let next = {
        let mut queue = QUEUE.lock().unwrap_or_else(|err| err.into_inner());
        match BUSY.load(Ordering::Acquire) {
            true => None,
            false => queue.pop_front(),
        }
    };
    if let Some((start, quiet, done)) = next {
        launch(start, quiet, done);
    }
}

fn launch(start: fn(), quiet: bool, done: Waiter) {
    APPLIED.store(false, Ordering::Release);
    QUIET.store(quiet, Ordering::Release);
    *WAITER.lock().unwrap_or_else(|err| err.into_inner()) = Some(done);
    start();
    if !BUSY.load(Ordering::Acquire) {
        finish();
    }
}

fn submit(start: fn(), quiet: bool, done: Waiter) {
    let mut queue = QUEUE.lock().unwrap_or_else(|err| err.into_inner());
    if BUSY.load(Ordering::Acquire) {
        return queue.push_back((start, quiet, done));
    }
    drop(queue);
    launch(start, quiet, done);
}

fn begin() -> bool {
    ARMED.store(false, Ordering::Relaxed);
    ARMED_SETTINGS.store(false, Ordering::Relaxed);
    !BUSY.swap(true, Ordering::AcqRel)
}

fn url() -> String {
    settings_model::value(URL)
        .as_ref()
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_URL)
        .to_owned()
}

// The scheme and host Equicord keys secrets and API versions by, like URL.origin.
// Allows https:// for any host, plus http:// that local_net::is_loopback_http_url accepts,
// so self-hosted cloud instances can be tested locally.
fn origin(url: &str) -> Option<&str> {
    let (rest, is_http) = if let Some(rest) = url.strip_prefix("https://") {
        (rest, false)
    } else {
        let rest = url.strip_prefix("http://")?;
        (rest, true)
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host.is_empty() || host.contains(char::is_whitespace) || host.contains('@') {
        return None;
    }
    let hostname = if let Some(bracketed) = host.strip_prefix('[') {
        let (addr, after) = bracketed.split_once(']')?;
        if addr.is_empty() {
            return None;
        }
        if !after.is_empty() {
            let port = after.strip_prefix(':')?;
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
        }
        addr
    } else {
        if host.contains('[') || host.contains(']') {
            return None;
        }
        host.split(':').next().unwrap_or_default()
    };
    if hostname.is_empty() {
        return None;
    }
    if is_http && !local_net::is_loopback_http_url(url) {
        return None;
    }
    Some(&url[..url.len() - rest.len() + host.len()])
}

fn base() -> String {
    let url = url();
    origin(&url).or(origin(DEFAULT_URL)).unwrap_or_default().to_owned()
}

// Secrets per "<backend>:<user id>", API versions per backend, the last v1 write and
// this device's sync direction. Kept out of settings.json so they never land in an
// export or a sync.
fn state() -> Value {
    let read = std::fs::read(home().join("settings").join("cloud.json"));
    usable(read.ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()))
}

// A file edited into another shape reads as empty where the shape is wrong, so
// the writes into it always find an object.
fn usable(read: Option<Value>) -> Value {
    let mut state = read.filter(Value::is_object).unwrap_or_else(|| json!({}));
    for key in ["secrets", "versions", "seen"] {
        if !state[key].is_object() {
            state[key] = json!({});
        }
    }
    state
}

// False when the change did not reach the disk. The old file stays whole then.
fn save(update: impl FnOnce(&mut Value)) -> bool {
    let _file = FILE.lock().unwrap_or_else(|err| err.into_inner());
    let mut state = state();
    update(&mut state);
    let written = super::store("cloud.json", &state);
    if let Err(err) = &written {
        log(&format!("cloud: cloud.json could not be saved: {err}"));
    }
    written.is_ok()
}

pub fn dirty() -> bool {
    state()["dirty"] == true
}

pub fn set_dirty(dirty: bool) {
    if self::dirty() != dirty {
        save(|state| state["dirty"] = Value::from(dirty));
    }
}

// Text a backend sent, cut to what a status line can show.
fn brief(text: &str) -> &str {
    match text.char_indices().nth(200) {
        Some((end, _)) => &text[..end],
        None => text,
    }
}

fn forget(id: &str) {
    save(|state| {
        let account = format!("{}:{id}", base());
        for key in ["secrets", "seen"] {
            if let Some(entries) = state[key].as_object_mut() {
                entries.remove(&account);
            }
        }
    });
}

// Which way this device's settings may move. The values are the ones in DIRECTIONS.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Direction {
    Both,
    Push,
    Pull,
    Manual,
}

impl Direction {
    fn named(value: &str) -> Self {
        match value {
            "push" => Self::Push,
            "pull" => Self::Pull,
            "manual" => Self::Manual,
            _ => Self::Both,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Both => "both",
            Self::Push => "push",
            Self::Pull => "pull",
            Self::Manual => "manual",
        }
    }

    fn uploads(self) -> bool {
        match self {
            Self::Both | Self::Push | Self::Manual => true,
            Self::Pull => false,
        }
    }

    fn downloads(self) -> bool {
        match self {
            Self::Both | Self::Pull | Self::Manual => true,
            Self::Push => false,
        }
    }
}

// Read from cloud.json once, then kept here, so a draw reads no file.
static DIRECTION: Mutex<Option<Direction>> = Mutex::new(None);

fn direction() -> Direction {
    let mut direction = DIRECTION.lock().unwrap_or_else(|err| err.into_inner());
    *direction.get_or_insert_with(|| Direction::named(state()["direction"].as_str().unwrap_or_default()))
}

fn v1(base: &str) -> bool {
    state()["versions"][base] == "v1"
}

pub fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let word = chunk
            .iter()
            .enumerate()
            .fold(0u32, |word, (i, &b)| word | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            out.push(match i <= chunk.len() {
                true => char::from(BASE64[(word >> (18 - 6 * i) & 63) as usize]),
                false => '=',
            });
        }
    }
    out
}

fn escape(text: &str) -> String {
    text.bytes()
        .map(|b| match b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            true => char::from(b).to_string(),
            false => format!("%{b:02X}"),
        })
        .collect()
}

fn keys(import: Option<&Value>) -> impl Iterator<Item = (String, Literal)> {
    TOGGLES
        .iter()
        .map(|t| (t.key.to_owned(), Literal::Bool(t.default)))
        .chain(CORE_KEYS.map(|(key, default)| (key.to_owned(), default)))
        .chain(CLOUD_KEYS.map(|(key, default)| (key.to_owned(), default)))
        .chain(settings::plugin_keys(import))
}

fn json(response: &Response) -> Value {
    serde_json::from_str(&response.text).unwrap_or_default()
}

fn decode_b64_text(encoded: &str) -> Option<String> {
    let digits = encoded.trim_end_matches('=');
    let mut bytes = Vec::with_capacity(digits.len() / 4 * 3 + 2);
    let mut word = 0u32;
    for (i, digit) in digits.bytes().enumerate() {
        word = word << 6 | BASE64.iter().position(|&c| c == digit)? as u32;
        if i % 4 == 3 {
            bytes.extend_from_slice(&word.to_be_bytes()[1..]);
        }
    }
    match digits.len() % 4 {
        1 => return None,
        2 => bytes.push((word >> 4) as u8),
        3 => bytes.extend_from_slice(&((word >> 2) as u16).to_be_bytes()),
        _ => {}
    }
    String::from_utf8(bytes).ok()
}

fn decode_b64_json(encoded: &str) -> Option<Value> {
    let text = decode_b64_text(encoded)?;
    serde_json::from_str(&text).ok()
}

#[derive(Debug, PartialEq)]
enum Download {
    Missing,
    Unreadable,
    Settings(Value),
}

// The "settings" entry of a sync response.
fn downloaded(response: &Value) -> Download {
    let entry = response["downloads"]
        .as_array()
        .and_then(|entries| entries.iter().find(|entry| entry["key"] == "settings"));
    match entry.map(decoded) {
        None => Download::Missing,
        Some(Some(settings)) if settings.is_object() => Download::Settings(settings),
        Some(_) => Download::Unreadable,
    }
}

fn decoded(entry: &Value) -> Option<Value> {
    decode_b64_json(entry["value"].as_str()?)
}

fn apply_datastore_downloads(response: &Value) -> usize {
    let mut applied = 0usize;
    for entry in response["downloads"].as_array().into_iter().flatten() {
        let Some(key) = entry["key"].as_str() else { continue };
        let Some(raw) = entry["value"].as_str() else { continue };
        if key == "dataStore" {
            if let Some(val) = decode_b64_json(raw)
                && let Ok(count) = datastore::import_entries(&val)
            {
                applied += count;
            }
        } else if key == "quickCss" {
            if let Some(css) = decode_b64_text(raw)
                && styles::set_quick_css(&css).is_ok()
            {
                applied += 1;
            }
        } else if let Some(ds_key) = key.strip_prefix("dataStore/")
            && let Some(val) = decode_b64_json(raw)
            && datastore::set(None, ds_key.to_owned(), val).is_ok()
        {
            applied += 1;
        }
    }
    applied
}

// A v1 settings blob: raw DEFLATE around an Equicord export.
fn inflated(bytes: &[u8]) -> Option<Value> {
    let limit = super::backup_restore::IMPORT_LIMIT as usize;
    let text = miniz_oxide::inflate::decompress_to_vec_with_limit(bytes, limit).ok()?;
    serde_json::from_slice(&text).ok()
}

fn failure(response: &Value) -> Option<String> {
    // A refused upload comes with the newer value, which is not a failure.
    let downloads = response["downloads"].as_array();
    let first = response["errors"].as_array()?.iter().find(|error| {
        !downloads
            .into_iter()
            .flatten()
            .any(|entry| entry["key"] == error["key"])
    })?;
    Some(format!(
        "Cloud synchronization failed for {}: {}.",
        brief(first["key"].as_str().unwrap_or("settings")),
        brief(first["error"].as_str().unwrap_or("unknown error"))
    ))
}

fn me(next: impl FnOnce(String) + Send + 'static) {
    rest::send(r#"{"method":"GET","path":"/users/@me"}"#, move |result| match result {
        Ok(response) if response.status == 200 => match json(&response)["id"].as_str() {
            Some(id) => {
                *USER.lock().unwrap_or_else(|err| err.into_inner()) = Some(id.to_owned());
                next(id.to_owned())
            }
            None => report("Discord returned no user.".to_owned()),
        },
        Ok(response) => report(format!("Discord returned status {}.", response.status)),
        Err(err) => report(format!("Could not reach Discord: {err}")),
    });
}

fn me_best_effort(next: impl FnOnce(String) + Send + 'static) {
    rest::send(r#"{"method":"GET","path":"/users/@me"}"#, move |result| {
        if let Ok(response) = result
            && response.status == 200
            && let Some(id) = json(&response)["id"].as_str()
        {
            *USER.lock().unwrap_or_else(|err| err.into_inner()) = Some(id.to_owned());
            next(id.to_owned());
        }
    });
}

// Calls next with the backend, the user ID and the cloud's Authorization header.
fn authorized(next: impl FnOnce(String, String, String) + Send + 'static) {
    me(move |id| {
        let base = base();
        let Some(secret) = state()["secrets"][format!("{base}:{id}")].as_str().map(str::to_owned) else {
            settings_model::set(AUTHENTICATED, false);
            return report("This account isn't connected. Enable cloud integration again.".to_owned());
        };
        let auth = encode(format!("{secret}:{id}").as_bytes());
        next(base, id, auth);
    });
}

fn answer(result: Result<Response, String>, done: impl FnOnce(Response)) {
    match result {
        Ok(response) if response.status == 401 => {
            settings_model::set(AUTHENTICATED, false);
            report("Cloud synchronization was disabled because this account isn't connected.".to_owned());
        }
        Ok(response) if (200..300).contains(&response.status) => done(response),
        Ok(response) => report(format!("The cloud returned status {}.", response.status)),
        Err(err) => report(format!("Could not reach the cloud: {err}")),
    }
}

fn call(method: &str, url: String, auth: String, body: Option<Value>, done: impl FnOnce(Value) + Send + 'static) {
    let mut request = json!({ "method": method, "path": url, "headers": { "Authorization": auth } });
    if let Some(body) = body {
        request["body"] = body;
    }
    rest::external(&request, move |result| answer(result, |response| done(json(&response))));
}

// POST /v2/sync. A backend without it, like Vencord's, is marked v1 and fallback runs instead.
fn sync_v2(
    base: String,
    auth: String,
    body: Value,
    fallback: impl FnOnce(String, String) + Send + 'static,
    done: impl FnOnce(Value) + Send + 'static,
) {
    let request = json!({
        "method": "POST",
        "path": format!("{base}/v2/sync"),
        "headers": { "Authorization": auth },
        "body": body,
    });
    rest::external(&request, move |result| match result {
        Ok(response) if response.status == 404 => {
            log(&format!("cloud: {base} has no v2 API, using v1"));
            save(|state| state["versions"][&base] = Value::from("v1"));
            fallback(base, auth);
        }
        Err(err) => {
            let probe = json!({
                "method": "GET",
                "path": format!("{base}/v1/settings"),
                "headers": { "Authorization": auth, "Accept": "application/octet-stream" },
            });
            rest::external(&probe, move |result| match result {
                Ok(response) if matches!(response.status, 200..300 | 304 | 404) => {
                    log(&format!("cloud: {base} only answers v1, using it"));
                    save(|state| state["versions"][&base] = Value::from("v1"));
                    fallback(base, auth);
                }
                _ => report(format!("Could not reach the cloud: {err}")),
            });
        }
        result => answer(result, |response| done(json(&response))),
    });
}

fn connect(setup: usize) {
    if SETUP.load(Ordering::Acquire) != setup {
        return finish();
    }
    settings_model::set(AUTHENTICATED, true);
    report("Cloud integration enabled.".to_owned());
}

fn authorize() {
    let setup = SETUP.load(Ordering::Acquire);
    me(move |id| authorize_for(setup, id));
}

fn authorize_for(setup: usize, id: String) {
    let base = base();
    if state()["secrets"][format!("{base}:{id}")].is_string() {
        return connect(setup);
    }
    let url = format!("{base}/v1/oauth/settings");
    let done = move |result: Result<Response, String>| {
        let config = result
            .ok()
            .filter(|response| response.status == 200)
            .map(|response| json(&response));
        let config = config.unwrap_or_default();
        let (Some(client), Some(redirect)) = (config["clientId"].as_str(), config["redirectUri"].as_str()) else {
            settings_model::set(AUTHENTICATED, false);
            return report("Setup failed, couldn't get the OAuth configuration.".to_owned());
        };
        if origin(redirect) != Some(base.as_str()) {
            settings_model::set(AUTHENTICATED, false);
            return report("Authorization redirect did not match the configured cloud backend.".to_owned());
        }
        if !middle_click_tweaks::catches_urls() {
            return report("Setup failed, the authorization redirect cannot be caught on this build.".to_owned());
        }
        let link = format!(
            "discord://-/oauth2/authorize?client_id={}&response_type=code&redirect_uri={}&scope=identify",
            escape(client),
            escape(redirect)
        );
        let grant = Grant {
            setup,
            base,
            id,
            redirect: redirect.to_owned(),
            since: Instant::now(),
        };
        *AWAITED.lock().unwrap_or_else(|err| err.into_inner()) = Some(grant);
        // A second Phoenix hands the link to this one, which opens its own authorize page.
        std::thread::spawn(move || {
            let handed = std::env::current_exe().and_then(|exe| {
                std::process::Command::new(exe)
                    .env_remove("LD_PRELOAD")
                    .env_remove("DYLD_INSERT_LIBRARIES")
                    .args(["--url", "--", &link])
                    .status()
            });
            if let Err(err) = handed {
                notifications::show(format!("Setup failed: {err}"));
            }
        });
        finish();
    };
    rest::public_get(json!({"method":"GET","path":url}), done);
}

struct Grant {
    setup: usize,
    base: String,
    id: String,
    redirect: String,
    since: Instant,
}

// True for the redirect the authorize page opens, which then stays out of the browser.
pub fn take_redirect(url: &str) -> bool {
    let mut awaited = AWAITED.lock().unwrap_or_else(|err| err.into_inner());
    let Some(grant) = awaited.take_if(|grant| {
        grant.since.elapsed() < Duration::from_secs(600)
            && url
                .strip_prefix(&grant.redirect)
                .is_some_and(|query| query.starts_with('?'))
    }) else {
        return false;
    };
    drop(awaited);
    *REDIRECTED.lock().unwrap_or_else(|err| err.into_inner()) = Some((grant, url.to_owned()));
    submit(redeem, false, Box::new(|_| {}));
    true
}

fn redeem() {
    if !begin() {
        return;
    }
    let Some((grant, location)) = REDIRECTED.lock().unwrap_or_else(|err| err.into_inner()).take() else {
        return finish();
    };
    let Grant { setup, base, id, .. } = grant;
    if SETUP.load(Ordering::Acquire) != setup {
        return finish();
    }
    if !location.contains("code=") {
        return settle("Authorization was cancelled.".to_owned());
    }
    let request = json!({ "method": "GET", "path": location, "headers": { "Accept": "application/json" } });
    rest::external(&request, move |result| {
        let data = result.map(|response| json(&response)).unwrap_or_default();
        let Some(secret) = data["secret"].as_str() else {
            let reason = brief(data["error"].as_str().unwrap_or("no secret returned"));
            return report(format!("Setup failed: {reason}."));
        };
        if !save(|state| state["secrets"][format!("{base}:{id}")] = Value::from(secret)) {
            return report("Setup failed, the cloud secret could not be saved.".to_owned());
        }
        connect(setup);
    });
}

fn connected(state: &Value, base: &str, user: Option<&str>) -> bool {
    user.is_some_and(|id| state["secrets"][format!("{base}:{id}")].is_string())
}

fn enable(_: &'static str, on: bool) {
    if !on {
        SETUP.fetch_add(1, Ordering::AcqRel);
        ARMED.store(false, Ordering::Relaxed);
        ARMED_SETTINGS.store(false, Ordering::Relaxed);
        ENABLING.store(false, Ordering::Release);
        return settings_model::set(AUTHENTICATED, false);
    }
    let user = USER.lock().unwrap_or_else(|err| err.into_inner()).clone();
    if connected(&state(), &base(), user.as_deref()) {
        ARMED.store(false, Ordering::Relaxed);
        ARMED_SETTINGS.store(false, Ordering::Relaxed);
        return settings_model::set(AUTHENTICATED, true);
    }
    if begin() {
        ENABLING.store(true, Ordering::Release);
        authorize();
    }
}

fn reauthorize() {
    if begin() {
        let setup = SETUP.load(Ordering::Acquire);
        me(move |id| {
            forget(&id);
            settings_model::set(AUTHENTICATED, false);
            authorize_for(setup, id);
        });
    }
}

// Like Equicord's changeUrl: the new backend's secret is dropped and integration turns off.
fn change_url(url: &str) {
    if url == self::url() {
        return;
    }
    SETUP.fetch_add(1, Ordering::AcqRel);
    settings_model::put(URL, Value::from(url));
    settings_model::set(AUTHENTICATED, false);
    let user = USER.lock().unwrap_or_else(|err| err.into_inner()).clone();
    match user {
        Some(id) => forget(&id),
        None => me_best_effort(|id| forget(&id)),
    }
}

fn choose_backend(url: &'static str) {
    CUSTOM.store(url == "custom", Ordering::Relaxed);
    if url == "custom" {
        return;
    }
    INVALID.store(false, Ordering::Relaxed);
    if origin(url) == Some(base().as_str()) && settings_model::get(AUTHENTICATED) {
        return;
    }
    let url_changed = url != self::url();
    if url_changed {
        SETUP.fetch_add(1, Ordering::AcqRel);
        settings_model::put(URL, Value::from(url));
        settings_model::set(AUTHENTICATED, false);
    }
    if begin() {
        let setup = SETUP.load(Ordering::Acquire);
        me(move |id| {
            if url_changed {
                forget(&id);
            }
            authorize_for(setup, id);
        });
    } else if url_changed {
        let user = USER.lock().unwrap_or_else(|err| err.into_inner()).clone();
        match user {
            Some(id) => forget(&id),
            None => me_best_effort(|id| forget(&id)),
        }
    }
}

fn edit_url(_: &'static str, text: &str) {
    let valid = origin(text.trim()).is_some();
    INVALID.store(!valid, Ordering::Relaxed);
    if valid {
        change_url(text.trim());
    }
}

fn paste_url(_: &'static str) {
    if let Some(text) = Gpui.clipboard_text().filter(|s| !s.trim().is_empty()) {
        edit_url(URL, &text);
        return;
    }
    std::thread::spawn(|| {
        if let Some(text) = plugins::natives::call("readClipboard", &json!([]))
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .filter(|s| !s.trim().is_empty())
        {
            edit_url(URL, &text);
        }
    });
}

fn choose_direction(direction: &'static str) {
    *DIRECTION.lock().unwrap_or_else(|err| err.into_inner()) = Some(Direction::named(direction));
    save(|state| state["direction"] = Value::from(direction));
}

fn link(arg: &'static str) {
    let url = if arg == "privacy policy" {
        POLICY
    } else {
        crate::branding::SITE
    };
    super::equicord::open(OsStr::new(url));
}

fn apply(response: &Value) -> Result<(Option<usize>, usize), String> {
    APPLYING_PULL.store(true, Ordering::Release);
    let applied = match downloaded(response) {
        Download::Unreadable => Err("The cloud sent settings that could not be read.".to_owned()),
        Download::Missing => Ok((None, apply_datastore_downloads(response))),
        Download::Settings(settings) => {
            let wrapped = json!({ "settings": settings });
            match settings_model::import(&wrapped, keys(Some(&wrapped))) {
                Ok(count) => Ok((Some(count), apply_datastore_downloads(response))),
                Err(err) => Err(format!("Import failed: {err}.")),
            }
        }
    };
    APPLYING_PULL.store(false, Ordering::Release);
    applied
}

fn restart_notice() {
    let notice = json!({
        "title": "Cloud Settings",
        "body": "Your settings have been updated! Click here to restart to fully apply changes!",
        "noPersist": true,
    });
    notifications::show_clicking(&notice, Click::Restart);
}

fn took(status: String) {
    APPLIED.store(true, Ordering::Release);
    if !QUIET.load(Ordering::Acquire) {
        restart_notice();
    }
    settle(status);
}

fn pushed(generation: u64, applied: bool) {
    if PUSH_GEN.load(Ordering::Acquire) == generation {
        set_dirty(false);
    }
    let status = "Synchronized settings to the cloud.".to_owned();
    match applied {
        true => took(status),
        false => inform(status),
    }
}

fn push() {
    if begin() {
        if let Err(unknown) = settings_model::known() {
            return report(unknown.to_owned());
        }
        authorized(|base, id, auth| match v1(&base) {
            true => push_v1(base, auth),
            false => push_v2(base, id, auth),
        });
    }
}

fn push_v2(base: String, id: String, auth: String) {
    let account = format!("{base}:{id}");
    let generation = PUSH_GEN.load(Ordering::Acquire);
    let seen = state()["seen"][&account].as_array().cloned().unwrap_or_default();
    let mut data = vec![
        (
            "settings",
            settings_model::export(keys(None))["settings"].take().to_string(),
        ),
        ("dataStore", datastore::export_entries().to_string()),
    ];
    let css = styles::get_quick_css();
    if !css.is_empty() {
        data.push(("quickCss", css));
    }
    let uploads: Vec<Value> = data
        .into_iter()
        .filter_map(|(key, text)| {
            // The server's checksum of a value: the first 8 bytes of its SHA-256.
            let checksum: String = Sha256::digest(&text)[..8]
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            let unchanged = seen
                .iter()
                .any(|entry| entry["key"] == key && entry["checksum"] == checksum.as_str());
            (!unchanged).then(|| json!({ "key": key, "value": encode(text.as_bytes()), "checksum": checksum }))
        })
        .collect();
    // An automatic push with nothing new asks the cloud nothing.
    if uploads.is_empty() && QUIET.load(Ordering::Acquire) {
        return pushed(generation, false);
    }
    let body = json!({ "client_manifest": seen, "uploads": uploads });
    sync_v2(base, auth, body, push_v1, move |response| {
        let applied = match apply(&response) {
            Ok((count, other)) => count.is_some() || other > 0,
            Err(err) => return report(err),
        };
        save(|state| state["seen"][&account] = response["server_manifest"].clone());
        match failure(&response) {
            Some(failure) => report(failure),
            None => pushed(generation, applied),
        }
    });
}

fn push_v1(base: String, auth: String) {
    let generation = PUSH_GEN.load(Ordering::Acquire);
    let blob = json!({
        "settings": settings_model::export(keys(None))["settings"].take(),
        "quickCss": styles::get_quick_css(),
    });
    let body = miniz_oxide::deflate::compress_to_vec(blob.to_string().as_bytes(), 6);
    let request = json!({
        "method": "PUT",
        "path": format!("{base}/v1/settings"),
        "headers": { "Authorization": auth, "Content-Type": "application/octet-stream" },
    });
    rest::external_raw(&request, body, move |result| {
        answer(result, |response| {
            if let Some(written) = json(&response)["written"].as_u64() {
                save(|state| state["seenVersion"] = Value::from(written));
            }
            pushed(generation, false);
        })
    });
}

fn pull() {
    pull_since(true);
}

// Without force, what this device already synced stays, and so do settings changed after the cloud's.
fn pull_since(force: bool) {
    if begin() {
        authorized(move |base, id, auth| match v1(&base) {
            true => pull_v1(base, auth, force),
            false => pull_v2(base, id, auth, force),
        });
    }
}

fn pull_v2(base: String, id: String, auth: String, force: bool) {
    let account = format!("{base}:{id}");
    let seen = match force {
        true => Vec::new(),
        false => state()["seen"][&account].as_array().cloned().unwrap_or_default(),
    };
    let body = json!({ "client_manifest": seen, "uploads": [] });
    let fallback = move |base, auth| pull_v1(base, auth, force);
    sync_v2(base, auth, body, fallback, move |response| {
        if let Some(failure) = failure(&response) {
            return report(failure);
        }
        let (count, ds_count) = match apply(&response) {
            Ok(applied) => applied,
            Err(err) => return report(err),
        };
        save(|state| state["seen"][&account] = response["server_manifest"].clone());
        let in_cloud = response["server_manifest"]
            .as_array()
            .is_some_and(|entries| entries.iter().any(|entry| entry["key"] == "settings"));
        let message = match count {
            Some(count) if ds_count == 0 => format!("Imported {count} settings from the cloud."),
            Some(count) => format!("Imported {count} settings and {ds_count} DataStore entries from the cloud."),
            None if ds_count > 0 => format!("Imported {ds_count} DataStore entries from the cloud."),
            None if in_cloud => return inform("Your settings are up to date.".to_owned()),
            None => return inform("There are no settings in the cloud.".to_owned()),
        };
        set_dirty(false);
        took(message);
    });
}

fn pull_v1(base: String, auth: String, force: bool) {
    let seen = state()["seenVersion"].as_u64().unwrap_or(0);
    let request = json!({
        "method": "GET",
        "path": format!("{base}/v1/settings"),
        "headers": { "Authorization": auth, "Accept": "application/octet-stream", "If-None-Match": seen.to_string() },
    });
    rest::external(&request, move |result| match result {
        Ok(response) if response.status == 404 => inform("There are no settings in the cloud.".to_owned()),
        Ok(response) if response.status == 304 => inform("Your settings are up to date.".to_owned()),
        result => answer(result, |response| {
            let Some(settings) = inflated(&response.bytes) else {
                return report("The cloud sent settings that could not be read.".to_owned());
            };
            let written = response.headers.get("etag").and_then(|etag| etag.parse::<u64>().ok());
            if !force && written.is_some_and(|written| written < seen) {
                return inform("Your local settings are newer than the cloud ones.".to_owned());
            }
            if let Some(written) = written {
                save(|state| state["seenVersion"] = Value::from(written));
            }
            APPLYING_PULL.store(true, Ordering::Release);
            let res = settings_model::import(&settings, keys(Some(&settings)));
            if res.is_ok() {
                if let Some(ds) = settings.get("dataStore") {
                    let _ = datastore::import_entries(ds);
                }
                if let Some(css) = settings.get("quickCss").and_then(Value::as_str)
                    && !css.is_empty()
                {
                    let _ = styles::set_quick_css(css);
                }
            }
            APPLYING_PULL.store(false, Ordering::Release);
            match res {
                Ok(count) => {
                    set_dirty(false);
                    took(format!("Imported {count} settings from the cloud."));
                }
                Err(err) => report(format!("Import failed: {err}.")),
            }
        }),
    });
}

fn should_auto_sync(want: &str) -> bool {
    if !settings_model::get_or(AUTHENTICATED, false) || !settings_model::get_or(SYNC, false) {
        return false;
    }
    let dir = direction();
    dir == Direction::Both || dir.name() == want
}

pub fn start() {
    if AUTO_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    // Debounced auto-push whenever local settings change.
    settings_model::on_change(|key| {
        if key.starts_with("cloud.") || APPLYING_PULL.load(Ordering::Acquire) {
            return;
        }
        set_dirty(true);
        PUSH_GEN.fetch_add(1, Ordering::AcqRel);
        if !should_auto_sync("push") || PUSH_PENDING.swap(true, Ordering::AcqRel) {
            return;
        }
        std::thread::spawn(|| {
            let mut generation = 0;
            while generation != PUSH_GEN.load(Ordering::Acquire) {
                generation = PUSH_GEN.load(Ordering::Acquire);
                std::thread::sleep(Duration::from_secs(60));
            }
            PUSH_PENDING.store(false, Ordering::Release);
            if should_auto_sync("push") {
                log("cloud: auto-pushing changed settings");
                run("push", true, false, |_| {});
            }
        });
    });
    // Sync once READY arrives (client authenticated with Discord).
    static SYNCED: AtomicBool = AtomicBool::new(false);
    gateway::after(gateway::Owner::new(), "READY", |_, _| {
        if SYNCED.swap(true, Ordering::AcqRel) {
            return;
        }
        // Unsent changes go up first, otherwise the cloud's newer settings come down.
        if should_auto_sync("push") && dirty() {
            log("cloud: pushing unsent changes on READY");
            run("push", true, false, |_| {});
        } else if should_auto_sync("pull") {
            log("cloud: auto-pulling settings on READY");
            run("pull", true, false, |applied| {
                if applied {
                    restart_notice();
                }
            });
        }
    });
}

pub fn status() -> Value {
    json!({
        "authenticated": settings_model::get_or(AUTHENTICATED, false),
        "settingsSync": settings_model::get_or(SYNC, false),
        "direction": direction().name(),
        "url": url(),
        "busy": BUSY.load(Ordering::Acquire),
    })
}

// done hears whether the cloud's settings were applied, once the operation has ended.
pub fn run(op: &str, quiet: bool, force: bool, done: impl FnOnce(bool) + Send + 'static) {
    let start: fn() = match op {
        "push" => push,
        "pull" if force => pull,
        "pull" => || pull_since(false),
        "delete" => delete_settings,
        "erase" => erase,
        "authorize" => || enable(AUTHENTICATED, true),
        "deauthorize" => || {
            if begin() {
                me(|id| {
                    save(|state| {
                        if let Some(secrets) = state["secrets"].as_object_mut() {
                            secrets.remove(&format!("{}:{id}", base()));
                        }
                    });
                    finish();
                });
            }
        },
        _ => return done(false),
    };
    submit(start, quiet, Box::new(done));
}

pub fn set_direction(direction: &str) -> Result<(), String> {
    let named = Direction::named(direction).name();
    if named != direction {
        return Err("the direction is push, pull, both or manual".to_owned());
    }
    choose_direction(named);
    Ok(())
}

// This account's cloud secret and user id.
pub fn authorization(done: impl FnOnce(Option<(String, String)>) + Send + 'static) {
    rest::send(r#"{"method":"GET","path":"/users/@me"}"#, move |result| {
        let id = result
            .ok()
            .filter(|response| response.status == 200)
            .and_then(|response| json(&response)["id"].as_str().map(str::to_owned));
        done(id.and_then(|id| {
            let secret = state()["secrets"][format!("{}:{id}", base())].as_str()?.to_owned();
            Some((secret, id))
        }));
    });
}

fn delete_settings() {
    if !begin() {
        return;
    }
    authorized(|base, id, auth| {
        save(|state| state["seen"][format!("{base}:{id}")] = Value::Null);
        if v1(&base) {
            return call("DELETE", format!("{base}/v1/settings"), auth, None, |_| {
                save(|state| state["seenVersion"] = Value::from(0));
                report("Settings deleted from the cloud.".to_owned());
            });
        }
        let base_fallback = base.clone();
        let auth_fallback = auth.clone();
        let req = json!({
            "method": "GET",
            "path": format!("{base}/v2/manifest"),
            "headers": { "Authorization": auth.clone() },
        });
        rest::external(&req, move |result| match result {
            Ok(response) if response.status == 404 => {
                save(|state| state["versions"][&base_fallback] = Value::from("v1"));
                call(
                    "DELETE",
                    format!("{base_fallback}/v1/settings"),
                    auth_fallback,
                    None,
                    |_| {
                        save(|state| state["seenVersion"] = Value::from(0));
                        report("Settings deleted from the cloud.".to_owned());
                    },
                );
            }
            result => answer(result, |response| {
                let body = json(&response);
                let keys: Vec<String> = body["entries"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|entry| entry["key"].as_str().map(str::to_owned))
                    .take(MOST_KEYS)
                    .collect();
                if keys.is_empty() {
                    return report("Settings deleted from the cloud.".to_owned());
                }
                let left = Arc::new(AtomicUsize::new(keys.len()));
                let first_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
                let auth_failed = Arc::new(AtomicBool::new(false));
                for key in keys {
                    let left = left.clone();
                    let first_err = first_err.clone();
                    let auth_failed = auth_failed.clone();
                    let req = json!({
                        "method": "DELETE",
                        "path": format!("{base}/v2/data/{}", escape(&key)),
                        "headers": { "Authorization": auth.clone() },
                    });
                    rest::external(&req, move |result| {
                        match result {
                            Ok(response) if response.status == 401 => {
                                auth_failed.store(true, Ordering::Release);
                                let mut slot = first_err.lock().unwrap_or_else(|e| e.into_inner());
                                if slot.is_none() {
                                    *slot = Some(
                                        "Cloud synchronization was disabled because this account isn't connected."
                                            .to_owned(),
                                    );
                                }
                            }
                            Ok(response) if (200..300).contains(&response.status) => {}
                            Ok(response) => {
                                let mut slot = first_err.lock().unwrap_or_else(|e| e.into_inner());
                                if slot.is_none() {
                                    *slot = Some(format!("The cloud returned status {}.", response.status));
                                }
                            }
                            Err(err) => {
                                let mut slot = first_err.lock().unwrap_or_else(|e| e.into_inner());
                                if slot.is_none() {
                                    *slot = Some(format!("Could not reach the cloud: {err}"));
                                }
                            }
                        }
                        if left.fetch_sub(1, Ordering::AcqRel) == 1 {
                            if auth_failed.load(Ordering::Acquire) {
                                settings_model::set(AUTHENTICATED, false);
                            }
                            let err = first_err.lock().unwrap_or_else(|e| e.into_inner()).take();
                            report(err.unwrap_or_else(|| "Settings deleted from the cloud.".to_owned()));
                        }
                    });
                }
            }),
        });
    });
}

fn delete_settings_armed() {
    if ARMED_SETTINGS.swap(true, Ordering::Relaxed) {
        delete_settings();
    }
}

fn delete_account() {
    if ARMED.swap(true, Ordering::Relaxed) {
        erase();
    }
}

fn erase() {
    if !begin() {
        return;
    }
    authorized(|base, id, auth| {
        call("DELETE", format!("{base}/v1/"), auth, None, move |_| {
            forget(&id);
            settings_model::set(AUTHENTICATED, false);
            report("Erased all cloud data.".to_owned());
        });
    });
}

#[cfg(any(windows, target_os = "macos"))]
fn backend_icon(index: usize) -> Option<&'static str> {
    Some(BACKENDS[index].2)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn backend_icon(_: usize) -> Option<&'static str> {
    None
}

pub fn render(g: &Gpui) -> Div {
    let busy = BUSY.load(Ordering::Acquire);
    let status = STATUS.lock().ok().and_then(|status| status.clone());
    let authenticated = settings_model::get_or(AUTHENTICATED, false);
    let sync_on = settings_model::get_or(SYNC, false);
    let sync = authenticated && sync_on;
    let url = url();
    let direction = direction();
    let heading = |title, text| g.heading(SharedString::new(title), SharedString::new(text));
    let section = |page: Div, title, text| g.child(g.child(page, g.divider()), heading(title, text));

    let mut page = g.child(
        g.stack(16.0),
        heading(
            "Cloud Integration",
            "Kittycord's cloud integration lets you synchronize your settings across multiple devices and Discord installations. Your data is securely stored and can be restored at any time.",
        ),
    );
    let about = g.rich_text(
        &[
            ("We use our own backend with enhanced features. View our", None),
            ("privacy policy", Some("privacy policy")),
            ("to see what we store and how we use your data.", None),
        ],
        14.0,
        BLUE,
        link,
    );
    page = g.child(page, g.notice("icons/CircleInformation.svg", BLUE, about));
    if let Some(status) = status {
        page = g.child(page, g.text(&status, 14.0, 0.0, MUTED));
    }
    page = g.child(
        page,
        g.switch_row(
            AUTHENTICATED,
            "Enable Cloud Integration",
            "Connect to the cloud backend for settings synchronization. This will request authorization if you haven't set up cloud integration yet.",
            authenticated || ENABLING.load(Ordering::Acquire),
            enable,
        ),
    );

    page = section(
        page,
        "Cloud Backend",
        "Choose which cloud backend to use for storing your settings. You can use Kittycord's cloud service or a self-hosted instance.",
    );
    let backends: Vec<Choice> = BACKENDS
        .iter()
        .enumerate()
        .map(|(index, &(label, value, _))| Choice {
            label,
            value,
            icon: backend_icon(index),
        })
        .chain([Choice {
            label: "Custom",
            value: "custom",
            icon: Some("icons/Wrench.svg"),
        }])
        .collect();
    let current_origin = origin(&url);
    let matched_preset = BACKENDS
        .iter()
        .find(|&&(_, value, _)| origin(value) == current_origin)
        .map(|&(_, value, _)| value);
    let custom_mode = CUSTOM.load(Ordering::Relaxed);
    let pick = match (matched_preset, custom_mode) {
        (Some(value), false) => value,
        _ => "custom",
    };
    page = g.child(page, g.select("cloud-backend", &backends, pick, busy, choose_backend));
    let mut row = g.style(g.flex(g.div()), |style| {
        style.px::<2>(style.layout.gap, 8.0);
        style.put(style.layout.align_items, 4u8);
    });
    let input = || {
        g.style(g.div(), |style| {
            style.flex_grow(1.0);
        })
    };
    row = match g.text_input(input, URL, &url, "", edit_url) {
        Some(input) => g.child(row, input),
        None => {
            let text = g.style(g.text(&url, 14.0, 0.0, MUTED), |style| {
                style.flex_grow(1.0);
            });
            let row = g.child(row, text);
            g.button_for_with(row, "cloud-url-paste", "Paste", SECONDARY, SMALL, busy, paste_url)
        }
    };
    row = g.button_with(
        row,
        "Reauthorize",
        PRIMARY,
        MEDIUM,
        false,
        Some("icons/Refresh.svg"),
        !authenticated || busy,
        reauthorize,
    );
    page = g.child(page, row);
    if INVALID.load(Ordering::Relaxed) || current_origin.is_none() {
        page = g.child(page, g.text("Invalid URL", 14.0, 0.0, RED));
    }

    page = section(
        page,
        "Settings Synchronization",
        "Synchronize your Kittycord settings to the cloud. This makes it easy to keep your configuration consistent across multiple devices without manual import/export.",
    );
    page = g.child(
        page,
        g.switch_with(
            SYNC,
            "Enable Settings Synchronization",
            "When enabled, your settings can be synchronized to and from the cloud. Use the actions below to synchronize manually.",
            sync_on,
            !authenticated,
            settings_model::set,
        ),
    );

    page = section(
        page,
        "Synchronization Rules for This Device",
        "This setting controls how settings move between this device and the cloud. You can let changes flow both ways, or choose one place to be the main source of truth.",
    );
    page = g.child(
        page,
        g.select(
            "cloud-direction",
            &DIRECTIONS,
            direction.name(),
            !sync || busy,
            choose_direction,
        ),
    );
    let mut buttons = g.style(g.flex(g.div()), |style| style.px::<2>(style.layout.gap, 8.0));
    for (label, icon, click, allowed) in [
        (
            "Upload to Cloud",
            "icons/CloudUpload.svg",
            push as fn(),
            direction.uploads(),
        ),
        (
            "Download from Cloud",
            "icons/CloudDownload.svg",
            pull,
            direction.downloads(),
        ),
    ] {
        let cell = g.style(g.flex(g.div()), |style| {
            style.px::<1>(style.layout.flex_basis, 0.0);
            style.flex_grow(1.0);
            style.put(style.layout.justify_content, 4u8);
        });
        let button = g.button_with(
            cell,
            label,
            PRIMARY,
            MEDIUM,
            true,
            Some(icon),
            !sync || busy || !allowed,
            click,
        );
        buttons = g.child(buttons, button);
    }
    page = g.child(page, buttons);
    if !authenticated {
        let warning = g.rich_text(
            &[(
                "Enable cloud integration above to use settings synchronization features.",
                None,
            )],
            14.0,
            YELLOW,
            link,
        );
        page = g.child(page, g.notice("icons/Warning.svg", YELLOW, warning));
    }

    page = section(
        page,
        "Danger Zone",
        "Permanently delete all your data from the cloud. This action cannot be undone and will remove all synchronized settings and any other data stored on the cloud backend.",
    );
    let row = g.style(g.flex(g.div()), |style| style.px::<2>(style.layout.gap, 8.0));
    let trash = Some("icons/Trash.svg");
    let settings_btn = g
        .confirm_button(
            || g.div(),
            "Delete Cloud Settings",
            DANGER,
            MEDIUM,
            trash,
            !sync || busy,
            &ERASE_SETTINGS,
        )
        .unwrap_or_else(|| {
            let label = match ARMED_SETTINGS.load(Ordering::Relaxed) {
                true => "Confirm Delete Cloud Settings",
                false => "Delete Cloud Settings",
            };
            g.button_with(
                g.div(),
                label,
                DANGER,
                MEDIUM,
                false,
                trash,
                !sync || busy,
                delete_settings_armed,
            )
        });
    let row = g.child(row, settings_btn);
    let skull = Some("icons/Skull.svg");
    let account = g
        .confirm_button(
            || g.div(),
            "Delete Cloud Account",
            DANGER_SECONDARY,
            MEDIUM,
            skull,
            !authenticated || busy,
            &ERASE,
        )
        .unwrap_or_else(|| {
            let label = match ARMED.load(Ordering::Relaxed) {
                true => "Confirm Delete Cloud Account",
                false => "Delete Cloud Account",
            };
            g.button_with(
                g.div(),
                label,
                DANGER_SECONDARY,
                MEDIUM,
                false,
                skull,
                !authenticated || busy,
                delete_account,
            )
        });
    g.center(g.child(page, g.child(row, account)))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    #[test]
    fn the_awaited_redirect_is_redeemed_and_nothing_else_is_taken() {
        let _home = crate::api::settings_model::tests::Home::new("redirect");
        crate::api::rest::set_test_mock(Some(|_: &Value| {
            Ok(crate::api::rest::Response {
                status: 200,
                text: r#"{"secret":"made-up-secret"}"#.to_owned(),
                bytes: Vec::new(),
                headers: Default::default(),
            })
        }));
        let redirect = "https://cloud.equicord.org/v1/oauth/callback";
        let awaited = || super::Grant {
            setup: super::SETUP.load(std::sync::atomic::Ordering::Acquire),
            base: "https://cloud.equicord.org".to_owned(),
            id: "1".to_owned(),
            redirect: redirect.to_owned(),
            since: std::time::Instant::now(),
        };
        let secret = || super::state()["secrets"]["https://cloud.equicord.org:1"].clone();

        *super::AWAITED.lock().unwrap() = Some(awaited());
        for other in [
            redirect.to_owned(),
            format!("{redirect}s?code=1"),
            "https://example.com/v1/oauth/callback?code=1".to_owned(),
        ] {
            assert!(!super::take_redirect(&other), "{other}");
        }
        assert!(super::take_redirect(&format!("{redirect}?error=access_denied")));
        assert!(!super::take_redirect(&format!("{redirect}?code=1")));
        assert_eq!(secret(), Value::Null);

        *super::AWAITED.lock().unwrap() = Some(awaited());
        assert!(super::take_redirect(&format!("{redirect}?code=1")));
        crate::api::rest::clear_test_mock();
        assert_eq!(secret(), "made-up-secret");
    }

    #[test]
    fn base64_round_trips() {
        assert_eq!(
            [b"M".as_slice(), b"Ma", b"Man"].map(super::encode),
            ["TQ==", "TWE=", "TWFu"]
        );
        for text in ["", "a", "ab", "abc", "{\"plugins\":{\"NoTrack\":{}}}"] {
            let value = super::encode(Value::from(text).to_string().as_bytes());
            let response = json!({ "downloads": [{ "key": "settings", "value": value }] });
            assert_eq!(super::decoded(&response["downloads"][0]), Some(Value::from(text)));
        }
    }

    #[test]
    fn a_settings_entry_that_is_not_an_object_is_unreadable_and_no_entry_is_missing() {
        let entry = |value: Value| json!({ "downloads": [{ "key": "settings", "value": value }] });
        let settings = json!({ "plugins": { "NoTrack": { "enabled": true } } });
        assert_eq!(
            super::downloaded(&entry(Value::from(super::encode(settings.to_string().as_bytes())))),
            super::Download::Settings(settings)
        );
        for unreadable in [Value::from(super::encode(b"[]")), Value::from("!!"), Value::from(7)] {
            assert_eq!(super::downloaded(&entry(unreadable)), super::Download::Unreadable);
        }
        for missing in [
            json!({}),
            json!({ "downloads": [{ "key": "themes", "value": "e30=" }] }),
        ] {
            assert_eq!(super::downloaded(&missing), super::Download::Missing);
        }
    }

    #[test]
    fn a_state_file_of_another_shape_reads_as_empty_where_it_is_wrong() {
        let empty = json!({ "secrets": {}, "versions": {}, "seen": {} });
        for read in [
            None,
            Some(json!([])),
            Some(json!("text")),
            Some(json!({ "secrets": 0, "versions": [], "seen": 5 })),
        ] {
            assert_eq!(super::usable(read), empty);
        }
        let kept = json!({ "secrets": { "https://cloud.equicord.org:1": "made-up-secret" }, "versions": {}, "seen": {}, "seenVersion": 5 });
        assert_eq!(super::usable(Some(kept.clone())), kept);
    }

    #[test]
    fn a_one_way_direction_stops_the_other_way_and_every_choice_has_one() {
        use super::Direction::{Both, Manual, Pull, Push};
        assert_eq!(
            [Both, Push, Pull, Manual].map(|d| d.uploads()),
            [true, true, false, true]
        );
        assert_eq!(
            [Both, Push, Pull, Manual].map(|d| d.downloads()),
            [true, false, true, true]
        );
        let choices = super::DIRECTIONS.map(|choice| super::Direction::named(choice.value));
        assert_eq!(choices, [Both, Push, Pull, Manual]);
        assert_eq!(choices.map(|d| d.name()), super::DIRECTIONS.map(|choice| choice.value));
        assert_eq!(super::Direction::named(""), Both);
    }

    #[test]
    fn backend_text_is_cut_on_a_character() {
        assert_eq!(super::brief("quota"), "quota");
        assert_eq!(super::brief(&"é".repeat(300)), "é".repeat(200));
    }

    #[test]
    fn only_the_signed_in_account_with_a_secret_on_this_backend_is_connected() {
        let state = json!({ "secrets": { "https://cloud.equicord.org:390884143749136386": "made-up-secret" } });
        let connected = |base, user| super::connected(&state, base, user);
        assert!(connected("https://cloud.equicord.org", Some("390884143749136386")));
        assert!(!connected("https://cloud.equicord.org", Some("1")));
        assert!(!connected("https://api.vencord.dev", Some("390884143749136386")));
        assert!(!connected("https://cloud.equicord.org", None));
        assert!(!super::connected(
            &json!({}),
            "https://cloud.equicord.org",
            Some("390884143749136386")
        ));
    }

    #[test]
    fn origins_match_url_origin() {
        assert_eq!(
            super::origin("https://cloud.equicord.org/"),
            Some("https://cloud.equicord.org")
        );
        assert_eq!(super::origin("https://host:8080/path?x#y"), Some("https://host:8080"));
        assert_eq!(
            super::origin("https://api.vencord.dev"),
            Some("https://api.vencord.dev")
        );
        assert_eq!(super::origin("http://localhost"), Some("http://localhost"));
        assert_eq!(super::origin("http://localhost:8080/v2"), Some("http://localhost:8080"));
        assert_eq!(super::origin("http://127.0.0.1:8080/"), Some("http://127.0.0.1:8080"));
        assert_eq!(super::origin("http://[::1]:8080/"), Some("http://[::1]:8080"));
        for invalid in [
            "",
            "cloud.equicord.org",
            "http://cloud.equicord.org/",
            "http://localhost.evil.com/",
            "http://127.0.0.1.evil.com/",
            "https://",
            "https:///x",
            "https://a b/",
        ] {
            assert_eq!(super::origin(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn plain_http_origins_are_loopback_only() {
        for &(url, expected) in crate::api::local_net::LOOPBACK_HTTP_CASES {
            assert_eq!(super::origin(url).is_some(), expected, "{url}");
        }
    }

    #[test]
    fn v1_blobs_inflate() {
        let settings = json!({ "settings": { "plugins": { "NoTrack": { "enabled": true } } } });
        let blob = miniz_oxide::deflate::compress_to_vec(settings.to_string().as_bytes(), 6);
        assert_eq!(super::inflated(&blob), Some(settings));
        assert_eq!(super::inflated(b"not deflate"), None);
        let limit = super::super::backup_restore::IMPORT_LIMIT as usize;
        let large = serde_json::Value::String("a".repeat(limit));
        let bomb = miniz_oxide::deflate::compress_to_vec(large.to_string().as_bytes(), 6);
        assert!(bomb.len() < limit / 100);
        assert_eq!(super::inflated(&bomb), None);
    }
}
