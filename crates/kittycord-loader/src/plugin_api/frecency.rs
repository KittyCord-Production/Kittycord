use std::sync::RwLock;

use serde_json::{Value, json};

use crate::bridge::b64_decode;

static PROTO: RwLock<Option<Vec<u8>>> = RwLock::new(None);

fn varint(buf: &mut &[u8]) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = buf.split_first()?;
        *buf = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn records(mut buf: &[u8]) -> Vec<(u64, &[u8], &[u8])> {
    let mut out = Vec::new();
    loop {
        let start = buf;
        let Some(tag) = varint(&mut buf) else { break };
        let len = match tag & 7 {
            0 => buf.iter().position(|b| b & 0x80 == 0).map(|i| i + 1),
            1 => Some(8),
            2 => varint(&mut buf).and_then(|n| usize::try_from(n).ok()),
            5 => Some(4),
            _ => None,
        };
        let Some(data) = len.and_then(|len| buf.get(..len)) else {
            break;
        };
        buf = &buf[data.len()..];
        out.push((tag >> 3, data, &start[..start.len() - buf.len()]));
    }
    out
}

pub fn ingest(event: &str, data: &Value) {
    let Ok(mut guard) = PROTO.write() else { return };
    if event == "READY" {
        *guard = None;
        return;
    }
    let settings = data.get("settings").unwrap_or(data);
    if event != "USER_SETTINGS_PROTO_UPDATE" || settings["type"].as_u64() != Some(2) {
        return;
    }
    let Some(proto) = settings["proto"].as_str() else {
        return;
    };
    let update = b64_decode(proto);
    if !data["partial"].as_bool().unwrap_or_default() {
        *guard = Some(update);
        return;
    }
    let Some(old) = guard.as_ref() else { return };
    let changed: Vec<u64> = records(&update).iter().map(|r| r.0).collect();
    let mut merged: Vec<u8> = records(old)
        .iter()
        .filter(|r| !changed.contains(&r.0))
        .flat_map(|r| r.2.iter().copied())
        .collect();
    merged.extend_from_slice(&update);
    *guard = Some(merged);
}

pub fn set(proto: &str) {
    if let Ok(mut guard) = PROTO.write() {
        *guard = Some(b64_decode(proto));
    }
}

pub fn current() -> String {
    let Some(proto) = PROTO.read().ok().and_then(|g| g.clone()) else {
        return "null".to_owned();
    };
    let favorites: Vec<_> = records(&proto)
        .into_iter()
        .filter(|r| r.0 == 2)
        .flat_map(|r| records(r.1))
        .collect();
    let hide_tooltip = favorites
        .iter()
        .rfind(|r| r.0 == 2)
        .and_then(|r| varint(&mut { r.1 }))
        .is_some_and(|v| v != 0);
    let mut gifs: Vec<(String, Value)> = Vec::new();
    for (_, entry, _) in favorites.iter().filter(|r| r.0 == 1) {
        let entry = records(entry);
        let url = entry
            .iter()
            .rfind(|r| r.0 == 1)
            .map_or_else(String::new, |r| String::from_utf8_lossy(r.1).into_owned());
        let mut gif = json!({ "format": 0, "src": "", "width": 0, "height": 0, "order": 0 });
        for (number, mut data, _) in entry.iter().filter(|r| r.0 == 2).flat_map(|r| records(r.1)) {
            let Some(&key) = ["format", "src", "width", "height", "order"].get(number.wrapping_sub(1) as usize) else {
                continue;
            };
            gif[key] = if number == 2 {
                json!(String::from_utf8_lossy(data))
            } else {
                json!(varint(&mut data).unwrap_or_default() as u32)
            };
        }
        gifs.retain(|(seen, _)| *seen != url);
        gifs.push((url, gif));
    }
    let gifs: Vec<String> = gifs.iter().map(|(url, gif)| format!("{}:{gif}", json!(url))).collect();
    format!(
        r#"{{"favoriteGifs":{{"gifs":{{{}}},"hideTooltip":{hide_tooltip}}}}}"#,
        gifs.join(",")
    )
}

#[cfg(test)]
pub fn reset() {
    if let Ok(mut guard) = PROTO.write() {
        *guard = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::local_net::base64_encode;

    fn len(number: u8, payload: &[u8]) -> Vec<u8> {
        [vec![number << 3 | 2, payload.len() as u8], payload.to_vec()].concat()
    }

    fn gif(url: &str, src: &str, order: u8) -> Vec<u8> {
        let value = [
            vec![0x08, 2],
            len(2, src.as_bytes()),
            vec![0x18, 0x80, 0x02, 0x20, 100, 0x28, order],
        ]
        .concat();
        len(1, &[len(1, url.as_bytes()), len(2, &value)].concat())
    }

    #[test]
    fn decodes_favorite_gifs_in_wire_order_and_merges_partial_updates() {
        reset();
        let favorites = len(
            2,
            &[
                gif("https://b.gif", "https://b.mp4", 2),
                gif("https://a.gif", "https://a.mp4", 1),
                vec![0x10, 1],
            ]
            .concat(),
        );
        let versions = len(1, &[0x08, 1]);
        ingest(
            "USER_SETTINGS_PROTO_UPDATE",
            &json!({ "settings": { "type": 2, "proto": base64_encode(&[versions.clone(), favorites].concat()) }, "partial": false }),
        );
        let value: Value = serde_json::from_str(&current()).unwrap();
        assert_eq!(value["favoriteGifs"]["hideTooltip"], true);
        assert_eq!(
            value["favoriteGifs"]["gifs"]["https://b.gif"],
            json!({ "format": 2, "src": "https://b.mp4", "width": 256, "height": 100, "order": 2 })
        );
        assert!(current().find("https://b.gif").unwrap() < current().find("https://a.gif").unwrap());

        ingest(
            "USER_SETTINGS_PROTO_UPDATE",
            &json!({ "settings": { "type": 1, "proto": base64_encode(&len(2, &[])) }, "partial": true }),
        );
        let partial = len(2, &gif("https://c.gif", "https://c.mp4", 3));
        ingest(
            "USER_SETTINGS_PROTO_UPDATE",
            &json!({ "settings": { "type": 2, "proto": base64_encode(&partial) }, "partial": true }),
        );
        assert_eq!(PROTO.read().unwrap().clone().unwrap(), [versions, partial].concat());
        let value: Value = serde_json::from_str(&current()).unwrap();
        assert_eq!(value["favoriteGifs"]["gifs"].as_object().unwrap().len(), 1);
        assert_eq!(value["favoriteGifs"]["hideTooltip"], false);

        ingest("READY", &json!({}));
        assert_eq!(current(), "null");
        set("");
        assert_eq!(current(), r#"{"favoriteGifs":{"gifs":{},"hideTooltip":false}}"#);
    }
}
