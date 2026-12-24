use crate::api::settings_model::{Choice, Choices, Literal, Setting};
use crate::log;
use serde_json::Value;

pub(super) fn leak(text: &str) -> &'static str {
    Box::leak(text.to_owned().into_boxed_str())
}

fn literal(value: &Value) -> Option<Literal> {
    match value {
        Value::Bool(value) => Some(Literal::Bool(*value)),
        Value::Number(value) => value.as_f64().map(Literal::Number),
        Value::String(value) => Some(Literal::Text(leak(value))),
        _ => None,
    }
}

pub(super) fn settings(name: &str, defined: &Value) -> &'static [Setting] {
    let mut out = Vec::new();
    for def in defined.as_array().into_iter().flatten() {
        let Some(key) = def["key"].as_str() else {
            continue;
        };
        if def["component"] == true {
            out.push(Setting {
                key: leak(&format!("plugins.{name}.{key}")),
                label: leak(def["label"].as_str().unwrap_or(key)),
                description: leak(def["description"].as_str().unwrap_or("")),
                default: Literal::Component((!def["default"].is_null()).then(|| leak(&def["default"].to_string()))),
                choices: Choices::Free,
                restart_needed: def["restartNeeded"] == true,
                hidden: def["hidden"] == true,
                requires: None,
            });
            continue;
        }
        if def["custom"] == true {
            let default_json = def["default"].to_string();
            out.push(Setting {
                key: leak(&format!("plugins.{name}.{key}")),
                label: leak(def["label"].as_str().unwrap_or(key)),
                description: leak(def["description"].as_str().unwrap_or("")),
                default: Literal::Custom(leak(&default_json)),
                choices: Choices::Free,
                restart_needed: def["restartNeeded"] == true,
                hidden: true,
                requires: None,
            });
            continue;
        }
        let Some(default) = literal(&def["default"]) else {
            log(&format!("{name}: setting {} has no usable default", def["key"]));
            continue;
        };
        let list: Vec<Choice> = def["choices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|choice| {
                Some(Choice {
                    label: leak(choice["label"].as_str()?),
                    value: literal(&choice["value"])?,
                })
            })
            .collect();
        let choices = match (list.is_empty(), def["marks"] == true, def["stick"] == true) {
            (true, ..) => Choices::Free,
            (false, true, true) => Choices::Steps(Vec::leak(list)),
            (false, true, false) => Choices::Marks(Vec::leak(list)),
            (false, false, _) => Choices::Options(Vec::leak(list)),
        };
        out.push(Setting {
            key: leak(&format!("plugins.{name}.{key}")),
            label: leak(def["label"].as_str().unwrap_or(key)),
            description: leak(def["description"].as_str().unwrap_or("")),
            default,
            choices,
            restart_needed: def["restartNeeded"] == true,
            hidden: def["hidden"] == true,
            requires: None,
        });
    }
    Vec::leak(out)
}
