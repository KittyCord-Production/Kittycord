use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock};

use serde_json::Value;

use super::REPO_URL;
use crate::api::SharedString;
use crate::api::settings_model::{self, Choices, Literal, Setting};
#[cfg(any(windows, target_os = "macos"))]
use crate::api::{rest, users};
use crate::bridge;
#[cfg(any(windows, target_os = "macos"))]
use crate::components::artwork;
use crate::components::gpui::{
    Ask, Choice, Div, Gpui, MODAL_SIZE_MD, Places, PoolFull, SwitchAction, forget_text_inputs, interned,
    interned_placeholder, open_custom_view_modal, redraw_view, slider_value,
};
#[cfg(any(windows, target_os = "macos"))]
use crate::components::gpui::{ViewRefusal, interned_asset};
use crate::patches::relaunch;
#[cfg(any(windows, target_os = "macos"))]
use crate::plugin_api::badges::recognition;
use crate::plugins::{self, Plugin};

const SURFACE: [f32; 4] = [0.65, 0.08, 0.52, 0.05];
const TEXT: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const MUTED: [f32; 4] = [0.0, 0.0, 0.86, 1.0];
pub(super) const ICON: [f32; 4] = [0.0, 0.0, 0.73, 1.0];
const LINK: [f32; 4] = [0.6, 0.85, 0.62, 1.0];
const RED: [f32; 4] = [0.0, 0.8, 0.65, 1.0];
const YELLOW: [f32; 4] = [0.11, 0.9, 0.55, 1.0];

// GPUI AlignItems / JustifyContent discriminants.
const START: u8 = 0;
const FLEX_END: u8 = 3;
const CENTER: u8 = 4;
const SPACE_BETWEEN: u8 = 6;
const SPACE_EVENLY: u8 = 7;

// Mana button variants and sizes.
const PRIMARY: u8 = 0;
const SECONDARY: u8 = 1;
const DANGER: u8 = 2;
const DANGER_SECONDARY: u8 = 3;
const POSITIVE: u8 = 4;
const SMALL: u8 = 1;
const MEDIUM: u8 = 2;

const SHOW_ALL: &str = "show-all";
const SHOW_ENABLED: &str = "show-enabled";
const SHOW_DISABLED: &str = "show-disabled";
const SHOW_FAVORITES: &str = "show-favorites";
const SHOW_USERPLUGINS: &str = "show-userplugins";
const FAVORITES_KEY: &str = "plugins.favorites";

const DISABLE_ALL_ASK: Ask = Ask {
    title: "Disable All Plugins",
    message: "Are you sure you want to disable every non-required plugin? You may need to restart Discord.",
    confirm: "Disable All",
    action: disable_all,
};

const RESET_MODAL_ASK: Ask = Ask {
    title: "Reset Plugin Settings",
    message: "Reset all settings for this plugin back to their default values?",
    confirm: "Reset",
    action: reset_modal_plugin,
};

const STATUSES: [Choice; 5] = [
    Choice {
        label: "Show All",
        value: SHOW_ALL,
        icon: None,
    },
    Choice {
        label: "Show Enabled",
        value: SHOW_ENABLED,
        icon: None,
    },
    Choice {
        label: "Show Disabled",
        value: SHOW_DISABLED,
        icon: None,
    },
    Choice {
        label: "Show Favorites",
        value: SHOW_FAVORITES,
        icon: None,
    },
    Choice {
        label: "Show UserPlugins",
        value: SHOW_USERPLUGINS,
        icon: None,
    },
];

static RESTART: AtomicBool = AtomicBool::new(false);
static ARMED_DISABLE: AtomicBool = AtomicBool::new(false);
static MODAL_PLUGIN: Mutex<Option<&'static str>> = Mutex::new(None);
// What a plugin said about the last value entered, by setting key.
static ERRORS: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
static REVEALED_INPUT: Mutex<Option<&'static str>> = Mutex::new(None);
static COLOR_PICKER: Mutex<Option<&'static str>> = Mutex::new(None);
static SEARCH: Mutex<String> = Mutex::new(String::new());
static STATUS: Mutex<&'static str> = Mutex::new(SHOW_ALL);
static TAGS: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

// Users whose profile Discord refuses, so Phoenix's profile view would show only the ID.
static REFUSED: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());

#[cfg(any(windows, target_os = "macos"))]
enum Avatar {
    Loading,
    Ready(&'static str),
    Failed(std::time::Instant),
}

// How long a failed avatar waits before the next draw asks for it again.
#[cfg(any(windows, target_os = "macos"))]
const RETRY: std::time::Duration = std::time::Duration::from_secs(60);

#[cfg(any(windows, target_os = "macos"))]
fn wanted(avatar: Option<&Avatar>, now: std::time::Instant) -> bool {
    match avatar {
        None => true,
        Some(Avatar::Loading | Avatar::Ready(_)) => false,
        Some(Avatar::Failed(at)) => now.saturating_duration_since(*at) >= RETRY,
    }
}

// Discord's answer for a profile it will not show, as opposed to a lookup that failed.
#[cfg(any(windows, target_os = "macos"))]
fn refuses(status: u16) -> bool {
    matches!(status, 403 | 404)
}

// The asset path once the avatar is downloaded. A call starts the download when none
// runs: the hash from Phoenix's user store, else GET /users/<id>/profile, then the CDN,
// or Discord's default avatar. The modal redraws once it lands.
#[cfg(any(windows, target_os = "macos"))]
fn avatar(id: u64) -> Option<&'static str> {
    static AVATARS: Mutex<BTreeMap<u64, Avatar>> = Mutex::new(BTreeMap::new());
    fn settle(id: u64, avatar: Avatar) {
        AVATARS.lock().unwrap_or_else(|err| err.into_inner()).insert(id, avatar);
    }
    let mut avatars = AVATARS.lock().unwrap_or_else(|err| err.into_inner());
    if let Some(Avatar::Ready(path)) = avatars.get(&id) {
        return Some(path);
    }
    if !wanted(avatars.get(&id), std::time::Instant::now()) {
        return None;
    }
    avatars.insert(id, Avatar::Loading);
    drop(avatars);
    fn download(id: u64, hash: Option<String>) {
        std::thread::spawn(move || {
            let url = match hash {
                Some(hash) => format!("https://cdn.discordapp.com/avatars/{id}/{hash}.png?size=64"),
                None => format!("https://cdn.discordapp.com/embed/avatars/{}.png", (id >> 22) % 6),
            };
            let Some(bytes) = recognition::download(&url) else {
                crate::log(&format!("plugins: avatar {id} could not be downloaded"));
                return settle(id, Avatar::Failed(std::time::Instant::now()));
            };
            let Ok(path) = interned_asset(&format!("equicord/avatars/{id}.png")) else {
                return settle(id, Avatar::Failed(std::time::Instant::now()));
            };
            artwork::add(path, bytes);
            settle(id, Avatar::Ready(path));
            match redraw_view() {
                Ok(()) | Err(ViewRefusal::NotOpen) => {}
                Err(refused) => crate::log(&format!(
                    "plugins: avatar {id} is ready but the modal was not redrawn: {}",
                    refused.describe()
                )),
            }
        });
    }
    if let Some(user) = users::get(id) {
        download(id, user["avatar"].as_str().map(str::to_owned));
        return None;
    }
    let request = serde_json::json!({ "method": "GET", "path": format!("/users/{id}/profile") }).to_string();
    rest::send(&request, move |result| {
        // Discord refuses profiles of users you share no server with; those get the default avatar.
        let user = match result {
            Ok(response) if response.status == 200 => serde_json::from_str::<Value>(&response.text).unwrap_or_default(),
            Ok(response) if refuses(response.status) => {
                REFUSED.lock().unwrap_or_else(|err| err.into_inner()).insert(id);
                Value::Null
            }
            failed => {
                let reason = failed.map_or_else(|err| err, |response| format!("status {}", response.status));
                crate::log(&format!("plugins: avatar {id} lookup failed: {reason}"));
                return settle(id, Avatar::Failed(std::time::Instant::now()));
            }
        };
        download(id, user["user"]["avatar"].as_str().map(str::to_owned));
    });
    None
}

#[cfg(not(any(windows, target_os = "macos")))]
fn avatar(_id: u64) -> Option<&'static str> {
    None
}

// The Mana button only catches the click and hover; the bare icon is drawn over it.
// It is wider than the icon, so center it to keep its tooltip over the icon.
fn overlay(g: &Gpui, button: Div, icon: Div) -> Div {
    let button = g.style(g.flex(button), |style| {
        style.put(style.layout.align_items, CENTER);
        style.put(style.layout.justify_content, CENTER);
        style.put(style.layout.position, 1u8);
        style.px::<4>(style.layout.inset, 0.0);
        style.put(style.layout.overflow, [2u8; 2]);
        style.put(style.layout.opacity, 1u32);
        style.put(style.layout.opacity + 4, 0.0f32);
    });
    let area = g.style(g.div(), |style| style.px::<2>(style.layout.size, 20.0));
    g.child(g.child(area, button), icon)
}

fn chip(g: &Gpui, text: &str) -> Div {
    let chip = g.style(g.flex(g.div()), |style| {
        style.px::<4>(style.layout.padding, 4.0);
        style.px::<1>(style.layout.padding + 8, 10.0);
        style.px::<1>(style.layout.padding + 24, 10.0);
        style.px::<4>(style.layout.corner_radii, 12.0);
        style.border();
    });
    g.child(chip, g.text(text, 12.0, 0.0, TEXT))
}

fn favorites() -> BTreeSet<String> {
    settings_model::value(FAVORITES_KEY)
        .and_then(|v| v.as_array().cloned())
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

fn is_favorite(name: &str) -> bool {
    favorites().contains(name)
}

fn toggle_favorite(name: &'static str) {
    let mut favs = favorites();
    if !favs.remove(name) {
        favs.insert(name.to_owned());
    }
    let arr: Vec<Value> = favs.into_iter().map(Value::String).collect();
    settings_model::put(FAVORITES_KEY, Value::Array(arr));
}

fn set(name: &'static str, enabled: bool) {
    let Some(plugin) = plugins::all().into_iter().find(|plugin| plugin.name == name) else {
        return;
    };
    settings_model::set(&plugin.key(), enabled);
    if plugin.restart_needed {
        RESTART.store(true, Ordering::Relaxed);
    }
}

fn disable_all() {
    ARMED_DISABLE.store(false, Ordering::Relaxed);
    for plugin in plugins::all()
        .into_iter()
        .filter(|plugin| !plugin.required && plugin.enabled())
    {
        set(plugin.name, false);
    }
}

fn disable_all_armed() {
    if ARMED_DISABLE.swap(true, Ordering::Relaxed) {
        disable_all();
    }
}

fn reset_filters() {
    SEARCH.lock().unwrap_or_else(|err| err.into_inner()).clear();
    *STATUS.lock().unwrap_or_else(|err| err.into_inner()) = SHOW_ALL;
    TAGS.lock().unwrap_or_else(|err| err.into_inner()).clear();
    super::super::reset_outer_scroll();
}

fn reset_modal_plugin() {
    let Some(name) = *MODAL_PLUGIN.lock().unwrap_or_else(|err| err.into_inner()) else {
        return;
    };
    reset_all(&format!("{name} defaults"));
}

fn open_link(url: &'static str) {
    super::equicord::open(OsStr::new(url));
}

// A rejected entry and its error do not outlive the dialog they were typed in.
pub(crate) fn forget_rejected() {
    mask_component_input();
    for key in std::mem::take(&mut *ERRORS.lock().unwrap_or_else(|err| err.into_inner())).into_keys() {
        forget_text_inputs(&key);
    }
}

fn change(key: &str, value: impl FnOnce(&Setting) -> Option<Value>) {
    let all = plugins::all();
    let Some(setting) = all
        .iter()
        .flat_map(|plugin| plugin.settings)
        .find(|setting| setting.key == key)
    else {
        return;
    };
    if let Some(value) = value(setting).filter(|value| setting.accepts(value)) {
        let current = setting.value();
        let unchanged = match (current.as_f64(), value.as_f64()) {
            (Some(a), Some(b)) => a == b,
            _ => current == value,
        };
        let error = key
            .strip_prefix("plugins.")
            .and_then(|rest| rest.split_once('.'))
            .filter(|_| !unchanged)
            .and_then(|(plugin, short)| bridge::setting_error(plugin, short, &value));
        let rejected = error.is_some();
        let mut errors = ERRORS.lock().unwrap_or_else(|err| err.into_inner());
        let redraw = match error.filter(|error| !error.is_empty()) {
            Some(error) => errors.insert(key.to_owned(), error.clone()) != Some(error),
            None => errors.remove(key).is_some(),
        };
        drop(errors);
        if redraw && let Err(refusal) = redraw_view() {
            crate::log(&format!(
                "plugins: the settings were not redrawn: {}",
                refusal.describe()
            ));
        }
        if rejected || unchanged {
            return;
        }
        settings_model::put(key, value);
        if setting.restart_needed {
            RESTART.store(true, Ordering::Relaxed);
        }
    }
}

// Button arguments are "<key> <choice index>" or "<key> <step>".
pub(crate) fn choose(arg: &'static str) {
    let Some((key, index)) = arg.rsplit_once(' ') else {
        return;
    };
    change(key, |setting| {
        Some(setting.choices.list().get(index.parse::<usize>().ok()?)?.value.value())
    });
}

fn slide(key: &str, fraction: f32, _: *mut c_void) {
    change(key, |setting| {
        let markers: Vec<f64> = setting
            .choices
            .list()
            .iter()
            .filter_map(|choice| match choice.value {
                Literal::Number(value) => Some(value),
                _ => None,
            })
            .collect();
        slider_value(&markers, matches!(setting.choices, Choices::Steps(_)), fraction).map(Value::from)
    });
    let _ = redraw_view();
}

fn step(arg: &'static str) {
    let Some((key, step)) = arg.rsplit_once(' ') else {
        return;
    };
    change(key, |setting| {
        Some(Value::from(setting.value().as_f64()? + step.parse::<f64>().ok()?))
    });
}

fn reset_all(arg: &str) {
    let Some(plugin) = plugins::all()
        .into_iter()
        .find(|plugin| Some(plugin.name) == arg.strip_suffix(" defaults"))
    else {
        return;
    };
    for setting in plugin.settings {
        // Not through change: a reset also covers what is disabled.
        if !matches!(setting.default, Literal::Component(None)) && setting.value() != setting.default.value() {
            settings_model::put(setting.key, setting.default.value());
            if setting.restart_needed {
                RESTART.store(true, Ordering::Relaxed);
            }
        }
    }
    forget_rejected();
    crate::plugin_api::notifications::show_with_kind(format!("Settings for {} have been reset.", plugin.name), 1);
}

fn paste(arg: &'static str) {
    let Some((key, _)) = arg.rsplit_once(' ') else { return };
    let text = Gpui.clipboard_text().or_else(|| {
        crate::plugins::natives::call("readClipboard", &serde_json::json!([]))
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
    });
    if let Some(text) = text {
        change(key, |setting| parse_edit(setting.default, text.trim()));
    }
}

fn parse_edit(default: Literal, text: &str) -> Option<Value> {
    match default {
        Literal::Number(_) => text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .map(Value::from),
        Literal::Custom(_) => serde_json::from_str::<Value>(text.trim()).ok(),
        _ => Some(Value::from(text)),
    }
}

#[cfg(windows)]
pub(crate) fn menu_setting_available(setting: &Setting) -> bool {
    setting.requires.is_none_or(|key| settings_model::get_or(key, false))
}

#[cfg(windows)]
pub(crate) fn toggle_menu_setting(key: &'static str) {
    change(key, |setting| {
        if !menu_setting_available(setting) {
            return None;
        }
        setting.value().as_bool().map(|checked| Value::Bool(!checked))
    });
}

fn edit(key: &'static str, text: &str) {
    change(key, |setting| parse_edit(setting.default, text));
}

fn info(name: &'static str) -> (&'static str, &'static str) {
    let Some(plugin) = plugins::all().into_iter().find(|plugin| plugin.name == name) else {
        return (name, "");
    };
    let authors: Vec<&str> = plugin.authors.iter().map(|dev| dev.name).collect();
    let mut message = format!("{}\n\nAuthors: {}", plugin.description, authors.join(", "));
    if plugin.required {
        message.push_str("\n\nThis plugin is required.");
    } else if plugin.restart_needed {
        message.push_str("\n\nChanges to this plugin need a restart.");
    }
    (name, interned(&message).unwrap_or(plugin.description))
}

fn row(g: &Gpui, gap: f32, justify: u8) -> Div {
    g.style(g.flex(g.div()), |style| {
        style.px::<2>(style.layout.gap, gap);
        style.put(style.layout.align_items, CENTER);
        style.put(style.layout.justify_content, justify);
    })
}

// Two equal columns with a 16px gutter, like Equicord's grid.
pub(super) fn halves(g: &Gpui, left: Div, right: Div) -> Div {
    let cell = |content: Div, edge: usize| {
        let cell = g.style(g.div(), |style| {
            style.width(0.5);
            style.px::<1>(style.layout.padding + edge, 8.0);
        });
        g.child(cell, content)
    };
    g.child(g.child(g.flex(g.div()), cell(left, 8)), cell(right, 24))
}

fn stat(g: &Gpui, label: &str, value: &str) -> Div {
    let section = g.style(g.stack(4.0), |style| style.put(style.layout.align_items, CENTER));
    g.child(
        g.child(section, g.text(label, 14.0, 600.0, TEXT)),
        g.text(value, 20.0, 700.0, TEXT),
    )
}

struct CardMeta {
    info_id: Option<&'static str>,
    #[cfg(any(windows, target_os = "macos"))]
    source_badge: &'static str,
    has_settings: bool,
    enabled_key: String,
    name_lower: String,
    acronym_lower: String,
    desc_lower: String,
}

static CARD_META_CACHE: RwLock<Option<HashMap<usize, &'static CardMeta>>> = RwLock::new(None);
static TAG_CHOICES_CACHE: RwLock<(usize, &'static [Choice])> = RwLock::new((0, &[]));

fn build_card_meta(plugin: &'static Plugin) -> &'static CardMeta {
    let acronym: String = plugin
        .name
        .chars()
        .filter(char::is_ascii_uppercase)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    #[cfg(any(windows, target_os = "macos"))]
    let source_badge = if plugin.userplugin {
        artwork::USERPLUGIN_BADGE
    } else if plugin.modified {
        artwork::MODIFIED_BADGE
    } else if plugin.vencord {
        artwork::VENCORD_BADGE
    } else {
        artwork::EQUICORD_BADGE
    };
    Box::leak(Box::new(CardMeta {
        info_id: interned(&format!("{}-info", plugin.name)).ok(),
        #[cfg(any(windows, target_os = "macos"))]
        source_badge,
        has_settings: plugin.settings.iter().any(|setting| !setting.hidden),
        enabled_key: plugin.key(),
        name_lower: plugin.name.to_lowercase(),
        acronym_lower: acronym,
        desc_lower: plugin.description.to_lowercase(),
    }))
}

fn card_meta_batch(plugins: &[&'static Plugin]) -> Vec<&'static CardMeta> {
    let mut missing = false;
    let mut out = Vec::with_capacity(plugins.len());
    if let Ok(guard) = CARD_META_CACHE.read()
        && let Some(map) = guard.as_ref()
    {
        for &p in plugins {
            if let Some(&meta) = map.get(&(p as *const Plugin as usize)) {
                out.push(meta);
            } else {
                missing = true;
                break;
            }
        }
        if !missing {
            return out;
        }
    }
    out.clear();
    let mut guard = CARD_META_CACHE.write().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    for &p in plugins {
        let key = p as *const Plugin as usize;
        let meta = *map.entry(key).or_insert_with(|| build_card_meta(p));
        out.push(meta);
    }
    out
}

fn cached_tags(plugins: &[&'static Plugin]) -> &'static [Choice<'static>] {
    if let Ok(guard) = TAG_CHOICES_CACHE.read()
        && guard.0 == plugins.len()
        && !guard.1.is_empty()
    {
        return guard.1;
    }
    let tags: BTreeSet<&'static str> = plugins.iter().flat_map(|plugin| plugin.tags).copied().collect();
    let list: &'static [Choice] = Box::leak(
        tags.into_iter()
            .map(|tag| Choice {
                label: tag,
                value: tag,
                icon: None,
            })
            .collect::<Vec<_>>()
            .into_boxed_slice(),
    );
    if let Ok(mut guard) = TAG_CHOICES_CACHE.write() {
        *guard = (plugins.len(), list);
    }
    list
}

fn tile(g: &Gpui, sections: &[(&str, String)]) -> Div {
    let mut content = row(g, 10.0, SPACE_EVENLY);
    for (i, (label, value)) in sections.iter().enumerate() {
        if i > 0 {
            let divider = g.style(g.div(), |style| {
                style.px::<1>(style.layout.size, 1.0);
                style.px::<1>(style.layout.size + 8, 44.0);
                style.background([0.65, 0.05, 0.65, 0.22]);
            });
            content = g.child(content, divider);
        }
        content = g.child(content, stat(g, label, value));
    }
    g.child(g.card(0.0, 14.0, SURFACE, true), content)
}

const CARD_HEIGHT: f32 = 112.0;
const ROW_GAP: f32 = 12.0;
const ROW_STRIDE: f32 = CARD_HEIGHT + ROW_GAP;

// Generous overscan (8 rows = 864px above and below the viewport) prevents any pop-in
// during fast macOS trackpad flicks while keeping mounted cards ~10x lower than 364.
const OVERSCAN_ROWS: usize = 8;
const PLUGINS_HEADER_ESTIMATE: f32 = 440.0;
const VIRTUALIZE_THRESHOLD_ROWS: usize = 24;
const ICON_COLUMNS: usize = 9;
const ICON_ROW_STRIDE: f32 = 84.0;
pub(super) const SWITCH_LEFT_PADDING: f32 = 13.0;

fn card_fast(g: &Gpui, plugin: &'static Plugin, meta: &'static CardMeta, enabled: bool) -> Div {
    // The Mana button only catches the click; the bare icon is drawn over it.
    let icon = g.hover_icon(
        if meta.has_settings {
            "icons/Settings.svg"
        } else {
            "icons/CircleInformation.svg"
        },
        20.0,
        ICON,
        TEXT,
    );
    let button = meta.info_id.and_then(|info_id| {
        let button = g.modal_button(|| g.div(), info_id, plugin.name, modal);
        if button.is_none() && !meta.has_settings {
            g.info_button(|| g.div(), info_id, plugin.name, info)
        } else {
            button
        }
    });
    let icon = match button {
        Some(button) => overlay(g, button, icon),
        None => icon,
    };
    let icon = g.style(icon, |style| {
        style.px::<1>(style.layout.inset + 24, SWITCH_LEFT_PADDING);
    });
    #[cfg(any(windows, target_os = "macos"))]
    let source_icon = g.style(g.image(meta.source_badge, 20.0), |style| {
        style.px::<1>(style.layout.inset + 24, SWITCH_LEFT_PADDING - 6.0);
    });
    #[cfg(not(any(windows, target_os = "macos")))]
    let source_icon = g.div();
    let controls = g.style(row(g, 8.0, START), |style| {
        style.flex_shrink(0.0);
    });
    let controls = g.child(g.child(controls, source_icon), icon);
    let change: fn(&'static str, bool) = if plugin.required { |_, _| {} } else { set };
    let controls = g.child(controls, g.switch_row(plugin.name, "", "", enabled, change));
    card_content(g, plugin, controls, CARD_HEIGHT, true)
}

fn card_content(g: &Gpui, plugin: &Plugin, controls: Div, height: f32, fixed: bool) -> Div {
    let title = g.style(g.text(plugin.name, 16.0, 700.0, TEXT), |style| {
        style.flex_grow(1.0);
        style.flex_shrink(1.0);
        style.px::<1>(style.layout.min_size, 0.0);
        style.put(style.layout.overflow, [2u8; 2]);
        style.put(style.layout.white_space, 1u8);
        style.put(style.layout.text_overflow, 0u64);
        style.put(style.layout.text_overflow + 8, SharedString::new("\u{2026}"));
    });
    let header = g.style(row(g, 6.0, SPACE_BETWEEN), |style| {
        let slot = if fixed {
            style.layout.size
        } else {
            style.layout.min_size
        };
        style.px::<1>(slot + 8, 24.0);
        style.flex_shrink(0.0);
    });
    let header = g.child(g.child(header, title), controls);
    let note = g.style(g.text(plugin.description, 13.0, 0.0, MUTED), |style| {
        style.px::<1>(style.layout.line_height, 16.25);
        style.px::<1>(style.layout.min_size + 8, 40.0);
        style.put(style.layout.overflow, [2u8; 2]);
        style.put(style.layout.line_clamp, [1u64, 2]);
        style.put(style.layout.text_overflow, 0u64);
        style.put(style.layout.text_overflow + 8, SharedString::new("\u{2026}"));
    });
    let card = g.style(g.card(6.0, 12.0, SURFACE, true), |style| {
        if fixed {
            style.px::<1>(style.layout.size + 8, height);
            style.put(style.layout.overflow, [2u8; 2]);
        } else {
            style.px::<1>(style.layout.min_size + 8, height);
        }
        style.flex_shrink(0.0);
    });
    let card = g.child(g.child(card, header), note);
    if !plugin.required {
        return card;
    }
    g.style(card, |style| {
        style.put(style.layout.opacity, 1u32);
        style.put(style.layout.opacity + 4, 0.6f32);
    })
}

pub(crate) fn new_plugin_card(g: &Gpui, name: &str, is_new: bool) -> Div {
    let Some(plugin) = plugins::all().into_iter().find(|plugin| plugin.name == name) else {
        return g.div();
    };
    let mut controls = g.style(row(g, 10.0, START), |style| style.flex_shrink(0.0));
    if is_new {
        let badge = g.style(g.flex(g.div()), |style| {
            style.px::<1>(style.layout.size, 35.0);
            style.px::<1>(style.layout.size + 8, 24.0);
            style.px::<4>(style.layout.corner_radii, 12.0);
            style.put(style.layout.align_items, CENTER);
            style.put(style.layout.justify_content, CENTER);
            style.put(style.layout.white_space, 1u8);
            style.flex_shrink(0.0);
            style.background(crate::components::plugin_modal::RED);
        });
        let label = g.text("NEW", 11.0, 700.0, TEXT);
        controls = g.child(controls, g.child(badge, label));
    }

    #[cfg(any(windows, target_os = "macos"))]
    {
        let badge = card_meta_batch(&[plugin])[0].source_badge;
        controls = g.child(controls, g.image(badge, 20.0));
    }
    let icon = g.hover_icon("icons/Settings.svg", 20.0, ICON, TEXT);
    let settings = g.attach_left_click_owned(
        icon,
        &format!("settings:{}", plugin.name),
        crate::components::plugin_modal::on_modal_click,
    );
    controls = g.child(controls, settings);
    let toggle = g.switch_with(plugin.name, "", "", plugin.enabled(), plugin.required, set_in_modal);
    controls = g.child(controls, toggle);
    card_content(g, plugin, controls, 90.0, false)
}

fn set_in_modal(name: &'static str, checked: bool) {
    set(name, checked);
    let _ = crate::components::gpui::redraw_view();
}

fn spacer(g: &Gpui, height: f32) -> Div {
    g.style(g.div(), |style| {
        style.px::<1>(style.layout.size + 8, height);
        style.flex_shrink(0.0);
    })
}

fn grid_row(g: &Gpui, left: Div, right: Div) -> Div {
    let inner = halves(g, left, right);
    let wrap = g.style(g.div(), |style| {
        style.px::<1>(style.layout.size + 8, ROW_STRIDE);
        style.px::<1>(style.layout.padding + 16, ROW_GAP);
        style.flex_shrink(0.0);
    });
    g.child(wrap, inner)
}

/// 2-column plugin card grid mounted directly in Phoenix's native outer Settings scroll pane
/// (zero nested scroll trap, 1:1 full-page scrolling). When large and Phoenix's outer
/// `ScrollHandle` is live, virtualizes off-screen rows with exact top/bottom spacers.
pub(crate) fn plugin_cards_grid(g: &Gpui, plugins: &[&'static Plugin], header_offset: f32) -> Div {
    let metas = card_meta_batch(plugins);
    let enabled_flags = settings_model::with_read(|store| {
        plugins
            .iter()
            .zip(metas.iter())
            .map(|(p, m)| plugins::resolve_enabled(p.required, p.enabled_by_default, store.get(&m.enabled_key)))
            .collect::<Vec<bool>>()
    });
    let total_rows = plugins.len().div_ceil(2);
    let (start_row, end_row) = if total_rows > VIRTUALIZE_THRESHOLD_ROWS {
        match super::super::outer_scroll() {
            Some((scroll_y, viewport_h)) => {
                let rel_y = (scroll_y - header_offset).max(0.0);
                let first_visible = (rel_y / ROW_STRIDE).floor() as usize;
                let visible_rows = (viewport_h / ROW_STRIDE).ceil() as usize + 2;
                (
                    first_visible.saturating_sub(OVERSCAN_ROWS),
                    (first_visible + visible_rows + OVERSCAN_ROWS).min(total_rows),
                )
            }
            None => (0, total_rows),
        }
    } else {
        (0, total_rows)
    };
    let mut list = g.stack(0.0);
    if start_row > 0 {
        list = g.child(list, spacer(g, start_row as f32 * ROW_STRIDE));
    }
    for row_idx in start_row..end_row {
        let li = row_idx * 2;
        let left = card_fast(g, plugins[li], metas[li], enabled_flags[li]);
        let right = if li + 1 < plugins.len() {
            card_fast(g, plugins[li + 1], metas[li + 1], enabled_flags[li + 1])
        } else {
            g.div()
        };
        list = g.child(list, grid_row(g, left, right));
    }
    if end_row < total_rows {
        list = g.child(list, spacer(g, (total_rows - end_row) as f32 * ROW_STRIDE));
    }
    list
}

pub(crate) fn plugin_cards_column(g: &Gpui, plugins: &[&'static Plugin]) -> Div {
    let metas = card_meta_batch(plugins);
    plugins
        .iter()
        .zip(metas)
        .fold(g.stack(ROW_GAP), |list, (plugin, meta)| {
            let enabled = settings_model::with_read(|store| {
                plugins::resolve_enabled(plugin.required, plugin.enabled_by_default, store.get(&meta.enabled_key))
            });
            g.child(list, card_fast(g, plugin, meta, enabled))
        })
}

#[cfg(test)]
fn shown(plugin: &Plugin, enabled: bool, search: &str, status: &str, tags: &[&str]) -> bool {
    let state = match status {
        SHOW_ENABLED => enabled,
        SHOW_DISABLED => !enabled,
        SHOW_FAVORITES => is_favorite(plugin.name),
        SHOW_USERPLUGINS => plugin.userplugin,
        _ => true,
    };
    if !state || tags.iter().any(|tag| !plugin.tags.contains(tag)) {
        return false;
    }
    if search.is_empty() {
        return true;
    }
    let search = search.to_lowercase();
    let acronym: String = plugin.name.chars().filter(char::is_ascii_uppercase).collect();
    plugin
        .name
        .to_lowercase()
        .contains(&search.split_whitespace().collect::<String>())
        || acronym.to_lowercase().contains(&search)
        || plugin.description.to_lowercase().contains(&search)
}

#[allow(clippy::too_many_arguments)]
fn shown_fast(
    plugin: &Plugin,
    meta: &CardMeta,
    enabled: bool,
    search_lower: &str,
    search_nospace: &str,
    status: &str,
    tags: &[&str],
    favs: &HashSet<String>,
) -> bool {
    let state = match status {
        SHOW_ENABLED => enabled,
        SHOW_DISABLED => !enabled,
        SHOW_FAVORITES => favs.contains(plugin.name),
        SHOW_USERPLUGINS => plugin.userplugin,
        _ => true,
    };
    if !state || (!tags.is_empty() && tags.iter().any(|tag| !plugin.tags.contains(tag))) {
        return false;
    }
    search_lower.is_empty()
        || meta.name_lower.contains(search_nospace)
        || meta.acronym_lower.contains(search_lower)
        || meta.desc_lower.contains(search_lower)
}

struct RenderSnapshot {
    plugins: Vec<&'static Plugin>,
    metas: Vec<&'static CardMeta>,
    enabled: Vec<bool>,
    favs: HashSet<String>,
}

#[allow(clippy::too_many_arguments)]
fn grid(
    g: &Gpui,
    mut page: Div,
    title: &'static str,
    required: bool,
    snap: &RenderSnapshot,
    search_lower: &str,
    search_nospace: &str,
    status: &str,
    tags: &[&str],
    filtered: bool,
) -> Div {
    let mut visible: Vec<usize> = (0..snap.plugins.len())
        .filter(|&i| {
            snap.plugins[i].required == required
                && shown_fast(
                    snap.plugins[i],
                    snap.metas[i],
                    snap.enabled[i],
                    search_lower,
                    search_nospace,
                    status,
                    tags,
                    &snap.favs,
                )
        })
        .collect();
    if !snap.favs.is_empty() {
        visible.sort_by_key(|&i| !snap.favs.contains(snap.plugins[i].name));
    }
    let heading = if filtered {
        format!("{title} ({})", visible.len())
    } else {
        title.to_owned()
    };
    page = g.child(page, g.text(&heading, 16.0, 600.0, TEXT));
    if visible.is_empty() {
        return g.child(page, g.text("No plugins meet the search criteria.", 14.0, 0.0, MUTED));
    }
    let total_rows = visible.len().div_ceil(2);
    let (start_row, end_row) = if !required && total_rows > VIRTUALIZE_THRESHOLD_ROWS {
        match super::super::outer_scroll() {
            Some((scroll_y, viewport_h)) => {
                let rel_y = (scroll_y - PLUGINS_HEADER_ESTIMATE).max(0.0);
                let first_visible = (rel_y / ROW_STRIDE).floor() as usize;
                let visible_rows = (viewport_h / ROW_STRIDE).ceil() as usize + 2;
                (
                    first_visible.saturating_sub(OVERSCAN_ROWS),
                    (first_visible + visible_rows + OVERSCAN_ROWS).min(total_rows),
                )
            }
            None => (0, total_rows),
        }
    } else {
        (0, total_rows)
    };
    let mut list = g.stack(0.0);
    if start_row > 0 {
        list = g.child(list, spacer(g, start_row as f32 * ROW_STRIDE));
    }
    for row_idx in start_row..end_row {
        let li = visible[row_idx * 2];
        let left = card_fast(g, snap.plugins[li], snap.metas[li], snap.enabled[li]);
        let right = visible.get(row_idx * 2 + 1).map_or_else(
            || g.div(),
            |&i| card_fast(g, snap.plugins[i], snap.metas[i], snap.enabled[i]),
        );
        list = g.child(list, grid_row(g, left, right));
    }
    if end_row < total_rows {
        list = g.child(list, spacer(g, (total_rows - end_row) as f32 * ROW_STRIDE));
    }
    g.child(page, list)
}

fn management(g: &Gpui, enabled: usize) -> Div {
    let card = g.card(4.0, 16.0, SURFACE, true);
    if RESTART.load(Ordering::Relaxed) {
        let card = g.child(card, g.text("Restart required!", 16.0, 600.0, TEXT));
        let card = g.child(
            card,
            g.text("Restart now to apply new plugins and their settings", 14.0, 0.0, MUTED),
        );
        return g.child(
            card,
            g.button(row(g, 0.0, START), "Restart", PRIMARY, relaunch::request),
        );
    }
    let card = g.child(card, g.text("Plugin Management", 16.0, 600.0, TEXT));
    let card = g.child(
        card,
        g.text(
            "Press the cog wheel or info icon to get more info on a plugin",
            14.0,
            0.0,
            MUTED,
        ),
    );
    let card = g.child(
        card,
        g.text(
            "Plugins with a cog wheel have settings you can modify!",
            14.0,
            0.0,
            MUTED,
        ),
    );
    if enabled == 0 {
        return card;
    }
    let disable = g
        .confirm_button(
            || row(g, 0.0, FLEX_END),
            "Disable All Plugins",
            DANGER,
            SMALL,
            None,
            false,
            &DISABLE_ALL_ASK,
        )
        .unwrap_or_else(|| {
            let label = match ARMED_DISABLE.load(Ordering::Relaxed) {
                true => "Confirm Disable All",
                false => "Disable All Plugins",
            };
            g.button_with(
                row(g, 0.0, FLEX_END),
                label,
                DANGER,
                SMALL,
                false,
                None,
                false,
                disable_all_armed,
            )
        });
    g.child(card, disable)
}

fn maybe_mark_component_restart(plugin: &str, key: &str) {
    let full = format!("plugins.{plugin}.{key}");
    if plugins::all()
        .iter()
        .flat_map(|p| p.settings)
        .any(|s| s.key == full && s.restart_needed)
    {
        RESTART.store(true, Ordering::Relaxed);
    }
}

fn component_button(token: &'static str) {
    mask_component_input();
    let mut parts = token.split('\x1f');
    if let (Some(plugin), Some(key), Some(action)) = (parts.next(), parts.next(), parts.next()) {
        bridge::ui_action(plugin, key, action, None);
        maybe_mark_component_restart(plugin, key);
    }
}

pub(crate) fn mask_component_input() {
    *COLOR_PICKER.lock().unwrap_or_else(|err| err.into_inner()) = None;
    if let Some(token) = REVEALED_INPUT.lock().unwrap_or_else(|err| err.into_inner()).take() {
        forget_text_inputs(token);
    }
}

fn toggle_component_input(token: &'static str) {
    {
        let mut revealed = REVEALED_INPUT.lock().unwrap_or_else(|err| err.into_inner());
        *revealed = (*revealed != Some(token)).then_some(token);
    }
    let _ = redraw_view();
}

fn component_input(token: &'static str, text: &str) {
    let mut parts = token.split('\x1f');
    if let (Some(plugin), Some(key), Some(action)) = (parts.next(), parts.next(), parts.next()) {
        bridge::ui_action(plugin, key, action, Some(text.to_owned()));
        maybe_mark_component_restart(plugin, key);
    }
}

fn toggle_color_picker(token: Option<&'static str>, app: *mut c_void) {
    {
        let mut open = COLOR_PICKER.lock().unwrap_or_else(|err| err.into_inner());
        *open = token.filter(|id| Some(*id) != *open);
    }
    if redraw_view().is_err() {
        Gpui::notify_current_view(app);
    }
}

fn color_slider_arg(token: &str, hex: &str, offset: usize) -> String {
    let mut arg = hex.to_ascii_lowercase();
    arg.replace_range(offset..offset + 2, "xx");
    format!("#{arg}\x1f{token}")
}

fn picked_color(arg: &str, fraction: f32) -> Option<(&str, String)> {
    let (hex, token) = arg.split_once('\x1f')?;
    let channel = (fraction.clamp(0.0, 1.0) * 255.0).round() as u8;
    Some((token, hex.replace("xx", &format!("{channel:02x}"))))
}

fn component_slide(arg: &str, fraction: f32, _: *mut c_void) {
    let mut parts = arg.splitn(6, '\x1f');
    let (Some(plugin), Some(key), Some(action), Some(stick), Some(markers)) =
        (parts.next(), parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return;
    };
    let markers: Vec<f64> = markers.split(',').filter_map(|marker| marker.parse().ok()).collect();
    let Some(value) = slider_value(&markers, stick == "true", fraction) else {
        return;
    };
    bridge::ui_action(plugin, key, action, Some(value.to_string()));
    maybe_mark_component_restart(plugin, key);
    let _ = redraw_view();
}

fn component_select(place: &'static str) {
    if let Some(pick) = picked(place) {
        bridge::ui_action(&pick.plugin, &pick.key, &pick.action, Some(pick.value));
        maybe_mark_component_restart(&pick.plugin, &pick.key);
    }
}

fn component_switch(token: &'static str, checked: bool) {
    let mut parts = token.split('\x1f');
    if let (Some(plugin), Some(key), Some(action)) = (parts.next(), parts.next(), parts.next()) {
        bridge::ui_action(
            plugin,
            key,
            action,
            Some(if checked { "true" } else { "false" }.to_owned()),
        );
        maybe_mark_component_restart(plugin, key);
    }
}

fn dispatch_ext_action(slot: &str, owner: &str, id: &str, action: &str, value: Option<&str>) {
    if slot == "message_accessory"
        && let Ok((id, channel, message, target)) = serde_json::from_str::<(String, u64, u64, String)>(id)
    {
        let mut payload = serde_json::json!({
            "slot": slot, "owner": owner, "id": id, "action": action,
            "channelId": channel.to_string(), "messageId": message.to_string(), "target": target,
        });
        if let Some(value) = value {
            payload["value"] = Value::String(value.to_owned());
        }
        bridge::dispatch_event("equicord:extension-action", payload.clone());
        bridge::dispatch_event("equicord:extension-click", payload);
        return;
    }
    let ctx = crate::plugin_api::extensions::live_context();
    let mut payload = serde_json::json!({
        "slot": slot,
        "owner": owner,
        "id": id,
        "action": action,
    });
    if let Some(val) = value {
        payload["value"] = Value::String(val.to_owned());
    }
    if ctx.user_id != 0 {
        payload["userId"] = Value::String(ctx.user_id.to_string());
    }
    if ctx.message_id != 0 {
        payload["messageId"] = Value::String(ctx.message_id.to_string());
    }
    if ctx.channel_id != 0 {
        payload["channelId"] = Value::String(ctx.channel_id.to_string());
    }
    if ctx.guild_id != 0 {
        payload["guildId"] = Value::String(ctx.guild_id.to_string());
    }
    bridge::dispatch_event("equicord:extension-click", payload);
}

/// The most buttons and switches one extension node shows, and one message row shows across its nodes.
pub(crate) const MOST_NODE_CONTROLS: usize = 64;

/// Hands out the element id of each next button or switch of an extension node, or `None` once its places run out.
type NextPlace<'a> = &'a dyn Fn() -> Option<&'static str>;

/// The id and the `slot\x1fowner\x1fid\x1faction` text of the next control. The control owns its text, so a
/// control left at a reused place still sends its own action, and the id never carries the action.
fn control(next: NextPlace, slot: &str, owner: &str, id: &str, action: &str) -> Option<(&'static str, String)> {
    static FULL_LOGGED: AtomicBool = AtomicBool::new(false);
    let Some(place) = next() else {
        if !FULL_LOGGED.swap(true, Ordering::Relaxed) {
            crate::log(&format!(
                "plugins: the {owner} node {id} in {slot} has more controls than its {MOST_NODE_CONTROLS} places, \
                 the rest are left out"
            ));
        }
        return None;
    };
    Some((place, format!("{slot}\x1f{owner}\x1f{id}\x1f{action}")))
}

/// Places for the controls of one entry's node, named by the entry and the control's index, so they come from a set
/// as small as the installed entries however the node builds its actions.
fn entry_places<'a>(slot: &'a str, owner: &'a str, id: &'a str) -> impl Fn() -> Option<&'static str> + 'a {
    let controls = Cell::new(0);
    move || {
        let control = controls.replace(controls.get() + 1);
        (control < MOST_NODE_CONTROLS)
            .then(|| interned(&format!("{slot}\x1f{owner}\x1f{id}\x1f{control}")).ok())
            .flatten()
    }
}

/// What a node switch hands its handler: its own copy of the text it sends.
fn node_switch(place: &'static str, token: &str) -> (&'static str, SwitchAction) {
    (place, SwitchAction::owned(token, ext_node_switch))
}

fn ext_node_button(token: &str) {
    let mut parts = token.splitn(4, '\x1f');
    if let (Some(slot), Some(owner), Some(id), Some(action)) = (parts.next(), parts.next(), parts.next(), parts.next())
    {
        dispatch_ext_action(slot, owner, id, action, None);
    }
}

fn ext_node_switch(token: &str, checked: bool) {
    let mut parts = token.splitn(4, '\x1f');
    if let (Some(slot), Some(owner), Some(id), Some(action)) = (parts.next(), parts.next(), parts.next(), parts.next())
    {
        dispatch_ext_action(slot, owner, id, action, Some(if checked { "true" } else { "false" }));
    }
}

const MAX_UI_NODE_DEPTH: usize = 32;
const MOST_SELECTS: usize = 256;
const MOST_SELECT_OPTIONS: usize = 64;
static OPTION_PLACES: Places<{ MOST_SELECTS * MOST_SELECT_OPTIONS }> = Places::new();
static SELECTS: Mutex<Selects> = Mutex::new(Selects {
    slots: BTreeMap::new(),
    picks: BTreeMap::new(),
    full_logged: false,
});

/// What picking one option of an extension select sends.
#[derive(Clone, Debug, PartialEq)]
struct SelectPick {
    plugin: String,
    key: String,
    action: String,
    value: String,
}

/// A slot for each select ever shown, so its options get places of their own, and what each option place picks.
struct Selects {
    slots: BTreeMap<&'static str, usize>,
    picks: BTreeMap<&'static str, SelectPick>,
    full_logged: bool,
}

impl Selects {
    fn slot(&mut self, select: &'static str) -> Option<usize> {
        if let Some(&slot) = self.slots.get(select) {
            return Some(slot);
        }
        if self.slots.len() >= MOST_SELECTS {
            if !std::mem::replace(&mut self.full_logged, true) {
                crate::log(&format!(
                    "plugins: all {MOST_SELECTS} select slots are taken, {select:?} shows no options"
                ));
            }
            return None;
        }
        let slot = self.slots.len();
        self.slots.insert(select, slot);
        Some(slot)
    }
}

/// The choices of the select `select`, each at a place of its own, and the place of the one picked now.
fn select_choices<'a>(
    select: &'static str,
    pick: &SelectPick,
    options: &'a [Value],
    scalar: impl Fn(&Value) -> Option<String>,
) -> (Vec<Choice<'a>>, &'static str) {
    let mut selects = SELECTS.lock().unwrap_or_else(|err| err.into_inner());
    let Some(slot) = selects.slot(select) else {
        return (Vec::new(), "");
    };
    let mut current = "";
    let choices = options
        .iter()
        .take(MOST_SELECT_OPTIONS)
        .enumerate()
        .filter_map(|(index, option)| {
            let label = option["label"].as_str()?;
            let value = scalar(&option["value"])?;
            let place = OPTION_PLACES.get(slot * MOST_SELECT_OPTIONS + index, || {
                format!("select\x1f{slot}\x1f{index}")
            })?;
            if value == pick.value {
                current = place;
            }
            selects.picks.insert(place, SelectPick { value, ..pick.clone() });
            Some(Choice {
                label,
                value: place,
                icon: None,
            })
        })
        .collect();
    (choices, current)
}

fn picked(place: &str) -> Option<SelectPick> {
    SELECTS
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .picks
        .get(place)
        .cloned()
}

/// Render a declarative `Equicord.UiNode` tree inline inside any live GPUI extension slot
/// (`profile_sections`, `member_list`, `message_row`, `user_area`, `header_bar`, `server_list`, `chat_bar`).
#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
pub(crate) fn render_extension_node(g: &Gpui, slot: &'static str, owner: &str, id: &str, node: &Value) -> Div {
    render_extension_node_at(g, &entry_places(slot, owner, id), slot, owner, id, node, 0)
}

/// Render an extension node shown once per message: its controls take their ids from `next`, which hands out the
/// places of the message row.
#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
pub(crate) fn render_placed_extension_node(
    g: &Gpui,
    slot: &'static str,
    owner: &str,
    id: &str,
    node: &Value,
    next: NextPlace,
) -> Div {
    render_extension_node_at(g, next, slot, owner, id, node, 0)
}

pub(crate) fn render_message_accessory_node(
    g: &Gpui,
    entry: &crate::plugin_api::extensions::ExtensionEntry,
    channel: u64,
    message: u64,
    next: NextPlace,
) -> Div {
    let control_id = serde_json::json!([entry.id, channel, message, entry.target]).to_string();
    render_placed_extension_node(
        g,
        "message_accessory",
        &entry.owner,
        &control_id,
        &entry.meta["node"],
        next,
    )
}

#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
fn render_extension_node_at(
    g: &Gpui,
    next: NextPlace,
    slot: &'static str,
    owner: &str,
    id: &str,
    node: &Value,
    depth: usize,
) -> Div {
    if depth >= MAX_UI_NODE_DEPTH {
        return g.div();
    }
    let kind = node["type"].as_str().unwrap_or_default();
    match kind {
        "profile_collection" if slot == "profile_collection" => {
            let action = node["action"].as_str().unwrap_or_default();
            let Some((_, token)) = control(next, slot, owner, id, action) else {
                return g.div();
            };
            let label = node["label"].as_str().unwrap_or_default();
            let mut collection = g.style(row(g, 4.0, SPACE_BETWEEN), |style| {
                style.width(1.0);
                style.px::<4>(style.layout.padding, 8.0);
                style.px::<4>(style.layout.corner_radii, 8.0);
                style.background([0.0, 0.0, 1.0, 0.14]);
            });
            collection = g.hover_background(collection, [0.0, 0.0, 1.0, 0.22]);
            let title = g.style(g.text(label, 12.0, 500.0, TEXT), |style| {
                style.put(style.layout.text_color, 0u32)
            });
            collection = g.child(collection, title);
            let mut tiles = g.style(row(g, 4.0, FLEX_END), |style| {
                style.flex_shrink(0.0);
                style.px::<1>(style.layout.size + 8, 24.0);
            });
            let previews = node["previews"].as_array().map_or(&[][..], Vec::as_slice);
            let shown = previews.len().min(3);
            let remaining = node["count"].as_u64().unwrap_or_default().saturating_sub(shown as u64);
            let more = serde_json::json!({ "text": format!("+{remaining}") });
            for preview in previews.iter().take(shown).chain((remaining > 0).then_some(&more)) {
                let background = crate::components::plugin_modal::parse_color(
                    preview["background"].as_str(),
                    [0.0, 0.0, 0.08, 0.72],
                );
                let mut tile = g.style(row(g, 0.0, CENTER), |style| {
                    style.px::<2>(style.layout.size, 24.0);
                    style.px::<4>(style.layout.corner_radii, 4.0);
                    style.background(background);
                });
                let text = preview["text"].as_str().unwrap_or_default();
                let image = preview["src"]
                    .as_str()
                    .filter(|url| url.starts_with("https://"))
                    .and_then(crate::plugin_api::notifications::loaded_image);
                let content = if let Some((asset, _)) = image {
                    g.rounded_image_with_radius(asset, 24.0, 4.0)
                } else if let Some(user) = preview["userId"].as_str().and_then(|id| id.parse().ok())
                    && crate::plugin_api::extensions::is_snowflake(user)
                    && let Some(avatar) = g.native_avatar(user, text, 1)
                {
                    avatar
                } else if let Some(icon) = g.valid_icon(preview) {
                    g.hover_icon(icon, 16.0, TEXT, TEXT)
                } else {
                    let color = if background[2] > 0.6 {
                        [0.0, 0.0, 0.1, 1.0]
                    } else {
                        TEXT
                    };
                    g.text(text, if text.len() > 3 { 10.0 } else { 12.0 }, 700.0, color)
                };
                tile = g.child(tile, content);
                tiles = g.child(tiles, tile);
            }
            collection = g.child(collection, tiles);
            g.attach_left_click_owned(collection, &token, |token, _| ext_node_button(token))
        }
        "stack" => {
            let gap = node["gap"].as_f64().unwrap_or(6.0) as f32;
            let mut stack = g.stack(gap);
            for child in node["children"].as_array().into_iter().flatten() {
                stack = g.child(
                    stack,
                    render_extension_node_at(g, next, slot, owner, id, child, depth + 1),
                );
            }
            stack
        }
        "row" => {
            let gap = node["gap"].as_f64().unwrap_or(6.0) as f32;
            let justify = match node["justify"].as_str() {
                Some("between") => SPACE_BETWEEN,
                Some("end") => FLEX_END,
                _ => START,
            };
            let wrap = node["wrap"].as_bool().unwrap_or(false);
            let mut container = row(g, gap, justify);
            if wrap {
                container = g.style(container, |style| style.put(style.layout.flex_wrap, 1u8));
            }
            for child in node["children"].as_array().into_iter().flatten() {
                container = g.child(
                    container,
                    render_extension_node_at(g, next, slot, owner, id, child, depth + 1),
                );
            }
            container
        }
        "card" => {
            let gap = node["gap"].as_f64().unwrap_or(6.0) as f32;
            let padding = node["padding"].as_f64().unwrap_or(8.0) as f32;
            let bordered = node["bordered"].as_bool().unwrap_or(true);
            let mut container = g.card(gap, padding, SURFACE, bordered);
            for child in node["children"].as_array().into_iter().flatten() {
                container = g.child(
                    container,
                    render_extension_node_at(g, next, slot, owner, id, child, depth + 1),
                );
            }
            container
        }
        "divider" => g.divider(),
        "icon" => {
            if let Some(icon_path) = g.valid_icon(node) {
                let size = node["size"].as_f64().unwrap_or(16.0) as f32;
                let (color, hover, _) = Gpui::slot_icon_colors(node);
                let icon = g.hover_icon(icon_path, size, color, hover);
                if let Some(tooltip) = node["tooltip"].as_str().filter(|text| !text.is_empty())
                    && let Some(place) = next()
                {
                    g.child(icon, g.cover_button_owned(place, "", tooltip, 0, |_| {}))
                } else {
                    icon
                }
            } else {
                g.div()
            }
        }
        "image" if slot == "message_decoration" => {
            let Some((asset, _)) = node["src"]
                .as_str()
                .filter(|url| url.starts_with("https://"))
                .and_then(crate::plugin_api::notifications::loaded_image)
            else {
                return g.div();
            };
            let size = node["size"].as_f64().unwrap_or(16.0).clamp(8.0, 24.0) as f32;
            let radius = node["radius"].as_f64().unwrap_or(0.0) as f32;
            g.rounded_image_with_radius(asset, size, radius)
        }
        "heading" => {
            let title = node["title"].as_str().unwrap_or_default();
            let mut box_div = g.child(g.stack(2.0), g.text(title, 13.0, 700.0, TEXT));
            if let Some(desc) = node["description"].as_str().filter(|s| !s.is_empty()) {
                box_div = g.child(box_div, g.text(desc, 12.0, 0.0, MUTED));
            }
            box_div
        }
        "text" => {
            let text = node["text"].as_str().unwrap_or_default();
            let size = node["size"].as_f64().unwrap_or(12.0) as f32;
            let weight = node["weight"].as_f64().unwrap_or(0.0) as f32;
            let color = match node["color"].as_str() {
                Some("muted") => MUTED,
                Some("danger") => RED,
                Some("link") => LINK,
                _ => TEXT,
            };
            g.text(text, size, weight, color)
        }
        "notice" => {
            let text = node["text"].as_str().unwrap_or_default();
            let (icon, color) = match node["color"].as_str() {
                Some("danger") => ("icons/Warning.svg", RED),
                Some("warn") => ("icons/Warning.svg", YELLOW),
                _ => ("icons/CircleInformation.svg", LINK),
            };
            let icon = g.valid_icon(node).unwrap_or(icon);
            let content = g.rich_text(&[(text, None)], 12.0, color, |_| {});
            g.notice(icon, color, content)
        }
        "switch" => {
            let action = node["action"].as_str().unwrap_or("toggle");
            let Some((place, token)) = control(next, slot, owner, id, action) else {
                return g.div();
            };
            let label = node["label"].as_str().unwrap_or_default();
            let desc = node["description"].as_str().unwrap_or_default();
            let value = node["value"].as_bool().unwrap_or(false);
            let disabled = node["disabled"].as_bool().unwrap_or(false);
            let (place, change) = node_switch(place, &token);
            g.switch_with_action(place, label, desc, value, disabled, change)
        }
        "button" => {
            let action = node["action"].as_str().unwrap_or("click");
            let Some((place, token)) = control(next, slot, owner, id, action) else {
                return g.div();
            };
            let label = node["label"].as_str().unwrap_or_default().trim();
            let icon = g.valid_icon(node);
            let disabled = node["disabled"].as_bool().unwrap_or(false);
            if let Some((image, size)) = g.button_image(node, 26.0) {
                let tooltip = node["tooltip"].as_str().unwrap_or(label);
                let (_, _, bg) = Gpui::slot_icon_colors(node);
                return g.slot_glyph_button_owned(place, &token, tooltip, image, size, 4.0, bg, ext_node_button);
            }
            if let (Some(icon_path), true, false) = (icon, label.is_empty(), disabled) {
                let tooltip = node["tooltip"].as_str().filter(|s| !s.is_empty()).unwrap_or(action);
                let (color, hover, bg) = Gpui::slot_icon_colors(node);
                let glyph = g.hover_icon(icon_path, 16.0, color, hover);
                return g.slot_glyph_button_owned(place, &token, tooltip, glyph, 26.0, 4.0, bg, ext_node_button);
            }
            let variant = match node["variant"].as_str() {
                Some("primary") => PRIMARY,
                Some("danger") => DANGER,
                Some("danger_secondary") => DANGER_SECONDARY,
                Some("positive") => POSITIVE,
                _ => SECONDARY,
            };
            if disabled {
                g.button_for_with(g.div(), place, label, variant, SMALL, true, ext_node_button)
            } else {
                g.button_for_icon_owned(g.div(), place, &token, label, variant, SMALL, icon, ext_node_button)
            }
        }
        _ => g.div(),
    }
}

fn node_token(plugin: &str, key: &str, action: &str, node: &Value) -> Result<&'static str, PoolFull> {
    match node["id"].as_str().filter(|s| !s.is_empty()) {
        Some(nid) => interned(&format!("{plugin}\x1f{key}\x1f{action}\x1f{nid}")),
        None => interned(&format!("{plugin}\x1f{key}\x1f{action}")),
    }
}

pub(in crate::components::settings) fn render_ui_node(
    g: &Gpui,
    plugin: &'static str,
    key: &'static str,
    node: &Value,
    depth: usize,
    scroll: Option<(f32, f32)>,
) -> Div {
    if depth >= MAX_UI_NODE_DEPTH {
        return g.div();
    }
    let kind = node["type"].as_str().unwrap_or_default();
    match kind {
        "stack" => {
            let gap = node["gap"].as_f64().unwrap_or(8.0) as f32;
            let mut stack = g.stack(gap);
            for child in node["children"].as_array().into_iter().flatten() {
                stack = g.child(stack, render_ui_node(g, plugin, key, child, depth + 1, scroll));
            }
            stack
        }
        "row" => {
            let gap = node["gap"].as_f64().unwrap_or(8.0) as f32;
            let justify = match node["justify"].as_str() {
                Some("between") => SPACE_BETWEEN,
                Some("end") => FLEX_END,
                _ => START,
            };
            let wrap = node["wrap"].as_bool().unwrap_or(false);
            let mut container = row(g, gap, justify);
            if wrap {
                container = g.style(container, |style| style.put(style.layout.flex_wrap, 1u8));
            }
            for child in node["children"].as_array().into_iter().flatten() {
                container = g.child(container, render_ui_node(g, plugin, key, child, depth + 1, scroll));
            }
            container
        }
        "card" => {
            let gap = node["gap"].as_f64().unwrap_or(8.0) as f32;
            let padding = node["padding"].as_f64().unwrap_or(12.0) as f32;
            let bordered = node["bordered"].as_bool().unwrap_or(true);
            let mut container = g.card(gap, padding, SURFACE, bordered);
            for child in node["children"].as_array().into_iter().flatten() {
                container = g.child(container, render_ui_node(g, plugin, key, child, depth + 1, scroll));
            }
            container
        }
        "divider" => g.divider(),
        "icon" => {
            if let Some(icon_path) = g.valid_icon(node) {
                let size = node["size"].as_f64().unwrap_or(16.0) as f32;
                let (color, hover, _) = Gpui::slot_icon_colors(node);
                g.hover_icon(icon_path, size, color, hover)
            } else {
                g.div()
            }
        }
        "heading" => {
            let title = node["title"].as_str().unwrap_or_default();
            let mut box_div = g.child(g.stack(4.0), g.text(title, 16.0, 500.0, TEXT));
            if let Some(desc) = node["description"].as_str().filter(|s| !s.is_empty()) {
                box_div = g.child(box_div, g.text(desc, 14.0, 0.0, MUTED));
            }
            box_div
        }
        "text" => {
            let text = node["text"].as_str().unwrap_or_default();
            let size = node["size"].as_f64().unwrap_or(13.0) as f32;
            let weight = node["weight"].as_f64().unwrap_or(0.0) as f32;
            let color = match node["color"].as_str() {
                Some("muted") => MUTED,
                Some("danger") => RED,
                Some("link") => LINK,
                _ => TEXT,
            };
            let label = g.text(text, size, weight, color);
            if let Some(width) = node["width"].as_f64().filter(|&w| w > 0.0) {
                let box_div = g.style(g.div(), |style| {
                    style.px::<1>(style.layout.size, width as f32);
                    style.put(style.layout.flex_shrink, 1u64);
                });
                g.child(box_div, label)
            } else {
                label
            }
        }
        "notice" => {
            let text = node["text"].as_str().unwrap_or_default();
            let (icon, color) = match node["color"].as_str() {
                Some("danger") => ("icons/Warning.svg", RED),
                Some("warn") => ("icons/Warning.svg", YELLOW),
                _ => ("icons/CircleInformation.svg", LINK),
            };
            let icon = g.valid_icon(node).unwrap_or(icon);
            let content = g.rich_text(&[(text, None)], 13.0, color, |_| {});
            g.notice(icon, color, content)
        }
        "input" => {
            let action = node["action"].as_str().unwrap_or_default();
            let value = node["value"].as_str().unwrap_or_default();
            let disabled = node["disabled"].as_bool().unwrap_or(false);
            let sensitive = node["sensitive"].as_bool().unwrap_or(false);
            let masked = if value.is_empty() { "Not set" } else { "********" };
            let placeholder =
                interned_placeholder(node["placeholder"].as_str().unwrap_or_default()).unwrap_or_default();
            let token = node_token(plugin, key, action, node);
            let (false, Ok(token)) = (disabled, token) else {
                return g.text(if sensitive { masked } else { value }, 13.0, 0.0, MUTED);
            };
            let holder = || {
                g.style(g.div(), |style| {
                    style.flex_grow(1.0);
                })
            };
            if !sensitive {
                return (node["multiline"] == true)
                    .then(|| g.text_area(holder, token, value, placeholder, component_input))
                    .flatten()
                    .or_else(|| g.text_input(holder, token, value, placeholder, component_input))
                    .unwrap_or_else(|| g.text(value, 13.0, 0.0, MUTED));
            }
            let revealed = *REVEALED_INPUT.lock().unwrap_or_else(|err| err.into_inner()) == Some(token);
            let field = g
                .password_input(holder, token, value, placeholder, component_input, !revealed)
                .or_else(|| {
                    revealed
                        .then(|| g.text_input(holder, token, value, placeholder, component_input))
                        .flatten()
                })
                .unwrap_or_else(|| g.child(holder(), g.text(masked, 13.0, 0.0, MUTED)));
            let (label, icon) = if revealed {
                ("Hide", "icons/EyeSlash.svg")
            } else {
                ("Reveal", "icons/Eye.svg")
            };
            let eye = g.style(g.flex(g.div()), |style| {
                style.put(style.layout.position, 1u8);
                style.px::<1>(style.layout.inset, 0.0);
                style.px::<1>(style.layout.inset + 8, 4.0);
                style.px::<1>(style.layout.inset + 16, 0.0);
                style.put(style.layout.align_items, CENTER);
            });
            let eye = g.child(
                eye,
                g.slot_icon_button(
                    token,
                    label,
                    icon,
                    24.0,
                    16.0,
                    4.0,
                    MUTED,
                    TEXT,
                    None,
                    toggle_component_input,
                ),
            );
            g.child(g.child(g.div(), field), eye)
        }
        "slider" => {
            let action = node["action"].as_str().unwrap_or_default();
            let value = node["value"].as_f64().unwrap_or_default();
            let disabled = node["disabled"].as_bool().unwrap_or(false);
            let markers: Vec<f64> = node["markers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_f64)
                .collect();
            let marks: Vec<(f32, String)> = markers
                .iter()
                .map(|&marker| (marker as f32, marker.to_string()))
                .collect();
            let joined: Vec<String> = markers.iter().map(f64::to_string).collect();
            let arg = format!(
                "{plugin}\x1f{key}\x1f{action}\x1f{}\x1f{}\x1f{}",
                node["stickToMarkers"] != false,
                joined.join(","),
                node["id"].as_str().unwrap_or_default()
            );
            g.slider(
                value as f32,
                &marks,
                disabled,
                &value.to_string(),
                &arg,
                component_slide,
            )
        }
        "color" => {
            let value = node["value"].as_str().unwrap_or_default();
            let swatch = g.style(g.div(), |style| {
                style.px::<2>(style.layout.size, 32.0);
                style.px::<4>(style.layout.corner_radii, 4.0);
                style.flex_shrink(0.0);
                style.border();
                style.background(crate::components::plugin_modal::parse_color(Some(value), [0.0; 4]));
            });
            let mut input = node.clone();
            input["type"] = "input".into();
            let field = g.child(
                row(g, 8.0, START),
                render_ui_node(g, plugin, key, &input, depth + 1, scroll),
            );
            let action = node["action"].as_str().unwrap_or_default();
            let (false, Ok(token)) = (node["disabled"] == true, node_token(plugin, key, action, node)) else {
                return g.child(field, swatch);
            };
            let swatch = g.style(swatch, |style| style.put(style.layout.mouse_cursor, 5u8));
            let swatch = g.attach_left_click(swatch, token, |token, app| toggle_color_picker(Some(token), app));
            let field = g.child(field, swatch);
            if *COLOR_PICKER.lock().unwrap_or_else(|err| err.into_inner()) != Some(token) {
                return field;
            }
            let hex = value
                .trim()
                .strip_prefix('#')
                .filter(|hex| matches!(hex.len(), 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit()))
                .unwrap_or("000000");
            let mut panel = g.style(g.menu_panel(224.0), |style| {
                style.put(style.layout.position, 1u8);
                style.px::<1>(style.layout.inset, 40.0);
                style.px::<1>(style.layout.inset + 8, 0.0);
                style.px::<4>(style.layout.padding, 16.0);
            });
            for (offset, label) in (0..hex.len()).step_by(2).zip(["R", "G", "B", "A"]) {
                let Ok(channel) = u8::from_str_radix(&hex[offset..offset + 2], 16) else {
                    continue;
                };
                let shown = channel.to_string();
                let marks = [(0.0, label), (255.0, shown.as_str())];
                let arg = color_slider_arg(token, hex, offset);
                let slider = g.slider(channel.into(), &marks, false, &shown, &arg, |arg, fraction, _| {
                    let Some((id, hex)) = picked_color(arg, fraction) else {
                        return;
                    };
                    let open = *COLOR_PICKER.lock().unwrap_or_else(|err| err.into_inner());
                    if let Some(token) = open.filter(|token| *token == id) {
                        component_input(token, &hex);
                        let _ = redraw_view();
                    }
                });
                panel = g.child(panel, slider);
            }
            g.deferred_anchored_overlay(field, panel, Some(|app| toggle_color_picker(None, app)), 32.0, -40.0)
        }
        "select" => {
            let Ok(id) = interned(&format!("{plugin}-{key}-{}", node["id"].as_str().unwrap_or("select"))) else {
                return g.div();
            };
            let action = node["action"].as_str().unwrap_or_default();
            let scalar_str = |v: &Value| -> Option<String> {
                match v {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    Value::Bool(b) => Some(b.to_string()),
                    _ => None,
                }
            };
            let value = scalar_str(&node["value"]).unwrap_or_default();
            let disabled = node["disabled"].as_bool().unwrap_or(false);
            let pick = SelectPick {
                plugin: plugin.to_owned(),
                key: key.to_owned(),
                action: action.to_owned(),
                value,
            };
            let options = node["options"].as_array().map_or(&[][..], Vec::as_slice);
            let (choices, current) = select_choices(id, &pick, options, scalar_str);
            let select = g.select(id, &choices, current, disabled, component_select);
            if node["grow"].as_bool().unwrap_or(false) {
                let holder = g.style(g.div(), |style| {
                    style.put(style.layout.flex_grow, (u64::from(1.0f32.to_bits()) << 32) | 1);
                });
                g.child(holder, select)
            } else {
                select
            }
        }
        "switch" => {
            let action = node["action"].as_str().unwrap_or_default();
            let Ok(token) = node_token(plugin, key, action, node) else {
                return g.div();
            };
            let label = node["label"].as_str().unwrap_or_default();
            let desc = node["description"].as_str().unwrap_or_default();
            let value = node["value"].as_bool().unwrap_or(false);
            let disabled = node["disabled"].as_bool().unwrap_or(false);
            g.switch_with(token, label, desc, value, disabled, component_switch)
        }
        "button" => {
            let action = node["action"].as_str().unwrap_or_default();
            let Ok(token) = node_token(plugin, key, action, node) else {
                return g.div();
            };
            let raw_label = node["label"].as_str().unwrap_or_default().trim();
            let icon = g.valid_icon(node);
            let disabled = node["disabled"].as_bool().unwrap_or(false);
            if let Some((image, size)) = g.button_image(node, 28.0) {
                let tooltip = node["tooltip"].as_str().unwrap_or(raw_label);
                let (_, _, bg) = Gpui::slot_icon_colors(node);
                return g.slot_glyph_button(token, tooltip, image, size, 4.0, bg, component_button);
            }
            if let (Some(icon_path), true, false) = (icon, raw_label.is_empty(), disabled) {
                let tooltip = node["tooltip"].as_str().filter(|s| !s.is_empty()).unwrap_or(action);
                let (color, hover, bg) = Gpui::slot_icon_colors(node);
                g.slot_icon_button(
                    token,
                    tooltip,
                    icon_path,
                    28.0,
                    16.0,
                    4.0,
                    color,
                    hover,
                    bg,
                    component_button,
                )
            } else {
                let label = raw_label;
                let variant = match node["variant"].as_str() {
                    Some("primary") => PRIMARY,
                    Some("danger") => DANGER,
                    Some("danger_secondary") => DANGER_SECONDARY,
                    Some("positive") => POSITIVE,
                    _ => SECONDARY,
                };
                let size = match node["size"].as_str() {
                    Some("medium") => MEDIUM,
                    _ => SMALL,
                };
                if !disabled && icon.is_some() {
                    g.button_for_icon(g.div(), token, label, variant, size, icon, component_button)
                } else {
                    g.button_for_with(g.div(), token, label, variant, size, disabled, component_button)
                }
            }
        }
        "icon_grid" => {
            let icons = node["icons"].as_array().map_or(&[][..], Vec::as_slice);
            let total_rows = icons.len().div_ceil(ICON_COLUMNS);
            let rows = visible_icon_rows(total_rows, scroll);
            let mut list = g.child(g.stack(0.0), spacer(g, rows.start as f32 * ICON_ROW_STRIDE));
            for icons in icons.chunks(ICON_COLUMNS).take(rows.end).skip(rows.start) {
                let mut line = g.style(g.flex(g.div()), |style| {
                    style.px::<1>(style.layout.size + 8, ICON_ROW_STRIDE);
                    style.flex_shrink(0.0);
                });
                for icon in icons {
                    let cell = g.style(g.stack(4.0), |style| {
                        style.width(1.0 / ICON_COLUMNS as f32);
                        style.flex_shrink(0.0);
                        style.put(style.layout.align_items, CENTER);
                    });
                    let action = icon.as_str().unwrap_or_default();
                    let (Some(path), Ok(token)) = (
                        g.valid_icon(&serde_json::json!({ "icon": icon })),
                        interned(&format!("{plugin}\x1f{key}\x1f{action}")),
                    ) else {
                        line = g.child(line, cell);
                        continue;
                    };
                    let name = path.rsplit('/').next().unwrap_or(path).trim_end_matches(".svg");
                    let button =
                        g.slot_icon_button(token, name, path, 56.0, 32.0, 8.0, ICON, TEXT, None, component_button);
                    let label = g.style(g.text(name, 12.0, 600.0, TEXT), |style| {
                        style.px::<1>(style.layout.max_size, 64.0);
                        style.put(style.layout.overflow, [2u8; 2]);
                        style.put(style.layout.white_space, 1u8);
                        style.put(style.layout.text_overflow, 0u64);
                        style.put(style.layout.text_overflow + 8, SharedString::new("\u{2026}"));
                    });
                    line = g.child(line, g.child(g.child(cell, button), label));
                }
                list = g.child(list, line);
            }
            g.child(list, spacer(g, (total_rows - rows.end) as f32 * ICON_ROW_STRIDE))
        }
        _ => g.div(),
    }
}

fn visible_icon_rows(total_rows: usize, scroll: Option<(f32, f32)>) -> std::ops::Range<usize> {
    let Some((scroll_y, viewport_h)) = scroll else {
        return 0..total_rows;
    };
    let visible_rows = (viewport_h / ICON_ROW_STRIDE).ceil() as usize + 2;
    let first_visible = ((scroll_y / ICON_ROW_STRIDE) as usize).min(total_rows.saturating_sub(visible_rows));
    first_visible.saturating_sub(OVERSCAN_ROWS)..(first_visible + visible_rows + OVERSCAN_ROWS).min(total_rows)
}

fn setting_row(
    g: &Gpui,
    plugin_name: &'static str,
    setting: &'static Setting,
    placeholder: &str,
    multiline: bool,
    password: bool,
    disabled: bool,
) -> Div {
    let placeholder = match (placeholder, setting.default) {
        ("", Literal::Number(_)) => "Enter a number",
        ("", _) => "Enter a value",
        _ => interned_placeholder(placeholder).unwrap_or_default(),
    };
    if matches!(setting.default, Literal::Component(_)) {
        let short_key = setting.key.rsplit('.').next().unwrap_or(setting.key);
        return match bridge::render_ui(plugin_name, short_key) {
            Some(tree) => render_ui_node(g, plugin_name, short_key, &tree, 0, None),
            None => g.text(
                &format!("Enable {plugin_name} to configure this section."),
                13.0,
                0.0,
                MUTED,
            ),
        };
    }
    let value = setting.value();
    if setting.choices.list().is_empty() && matches!(setting.default, Literal::Bool(_)) {
        let checked = value.as_bool().unwrap_or_default();
        let locked = setting.requires.is_some_and(|key| {
            !plugins::all()
                .iter()
                .flat_map(|plugin| plugin.settings)
                .any(|other| other.key == key && other.value() == true)
        });
        return g.switch_with(
            setting.key,
            setting.label,
            setting.description,
            checked,
            disabled || locked,
            |key, checked| {
                change(key, |_| Some(Value::Bool(checked)));
            },
        );
    }
    let mut heading = g.child(g.stack(4.0), g.text(setting.label, 16.0, 600.0, TEXT));
    if !setting.description.is_empty() {
        heading = g.child(heading, g.text(setting.description, 14.0, 0.0, MUTED));
    }
    let content = g.child(g.stack(8.0), heading);
    let list = setting.choices.list();
    match setting.choices {
        Choices::Options(_) => {
            let Ok(id) = interned(&format!("setting-{}", setting.key)) else {
                return content;
            };
            let choices: Vec<Choice> = list
                .iter()
                .enumerate()
                .filter_map(|(index, choice)| {
                    Some(Choice {
                        label: choice.label,
                        value: interned(&format!("{} {index}", setting.key)).ok()?,
                        icon: None,
                    })
                })
                .collect();
            let current = list
                .iter()
                .position(|choice| choice.value.is(&value))
                .map(|index| format!("{} {index}", setting.key))
                .unwrap_or_default();
            let select = g.select(id, &choices, &current, disabled, choose);
            return g.child(content, select);
        }
        Choices::Marks(_) | Choices::Steps(_) if !list.is_empty() => {
            let marks: Vec<(f32, &str)> = list
                .iter()
                .filter_map(|choice| match choice.value {
                    Literal::Number(value) => Some((value as f32, choice.label)),
                    _ => None,
                })
                .collect();
            let value = value.as_f64().unwrap_or_default();
            let shown = format!("{value:.2}");
            return g.child(
                content,
                g.slider(value as f32, &marks, disabled, &shown, setting.key, slide),
            );
        }
        _ => {}
    }
    let mut controls = row(g, 8.0, START);
    let (text, number) = match (&setting.default, &value) {
        (Literal::Custom(_), val) => (serde_json::to_string(val).unwrap_or_else(|_| "{}".to_owned()), false),
        (_, Value::String(text)) if text.is_empty() => ("None".to_owned(), false),
        (_, Value::String(text)) => (text.clone(), false),
        (_, other) => (other.as_f64().unwrap_or_default().to_string(), true),
    };
    let button = |label, action: &str, click| match interned(&format!("{} {action}", setting.key)) {
        Ok(id) => g.button_for(g.div(), id, label, SECONDARY, click),
        Err(_) => g.div(),
    };
    let input = || {
        g.style(g.div(), |style| {
            style.flex_grow(1.0);
        })
    };
    let value = value.as_str().unwrap_or(&text);
    if disabled {
        let shown = match (password, value.is_empty()) {
            (true, true) => "Not set",
            (true, false) => "********",
            _ => &text,
        };
        return g.child(content, g.text(shown, 14.0, 0.0, MUTED));
    }
    let revealed = *REVEALED_INPUT.lock().unwrap_or_else(|err| err.into_inner()) == Some(setting.key);
    let field = if password {
        g.password_input(input, setting.key, value, placeholder, edit, !revealed)
    } else {
        multiline
            .then(|| g.text_area(input, setting.key, value, placeholder, edit))
            .flatten()
            .or_else(|| g.text_input(input, setting.key, value, placeholder, edit))
    };
    if let Some(input) = field {
        controls = g.child(controls, input);
        if password {
            let (label, icon) = if revealed {
                ("Hide", "icons/EyeSlash.svg")
            } else {
                ("Reveal", "icons/Eye.svg")
            };
            controls = g.child(
                controls,
                g.slot_icon_button(
                    setting.key,
                    label,
                    icon,
                    32.0,
                    16.0,
                    4.0,
                    MUTED,
                    TEXT,
                    None,
                    toggle_component_input,
                ),
            );
        }
    } else if password {
        controls = g.child(
            controls,
            g.text(if value.is_empty() { "Not set" } else { "********" }, 14.0, 0.0, MUTED),
        );
    } else if number {
        controls = g.child(controls, button("-", "-1", step));
        controls = g.child(controls, g.text(&text, 14.0, 0.0, TEXT));
        controls = g.child(controls, button("+", "1", step));
    } else {
        controls = g.child(controls, g.text(&text, 14.0, 0.0, TEXT));
        if g.can_paste() {
            controls = g.child(controls, button("Paste", "paste", paste));
        }
    }
    g.child(content, controls)
}

// The body of Phoenix's modal for a plugin, laid out like Equicord's PluginModal.
pub(crate) fn modal(g: &Gpui, name: &str) -> Div {
    let Some(plugin) = plugins::all().into_iter().find(|plugin| plugin.name == name) else {
        return g.div();
    };
    *MODAL_PLUGIN.lock().unwrap_or_else(|err| err.into_inner()) = Some(plugin.name);
    let mut about = g.child(g.stack(8.0), g.text(plugin.description, 16.0, 0.0, TEXT));
    if plugin.required {
        about = g.child(about, g.text("This plugin is required.", 14.0, 0.0, MUTED));
    } else if plugin.restart_needed {
        about = g.child(
            about,
            g.text("Changes to this plugin need a restart.", 14.0, 0.0, MUTED),
        );
    }
    let mut badges = g.style(row(g, 6.0, START), |style| {
        style.put(style.layout.flex_wrap, 1u8);
    });
    if plugin.userplugin {
        badges = g.child(badges, chip(g, "Userplugin"));
    } else if matches!(plugin.name, "NoTrack" | "DevTools" | "NoBuildExpiry" | "Settings") {
        badges = g.child(badges, chip(g, "Native"));
    } else if plugin.modified {
        badges = g.child(badges, chip(g, "Modified"));
    } else {
        badges = g.child(badges, chip(g, "Kittycord"));
    }
    if plugin.required {
        badges = g.child(badges, chip(g, "Required"));
    }
    for tag in plugin.tags {
        badges = g.child(badges, chip(g, tag));
    }
    about = g.child(about, badges);
    let fav_label = if is_favorite(plugin.name) {
        "★ Favorited"
    } else {
        "☆ Pin to Favorites"
    };
    about = g.child(
        about,
        g.button_for_with(
            row(g, 0.0, START),
            plugin.name,
            fav_label,
            SECONDARY,
            SMALL,
            false,
            toggle_favorite,
        ),
    );
    let mut body = g.child(g.stack(16.0), about);
    if let Some(tree) = bridge::render_ui(plugin.name, "") {
        body = g.child(body, render_ui_node(g, plugin.name, "", &tree, 0, None));
    }
    if !plugin.authors.is_empty() {
        let authors_row = g.style(row(g, 6.0, START), |style| {
            style.put(style.layout.flex_wrap, 1u8);
        });
        let avatars = plugin.authors.iter().fold(authors_row, |avatars, author| {
            let image = (author.id != 0)
                .then(|| {
                    g.native_avatar(author.id, author.name, 1)
                        .or_else(|| avatar(author.id).map(|path| g.rounded_image(path, 20.0)))
                })
                .flatten();
            let pill = g.style(row(g, 6.0, START), |style| {
                style.px::<4>(style.layout.padding, 4.0);
                style.px::<1>(style.layout.padding + 8, 8.0);
                style.px::<1>(style.layout.padding + 24, 6.0);
                style.px::<4>(style.layout.corner_radii, 12.0);
                style.border();
            });
            let pill = match image {
                Some(image) => {
                    let id = interned(&format!("{name}-author-{}", author.id));
                    let refused = REFUSED
                        .lock()
                        .unwrap_or_else(|err| err.into_inner())
                        .contains(&author.id);
                    let image = match id
                        .ok()
                        .filter(|_| !refused)
                        .and_then(|id| g.profile_button(|| g.div(), id, author.name, author.id))
                    {
                        Some(button) => overlay(g, button, image),
                        None => image,
                    };
                    g.child(g.child(pill, image), g.text(author.name, 12.0, 0.0, TEXT))
                }
                None => g.child(pill, g.text(author.name, 12.0, 0.0, TEXT)),
            };
            g.child(avatars, pill)
        });
        body = g.child(
            body,
            g.child(g.child(g.stack(6.0), g.text("Authors", 20.0, 600.0, TEXT)), avatars),
        );
    }
    let mut settings = g.child(g.stack(20.0), g.text("Settings", 20.0, 600.0, TEXT));
    if RESTART.load(Ordering::Relaxed) {
        let notice = g.rich_text(
            &[("Restart required to apply changed settings.", None)],
            13.0,
            YELLOW,
            |_| {},
        );
        settings = g.child(settings, g.notice("icons/Warning.svg", YELLOW, notice));
    }
    let visible: Vec<_> = plugin.settings.iter().filter(|setting| !setting.hidden).collect();
    let footer = if plugin.userplugin {
        g.div()
    } else {
        let source_url = interned(&format!("{REPO_URL}/search?q={}", plugin.name)).ok();
        g.rich_text(
            &[
                ("View Source on GitHub", source_url),
                (" • ", None),
                ("Kittycord Repository", Some(REPO_URL)),
            ],
            12.0,
            LINK,
            open_link,
        )
    };
    if visible.is_empty() {
        let body = g.child(
            body,
            g.child(
                settings,
                g.text("There are no settings for this plugin.", 14.0, 0.0, MUTED),
            ),
        );
        return g.child(body, footer);
    }
    let states = bridge::setting_states(plugin.name);
    let errors = ERRORS.lock().unwrap_or_else(|err| err.into_inner()).clone();
    for setting in visible {
        let state = &states[setting.key.rsplit('.').next().unwrap_or(setting.key)];
        if state["hidden"] == true {
            continue;
        }
        let mut row = setting_row(
            g,
            plugin.name,
            setting,
            state["placeholder"].as_str().unwrap_or_default(),
            state["multiline"] == true,
            state["password"] == true,
            state["disabled"] == true,
        );
        if let Some(error) = errors.get(setting.key) {
            row = g.child(g.child(g.stack(8.0), row), g.text(error, 14.0, 0.0, RED));
        }
        settings = g.child(settings, row);
    }
    let reset = g
        .confirm_button(
            || row(g, 0.0, START),
            "Reset Settings",
            DANGER,
            MEDIUM,
            None,
            false,
            &RESET_MODAL_ASK,
        )
        .unwrap_or_else(|| match interned(&format!("{name} defaults")) {
            Ok(id) => g.button_for(row(g, 0.0, START), id, "Reset Settings", DANGER, reset_all),
            Err(_) => row(g, 0.0, START),
        });
    g.child(g.child(g.child(body, settings), reset), footer)
}

fn toggle_ui_element(token: &'static str, visible: bool) {
    let Some((slot, owner)) = token.split_once('\x1f') else {
        return;
    };
    for e in crate::plugin_api::extensions::all_entries() {
        if e.slot == slot && e.owner == owner {
            crate::plugin_api::extensions::set_hidden(slot, owner, &e.id, !visible);
        }
    }
}

fn ui_elements_modal(g: &Gpui, _title: &str) -> Div {
    let entries = crate::plugin_api::extensions::all_entries();
    let sections = [
        (
            "Chatbar Buttons",
            "These are the buttons on the right side of the chat input bar",
            "chat_button",
        ),
        (
            "Message Popover Buttons",
            "These are the floating buttons on the right when you hover over a message",
            "message_popover",
        ),
    ];
    let mut body = g.stack(32.0);
    for (title, desc, slot) in sections {
        let mut owners: Vec<(&str, Option<&str>, bool)> = Vec::new();
        for e in entries.iter().filter(|e| e.slot == slot) {
            match owners.iter_mut().find(|(owner, _, _)| *owner == e.owner) {
                Some(found) => {
                    found.1 = found.1.or_else(|| g.valid_icon(&e.meta));
                    found.2 |= !e.hidden;
                }
                None => owners.push((&e.owner, g.valid_icon(&e.meta), !e.hidden)),
            }
        }
        let mut switches = g.stack(16.0);
        if owners.is_empty() {
            switches = g.child(
                switches,
                g.text("Buttons of enabled plugins will appear here.", 16.0, 500.0, MUTED),
            );
        }
        let any_icon = owners.iter().any(|(_, icon, _)| icon.is_some());
        for (owner, icon, visible) in owners {
            let Ok(token) = interned(&format!("{slot}\x1f{owner}")) else {
                continue;
            };
            let mut label = row(g, 16.0, START);
            if let Some(icon) = icon {
                label = g.child(label, g.hover_icon(icon, 20.0, TEXT, TEXT));
            } else if any_icon {
                label = g.child(label, g.style(g.div(), |style| style.px::<2>(style.layout.size, 20.0)));
            }
            label = g.child(label, g.text(owner, 16.0, 600.0, TEXT));
            let line = g.style(row(g, 16.0, SPACE_BETWEEN), |style| {
                style.width(1.0);
                style.px::<1>(style.layout.size + 8, 24.0);
            });
            // The native switch fills its parent and pads itself to 44px.
            let toggle = g.style(row(g, 0.0, START), |style| style.flex_shrink(0.0));
            let toggle = g.child(toggle, g.switch_row(token, "", "", visible, toggle_ui_element));
            switches = g.child(switches, g.child(g.child(line, label), toggle));
        }
        let heading = g.child(
            g.child(g.stack(8.0), g.text(title, 20.0, 600.0, TEXT)),
            g.text(desc, 14.0, 0.0, MUTED),
        );
        body = g.child(body, g.child(g.child(g.stack(20.0), heading), switches));
    }
    body
}

fn open_ui_elements_modal(_: &'static str, _: *mut core::ffi::c_void) {
    open_custom_view_modal("Manage plugin UI elements", MODAL_SIZE_MD, ui_elements_modal);
}

fn ui_elements_button(g: &Gpui) -> Div {
    let text = g.child(
        g.child(g.stack(2.0), g.text("Manage plugin UI elements", 16.0, 600.0, TEXT)),
        g.text("Allows you to hide buttons you don't like", 12.0, 0.0, MUTED),
    );
    #[cfg(any(windows, target_os = "macos"))]
    let chevron = g.hover_icon(artwork::CHEVRON_RIGHT, 20.0, ICON, TEXT);
    #[cfg(not(any(windows, target_os = "macos")))]
    let chevron = g.text(">", 16.0, 700.0, ICON);
    let content = g.child(g.child(row(g, 12.0, SPACE_BETWEEN), text), chevron);
    let card = g.hover_background(g.card(0.0, 14.0, SURFACE, true), [0.65, 0.08, 0.52, 0.10]);
    let card = g.attach_left_click(card, "manage-ui-elements", open_ui_elements_modal);
    g.child(card, content)
}

pub fn render(g: &Gpui) -> Div {
    let mut plugins = plugins::all();
    plugins.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.name.cmp(b.name))
    });
    let metas = card_meta_batch(&plugins);
    let (enabled_flags, favs) = settings_model::with_read(|store| {
        let flags: Vec<bool> = plugins
            .iter()
            .zip(metas.iter())
            .map(|(p, m)| plugins::resolve_enabled(p.required, p.enabled_by_default, store.get(&m.enabled_key)))
            .collect();
        let favs: HashSet<String> = store
            .get(FAVORITES_KEY)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        (flags, favs)
    });
    let count = |n: usize| n.to_string();
    let mut stock_total = 0usize;
    let mut enabled = 0usize;
    let mut user = 0usize;
    let mut user_enabled = 0usize;
    for (p, &on) in plugins.iter().zip(enabled_flags.iter()) {
        if p.userplugin {
            user += 1;
            if on {
                user_enabled += 1;
            }
        } else if !p.required {
            stock_total += 1;
            if on {
                enabled += 1;
            }
        }
    }
    let page = g.child(g.stack(16.0), management(g, enabled + user_enabled));
    let user_tile = if user == 0 {
        tile(g, &[("Total Userplugins", count(0))])
    } else {
        tile(
            g,
            &[
                ("Enabled Userplugins", count(user_enabled)),
                ("Total Userplugins", count(user)),
            ],
        )
    };
    let stats = halves(
        g,
        tile(
            g,
            &[
                ("Enabled Plugins", count(enabled)),
                ("Total Plugins", count(stock_total)),
            ],
        ),
        user_tile,
    );
    let page = g.child(page, stats);
    let page = g.child(page, ui_elements_button(g));
    let search = SEARCH.lock().unwrap_or_else(|err| err.into_inner()).clone();
    let status = *STATUS.lock().unwrap_or_else(|err| err.into_inner());
    let picked = TAGS.lock().unwrap_or_else(|err| err.into_inner()).clone();
    let filtered = !search.is_empty() || status != SHOW_ALL || !picked.is_empty();
    let mut filter_header = g.child(row(g, 8.0, SPACE_BETWEEN), g.text("Filters", 16.0, 600.0, TEXT));
    if filtered {
        filter_header = g.button_with(
            filter_header,
            "Reset Filters",
            SECONDARY,
            SMALL,
            false,
            None,
            false,
            reset_filters,
        );
    }
    let mut filters = g.child(g.stack(8.0), filter_header);
    if let Some(input) = g.text_input(
        || g.div(),
        "plugin-search",
        &search,
        "Search for a plugin...",
        |_, text| {
            *SEARCH.lock().unwrap_or_else(|err| err.into_inner()) = text.to_owned();
            super::super::reset_outer_scroll();
        },
    ) {
        filters = g.child(filters, input);
    }
    let statuses = &STATUSES[..if user > 0 { 5 } else { 4 }];
    let tags = cached_tags(&plugins);
    let controls = halves(
        g,
        g.select("plugin-status", statuses, status, false, |status| {
            *STATUS.lock().unwrap_or_else(|err| err.into_inner()) = status;
            super::super::reset_outer_scroll();
        }),
        g.select_many("plugin-tags", tags, &picked, "Filter by Tags", |tag| {
            let mut tags = TAGS.lock().unwrap_or_else(|err| err.into_inner());
            match tags.iter().position(|&picked| picked == tag) {
                Some(index) => {
                    tags.remove(index);
                }
                None => tags.push(tag),
            }
            super::super::reset_outer_scroll();
        }),
    );
    let page = g.child(page, g.child(filters, controls));
    let search_lower = if search.is_empty() {
        String::new()
    } else {
        search.to_lowercase()
    };
    let search_nospace: String = if search_lower.is_empty() {
        String::new()
    } else {
        search_lower.split_whitespace().collect()
    };
    let snap = RenderSnapshot {
        plugins,
        metas,
        enabled: enabled_flags,
        favs,
    };
    let page = grid(
        g,
        page,
        "Plugins",
        false,
        &snap,
        &search_lower,
        &search_nospace,
        status,
        &picked,
        filtered,
    );
    let page = g.child(page, g.divider());
    g.center(grid(
        g,
        page,
        "Required Plugins",
        true,
        &snap,
        &search_lower,
        &search_nospace,
        status,
        &picked,
        filtered,
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_icon_grid_draws_only_rows_near_the_viewport() {
        assert_eq!(super::visible_icon_rows(80, None), 0..80);
        assert_eq!(super::visible_icon_rows(80, Some((0.0, 540.0))), 0..17);
        assert_eq!(super::visible_icon_rows(80, Some((2520.0, 540.0))), 22..47);
        assert_eq!(super::visible_icon_rows(80, Some((99999.0, 540.0))), 63..80);
        assert_eq!(super::visible_icon_rows(3, Some((2520.0, 540.0))), 0..3);
        assert_eq!(super::visible_icon_rows(0, Some((0.0, 540.0))), 0..0);
    }

    #[test]
    fn picking_a_channel_preserves_the_other_channels_and_optional_alpha() {
        let token = "plugin\x1fkey\x1faction\x1fid";
        let green = super::color_slider_arg(token, "0A141E", 2);
        assert_eq!(green, super::color_slider_arg(token, "0a801e", 2));
        assert_eq!(super::picked_color(&green, 0.5), Some((token, "#0a801e".into())));
        let alpha = super::color_slider_arg(token, "0a801eff", 6);
        assert_eq!(super::picked_color(&alpha, 0.0), Some((token, "#0a801e00".into())));
        let blue = super::color_slider_arg(token, "0a801e00", 4);
        assert_eq!(super::picked_color(&blue, 1.0), Some((token, "#0a80ff00".into())));
    }

    #[test]
    fn controls_with_20000_distinct_actions_leave_the_shared_pool_alone() {
        let before = crate::components::gpui::interned_count();
        let mut tokens = Vec::new();
        for tab in 0..20_000u64 {
            let next = super::entry_places("header_bar", "nobody", "tabs");
            let action = format!("visit:{tab}");
            tokens.push(super::control(&next, "header_bar", "nobody", "tabs", &action).unwrap());
        }
        let grown = crate::components::gpui::interned_count() - before;
        assert!(grown < 1000, "the shared pool grew by {grown} texts");
        assert_eq!(tokens[0].0, "header_bar\x1fnobody\x1ftabs\x1f0");
        assert!(core::ptr::eq(tokens[0].0, tokens[19_999].0));
        assert_eq!(tokens[19_999].1, "header_bar\x1fnobody\x1ftabs\x1fvisit:19999");
    }

    #[test]
    fn an_entry_node_gets_a_place_for_every_control_below_the_cap() {
        let next = super::entry_places("profile_sections", "nobody", "links");
        assert!((0..super::MOST_NODE_CONTROLS).all(|_| next().is_some()));
        assert_eq!(next(), None);
    }

    #[test]
    fn a_switch_left_at_a_reused_place_sends_its_own_row() {
        let place = "message_accessory\x1f0\x1f0";
        let older_token = "message_accessory\x1fnobody\x1fsonglink-1\x1fopen";
        let newer_token = "message_accessory\x1fnobody\x1fsonglink-2\x1fopen";
        let (older_place, older) = super::node_switch(place, older_token);
        let (newer_place, newer) = super::node_switch(place, newer_token);
        assert_eq!((older_place, newer_place), (place, place));
        assert_eq!(older.text(), older_token);
        assert_eq!(newer.text(), newer_token);
        older.release();
        newer.release();
    }

    #[test]
    fn a_pick_in_one_select_sends_its_own_value_when_another_shares_its_action() {
        use serde_json::json;
        let scalar = |value: &Value| value.as_str().map(str::to_owned);
        let pick = |value: &str| SelectPick {
            plugin: "nobody".to_owned(),
            key: "language".to_owned(),
            action: "set".to_owned(),
            value: value.to_owned(),
        };
        let from = [
            json!({ "label": "English", "value": "en" }),
            json!({ "label": "French", "value": "fr" }),
        ];
        let to = [
            json!({ "label": "German", "value": "de" }),
            json!({ "label": "Spanish", "value": "es" }),
        ];
        let (from_choices, from_current) = super::select_choices("nobody-from", &pick("fr"), &from, scalar);
        let (to_choices, _) = super::select_choices("nobody-to", &pick("de"), &to, scalar);
        assert_eq!(from_current, from_choices[1].value);
        assert_ne!(from_choices[0].value, to_choices[0].value);
        assert_eq!(super::picked(from_choices[0].value), Some(pick("en")));
        assert_eq!(super::picked(to_choices[1].value), Some(pick("es")));
    }

    use super::*;

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn an_avatar_is_asked_for_once_and_again_only_a_minute_after_it_failed() {
        let now = std::time::Instant::now();
        assert!(wanted(None, now));
        assert!(!wanted(Some(&Avatar::Loading), now));
        assert!(!wanted(Some(&Avatar::Ready("equicord/avatars/1.png")), now));
        assert!(!wanted(
            Some(&Avatar::Failed(now)),
            now + RETRY - std::time::Duration::from_secs(1)
        ));
        assert!(wanted(Some(&Avatar::Failed(now)), now + RETRY));
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn only_a_profile_discord_will_not_show_is_refused() {
        assert_eq!([403, 404].map(refuses), [true, true]);
        assert_eq!([200, 401, 429, 500, 503].map(refuses), [false; 5]);
    }

    const PLUGIN: Plugin = Plugin {
        name: "BetterFolders",
        description: "Shows server folders in a sidebar",
        tags: &["Servers", "Organisation"],
        ..Plugin::DEFAULT
    };

    #[test]
    fn search_matches_name_acronym_and_description() {
        for search in ["", "better", "Better Folders", "bf", "SIDEBAR", "server folders"] {
            assert!(shown(&PLUGIN, true, search, SHOW_ALL, &[]), "{search}");
        }
        for search in ["bfx", "folders better", "Servers"] {
            assert!(!shown(&PLUGIN, true, search, SHOW_ALL, &[]), "{search}");
        }
    }

    #[test]
    fn status_and_tag_filter() {
        let user = Plugin {
            userplugin: true,
            ..PLUGIN
        };
        assert!(shown(&PLUGIN, true, "", SHOW_ENABLED, &[]));
        assert!(!shown(&PLUGIN, false, "", SHOW_ENABLED, &[]));
        assert!(shown(&PLUGIN, false, "", SHOW_DISABLED, &[]));
        assert!(!shown(&PLUGIN, true, "", SHOW_DISABLED, &[]));
        assert!(!shown(&PLUGIN, true, "", SHOW_USERPLUGINS, &[]));
        assert!(shown(&user, false, "", SHOW_USERPLUGINS, &[]));
        assert!(shown(&PLUGIN, true, "", SHOW_ALL, &["Servers"]));
        assert!(shown(&PLUGIN, true, "", SHOW_ALL, &["Servers", "Organisation"]));
        assert!(!shown(&PLUGIN, true, "", SHOW_ALL, &["Chat"]));
        assert!(!shown(&PLUGIN, true, "", SHOW_ALL, &["Servers", "Chat"]));
        assert!(!shown(&PLUGIN, true, "zzz", SHOW_ALL, &["Servers"]));
    }

    #[test]
    fn parse_edit_handles_number_text_and_custom_json() {
        assert_eq!(parse_edit(Literal::Number(0.0), " 3.5 "), Some(Value::from(3.5)));
        assert_eq!(parse_edit(Literal::Number(0.0), "NaN"), None);
        assert_eq!(parse_edit(Literal::Text(""), "hello"), Some(Value::from("hello")));
        assert_eq!(
            parse_edit(Literal::Custom("{}"), r#"{"a":[1,true]}"#),
            Some(serde_json::json!({"a": [1, true]}))
        );
        assert_eq!(parse_edit(Literal::Custom("{}"), "{bad json"), None);
    }
}
