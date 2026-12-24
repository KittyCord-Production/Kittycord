use std::ffi::{OsStr, c_void};
use std::sync::{Arc, Mutex};

use super::plugins::{ICON, SWITCH_LEFT_PADDING, halves};
use crate::api::{settings_model, styles};
use crate::components::artwork;
use crate::components::gpui::{self, Div, Gpui, MenuMark, SharedString};
use crate::plugin_api::notifications;

const CARD_SURFACE: [f32; 4] = [0.65, 0.08, 0.52, 0.05];
const CARD_TEXT: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const CARD_MUTED: [f32; 4] = [0.0, 0.0, 0.86, 1.0];

const START: u8 = 0;
const CENTER: u8 = 4;
const SPACE_BETWEEN: u8 = 6;

const SECONDARY: u8 = 1;
const SMALL: u8 = 1;
const DELETE_RED: [f32; 4] = [0.99, 0.72, 0.62, 1.0];

static NEW_LINK: Mutex<String> = Mutex::new(String::new());
static ARMED_DELETE: Mutex<Option<String>> = Mutex::new(None);
static OPEN_MENU: Mutex<Option<String>> = Mutex::new(None);
const MODES: [(&str, &str); 3] = [("always", "Always on"), ("light", "Light only"), ("dark", "Dark only")];
pub(crate) type ThemeCards = Arc<[styles::ThemeMeta]>;
static RENDER_CACHE: Mutex<Option<(u64, ThemeCards)>> = Mutex::new(None);

pub(crate) fn cached_themes(revision: u64) -> ThemeCards {
    let mut cache = RENDER_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, themes)) = cache.as_ref().filter(|(rev, _)| *rev == revision) {
        return Arc::clone(themes);
    }
    let themes: ThemeCards = styles::list_theme_metas().into();
    *cache = Some((revision, Arc::clone(&themes)));
    themes
}

fn reload_themes(_: &'static str) {
    if let Err(error) = styles::prepare_themes_folder() {
        notifications::show_with_kind(format!("Could not prepare themes: {error}"), 3);
        return;
    }
    styles::reload_themes();
    styles::sync_online_themes_async();
    notifications::show_with_kind("Reloaded themes and QuickCSS.", 1);
}

fn open_themes_folder(_: &'static str) {
    match styles::prepare_themes_folder() {
        Ok(dir) => super::equicord::open(dir.as_os_str()),
        Err(error) => notifications::show_with_kind(format!("Could not open themes folder: {error}"), 3),
    }
}

pub(crate) fn open_quick_css_editor(_: &'static str) {
    super::quick_css::open();
}

fn toggle_quick_css(_: &'static str, enabled: bool) {
    settings_model::set("useQuickCss", enabled);
}

fn strip_prefix_token(token: &'static str) -> &'static str {
    token.split_once('\x1f').map_or(token, |(_, rest)| rest)
}

fn toggle_theme(token: &'static str, enabled: bool) {
    styles::set_theme_enabled(strip_prefix_token(token), enabled);
}

fn open_theme_source(token: &'static str) {
    if let Some((_, url)) = strip_prefix_token(token).split_once('\x1f') {
        super::equicord::open(OsStr::new(url));
    }
}

fn delete_theme(token: &'static str) {
    let file = strip_prefix_token(token);
    let mut armed = ARMED_DELETE.lock().unwrap_or_else(|e| e.into_inner());
    if armed.as_deref() == Some(file) {
        *armed = None;
        drop(armed);
        if file.contains('/') {
            styles::remove_theme_link(file);
            notifications::show_with_kind("Removed online theme link.", 1);
            return;
        }
        match styles::delete_theme(file) {
            Ok(()) => notifications::show_with_kind(format!("Deleted theme {file}"), 1),
            Err(e) => notifications::show_with_kind(format!("Delete failed: {e}"), 3),
        }
    } else {
        *armed = Some(file.to_owned());
    }
}

fn toggle_menu(token: &'static str) {
    let file = strip_prefix_token(token);
    let mut open = OPEN_MENU.lock().unwrap_or_else(|e| e.into_inner());
    *open = (open.as_deref() != Some(file)).then(|| file.to_owned());
}

fn dismiss_menu(app: *mut c_void) {
    *OPEN_MENU.lock().unwrap_or_else(|e| e.into_inner()) = None;
    Gpui::notify_current_view(app);
}

fn set_mode(token: &'static str) {
    if let Some((mode, file)) = strip_prefix_token(token).split_once('\x1f') {
        styles::set_activation_mode(file, mode);
    }
    *OPEN_MENU.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn activation_menu(g: &Gpui, cell: Div, file: &str) -> Div {
    g.begin_menu_navigation();
    let mut panel = g.menu_panel(220.0);
    for (mode, label) in MODES {
        let Ok(id) = gpui::interned(&format!("th-mode\x1f{mode}\x1f{file}")) else {
            continue;
        };
        let mark = MenuMark::Radio(styles::activation_mode(file) == mode);
        panel = g.child(panel, g.menu_row(id, label, mark, false, set_mode));
    }
    let layer = g.style(panel, |style| {
        style.put(style.layout.position, 1u8);
        style.px::<1>(style.layout.inset, 32.0);
        style.px::<1>(style.layout.inset + 8, 0.0);
    });
    g.deferred_anchored_overlay(cell, layer, Some(dismiss_menu), 20.0, -32.0)
}

pub(super) fn add_theme_url(url: &str) -> Result<(), String> {
    styles::add_theme_link(url)?;
    styles::sync_online_themes_async();
    #[cfg(windows)]
    crate::components::gpui::redraw_workspace();
    Ok(())
}

fn open_add_theme_url() {
    use crate::components::gpui::{MODAL_SIZE_SM, open_custom_view_modal};
    NEW_LINK.lock().unwrap_or_else(|e| e.into_inner()).clear();
    let opened = open_custom_view_modal("Add Theme URL", MODAL_SIZE_SM, url_modal);
    if !opened {
        notifications::show_with_kind("Could not open the theme URL dialog.", 3);
    }
}

fn url_modal(g: &Gpui, _: &str) -> Div {
    let draft = NEW_LINK.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let panel = g.child(g.stack(10.0), g.text("Theme URL", 14.0, 600.0, CARD_TEXT));
    let Some(input) = g.text_input(
        || g.div(),
        "theme-url",
        &draft,
        "themelink",
        |_, text| {
            *NEW_LINK.lock().unwrap_or_else(|e| e.into_inner()) = text.to_owned();
        },
    ) else {
        return g.child(
            panel,
            g.text("Theme URL input is unavailable on this build.", 14.0, 0.0, CARD_TEXT),
        );
    };
    g.button_for_with(
        g.child(panel, input),
        "theme-url-add",
        "Add Theme",
        SECONDARY,
        SMALL,
        draft.trim().is_empty(),
        |_| {
            let draft = NEW_LINK.lock().unwrap_or_else(|e| e.into_inner()).clone();
            match add_theme_url(&draft) {
                Ok(()) => {
                    crate::components::gpui::close_view_modal();
                }
                Err(error) => notifications::show_with_kind(error, 3),
            }
        },
    )
}

fn row(g: &Gpui, gap: f32, justify: u8) -> Div {
    g.style(g.flex(g.div()), |style| {
        style.px::<2>(style.layout.gap, gap);
        style.put(style.layout.align_items, CENTER);
        style.put(style.layout.justify_content, justify);
    })
}

fn heading(g: &Gpui, title: &'static str, description: &'static str) -> Div {
    g.text_block(SharedString::new(title), SharedString::new(description))
}

fn theme_card(g: &Gpui, meta: &styles::ThemeMeta) -> Div {
    let title = g.style(g.text(&meta.name, 16.0, 700.0, CARD_TEXT), |style| {
        style.flex_grow(1.0);
        style.flex_shrink(1.0);
        style.px::<1>(style.layout.min_size, 0.0);
        style.put(style.layout.overflow, [2u8; 2]);
        style.put(style.layout.white_space, 1u8);
        style.put(style.layout.text_overflow, 0u64);
        style.put(style.layout.text_overflow + 8, SharedString::new("\u{2026}"));
    });
    let switch = gpui::interned(&format!("th-toggle\x1f{}", meta.file))
        .map(|id| g.switch_row(id, "", "", meta.enabled, toggle_theme));
    let mut controls = g.style(row(g, 8.0, START), |style| {
        style.flex_shrink(0.0);
    });
    if meta.source.starts_with("https://")
        && let Ok(id) = gpui::interned(&format!("th-src\x1f{}\x1f{}", meta.file, meta.source))
    {
        let link = g.slot_icon_button(
            id,
            "Open theme source",
            "icons/Link.svg",
            20.0,
            20.0,
            4.0,
            ICON,
            CARD_TEXT,
            None,
            open_theme_source,
        );
        controls = g.child(
            controls,
            g.style(link, |style| {
                style.px::<1>(style.layout.inset + 24, SWITCH_LEFT_PADDING - 6.0)
            }),
        );
    }
    let armed = ARMED_DELETE.lock().unwrap_or_else(|e| e.into_inner()).as_deref() == Some(meta.file.as_str());
    let (label, color) = if armed {
        ("Confirm removal", DELETE_RED)
    } else {
        ("Remove theme", ICON)
    };
    if let Ok(id) = gpui::interned(&format!("th-del\x1f{}", meta.file)) {
        let trash = g.slot_icon_button(
            id,
            label,
            "icons/Trash.svg",
            20.0,
            20.0,
            4.0,
            color,
            DELETE_RED,
            None,
            delete_theme,
        );
        let trash = g.style(trash, |style| {
            style.px::<1>(style.layout.inset + 24, SWITCH_LEFT_PADDING - 6.0);
        });
        controls = g.child(controls, trash);
    }
    if let Ok(id) = gpui::interned(&format!("th-menu\x1f{}", meta.file)) {
        let cog = g.slot_icon_button(
            id,
            "Theme activation",
            "icons/Settings.svg",
            20.0,
            20.0,
            4.0,
            ICON,
            CARD_TEXT,
            None,
            toggle_menu,
        );
        let mut cell = g.child(
            g.style(g.div(), |style| {
                style.px::<1>(style.layout.inset + 24, SWITCH_LEFT_PADDING)
            }),
            cog,
        );
        if OPEN_MENU.lock().unwrap_or_else(|e| e.into_inner()).as_deref() == Some(meta.file.as_str()) {
            cell = activation_menu(g, cell, &meta.file);
        }
        controls = g.child(controls, cell);
    }
    if let Ok(switch) = switch {
        controls = g.child(controls, switch);
    }
    let header = g.style(row(g, 6.0, SPACE_BETWEEN), |style| {
        style.px::<1>(style.layout.size + 8, 24.0);
    });
    let header = g.child(g.child(header, title), controls);

    let mut details = g.stack(0.0);
    let mode = styles::activation_mode(&meta.file);
    let byline: Vec<String> = (meta.author != "Unknown")
        .then(|| format!("By {}", meta.author))
        .into_iter()
        .chain(
            MODES[1..]
                .iter()
                .filter(|(id, _)| *id == mode)
                .map(|&(_, label)| label.to_owned()),
        )
        .collect();
    if !byline.is_empty() {
        let byline = g.style(g.text(&byline.join(" \u{b7} "), 13.0, 0.0, CARD_MUTED), |style| {
            style.put(style.layout.white_space, 1u8);
            style.px::<1>(style.layout.line_height, 16.25);
        });
        details = g.child(details, byline);
    }
    let description = g.style(g.text(&meta.description, 13.0, 0.0, CARD_MUTED), |style| {
        style.px::<1>(style.layout.line_height, 16.25);
        style.px::<1>(style.layout.size + 8, 34.0);
        style.put(style.layout.overflow, [2u8; 2]);
        style.put(style.layout.line_clamp, [1u64, 2]);
        style.put(style.layout.text_overflow, 0u64);
        style.put(style.layout.text_overflow + 8, SharedString::new("\u{2026}"));
    });
    let details = g.child(details, description);
    g.child(g.child(g.card(6.0, 12.0, CARD_SURFACE, true), header), details)
}

pub fn render(g: &Gpui) -> Div {
    let revision = styles::theme_revision();
    let themes = cached_themes(revision);
    let action_buttons = g.action_row(
        true,
        None,
        &[
            ("\u{2003}\u{2002}Themes Folder", artwork::FOLDER, 90.0, || {
                open_themes_folder("")
            }),
            ("\u{2003}\u{2002}Edit QuickCSS", "icons/Pencil.svg", 80.0, || {
                open_quick_css_editor("")
            }),
            ("\u{2003}\u{2002}Reload Themes", artwork::RESTART, 92.0, || {
                reload_themes("")
            }),
            (
                "\u{2003}\u{2002}Add Theme URL",
                "icons/Link.svg",
                91.0,
                open_add_theme_url,
            ),
        ],
    );
    let actions = g.child(g.card(0.0, 3.0, CARD_SURFACE, true), action_buttons);
    let actions = g.child(
        g.child(
            g.stack(10.0),
            heading(
                g,
                "Quick Actions",
                "Open your theme files or edit your personal stylesheet.",
            ),
        ),
        actions,
    );
    let mut page = g.child(g.stack(16.0), actions);
    page = g.child(page, g.divider());

    let settings = g.switch_row(
        "useQuickCss",
        "Enable QuickCSS",
        "Apply your personal stylesheet.",
        settings_model::get("useQuickCss"),
        toggle_quick_css,
    );
    let overlay = g.switch_row(
        styles::OVERLAY_KEY,
        "Theme Game Overlay",
        "",
        settings_model::get(styles::OVERLAY_KEY),
        settings_model::set,
    );
    page = g.child(g.child(g.child(page, settings), overlay), g.divider());

    let heading = g.child(
        row(g, 8.0, SPACE_BETWEEN),
        g.text("Installed Themes", 16.0, 600.0, CARD_TEXT),
    );
    page = g.child(
        page,
        g.button(
            heading,
            "Customize themes and icons",
            SECONDARY,
            super::quick_css::customize,
        ),
    );
    for pair in themes.chunks(2) {
        let left = theme_card(g, &pair[0]);
        let right = pair.get(1).map_or_else(|| g.div(), |meta| theme_card(g, meta));
        page = g.child(page, halves(g, left, right));
    }
    g.center(page)
}
