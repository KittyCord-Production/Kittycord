use std::sync::{Mutex, Once};

use serde_json::{Map, Value};

use crate::api::gateway::{self, Owner, Verdict};
use crate::api::state;

static ACTIVITIES: Mutex<Vec<(String, Value)>> = Mutex::new(Vec::new());
static PHOENIX_PRESENCE: Mutex<Option<Map<String, Value>>> = Mutex::new(None);
static LISTEN: Once = Once::new();

fn same(a: &Value, b: &Value) -> bool {
    ["name", "type", "application_id"]
        .iter()
        .all(|key| a.get(key).filter(|v| !v.is_null()) == b.get(key).filter(|v| !v.is_null()))
}

fn merge(presence: &mut Map<String, Value>) -> bool {
    let local = ACTIVITIES.lock().unwrap_or_else(|e| e.into_inner());
    let mut changed = false;
    if let Some(Value::Array(list)) = presence.get_mut("activities") {
        let before = list.len();
        list.retain(|a| !local.iter().any(|(_, ours)| same(a, ours)));
        changed = list.len() != before;
    }
    *PHOENIX_PRESENCE.lock().unwrap_or_else(|e| e.into_inner()) = Some(presence.clone());
    if local.is_empty() {
        return changed;
    }
    let list = presence.entry("activities").or_insert_with(|| Value::Array(Vec::new()));
    let Value::Array(list) = list else { return changed };
    list.extend(local.iter().map(|(_, activity)| activity.clone()));
    true
}

fn outgoing(_: &str, payload: &str) -> Verdict {
    let Ok(mut frame) = serde_json::from_str::<Value>(payload) else {
        return Verdict::Pass;
    };
    let presence = if frame["op"].as_u64() == Some(2) {
        frame["d"].get_mut("presence")
    } else {
        frame.get_mut("d")
    };
    let Some(Value::Object(presence)) = presence else {
        return Verdict::Pass;
    };
    if merge(presence) {
        Verdict::Replace(frame.to_string())
    } else {
        Verdict::Pass
    }
}

pub fn set(args: &Value) -> Result<Value, String> {
    let id = args[0].as_str().ok_or("setLocalActivity expects an id string")?;
    let activity = &args[1];
    if !activity.is_null() && !activity.is_object() {
        return Err("setLocalActivity expects an activity object or null".to_owned());
    }
    LISTEN.call_once(|| {
        let owner = Owner::new();
        gateway::before(owner, "equicord:out:PRESENCE_UPDATE", outgoing);
        gateway::before(owner, "equicord:out:IDENTIFY", outgoing);
    });
    {
        let mut local = ACTIVITIES.lock().unwrap_or_else(|e| e.into_inner());
        let at = local.iter().position(|(key, _)| key == id);
        match at {
            Some(at) if activity.is_null() => {
                local.remove(at);
            }
            Some(at) if local[at].1 == *activity => return Ok(Value::Bool(true)),
            Some(at) => local[at].1 = activity.clone(),
            None if activity.is_null() => return Ok(Value::Bool(true)),
            None => local.push((id.to_owned(), activity.clone())),
        }
    }
    let base = PHOENIX_PRESENCE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut presence = base.unwrap_or_else(|| {
        let mut seed: Map<String, Value> =
            serde_json::from_str(&state::query_json("status", "", "")).unwrap_or_default();
        seed.insert("since".to_owned(), Value::from(0));
        seed.insert("afk".to_owned(), Value::Bool(false));
        seed
    });
    merge(&mut presence);
    gateway::enqueue_send(3, &Value::Object(presence))?;
    Ok(Value::Bool(true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn adds_local_activities_to_phoenix_ones_once() {
        let ours = json!({ "name": "Gensokyo Radio", "type": 2, "application_id": "1" });
        *ACTIVITIES.lock().unwrap() = vec![("RichPresence_GR".to_owned(), ours.clone())];
        let game = json!({ "name": "Game", "type": 0 });
        let frame =
            json!({ "op": 3, "name": "PRESENCE_UPDATE", "d": { "status": "idle", "activities": [game, ours] } });
        let Verdict::Replace(sent) = outgoing("", &frame.to_string()) else {
            panic!("expected Replace");
        };
        let sent: Value = serde_json::from_str(&sent).unwrap();
        assert_eq!(sent["d"]["activities"], json!([game, ours]));
        assert_eq!(sent["d"]["status"], "idle");
        assert_eq!(
            PHOENIX_PRESENCE.lock().unwrap().as_ref().unwrap()["activities"],
            json!([game])
        );

        let identify = json!({ "op": 2, "name": "IDENTIFY", "d": { "token": "t", "presence": { "activities": [] } } });
        let Verdict::Replace(sent) = outgoing("", &identify.to_string()) else {
            panic!("expected Replace");
        };
        let sent: Value = serde_json::from_str(&sent).unwrap();
        assert_eq!(sent["d"]["presence"]["activities"], json!([ours]));
        assert_eq!(sent["d"]["token"], "t");

        ACTIVITIES.lock().unwrap().clear();
        let plain = json!({ "op": 3, "d": { "activities": [game] } });
        assert!(matches!(outgoing("", &plain.to_string()), Verdict::Pass));
        *PHOENIX_PRESENCE.lock().unwrap() = None;
    }
}
