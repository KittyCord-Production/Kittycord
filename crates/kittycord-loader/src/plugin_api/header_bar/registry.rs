//! Shared native button registrations for the Phoenix header and channel toolbar.
//! Based on the registration model in Equicord's HeaderBar API.

use std::collections::BTreeMap;
use std::sync::Mutex;

use crate::components::gpui::{Div, Gpui, interned};
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Placement {
    #[default]
    HeaderBar,
    ChannelToolbar,
}

#[derive(Clone, Copy)]
pub struct HeaderBarButton {
    /// A Phoenix icon path or an SVG registered with the artwork loader.
    pub icon: &'static str,
    pub icon_size: Option<f32>,
    pub label: &'static str,
    pub tooltip: Option<&'static str>,
    pub on_click: fn(),
    pub on_right_click: Option<fn()>,
    pub popout: Option<fn(&Gpui) -> Div>,
    pub on_dismiss: Option<fn()>,
    pub selected: bool,
    pub disabled: bool,
}

#[derive(Clone, Copy)]
pub struct HeaderBarButtonData {
    pub id: &'static str,
    pub placement: Placement,
    pub priority: i32,
    pub render: fn() -> Option<HeaderBarButton>,
}

impl HeaderBarButtonData {
    #[allow(dead_code)]
    pub const fn new(id: &'static str, render: fn() -> Option<HeaderBarButton>) -> Self {
        Self {
            id,
            placement: Placement::HeaderBar,
            priority: 0,
            render,
        }
    }
}

#[derive(Clone, Copy)]
struct Entry {
    owner: &'static str,
    data: HeaderBarButtonData,
}

static BUTTONS: Mutex<BTreeMap<&'static str, Entry>> = Mutex::new(BTreeMap::new());

fn key(placement: Placement, owner: &str, id: &str) -> String {
    format!("equicord-header-{}-{}:{owner}:{id}", placement as u8, owner.len())
}

#[allow(dead_code)]
pub fn add_header_bar_button(owner: &'static str, mut data: HeaderBarButtonData) {
    data.placement = Placement::HeaderBar;
    add(owner, data);
}

#[allow(dead_code)]
pub fn add_channel_toolbar_button(owner: &'static str, mut data: HeaderBarButtonData) {
    data.placement = Placement::ChannelToolbar;
    add(owner, data);
}

#[allow(dead_code)]
pub fn remove_header_bar_button(owner: &str, id: &str) {
    remove(owner, id, Placement::HeaderBar);
}

#[allow(dead_code)]
pub fn remove_channel_toolbar_button(owner: &str, id: &str) {
    remove(owner, id, Placement::ChannelToolbar);
}

pub(crate) fn add(owner: &'static str, data: HeaderBarButtonData) {
    let Ok(key) = interned(&key(data.placement, owner, data.id)) else {
        return;
    };
    lock(&BUTTONS).insert(key, Entry { owner, data });
    crate::components::gpui::redraw_workspace();
}

fn remove(owner: &str, id: &str, placement: Placement) {
    if lock(&BUTTONS).remove(key(placement, owner, id).as_str()).is_some() {
        crate::components::gpui::redraw_workspace();
    }
}

pub(crate) fn release(owner: &str) {
    let removed = {
        let mut buttons = lock(&BUTTONS);
        let before = buttons.len();
        buttons.retain(|_, entry| entry.owner != owner);
        buttons.len() != before
    };
    if removed {
        crate::components::gpui::redraw_workspace();
    }
}

pub(crate) fn buttons(placement: Placement) -> Vec<(&'static str, i32, HeaderBarButton)> {
    let mut entries: Vec<_> = lock(&BUTTONS)
        .iter()
        .filter(|(_, entry)| entry.data.placement == placement)
        .map(|(&element_id, &entry)| (element_id, entry))
        .collect();
    entries.sort_unstable_by_key(|(_, entry)| (entry.data.priority, entry.owner, entry.data.id));
    entries
        .into_iter()
        .filter_map(|(element_id, entry)| Some((element_id, entry.data.priority, (entry.data.render)()?)))
        .collect()
}

fn activate(element_id: &'static str, select: impl FnOnce(HeaderBarButton) -> Option<fn()>) {
    let render = lock(&BUTTONS).get(element_id).map(|entry| entry.data.render);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(action) = render
            .and_then(|render| render())
            .filter(|button| !button.disabled)
            .and_then(select)
        {
            action();
            crate::components::gpui::redraw_workspace();
        }
    }));
    if result.is_err() {
        crate::log(&format!("header bar: button callback panicked for {element_id}"));
    }
}

pub(crate) fn click(element_id: &'static str) {
    activate(element_id, |button| Some(button.on_click));
}

pub(crate) fn right_click(element_id: &'static str) {
    activate(element_id, |button| button.on_right_click);
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    static CLICKS: AtomicUsize = AtomicUsize::new(0);

    fn button() -> HeaderBarButton {
        HeaderBarButton {
            icon: "icons/Bell.svg",
            icon_size: None,
            label: "A test button",
            tooltip: Some("A test button"),
            on_click: || {
                CLICKS.fetch_add(1, Ordering::Relaxed);
            },
            on_right_click: None,
            popout: None,
            on_dismiss: None,
            selected: false,
            disabled: false,
        }
    }

    #[test]
    fn registrations_replace_and_remove_only_the_matching_owner_and_placement() {
        let first = HeaderBarButtonData::new("button", || Some(button()));
        add_header_bar_button("first-owner", first);
        add_channel_toolbar_button("first-owner", first);
        add_header_bar_button("second-owner", first);
        add_header_bar_button(
            "first-owner",
            HeaderBarButtonData {
                priority: 1337,
                render: || {
                    Some(HeaderBarButton {
                        disabled: true,
                        ..button()
                    })
                },
                ..first
            },
        );
        let entries = buttons(Placement::HeaderBar);
        assert_eq!(entries.len(), 2);
        assert!(!entries[0].2.disabled);
        assert!(entries[1].2.disabled);
        click(entries[0].0);
        click(entries[1].0);
        assert_eq!(CLICKS.load(Ordering::Relaxed), 1);
        let toolbar = buttons(Placement::ChannelToolbar);
        assert_eq!(toolbar.len(), 1);
        assert_ne!(toolbar[0].0, entries[1].0);
        add_header_bar_button(
            "first-owner",
            HeaderBarButtonData {
                render: || None,
                ..first
            },
        );
        assert_eq!(buttons(Placement::HeaderBar).len(), 1);
        remove_channel_toolbar_button("second-owner", "button");
        assert_eq!(buttons(Placement::ChannelToolbar).len(), 1);
        remove_header_bar_button("first-owner", "button");
        assert_eq!(buttons(Placement::HeaderBar).len(), 1);
        release("first-owner");
        assert!(buttons(Placement::ChannelToolbar).is_empty());
        release("second-owner");
        assert!(buttons(Placement::HeaderBar).is_empty());
    }
}
