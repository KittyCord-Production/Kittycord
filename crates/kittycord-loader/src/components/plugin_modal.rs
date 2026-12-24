// Rich declarative GPUI View Modal renderer for JS plugins (`equicord.ui.modals.open(...)`).
// Renders real Phoenix Mana Modals (Sm/Md/Lg/Xl) with native scrolling panes, tabs, split
// sidebars, TextInputs, Avatars, colored role dots, permission checkmark rows, tooltips, and
// pinned footer action bars.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::gpui::{
    Choice, Div, Gpui, MODAL_SIZE_LG, MODAL_SIZE_MD, MODAL_SIZE_SM, MODAL_SIZE_XL, Places, SharedString, SwitchAction,
    close_view_modal, forget_text_inputs, interned_placeholder, open_custom_view_modal, redraw_view,
    set_view_modal_meta, slider_value,
};

const MODAL_PLACE_PREFIX: &str = "modal\x1f";
const MOST_PLACES: usize = 256;
const MOST_SELECT_OPTIONS: usize = 64;
const MOST_SELECTS: usize = 2 * MOST_PLACES;
const CLOSE_ACTION: &str = "__eq_close__";
const CONFIRM_ACTION: &str = "__eq_confirm__";
const CLOSE_PLACE: &str = "modal\x1fclose";
const CONFIRM_PLACE: &str = "modal\x1fconfirm";

static PLACE_IDS: Places<MOST_PLACES> = Places::new();
/// The place each node of the open modal holds, by its kind, its id (or action) and which occurrence of that it is.
static PLACE_KEYS: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);
static PLACES_FULL_LOGGED: AtomicBool = AtomicBool::new(false);
static INPUT_ACTIONS: Mutex<BTreeMap<&'static str, String>> = Mutex::new(BTreeMap::new());
static TAB_PLACE_IDS: Places<MOST_PLACES> = Places::new();
static TAB_PLACE_KEYS: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);
static TAB_PLACES_FULL_LOGGED: AtomicBool = AtomicBool::new(false);
static TAB_INPUT_ACTIONS: Mutex<BTreeMap<&'static str, String>> = Mutex::new(BTreeMap::new());
static SELECT_OPTION_IDS: Places<{ MOST_SELECTS * MOST_SELECT_OPTIONS }> = Places::new();
static SELECT_SLOTS: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
static SELECT_PICKS: Mutex<BTreeMap<&'static str, SelectPick>> = Mutex::new(BTreeMap::new());

#[derive(Clone)]
struct SelectPick {
    owner: Option<&'static str>,
    action: String,
    value: String,
}

thread_local! {
    static SEEN_THIS_RENDER: RefCell<HashMap<String, usize>> = RefCell::new(HashMap::new());
    static TAB_SEEN_THIS_RENDER: RefCell<HashMap<String, usize>> = RefCell::new(HashMap::new());
}

#[derive(Clone, Copy)]
enum PlaceKind {
    Scroll,
    Info,
    Input,
    Button,
    Footer,
    Select,
    Switch,
}

impl PlaceKind {
    fn name(self) -> &'static str {
        match self {
            PlaceKind::Scroll => "scroll",
            PlaceKind::Info => "info",
            PlaceKind::Input => "input",
            PlaceKind::Button => "button",
            PlaceKind::Footer => "footer",
            PlaceKind::Select => "select",
            PlaceKind::Switch => "switch",
        }
    }
}
const TEXT: [f32; 4] = [0.0, 0.0, 0.96, 1.0];
const MUTED: [f32; 4] = [0.63, 0.06, 0.65, 1.0];
pub(crate) const RED: [f32; 4] = [0.996, 0.87, 0.60, 1.0];
const GREEN: [f32; 4] = [0.402, 0.65, 0.39, 1.0];
const BRAND: [f32; 4] = [0.653, 0.86, 0.65, 1.0];
const LINK: [f32; 4] = [0.556, 0.95, 0.50, 1.0];
const YELLOW: [f32; 4] = [0.105, 0.86, 0.57, 1.0];
const SURFACE: [f32; 4] = [0.65, 0.05, 0.14, 1.0];
const ACTIVE_PILL: [f32; 4] = [0.65, 0.05, 0.65, 0.14];
const HOVER_PILL: [f32; 4] = [0.65, 0.05, 0.65, 0.08];
const DIVIDER: [f32; 4] = [0.65, 0.05, 0.65, 0.16];
const PERM_BOX_BG: [f32; 4] = [0.0, 0.0, 1.0, 0.03];
const PERM_BOX_BORDER: [f32; 4] = [0.65, 0.05, 0.65, 0.24];
const TRANSPARENT: [f32; 4] = [0.0, 0.0, 0.0, 0.0];
const CODE_BACKGROUND: [f32; 4] = [0.65, 0.05, 0.10, 1.0];
const CODE_FONT: &str = "gg sans mono";
const MOST_CODE_LINES: usize = 1000;
const MOST_CODE_BYTES: usize = 256 * 1024;
const MOST_CODE_SPANS: usize = 4096;
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

const PRIMARY: u8 = 0;
const SECONDARY: u8 = 1;
const DANGER: u8 = 2;
const DANGER_SECONDARY: u8 = 3;
const POSITIVE: u8 = 4;
const SMALL: u8 = 1;
const MEDIUM: u8 = 2;

const START: u8 = 0;
const FLEX_END: u8 = 1;
const CENTER: u8 = 4;
const STRETCH: u8 = 3;
const SPACE_BETWEEN: u8 = 6;
const SPACE_AROUND: u8 = 8;

#[derive(Clone)]
enum ModalMode {
    Custom { id: u64, owner: String },
    ScrollableAlert,
    ScrollableConfirm { id: u64, owner: String },
}

#[derive(Clone)]
struct ActivePluginModal {
    mode: ModalMode,
    title: String,
    size: u8,
    body: Value,
    footer: Vec<Value>,
}

static ACTIVE_MODAL: Mutex<Option<ActivePluginModal>> = Mutex::new(None);

fn parse_size(raw: Option<&str>) -> u8 {
    match raw.unwrap_or("lg") {
        "sm" | "small" => MODAL_SIZE_SM,
        "md" | "medium" => MODAL_SIZE_MD,
        "xl" | "xlarge" | "large-xl" => MODAL_SIZE_XL,
        _ => MODAL_SIZE_LG,
    }
}

const MAX_NODE_DEPTH: usize = 32;

pub(crate) fn hex_to_hsla(hex: &str) -> Option<[f32; 4]> {
    let s = hex.trim().strip_prefix('#')?;
    if !s.is_ascii() {
        return None;
    }
    let (r, g, b, a) = match s.len() {
        6 => (
            u8::from_str_radix(&s[0..2], 16).ok()?,
            u8::from_str_radix(&s[2..4], 16).ok()?,
            u8::from_str_radix(&s[4..6], 16).ok()?,
            255u8,
        ),
        8 => (
            u8::from_str_radix(&s[0..2], 16).ok()?,
            u8::from_str_radix(&s[2..4], 16).ok()?,
            u8::from_str_radix(&s[4..6], 16).ok()?,
            u8::from_str_radix(&s[6..8], 16).ok()?,
        ),
        _ => return None,
    };
    let (rf, gf, bf, af) = (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a as f32 / 255.0);
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    if (max - min).abs() < 1e-6 {
        return Some([0.0, 0.0, l, af]);
    }
    let d = max - min;
    let sat = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if (max - rf).abs() < 1e-6 {
        (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
    } else if (max - gf).abs() < 1e-6 {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    };
    h /= 6.0;
    Some([h, sat, l, af])
}

pub(crate) fn parse_color(raw: Option<&str>, fallback: [f32; 4]) -> [f32; 4] {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return fallback;
    };
    if s.starts_with('#') {
        return hex_to_hsla(s).unwrap_or(fallback);
    }
    match s {
        "text" | "default" | "primary" => TEXT,
        "muted" | "secondary" => MUTED,
        "danger" | "red" | "critical" => RED,
        "positive" | "green" | "success" => GREEN,
        "brand" | "blurple" => BRAND,
        "link" => LINK,
        "warn" | "warning" | "yellow" => YELLOW,
        "surface" => SURFACE,
        "active" => ACTIVE_PILL,
        "transparent" => TRANSPARENT,
        _ => fallback,
    }
}

fn parse_variant(raw: Option<&str>) -> u8 {
    match raw {
        Some("primary") => PRIMARY,
        Some("danger") | Some("critical-primary") => DANGER,
        Some("danger_secondary") | Some("critical-secondary") => DANGER_SECONDARY,
        Some("positive") => POSITIVE,
        _ => SECONDARY,
    }
}

fn dispatch_modal_action(action: &str, value: Option<&str>) {
    let snapshot = ACTIVE_MODAL.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let Some(modal) = snapshot else {
        return;
    };
    match modal.mode {
        ModalMode::Custom { id, owner } => {
            if action == CLOSE_ACTION {
                let _ = close_view_modal();
                return;
            }
            let mut payload = json!({
                "id": id,
                "owner": owner,
                "action": action,
            });
            if let Some(v) = value {
                payload["value"] = json!(v);
            }
            crate::bridge::dispatch_event("equicord:modal-action", payload);
        }
        ModalMode::ScrollableAlert => {
            if action == CLOSE_ACTION {
                let _ = close_view_modal();
            }
        }
        ModalMode::ScrollableConfirm { id, owner } => {
            if action == CONFIRM_ACTION {
                crate::bridge::dispatch_event("equicord:modal-confirm", json!({ "id": id, "owner": owner }));
                let _ = close_view_modal();
            } else if action == CLOSE_ACTION {
                let _ = close_view_modal();
            }
        }
    }
}

fn on_modal_button(action: &str) {
    dispatch_modal_action(action, None);
}

fn on_modal_slide(arg: &str, fraction: f32, _: *mut c_void) {
    let mut parts = arg.splitn(4, '\x1f');
    let (Some(stick), Some(markers), Some(action)) = (parts.next(), parts.next(), parts.next()) else {
        return;
    };
    let markers: Vec<f64> = markers.split(',').filter_map(|marker| marker.parse().ok()).collect();
    if let Some(value) = slider_value(&markers, stick == "true", fraction) {
        dispatch_modal_action(action, Some(&value.to_string()));
    }
}

pub(super) fn on_modal_click(token: &str, _app: *mut c_void) {
    dispatch_modal_action(token, None);
}

fn on_modal_input(place: &'static str, value: &str) {
    if let Some(action) = input_action(place) {
        dispatch_modal_action(&action, Some(value));
    }
}

fn on_modal_switch(action: &str, checked: bool) {
    dispatch_modal_action(action, Some(if checked { "true" } else { "false" }));
}

fn on_select(option: &'static str) {
    let Some(pick) = pick(option) else {
        return;
    };
    match pick.owner {
        Some(owner) => {
            crate::bridge::tab_action(owner, &pick.action, Some(pick.value));
            crate::components::gpui::redraw_workspace();
        }
        None => dispatch_modal_action(&pick.action, Some(&pick.value)),
    }
}

fn dispatch_tab_action(token: &str, value: Option<String>) -> bool {
    let Some((owner, action)) = token.split_once('\x1f') else {
        return false;
    };
    crate::bridge::tab_action(owner, action, value);
    true
}

fn on_tab_click(token: &str, _app: *mut c_void) {
    if dispatch_tab_action(token, None) {
        crate::components::gpui::redraw_workspace();
    }
}

fn on_tab_button(token: &str) {
    if dispatch_tab_action(token, None) {
        crate::components::gpui::redraw_workspace();
    }
}

fn on_tab_input(place: &'static str, value: &str) {
    let token = TAB_INPUT_ACTIONS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(place)
        .cloned();
    if let Some(token) = token {
        let _ = dispatch_tab_action(&token, Some(value.to_owned()));
    }
}

fn on_tab_switch(token: &str, checked: bool) {
    if dispatch_tab_action(token, Some(if checked { "true" } else { "false" }.to_owned())) {
        crate::components::gpui::redraw_workspace();
    }
}

fn on_tab_slide(arg: &str, fraction: f32, _: *mut c_void) {
    let mut parts = arg.splitn(4, '\x1f');
    let (Some(stick), Some(markers), Some(owner), Some(action)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return;
    };
    let markers: Vec<f64> = markers.split(',').filter_map(|marker| marker.parse().ok()).collect();
    if let Some(value) = slider_value(&markers, stick == "true", fraction) {
        crate::bridge::tab_action(owner, action, Some(value.to_string()));
        crate::components::gpui::redraw_workspace();
    }
}

fn tab_token(owner: &'static str, action: &str) -> String {
    format!("{owner}\x1f{action}")
}

fn input_action(place: &str) -> Option<String> {
    INPUT_ACTIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(place)
        .cloned()
}

/// Start counting the nodes of a new render, so a repeated key gets the same occurrence as last time.
fn begin_render() {
    SEEN_THIS_RENDER.with_borrow_mut(HashMap::clear);
}

/// The place of the node of `kind` named `name`: the same place on every render of this modal, whatever is added
/// or removed around it. `None` once the modal has used up its places.
fn place(kind: PlaceKind, name: &str) -> Option<&'static str> {
    let base = format!("{}\x1f{name}", kind.name());
    let occurrence = SEEN_THIS_RENDER.with_borrow_mut(|seen| {
        let count = seen.entry(base.clone()).or_insert(0);
        *count += 1;
        *count - 1
    });
    let key = format!("{base}\x1f{occurrence}");
    let mut keys = PLACE_KEYS.lock().unwrap_or_else(|e| e.into_inner());
    let keys = keys.get_or_insert_with(HashMap::new);
    let index = match keys.get(&key) {
        Some(&index) => index,
        None if keys.len() < MOST_PLACES => {
            let index = keys.len();
            keys.insert(key, index);
            index
        }
        None => {
            if !PLACES_FULL_LOGGED.swap(true, Ordering::Relaxed) {
                crate::log(&format!(
                    "plugin modal: all {MOST_PLACES} places are taken, the {} {name:?} is left out",
                    kind.name()
                ));
            }
            return None;
        }
    };
    PLACE_IDS.get(index, || format!("{MODAL_PLACE_PREFIX}{index}"))
}

fn place_tab(owner: &'static str, kind: PlaceKind, name: &str) -> Option<&'static str> {
    let base = format!("{}\x1f{owner}\x1f{name}", kind.name());
    let occurrence = TAB_SEEN_THIS_RENDER.with_borrow_mut(|seen| {
        let count = seen.entry(base.clone()).or_insert(0);
        *count += 1;
        *count - 1
    });
    let key = format!("{base}\x1f{occurrence}");
    let mut keys = TAB_PLACE_KEYS.lock().unwrap_or_else(|error| error.into_inner());
    let keys = keys.get_or_insert_with(HashMap::new);
    let index = match keys.get(&key) {
        Some(&index) => index,
        None if keys.len() < MOST_PLACES => {
            let index = keys.len();
            keys.insert(key, index);
            index
        }
        None => {
            if !TAB_PLACES_FULL_LOGGED.swap(true, Ordering::Relaxed) {
                crate::log(&format!(
                    "plugin tab: all {MOST_PLACES} places are taken, the {} {name:?} is left out",
                    kind.name()
                ));
            }
            return None;
        }
    };
    TAB_PLACE_IDS.get(index, || format!("plugin-tab\x1f{index}"))
}

fn place_in(tab: Option<&'static str>, kind: PlaceKind, name: &str) -> Option<&'static str> {
    match tab {
        Some(owner) => place_tab(owner, kind, name),
        None => place(kind, name),
    }
}

pub(crate) fn clear_tab_places() {
    *TAB_PLACE_KEYS.lock().unwrap_or_else(|error| error.into_inner()) = None;
    TAB_INPUT_ACTIONS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clear();
    forget_text_inputs("plugin-tab\x1f");
}

/// The place of a button, where Close and Confirm always have one of their own.
fn button_place(kind: PlaceKind, name: &str, action: &str) -> Option<&'static str> {
    match action {
        CLOSE_ACTION => Some(CLOSE_PLACE),
        CONFIRM_ACTION => Some(CONFIRM_PLACE),
        _ => place(kind, name),
    }
}

fn input_place_in(tab: Option<&'static str>, id: &str, action: &str) -> Option<&'static str> {
    let place = place_in(tab, PlaceKind::Input, id)?;
    match tab {
        Some(owner) => {
            TAB_INPUT_ACTIONS
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(place, tab_token(owner, action));
        }
        None => {
            INPUT_ACTIONS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(place, action.to_owned());
        }
    }
    Some(place)
}

fn pick(option: &'static str) -> Option<SelectPick> {
    SELECT_PICKS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(option)
        .cloned()
}

fn select_option_in(place: &'static str, index: usize) -> Option<&'static str> {
    let mut slots = SELECT_SLOTS.lock().unwrap_or_else(|error| error.into_inner());
    let slot = match slots.iter().position(|&slot| slot == place) {
        Some(slot) => slot,
        None => {
            if slots.len() >= MOST_SELECTS {
                return None;
            }
            slots.push(place);
            slots.len() - 1
        }
    };
    drop(slots);
    SELECT_OPTION_IDS.get(slot * MOST_SELECT_OPTIONS + index, || {
        format!("modal-select\x1f{slot}\x1f{index}")
    })
}

fn select_choices<'a>(
    place: &'static str,
    options: &'a [Value],
    value: &str,
    tab: Option<&'static str>,
    action: &str,
) -> (Vec<Choice<'a>>, &'static str) {
    let mut current = "";
    let mut picks = SELECT_PICKS.lock().unwrap_or_else(|error| error.into_inner());
    let choices = options
        .iter()
        .take(MOST_SELECT_OPTIONS)
        .enumerate()
        .filter_map(|(index, option)| {
            let label = option["label"].as_str()?;
            let option_value = option["value"].as_str()?;
            let option_id = select_option_in(place, index)?;
            if option_value == value {
                current = option_id;
            }
            picks.insert(
                option_id,
                SelectPick {
                    owner: tab,
                    action: action.to_owned(),
                    value: option_value.to_owned(),
                },
            );
            Some(Choice {
                label,
                value: option_id,
                icon: None,
            })
        })
        .collect();
    (choices, current)
}

/// Forget the places, typed text and input actions of the modal that was open, so the next one starts afresh.
fn forget_places() {
    super::settings::tabs::plugins::mask_component_input();
    *PLACE_KEYS.lock().unwrap_or_else(|e| e.into_inner()) = None;
    forget_text_inputs(MODAL_PLACE_PREFIX);
    INPUT_ACTIONS.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

#[allow(clippy::too_many_arguments)]
fn modal_button(
    g: &Gpui,
    place: &'static str,
    action: &str,
    label: &str,
    variant: u8,
    size: u8,
    disabled: bool,
    icon: Option<&'static str>,
) -> Div {
    if disabled {
        g.button_for_with(g.div(), place, label, variant, size, true, on_noop_button)
    } else {
        g.button_for_icon_owned(g.div(), place, action, label, variant, size, icon, on_modal_button)
    }
}

#[allow(clippy::too_many_arguments)]
fn tab_button(
    g: &Gpui,
    place: &'static str,
    token: &str,
    label: &str,
    variant: u8,
    size: u8,
    disabled: bool,
    icon: Option<&'static str>,
) -> Div {
    if disabled {
        g.button_for_with(g.div(), place, label, variant, size, true, on_noop_button)
    } else {
        g.button_for_icon_owned(g.div(), place, token, label, variant, size, icon, on_tab_button)
    }
}

fn on_noop_button(_: &'static str) {}

fn emit_modal_close(closed: Option<ActivePluginModal>) {
    if let Some(ActivePluginModal {
        mode: ModalMode::Custom { id, owner } | ModalMode::ScrollableConfirm { id, owner },
        ..
    }) = closed
    {
        crate::bridge::dispatch_event("equicord:modal-close", json!({ "id": id, "owner": owner }));
    }
}

pub fn open_custom(id: u64, owner: String, title: String, size: Option<&str>, body: Value, footer: Vec<Value>) -> bool {
    let modal_size = parse_size(size);
    #[cfg(test)]
    OPENED.lock().unwrap_or_else(|e| e.into_inner()).push(body.clone());
    let shown_title = title.clone();
    let prev = ACTIVE_MODAL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(ActivePluginModal {
            mode: ModalMode::Custom { id, owner },
            title,
            size: modal_size,
            body,
            footer,
        });
    emit_modal_close(prev);
    Gpui::reset_scroll_boxes();
    forget_places();
    if !open_custom_view_modal(shown_title, modal_size, render_active_modal) {
        *ACTIVE_MODAL.lock().unwrap_or_else(|e| e.into_inner()) = None;
        return false;
    }
    true
}

#[cfg(test)]
pub(crate) static OPENED: Mutex<Vec<Value>> = Mutex::new(Vec::new());

fn format_timestamp_tags(text: &str, now: u64, local: fn(u64) -> [u16; 5]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("<t:") {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest.find('>') else { break };
        let (seconds, style) = rest[3..end].split_once(':').unwrap_or((&rest[3..end], "f"));
        let known = matches!(style, "t" | "T" | "d" | "D" | "f" | "F" | "s" | "S" | "R");
        let Some(seconds) = seconds.parse::<u64>().ok().filter(|&s| known && s < 253_402_300_800) else {
            out.push_str("<t:");
            rest = &rest[3..];
            continue;
        };
        let [year, month, day, hour, minute] = local(seconds);
        let hour12 = if hour % 12 == 0 { 12 } else { hour % 12 };
        let noon = if hour < 12 { "AM" } else { "PM" };
        let time = format!("{hour12}:{minute:02} {noon}");
        let short_date = format!("{month:02}/{day:02}/{year}");
        let long_date = format!("{} {day}, {year}", MONTHS[usize::from(month.clamp(1, 12)) - 1]);
        let formatted = match style {
            "t" => time,
            "T" => format!("{hour12}:{minute:02}:{:02} {noon}", seconds % 60),
            "d" => short_date,
            "D" => long_date,
            "f" => format!("{long_date} {time}"),
            "F" => {
                let shift = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4][usize::from(month.clamp(1, 12)) - 1];
                let year = usize::from(if month < 3 { year - 1 } else { year });
                let weekday = (year + year / 4 - year / 100 + year / 400 + shift + usize::from(day)) % 7;
                format!("{}, {long_date} {time}", WEEKDAYS[weekday])
            }
            "s" => format!("{short_date} {time}"),
            "S" => format!("{short_date} {hour12}:{minute:02}:{:02} {noon}", seconds % 60),
            _ => {
                let distance = seconds.abs_diff(now);
                let days = (distance + 43_200) / 86_400;
                let span = match distance {
                    0..45 => "a few seconds".to_owned(),
                    45..90 => "a minute".to_owned(),
                    90..2_700 => format!("{} minutes", (distance + 30) / 60),
                    2_700..5_400 => "an hour".to_owned(),
                    5_400..79_200 => format!("{} hours", (distance + 1_800) / 3_600),
                    79_200..129_600 => "a day".to_owned(),
                    129_600..2_246_400 => format!("{days} days"),
                    2_246_400..3_974_400 => "a month".to_owned(),
                    3_974_400..27_648_000 => format!("{} months", (days * 100 + 1_522) / 3_044),
                    27_648_000..47_347_200 => "a year".to_owned(),
                    _ => format!("{} years", (days * 100 + 18_262) / 36_525),
                };
                if seconds < now {
                    format!("{span} ago")
                } else {
                    format!("in {span}")
                }
            }
        };
        out.push_str(&formatted);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

pub fn update_custom(
    id: u64,
    owner: &str,
    title: Option<String>,
    size: Option<&str>,
    body: Option<Value>,
    footer: Option<Vec<Value>>,
) -> bool {
    let mut guard = ACTIVE_MODAL.lock().unwrap_or_else(|e| e.into_inner());
    let Some(active) = guard.as_mut() else {
        return false;
    };
    let matches = matches!(&active.mode, ModalMode::Custom { id: aid, owner: aowner } if *aid == id && aowner == owner);
    if !matches {
        return false;
    }
    if let Some(t) = title {
        active.title = t;
    }
    if let Some(s) = size {
        active.size = parse_size(Some(s));
    }
    if let Some(b) = body {
        active.body = b;
    }
    if let Some(f) = footer {
        active.footer = f;
    }
    let next_title = active.title.clone();
    let next_size = active.size;
    drop(guard);
    set_view_modal_meta(next_title, Some(next_size));
    let _ = redraw_view();
    true
}

pub fn close_custom(id: u64, owner: &str) -> bool {
    let should_close = {
        let guard = ACTIVE_MODAL.lock().unwrap_or_else(|e| e.into_inner());
        matches!(
            guard.as_ref().map(|m| &m.mode),
            Some(ModalMode::Custom { id: aid, owner: aowner }) if *aid == id && aowner == owner
        )
    };
    if !should_close {
        return false;
    }
    close_view_modal()
}

pub fn clear_owner(owner: &str) {
    let should_close = {
        let mut guard = ACTIVE_MODAL.lock().unwrap_or_else(|e| e.into_inner());
        let owned = matches!(
            guard.as_ref().map(|m| &m.mode),
            Some(ModalMode::Custom { owner: aowner, .. } | ModalMode::ScrollableConfirm { owner: aowner, .. })
                if aowner == owner
        );
        if owned {
            guard.take();
        }
        owned
    };
    if should_close {
        let _ = close_view_modal();
    }
}

pub fn open_scrollable_alert(title: String, message: String) -> bool {
    let lines: Vec<Value> = message
        .split('\n')
        .map(|line| {
            json!({
                "type": "text",
                "text": if line.is_empty() { " " } else { line },
                "size": 14,
                "color": "text",
            })
        })
        .collect();
    let body = json!({
        "type": "scroll",
        "id": "eq-alert-scroll",
        "maxHeight": 420,
        "gap": 4,
        "paddingY": 4,
        "children": lines,
    });
    let footer = vec![json!({
        "id": "eq-alert-close",
        "label": "Close",
        "variant": "primary",
        "action": CLOSE_ACTION,
    })];
    let shown_title = title.clone();
    let prev = ACTIVE_MODAL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(ActivePluginModal {
            mode: ModalMode::ScrollableAlert,
            title,
            size: MODAL_SIZE_LG,
            body,
            footer,
        });
    emit_modal_close(prev);
    Gpui::reset_scroll_boxes();
    forget_places();
    if !open_custom_view_modal(shown_title, MODAL_SIZE_LG, render_active_modal) {
        *ACTIVE_MODAL.lock().unwrap_or_else(|e| e.into_inner()) = None;
        return false;
    }
    true
}

pub fn open_scrollable_confirm(id: u64, owner: String, title: String, message: String, confirm_text: String) -> bool {
    let lines: Vec<Value> = message
        .split('\n')
        .map(|line| {
            json!({
                "type": "text",
                "text": if line.is_empty() { " " } else { line },
                "size": 14,
                "color": "text",
            })
        })
        .collect();
    let body = json!({
        "type": "scroll",
        "id": "eq-confirm-scroll",
        "maxHeight": 420,
        "gap": 4,
        "paddingY": 4,
        "children": lines,
    });
    let footer = vec![
        json!({
            "id": "eq-confirm-cancel",
            "label": "Cancel",
            "variant": "secondary",
            "action": CLOSE_ACTION,
        }),
        json!({
            "id": "eq-confirm-ok",
            "label": confirm_text,
            "variant": "primary",
            "action": CONFIRM_ACTION,
        }),
    ];
    let shown_title = title.clone();
    let prev = ACTIVE_MODAL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(ActivePluginModal {
            mode: ModalMode::ScrollableConfirm { id, owner },
            title,
            size: MODAL_SIZE_LG,
            body,
            footer,
        });
    emit_modal_close(prev);
    Gpui::reset_scroll_boxes();
    forget_places();
    if !open_custom_view_modal(shown_title, MODAL_SIZE_LG, render_active_modal) {
        *ACTIVE_MODAL.lock().unwrap_or_else(|e| e.into_inner()) = None;
        return false;
    }
    true
}

pub fn on_closed() {
    forget_places();
    let closed = ACTIVE_MODAL.lock().unwrap_or_else(|e| e.into_inner()).take();
    emit_modal_close(closed);
}

fn apply_box_style(g: &Gpui, mut div: Div, node: &Value, tab: Option<&'static str>) -> Div {
    let active = node["active"].as_bool() == Some(true);
    let hover = node["hover"].as_bool() == Some(true) || node["action"].as_str().is_some();

    div = g.style(div, |style| {
        if let Some(w) = node["width"].as_f64().filter(|&v| v > 0.0) {
            style.px::<1>(style.layout.size, w as f32);
        }
        if let Some(h) = node["height"].as_f64().filter(|&v| v > 0.0) {
            style.px::<1>(style.layout.size + 8, h as f32);
        }
        if let Some(mw) = node["minWidth"].as_f64().filter(|&v| v >= 0.0) {
            style.px::<1>(style.layout.min_size, mw as f32);
        }
        if let Some(mh) = node["minHeight"].as_f64().filter(|&v| v >= 0.0) {
            style.px::<1>(style.layout.min_size + 8, mh as f32);
        }
        if let Some(xw) = node["maxWidth"].as_f64().filter(|&v| v > 0.0) {
            style.px::<1>(style.layout.max_size, xw as f32);
        }
        if let Some(xh) = node["maxHeight"].as_f64().filter(|&v| v > 0.0) {
            style.px::<1>(style.layout.max_size + 8, xh as f32);
        }
        if let Some(grow) = node["flexGrow"].as_f64() {
            style.flex_grow(grow as f32);
            if grow > 0.0 && node["minWidth"].is_null() {
                style.px::<1>(style.layout.min_size, 0.0);
            }
        }
        if let Some(shrink) = node["flexShrink"].as_f64() {
            style.flex_shrink(shrink as f32);
        }
        if let Some(p) = node["padding"].as_f64() {
            style.px::<4>(style.layout.padding, p as f32);
        }
        if let Some(px) = node["paddingX"].as_f64() {
            style.px::<1>(style.layout.padding + 8, px as f32);
            style.px::<1>(style.layout.padding + 24, px as f32);
        }
        if let Some(py) = node["paddingY"].as_f64() {
            style.px::<1>(style.layout.padding, py as f32);
            style.px::<1>(style.layout.padding + 16, py as f32);
        }
        if let Some(r) = node["radius"].as_f64() {
            style.px::<4>(style.layout.corner_radii, r as f32);
        }
        if active {
            style.background(parse_color(node["activeBackground"].as_str(), ACTIVE_PILL));
        } else if let Some(bg) = node["background"].as_str() {
            style.background(parse_color(Some(bg), TRANSPARENT));
        }
        let border_all = node["border"].as_bool() == Some(true);
        let border_top = node["borderTop"].as_bool() == Some(true);
        let border_right = node["borderRight"].as_bool() == Some(true);
        let border_bottom = node["borderBottom"].as_bool() == Some(true);
        let border_left = node["borderLeft"].as_bool() == Some(true);
        if border_all || border_top || border_right || border_bottom || border_left {
            if border_all {
                style.px::<4>(style.layout.border_widths, 1.0);
            } else {
                if border_top {
                    style.px::<1>(style.layout.border_widths, 1.0);
                }
                if border_right {
                    style.px::<1>(style.layout.border_widths + 8, 1.0);
                }
                if border_bottom {
                    style.px::<1>(style.layout.border_widths + 16, 1.0);
                }
                if border_left {
                    style.px::<1>(style.layout.border_widths + 24, 1.0);
                }
            }
            style.put(style.layout.border_color, 1u32);
            style.put(
                style.layout.border_color + 4,
                parse_color(node["borderColor"].as_str(), DIVIDER),
            );
        }
        if node["overflowHidden"].as_bool() == Some(true) {
            style.put(style.layout.overflow, [2u8; 2]);
        }
    });

    if hover && !active {
        div = g.hover_background(div, HOVER_PILL);
    }
    if let Some(action) = node["action"].as_str().filter(|s| !s.is_empty()) {
        match tab {
            Some(owner) => {
                let token = tab_token(owner, action);
                div = g.attach_left_click_owned(div, &token, on_tab_click);
            }
            None => {
                div = g.attach_left_click_owned(div, action, on_modal_click);
            }
        }
    }
    div
}

fn json_spans<'a>(mut line: &'a str, remaining: &mut usize) -> impl Iterator<Item = (&'a str, [f32; 4])> {
    const SEPARATORS: &[char] = &['{', '}', '[', ']', ':', ',', ' ', '\t', '\r'];
    std::iter::from_fn(move || {
        let first = *line.as_bytes().first()?;
        if *remaining == 0 {
            return Some((std::mem::take(&mut line), TEXT));
        }
        *remaining -= 1;
        let (end, color) = match first {
            b'"' => {
                let mut escaped = false;
                let Some(end) = line.bytes().enumerate().skip(1).find_map(|(i, byte)| {
                    let close = !escaped && byte == b'"';
                    escaped = !escaped && byte == b'\\';
                    close.then_some(i + 1)
                }) else {
                    return Some((std::mem::take(&mut line), TEXT));
                };
                let key = line[end..].trim_start().starts_with(':');
                (end, if key { LINK } else { GREEN })
            }
            _ if line.starts_with(SEPARATORS) => {
                let rest = line.trim_start_matches(SEPARATORS);
                (line.len() - rest.len(), TEXT)
            }
            _ => {
                let end = line.find(|c| c == '"' || SEPARATORS.contains(&c)).unwrap_or(line.len());
                let color = match &line[..end] {
                    "true" | "false" | "null" => RED,
                    number if matches!(first, b'-' | b'0'..=b'9') && number.parse::<f64>().is_ok() => YELLOW,
                    _ => TEXT,
                };
                (end, color)
            }
        };
        let (span, rest) = line.split_at(end);
        line = rest;
        Some((span, color))
    })
}

fn render_node(g: &Gpui, node: &Value, depth: usize, tab: Option<&'static str>) -> Div {
    if depth >= MAX_NODE_DEPTH {
        return g.div();
    }
    let kind = node["type"].as_str().unwrap_or_default();
    match kind {
        "stack" => {
            let gap = node["gap"].as_f64().unwrap_or(6.0) as f32;
            let mut stack = g.stack(gap);
            if let Some(align) = node["align"].as_str() {
                let code = match align {
                    "center" => CENTER,
                    "end" => FLEX_END,
                    "stretch" => STRETCH,
                    _ => START,
                };
                stack = g.style(stack, |style| style.put(style.layout.align_items, code));
            }
            if let Some(justify) = node["justify"].as_str() {
                let code = match justify {
                    "between" => SPACE_BETWEEN,
                    "center" => CENTER,
                    "end" => FLEX_END,
                    _ => START,
                };
                stack = g.style(stack, |style| style.put(style.layout.justify_content, code));
            }
            stack = apply_box_style(g, stack, node, tab);
            for child in node["children"].as_array().into_iter().flatten() {
                stack = g.child(stack, render_node(g, child, depth + 1, tab));
            }
            stack
        }
        "row" => {
            let gap = node["gap"].as_f64().unwrap_or(8.0) as f32;
            let justify = match node["justify"].as_str() {
                Some("between") => SPACE_BETWEEN,
                Some("around") => SPACE_AROUND,
                Some("center") => CENTER,
                Some("end") => FLEX_END,
                _ => START,
            };
            let align = match node["align"].as_str() {
                Some("start") => START,
                Some("end") => FLEX_END,
                Some("stretch") => STRETCH,
                _ => CENTER,
            };
            let wrap = node["wrap"].as_bool().unwrap_or(false);
            let mut container = g.style(g.flex(g.div()), |style| {
                style.put(style.layout.align_items, align);
                style.put(style.layout.justify_content, justify);
                style.px::<2>(style.layout.gap, gap);
                if wrap {
                    style.put(style.layout.flex_wrap, 1u8);
                }
            });
            container = apply_box_style(g, container, node, tab);
            for child in node["children"].as_array().into_iter().flatten() {
                container = g.child(container, render_node(g, child, depth + 1, tab));
            }
            container
        }
        "scroll" => {
            let Some(id) = place_in(tab, PlaceKind::Scroll, node["id"].as_str().unwrap_or("main")) else {
                return g.div();
            };
            let gap = node["gap"].as_f64().unwrap_or(4.0) as f32;
            let mut inner = g.stack(gap);
            inner = g.style(inner, |style| {
                if let Some(p) = node["padding"].as_f64() {
                    style.px::<4>(style.layout.padding, p as f32);
                }
                if let Some(px) = node["paddingX"].as_f64() {
                    style.px::<1>(style.layout.padding + 8, px as f32);
                    style.px::<1>(style.layout.padding + 24, px as f32);
                }
                if let Some(py) = node["paddingY"].as_f64() {
                    style.px::<1>(style.layout.padding, py as f32);
                    style.px::<1>(style.layout.padding + 16, py as f32);
                }
            });
            for child in node["children"].as_array().into_iter().flatten() {
                inner = g.child(inner, render_node(g, child, depth + 1, tab));
            }
            let height = node["height"].as_f64().map(|v| v as f32);
            let max_height = node["maxHeight"].as_f64().map(|v| v as f32);
            let width = node["width"].as_f64().map(|v| v as f32);
            let grow = node["flexGrow"].as_f64().is_some_and(|v| v > 0.0);
            g.scroll_box(id, height, max_height, width, grow, inner)
        }
        "tabs" => {
            let active_id = node["active"].as_str().unwrap_or_default();
            let action_prefix = node["action"].as_str().unwrap_or("tab");
            let mut bar = g.style(g.flex(g.div()), |style| {
                style.put(style.layout.align_items, FLEX_END);
                style.put(style.layout.justify_content, SPACE_AROUND);
                style.px::<2>(style.layout.gap, 12.0);
                style.px::<1>(style.layout.border_widths + 16, 1.0);
                style.put(style.layout.border_color, 1u32);
                style.put(style.layout.border_color + 4, DIVIDER);
            });
            for item in node["items"].as_array().into_iter().flatten() {
                let item_id = item["id"].as_str().unwrap_or_default();
                let label = item["label"].as_str().unwrap_or(item_id);
                let is_active = item_id == active_id;
                let text_color = if is_active { BRAND } else { MUTED };
                let tab_text = g.text(label, 14.0, if is_active { 600.0 } else { 500.0 }, text_color);
                let indicator = g.style(g.div(), |style| {
                    style.px::<1>(style.layout.size, 56.0);
                    style.px::<1>(style.layout.size + 8, 2.5);
                    style.px::<4>(style.layout.corner_radii, 2.0);
                    style.background(if is_active { BRAND } else { TRANSPARENT });
                });
                let mut tab_div = g.style(g.stack(8.0), |style| {
                    style.put(style.layout.align_items, CENTER);
                    style.px::<1>(style.layout.padding, 4.0);
                    style.px::<1>(style.layout.padding + 8, 14.0);
                    style.px::<1>(style.layout.padding + 24, 14.0);
                    style.px::<4>(style.layout.corner_radii, 6.0);
                });
                tab_div = g.child(tab_div, tab_text);
                tab_div = g.child(tab_div, indicator);
                if !is_active {
                    tab_div = g.hover_background(tab_div, HOVER_PILL);
                }
                let action = format!("{action_prefix}:{item_id}");
                tab_div = match tab {
                    Some(owner) => {
                        let token = tab_token(owner, &action);
                        g.attach_left_click_owned(tab_div, &token, on_tab_click)
                    }
                    None => g.attach_left_click_owned(tab_div, &action, on_modal_click),
                };
                bar = g.child(bar, tab_div);
            }
            bar
        }
        "card" => {
            let gap = node["gap"].as_f64().unwrap_or(8.0) as f32;
            let padding = node["padding"].as_f64().unwrap_or(12.0) as f32;
            let bordered = node["bordered"].as_bool().unwrap_or(true);
            let mut container = g.card(gap, padding, SURFACE, bordered);
            container = apply_box_style(g, container, node, tab);
            for child in node["children"].as_array().into_iter().flatten() {
                container = g.child(container, render_node(g, child, depth + 1, tab));
            }
            container
        }
        "divider" => {
            if node["vertical"].as_bool() == Some(true) {
                g.style(g.div(), |style| {
                    style.px::<1>(style.layout.size, 1.0);
                    style.flex_shrink(0.0);
                    style.background(DIVIDER);
                    if let Some(h) = node["height"].as_f64().filter(|&v| v > 0.0) {
                        style.px::<1>(style.layout.size + 8, h as f32);
                    }
                })
            } else {
                g.divider()
            }
        }
        "plugin_card" => {
            let name = node["name"].as_str().unwrap_or_default();
            super::settings::tabs::plugins::new_plugin_card(g, name, node["isNew"].as_bool().unwrap_or(false))
        }
        "plugin_settings" => {
            let name = node["name"].as_str().unwrap_or_default();
            super::settings::tabs::plugins::modal(g, name)
        }
        "checkbox" => {
            let checked = node["value"].as_bool() == Some(true);
            let box_div = g.style(g.flex(g.div()), |style| {
                style.px::<2>(style.layout.size, 20.0);
                style.px::<4>(style.layout.corner_radii, 5.0);
                style.put(style.layout.align_items, CENTER);
                style.put(style.layout.justify_content, CENTER);
                style.flex_shrink(0.0);
                if checked {
                    style.background(BRAND);
                } else {
                    style.border_with_color(MUTED);
                }
            });
            let box_div = if checked {
                g.child(box_div, g.hover_icon("icons/CheckmarkLargeBold.svg", 13.0, TEXT, TEXT))
            } else {
                box_div
            };
            let label = g.text(node["label"].as_str().unwrap_or_default(), 13.0, 500.0, TEXT);
            let row = g.style(g.flex(g.div()), |style| {
                style.put(style.layout.align_items, CENTER);
                style.px::<2>(style.layout.gap, 8.0);
            });
            let row = g.child(g.child(row, box_div), label);
            let action = node["action"].as_str().unwrap_or_default();
            match tab {
                Some(owner) => {
                    let token = tab_token(owner, action);
                    g.attach_left_click_owned(row, &token, on_tab_click)
                }
                None => g.attach_left_click_owned(row, action, on_modal_click),
            }
        }
        "heading" => {
            let title = node["title"].as_str().unwrap_or_default();
            let mut box_div = g.child(g.stack(4.0), g.text(title, 15.0, 700.0, TEXT));
            if let Some(desc) = node["description"].as_str().filter(|s| !s.is_empty()) {
                box_div = g.child(box_div, g.text(desc, 13.0, 0.0, MUTED));
            }
            box_div
        }
        "text" => {
            let text = node["text"].as_str().unwrap_or_default();
            let size = node["size"].as_f64().unwrap_or(14.0) as f32;
            let weight = node["weight"].as_f64().unwrap_or(0.0) as f32;
            let color = parse_color(node["color"].as_str(), TEXT);
            let label = g.text(text, size, weight, color);
            let width = node["width"].as_f64().filter(|&w| w > 0.0);
            let grow = node["flexGrow"].as_f64().is_some_and(|v| v > 0.0);
            if width.is_some() || grow {
                let wrap = g.style(g.div(), |style| {
                    if let Some(w) = width {
                        style.px::<1>(style.layout.size, w as f32);
                        style.flex_shrink(0.0);
                    }
                    if grow {
                        style.flex_grow(1.0);
                        style.px::<1>(style.layout.min_size, 0.0);
                    }
                    style.put(style.layout.overflow, [2u8; 2]);
                });
                g.child(wrap, label)
            } else {
                label
            }
        }
        "dot" => {
            let size = node["size"].as_f64().unwrap_or(12.0) as f32;
            let color = parse_color(node["color"].as_str(), MUTED);
            g.style(g.div(), |style| {
                style.px::<2>(style.layout.size, size);
                style.px::<4>(style.layout.corner_radii, size * 0.5);
                style.flex_shrink(0.0);
                style.background(color);
            })
        }
        "badge" => {
            let text = node["text"].as_str().unwrap_or_default();
            let fg = parse_color(node["color"].as_str(), TEXT);
            let bg = parse_color(node["bg"].as_str(), ACTIVE_PILL);
            let pill = g.style(g.flex(g.div()), |style| {
                style.put(style.layout.align_items, CENTER);
                style.px::<1>(style.layout.padding, 2.0);
                style.px::<1>(style.layout.padding + 16, 2.0);
                style.px::<1>(style.layout.padding + 8, 8.0);
                style.px::<1>(style.layout.padding + 24, 8.0);
                style.px::<4>(style.layout.corner_radii, 10.0);
                style.flex_shrink(0.0);
                style.background(bg);
            });
            g.child(pill, g.text(text, 12.0, 500.0, fg))
        }
        "user_mention" => {
            let id = node["userId"].as_str().unwrap_or_default();
            let name = node["name"].as_str().filter(|s| !s.is_empty()).unwrap_or(id);
            if let Ok(user) = id.parse()
                && crate::plugin_api::extensions::is_snowflake(user)
                && let Some(place) = place(PlaceKind::Button, id)
                && let Some(mention) = g.user_mention(place, name, user)
            {
                return mention;
            }
            g.text(name, 14.0, 600.0, TEXT)
        }
        "avatar" => {
            let uid: u64 = node["userId"].as_str().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            let name = node["name"].as_str().unwrap_or("?");
            let px = node["size"].as_f64().unwrap_or(36.0) as f32;
            let mana_size: u8 = if px <= 18.0 {
                0
            } else if px <= 22.0 {
                1
            } else if px <= 28.0 {
                2
            } else if px <= 36.0 {
                3
            } else {
                4
            };
            if uid != 0
                && let Some(av) = g.native_avatar(uid, name, mana_size)
            {
                return g.style(av, |style| style.flex_shrink(0.0));
            }
            // Fallback circular initial badge when user is not cached in Phoenix's user store.
            let initial = name
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_else(|| "?".to_owned());
            let bg = parse_color(node["fallbackColor"].as_str(), BRAND);
            let circle = g.style(g.flex(g.div()), |style| {
                style.put(style.layout.align_items, CENTER);
                style.put(style.layout.justify_content, CENTER);
                style.px::<2>(style.layout.size, px);
                style.px::<4>(style.layout.corner_radii, px * 0.5);
                style.flex_shrink(0.0);
                style.background(bg);
            });
            g.child(circle, g.text(&initial, (px * 0.44).max(10.0), 700.0, TEXT))
        }
        "perm_icon" => {
            let allowed = node["state"].as_str() != Some("denied");
            let (icon_path, color) = if allowed {
                ("icons/CheckmarkLargeBold.svg", GREEN)
            } else {
                ("icons/XLarge.svg", RED)
            };
            let box_div = g.style(g.flex(g.div()), |style| {
                style.put(style.layout.align_items, CENTER);
                style.put(style.layout.justify_content, CENTER);
                style.px::<2>(style.layout.size, 24.0);
                style.px::<4>(style.layout.corner_radii, 4.0);
                style.px::<4>(style.layout.border_widths, 1.0);
                style.put(style.layout.border_color, 1u32);
                style.put(style.layout.border_color + 4, PERM_BOX_BORDER);
                style.flex_shrink(0.0);
                style.background(PERM_BOX_BG);
            });
            g.child(box_div, g.hover_icon(icon_path, 14.0, color, color))
        }
        "info_icon" => {
            let tooltip = node["tooltip"].as_str().unwrap_or_default();
            let name = node["id"].as_str().unwrap_or(tooltip);
            if let (false, Some(id)) = (tooltip.is_empty(), place_in(tab, PlaceKind::Info, name)) {
                g.slot_icon_button(
                    id,
                    tooltip,
                    "icons/CircleInformation.svg",
                    22.0,
                    16.0,
                    11.0,
                    MUTED,
                    TEXT,
                    None,
                    on_noop_button,
                )
            } else {
                g.hover_icon("icons/CircleInformation.svg", 16.0, MUTED, TEXT)
            }
        }
        "icon" => {
            if let Some(icon_path) = g.valid_icon(node) {
                let size = node["size"].as_f64().unwrap_or(16.0) as f32;
                let color = parse_color(node["color"].as_str(), MUTED);
                g.hover_icon(icon_path, size, color, color)
            } else {
                g.div()
            }
        }
        "image" => {
            let src = node["src"].as_str().unwrap_or_default();
            let size = node["size"].as_f64().unwrap_or(48.0) as f32;
            let radius = node["radius"].as_f64().unwrap_or(8.0) as f32;
            let width = node["width"].as_f64().filter(|&w| w > 0.0).map(|w| w as f32);
            let height = node["height"].as_f64().filter(|&h| h > 0.0).map(|h| h as f32);
            match (src.is_empty(), width, height) {
                (true, ..) => g.div(),
                (false, Some(width), Some(height)) => g.wide_image(src, width, height),
                (false, None, Some(height)) => g.animated_cover_fill_width(src, height, radius, 0),
                (false, ..) => g.rounded_image_with_radius(src, size, radius),
            }
        }
        "code" => {
            let size = node["size"].as_f64().unwrap_or(13.0) as f32;
            let mut block = g.style(g.stack(0.0), |style| {
                style.px::<4>(style.layout.padding, 8.0);
                style.px::<4>(style.layout.corner_radii, 4.0);
                style.border_with_color(DIVIDER);
                style.background(CODE_BACKGROUND);
                if let Some(family) = style.layout.font_family {
                    style.put(family, SharedString::new(CODE_FONT));
                }
            });
            let text = node["text"].as_str().unwrap_or_default();
            let text = &text[..text.floor_char_boundary(MOST_CODE_BYTES)];
            let mut remaining = if node["language"] == "json" { MOST_CODE_SPANS } else { 0 };
            for line in text.split('\n').take(MOST_CODE_LINES) {
                let line = line.strip_suffix('\r').unwrap_or(line);
                if remaining == 0 || line.is_empty() {
                    block = g.child(block, g.text(if line.is_empty() { " " } else { line }, size, 0.0, TEXT));
                    continue;
                }
                let mut row = g.flex(g.div());
                for (span, color) in json_spans(line, &mut remaining) {
                    row = g.child(row, g.text(span, size, 0.0, color));
                }
                block = g.child(block, row);
            }
            block
        }
        "markdown" => {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let text = format_timestamp_tags(
                node["text"].as_str().unwrap_or_default(),
                now,
                super::settings::tabs::equicord::local_time,
            );
            let size = node["size"].as_f64().unwrap_or(14.0) as f32;
            let weight = node["weight"].as_f64().unwrap_or(0.0) as f32;
            let color = parse_color(node["color"].as_str(), TEXT);
            let mut lines = g.stack(0.0);
            for line in text.lines() {
                lines = g.child(
                    lines,
                    g.text(if line.is_empty() { " " } else { line }, size, weight, color),
                );
            }
            lines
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
            let action = node["action"].as_str().unwrap_or("input");
            let value = node["value"].as_str().unwrap_or_default();
            let placeholder =
                interned_placeholder(node["placeholder"].as_str().unwrap_or_default()).unwrap_or_default();
            let id = node["id"].as_str().filter(|id| !id.is_empty()).unwrap_or(action);
            let Some(place) = input_place_in(tab, id, action) else {
                return g.text(value, 13.0, 0.0, MUTED);
            };
            let holder = || {
                g.style(g.div(), |style| {
                    style.flex_grow(1.0);
                })
            };
            let edited: fn(&'static str, &str) = match tab {
                Some(_) => on_tab_input,
                None => on_modal_input,
            };
            (node["multiline"] == true)
                .then(|| g.text_area(holder, place, value, placeholder, edited))
                .flatten()
                .or_else(|| g.text_input(holder, place, value, placeholder, edited))
                .unwrap_or_else(|| g.text(value, 13.0, 0.0, MUTED))
        }
        "select" => {
            let action = node["action"].as_str().unwrap_or("select");
            let id = node["id"].as_str().filter(|id| !id.is_empty()).unwrap_or(action);
            let value = node["value"].as_str().unwrap_or_default();
            let Some(place) = place_in(tab, PlaceKind::Select, id) else {
                return g.text(value, 13.0, 0.0, MUTED);
            };
            let options = node["options"].as_array().map_or(&[][..], Vec::as_slice);
            let (choices, current) = select_choices(place, options, value, tab, action);
            let disabled = node["disabled"].as_bool().unwrap_or(false);
            let select = g.select(place, &choices, current, disabled, on_select);
            if node["grow"].as_bool().unwrap_or(false) {
                let holder = g.style(g.div(), |style| style.flex_grow(1.0));
                g.child(holder, select)
            } else {
                select
            }
        }
        "switch" => {
            let action = node["action"].as_str().unwrap_or("toggle");
            let name = node["id"].as_str().filter(|id| !id.is_empty()).unwrap_or(action);
            let Some(place) = place_in(tab, PlaceKind::Switch, name) else {
                return g.div();
            };
            let label = node["label"].as_str().unwrap_or_default();
            let description = node["description"].as_str().unwrap_or_default();
            let checked = node["value"].as_bool().unwrap_or(false);
            let disabled = node["disabled"].as_bool().unwrap_or(false);
            match tab {
                Some(owner) => g.switch_with_action(
                    place,
                    label,
                    description,
                    checked,
                    disabled,
                    SwitchAction::owned(&tab_token(owner, action), on_tab_switch),
                ),
                None => g.switch_with_action(
                    place,
                    label,
                    description,
                    checked,
                    disabled,
                    SwitchAction::owned(action, on_modal_switch),
                ),
            }
        }
        "slider" => {
            let action = node["action"].as_str().unwrap_or("slider");
            let id = node["id"].as_str().filter(|id| !id.is_empty()).unwrap_or(action);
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
            let arg = match tab {
                Some(owner) => format!(
                    "{}\x1f{}\x1f{owner}\x1f{action}",
                    node["stickToMarkers"] != false,
                    joined.join(",")
                ),
                None => format!(
                    "{}\x1f{}\x1f{action}\x1f{id}",
                    node["stickToMarkers"] != false,
                    joined.join(",")
                ),
            };
            let changed: fn(&str, f32, *mut c_void) = match tab {
                Some(_) => on_tab_slide,
                None => on_modal_slide,
            };
            g.slider(value as f32, &marks, disabled, &value.to_string(), &arg, changed)
        }
        "color" => {
            let value = node["value"].as_str().unwrap_or_default();
            let swatch = g.style(g.div(), |style| {
                style.px::<2>(style.layout.size, 32.0);
                style.px::<4>(style.layout.corner_radii, 4.0);
                style.flex_shrink(0.0);
                style.border();
                style.background(parse_color(Some(value), TRANSPARENT));
            });
            let mut input = node.clone();
            input["type"] = "input".into();
            let row = g.style(g.flex(g.div()), |style| {
                style.put(style.layout.align_items, CENTER);
                style.px::<2>(style.layout.gap, 8.0);
            });
            g.child(g.child(row, swatch), render_node(g, &input, depth + 1, tab))
        }
        "button" => {
            let action = node["action"].as_str().unwrap_or("click");
            let name = node["id"].as_str().unwrap_or(action);
            let Some(place) = (match tab {
                Some(_) => place_in(tab, PlaceKind::Button, name),
                None => button_place(PlaceKind::Button, name, action),
            }) else {
                return g.div();
            };
            let label = node["label"].as_str().unwrap_or_default();
            let variant = parse_variant(node["variant"].as_str());
            let size = match node["size"].as_str() {
                Some("small") => SMALL,
                _ => MEDIUM,
            };
            let disabled = node["disabled"].as_bool().unwrap_or(false);
            let icon = g.valid_icon(node);
            match tab {
                Some(owner) => {
                    let token = tab_token(owner, action);
                    tab_button(g, place, &token, label, variant, size, disabled, icon)
                }
                None => {
                    if let Some((image, box_size)) = g.button_image(node, 28.0) {
                        let tooltip = node["tooltip"].as_str().unwrap_or(label);
                        let (_, _, bg) = Gpui::slot_icon_colors(node);
                        return g.slot_glyph_button_owned(
                            place,
                            action,
                            tooltip,
                            image,
                            box_size,
                            4.0,
                            bg,
                            on_modal_button,
                        );
                    }
                    modal_button(g, place, action, label, variant, size, disabled, icon)
                }
            }
        }
        _ => g.div(),
    }
}

pub(crate) fn render_plugin_node(g: &Gpui, owner: &'static str, node: &Value) -> Div {
    TAB_SEEN_THIS_RENDER.with_borrow_mut(HashMap::clear);
    render_node(g, node, 0, Some(owner))
}

fn render_active_modal(g: &Gpui, _title: &str) -> Div {
    let snapshot = ACTIVE_MODAL.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let Some(modal) = snapshot else {
        return g.div();
    };
    begin_render();
    let min_width: Option<f32> = match modal.size {
        MODAL_SIZE_XL => Some(740.0),
        MODAL_SIZE_LG => Some(620.0),
        MODAL_SIZE_MD => Some(440.0),
        _ => None,
    };

    let mut root = g.stack(12.0);
    if let Some(width) = modal.body["width"]
        .as_f64()
        .filter(|&width| width.is_finite() && width > 0.0)
    {
        root = g.style(root, |style| {
            style.px::<1>(style.layout.size, width as f32);
            style.px::<1>(style.layout.min_size, 0.0);
        });
    } else if let Some(mw) = min_width {
        root = g.style(root, |style| {
            style.px::<1>(style.layout.min_size, mw);
        });
    }

    let body_div = render_node(g, &modal.body, 0, None);
    root = g.child(root, body_div);

    if !modal.footer.is_empty() {
        let mut footer = g.style(g.flex(g.div()), |style| {
            style.put(style.layout.align_items, CENTER);
            style.put(style.layout.justify_content, FLEX_END);
            style.px::<2>(style.layout.gap, 10.0);
            style.px::<1>(style.layout.padding, 10.0);
            style.px::<1>(style.layout.border_widths, 1.0);
            style.put(style.layout.border_color, 1u32);
            style.put(style.layout.border_color + 4, DIVIDER);
        });
        for btn in &modal.footer {
            let action = btn["action"].as_str().unwrap_or("click");
            let name = btn["id"].as_str().unwrap_or(action);
            let Some(place) = button_place(PlaceKind::Footer, name, action) else {
                continue;
            };
            let label = btn["label"].as_str().unwrap_or_default();
            let variant = parse_variant(btn["variant"].as_str());
            let disabled = btn["disabled"].as_bool().unwrap_or(false);
            let el = modal_button(g, place, action, label, variant, MEDIUM, disabled, g.valid_icon(btn));
            footer = g.child(footer, el);
        }
        root = g.child(root, footer);
    }

    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_colors_keep_indentation_escapes_and_number_spelling() {
        let mut remaining = MOST_CODE_SPANS;
        let line = "\t  \"a\\\"b\" : [\"雪\\\\\", -1.20e+3, true, false, null]  ";
        assert_eq!(
            json_spans(line, &mut remaining).collect::<Vec<_>>(),
            [
                ("\t  ", TEXT),
                ("\"a\\\"b\"", LINK),
                (" : [", TEXT),
                ("\"雪\\\\\"", GREEN),
                (", ", TEXT),
                ("-1.20e+3", YELLOW),
                (", ", TEXT),
                ("true", RED),
                (", ", TEXT),
                ("false", RED),
                (", ", TEXT),
                ("null", RED),
                ("]  ", TEXT),
            ]
        );
    }

    #[test]
    fn exhausted_json_budget_leaves_the_rest_of_the_block_plain() {
        let mut remaining = 1;
        assert_eq!(
            json_spans("1, 2", &mut remaining).collect::<Vec<_>>(),
            [("1", YELLOW), (", 2", TEXT)]
        );
        assert_eq!(json_spans("true", &mut remaining).next(), Some(("true", TEXT)));
    }

    #[test]
    fn unfinished_json_strings_stay_plain() {
        assert_eq!(json_spans("\"雪\\", &mut 10).next(), Some(("\"雪\\", TEXT)));
    }

    static MODAL: Mutex<()> = Mutex::new(());

    #[test]
    fn an_input_keeps_its_place_and_action_when_a_node_is_added_before_it() {
        let _modal = MODAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_places();
        begin_render();
        let a = input_place_in(None, "a", "save a").unwrap();
        let b = input_place_in(None, "b", "save b").unwrap();
        begin_render();
        let button = button_place(PlaceKind::Button, "nobody", "click").unwrap();
        assert_eq!(input_place_in(None, "a", "save a"), Some(a));
        assert_eq!(input_place_in(None, "b", "save b"), Some(b));
        assert!(![a, b].contains(&button));
        assert_eq!(input_action(a).as_deref(), Some("save a"));
    }

    #[test]
    fn close_and_confirm_keep_a_place_after_the_places_run_out() {
        let _modal = MODAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_places();
        begin_render();
        for index in 0..MOST_PLACES {
            assert!(place(PlaceKind::Button, &index.to_string()).is_some());
        }
        assert_eq!(place(PlaceKind::Button, "nobody"), None);
        assert_eq!(
            button_place(PlaceKind::Footer, "cancel", CLOSE_ACTION),
            Some(CLOSE_PLACE)
        );
        assert_eq!(
            button_place(PlaceKind::Footer, "ok", CONFIRM_ACTION),
            Some(CONFIRM_PLACE)
        );
        forget_places();
    }

    #[test]
    fn timestamp_tags_render_in_every_discord_style() {
        fn utc(seconds: u64) -> [u16; 5] {
            assert_eq!(seconds, 1_798_000_000);
            [2026, 12, 23, 4, 26]
        }
        let now = 1_798_000_000 - 7_200;
        let styles = ["t", "T", "d", "D", "f", "F", "s", "S", "R"]
            .map(|style| format_timestamp_tags(&format!("<t:1798000000:{style}>"), now, utc));
        assert_eq!(
            styles,
            [
                "4:26 AM",
                "4:26:40 AM",
                "12/23/2026",
                "December 23, 2026",
                "December 23, 2026 4:26 AM",
                "Wednesday, December 23, 2026 4:26 AM",
                "12/23/2026 4:26 AM",
                "12/23/2026 4:26:40 AM",
                "in 2 hours",
            ]
        );
        assert_eq!(
            format_timestamp_tags("at <t:1798000000> ok", now, utc),
            "at December 23, 2026 4:26 AM ok"
        );
        for (now, relative) in [
            (1_798_000_000 + 10, "a few seconds ago"),
            (1_798_000_000 + 60, "a minute ago"),
            (1_798_000_000 + 600, "10 minutes ago"),
            (1_798_000_000 - 100_000, "in a day"),
            (1_798_000_000 - 864_000, "in 10 days"),
            (1_798_000_000 - 15_552_000, "in 6 months"),
            (1_798_000_000 - 157_680_000, "in 5 years"),
        ] {
            assert_eq!(format_timestamp_tags("<t:1798000000:R>", now, utc), relative);
        }
    }

    #[test]
    fn text_that_is_not_a_timestamp_tag_is_left_as_written() {
        fn never(_: u64) -> [u16; 5] {
            panic!("no tag should be formatted");
        }
        for text in [
            "<t:abc>",
            "<t:12:x>",
            "<t:1",
            "<t:99999999999999999999>",
            "a < b",
            "<t:<t:",
        ] {
            assert_eq!(format_timestamp_tags(text, 0, never), text);
        }
    }

    #[test]
    fn opening_a_second_modal_forgets_the_first_modals_fields() {
        let _modal = MODAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_places();
        begin_render();
        let a = input_place_in(None, "a", "save a").unwrap();
        super::super::gpui::remember_text_input(a);
        open_custom(2, "nobody".to_owned(), "Second".to_owned(), None, json!({}), Vec::new());
        assert!(!super::super::gpui::has_text_input(a));
        assert_eq!(input_action(a), None);
    }

    #[test]
    fn a_select_keeps_its_place_and_options_when_a_node_is_added_before_it() {
        let _modal = MODAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_places();
        let options = [
            json!({ "label": "English", "value": "en" }),
            json!({ "label": "Spanish", "value": "es" }),
        ];
        begin_render();
        let place = place_in(None, PlaceKind::Select, "tr-sentOutput").unwrap();
        let (choices, current) = select_choices(place, &options, "es", None, "sentOutput");
        assert_eq!(current, choices[1].value);
        assert_eq!(choices[0].label, "English");
        assert_eq!(
            pick(choices[1].value).map(|pick| (pick.action, pick.value, pick.owner)),
            Some(("sentOutput".to_owned(), "es".to_owned(), None))
        );
        begin_render();
        let button = button_place(PlaceKind::Button, "nobody", "click").unwrap();
        assert_eq!(place_in(None, PlaceKind::Select, "tr-sentOutput"), Some(place));
        let (again, current_again) = select_choices(place, &options, "en", None, "sentOutput");
        let option_ids = |choices: &[Choice]| choices.iter().map(|choice| choice.value).collect::<Vec<_>>();
        assert_eq!(option_ids(&again), option_ids(&choices));
        assert_eq!(current_again, again[0].value);
        assert!(![choices[0].value, choices[1].value].contains(&button));
        assert_eq!(pick(again[1].value).map(|pick| pick.value), Some("es".to_owned()));
    }

    #[test]
    fn a_select_in_a_tab_and_in_a_modal_get_places_of_their_own() {
        let _modal = MODAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_places();
        let options = [json!({ "label": "Auto", "value": "auto" })];
        let modal_place = place_in(None, PlaceKind::Select, "tr-source").unwrap();
        let tab_place = place_in(Some("Translate"), PlaceKind::Select, "tr-source").unwrap();
        let (modal, _) = select_choices(modal_place, &options, "auto", None, "receivedInput");
        let (tab, _) = select_choices(tab_place, &options, "auto", Some("Translate"), "receivedInput");
        assert_ne!(modal[0].value, tab[0].value);
        assert_eq!(pick(modal[0].value).unwrap().owner, None);
        assert_eq!(pick(tab[0].value).unwrap().owner, Some("Translate"));
    }

    #[test]
    fn a_switch_keeps_its_place_and_carries_its_action_token() {
        let _modal = MODAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_places();
        begin_render();
        let place = place_in(None, PlaceKind::Switch, "tr-auto").unwrap();
        begin_render();
        let button = button_place(PlaceKind::Button, "tr-auto", "click").unwrap();
        assert_eq!(place_in(None, PlaceKind::Switch, "tr-auto"), Some(place));
        assert_ne!(place, button);
        let action = SwitchAction::owned("autoTranslate", on_modal_switch);
        assert_eq!(action.text(), "autoTranslate");
        action.release();
        let token = tab_token("Translate", "autoTranslate");
        assert_eq!(token, "Translate\x1fautoTranslate");
        let tab = SwitchAction::owned(&token, on_tab_switch);
        assert_eq!(tab.text(), token);
        tab.release();
    }
}
