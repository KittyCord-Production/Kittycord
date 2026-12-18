//! The CollapsibleUI panel picker, shown next to its toolbar or composer button.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use serde_json::json;

use crate::components::gpui::{Div, Gpui};
use crate::plugin_api::extensions::{self, ExtensionEntry};

pub(super) const TOOLBAR: &str = "collapsible-ui";
pub(super) const COMPOSER: &str = "collapsible-ui-restore";
const OWNER: &str = "CollapsibleUI";
const TARGET: &str = "vc-collapsible-ui-toolbar-menu";
const MENU_INSET: f32 = 28.0;
const ITEMS: [(&str, &str); 7] = [
    ("vc-collapsible-ui-guild-bar", "Guild Bar"),
    ("vc-collapsible-ui-channel-list", "Channel List"),
    ("vc-collapsible-ui-members-list", "Members List"),
    ("vc-collapsible-ui-chat-buttons", "Message Buttons"),
    ("vc-collapsible-ui-title-bar", "Title Bar"),
    ("vc-collapsible-ui-header-bar", "Header Bar"),
    ("vc-collapsible-ui-user-area", "User Area"),
];

static OPEN: AtomicU8 = AtomicU8::new(0);
static OPEN_VIEW: AtomicU64 = AtomicU64::new(0);

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn toolbar_open() -> bool {
    OPEN.load(Ordering::Relaxed) == anchor(TOOLBAR)
}

fn anchor(id: &str) -> u8 {
    if id == TOOLBAR { 1 } else { 2 }
}

pub(super) fn matches(entry: &ExtensionEntry, id: &str) -> bool {
    entry.owner == OWNER && entry.id == id
}

fn toggle(id: &'static str, app: *mut c_void) {
    let next = anchor(id);
    let current = OPEN.load(Ordering::Relaxed);
    if current != 0 {
        dismiss(app);
        if current == next {
            return;
        }
    }
    OPEN.store(next, Ordering::Relaxed);
    Gpui::notify_current_view(app);
}

fn dismiss(app: *mut c_void) {
    if OPEN.swap(0, Ordering::Relaxed) != 0 {
        let view = OPEN_VIEW.swap(0, Ordering::Relaxed);
        if view == 0 {
            Gpui::notify_current_view(app);
        } else {
            Gpui::notify_view(app, view);
        }
        #[cfg(all(windows, target_arch = "x86_64"))]
        crate::components::gpui::surface_hooks::request_active_draw();
    }
}

pub(super) fn composer_open() -> bool {
    OPEN.load(Ordering::Relaxed) == anchor(COMPOSER)
}

pub(super) fn click(id: &'static str) {
    toggle(id, crate::components::gpui::click_app());
}

fn choose(id: &'static str, app: *mut c_void) {
    crate::bridge::dispatch_event(
        "equicord:context-menu-click",
        json!({ "slot": "context_menu", "owner": OWNER, "target": TARGET, "id": id }),
    );
    let view = OPEN_VIEW.load(Ordering::Relaxed);
    if view == 0 {
        Gpui::notify_current_view(app);
    } else {
        Gpui::notify_view(app, view);
    }
}

pub(super) fn attach(g: &Gpui, button: Div, id: &'static str, size: f32) -> Div {
    let button = g.attach_right_click(button, id, toggle);
    if OPEN.load(Ordering::Relaxed) != anchor(id) {
        return button;
    }
    OPEN_VIEW.store(Gpui::active_render_view_id(), Ordering::Relaxed);
    let entries = extensions::visible_for_slot("context_menu");
    let (background, hover, text, border) = if crate::api::styles::host_light_mode() {
        (
            [0.0, 0.0, 1.0, 1.0],
            [0.65, 0.07, 0.93, 1.0],
            [0.65, 0.06, 0.15, 1.0],
            [0.65, 0.05, 0.13, 0.2],
        )
    } else {
        (
            [0.65, 0.05, 0.13, 1.0],
            [0.65, 0.07, 0.21, 1.0],
            [0.0, 0.0, 0.96, 1.0],
            [0.65, 0.05, 0.65, 0.18],
        )
    };
    let mut menu = g.style(g.flex_col(g.flex(g.div())), |style| {
        style.put(style.layout.position, 1u8);
        let offset = if id == TOOLBAR { 0 } else { 16 };
        style.px::<1>(style.layout.inset + offset, MENU_INSET);
        style.px::<1>(style.layout.inset + 8, 0.0);
        style.px::<1>(style.layout.size, 208.0);
        style.px::<4>(style.layout.padding, 6.0);
        style.px::<4>(style.layout.corner_radii, 8.0);
        style.background(background);
        style.border_with_color(border);
    });
    for (item, label) in ITEMS {
        let Some(entry) = entries
            .iter()
            .find(|entry| matches(entry, item) && entry.target == TARGET)
        else {
            continue;
        };
        let row = g.style(g.flex(g.div()), |style| {
            style.px::<1>(style.layout.size + 8, 28.0);
            style.px::<4>(style.layout.padding, 6.0);
            style.put(style.layout.justify_content, 6u8);
            style.put(style.layout.align_items, 4u8);
            style.px::<4>(style.layout.corner_radii, 4.0);
        });
        let row = g.hover_background(row, hover);
        let row = g.attach_left_click(row, item, choose);
        let row = g.child(row, g.text(label, 14.0, 500.0, text));
        let checked = entry.meta["checked"].as_bool().unwrap_or(false);
        let check = g.style(g.div(), |style| {
            style.px::<2>(style.layout.size, 16.0);
            style.px::<4>(style.layout.corner_radii, 3.0);
            style.border_with_color(border);
            if checked {
                style.background([0.65, 0.62, 0.48, 1.0]);
            }
        });
        let check = if checked {
            g.child(
                check,
                g.hover_icon(
                    "icons/CheckmarkSmallBold.svg",
                    14.0,
                    [0.0, 0.0, 1.0, 1.0],
                    [0.0, 0.0, 1.0, 1.0],
                ),
            )
        } else {
            check
        };
        menu = g.child(menu, g.child(row, check));
    }
    let trigger_top = if id == TOOLBAR { -MENU_INSET } else { MENU_INSET - size };
    g.deferred_anchored_overlay(button, menu, Some(dismiss), size, trigger_top)
}
