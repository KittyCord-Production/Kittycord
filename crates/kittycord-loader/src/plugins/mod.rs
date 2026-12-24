// Must precede the plugin modules so they can use it.
macro_rules! define_plugin {
    ($( $(#[$attr:meta])* $field:ident: $value:expr),* $(,)?) => {
        $crate::plugins::Plugin { $( $(#[$attr])* $field: $value,)* ..$crate::plugins::Plugin::DEFAULT }
    };
}
pub(crate) use define_plugin;

pub mod build_expiry;
#[cfg(any(windows, target_os = "macos"))]
pub mod devtools;
#[cfg(windows)]
pub mod kittycord_toolbox;
pub mod natives;
pub mod notrack;
pub mod settings;

use std::sync::RwLock;

use serde_json::Value;

use crate::api::settings_model::{self, Literal, Setting};
use crate::plugin_api::header_bar::registry::{self, HeaderBarButtonData};

#[cfg(windows)]
pub struct ToolboxAction {
    pub label: &'static str,
    pub run: fn(),
}

#[cfg_attr(not(windows), allow(dead_code))]
pub struct Dev {
    pub name: &'static str,
    pub id: u64,
}

#[cfg_attr(not(windows), allow(dead_code))]
pub struct Plugin {
    pub name: &'static str,
    pub description: &'static str,
    pub authors: &'static [Dev],
    pub tags: &'static [&'static str],
    pub restart_needed: bool,
    pub required: bool,
    pub vencord: bool,
    pub modified: bool,
    pub enabled_by_default: bool,
    pub userplugin: bool,
    pub header_bar_button: Option<HeaderBarButtonData>,
    #[cfg(windows)]
    pub toolbox_actions: &'static [ToolboxAction],
    pub settings: &'static [Setting],
}

impl Plugin {
    pub const DEFAULT: Plugin = Plugin {
        name: "",
        description: "",
        authors: &[],
        tags: &[],
        restart_needed: false,
        required: false,
        vencord: false,
        modified: false,
        enabled_by_default: false,
        userplugin: false,
        settings: &[],
        header_bar_button: None,
        #[cfg(windows)]
        toolbox_actions: &[],
    };

    pub fn key(&self) -> String {
        enabled_key(self.name)
    }

    pub fn enabled(&self) -> bool {
        is_enabled(self.name, self.required, self.enabled_by_default)
    }
}

fn enabled_key(name: &str) -> String {
    format!("plugins.{name}.enabled")
}

/// Whether a plugin runs. A required plugin always does. Any other follows the bool stored under
/// its `enabled` key, or its default when that key holds no bool.
pub fn resolve_enabled(required: bool, enabled_by_default: bool, stored: Option<&Value>) -> bool {
    required || stored.and_then(Value::as_bool).unwrap_or(enabled_by_default)
}

fn gate_only(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|value| value == "1")
}

fn is_enabled_with(required: bool, enabled_by_default: bool, stored: Option<&Value>, gate_only: bool) -> bool {
    required || (!gate_only && resolve_enabled(false, enabled_by_default, stored))
}

/// [`resolve_enabled`] with the value the settings store holds for `name`.
pub fn is_enabled(name: &str, required: bool, enabled_by_default: bool) -> bool {
    is_enabled_with(
        required,
        enabled_by_default,
        settings_model::value(&enabled_key(name)).as_ref(),
        gate_only(std::env::var_os("SUNBIRD_GATE_ONLY").as_deref()),
    )
}

static PLUGINS: RwLock<Vec<&'static Plugin>> = RwLock::new(Vec::new());

pub fn register(plugin: &'static Plugin) {
    if let Ok(mut plugins) = PLUGINS.write() {
        match plugins.iter_mut().find(|other| other.name == plugin.name) {
            Some(slot) => *slot = plugin,
            None => plugins.push(plugin),
        }
    }
    sync_header_bar(plugin);
}

pub fn unregister(name: &str) {
    if let Ok(mut plugins) = PLUGINS.write() {
        plugins.retain(|plugin| plugin.name != name);
    }
    registry::release(name);
}

fn sync_header_bar(plugin: &'static Plugin) {
    if !plugin.enabled() {
        registry::release(plugin.name);
    } else if let Some(button) = plugin.header_bar_button {
        registry::add(plugin.name, button);
    }
}

fn header_bar_setting_changed(key: &str) {
    if let Some(plugin) = key
        .strip_prefix("plugins.")
        .and_then(|name| name.strip_suffix(".enabled"))
        .and_then(|name| all().into_iter().find(|plugin| plugin.name == name))
    {
        sync_header_bar(plugin);
    }
}

pub fn all() -> Vec<&'static Plugin> {
    PLUGINS.read().map(|plugins| plugins.clone()).unwrap_or_default()
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn setting_keys() -> Vec<(String, Literal)> {
    let mut keys = Vec::new();
    for plugin in all() {
        keys.push((plugin.key(), Literal::Bool(plugin.enabled())));
        keys.extend(
            plugin
                .settings
                .iter()
                .filter(|setting| !matches!(setting.default, Literal::Component(None)))
                .map(|setting| (setting.key.to_owned(), setting.default)),
        );
    }
    keys
}

pub fn register_native() {
    natives::register_os();
    crate::api::settings_model::on_change(header_bar_setting_changed);
    crate::api::settings_model::on_change(crate::plugin_api::extensions::on_setting_changed);
    register(&notrack::PLUGIN);
    settings::register();
    #[cfg(any(windows, target_os = "macos"))]
    register(&devtools::PLUGIN);
    #[cfg(windows)]
    kittycord_toolbox::register();
    register(&build_expiry::PLUGIN);
    register(&crate::plugin_api::badges::plugin::PLUGIN);
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::api::settings_model::tests::Home;

    #[test]
    fn a_required_plugin_runs_whatever_is_stored() {
        assert!(resolve_enabled(true, false, Some(&json!(false))));
        assert!(resolve_enabled(true, false, None));
        assert!(resolve_enabled(true, true, Some(&json!("off"))));
    }

    #[test]
    fn a_stored_bool_beats_the_default() {
        assert!(resolve_enabled(false, false, Some(&json!(true))));
        assert!(!resolve_enabled(false, true, Some(&json!(false))));
    }

    #[test]
    fn the_default_applies_when_no_bool_is_stored() {
        assert!(resolve_enabled(false, true, None));
        assert!(!resolve_enabled(false, false, None));
        assert!(resolve_enabled(false, true, Some(&json!("false"))));
        assert!(!resolve_enabled(false, false, Some(&json!(1))));
    }

    #[test]
    fn gate_only_disables_optional_plugins_and_keeps_required_ones() {
        assert!(gate_only(Some(std::ffi::OsStr::new("1"))));
        assert!(!gate_only(Some(std::ffi::OsStr::new("0"))));
        assert!(!gate_only(None));
        assert!(!is_enabled_with(false, true, Some(&json!(true)), true));
        assert!(!is_enabled_with(false, false, None, true));
        assert!(is_enabled_with(true, false, Some(&json!(false)), true));
        assert!(is_enabled_with(false, true, Some(&json!(true)), false));
    }

    #[test]
    fn plugin_enabled_reads_its_own_key() {
        static REQUIRED: Plugin = Plugin {
            name: "TestRequiredRule",
            required: true,
            ..Plugin::DEFAULT
        };
        static DEFAULT_ON: Plugin = Plugin {
            name: "TestDefaultOnRule",
            enabled_by_default: true,
            ..Plugin::DEFAULT
        };
        let _home = Home::new("plugin-enabled");
        assert_eq!(REQUIRED.key(), "plugins.TestRequiredRule.enabled");
        settings_model::set(&REQUIRED.key(), false);
        assert!(REQUIRED.enabled());
        assert!(DEFAULT_ON.enabled());
        settings_model::set(&DEFAULT_ON.key(), false);
        assert!(!DEFAULT_ON.enabled());
        settings_model::put(&DEFAULT_ON.key(), json!("false"));
        assert!(DEFAULT_ON.enabled());
    }
}
