use serde_json::{Value, json};

use crate::api::settings_model;
use crate::components::settings::tabs::backup_restore::{self, Scope};
use crate::components::settings::tabs::cloud;

fn scope(payload: &Value) -> Result<Scope, String> {
    match payload["type"].as_str() {
        Some("all") => Ok(Scope::All),
        Some("plugins") => Ok(Scope::Plugins),
        Some("css") => Ok(Scope::Css),
        Some("datastore") => Ok(Scope::DataStore),
        _ => Err("the backup type is all, plugins, css or datastore".to_owned()),
    }
}

pub fn request(op: &str, payload: &Value, done: impl FnOnce(Result<Value, String>) + Send + 'static) {
    let (quiet, force) = (payload["quiet"] == true, payload["force"] == true);
    match op {
        "authorization" => cloud::authorization(move |found| done(Ok(json!(found.map(|(secret, _)| secret))))),
        "cloudAuth" => cloud::authorization(move |found| {
            done(Ok(json!(
                found.map(|(secret, id)| cloud::encode(format!("{secret}:{id}").as_bytes()))
            )));
        }),
        "download" => match scope(payload) {
            Ok(scope) => backup_restore::export_settings(scope, payload["minify"] == true, move |result| {
                done(result.map(|()| Value::Null))
            }),
            Err(err) => done(Err(err)),
        },
        "upload" => match scope(payload) {
            Ok(scope) => backup_restore::import_settings(scope, !quiet, move || done(Ok(Value::Null))),
            Err(err) => done(Err(err)),
        },
        _ => cloud::run(op, quiet, force, move |applied| done(Ok(json!(applied)))),
    }
}

pub fn dispatch(op: &str, payload: &Value) -> Result<Value, String> {
    match op {
        "status" => return Ok(cloud::status()),
        "export" => {
            settings_model::known()?;
            let mut exported: Value = serde_json::from_str(&backup_restore::build_export(scope(payload)?, false))
                .map_err(|err| err.to_string())?;
            if payload["syncDataStore"] == false
                && let Some(exported) = exported.as_object_mut()
            {
                exported.remove("dataStore");
            }
            let text = match payload["minify"] == true {
                true => serde_json::to_string(&exported),
                false => serde_json::to_string_pretty(&exported),
            };
            return Ok(Value::from(text.map_err(|err| err.to_string())?));
        }
        "import" => {
            let data = payload["data"].as_str().unwrap_or_default();
            if data.len() as u64 > backup_restore::IMPORT_LIMIT {
                return Err("that backup is too large".to_owned());
            }
            let json: Value = serde_json::from_str(data).map_err(|err| format!("Failed to parse JSON: {err}"))?;
            let scope = scope(payload)?;
            match scope {
                Scope::All if payload["cloud"] != true && json.get("settings").is_none() => {
                    return Err(
                        "Invalid Settings. Plugin settings is required for this import try a different one.".to_owned(),
                    );
                }
                Scope::Plugins if json.get("settings").is_none() => {
                    return Err("Plugin settings missing".to_owned());
                }
                _ => {}
            }
            backup_restore::import_json(json, scope)?;
        }
        "dirty" => return Ok(Value::from(cloud::dirty())),
        "setDirty" => cloud::set_dirty(payload["dirty"] == true),
        "direction" => cloud::set_direction(payload["direction"].as_str().unwrap_or_default())?,
        _ => return Err(format!("unknown settings sync op: {op}")),
    }
    Ok(json!(true))
}
