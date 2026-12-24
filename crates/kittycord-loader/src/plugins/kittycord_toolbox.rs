// EquicordToolbox is based on the original by Vendicated and AutumnVN.

use std::sync::Mutex;

use crate::api::settings_model::{self, Choices, Literal, Setting};
use crate::api::styles;
use crate::components::gpui::{Div, Gpui, MENU_SURFACE, MenuMark, interned};
use crate::components::settings::tabs::{plugins as plugin_settings, themes as theme_settings};
use crate::plugin_api::header_bar::registry::{HeaderBarButton, HeaderBarButtonData};
use crate::plugin_api::notifications;
use crate::plugins::{self, Dev, Plugin};
fn lock<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|error| error.into_inner())
}

const QUICK_CSS: &str = "useQuickCss";

const ICON: &str = "equicord/toolbox.svg";
const SHOW_PLUGINS: &str = "plugins.KittycordToolbox.showPluginMenu";
const ROW_HEIGHT: f32 = 32.0;
const WIDTH: f32 = 200.0;
const TEXT: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const PLUGIN_ROWS: &str = "equicord-toolbox-plugins";
const SEARCH: &str = "toolbox-plugin-search";
const PLUGIN_PANEL_HEIGHT: f32 = 288.0;
const CHOICES_LIST_HEIGHT: f32 = 276.0;
const SEARCH_BOX_HEIGHT: f32 = 36.0;
const SEPARATOR_HEIGHT: f32 = 13.0;
const COMPACT_SEARCH_HEIGHT: f32 = 26.0;
const SEARCH_TOP: f32 = 4.0;
const MUTED: [f32; 4] = [2.0 / 3.0, 0.00943, 149.0 / 255.0, 1.0];

pub static PLUGIN: Plugin = define_plugin! {
    name: "KittycordToolbox",
    description: "Open Kittycord quick actions from the title bar.",
    authors: &[Dev { name: "Kittycord contributors", id: 0 }, Dev { name: "AutumnVN", id: 0 }],
    tags: &["Utility"],
    enabled_by_default: true,
    settings: &[Setting {
        key: SHOW_PLUGINS,
        label: "Show Plugin Menu",
        description: "Show enabled plugins and their settings in the toolbox.",
        default: Literal::Bool(true),
        choices: Choices::Free,
        restart_needed: false,
        hidden: false,
        requires: None,
    }],
    header_bar_button: Some(HeaderBarButtonData {
        priority: 1337,
        ..HeaderBarButtonData::new("toolbox", button)
    }),
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Themes,
    Plugins,
    Settings(&'static str),
    SettingChoices(&'static str, &'static str),
    Actions(&'static str),
}

static PAGE: Mutex<Option<Page>> = Mutex::new(None);
static QUERY: Mutex<String> = Mutex::new(String::new());

pub(crate) fn register() {
    crate::components::artwork::add(ICON, &include_bytes!("../assets/toolbox.svg")[..]);
    plugins::register(&PLUGIN);
    settings_model::on_change(|key| {
        if key == "plugins.KittycordToolbox.enabled" && !PLUGIN.enabled() {
            dismiss();
        }
    });
}

fn button() -> Option<HeaderBarButton> {
    let open = lock(&PAGE).is_some();
    Some(HeaderBarButton {
        icon: ICON,
        icon_size: Some(14.0),
        label: "Kittycord Toolbox",
        tooltip: (!open).then_some("Kittycord Toolbox"),
        on_click: toggle,
        on_right_click: None,
        popout: open.then_some(menu),
        on_dismiss: Some(dismiss),
        selected: open,
        disabled: false,
    })
}

fn toggle() {
    let mut page = lock(&PAGE);
    *page = if page.is_some() {
        None
    } else {
        if settings_model::get_or(SHOW_PLUGINS, true) {
            Gpui.prepare_text_input(SEARCH, "", "Search");
        }
        lock(&QUERY).clear();
        Gpui.reset_menu_scroll(PLUGIN_ROWS);
        Gpui.reset_menu_navigation();
        crate::bridge::refresh_toolbox();
        Some(Page::Home)
    };
}

fn dismiss() {
    *lock(&PAGE) = None;
}

#[cfg(target_arch = "x86_64")]
pub(crate) fn dismiss_on_escape() {
    if dismiss_for_modal() {
        crate::components::gpui::redraw_workspace();
    }
}

#[cfg(target_arch = "x86_64")]
pub(crate) fn navigate(key: &str, window: *mut core::ffi::c_void, app: *mut core::ffi::c_void) -> bool {
    if lock(&PAGE).is_none() {
        return false;
    }
    fn close_child(level: usize) {
        let current = *lock(&PAGE);
        let page = match (level, current) {
            (0, _) => Page::Home,
            (1, Some(Page::Settings(_) | Page::SettingChoices(..))) => Page::Plugins,
            (2, Some(Page::SettingChoices(name, _))) => Page::Settings(name),
            _ => return,
        };
        go(page);
    }
    crate::components::gpui::unzoomed(|| crate::components::gpui::menu_navigation::key(key, window, app, close_child))
}

fn go(page: Page) {
    {
        let mut current = lock(&PAGE);
        if current.is_none() || *current == Some(page) {
            return;
        }
        *current = Some(page);
    }
    crate::components::gpui::redraw_workspace();
}

fn run_action(id: &'static str) {
    let Some((name, label)) = id.split_once(':') else {
        return;
    };
    let Some(plugin) = plugins::all()
        .into_iter()
        .find(|plugin| plugin.name == name)
        .filter(|plugin| plugin.enabled())
    else {
        return;
    };
    dismiss();
    if let Some(action) = plugin.toolbox_actions.iter().find(|action| action.label == label) {
        (action.run)();
    } else {
        crate::bridge::toolbox_click(plugin, label);
    }
    crate::components::gpui::redraw_workspace();
}

fn row(
    g: &Gpui,
    body: Div,
    id: &'static str,
    label: &'static str,
    mark: MenuMark,
    selected: bool,
    click: fn(&'static str),
) -> Div {
    g.child(body, g.menu_row(id, label, mark, selected, click))
}

fn column(g: &Gpui, panel: Div, offset: f32) -> Div {
    g.child(
        g.style(g.stack(0.0), |style| style.px::<1>(style.layout.padding, offset)),
        panel,
    )
}

fn actions(g: &Gpui, mut body: Div, plugin: &Plugin, hover: Option<fn(&'static str)>) -> Div {
    let bridge_labels = crate::bridge::toolbox_labels(plugin);
    let labels = plugin
        .toolbox_actions
        .iter()
        .map(|action| action.label)
        .chain(bridge_labels.iter().copied());
    for label in labels {
        let Ok(id) = interned(&format!("{}:{label}", plugin.name)) else {
            continue;
        };
        let item = g.menu_row(id, label, MenuMark::None, false, run_action);
        let item = match hover {
            Some(hover) => g.on_menu_hover(item, id, hover),
            None => item,
        };
        body = g.child(body, item);
    }
    body
}

fn theme_enabled(file: &'static str) {
    styles::set_theme_enabled(file, !styles::is_theme_enabled(file));
    crate::components::gpui::redraw_workspace();
}

fn theme_menu(g: &Gpui) -> Div {
    let enabled = settings_model::get_or(QUICK_CSS, true);
    let body = row(
        g,
        g.menu_panel(WIDTH),
        "quickcss-enabled",
        "Enable QuickCSS",
        MenuMark::Checkbox(enabled),
        false,
        |_| {
            settings_model::set(QUICK_CSS, !settings_model::get_or(QUICK_CSS, true));
            styles::reload_themes();
            crate::components::gpui::redraw_workspace();
        },
    );
    let body = row(
        g,
        body,
        "quickcss-edit",
        "Edit QuickCSS",
        MenuMark::None,
        false,
        theme_settings::open_quick_css_editor,
    );
    let mut body = g.child(
        body,
        g.menu_modal_row("toolbox-manage-themes", "Manage Themes", "Themes", manage_themes, None),
    );
    let themes = theme_settings::cached_themes(styles::theme_revision());
    if !themes.is_empty() {
        body = g.child(body, separator(g));
    }
    for meta in themes.iter() {
        let Ok(file) = interned(&meta.file) else {
            continue;
        };
        body = g.child(
            body,
            g.menu_row(file, &meta.name, MenuMark::Checkbox(meta.enabled), false, theme_enabled),
        );
    }
    body
}

fn dismiss_for_modal() -> bool {
    if lock(&PAGE).take().is_none() {
        return false;
    }
    crate::components::gpui::redraw_workspace();
    true
}

fn notification_log(g: &Gpui, _: &str) -> Div {
    dismiss_for_modal();
    let entries = notifications::log_entries();
    let Some(entries) = entries.as_array() else {
        return g.div();
    };
    if entries.is_empty() {
        return g.text("No Kittycord notifications this session.", 14.0, 0.0, MUTED);
    }
    let mut body = g.stack(12.0);
    body = g.button(body, "Clear Notification Log", 2, || {
        notifications::clear_log();
        let _ = crate::components::gpui::redraw_view();
    });
    let mut log = g.stack(8.0);
    for entry in entries {
        let title = entry["title"].as_str().unwrap_or("");
        let mut card = g.child(g.card(4.0, 10.0, MENU_SURFACE, true), g.text(title, 14.0, 600.0, TEXT));
        if let Some(body) = entry["body"].as_str().filter(|body| !body.is_empty()) {
            card = g.child(card, g.text(body, 13.0, 0.0, MUTED));
        }
        log = g.child(log, card);
    }
    g.child(body, g.menu_scroll(log, "toolbox-notification-log", 420.0))
}

fn manage_themes(g: &Gpui, _: &str) -> Div {
    dismiss_for_modal();
    g.menu_scroll(theme_settings::render(g), "toolbox-theme-settings", 480.0)
}

fn manage_plugins(g: &Gpui, _: &str) -> Div {
    dismiss_for_modal();
    g.menu_scroll(plugin_settings::render(g), "toolbox-plugin-settings", 480.0)
}

fn open_settings(g: &Gpui, name: &str) -> Div {
    dismiss_for_modal();
    g.menu_scroll(plugin_settings::modal(g, name), "toolbox-plugin-details", 480.0)
}

fn toggle_setting(key: &'static str) {
    plugin_settings::toggle_menu_setting(key);
    crate::components::gpui::redraw_workspace();
}

fn choose_setting(id: &'static str) {
    plugin_settings::choose(id);
    crate::components::gpui::redraw_workspace();
}

fn show_choices(key: &'static str) {
    let current = *lock(&PAGE);
    if let Some(Page::Settings(name) | Page::SettingChoices(name, _)) = current {
        go(Page::SettingChoices(name, key));
    }
}

struct PluginMenu {
    panel: Div,
    selected: Option<(&'static Plugin, f32)>,
}

fn shows_inline_setting(setting: &Setting) -> bool {
    !setting.hidden
        && match setting.choices {
            Choices::Free => matches!(setting.default, Literal::Bool(_)),
            Choices::Options(choices) | Choices::Marks(choices) | Choices::Steps(choices) => !choices.is_empty(),
        }
}

fn update_query(_: &'static str, text: &str) {
    *lock(&QUERY) = text.to_owned();
    Gpui.reset_menu_scroll(PLUGIN_ROWS);
    let mut page = lock(&PAGE);
    if matches!(*page, Some(Page::Settings(_) | Page::SettingChoices(..))) {
        *page = Some(Page::Plugins);
    }
}

fn plugin_menu(g: &Gpui, enabled: &[&'static Plugin], selected: Option<&str>) -> PluginMenu {
    let mut panel = g.menu_panel(WIDTH);
    let query = lock(&QUERY).clone();
    let header_height = if let Some((input, compact)) = g.prepared_search_input(SEARCH, &query, update_query) {
        let height = if compact {
            COMPACT_SEARCH_HEIGHT
        } else {
            SEARCH_BOX_HEIGHT
        };
        let input = g.style(input, |style| style.px::<1>(style.layout.size + 8, height));
        let input = g.child(
            g.style(g.stack(0.0), |style| style.px::<1>(style.layout.padding, SEARCH_TOP)),
            input,
        );
        panel = g.child(panel, input);
        panel = g.child(panel, separator(g));
        SEARCH_TOP + height + SEPARATOR_HEIGHT
    } else {
        0.0
    };
    let (selected, query) = {
        let current = lock(&QUERY);
        (
            selected.filter(|_| query == *current),
            current.trim().to_ascii_lowercase(),
        )
    };
    let visible = enabled
        .iter()
        .filter(|plugin| !plugin.name.ends_with("API") && plugin.name.to_ascii_lowercase().contains(&query));
    // Leave space for the panel padding, border, and the search header if present.
    let list_height = PLUGIN_PANEL_HEIGHT - 14.0 - header_height;
    g.menu_navigation_panel(1, Some((PLUGIN_ROWS, list_height, ROW_HEIGHT)));
    let mut list = g.stack(0.0);
    let mut target = None;
    for (index, plugin) in visible.enumerate() {
        let has_inline_settings = plugin.settings.iter().any(shows_inline_setting);
        let expanded = has_inline_settings && selected == Some(plugin.name);
        if expanded {
            let row = index as f32 * ROW_HEIGHT + g.menu_scroll_offset(PLUGIN_ROWS);
            target = Some((*plugin, header_height + row.clamp(0.0, list_height - ROW_HEIGHT)));
        }
        let Ok(id) = interned(&format!("toolbox-plugin:{}", plugin.name)) else {
            continue;
        };
        let submenu = has_inline_settings.then_some((expanded, (|name| go(Page::Settings(name))) as fn(&'static str)));
        let item = g.menu_modal_row(id, plugin.name, plugin.name, open_settings, submenu);
        let item = match submenu {
            Some(_) => item,
            None => g.on_menu_hover(item, id, |_| go(Page::Plugins)),
        };
        list = g.child(list, item);
    }
    PluginMenu {
        panel: g.child(panel, g.menu_scroll(list, PLUGIN_ROWS, list_height)),
        selected: target,
    }
}

fn heading(g: &Gpui, label: &str) -> Div {
    let heading = g.style(g.flex(g.div()), |style| {
        style.px::<1>(style.layout.size + 8, ROW_HEIGHT);
        style.px::<1>(style.layout.padding + 24, 8.0);
        style.put(style.layout.align_items, 4u8);
    });
    g.child(heading, g.text(label, 11.0, 600.0, MUTED))
}

fn plugin_menu_settings(g: &Gpui, plugin: &Plugin, selected: Option<&str>) -> (Div, Option<(Div, f32)>) {
    g.menu_navigation_panel(2, None);
    let heading = heading(g, plugin.name);
    let mut body = g.child(g.menu_panel(WIDTH), heading);
    let mut choices = None;
    let mut offset = ROW_HEIGHT;
    for setting in plugin.settings.iter().filter(|setting| shows_inline_setting(setting)) {
        let (mark, action): (_, fn(&'static str)) = match setting.choices {
            Choices::Free => (
                MenuMark::Checkbox(setting.value().as_bool().unwrap_or_default()),
                toggle_setting,
            ),
            Choices::Options(_) | Choices::Marks(_) | Choices::Steps(_) => (MenuMark::Submenu, show_choices),
        };
        let available = plugin_settings::menu_setting_available(setting);
        let is_selected = available && selected == Some(setting.key) && matches!(&mark, MenuMark::Submenu);
        if is_selected {
            g.menu_navigation_panel(3, Some((setting.key, CHOICES_LIST_HEIGHT, ROW_HEIGHT)));
            let mut options = g.stack(0.0);
            let value = setting.value();
            for (index, choice) in setting.choices.list().iter().enumerate() {
                let Ok(id) = interned(&format!("{} {index}", setting.key)) else {
                    continue;
                };
                options = row(
                    g,
                    options,
                    id,
                    choice.label,
                    MenuMark::Radio(choice.value.is(&value)),
                    false,
                    choose_setting,
                );
            }
            let list = g.menu_scroll(options, setting.key, CHOICES_LIST_HEIGHT);
            choices = Some((g.child(g.menu_panel(WIDTH), list), offset));
            g.menu_navigation_panel(2, None);
        }
        let item = if available {
            g.menu_row(setting.key, setting.label, mark, is_selected, action)
        } else {
            g.disabled_menu_row(setting.label, mark)
        };
        body = g.child(body, item);
        offset += ROW_HEIGHT;
    }
    body = g.child(body, separator(g));
    body = g.child(
        body,
        g.menu_modal_row(
            "toolbox-open-plugin-settings",
            "Open Settings",
            plugin.name,
            open_settings,
            None,
        ),
    );
    (body, choices)
}

fn separator(g: &Gpui) -> Div {
    g.child(
        g.style(g.stack(0.0), |style| {
            style.px::<1>(style.layout.padding, 6.0);
            style.px::<1>(style.layout.padding + 16, 6.0);
        }),
        g.divider(),
    )
}

fn menu(g: &Gpui) -> Div {
    g.begin_menu_navigation();
    let show_plugins = settings_model::get_or(SHOW_PLUGINS, true);
    let page = match *lock(&PAGE) {
        Some(Page::Plugins | Page::Settings(_) | Page::SettingChoices(..)) if !show_plugins => Page::Home,
        page => page.unwrap_or(Page::Home),
    };
    let mut enabled = plugins::all();
    enabled.retain(|plugin| plugin.enabled());
    enabled.sort_unstable_by_key(|plugin| plugin.name.to_ascii_lowercase());
    let mut main = g.child(
        g.menu_panel(WIDTH),
        g.on_menu_hover(
            g.menu_modal_row(
                "toolbox-notifications",
                "Open Notification Log",
                "Notification Log",
                notification_log,
                None,
            ),
            "toolbox-notifications",
            |_| go(Page::Home),
        ),
    );
    main = g.child(
        main,
        g.menu_modal_row(
            "toolbox-themes",
            "Themes",
            "Themes",
            manage_themes,
            Some((matches!(page, Page::Themes), |_| go(Page::Themes))),
        ),
    );
    if show_plugins {
        main = g.child(
            main,
            g.menu_modal_row(
                "toolbox-plugins",
                "Plugins",
                "Plugins",
                manage_plugins,
                Some((
                    matches!(page, Page::Plugins | Page::Settings(_) | Page::SettingChoices(..)),
                    |_| go(Page::Plugins),
                )),
            ),
        );
    }
    let contributors: Vec<_> = enabled
        .iter()
        .copied()
        .filter(|plugin| !plugin.toolbox_actions.is_empty() || !crate::bridge::toolbox_labels(plugin).is_empty())
        .collect();
    if contributors.len() > 5 {
        main = g.child(main, separator(g));
    }
    let actions_start = (if show_plugins { 3.0 } else { 2.0 }) * ROW_HEIGHT + SEPARATOR_HEIGHT;
    let mut action_submenu = None;
    for (index, plugin) in contributors.iter().enumerate() {
        if contributors.len() > 5 {
            let selected = matches!(page, Page::Actions(name) if name == plugin.name);
            if selected {
                action_submenu = Some((*plugin, actions_start + index as f32 * ROW_HEIGHT));
            }
            let Ok(id) = interned(&format!("toolbox-action-group:{}", plugin.name)) else {
                continue;
            };
            main = g.child(
                main,
                g.menu_modal_row(
                    id,
                    plugin.name,
                    plugin.name,
                    open_settings,
                    Some((selected, |name| go(Page::Actions(name)))),
                ),
            );
        } else {
            main = g.child(main, separator(g));
            main = g.child(main, heading(g, plugin.name));
            main = actions(g, main, plugin, Some(|_| go(Page::Home)));
        }
    }

    let mut panels = g.style(g.flex(g.div()), |style| style.px::<2>(style.layout.gap, 2.0));
    match page {
        Page::Home => {}
        Page::Themes => {
            g.menu_navigation_panel(1, None);
            panels = g.child(panels, column(g, theme_menu(g), ROW_HEIGHT));
        }
        Page::Plugins | Page::Settings(_) | Page::SettingChoices(..) => {
            let (name, selected) = match page {
                Page::Settings(name) => (Some(name), None),
                Page::SettingChoices(name, key) => (Some(name), Some(key)),
                _ => (None, None),
            };
            let list = plugin_menu(g, &enabled, name);
            let plugin_top = ROW_HEIGHT * 2.0;
            if let Some((plugin, row_offset)) = list.selected {
                let top = plugin_top + row_offset;
                let (settings, choices) = plugin_menu_settings(g, plugin, selected);
                if let Some((choices, offset)) = choices {
                    panels = g.child(panels, column(g, choices, top + offset));
                }
                panels = g.child(panels, column(g, settings, top));
            }
            panels = g.child(panels, column(g, list.panel, plugin_top));
        }
        Page::Actions(_) => {
            if let Some((plugin, top)) = action_submenu {
                g.menu_navigation_panel(1, None);
                let section = g.child(g.menu_panel(WIDTH), heading(g, plugin.name));
                panels = g.child(panels, column(g, actions(g, section, plugin, None), top));
            }
        }
    }
    g.child(panels, column(g, main, 0.0))
}
