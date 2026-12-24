use std::ffi::OsStr;
use std::ffi::c_void;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::api::settings_model;
use crate::components::artwork;
use crate::components::gpui::{
    Ask, Choice, Div, Gpui, MODAL_SIZE_MD, SharedString, open_custom_view_modal, redraw_view,
};
use crate::patches::relaunch;
use crate::plugin_api::badges::{self, recognition};
use crate::plugin_api::notices;
use crate::plugin_api::notifications;
use crate::{home, log};

const SURFACE: [f32; 4] = [0.65, 0.08, 0.52, 0.05];
const TEXT: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const MUTED: [f32; 4] = [0.0, 0.0, 0.86, 1.0];
const BLUE: [f32; 4] = [0.60, 0.85, 0.65, 1.0];

static RESTART: AtomicBool = AtomicBool::new(false);

fn set_restartable(key: &'static str, value: bool) {
    settings_model::set(key, value);
    RESTART.store(true, Ordering::Relaxed);
}

use crate::api::settings_model::ANALYTICS;
#[cfg(windows)]
use crate::api::settings_model::CTRL_Q;

#[cfg(windows)]
#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteW(
        window: *mut c_void,
        operation: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show: i32,
    ) -> isize;
}

#[cfg(windows)]
pub(super) fn open(target: &OsStr) {
    let target: Vec<u16> = target.encode_wide().chain([0]).collect();
    // ShellExecute can pump window messages. Keep it outside the GPUI callback.
    std::thread::spawn(move || {
        let empty = std::ptr::null();
        // SAFETY: target remains a null-terminated folder or HTTPS URL through the call.
        let result = unsafe { ShellExecuteW(std::ptr::null_mut(), empty, target.as_ptr(), empty, empty, 1) };
        if result <= 32 {
            log(&format!("settings: opening target failed ({result})"));
        }
    });
}

#[cfg(target_os = "linux")]
pub(super) fn open(target: &OsStr) {
    let mut command = std::process::Command::new("xdg-open");
    command.arg(target).env_remove("LD_PRELOAD");
    std::thread::spawn(move || {
        if let Err(error) = command.status() {
            log(&format!("settings: opening target failed: {error}"));
        }
    });
}

#[cfg(target_os = "macos")]
pub(super) fn open(target: &OsStr) {
    let mut command = std::process::Command::new("/usr/bin/open");
    command.arg(target).env_remove("DYLD_INSERT_LIBRARIES");
    std::thread::spawn(move || {
        if let Err(error) = command.status() {
            log(&format!("settings: opening target failed: {error}"));
        }
    });
}

fn open_settings_folder() {
    let path = home().join("settings");
    match std::fs::create_dir_all(&path) {
        Ok(()) => open(path.as_os_str()),
        Err(error) => log(&format!("settings: {error}")),
    }
}

fn open_source() {
    open(OsStr::new(super::REPO_URL));
}

pub(crate) fn invite() {
    open(OsStr::new(crate::branding::DISCORD));
}

fn contributors() {
    open(OsStr::new(&format!("{}/graphs/contributors", crate::branding::GITHUB)));
}

fn dismiss_top_notice(_: &'static str) {
    let _ = notices::pop();
}

fn send_test_toast(_: &'static str) {
    notifications::show_rich(&serde_json::json!({
        "title": "Kittycord",
        "body": "Live Mana Toast notifications are working!",
        "noPersist": false,
    }));
}

fn toggle_quick_css(_: &'static str, enabled: bool) {
    settings_model::set("useQuickCss", enabled);
}

fn open_quick_css() {
    super::themes::open_quick_css_editor("");
}

fn open_settings_plugin(_: &'static str) {
    open_custom_view_modal("Settings", MODAL_SIZE_MD, super::plugins::modal);
}

fn clear_notification_log() {
    notifications::clear_log();
    let _ = redraw_view();
}

const CLEAR_LOG: Ask = Ask {
    title: "Are you sure?",
    message: "This will permanently remove every notification in the log. This action cannot be undone.",
    confirm: "Do it!",
    action: clear_notification_log,
};

fn delete_notification(id: &str, _: *mut c_void) {
    notifications::delete_entry(id);
    let _ = redraw_view();
}

// Year, month, day, hour and minute of a Unix time in the local zone.
#[cfg(windows)]
pub(crate) fn local_time(seconds: u64) -> [u16; 5] {
    unsafe extern "system" {
        fn FileTimeToSystemTime(file: *const u64, system: *mut [u16; 8]) -> i32;
        fn SystemTimeToTzSpecificLocalTime(zone: *const c_void, utc: *const [u16; 8], local: *mut [u16; 8]) -> i32;
    }
    // A FILETIME counts 100ns from 1601.
    let file = (seconds + 11_644_473_600) * 10_000_000;
    let (mut utc, mut local) = ([0; 8], [0; 8]);
    // SAFETY: both calls only fill the SYSTEMTIME they are given.
    unsafe {
        FileTimeToSystemTime(&file, &mut utc);
        SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local);
    }
    let [year, month, _, day, hour, minute, ..] = local;
    [year, month, day, hour, minute]
}

#[cfg(not(windows))]
pub(crate) fn local_time(seconds: u64) -> [u16; 5] {
    unsafe extern "C" {
        fn localtime_r(time: *const i64, out: *mut [i64; 8]) -> *mut c_void;
    }
    let time = seconds as i64;
    let mut out = [0i64; 8];
    // SAFETY: a struct tm is at most 56 bytes and starts with the ints read below.
    let [_, minute, hour, day, month, year, ..] = unsafe {
        localtime_r(&time, &mut out);
        out.as_ptr().cast::<[i32; 6]>().read()
    };
    [year + 1900, month + 1, day, hour, minute].map(|value| value as u16)
}

fn notification_log_modal(g: &Gpui, _: &str) -> Div {
    let entries = notifications::log_entries();
    let list = entries.as_array().map(Vec::as_slice).unwrap_or(&[]);
    let actions = g.style(g.flex(g.div()), |style| style.px::<2>(style.layout.gap, 8.0));
    let actions = g.button(actions, "Notification Settings", 0, open_notification_settings);
    let clear = g
        .confirm_button(
            || g.div(),
            "Clear Notification Log",
            2,
            1,
            None,
            list.is_empty(),
            &CLEAR_LOG,
        )
        .unwrap_or_else(|| g.button(g.div(), "Clear Notification Log", 2, clear_notification_log));
    let body = g.child(g.stack(12.0), g.child(actions, clear));
    if list.is_empty() {
        return g.child(body, g.text("No notifications yet", 14.0, 0.0, MUTED));
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let today = local_time(now);
    let yesterday = local_time(now.saturating_sub(86400));
    let mut log = g.stack(8.0);
    for entry in list {
        let title = entry["title"].as_str().unwrap_or("Kittycord").to_uppercase();
        let mut text = g.style(g.stack(4.0), |style| {
            style.flex_grow(1.0);
            style.flex_shrink(1.0);
            style.px::<1>(style.layout.min_size, 0.0);
        });
        text = g.child(text, g.text(&title, 14.0, 600.0, TEXT));
        if let Some(message) = entry["body"].as_str().filter(|text| !text.is_empty()) {
            text = g.child(text, g.text(message, 13.0, 0.0, MUTED));
        }
        let [year, month, day, hour, minute] = local_time(entry["timestamp"].as_u64().unwrap_or_default() / 1000);
        let clock = format!(
            "{}:{minute:02} {}",
            (hour + 11) % 12 + 1,
            if hour < 12 { "AM" } else { "PM" }
        );
        let date = if [year, month, day] == today[..3] {
            format!("Today at {clock}")
        } else if [year, month, day] == yesterday[..3] {
            format!("Yesterday at {clock}")
        } else {
            format!("{month:02}/{day:02}/{year} {clock}")
        };
        let stamp = g.style(g.flex(g.div()), |style| style.put(style.layout.justify_content, 3u8));
        text = g.child(text, g.child(stamp, g.text(&date, 11.0, 0.0, MUTED)));
        let mut row = g.style(g.flex(g.div()), |style| style.px::<2>(style.layout.gap, 12.0));
        if let Some((icon, _)) = entry["icon"].as_str().and_then(notifications::loaded_image) {
            row = g.child(row, g.raster_image(icon, 40.0, 6.0));
        }
        row = g.child(row, text);
        let cross = g.hover_icon("icons/XSmall.svg", 20.0, MUTED, TEXT);
        row = g.child(
            row,
            g.attach_left_click_owned(cross, entry["id"].as_str().unwrap_or_default(), delete_notification),
        );
        let mut card = g.child(g.card(8.0, 12.0, SURFACE, true), row);
        if let Some((image, aspect)) = entry["image"].as_str().and_then(notifications::loaded_image) {
            let height = (360.0 * aspect).min(180.0);
            card = g.child(card, g.wide_image(image, height / aspect, height));
        }
        let id = entry["id"].as_str().unwrap_or_default();
        log = g.child(log, g.attach_right_click_owned(card, id, delete_notification));
    }
    #[cfg(windows)]
    {
        g.child(body, g.menu_scroll(log, "equicord-notification-log", 420.0))
    }
    #[cfg(not(windows))]
    {
        g.child(body, log)
    }
}

pub fn open_notification_log() {
    open_custom_view_modal("Notification Log", MODAL_SIZE_MD, notification_log_modal);
}

fn set_notification_style(val: &'static str) {
    settings_model::put("notifications.useNative", serde_json::json!(val));
}

fn set_notification_position(val: &'static str) {
    settings_model::put("notifications.position", serde_json::json!(val));
}

const TIMEOUT_MARKERS: [f32; 6] = [0.0, 1000.0, 2500.0, 5000.0, 10000.0, 20000.0];
const LOG_LIMIT_MARKERS: [f32; 6] = [0.0, 25.0, 50.0, 75.0, 100.0, 200.0];

fn drag_notification_timeout(_: &str, fraction: f32, _: *mut c_void) {
    let millis = (fraction * 400.0).round() as u64 * 50;
    settings_model::put("notifications.timeout", serde_json::json!(millis));
    let _ = redraw_view();
}

fn drag_log_limit(_: &str, fraction: f32, _: *mut c_void) {
    let value = fraction * 200.0;
    let nearest = LOG_LIMIT_MARKERS
        .into_iter()
        .min_by(|a, b| (a - value).abs().total_cmp(&(b - value).abs()))
        .unwrap_or_default();
    settings_model::put("notifications.logLimit", serde_json::json!(nearest as u64));
    let _ = redraw_view();
}

fn set_missed(key: &'static str, enabled: bool) {
    settings_model::set(key, enabled);
}

fn notification_settings(g: &Gpui) -> Div {
    let current = |key: &str, default: &str| match settings_model::value(key) {
        Some(serde_json::Value::String(value)) => value,
        Some(value) => value.to_string(),
        None => default.to_owned(),
    };
    let style = current("notifications.useNative", "not-focused");
    let desktop_only = style == "always";
    let mut notif = g.stack(12.0);
    for (label, id, choices, value, disabled, choose) in [
        (
            "Notification Style",
            "eq-notif-style",
            STYLE_CHOICES.as_slice(),
            style,
            false,
            set_notification_style as fn(&'static str),
        ),
        (
            "Notification Position",
            "eq-notif-position",
            POSITION_CHOICES.as_slice(),
            current("notifications.position", "bottom-right"),
            desktop_only,
            set_notification_position,
        ),
    ] {
        notif = g.child(notif, g.text(label, 14.0, 600.0, TEXT));
        notif = g.child(notif, g.select(id, choices, &value, disabled, choose));
    }
    notif = g.child(
        notif,
        g.switch_row(
            "notifications.missed",
            "Missed Notification Count",
            "When refocusing discord a notification will popup with how you missed",
            settings_model::get_or("notifications.missed", true),
            set_missed,
        ),
    );
    let number = |key: &str, default: f32| {
        settings_model::value(key)
            .and_then(|value| value.as_f64())
            .map_or(default, |value| value as f32)
    };
    let timeout = number("notifications.timeout", 5000.0);
    let limit = number("notifications.logLimit", 50.0);
    notif = g.child(
        notif,
        g.text(
            &format!("Notification Timeout: {:.2}s", timeout / 1000.0),
            14.0,
            600.0,
            TEXT,
        ),
    );
    notif = g.child(
        notif,
        g.text("Set to 0s to never automatically time out", 13.0, 0.0, MUTED),
    );
    let marks = TIMEOUT_MARKERS.map(|millis| (millis, format!("{}s", millis / 1000.0)));
    notif = g.child(
        notif,
        g.slider(
            timeout,
            &marks,
            desktop_only,
            &format!("{}s", timeout / 1000.0),
            "notifications.timeout",
            drag_notification_timeout,
        ),
    );
    // A marker labelled after the maximum of 200 reads as unlimited.
    let shown = |limit: f32| {
        if limit == 200.0 {
            "\u{221e}".to_owned()
        } else {
            limit.to_string()
        }
    };
    notif = g.child(
        notif,
        g.text(&format!("Notification Log Limit: {}", shown(limit)), 14.0, 600.0, TEXT),
    );
    let marks = LOG_LIMIT_MARKERS.map(|limit| (limit, shown(limit)));
    g.child(
        notif,
        g.slider(
            limit,
            &marks,
            false,
            &shown(limit),
            "notifications.logLimit",
            drag_log_limit,
        ),
    )
}

fn notification_settings_modal(g: &Gpui, _: &str) -> Div {
    notification_settings(g)
}

fn open_notification_settings() {
    open_custom_view_modal("Notification Settings", MODAL_SIZE_MD, notification_settings_modal);
}

const STYLE_CHOICES: [Choice; 3] = [
    Choice {
        label: "Only use Desktop notifications when Discord is not focused",
        value: "not-focused",
        icon: None,
    },
    Choice {
        label: "Always use Desktop notifications",
        value: "always",
        icon: None,
    },
    Choice {
        label: "Always use Kittycord notifications",
        value: "never",
        icon: None,
    },
];

const POSITION_CHOICES: [Choice; 2] = [
    Choice {
        label: "Bottom Right",
        value: "bottom-right",
        icon: None,
    },
    Choice {
        label: "Top Right",
        value: "top-right",
        icon: None,
    },
];

pub fn render(g: &Gpui) -> Div {
    let text = |title, description| g.heading(SharedString::new(title), SharedString::new(description));
    let padding = if cfg!(windows) { 20.0 } else { 18.0 };
    let support = g.style(g.card(12.0, padding, SURFACE, true), |style| {
        style.put(style.layout.overflow, [2u8; 2]);
    });
    let support = g.child(support, g.rounded_fill_width_image(artwork::BANNER, 6.0));
    let support = g.child(support, g.card_text("Community", 16.0, true, false));
    let support = g.child(
        support,
        g.card_text(
            "Join the Kittycord Discord server for updates and support.",
            14.0,
            false,
            false,
        ),
    );
    let support = g.child(
        support,
        g.action_row(
            false,
            None,
            &[("Invite\u{2002}\u{2003}", "icons/LinkExternalSmall.svg", 37.0, invite)],
        ),
    );

    let actions = g.stack(10.0);
    let actions = g.child(
        actions,
        text(
            "Quick Actions",
            "Common actions you might want to perform. These shortcuts give you quick access to frequently used features without navigating through menus.",
        ),
    );
    let action_card = g.card(0.0, 6.0, SURFACE, true);
    let action_grid = g.action_grid(
        3,
        &[
            (
                "\u{2003}\u{2002}Notification Log",
                "icons/Paper.svg",
                96.0,
                open_notification_log,
            ),
            (
                "\u{2003}\u{2002}Edit QuickCSS",
                artwork::PAINTBRUSH,
                88.0,
                open_quick_css,
            ),
            (
                "\u{2003}\u{2002}Relaunch Discord",
                artwork::RESTART,
                101.0,
                relaunch::request,
            ),
            (
                "\u{2003}\u{2002}Open Settings Folder",
                artwork::FOLDER,
                120.0,
                open_settings_folder,
            ),
            ("\u{2003}\u{2002}View Source Code", artwork::GITHUB, 107.0, open_source),
        ],
    );
    let actions = g.child(actions, g.child(action_card, action_grid));

    let client = g.stack(16.0);
    let client = g.child(
        client,
        text(
            "Client Settings",
            "Configure how Kittycord behaves and integrates with Discord. These settings affect the Discord client's appearance and behavior.",
        ),
    );
    let settings_hint = g.rich_text(
        &[
            (
                "You can customize where this settings section appears in Discord's settings menu by configuring the",
                None,
            ),
            ("Settings Plugin.", Some("Settings")),
        ],
        14.0,
        BLUE,
        open_settings_plugin,
    );
    let mut client = g.child(client, g.notice("icons/CircleInformation.svg", BLUE, settings_hint));
    client = g.child(
        client,
        g.switch_row(
            "useQuickCss",
            "Enable Custom CSS",
            "Apply your configured QuickCSS",
            settings_model::get("useQuickCss"),
            toggle_quick_css,
        ),
    );
    client = g.child(
        client,
        g.switch_row(
            ANALYTICS.key,
            ANALYTICS.label,
            "Block Discord's tracking analytics",
            settings_model::get(ANALYTICS.key),
            set_restartable,
        ),
    );
    #[cfg(windows)]
    {
        client = g.child(
            client,
            g.switch_row(
                CTRL_Q.key,
                CTRL_Q.label,
                "Alternative to Alt+F4",
                settings_model::get(CTRL_Q.key),
                set_restartable,
            ),
        );
    }
    if RESTART.load(Ordering::Relaxed) {
        let banner = g.child(
            g.card(6.0, 12.0, SURFACE, true),
            g.text("Restart required to apply client settings.", 16.0, 600.0, TEXT),
        );
        let banner = g.child(banner, g.button(g.div(), "Restart Now", 0, relaunch::request));
        client = g.child(client, banner);
    }

    let content = g.child(g.stack(16.0), support);
    let contributor = recognition::user().is_some_and(|user| {
        badges::for_profile(&user.to_string(), "")
            .iter()
            .any(|badge| badge.source == badges::Source::Contributor)
    });
    let content = if contributor {
        let card = g.recognition_card(
            artwork::CONTRIBUTIONS,
            artwork::CONTRIBUTOR_EMOJI,
            138.0,
            [0.112, 0.74, 0.73, 1.0],
        );
        let card = g.child(card, g.card_text("Contributions", 14.0, false, true));
        let card = g.child(card, g.card_text("Thank you for contributing!", 16.0, true, true));
        let card = g.child(
            card,
            g.card_text(
                "Since you've contributed to Kittycord, you now have a cool new badge!",
                14.0,
                false,
                true,
            ),
        );
        let card = g.child(
            card,
            g.action_row(
                false,
                Some([0.10, 0.15, 0.10, 0.7]),
                &[(
                    "\u{2003}\u{2002}See what you've contributed to",
                    artwork::GITHUB,
                    176.0,
                    contributors,
                )],
            ),
        );
        g.child(content, card)
    } else {
        content
    };
    let content = g.child(content, actions);
    let content = g.child(content, g.divider());
    let mut content = g.child(content, client);

    if let Some(current) = notices::current() {
        let kind = current["type"].as_str().unwrap_or("GENERIC");
        let msg = current["message"].as_str().unwrap_or("Notice").to_owned();
        let btn = current["buttonText"].as_str().unwrap_or("Dismiss").to_owned();
        let notice_card = g.child(
            g.child(
                g.card(6.0, 12.0, SURFACE, true),
                g.text(&format!("Active Notice ({kind})"), 16.0, 600.0, TEXT),
            ),
            g.text(&msg, 14.0, 0.0, MUTED),
        );
        let notice_card = g.child(
            notice_card,
            g.button_for(g.div(), "eq-dismiss-notice", &btn, 1, dismiss_top_notice),
        );
        content = g.child(content, notice_card);
    }

    let notif = g.stack(12.0);
    let notif = g.child(
        notif,
        text(
            "Notification Settings",
            "Configure how Kittycord displays and logs notifications.",
        ),
    );
    let notif = g.child(notif, notification_settings(g));
    let notif = g.child(
        notif,
        g.button_for(g.div(), "eq-test-toast", "Send Test Notification", 1, send_test_toast),
    );
    content = g.child(content, g.divider());
    g.center(g.child(content, notif))
}
