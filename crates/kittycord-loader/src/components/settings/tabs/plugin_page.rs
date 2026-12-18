use std::sync::Mutex;

use crate::components::gpui::{Div, Gpui};
use crate::components::plugin_modal;

const MAX_TABS: usize = 4;
const MAX_ID: usize = 64;
const MAX_LABEL: usize = 64;
const DEFAULT_ICON: &str = "icons/PuzzlePiece.svg";
const MUTED: [f32; 4] = [0.0, 0.0, 0.86, 1.0];

#[derive(Clone)]
pub(crate) struct PluginTab {
    pub plugin: &'static str,
    pub id: &'static str,
    pub label: &'static str,
    pub icon: &'static str,
    pub debug_id: &'static str,
}

static TABS: Mutex<Vec<PluginTab>> = Mutex::new(Vec::new());

fn leaked(text: &str) -> &'static str {
    Box::leak(text.to_owned().into_boxed_str())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn valid_icon(icon: &str) -> bool {
    icon.starts_with("icons/") && icon.ends_with(".svg") && icon.len() > 12
}

pub(crate) fn register(plugin: &str, id: &str, label: &str, icon: &str) -> Result<(), String> {
    let id = id.trim();
    let label = label.trim();
    if !valid_id(id) {
        return Err("tab id must be letters, numbers, - or _".to_owned());
    }
    if label.is_empty() || label.len() > MAX_LABEL {
        return Err("tab label is empty or too long".to_owned());
    }
    let icon = if valid_icon(icon) { icon } else { DEFAULT_ICON };
    let mut tabs = TABS.lock().unwrap_or_else(|error| error.into_inner());
    let duplicate = tabs.iter().any(|tab| tab.id == id && tab.plugin != plugin);
    if duplicate {
        return Err(format!("tab id {id} is already used"));
    }
    if let Some(existing) = tabs.iter_mut().find(|tab| tab.plugin == plugin) {
        existing.id = leaked(id);
        existing.label = leaked(label);
        existing.icon = leaked(icon);
        existing.debug_id = leaked(&format!("KITTYCORD_TAB_{}", id.to_ascii_uppercase()));
        drop(tabs);
        changed();
        return Ok(());
    }
    if tabs.len() >= MAX_TABS {
        return Err("no free plugin tab slot".to_owned());
    }
    tabs.push(PluginTab {
        plugin: leaked(plugin),
        id: leaked(id),
        label: leaked(label),
        icon: leaked(icon),
        debug_id: leaked(&format!("KITTYCORD_TAB_{}", id.to_ascii_uppercase())),
    });
    drop(tabs);
    changed();
    Ok(())
}

pub(crate) fn unregister(plugin: &str) -> bool {
    let removed = {
        let mut tabs = TABS.lock().unwrap_or_else(|error| error.into_inner());
        let before = tabs.len();
        tabs.retain(|tab| tab.plugin != plugin);
        tabs.len() != before
    };
    if removed {
        plugin_modal::clear_tab_places();
        changed();
    }
    removed
}

pub(crate) fn clear_owner(plugin: &str) {
    unregister(plugin);
}

pub(crate) fn tabs() -> Vec<PluginTab> {
    TABS.lock().unwrap_or_else(|error| error.into_inner()).clone()
}

pub(crate) fn tab_for_slot(slot: usize) -> Option<PluginTab> {
    TABS.lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(slot)
        .cloned()
}

pub(crate) fn default_icon() -> &'static str {
    DEFAULT_ICON
}

fn changed() {
    super::super::plugin_pages_changed();
}

pub(crate) fn render(g: &Gpui, tab: &PluginTab) -> Div {
    let body = match crate::bridge::render_tab(tab.plugin) {
        Some(node) => plugin_modal::render_plugin_node(g, tab.plugin, &node),
        None => g.text("This page is not available.", 13.0, 0.0, MUTED),
    };
    g.center(g.child(g.stack(16.0), body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::settings_model::tests::LOCK;

    fn clear() {
        for tab in tabs() {
            unregister(tab.plugin);
        }
    }

    #[test]
    fn tabs_register_in_order_and_leave_when_unregistered() {
        let _lock = LOCK.lock().unwrap_or_else(|error| error.into_inner());
        clear();
        assert!(register("TestTabA", "alpha", "Alpha", "icons/Trophy.svg").is_ok());
        assert!(register("TestTabB", "beta", "Beta", "").is_ok());
        let listed: Vec<_> = tabs().iter().map(|tab| tab.plugin).collect();
        assert_eq!(listed, ["TestTabA", "TestTabB"]);
        assert_eq!(tab_for_slot(0).unwrap().label, "Alpha");
        assert_eq!(tab_for_slot(1).unwrap().icon, DEFAULT_ICON);
        assert!(unregister("TestTabA"));
        assert!(!unregister("TestTabA"));
        let listed: Vec<_> = tabs().iter().map(|tab| tab.plugin).collect();
        assert_eq!(listed, ["TestTabB"]);
        clear();
    }

    #[test]
    fn duplicate_tab_ids_belong_to_one_plugin_and_the_table_has_four_places() {
        let _lock = LOCK.lock().unwrap_or_else(|error| error.into_inner());
        clear();
        assert!(register("TestTabA", "shared", "Shared", "").is_ok());
        assert!(register("TestTabB", "shared", "Other", "").is_err());
        assert!(register("TestTabA", "shared", "Renamed", "").is_ok());
        assert_eq!(tabs().len(), 1);
        assert_eq!(tab_for_slot(0).unwrap().label, "Renamed");
        assert!(register("TestTabB", "beta", "Beta", "").is_ok());
        assert!(register("TestTabC", "gamma", "Gamma", "").is_ok());
        assert!(register("TestTabD", "delta", "Delta", "").is_ok());
        assert!(register("TestTabE", "epsilon", "Epsilon", "").is_err());
        assert_eq!(tabs().len(), MAX_TABS);
        assert!(register("TestTabA", "bad id", "Bad", "").is_err());
        clear();
    }

    #[test]
    fn an_updated_tab_keeps_its_place_and_invalid_metadata_is_refused() {
        let _lock = LOCK.lock().unwrap_or_else(|error| error.into_inner());
        clear();
        assert!(register("TestTabA", "alpha", "Alpha", "").is_ok());
        assert!(register("TestTabB", "beta", "Beta", "").is_ok());
        assert!(register("TestTabA", "alpha", "Alpha 2", "icons/Trophy.svg").is_ok());
        let listed: Vec<_> = tabs().iter().map(|tab| (tab.plugin, tab.label, tab.icon)).collect();
        assert_eq!(
            listed,
            [
                ("TestTabA", "Alpha 2", "icons/Trophy.svg"),
                ("TestTabB", "Beta", DEFAULT_ICON)
            ]
        );
        assert!(register("TestBad", "id with space", "Bad", "").is_err());
        assert!(register("TestBad", "", "Bad", "").is_err());
        assert!(register("TestBad", "ok", "", "").is_err());
        clear();
    }
}
