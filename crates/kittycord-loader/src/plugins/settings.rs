use crate::api::settings_model::{self, Choice, Choices, Literal, Setting};
use crate::plugins::{Dev, Plugin};

pub const SETTINGS_LOCATION_KEY: &str = "plugins.Settings.settingsLocation";

const LOCATION_CHOICES: [Choice; 6] = [
    Choice {
        label: "At the very top",
        value: Literal::Text("top"),
    },
    Choice {
        label: "Below General",
        value: Literal::Text("belowGeneral"),
    },
    Choice {
        label: "Below Billing",
        value: Literal::Text("belowBilling"),
    },
    Choice {
        label: "Below Experience",
        value: Literal::Text("belowExperience"),
    },
    Choice {
        label: "Below Games & Apps",
        value: Literal::Text("belowGames"),
    },
    Choice {
        label: "At the very bottom",
        value: Literal::Text("bottom"),
    },
];

static SETTINGS: [Setting; 1] = [Setting {
    key: SETTINGS_LOCATION_KEY,
    label: "Settings Location",
    description: "Where to put the Kittycord settings section in Discord's settings menu.",
    default: Literal::Text("top"),
    choices: Choices::Options(&LOCATION_CHOICES),
    restart_needed: false,
    hidden: false,
    requires: None,
}];

pub static PLUGIN: Plugin = define_plugin! {
    name: "Settings",
    description: "Adds settings UI and debug info.",
    authors: &[
        Dev { name: "Kittycord contributors", id: 343383572805058560 },
        Dev { name: "thororen", id: 848339671629299742 },
    ],
    tags: &["Utility"],
    required: true,
    enabled_by_default: true,
    settings: &SETTINGS,
};

pub fn location() -> String {
    settings_model::value(SETTINGS_LOCATION_KEY)
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "top".to_owned())
}

fn on_setting_changed(key: &str) {
    if matches!(
        key,
        SETTINGS_LOCATION_KEY | "plugins.Declutter.enabled" | "plugins.Declutter.removeBillingSettings"
    ) {
        crate::components::settings::apply_section_location();
    }
}

pub fn register() {
    settings_model::on_change(on_setting_changed);
    crate::plugins::register(&PLUGIN);
}
