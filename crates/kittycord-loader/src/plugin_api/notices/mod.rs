pub mod banner;

// Global top-of-app notice banner queue matching Equicord's @api/Notices.

use std::collections::VecDeque;
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub struct Notice {
    pub id: String,
    pub owner: String,
    pub color: String,
    pub message: String,
    pub button_text: String,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static QUEUE_LEN: AtomicUsize = AtomicUsize::new(0);
static QUEUE: RwLock<VecDeque<Notice>> = RwLock::new(VecDeque::new());

fn emit_dismiss(notice: &Notice) {
    crate::bridge::dispatch_event(
        "equicord:notice-dismiss",
        json!({
            "id": notice.id,
            "owner": notice.owner,
            "color": notice.color,
        }),
    );
    crate::components::gpui::redraw_workspace();
}

pub fn show(owner: &str, def: &Value) -> Result<String, String> {
    let message = def["message"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("notice.message is required")?
        .to_owned();
    let color = def["color"].as_str().unwrap_or("DEFAULT").to_owned();
    let button_text = def["buttonText"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Dismiss")
        .to_owned();
    let id = def["id"].as_str().filter(|id| !id.is_empty()).map_or_else(
        || format!("notice-{}", NEXT_ID.fetch_add(1, Ordering::Relaxed)),
        str::to_owned,
    );
    let mut q = QUEUE.write().unwrap_or_else(|e| e.into_inner());
    q.push_back(Notice {
        id: id.clone(),
        owner: owner.to_owned(),
        color,
        message,
        button_text,
    });
    QUEUE_LEN.store(q.len(), Ordering::Release);
    drop(q);
    crate::components::gpui::redraw_workspace();
    Ok(id)
}

pub fn pop() -> Option<Value> {
    let mut q = QUEUE.write().unwrap_or_else(|e| e.into_inner());
    let popped = q.pop_front();
    QUEUE_LEN.store(q.len(), Ordering::Release);
    drop(q);
    if let Some(notice) = popped {
        emit_dismiss(&notice);
        Some(to_json(notice))
    } else {
        None
    }
}

pub fn dismiss(id: &str) -> bool {
    let mut q = QUEUE.write().unwrap_or_else(|e| e.into_inner());
    let mut removed = Vec::new();
    q.retain(|n| {
        if n.id == id {
            removed.push(n.clone());
            false
        } else {
            true
        }
    });
    QUEUE_LEN.store(q.len(), Ordering::Release);
    drop(q);
    for notice in &removed {
        emit_dismiss(notice);
    }
    !removed.is_empty()
}

pub fn current() -> Option<Value> {
    if QUEUE_LEN.load(Ordering::Acquire) == 0 {
        return None;
    }
    let q = QUEUE.read().unwrap_or_else(|e| e.into_inner());
    q.front().cloned().map(to_json)
}

pub fn current_notice() -> Option<Notice> {
    if QUEUE_LEN.load(Ordering::Acquire) == 0 {
        return None;
    }
    let q = QUEUE.read().unwrap_or_else(|e| e.into_inner());
    q.front().cloned()
}

pub fn trigger_action(id: &str) -> bool {
    let q = QUEUE.read().unwrap_or_else(|e| e.into_inner());
    let Some(notice) = q.iter().find(|n| n.id == id).cloned() else {
        return false;
    };
    drop(q);
    crate::bridge::dispatch_event(
        "equicord:notice-action",
        json!({
            "id": notice.id,
            "owner": notice.owner,
            "color": notice.color,
        }),
    );
    true
}

pub fn list() -> Value {
    let q = QUEUE.read().unwrap_or_else(|e| e.into_inner());
    Value::Array(q.iter().cloned().map(to_json).collect())
}

pub fn clear_owner(owner: &str) {
    let mut q = QUEUE.write().unwrap_or_else(|e| e.into_inner());
    let before = q.len();
    q.retain(|n| n.owner != owner);
    QUEUE_LEN.store(q.len(), Ordering::Release);
    let removed = q.len() != before;
    drop(q);
    if removed {
        crate::components::gpui::redraw_workspace();
    }
}

fn to_json(n: Notice) -> Value {
    json!({
        "id": n.id,
        "owner": n.owner,
        "color": n.color,
        "message": n.message,
        "buttonText": n.button_text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notice_queue_fifo_dismiss_and_cleanup() {
        let id1 = show("NoticeTest", &json!({ "message": "First", "buttonText": "Got it" })).unwrap();
        let id2 = show("NoticeTest", &json!({ "color": "WARNING", "message": "Second" })).unwrap();
        assert_eq!(current().unwrap()["id"], id1);
        assert!(dismiss(&id1));
        assert_eq!(current().unwrap()["id"], id2);
        assert_eq!(pop().unwrap()["message"], "Second");
        let _ = show("NoticeTest", &json!({ "message": "Third" })).unwrap();
        assert_eq!(
            show("NoticeTest", &json!({ "id": "custom", "message": "Fourth" })).unwrap(),
            "custom"
        );
        clear_owner("NoticeTest");
        assert!(list().as_array().unwrap().iter().all(|n| n["owner"] != "NoticeTest"));
    }
}
