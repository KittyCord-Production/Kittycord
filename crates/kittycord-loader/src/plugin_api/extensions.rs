// Unified generic UI extension points registry matching original Equicord's
// @api/ContextMenu, @api/MessageDecorations, @api/MessageAccessories,
// @api/MessagePopover, @api/ChatButtons, @api/UserArea, @api/HeaderBar,
// @api/MemberListDecorators, @api/ServerList, @api/NicknameIcons, and
// @api/ProfileSections. Zero plugin-specific code in Rust: every slot stores
// generic declarative metadata / UiNode descriptors owned by a plugin and
// automatically cleaned up on stop/reload.

use std::collections::BTreeMap;
use std::sync::RwLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use serde_json::{Value, json};

static LAST_PROFILE_USER_ID: AtomicU64 = AtomicU64::new(0);
static LAST_MESSAGE_ID: AtomicU64 = AtomicU64::new(0);
static LAST_CHANNEL_ID: AtomicU64 = AtomicU64::new(0);
static LAST_GUILD_ID: AtomicU64 = AtomicU64::new(0);

#[inline]
pub fn is_snowflake(id: u64) -> bool {
    id >= (1u64 << 50) && id != u64::MAX
}

pub fn record_profile_user(user_id: u64) {
    if is_snowflake(user_id) {
        LAST_PROFILE_USER_ID.store(user_id, Ordering::Relaxed);
    }
}

pub fn record_active_channel(channel_id: u64) {
    if is_snowflake(channel_id) {
        LAST_CHANNEL_ID.store(channel_id, Ordering::Relaxed);
        match crate::api::state::channel_guild_id(channel_id) {
            Some(gid) if is_snowflake(gid) => LAST_GUILD_ID.store(gid, Ordering::Relaxed),
            _ => LAST_GUILD_ID.store(0, Ordering::Relaxed),
        }
        crate::api::state::hydrate_channel_async(channel_id);
    }
}

#[cfg(test)]
pub fn clear_active_channel() {
    LAST_CHANNEL_ID.store(0, Ordering::Relaxed);
    LAST_GUILD_ID.store(0, Ordering::Relaxed);
}

#[allow(dead_code)]
pub fn record_active_guild(guild_id: u64) {
    if is_snowflake(guild_id) {
        LAST_GUILD_ID.store(guild_id, Ordering::Relaxed);
        crate::api::state::hydrate_guild_async(guild_id);
    } else if guild_id == 0 || guild_id == u64::MAX {
        LAST_GUILD_ID.store(0, Ordering::Relaxed);
    }
}

pub fn record_hovered_message(message_id: u64, channel_id: u64, guild_id: u64) {
    if is_snowflake(message_id) {
        LAST_MESSAGE_ID.store(message_id, Ordering::Relaxed);
    }
    if is_snowflake(channel_id) {
        LAST_CHANNEL_ID.store(channel_id, Ordering::Relaxed);
    }
    if is_snowflake(guild_id) {
        LAST_GUILD_ID.store(guild_id, Ordering::Relaxed);
    } else if guild_id == u64::MAX {
        LAST_GUILD_ID.store(0, Ordering::Relaxed);
    } else if is_snowflake(channel_id) {
        match crate::api::state::channel_guild_id(channel_id) {
            Some(gid) if is_snowflake(gid) => LAST_GUILD_ID.store(gid, Ordering::Relaxed),
            _ if guild_id == 0 => LAST_GUILD_ID.store(0, Ordering::Relaxed),
            _ => {}
        }
    } else if guild_id == 0 {
        LAST_GUILD_ID.store(0, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LiveUiContext {
    pub user_id: u64,
    pub message_id: u64,
    pub channel_id: u64,
    pub guild_id: u64,
}

pub fn live_context() -> LiveUiContext {
    let channel_id = LAST_CHANNEL_ID.load(Ordering::Relaxed);
    let mut guild_id = LAST_GUILD_ID.load(Ordering::Relaxed);
    if guild_id == 0
        && is_snowflake(channel_id)
        && let Some(gid) = crate::api::state::channel_guild_id(channel_id)
        && is_snowflake(gid)
    {
        LAST_GUILD_ID.store(gid, Ordering::Relaxed);
        guild_id = gid;
    }
    LiveUiContext {
        user_id: LAST_PROFILE_USER_ID.load(Ordering::Relaxed),
        message_id: LAST_MESSAGE_ID.load(Ordering::Relaxed),
        channel_id,
        guild_id,
    }
}

pub fn add_click_modifiers(payload: &mut Value) {
    #[cfg(windows)]
    let held = |key| {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetKeyState(key: i32) -> i16;
        }
        // SAFETY: GetKeyState only reads the calling thread's keyboard state.
        unsafe { GetKeyState(key) < 0 }
    };
    #[cfg(not(windows))]
    let held = |_: i32| false;
    payload["shiftKey"] = json!(held(0x10));
    payload["ctrlKey"] = json!(held(0x11));
    payload["altKey"] = json!(held(0x12));
    payload["metaKey"] = json!(held(0x5B) || held(0x5C));
}

pub const VALID_SLOTS: &[&str] = &[
    "context_menu",
    "message_decoration",
    "message_accessory",
    "message_popover",
    "chat_button",
    "user_area",
    "header_bar",
    "member_list",
    "server_list",
    "nickname_icon",
    "profile_section",
    "expression_picker",
    "gif_picker",
];

#[derive(Clone, Debug)]
pub struct ExtensionEntry {
    pub slot: String,
    pub target: String, // e.g. context menu navId ("message", "user-context"), or "" for global slots
    pub id: String,
    pub owner: String,
    pub meta: Value,
    pub hidden: bool,
}

static REGISTRY: RwLock<Vec<ExtensionEntry>> = RwLock::new(Vec::new());
static ACTIVE_SLOTS: AtomicU32 = AtomicU32::new(0);

#[inline]
fn slot_bit(slot: &str) -> u32 {
    match slot {
        "context_menu" => 1 << 0,
        "message_decoration" => 1 << 1,
        "message_accessory" => 1 << 2,
        "message_popover" => 1 << 3,
        "chat_button" => 1 << 4,
        "user_area" => 1 << 5,
        "header_bar" => 1 << 6,
        "member_list" => 1 << 7,
        "server_list" => 1 << 8,
        "nickname_icon" => 1 << 9,
        "profile_section" => 1 << 10,
        "expression_picker" => 1 << 11,
        "gif_picker" => 1 << 12,
        _ => 0,
    }
}

fn recompute_active_slots(reg: &[ExtensionEntry]) {
    let mut mask = 0u32;
    for e in reg {
        if !e.hidden {
            mask |= slot_bit(&e.slot);
        }
    }
    ACTIVE_SLOTS.store(mask, Ordering::Release);
}

pub fn register(owner: &str, slot: &str, target: &str, id: &str, meta: Value) -> Result<(), String> {
    if !VALID_SLOTS.contains(&slot) {
        return Err(format!("unknown UI extension slot: {slot}"));
    }
    let accessory_factory =
        slot == "message_accessory" && meta[super::message_accessories::FACTORY].as_bool() == Some(true);
    let global_factory = accessory_factory && target.is_empty();
    let id = if global_factory { id } else { id.trim() };
    if id.is_empty() && !global_factory {
        return Err("extension id is required".to_owned());
    }
    let hidden = is_hidden(slot, owner, id);
    let mut reg = REGISTRY.write().unwrap_or_else(|e| e.into_inner());
    if slot == "message_accessory" {
        let scoped = reg
            .iter()
            .position(|entry| entry.owner == owner && entry.slot == slot && entry.target == target && entry.id == id);
        // Factory identifiers share one namespace. Replace the entry in place,
        // since changing its order also changes successive splice positions.
        let factory = if global_factory {
            reg.iter().position(|entry| is_global_accessory_factory(entry, id))
        } else {
            None
        };
        if let Some(index) = factory.or(scoped) {
            let entry = &mut reg[index];
            let factory_changed = accessory_factory || super::message_accessories::is_factory(entry);
            let previous_owner = std::mem::replace(&mut entry.owner, owner.to_owned());
            entry.meta = meta;
            entry.hidden = hidden;
            if let Some(scoped) = scoped.filter(|&scoped| scoped != index) {
                reg.remove(scoped);
            }
            recompute_active_slots(&reg);
            drop(reg);
            redraw_accessories(factory_changed);
            if factory == Some(index) && previous_owner != owner {
                retire_accessory_factory(previous_owner, id.to_owned());
            }
            return Ok(());
        }
    }
    reg.retain(|e| !(e.owner == owner && e.slot == slot && e.target == target && e.id == id));
    reg.push(ExtensionEntry {
        slot: slot.to_owned(),
        target: target.to_owned(),
        id: id.to_owned(),
        owner: owner.to_owned(),
        meta,
        hidden,
    });
    let row_factory = slot != "message_accessory" && reg.last().is_some_and(super::message_accessories::is_factory);
    recompute_active_slots(&reg);
    drop(reg);
    if slot == "chat_button" {
        crate::plugin_api::chat_buttons::sync_menu();
    }
    if slot == "message_accessory" || row_factory {
        redraw_accessories(accessory_factory || row_factory);
    }
    if slot == "header_bar" {
        crate::components::gpui::redraw_workspace();
    }
    Ok(())
}

fn is_global_accessory_factory(entry: &ExtensionEntry, id: &str) -> bool {
    entry.slot == "message_accessory"
        && entry.target.is_empty()
        && entry.id == id
        && super::message_accessories::is_factory(entry)
}

pub(crate) fn unregister_accessory_factory(id: &str) -> bool {
    let mut reg = REGISTRY.write().unwrap_or_else(|error| error.into_inner());
    let Some(index) = reg.iter().position(|entry| is_global_accessory_factory(entry, id)) else {
        return false;
    };
    let entry = reg.remove(index);
    recompute_active_slots(&reg);
    drop(reg);
    redraw_accessories(true);
    retire_accessory_factory(entry.owner, entry.id);
    true
}

fn retire_accessory_factory(owner: String, id: String) {
    crate::bridge::dispatch_event(
        "equicord:message-accessory-retired",
        json!({ "owner": owner, "id": id }),
    );
}

pub fn unregister(owner: &str, slot: &str, target: &str, id: &str) -> bool {
    let mut reg = REGISTRY.write().unwrap_or_else(|e| e.into_inner());
    let before = reg.len();
    let mut factory_removed = false;
    reg.retain(|entry| {
        let remove = entry.owner == owner && entry.slot == slot && entry.target == target && entry.id == id;
        factory_removed |= remove && slot == "message_accessory" && super::message_accessories::is_factory(entry);
        !remove
    });
    let changed = reg.len() != before;
    if changed {
        recompute_active_slots(&reg);
    }
    drop(reg);
    if changed && slot == "chat_button" {
        crate::plugin_api::chat_buttons::sync_menu();
    }
    if changed && slot == "message_accessory" {
        redraw_accessories(factory_removed);
    }
    changed
}

/// Merge `patch` fields into an existing registered UI extension's `meta` object.
/// Enables dynamic inline text, labels, badge counters, and `UiNode` updates without
/// unregistering or losing click handlers.
pub fn update(owner: &str, slot: &str, target: &str, id: &str, patch: Value) -> bool {
    let redraw = patch.get("menu").is_some() || (slot == "chat_button" && patch.get("chatBarButtonWrapper").is_some());
    let mut reg = REGISTRY.write().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = reg
        .iter_mut()
        .find(|e| e.owner == owner && e.slot == slot && e.target == target && e.id == id)
    else {
        return false;
    };
    if let (Some(dst), Some(src)) = (entry.meta.as_object_mut(), patch.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    } else {
        entry.meta = patch;
    }
    drop(reg);
    #[cfg(all(windows, target_arch = "x86_64"))]
    if slot == "gif_picker" {
        crate::components::gif_picker::redraw();
    }
    if slot == "expression_picker" {
        crate::components::expression_picker::redraw();
    }
    if slot == "message_accessory" {
        redraw_accessories(false);
    }
    if redraw {
        crate::components::gpui::redraw_workspace();
    }
    true
}

pub fn clear_owner(owner: &str) {
    let mut reg = REGISTRY.write().unwrap_or_else(|e| e.into_inner());
    let before = reg.len();
    let mut accessories_removed = false;
    let mut factory_removed = false;
    reg.retain(|entry| {
        if entry.owner != owner {
            return true;
        }
        if entry.slot == "message_accessory" {
            accessories_removed = true;
            factory_removed |= super::message_accessories::is_factory(entry);
        }
        false
    });
    if reg.len() != before {
        recompute_active_slots(&reg);
        drop(reg);
        crate::plugin_api::chat_buttons::sync_menu();
        if accessories_removed {
            redraw_accessories(factory_removed);
        }
    }
}

fn redraw_accessories(factory_changed: bool) {
    if factory_changed {
        super::message_accessories::registry_changed();
    } else {
        super::message_decorations::request_redraw();
    }
}

pub fn hidden_key(slot: &str, owner: &str, id: &str) -> String {
    format!("uiElements.hidden.{slot}.{owner}.{id}")
}

// Equicord's switch for a plugin's buttons, `uiElements.<kind>.<name>.enabled`.
fn equicord_switch(slot: &str, name: &str) -> Option<String> {
    let kind = match slot {
        "chat_button" => "chatBarButtons",
        "message_popover" => "messagePopoverButtons",
        _ => return None,
    };
    Some(format!("uiElements.{kind}.{name}.enabled"))
}

fn switched_off(slot: &str, name: &str) -> bool {
    equicord_switch(slot, name).is_some_and(|key| crate::api::settings_model::value(&key) == Some(Value::Bool(false)))
}

pub fn is_hidden(slot: &str, owner: &str, id: &str) -> bool {
    crate::api::settings_model::get_or(&hidden_key(slot, owner, id), false)
        || switched_off(slot, owner)
        || switched_off(slot, id)
}

pub fn on_setting_changed(key: &str) {
    if !key.starts_with("uiElements.") {
        return;
    }
    let mut reg = REGISTRY.write().unwrap_or_else(|e| e.into_inner());
    for e in reg.iter_mut() {
        e.hidden = is_hidden(&e.slot, &e.owner, &e.id);
    }
    recompute_active_slots(&reg);
    drop(reg);
    crate::plugin_api::chat_buttons::sync_menu();
}

pub fn set_hidden(slot: &str, owner: &str, id: &str, hidden: bool) {
    crate::api::settings_model::set(&hidden_key(slot, owner, id), hidden);
    // The switch stands for all of a plugin's buttons, so it follows a single one and otherwise only lets go.
    let only = all_entries()
        .iter()
        .filter(|e| e.slot == slot && e.owner == owner)
        .count()
        == 1;
    for name in [owner, id] {
        if let Some(key) = equicord_switch(slot, name)
            && (only && name == owner || !hidden && switched_off(slot, name))
        {
            crate::api::settings_model::set(&key, !hidden);
        }
    }
    let mut reg = REGISTRY.write().unwrap_or_else(|e| e.into_inner());
    let mut factory_changed = false;
    for e in reg.iter_mut() {
        if e.slot == slot && e.owner == owner && e.id == id {
            factory_changed |= e.hidden != hidden && super::message_accessories::is_factory(e);
            e.hidden = hidden;
        }
    }
    recompute_active_slots(&reg);
    drop(reg);
    if slot == "chat_button" {
        crate::plugin_api::chat_buttons::sync_menu();
    }
    if slot == "message_accessory" || factory_changed {
        redraw_accessories(factory_changed);
    }
}

pub fn all_entries() -> Vec<ExtensionEntry> {
    REGISTRY.read().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn has_visible_slot(slot: &str) -> bool {
    ACTIVE_SLOTS.load(Ordering::Acquire) & slot_bit(slot) != 0
}

pub fn visible_for_slot(slot: &str) -> Vec<ExtensionEntry> {
    let [found] = visible_matching([slot], |_| true);
    found
}

/// The visible entries of `slot`, lowest `priority` first, ties in registry order.
pub fn visible_by_priority(slot: &str) -> Vec<ExtensionEntry> {
    let mut entries = visible_for_slot(slot);
    entries.sort_by(|a, b| {
        let priority = |entry: &ExtensionEntry| entry.meta["priority"].as_f64().unwrap_or(0.0);
        priority(a).total_cmp(&priority(b))
    });
    entries
}

/// The visible entries of each of `slots` that pass `keep`, in registry order, from one registry read.
/// `keep` runs under the read lock, so it must not call back into the registry or into Phoenix.
pub fn visible_matching<const N: usize>(
    slots: [&str; N],
    keep: impl Fn(&ExtensionEntry) -> bool,
) -> [Vec<ExtensionEntry>; N] {
    let mut found = std::array::from_fn(|_| Vec::new());
    if !slots.iter().any(|slot| has_visible_slot(slot)) {
        return found;
    }
    let reg = REGISTRY.read().unwrap_or_else(|e| e.into_inner());
    for entry in reg.iter().filter(|e| !e.hidden) {
        if let Some(index) = slots.iter().position(|slot| entry.slot == *slot)
            && keep(entry)
        {
            found[index].push(entry.clone());
        }
    }
    found
}

/// Extract a trailing 17..=20-digit Discord snowflake from an extension `id` such as
/// `"songlink-123456789012345678"` or `"translation:123456789012345678"`.
pub fn trailing_snowflake(id: &str) -> Option<&str> {
    let sep = id.rfind(['-', ':', '/'])?;
    let suffix = &id[sep + 1..];
    if (17..=20).contains(&suffix.len()) && suffix.bytes().all(|b| b.is_ascii_digit()) {
        Some(suffix)
    } else {
        None
    }
}

/// Returns `true` when an extension entry applies to the given entity context.
///
/// Entries scoped via `entry.target`, `meta.messageId`, `meta.userId`, `meta.channelId`,
/// `meta.guildId`, or a trailing snowflake in `entry.id` only match rows/views carrying
/// that entity ID; unscoped global entries match everywhere.
pub fn entry_matches_context(entry: &ExtensionEntry, msg_id: &str, ch_id: &str, guild_id: &str, user_id: &str) -> bool {
    let matches_any = |needle: &str| {
        (!msg_id.is_empty() && needle == msg_id)
            || (!ch_id.is_empty() && needle == ch_id)
            || (!guild_id.is_empty() && needle == guild_id)
            || (!user_id.is_empty() && needle == user_id)
    };
    let target = entry.target.trim();
    if !target.is_empty() {
        return matches_any(target);
    }
    if let Some(mid) = entry.meta["messageId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return !msg_id.is_empty() && mid == msg_id;
    }
    if let Some(uid) = entry.meta["userId"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return !user_id.is_empty() && uid == user_id;
    }
    if let Some(cid) = entry.meta["channelId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return !ch_id.is_empty() && cid == ch_id;
    }
    if let Some(gid) = entry.meta["guildId"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return !guild_id.is_empty() && gid == guild_id;
    }
    if let Some(sf) = trailing_snowflake(&entry.id) {
        return matches_any(sf);
    }
    true
}

pub fn list(slot: Option<&str>, target: Option<&str>) -> Value {
    let reg = REGISTRY.read().unwrap_or_else(|e| e.into_inner());
    let items: Vec<Value> = reg
        .iter()
        .filter(|e| slot.is_none_or(|s| e.slot == s))
        .filter(|e| target.filter(|t| !t.is_empty()).is_none_or(|t| e.target == t))
        .map(|e| {
            json!({
                "slot": e.slot,
                "target": e.target,
                "id": e.id,
                "owner": e.owner,
                "meta": e.meta,
                "hidden": e.hidden,
            })
        })
        .collect();
    Value::Array(items)
}

pub fn counts() -> Value {
    let reg = REGISTRY.read().unwrap_or_else(|e| e.into_inner());
    let mut map = BTreeMap::<String, usize>::new();
    for e in reg.iter() {
        *map.entry(e.slot.clone()).or_insert(0) += 1;
    }
    json!(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Registered(&'static str);

    impl Drop for Registered {
        fn drop(&mut self) {
            set_hidden("chat_button", self.0, "silent-btn", false);
            clear_owner(self.0);
        }
    }

    #[test]
    fn one_read_of_several_slots_finds_the_visible_entries_of_each() {
        let _lock = crate::api::settings_model::tests::LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let owner = "ExtMatchPlugin";
        for (slot, id) in [
            ("message_decoration", "keep-a"),
            ("nickname_icon", "keep-b"),
            ("message_decoration", "drop-c"),
            ("message_popover", "keep-d"),
            ("chat_button", "keep-e"),
            ("message_decoration", "keep-f"),
        ] {
            register(owner, slot, "", id, json!({})).unwrap();
        }
        set_hidden("message_decoration", owner, "keep-f", true);
        let slots = [
            "message_decoration",
            "nickname_icon",
            "message_accessory",
            "message_popover",
        ];
        let keep = |e: &ExtensionEntry| e.owner == owner && e.id.starts_with("keep");
        let names = |entries: &[ExtensionEntry]| entries.iter().map(|e| e.id.clone()).collect::<Vec<_>>();

        let found = visible_matching(slots, keep);
        assert_eq!(names(&found[0]), ["keep-a"]);
        assert_eq!(names(&found[1]), ["keep-b"]);
        assert!(found[2].is_empty());
        assert_eq!(names(&found[3]), ["keep-d"]);

        set_hidden("message_decoration", owner, "keep-f", false);
        clear_owner(owner);
        assert!(visible_matching(slots, keep).iter().all(Vec::is_empty));
    }

    #[test]
    fn user_area_entries_come_lowest_priority_first_with_ties_in_registry_order() {
        let _lock = crate::api::settings_model::tests::LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let owner = "ExtPriorityPlugin";
        for (id, meta) in [
            ("right", json!({ "priority": 30 })),
            ("first-zero", json!({})),
            ("left", json!({ "priority": -5 })),
            ("second-zero", json!({ "priority": 0 })),
        ] {
            register(owner, "user_area", "", id, meta).unwrap();
        }
        let order: Vec<String> = visible_by_priority("user_area")
            .into_iter()
            .filter(|e| e.owner == owner)
            .map(|e| e.id)
            .collect();
        clear_owner(owner);
        assert_eq!(order, ["left", "first-zero", "second-zero", "right"]);
    }

    #[test]
    fn registers_queries_and_cleans_up_ui_extensions() {
        let _home = crate::api::settings_model::tests::Home::new("extensions");
        let _registered = Registered("ExtTestPlugin");
        register(
            "ExtTestPlugin",
            "context_menu",
            "message",
            "copy-raw",
            json!({ "label": "Copy Raw JSON" }),
        )
        .unwrap();
        register(
            "ExtTestPlugin",
            "chat_button",
            "",
            "silent-btn",
            json!({ "label": "Silent", "icon": "icons/BellSlash.svg" }),
        )
        .unwrap();
        assert!(register("ExtTestPlugin", "invalid_slot", "", "x", json!({})).is_err());

        let menus = list(Some("context_menu"), Some("message"));
        assert!(
            menus
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["id"] == "copy-raw" && v["owner"] == "ExtTestPlugin")
        );
        let buttons = list(Some("chat_button"), None);
        assert!(
            buttons
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["id"] == "silent-btn" && v["hidden"] == false)
        );

        assert!(update(
            "ExtTestPlugin",
            "chat_button",
            "",
            "silent-btn",
            json!({ "label": "Silent: ON", "text": "ON" })
        ));
        let updated = list(Some("chat_button"), None);
        assert!(updated.as_array().unwrap().iter().any(|v| {
            v["id"] == "silent-btn" && v["meta"]["label"] == "Silent: ON" && v["meta"]["icon"] == "icons/BellSlash.svg"
        }));

        set_hidden("chat_button", "ExtTestPlugin", "silent-btn", true);
        assert!(is_hidden("chat_button", "ExtTestPlugin", "silent-btn"));
        let buttons_hidden = list(Some("chat_button"), None);
        assert!(
            buttons_hidden
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["id"] == "silent-btn" && v["hidden"] == true)
        );
        set_hidden("chat_button", "ExtTestPlugin", "silent-btn", false);

        clear_owner("ExtTestPlugin");
        assert!(
            list(None, None)
                .as_array()
                .unwrap()
                .iter()
                .all(|v| v["owner"] != "ExtTestPlugin")
        );

        // Verify live UI context snowflake validation & storage.
        assert!(!is_snowflake(0));
        assert!(!is_snowflake(12345));
        assert!(!is_snowflake(u64::MAX));
        assert!(is_snowflake(123456789012345678));
        record_profile_user(123456789012345678);
        record_hovered_message(223456789012345678, 323456789012345678, 423456789012345678);
        let ctx = live_context();
        assert_eq!(ctx.user_id, 123456789012345678);
        assert_eq!(ctx.message_id, 223456789012345678);
        assert_eq!(ctx.channel_id, 323456789012345678);
        assert_eq!(ctx.guild_id, 423456789012345678);
        record_hovered_message(223456789012345678, 323456789012345678, u64::MAX);
        assert_eq!(live_context().guild_id, 0);
        for id in [
            &LAST_PROFILE_USER_ID,
            &LAST_MESSAGE_ID,
            &LAST_CHANNEL_ID,
            &LAST_GUILD_ID,
        ] {
            id.store(0, Ordering::Relaxed);
        }
    }

    #[test]
    fn equicords_ui_element_switch_hides_a_button() {
        let _home = crate::api::settings_model::tests::Home::new("ui-elements");
        let key = "uiElements.chatBarButtons.ExtUiPlugin.enabled";
        crate::api::settings_model::put(key, Value::Bool(false));
        register("ExtUiPlugin", "chat_button", "", "one", Value::Null).unwrap();
        let shown = || visible_for_slot("chat_button").iter().any(|e| e.owner == "ExtUiPlugin");
        assert!(!shown());
        set_hidden("chat_button", "ExtUiPlugin", "one", false);
        assert!(shown());
        assert_eq!(crate::api::settings_model::value(key), Some(Value::Bool(true)));
        crate::api::settings_model::put(key, Value::Bool(false));
        on_setting_changed(key);
        assert!(!shown());
        clear_owner("ExtUiPlugin");
    }
}
