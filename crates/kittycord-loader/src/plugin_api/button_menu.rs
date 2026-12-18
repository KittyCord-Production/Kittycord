use core::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use crate::components::gpui::{Div, Gpui, MenuMark, Places};
use crate::plugin_api::extensions::{self, ExtensionEntry};

const WIDTH: f32 = 220.0;
const GAP: f32 = 8.0;
const MOST_ROWS: usize = 64;
const ROW_PREFIX: &str = "button_menu\x1f";

/// One id per row position. Menu rows stay in keyboard navigation after the menu is gone, so their click argument
/// has to be static, and the row it names is looked up in the menu last drawn when it is clicked.
static ROWS: Places<MOST_ROWS> = Places::new();
static ROWS_FULL_LOGGED: AtomicBool = AtomicBool::new(false);
static DRAWN: Mutex<Option<Drawn>> = Mutex::new(None);

/// The menu last drawn: whose it is, and the item id of each row by position (`None` for a row with no click).
struct Drawn {
    slot: String,
    target: String,
    owner: String,
    id: String,
    rows: Vec<Option<String>>,
}

fn drawn() -> std::sync::MutexGuard<'static, Option<Drawn>> {
    DRAWN.lock().unwrap_or_else(|err| err.into_inner())
}

fn record_drawn(entry: &ExtensionEntry, rows: Vec<Option<String>>) {
    *drawn() = Some(Drawn {
        slot: entry.slot.clone(),
        target: entry.target.clone(),
        owner: entry.owner.clone(),
        id: entry.id.clone(),
        rows,
    });
}

fn row_id(index: usize) -> Option<&'static str> {
    ROWS.get(index, || format!("{ROW_PREFIX}{index}"))
}

#[derive(Clone, Copy)]
pub enum Placement {
    Above(f32),
    Below(f32),
    Right(f32),
}

pub fn attach(g: &Gpui, cell: Div, entry: &ExtensionEntry, placement: Placement) -> Div {
    let Some(items) = entry.meta["menu"].as_array().filter(|items| !items.is_empty()) else {
        return cell;
    };
    g.begin_menu_navigation();
    let mut panel = g.menu_panel(WIDTH);
    let mut rows = Vec::with_capacity(items.len().min(MOST_ROWS));
    for (index, item) in items.iter().enumerate() {
        let Some(item_id) = item["id"].as_str() else {
            continue;
        };
        let label = item["label"].as_str().unwrap_or(item_id);
        let mark = item["checked"].as_bool().map_or(MenuMark::None, MenuMark::Checkbox);
        let row = if item["disabled"].as_bool() == Some(true) {
            rows.push(None);
            g.disabled_menu_row(label, mark)
        } else if let Some(id) = row_id(index) {
            rows.resize(index, None);
            rows.push(Some(item_id.to_owned()));
            g.menu_row(id, label, mark, false, on_item)
        } else {
            if !ROWS_FULL_LOGGED.swap(true, Ordering::Relaxed) {
                crate::log(&format!(
                    "button_menu: the {} menu {} has more rows than its {MOST_ROWS} places, the rest are left out",
                    entry.owner, entry.id
                ));
            }
            break;
        };
        panel = g.child(panel, row);
    }
    record_drawn(entry, rows);
    let layer = g.style(panel, |style| {
        style.put(style.layout.position, 1u8);
        match placement {
            Placement::Above(height) => {
                style.px::<1>(style.layout.inset + 16, height + GAP);
                style.px::<1>(style.layout.inset + 24, 0.0);
            }
            Placement::Below(height) => {
                style.px::<1>(style.layout.inset, height + GAP);
                style.px::<1>(style.layout.inset + 8, 0.0);
            }
            Placement::Right(width) => {
                style.px::<1>(style.layout.inset, 0.0);
                style.px::<1>(style.layout.inset + 24, width + GAP);
            }
        }
    });
    g.deferred_overlay(cell, layer, Some(dismiss))
}

fn on_item(row: &'static str) {
    let Some(index) = row
        .strip_prefix(ROW_PREFIX)
        .and_then(|index| index.parse::<usize>().ok())
    else {
        return;
    };
    let Some((slot, target, owner, id, drawn_item)) = drawn().as_ref().and_then(|menu| {
        Some((
            menu.slot.clone(),
            menu.target.clone(),
            menu.owner.clone(),
            menu.id.clone(),
            menu.rows.get(index)?.clone()?,
        ))
    }) else {
        return;
    };
    let Some(entry) = extensions::all_entries()
        .into_iter()
        .find(|entry| entry.slot == slot && entry.target == target && entry.owner == owner && entry.id == id)
    else {
        return;
    };
    let (slot, target, owner, id) = (&entry.slot, &entry.target, &entry.owner, &entry.id);
    let Some(mut items) = entry.meta["menu"].as_array().cloned() else {
        return;
    };
    let Some(item) = items
        .get_mut(index)
        .filter(|item| item["disabled"].as_bool() != Some(true))
    else {
        return;
    };
    let Some(item_id) = item["id"].as_str().map(str::to_owned) else {
        return;
    };
    if item_id != drawn_item {
        return crate::log(&format!(
            "button_menu: row {index} of the {owner} menu {id} changed from {drawn_item} to {item_id} since it was drawn, the click is left alone"
        ));
    }
    let open = match item["checked"].as_bool() {
        Some(checked) => {
            item["checked"] = json!(!checked);
            true
        }
        None => item["dontCloseOnAction"].as_bool() == Some(true),
    };
    let menu = if open { Value::Array(items) } else { Value::Null };
    extensions::update(owner, slot, target, id, json!({ "menu": menu }));
    crate::bridge::dispatch_event(
        "equicord:extension-menu",
        json!({ "slot": slot, "target": target, "owner": owner, "id": id, "item": item_id, "open": open }),
    );
}

fn dismiss(app: *mut c_void) {
    *drawn() = None;
    for entry in extensions::all_entries() {
        if entry.meta["menu"].is_array() {
            extensions::update(
                &entry.owner,
                &entry.slot,
                &entry.target,
                &entry.id,
                json!({ "menu": null }),
            );
        }
    }
    Gpui::notify_current_view(app);
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use std::sync::Mutex;

    use super::{MOST_ROWS, on_item, record_drawn, row_id};
    use crate::plugin_api::extensions;

    static DRAWN_TESTS: Mutex<()> = Mutex::new(());

    fn spotify_menu() -> serde_json::Value {
        json!([
            { "id": "vc-toggle-spotify-1", "label": "nobody", "checked": false },
            { "id": "vc-toggle-spotify-390884143749136386", "label": "prism", "checked": false },
        ])
    }

    fn draw(owner: &str) {
        let entry = extensions::all_entries()
            .into_iter()
            .find(|entry| entry.owner == owner)
            .unwrap();
        let rows = entry.meta["menu"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().map(str::to_owned))
            .collect();
        record_drawn(&entry, rows);
    }

    fn menu_of(owner: &str) -> serde_json::Value {
        extensions::all_entries()
            .into_iter()
            .find(|entry| entry.owner == owner)
            .unwrap()
            .meta["menu"]
            .clone()
    }

    #[test]
    fn every_row_below_the_cap_has_a_place_named_by_its_position() {
        assert!((0..MOST_ROWS).all(|row| row_id(row).is_some()));
        assert_eq!(row_id(MOST_ROWS), None);
        assert_eq!(row_id(2), Some("button_menu\x1f2"));
    }

    #[test]
    fn a_click_goes_to_the_drawn_menu_while_another_entry_has_a_menu() {
        let _serial = DRAWN_TESTS.lock().unwrap_or_else(|err| err.into_inner());
        let (drawn, other) = ("nobody-drawn-menu", "nobody-other-menu");
        extensions::register(drawn, "user_area", "", "button", json!({ "menu": spotify_menu() })).unwrap();
        extensions::register(other, "chat_button", "", "button", json!({ "menu": spotify_menu() })).unwrap();
        draw(drawn);
        on_item(row_id(1).unwrap());
        let (drawn_menu, other_menu) = (menu_of(drawn), menu_of(other));
        extensions::clear_owner(drawn);
        extensions::clear_owner(other);
        assert_eq!(drawn_menu[0]["checked"], json!(false));
        assert_eq!(drawn_menu[1]["checked"], json!(true));
        assert_eq!(other_menu, spotify_menu());
    }

    #[test]
    fn a_click_after_the_items_reorder_is_refused() {
        let _serial = DRAWN_TESTS.lock().unwrap_or_else(|err| err.into_inner());
        let owner = "nobody-reordered-menu";
        extensions::register(owner, "user_area", "", "button", json!({ "menu": spotify_menu() })).unwrap();
        draw(owner);
        let reordered = json!([spotify_menu()[1], spotify_menu()[0]]);
        extensions::update(owner, "user_area", "", "button", json!({ "menu": reordered }));
        on_item(row_id(1).unwrap());
        let menu = menu_of(owner);
        extensions::clear_owner(owner);
        assert_eq!(menu, reordered);
    }
}
